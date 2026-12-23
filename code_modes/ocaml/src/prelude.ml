module Sh = struct
  include Shexp_process
  (* Resolve inside the process context so chdir and set_env also affect
     pipelines. PATH directory order takes priority over PATHEXT order. *)
  let find_executable program =
    if not Sys.win32 then Shexp_process.find_executable program else
    let ( let* ) p f = bind p ~f in
    let* cwd = cwd_logical in
    let* path = get_env "PATH" in
    let* ext = get_env "PATHEXT" in
    let extensions = Option.value ext ~default:(Option.value (Sys.getenv_opt "PATHEXT") ~default:".COM;.EXE;.BAT;.CMD")
      |> String.split_on_char ';' |> Stdlib.List.map String.lowercase_ascii
      |> Stdlib.List.filter (fun s -> String.length s > 1 && s.[0] = '.') in
    let suffixes = if Stdlib.List.mem (String.lowercase_ascii (Filename.extension program)) extensions
      then [""] else extensions @ [""] in
    let probe base = Stdlib.List.find_map (fun suffix ->
      let file = base ^ suffix in
      let file = if Filename.is_relative file then Filename.concat cwd file else file in
      try if Sys.is_regular_file file then Some file else None with Sys_error _ -> None) suffixes in
    return (if not (Filename.is_relative program) || Filename.basename program <> program
      then probe program else
      Option.value path ~default:"" |> String.split_on_char ';'
      |> Stdlib.List.find_map (fun dir -> probe (Filename.concat dir program)))
  let find_executable_exn prog =
    if not Sys.win32 then Shexp_process.find_executable_exn prog else
    bind (find_executable prog) ~f:(function
      | Some path -> return path
      | None -> fail (Failure (prog ^ ": command not found")))
  let launch f prog args =
    if not Sys.win32 then f prog args else
    bind (find_executable_exn prog) ~f:(fun path -> f path args)
  let run p a = launch Shexp_process.run p a
  let run_exit_status p a = launch Shexp_process.run_exit_status p a
  let run_bool ?true_v ?false_v p a = launch (Shexp_process.run_bool ?true_v ?false_v) p a
  let run_exit_code prog args =
    if not Sys.win32 then Shexp_process.run_exit_code prog args else
    bind (find_executable prog) ~f:(function
      | None -> return 127
      | Some path -> Shexp_process.run_exit_code path args)
end
module Json = Yojson.Safe
module Sexp = Sexplib0.Sexp
open Sexplib0.Sexp_conv
open Ppx_compare_lib.Builtin
let read path = In_channel.with_open_bin path In_channel.input_all
let write path text = Out_channel.with_open_bin path (fun out -> output_string out text)
let read_lines ~start ~count path =
  if start < 1 || count < 0 then invalid_arg "read_lines: start >= 1 and count >= 0";
  In_channel.with_open_bin path (fun input ->
    (* The same scanner as input_line. A negative size is a full buffer
       without a newline; zero is EOF. Discard into a reusable scratch buffer. *)
    let module Line = struct
      external scan : in_channel -> int = "caml_ml_input_scan_line"
    end in
    let rec skip scratch lines =
      if lines > 0 then (
        let n = Line.scan input in
        if n <> 0 then (
          let size = abs n in
          let scratch =
            if size <= Bytes.length scratch then scratch
            else Bytes.create (max size (2 * Bytes.length scratch)) in
          (* scan has already buffered these bytes in the channel. *)
          let got = Stdlib.input input scratch 0 size in
          if got < size then really_input input scratch got (size - got);
          skip scratch (if n > 0 then lines - 1 else lines)
        )
      )
    in
    if count > 0 then skip Bytes.empty (start - 1);
    let buf = Buffer.create 256 in
    let rec loop left =
      if left > 0 then match input_line input with
        | exception End_of_file -> ()
        | s -> Buffer.add_string buf s; Buffer.add_char buf '\n'; loop (left - 1)
    in loop count; Buffer.contents buf)
