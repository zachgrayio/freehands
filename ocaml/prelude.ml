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
let cmd program args = Sh.run program args
let ( |- ) a b = Sh.pipe a b
let run program args = Sh.eval (Sh.run_exit_code program args)
let capture pipeline = Sh.eval (Sh.capture_unit [Sh.Std_io.Stdout] pipeline)
let library_path = Filename.concat (Sys.getenv "FREEHANDS_SESSION") "session.ml"
