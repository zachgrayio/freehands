(ns freehands.notebook
  "Notebook state and helpers for the nbb worker. Loaded once by worker.mjs."
  (:require ["freehands" :as host]
            ["node:child_process" :as cp]
            ["node:fs" :as fs]
            [clojure.string :as str]
            [edamame.core :as edamame]))

;; ---------------------------------------------------------------------------
;; Helpers referred into `user`.

(defn- resolve-command [[program & args :as cmd]]
  (if (= "rg" program)
    (if-let [rg (host/findRg)]
      (into [rg "--no-require-git"] args)
      (let [exe js/process.env.FREEHANDS_EXE]
        (when (str/blank? exe)
          (throw (ex-info "Missing FREEHANDS_EXE: rg is not on PATH" {})))
        (into [exe "rg"] args)))
    cmd))

(defn spawn
  ([program args] (spawn program args 120))
  ([program args timeout-s]
   (when-not (and (string? program) (vector? args) (every? string? args)
                  (integer? timeout-s) (<= 1 timeout-s 86400))
     (throw (ex-info "Pass a program, a vector of string arguments and an optional timeout of 1 to 86400 seconds" {})))
   (let [[exe & argv] (resolve-command (cons program args))]
     (host/job #js {:op "spawn" :program exe :args (clj->js (vec argv)) :timeout_s timeout-s}))))

(defn- job-by-id [op id]
  (when-not (and (js/Number.isSafeInteger id) (pos? id))
    (throw (ex-info "Expected a positive job ID" {})))
  (host/job #js {:op op :id id}))

(defn poll [id] (job-by-id "poll" id))
(defn cancel [id] (job-by-id "cancel" id))
(defn wait-job [id] (job-by-id "await" id))

(defn run [program & args]
  (let [[program & args] (resolve-command (cons program args))
        r (cp/spawnSync program (clj->js (vec args)) #js {:encoding "utf8" :stdio #js ["ignore" "pipe" "pipe"]})]
    (when (.-error r) (throw (.-error r)))
    {:exit (.-status r) :out (.-stdout r) :err (.-stderr r)}))

(defn read-lines [path start n]
  (->> (str/split-lines (str (fs/readFileSync path "utf8"))) (drop (dec start)) (take n) (str/join "\n")))

(defn read-many [paths]
  (doseq [p paths] (println "---" p "---") (print (str (fs/readFileSync p "utf8")))))

(defn- capture-one [cmd]
  (js/Promise.
   (fn [resolve _]
     (let [[program & args] (resolve-command cmd)
           child (cp/spawn program (clj->js (vec args)) #js {:stdio #js ["ignore" "pipe" "pipe"]})
           chunks #js []]
       (.on (.-stdout child) "data" #(.push chunks %))
       (.on (.-stderr child) "data" #(.push chunks %))
       (.on child "error" #(resolve [127 (str (.-message %) "\n")]))
       (.on child "close" #(resolve [(or % 1) (str (js/Buffer.concat chunks))]))))))

(defn parallel-capture
  "Returns a promise of [exit output] pairs, at most eight commands at once."
  [commands]
  (reduce (fn [acc chunk]
            (.then acc (fn [done] (.then (js/Promise.all (clj->js (map capture-one chunk)))
                                         #(into done (js->clj %))))))
          (js/Promise.resolve [])
          (partition-all 8 commands)))

(defn parallel [commands]
  (.then (parallel-capture commands)
         (fn [results]
           (doseq [[cmd [exit out]] (map vector commands results)]
             (println (str "$ " (str/join " " cmd) " [exit " exit "]"))
             (print out))
           nil)))

(defn count-matches [text pattern]
  (when (empty? pattern) (throw (ex-info "Empty pattern" {})))
  (loop [from 0 n 0]
    (let [i (str/index-of text pattern from)]
      (if i (recur (+ i (count pattern)) (inc n)) n))))

(defn- position [text index]
  (let [before (subs text 0 index)
        start (inc (or (str/last-index-of before "\n") -1))]
    (str (inc (count (filter #{\newline} before))) ":"
         (inc (.byteLength js/Buffer (subs before start))))))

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

;; ---------------------------------------------------------------------------
;; Checkpoints of `user`: mappings, var roots and aliases.

(ns user
  (:require [freehands.notebook :refer [run spawn poll wait-job cancel
                                        read-lines read-many parallel parallel-capture
                                        count-matches replace-once]]
            [nbb.core :refer [await]]
            [clojure.string :as str]
            ["node:fs" :as fs]
            ["node:path" :as path]
            ["node:child_process" :as child-process]))

(ns freehands.notebook)

(def cell-ns (the-ns 'user))
(def baseline (ns-map cell-ns))
(def baseline-aliases (ns-aliases cell-ns))

(defn- cell-vars [] (filter var? (vals (ns-interns cell-ns))))

(defn checkpoint []
  {:mappings (ns-map cell-ns)
   :roots (into {} (for [v (cell-vars)] [v (when (bound? v) @v)]))
   :aliases (ns-aliases cell-ns)})

(defn restore [{:keys [mappings roots aliases]}]
  (doseq [[sym target] (ns-map cell-ns)
          :when (not (identical? target (get mappings sym)))]
    (ns-unmap cell-ns sym))
  (doseq [:let [current (ns-map cell-ns)]
          [sym target] mappings
          :when (and (var? target) (not (identical? target (get current sym))))]
    (if (= cell-ns (:ns (meta target)))
      (intern cell-ns (with-meta sym (meta target)) (get roots target))
      (binding [*ns* cell-ns] (refer (ns-name (:ns (meta target))) :only [sym]))))
  (doseq [:let [current (ns-map cell-ns)]
          [v value] roots :when (identical? v (get current (:name (meta v))))]
    (alter-var-root v (constantly value)))
  (doseq [a (keys (ns-aliases cell-ns)) :when (not (contains? aliases a))]
    (ns-unalias cell-ns a))
  (doseq [[a target] aliases :when (not= target (get (ns-aliases cell-ns) a))]
    (binding [*ns* cell-ns] (alias a (ns-name target)))))

(defn- clip [s n] (if (> (count s) n) (subs s 0 n) s))

(defn- kind [v]
  (cond (nil? v) "nil" (string? v) "string" (number? v) "number" (boolean? v) "boolean"
        (keyword? v) "keyword" (symbol? v) "symbol" (map? v) "map" (vector? v) "vector"
        (set? v) "set" (seq? v) "seq" (satisfies? IDeref v) "ref"
        (array? v) "js array" (object? v) "js object" :else "object"))

(defn bindings []
  (let [vars (for [v (sort-by #(:name (meta %)) (cell-vars))
                   :let [m (meta v) value (when (bound? v) @v)]]
               [(if (or (:macro m) (fn? value)) "Functions" "Values")
                (clip (str (:name m)) 160)
                (clip (cond (:macro m) "macro"
                            (:arglists m) (pr-str (:arglists m))
                            :else (kind value))
                      400)])
        aliases (for [[a target] (sort-by key (ns-aliases cell-ns))
                      :when (not= target (get baseline-aliases a))]
                  ["Modules" (clip (str a) 160) (str (ns-name target))])]
    (clj->js (vec (take 512 (concat vars aliases))))))

(defn show [value]
  (when-not (or (nil? value) (var? value))
    (binding [*print-length* 200 *print-level* 12]
      (prn value))))

(defn describe-error [e]
  ;; SCI wraps errors with their location; report the cell position only when
  ;; the error arose in cell code rather than inside a helper.
  (let [{:keys [line column file]} (ex-data e)
        message (or (ex-message e) (str e))]
    (str "Error: " message
         (when (and line (nil? file)) (str " at cell:" line (when column (str ":" column))))
         (loop [cause (ex-cause e) depth 0 acc ""]
           (if (and cause (< depth 5))
             (let [m (or (ex-message cause) (str cause))]
               (recur (ex-cause cause) (inc depth) (if (= m message) acc (str acc "\nCaused by: " m))))
             acc)))))

(defn check [code]
  (try
    (edamame/parse-string-all code {:all true :read-cond :allow
                                    :features #{:cljs :org.babashka/nbb}
                                    :auto-resolve (fn [k] (if (= :current k) 'user k))
                                    :readers (fn [_] identity)})
    #js []
    (catch :default e
      (let [{:keys [row col]} (ex-data e)]
        #js [#js [row col (or (ex-message e) "Syntax error")]]))))

#js {:checkpoint checkpoint :restore restore :bindings bindings :show show
     :describe_error describe-error :check check}
