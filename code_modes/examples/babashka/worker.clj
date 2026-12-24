;; Small trusted, unsandboxed protocol v1 worker for Babashka (Clojure).
;; On macOS and Linux, plugin.toml launches it through /bin/sh, which moves
;; the control pipes to fds 3 and 4 and points stdin and stdout at /dev/null.
;; Java never lets child processes inherit descriptors above 2, so programs
;; started by a cell cannot reach the protocol stream.
;; On Windows, plugin.windows.toml launches it through bb-launcher, which keeps
;; the pipes and bridges them over a loopback socket.
(ns freehands.worker
  (:require [babashka.fs :as fs]
            [babashka.process :as p]
            [cheshire.core :as json]
            [clojure.string :as str]
            [edamame.core :as edamame])
  (:import [java.io DataInputStream DataOutputStream FileInputStream FileOutputStream]))

;; bb-launcher writes "<port> <token>" to stdin, then closes it. The shell
;; launch gives an empty stdin instead.
(def control
  (when-let [[port token] (some-> (read-line) (str/split #" "))]
    (let [socket (java.net.Socket. "127.0.0.1" (parse-long port))]
      (.setTcpNoDelay socket true)
      (.write (.getOutputStream socket) (.getBytes token "UTF-8"))
      socket)))
(def source
  (DataInputStream.
   (if control
     (java.io.BufferedInputStream. (.getInputStream control))
     (FileInputStream. "/dev/fd/3"))))
(def sink
  (DataOutputStream.
   (if control
     (java.io.BufferedOutputStream. (.getOutputStream control))
     (FileOutputStream. "/dev/fd/4"))))

(defn send! [message]
  (let [data (.getBytes (json/generate-string message) "UTF-8")]
    ;; Reject oversized arguments before a partial job frame resets the notebook.
    (when (> (count data) 2000000) (throw (ex-info "Worker frame exceeds 2 MB" {})))
    (.writeInt sink (count data))
    (.write sink data)
    (.flush sink)))

(defn receive []
  (when-let [size (try (.readInt source) (catch java.io.EOFException _ nil))]
    (when (or (neg? size) (> size (* 16 1024 1024)))
      (throw (ex-info "invalid frame size" {:size size})))
    (let [data (byte-array size)]
      (.readFully source data)
      (json/parse-string (String. data "UTF-8") true))))

(def capabilities
  {:persistent true :bindings true :diagnostics true :inspect true :stack true :pop true :managed_jobs true})

(def jobs
  "Overlap slow builds or tests with independent work. Start a job in a live `eval` without edits:
`(def build (spawn \"cargo\" [\"test\"] 600))`
Pass a vector of string arguments. The optional timeout defaults to 120 seconds. Call job helpers on the evaluation thread, not in a future.

In a later cell, `(wait-job build)` prints combined output and returns the exit code. `(poll build)` reports completion. Do not poll in a loop. Use `(cancel build)` to stop and collect the job instead.

Collect or cancel each job in this notebook during this turn. You can have up to eight outstanding jobs. Turn completion, interruption or reset stops the remaining jobs.")

(def instructions
  "## Babashka notebook

Use `babashka` to evaluate Clojure in a persistent Babashka (SCI) notebook in namespace `user`. Forms are read and evaluated in order. The value of the last form is printed unless it is nil or a var. Use `println` or `prn` for other output.

Only successful cells keep their definitions. A failed cell restores the namespace's previous vars and aliases. `stack` lists cells and `pop` restores the definitions before the last cell. Mutations of atoms and other references, files and processes persist regardless. A restart or interrupted live cell resets the notebook.

Use `eval` for edits and shared state. Batch independent read-only `inspect` calls in one response. Each inspection runs in a fresh worker without notebook bindings. Do not leave unmanaged processes running.

Explore source, tests and configuration together. Define helpers and use them in the same cell. Search for one short literal at a time. If `rg` is missing from PATH, pass `rg` directly to `run`, `parallel` or `parallel-capture` to use `freehands rg`. This fallback does not apply inside shell scripts or to `process/shell`. For example:
```clojure
(defn search [term] [\"rg\" \"-nF\" term \"src\" \"tests\"])
(parallel [(search \"RetryPolicy\") [\"git\" \"status\"]])
```
Read small files in full with `read-many`. Keep large results in bindings and print only relevant excerpts. For a focused change, edit the file and run a check in the same cell when practical.

Built-in namespaces include `clojure.string` (`str`), `clojure.set`, `clojure.walk`, `clojure.edn`, `babashka.fs` (`fs`), `babashka.process` (`process`), `cheshire.core` (`json`) and `clojure.java.io` (`io`). `slurp` and `spit` read and write UTF-8 files. Reader features are `:bb` and `:clj`.

Helpers are referred into `user`:
- `(run program & args)` returns `{:exit n :out s :err s}`. Pass literal arguments. Use `(run \"bash\" \"-c\" script)` only for shell syntax.
- `(read-lines path start count)` returns the 1-based line range as text. `(read-many paths)` prints labeled files.
- `(parallel [[\"git\" \"status\"] [\"git\" \"diff\"]])` prints exit codes and combined output in input order, up to eight commands at once. `parallel-capture` returns `[exit output]` pairs instead.
- `(count-matches text pattern)` counts non-overlapping literal matches. `(replace-once text pattern replacement)` returns the edited string or throws unless exactly one match exists, counting overlaps. Error positions use 1-based line:byte.

`babashka.process/shell` writes to the cell output by default. Environment overrides for a call apply to child processes, not `System/getenv`.")

;; ---------------------------------------------------------------------------
;; Helpers available to cells.

(defn- resolve-command [[program & args :as cmd]]
  (if (= "rg" program)
    (if-let [rg (fs/which "rg")]
      (into [(str rg) "--no-require-git"] args)
      (let [exe (System/getenv "FREEHANDS_EXE")]
        (when (str/blank? exe)
          (throw (ex-info "Missing FREEHANDS_EXE: rg is not on PATH" {})))
        (into [exe "rg"] args)))
    (vec cmd)))

;; Only the evaluation thread may use the control stream, never a future.
(def ^:private worker-thread (Thread/currentThread))

(defn- job! [request]
  (when-not (identical? worker-thread (Thread/currentThread))
    (throw (ex-info "Call job helpers on the evaluation thread" {})))
  (send! {:type "job" :request request})
  (let [{:keys [type result]} (receive)]
    (when-not (= type "job_result") (throw (ex-info "Expected job_result" {})))
    (when-let [error (:error result)] (throw (ex-info error {})))
    result))

(defn spawn
  ([program args] (spawn program args 120))
  ([program args timeout-s]
   (when-not (and (string? program) (vector? args) (every? string? args)
                  (integer? timeout-s) (<= 1 timeout-s 86400))
     (throw (ex-info "Pass a program, a vector of string arguments and an optional timeout of 1 to 86400 seconds" {})))
   (let [[exe & argv] (resolve-command (cons program args))]
     (job! {:op "spawn" :program exe :args (vec argv) :timeout_s timeout-s}))))

(defn- job-by-id [op id]
  (when-not (pos-int? id) (throw (ex-info "Expected a positive job ID" {})))
  (job! {:op op :id id}))

(defn poll [id] (job-by-id "poll" id))
(defn cancel [id] (job-by-id "cancel" id))
(defn wait-job [id]
  (let [{:keys [code output]} (job-by-id "await" id)]
    (print output)
    (flush)
    code))

(defn- with-cell-io [opts]
  (merge {:out *out* :err *err*} opts))

;; `shell` inherits stdout by default, which is /dev/null here. Send it to the
;; cell output instead, and apply the call's environment overrides.
(alter-var-root #'p/shell
                (fn [shell]
                  (fn [& args]
                    (let [[opts & more] args]
                      (if (map? opts)
                        (apply shell (with-cell-io opts) more)
                        (apply shell (with-cell-io {}) args))))))

(defn run [program & args]
  (let [{:keys [exit out err]} (p/sh (resolve-command (cons program args)))]
    {:exit exit :out out :err err}))

(defn read-lines [path start n]
  (->> (str/split-lines (slurp path)) (drop (dec start)) (take n) (str/join "\n")))

(defn read-many [paths]
  (doseq [path paths] (println "---" path "---") (print (slurp path)) (flush)))

(defn parallel-capture [commands]
  (->> commands
       (partition-all 8)
       (mapcat (fn [chunk]
                 (->> chunk
                      (mapv #(p/process (resolve-command %) {:err :out :out :string}))
                      (mapv (fn [proc] (let [{:keys [exit out]} @proc] [exit out]))))))
       vec))

(defn parallel [commands]
  (doseq [[cmd [exit out]] (map vector commands (parallel-capture commands))]
    (println (str "$ " (str/join " " cmd) " [exit " exit "]"))
    (print out)
    (flush)))

(defn count-matches [text pattern]
  (when (empty? pattern) (throw (ex-info "Empty pattern" {})))
  (loop [from 0 n 0]
    (let [i (str/index-of text pattern from)]
      (if i (recur (+ i (count pattern)) (inc n)) n))))

(defn- position [text index]
  (let [before (subs text 0 index)
        line (inc (count (filter #{\newline} before)))
        start (inc (or (str/last-index-of before "\n") -1))]
    (str line ":" (inc (count (.getBytes (subs before start) "UTF-8"))))))

(defn replace-once [text pattern replacement]
  (when (empty? pattern) (throw (ex-info "Empty pattern" {})))
  (let [hits (loop [from 0 hits []]
               (let [i (str/index-of text pattern from)]
                 (if i (recur (inc i) (conj hits i)) hits)))]
    (case (count hits)
      0 (throw (ex-info "Pattern not found" {}))
      1 (let [i (first hits)] (str (subs text 0 i) replacement (subs text (+ i (count pattern)))))
      (throw (ex-info (str "Pattern matches " (count hits) " times, at "
                           (str/join ", " (map #(position text %) (take 8 hits))))
                      {})))))

(def helpers '[run spawn poll wait-job cancel read-lines read-many parallel parallel-capture count-matches replace-once])

;; ---------------------------------------------------------------------------
;; Notebook state.

(def cell-ns (create-ns 'user))
(binding [*ns* cell-ns]
  (refer-clojure)
  (refer 'freehands.worker :only helpers)
  (require '[clojure.string :as str]
           '[babashka.fs :as fs]
           '[babashka.process :as process]
           '[cheshire.core :as json]
           '[clojure.java.io :as io]))

;; `user` starts with Babashka's `*input*`, which is not a real var.
(defn cell-vars [] (filter var? (vals (ns-interns cell-ns))))

(def baseline (ns-map cell-ns))
(def baseline-aliases (ns-aliases cell-ns))

(defn checkpoint []
  {:mappings (ns-map cell-ns)
   :roots (into {} (for [v (cell-vars)] [v (when (bound? v) @v)]))
   :aliases (ns-aliases cell-ns)})

(defn restore! [{:keys [mappings roots aliases]}]
  (doseq [[sym target] (ns-map cell-ns)
          :when (not (identical? target (get mappings sym)))]
    (ns-unmap cell-ns sym))
  (doseq [:let [current (ns-map cell-ns)]
          [sym target] mappings
          :when (not (identical? target (get current sym)))]
    (if (and (var? target) (= cell-ns (:ns (meta target))))
      (intern cell-ns (with-meta sym (meta target)) (get roots target))
      (when (var? target) (refer (ns-name (:ns (meta target))) :only [sym]))))
  (doseq [:let [current (ns-map cell-ns)]
          [v value] roots :when (identical? v (get current (:name (meta v))))]
    (alter-var-root v (constantly value)))
  (doseq [alias (keys (ns-aliases cell-ns)) :when (not (contains? aliases alias))]
    (ns-unalias cell-ns alias))
  (doseq [[alias target] aliases :when (not= target (get (ns-aliases cell-ns) alias))]
    (alias alias (ns-name target))))

;; Each entry is [description checkpoint-before-the-cell].
(def cells (atom []))

(defn clip [s n] (if (> (count s) n) (subs s 0 n) s))

(defn bindings-snapshot []
  (let [vars (for [v (sort-by #(:name (meta %)) (cell-vars)) :let [sym (:name (meta v))]]
               (let [value (when (bound? v) @v)
                     group (if (or (:macro (meta v)) (fn? value)) "Functions" "Values")
                     detail (cond (:macro (meta v)) "macro"
                                  (:arglists (meta v)) (pr-str (:arglists (meta v)))
                                  (nil? value) "nil"
                                  :else (.getSimpleName (class value)))]
                 [group (clip (str sym) 160) (clip detail 400)]))
        types (for [[sym target] (sort-by key (ns-map cell-ns))
                    :when (and (class? target) (not (identical? target (get baseline sym))))]
                ["Types" (clip (str sym) 160) (clip (.getName target) 400)])
        aliases (for [[alias target] (sort-by key (ns-aliases cell-ns))
                      :when (not= target (get baseline-aliases alias))]
                  ["Modules" (clip (str alias) 160) (str (ns-name target))])]
    (vec (take 512 (concat vars types aliases)))))

(def reader-opts {:read-cond :allow :features #{:bb :clj}})

(defn print-error [e]
  (let [{:keys [line column file]} (ex-data e)]
    (binding [*out* *err*]
      (println (str "Error: " (or (ex-message e) (.getName (class e)))
                    (when line (str " at " (or file "cell") ":" line (when column (str ":" column))))))
      (loop [cause (ex-cause e) depth 0]
        (when (and cause (< depth 5))
          (println "Caused by:" (or (ex-message cause) (.getName (class cause))))
          (recur (ex-cause cause) (inc depth))))
      (flush))))

(defn evaluate [code]
  (let [reader (clojure.lang.LineNumberingPushbackReader. (java.io.StringReader. code))]
    (binding [*ns* cell-ns]
      (loop [result nil]
        (let [form (read (assoc reader-opts :eof ::eof) reader)]
          (if (= ::eof form)
            result
            (recur (eval form))))))))

(defn execute [{:keys [action code description output env]}]
  (with-open [out (clojure.java.io/writer output :encoding "UTF-8")]
    (binding [*out* out *err* out]
      (case action
        "stack"
        (do (doseq [[i [title]] (map-indexed vector @cells)]
              (println (str "#" (inc i) " " title)))
            (println (count @cells) "cells")
            0)
        "pop"
        (if-let [[_ before] (peek @cells)]
          (do (restore! before) (swap! cells pop) (println "Restored" (count @cells) "cells") 0)
          (do (println "Nothing to pop") 1))
        ("eval" "inspect")
        (let [before (checkpoint)
              defaults p/*defaults*]
          (alter-var-root #'p/*defaults*
                          (fn [d] (update d :extra-env merge (into {} (map vec) env))))
          (try
            (let [value (evaluate code)]
              (when-not (or (nil? value) (var? value))
                (binding [*print-length* 200 *print-level* 12]
                  (prn value)))
              (swap! cells conj [(or (not-empty description) (clip (str/trim code) 80)) before])
              0)
            (catch Throwable e
              (flush)
              (print-error e)
              (restore! before)
              1)
            (finally
              (flush)
              (alter-var-root #'p/*defaults* (constantly defaults)))))))))

;; ---------------------------------------------------------------------------
;; Draft checks: parse only.

(defn byte-offset [code row col]
  (let [lines (str/split code #"\n" -1)
        row (max 0 (min (dec (count lines)) (dec (or row 1))))
        line (nth lines row)
        col (max 0 (min (count line) (dec (or col 1))))
        prefix (+ (reduce + (map #(inc (count (.getBytes ^String % "UTF-8"))) (take row lines)))
                  (count (.getBytes (subs line 0 col) "UTF-8")))]
    [prefix (+ prefix (count (.getBytes (subs line col (min (count line) (inc col))) "UTF-8")))]))

(defn check [code]
  (try
    (edamame/parse-string-all code (merge reader-opts {:all true
                                                       :auto-resolve (fn [k] (if (= :current k) 'user k))
                                                       :readers (fn [_] identity)}))
    []
    (catch clojure.lang.ExceptionInfo e
      (let [{:keys [row col]} (ex-data e)
            [start end] (byte-offset code row col)]
        [{:start start :end end :message (clip (or (ex-message e) "Syntax error") 4000)}]))))

;; ---------------------------------------------------------------------------

(loop []
  (when-let [request (receive)]
    (case (:type request)
      "prompt"
      (send! {:type "prompt" :protocol 1 :name "babashka" :instructions instructions :jobs jobs})
      "initialize"
      (do (send! {:type "ready" :protocol 1 :name "babashka"
                  :pid (.pid (java.lang.ProcessHandle/current))
                  :capabilities capabilities})
          (recur))
      "check"
      (do (send! {:type "diagnostics" :errors (check (:code request))}) (recur))
      "execute"
      (let [status (execute request)]
        (send! {:type "completed" :status status :depth (count @cells)
                :bindings (bindings-snapshot)})
        (recur))
      (send! {:type "error" :message "unsupported request"}))))

;; On Windows, leaving this socket open at process exit resets the connection.
(when control (.close control))
