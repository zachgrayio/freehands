module Sh = Shexp_process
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
let cmd program args = Sh.run program args
let ( |- ) a b = Sh.pipe a b
let run program args = Sh.eval (Sh.run_exit_code program args)
let capture pipeline = Sh.eval (Sh.capture_unit [Sh.Std_io.Stdout] pipeline)
(* Keep each command's output together, even when a search has no matches. *)
let parallel_capture commands =
  let job = function
    | [] -> invalid_arg "parallel: empty command"
    | prog :: args ->
      Sh.bind (Sh.find_executable prog) ~f:(function
        | None -> Sh.return (127, prog ^ ": command not found\n")
        | Some _ -> Sh.capture Sh.Std_io.[Stdout; Stderr] (Sh.run_exit_code prog args))
  in
  Base.List.chunks_of commands ~length:8
  |> List.concat_map (fun batch -> Sh.eval (Sh.fork_all (List.map job batch)))
let parallel commands =
  parallel_capture commands |> List.iteri (fun i (code, text) ->
    Printf.printf "[%d: exit %d]\n%s" (i + 1) code text;
    if text <> "" && not (String.ends_with ~suffix:"\n" text) then print_newline ())
let library_path = Filename.concat (Sys.getenv "FREEHANDS_SESSION") "session.ml"
