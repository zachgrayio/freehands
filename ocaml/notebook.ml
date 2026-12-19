(* Each child owns exactly one OCaml toplevel. Only bundled signatures are visible. *)
let initialize () =
  let table = Hashtbl.of_seq (Array.to_seq Interfaces.all) in
  Persistent_env.Persistent_signature.load := (fun ~allow_hidden:_ ~unit_name ->
    Option.map (fun bytes -> Persistent_env.Persistent_signature.{
      filename = unit_name ^ ".cmi"; visibility = Load_path.Visible;
      cmi = Marshal.from_string bytes 0;
    }) (Hashtbl.find_opt table unit_name));
  Toploop.initialize_toplevel_env ();
  Toploop.max_printer_steps := 200

let parse source =
  let lexbuf = Lexing.from_string source in
  Location.init lexbuf "cell";
  let phrase = Parse.toplevel_phrase lexbuf in
  if Lexer.token lexbuf <> Parser.EOF then failwith "Submit one phrase ending in ;;";
  match phrase with
  | Parsetree.Ptop_dir _ -> failwith "Toplevel directives are not supported"
  | Ptop_def items ->
    let open Ppxlib.Selected_ast in
    Parsetree.Ptop_def (items |> of_ocaml Structure |> Ppxlib.Driver.map_structure |> to_ocaml Structure)

let execute ~show source = Toploop.execute_phrase show Format.std_formatter (parse source)

(* Toploop stores ordinary values by name, not identifier. Save the values as
   well as the typing environment so a pop restores shadowed bindings. Never
   replay cells or roll back file writes and mutations of pre-existing objects. *)
let bindings env =
  Env.fold_values (fun _ path desc acc -> match path, desc.Types.val_kind with
    | Path.Pident id, Types.Val_reg ->
      let key = Translmod.toplevel_name id in
      (key, Toploop.getvalue key) :: acc
    | _ -> acc) None env []

let stack = ref []
let evaluate description code =
  let env = !Toploop.toplevel_env in
  let values = bindings env in
  let source = match String.trim code with
    | "load_library ();;" ->
      let path = Filename.concat (Sys.getenv "FREEHANDS_SESSION") "session.ml" in
      "module Session = struct\n" ^ In_channel.with_open_bin path In_channel.input_all ^ "\nend;;"
    | _ -> code
  in
  let ok = execute ~show:true source in
  if ok then stack := (description, env, values) :: !stack;
  ok

let handle request =
  let open Yojson.Safe.Util in
  let field name = member name request |> to_string in
  match field "action" with
  | "eval" -> evaluate (field "description") (field "code")
  | "stack" ->
    List.iteri (fun i (title, _, _) -> Printf.printf "#%d %s\n" (i+1) title) (List.rev !stack);
    Printf.printf "%d cells\n" (List.length !stack); true
  | "pop" -> (match !stack with
    | [] -> print_endline "Notebook is empty"; false
    | (title, env, values) :: rest ->
      List.iter (fun (key, value) -> Toploop.setvalue key value) values;
      Toploop.toplevel_env := env;
      stack := rest;
      Printf.printf "Removed %s. Files and process effects are unchanged.\n" title; true)
  | _ -> failwith "Unknown notebook operation"

let report exn =
  try Location.report_exception Format.err_formatter exn
  with _ -> prerr_endline (Printexc.to_string exn)

(* Reserve the original pipes for control messages. Evaluated code and Shexp
   children see null stdin and the same per-call output file as a Bash call. *)
external dup2 : Unix.file_descr -> Unix.file_descr -> unit = "freehands_redirect"

let redirect file dest =
  let fd = Unix.openfile file [Unix.O_WRONLY; Unix.O_CREAT; Unix.O_TRUNC] 0o600 in
  dup2 fd dest; Unix.close fd

let serve () =
  let input = Unix.in_channel_of_descr (Unix.dup ~cloexec:true Unix.stdin) in
  let reply = Unix.out_channel_of_descr (Unix.dup ~cloexec:true Unix.stdout) in
  let null = Unix.openfile Filename.null [Unix.O_RDONLY] 0 in
  dup2 null Unix.stdin; Unix.close null;
  let cwd = Sys.getcwd () in
  initialize ();
  if not (execute ~show:false (Interfaces.prelude ^ ";;")) then failwith "Cannot load notebook prelude";
  output_byte reply 2; flush reply;
  try while true do
    let request = Yojson.Safe.from_string (input_line input) in
    let path = Yojson.Safe.Util.(member "output" request |> to_string) in
    redirect path Unix.stdout;
    dup2 Unix.stdout Unix.stderr;
    Sys.chdir cwd;
    Yojson.Safe.Util.(member "env" request |> to_list |> List.iter (function
      | `List [`String key; `String value] -> Unix.putenv key value
      | _ -> failwith "Invalid command environment"));
    let ok = try handle request with exn -> report exn; false in
    Format.pp_print_flush Format.std_formatter ();
    Format.pp_print_flush Format.err_formatter ();
    flush_all ();
    redirect Filename.null Unix.stdout;
    dup2 Unix.stdout Unix.stderr;
    output_byte reply (if ok then 0 else 1); flush reply
  done with End_of_file -> ()

let () = try serve () with exn -> report exn; exit 1