let count_matches, replace_once =
  (* KMP: keep a prefix table, not a list of every match. The returned
     search starts at a byte offset and returns -1 if there is no match. *)
  let search text pattern =
    let len = String.length pattern in
    if len > String.length text then fun _ -> -1 else
    let prefix = Array.make len 0 in
    let rec advance matched byte =
      if pattern.[matched] = byte then matched + 1
      else if matched = 0 then 0
      else advance prefix.(matched - 1) byte
    in
    for i = 1 to len - 1 do
      prefix.(i) <- advance prefix.(i - 1) pattern.[i]
    done;
    let rec find pos matched =
      if pos = String.length text then -1
      else
        let matched = advance matched text.[pos] in
        if matched = len then pos + 1 - len else find (pos + 1) matched
    in
    fun pos -> find pos 0
  in
  let count_matches text ~pattern =
    if pattern = "" then invalid_arg "count_matches: empty pattern";
    if String.length pattern = 1 then (
      let byte = pattern.[0] and n = ref 0 in
      for i = 0 to String.length text - 1 do
        if text.[i] = byte then incr n
      done;
      !n
    ) else (
      let find = search text pattern in
      let rec count pos n =
        match find pos with
        | -1 -> n
        | i -> count (i + String.length pattern) (n + 1)
      in count 0 0
    )
  in
  let replace_once text ~pattern ~with_ =
    if pattern = "" then invalid_arg "replace_once: empty pattern";
    let fail reason =
      (* Bound and escape only the search term, never the input or replacement. *)
      let preview = Base.String.prefix pattern 80 in
      invalid_arg (Printf.sprintf "replace_once: %s for %S%s" reason preview
        (if String.length pattern > 80 then "..." else "")) in
    let find = search text pattern in
    match find 0 with
    | -1 -> fail "no match"
    | i ->
      (* Even overlapping occurrences make a replacement ambiguous. *)
      match find (i + 1) with
      | -1 ->
        let after = i + String.length pattern in
        let suffix = String.length text - after in
        let next = i + String.length with_ in
        let result = Bytes.create (next + suffix) in
        Bytes.blit_string text 0 result 0 i;
        Bytes.blit_string with_ 0 result i (String.length with_);
        Bytes.blit_string text after result next suffix;
        (* The fresh buffer never escapes as mutable bytes. *)
        Bytes.unsafe_to_string result
      | j ->
        let line = ref 1 and start = ref 0 in
        let position from offset =
          for k = from to offset - 1 do
            if text.[k] = '\n' then (incr line; start := k + 1)
          done;
          Printf.sprintf "%d:%d" !line (offset - !start + 1) in
        let first = position 0 i in
        fail (Printf.sprintf "multiple matches (first two at %s and %s, line:byte)"
          first (position i j))
  in
  count_matches, replace_once
let read_many paths =
  List.iter (fun path ->
    Printf.printf "--- %s ---\n" path;
    try
      let text = read path in
      print_string text;
      if not (String.ends_with ~suffix:"\n" text) then print_newline ()
    with Sys_error msg -> print_endline msg) paths
(* No PATH changes or executable extraction. Use the same binary and
   search defaults in pipelines and managed jobs. *)
let installed program =
  match Sh.eval (Sh.find_executable program) with
  | None -> false
  | Some path ->
    (* Shexp checks existence, not executability. *)
    try Unix.access path [Unix.X_OK]; Sys.is_regular_file path
    with Unix.Unix_error _ | Sys_error _ -> false
let resolve_command program args =
  if program = "rg" && not (installed program) then
    Sys.getenv "FREEHANDS_EXE", program :: args
  else let args = if program = "rg" then "--no-require-git" :: args else args in
  let program = if Sys.win32 then Option.value (Sh.eval (Sh.find_executable program)) ~default:program else program in
  match (if Sys.win32 then String.lowercase_ascii (Filename.basename program) else Filename.basename program), args with
    | ("bash" | "bash.exe"), (("-c" | "-lc" | "-cl") as flag) :: script :: rest ->
      program, flag :: (rg_bash_init ^ script) :: rest
    | _ -> program, args
let cmd program args =
  let program, args = resolve_command program args in
  Sh.run program args
let ( |- ) a b = Sh.pipe a b
let run program args =
  let program, args = resolve_command program args in
  Sh.eval (Sh.run_exit_code program args)
let capture pipeline = Sh.eval (Sh.capture_unit [Sh.Std_io.Stdout] pipeline)
(* Keep each command's output together, even when a search has no matches. *)
let parallel_batch batch =
  let job = function
    | [] -> invalid_arg "parallel: empty command"
    | prog :: args ->
      let prog, args = resolve_command prog args in
      Sh.bind (Sh.find_executable prog) ~f:(function
        | None -> Sh.return (127, prog ^ ": command not found\n")
        | Some _ -> Sh.capture Sh.Std_io.[Stdout; Stderr] (Sh.run_exit_code prog args))
  in
  Sh.eval (Sh.fork_all (List.map job batch))
let parallel_capture commands =
  Base.List.chunks_of commands ~length:8 |> List.concat_map parallel_batch
let parallel commands =
  (* Release each batch's captured output before launching the next. *)
  let index = ref 0 in
  Base.List.chunks_of commands ~length:8 |> List.iter (fun batch ->
    parallel_batch batch |> List.iter (fun (code, text) ->
      incr index;
      Printf.printf "[%d: exit %d]\n" !index code;
      print_string text;
      if text <> "" && not (String.ends_with ~suffix:"\n" text) then print_newline ());
    flush stdout)
(* The runner owns the process groups and their output, not the cell. *)
let job_request request =
  let reply = Json.from_string (notebook_rpc (Json.to_string request)) in
  match reply with
  | `Assoc ["error", `String message] -> failwith message
  | _ -> reply
let spawn ?(timeout_s=120) program args =
  let program, args = resolve_command program args in
  job_request (`Assoc ["op", `String "spawn"; "program", `String program;
    "args", `List (List.map (fun s -> `String s) args); "timeout_s", `Int timeout_s])
  |> Json.Util.to_int
let poll id =
  job_request (`Assoc ["op", `String "poll"; "id", `Int id]) |> Json.Util.to_bool
let await id =
  let reply = job_request (`Assoc ["op", `String "await"; "id", `Int id]) in
  let open Json.Util in
  print_string (member "output" reply |> to_string);
  member "code" reply |> to_int
let cancel id =
  ignore (job_request (`Assoc ["op", `String "cancel"; "id", `Int id]))
let library_path = Filename.concat (Sys.getenv "FREEHANDS_SESSION") "session.ml"
