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
    let buf = Buffer.create 256 in
    let rec loop line left =
      if left > 0 then match input_line input with
        | exception End_of_file -> ()
        | _ when line < start -> loop (line + 1) left
        | s -> Buffer.add_string buf s; Buffer.add_char buf '\n'; loop (line + 1) (left - 1)
    in loop 1 count; Buffer.contents buf)
let count_matches text ~pattern =
  if pattern = "" then invalid_arg "count_matches: empty pattern";
  List.length (Base.String.substr_index_all text ~pattern ~may_overlap:false)
let replace_once text ~pattern ~with_ =
  if pattern = "" then invalid_arg "replace_once: empty pattern";
  let fail reason =
    (* Bound and escape only the search term, never the input or replacement. *)
    let preview = Base.String.prefix pattern 80 in
    invalid_arg (Printf.sprintf "replace_once: %s for %S%s" reason preview
      (if String.length pattern > 80 then "..." else "")) in
  match Base.String.substr_index text ~pattern with
  | None -> fail "no match"
  | Some i ->
    (* Even overlapping occurrences make a replacement ambiguous. *)
    match Base.String.substr_index text ~pos:(i + 1) ~pattern with
    | None -> Base.String.substr_replace_first text ~pattern ~with_
    | Some j ->
      let line = ref 1 and start = ref 0 in
      let position from offset =
        for k = from to offset - 1 do
          if text.[k] = '\n' then (incr line; start := k + 1)
        done;
        Printf.sprintf "%d:%d" !line (offset - !start + 1) in
      let first = position 0 i in
      fail (Printf.sprintf "multiple matches (first two at %s and %s, line:byte)"
        first (position i j))
let read_many paths =
  List.iter (fun path ->
    Printf.printf "--- %s ---\n" path;
    try
      let text = read path in
      print_string text;
      if not (String.ends_with ~suffix:"\n" text) then print_newline ()
    with Sys_error msg -> print_endline msg) paths
(* Compiled into the worker, independent of the task's PATH. *)
external ripgrep : string -> bool = "freehands_search"
let search ?(limit=80) pattern paths =
  if limit < 1 then invalid_arg "search: limit >= 1";
  let args = `List [`Int limit; `String pattern; `List (List.map (fun p -> `String p) paths)] in
  flush stdout;
  if not (ripgrep (Json.to_string args)) then failwith "search failed"
(* No PATH changes or executable extraction. Use the same binary and pass
   argv through literally, including in pipelines and managed jobs. *)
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
  else let program = if Sys.win32 then Option.value (Sh.eval (Sh.find_executable program)) ~default:program else program in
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
