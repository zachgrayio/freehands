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

(* Enable source locations for notebook code, not the generated prelude.
   The bytecode toplevel prints its saved backtrace after print_out_phrase.
   Filter only that trace, never text printed by a cell or a subprocess. *)
let enable_cell_locations () =
  Clflags.debug := true;
  let print = !Toploop.print_out_phrase in
  Toploop.print_out_phrase := (fun fmt outcome ->
    print fmt outcome;
    match outcome, !Topcommon.backtrace with
    | Outcometree.Ophr_exception _, Some trace ->
      let lines = String.split_on_char '\n' trace
        |> List.filter (fun line -> not (String.ends_with ~suffix:"at unknown location" line
          || String.ends_with ~suffix:"from unknown location" line)) in
      Topcommon.backtrace := Some (String.concat "\n" lines)
    | _ -> ())

let phrase lexbuf =
  Location.init lexbuf "cell";
  let phrase = Parse.toplevel_phrase lexbuf in
  if Lexer.token lexbuf <> Parser.EOF then failwith "Submit one phrase ending in ;;";
  match phrase with
  | Parsetree.Ptop_dir _ -> failwith "Toplevel directives are not supported"
  | Ptop_def items -> items

(* Expand a top-level library load before typing so the rest of the same
   phrase can refer to Session. Never match strings or nested function bodies. *)
let expand_library item =
  let open Parsetree in
  let load = function
    | { pexp_desc = Pexp_apply ({ pexp_desc = Pexp_ident {txt = Lident "load_library"; _}; _ },
          [Nolabel, { pexp_desc = Pexp_construct ({txt = Lident "()"; _}, None); _ }]); _ } -> true
    | _ -> false in
  let library () =
    let path = Filename.concat (Sys.getenv "FREEHANDS_SESSION") "session.ml" in
    let contents = In_channel.with_open_bin path In_channel.input_all in
    phrase (Lexing.from_string ("module Session = struct\n" ^ contents ^ "\nend;;")) in
  match item.pstr_desc with
  | Pstr_eval (expr, []) when load expr -> library ()
  | Pstr_eval ({pexp_desc = Pexp_sequence (first, rest); _}, attrs) when load first ->
    library () @ [Ast_helper.Str.eval ~attrs rest]
  | _ -> [item]

let parse source =
    let items = phrase (Lexing.from_string source) |> List.concat_map expand_library in
  let open Ppxlib.Selected_ast in
    Parsetree.Ptop_def (items |> of_ocaml Structure |> Ppxlib.Driver.map_structure |> to_ocaml Structure)

let execute ~show source = Toploop.execute_phrase show Format.std_formatter (parse source)

(* Toploop stores ordinary values by name, not identifier. Save the values as
   well as the typing environment so a pop restores shadowed bindings. Never
   replay cells or roll back file writes and mutations of pre-existing objects. *)
let bindings initial env =
  (* Ordinary modules and exceptions usually have unique runtime keys. An
     include or recursive definition can instead reuse an earlier key. Do
     not look up absent module aliases or persistent compilation units. *)
  let rec runtime acc = function
    | summary when summary == initial -> acc
    | Env.Env_empty -> acc
    | Env_module (prev, id, Types.Mp_present, _)
    | Env_extension (prev, id, _) | Env_class (prev, id, _) ->
      let key = Translmod.toplevel_name id in
      runtime ((key, Toploop.getvalue key) :: acc) prev
    | Env_value (prev, _, _) | Env_module (prev, _, _, _) | Env_type (prev, _, _)
    | Env_modtype (prev, _, _) | Env_cltype (prev, _, _) | Env_open (prev, _)
    | Env_functor_arg (prev, _) | Env_constraints (prev, _) | Env_copy_types prev
    | Env_persistent (prev, _) | Env_value_unbound (prev, _, _)
    | Env_module_unbound (prev, _, _) -> runtime acc prev
  in
  Env.fold_values (fun _ path desc acc -> match path, desc.Types.val_kind with
    | Path.Pident id, Types.Val_reg ->
      let key = Translmod.toplevel_name id in
      (key, Toploop.getvalue key) :: acc
    | _ -> acc) None env (runtime [] (Env.summary env))

let stack = ref []

let evaluate initial description code =
  let env = !Toploop.toplevel_env in
  let values = bindings initial env in
  let ok = execute ~show:true code in
  if ok then begin
    (* Later cells are popped first. Only runtime slots overwritten by this
       cell need restoring; the old environment hides newly introduced names. *)
    let changed = List.filter (fun (key, value) -> Toploop.getvalue key != value) values in
    stack := (description, env, changed) :: !stack
  end;
  ok

(* A private snapshot for the local inspector. Never run a printer on an
   arbitrary user object or traverse containers, closures or lazy values. *)
let environment initial =
  let env = !Toploop.toplevel_env in
  let seen = Hashtbl.create 32 and rows = ref [] in
  let add group id detail =
    let name = Ident.name id in
    let key = (if group = "Functions" then "Values" else group), name in
    if not (Hashtbl.mem seen key) then begin
      Hashtbl.add seen key ();
      let info = try detail () with _ -> "" in
      let clip s =
        if String.length s <= 160 then s else
        let rec boundary i =
          if i > 0 && Char.code s.[i] land 0xc0 = 0x80 then boundary (i-1) else i
        in String.sub s 0 (boundary 157) ^ "..."
      in
      rows := `List [`String group; `String (clip name); `String (clip info)] :: !rows
    end
  in
  let value id ty =
    let kind = Types.get_desc ty in
    let group = match kind with Types.Tarrow _ -> "Functions" | _ -> "Values" in
    add group id (fun () ->
      let typ = Format.asprintf "%a" Printtyp.type_scheme ty in
      match kind with
      | Types.Tconstr (path, _, _) when List.exists (Path.same path)
          [Predef.path_int; Predef.path_float; Predef.path_bool; Predef.path_char] ->
        let obj = Toploop.getvalue (Translmod.toplevel_name id) in
        typ ^ " = " ^ Format.asprintf "%a" (Toploop.print_value env obj) ty
      | _ -> typ)
  in
  let rec walk summary =
    if summary != initial && Hashtbl.length seen < 512 then match summary with
    | Env.Env_empty -> ()
    | Env_value (prev, id, d) -> value id d.Types.val_type; walk prev
    | Env_module (prev, id, _, _) -> add "Modules" id (fun () -> ""); walk prev
    | Env_type (prev, id, _) -> add "Types" id (fun () -> ""); walk prev
    | Env_extension (prev, _, _) | Env_modtype (prev, _, _) | Env_class (prev, _, _)
    | Env_cltype (prev, _, _) | Env_open (prev, _) | Env_functor_arg (prev, _)
    | Env_constraints (prev, _) | Env_copy_types prev | Env_persistent (prev, _)
    | Env_value_unbound (prev, _, _) | Env_module_unbound (prev, _, _) -> walk prev
  in
  Printtyp.wrap_printing_env ~error:true env (fun () -> walk (Env.summary env));
  `List !rows

let pop () =
  match !stack with
  | [] -> None
  | (title, env, values) :: rest ->
    List.iter (fun (key, value) -> Toploop.setvalue key value) values;
    Toploop.toplevel_env := env;
    stack := rest;
    Some title

let handle initial request =
  let open Yojson.Safe.Util in
  let field name = member name request |> to_string in
  match field "action" with
  (* Disposable workers need neither pop history nor inspector snapshots. *)
  | "inspect" -> execute ~show:true (field "code")
  | "eval" -> evaluate initial (field "description") (field "code")
  | "stack" ->
    List.iteri (fun i (title, _, _) -> Printf.printf "#%d %s\n" (i+1) title) (List.rev !stack);
    Printf.printf "%d cells\n" (List.length !stack); true
  | "pop" -> (match pop () with
    | None -> print_endline "Notebook is empty"; false
    | Some title ->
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

(* Drain even after overflow or a failed write: a blocked producer cannot
   finish its cell. Check the limit before buffering or writing to disk. *)
let pipe_output emit produce =
  let reader, writer = Unix.pipe ~cloexec:true () in
  let limit = 4 * 1024 * 1024 in
  let remaining = ref limit and error = ref None and finished = Atomic.make false in
  (* Allocate before starting the cell: the drain thread shares its GC
     counters, so a late buffer allocation can skew user measurements. *)
  let chunk = Bytes.create 65536 in
  let drain () =
    (* A descendant can inherit the writer. The supervisor cannot clean it up
       until we reply, so after the producer returns only drain pending data. *)
    let rec loop pending =
      let stopping = Atomic.get finished in
      if pending < limit then
        match Unix.select [reader] [] [] (if stopping then 0. else 0.01) with
        | exception Unix.Unix_error (Unix.EINTR, _, _) -> loop pending
        | [], _, _ -> if not stopping then loop pending
        | _ ->
          match Unix.read reader chunk 0 (Bytes.length chunk) with
          | 0 -> ()
          | exception Unix.Unix_error (Unix.EINTR, _, _) -> loop pending
          | n ->
            if !error = None && !remaining >= 0 then (
              remaining := !remaining - n;
              if !remaining >= 0 then (try emit chunk 0 n with exn -> error := Some exn));
            loop (if stopping then pending + n else 0)
    in
    (try loop 0 with exn -> error := Some exn);
    Unix.close reader in
  let thread = Thread.create drain () in
  let result = Fun.protect ~finally:(fun () -> Atomic.set finished true; Unix.close writer; Thread.join thread)
    (fun () -> produce writer) in
  Option.iter raise !error;
  result, !remaining < 0

let capture_output produce =
  let buf = Buffer.create 4096 in
  let result, overflow = pipe_output (Buffer.add_subbytes buf) produce in
  if overflow then failwith "Command output exceeds 4 MiB";
  result, Buffer.contents buf

(* Protocol v1: a big-endian byte count followed by one UTF-8 JSON object. *)
let receive input =
  let n = input_binary_int input in
  if n < 0 || n > 16 * 1024 * 1024 then failwith "Invalid host frame";
  Yojson.Safe.from_string (really_input_string input n)

let send reply fields =
  let s = Yojson.Safe.to_string (`Assoc fields) in
  if String.length s > 2_000_000 then failwith "Oversized notebook frame";
  output_binary_int reply (String.length s);
  output_string reply s;
  flush reply

(* A synchronous subrequest on the existing private pipes. Ordinary stdout
   and stdin remain redirected, including in jobs and Shexp subprocesses. *)
let notebook_rpc input reply =
  (* Only the evaluator owns the request stream. A thread surviving a cell
     could otherwise consume the next cell as its reply or interleave frames. *)
  let owner = Thread.id (Thread.self ()) and pid = Unix.getpid () in
  fun (request : string) ->
    if Thread.id (Thread.self ()) <> owner || Unix.getpid () <> pid then
      invalid_arg "Use job helpers on the notebook evaluation thread";
    if String.length request > 1_000_000 then invalid_arg "Job request too large";
    send reply ["type", `String "job"; "request", Yojson.Safe.from_string request];
    let result = receive input in
    if Yojson.Safe.Util.member "type" result <> `String "job_result" then
      failwith "Invalid job result";
    Yojson.Safe.to_string (Yojson.Safe.Util.member "result" result)

(* Unix.putenv cannot remove a variable. Restore absence as well as values,
   including changes made by a failed cell, not just harness overrides. *)
external unsetenv : string -> unit = "freehands_unsetenv"
let environment_vars () =
  let vars = Hashtbl.create 64 in
  Array.iter (fun entry -> match String.index_opt entry '=' with
    | None | Some 0 -> () (* Windows drive pseudo-variables *)
    | Some i ->
      let name = String.sub entry 0 i in
      let key = if Sys.win32 then String.uppercase_ascii name else name in
      Hashtbl.replace vars key (name, String.sub entry (i+1) (String.length entry-i-1)))
    (Unix.environment ());
  vars

let restore_vars baseline =
  let current = environment_vars () in
  Hashtbl.iter (fun key (name,_) ->
    if not (Hashtbl.mem baseline key) then unsetenv name) current;
  Hashtbl.iter (fun key (name,value) ->
    match Hashtbl.find_opt current key with
    | Some (_,v) when value = v -> ()
    | _ -> Unix.putenv name value) baseline

(* Only foreground commands descend from this isolated worker. Managed
   builds run under separate supervisors and are never waited for here. *)
let rec children_alive () =
  match Unix.waitpid [Unix.WNOHANG] (-1) with
  | 0, _ -> true
  | _ -> children_alive ()
  | exception Unix.Unix_error (Unix.ECHILD, _, _) -> false
  | exception Unix.Unix_error (Unix.EINTR, _, _) -> children_alive ()

(* As in the Rust workers, use verified child pidfds for detached or
   stubborn helpers. Only waitpid can confirm successful cleanup. *)
external signal_helpers : force:bool -> unit = "freehands_signal_helpers"

let drain_helpers () =
  (* setsid before exec makes the worker PID its private group ID. Never
     signal individual PIDs from a stale census, or the caller's group. *)
  let pid = Unix.getpid () in
  if pid <= 1 then failwith "Invalid notebook process group";
  let previous = Sys.signal Sys.sigterm Sys.Signal_ignore in
  Fun.protect ~finally:(fun () -> Sys.set_signal Sys.sigterm previous)
    (fun () -> Unix.kill (-pid) Sys.sigterm);
  signal_helpers ~force:false;
  let rec reap attempts =
    if children_alive () then begin
      if attempts = 0 then failwith "Notebook helper did not exit";
      if attempts <= 10 then signal_helpers ~force:true;
      Unix.sleepf 0.01; reap (attempts - 1)
    end in
  reap 25

(* The byte lexer can quote just the first byte of an illegal character.
   Repair the message as well as its range before encoding a UTF-8 frame. *)
let diagnostic_text text =
  let out = Buffer.create 128 in
  let rec copy i =
    if i < String.length text && Buffer.length out <= 4092 then begin
      let d = String.get_utf_8_uchar text i in
      Buffer.add_utf_8_uchar out (Uchar.utf_decode_uchar d);
      copy (i + Uchar.utf_decode_length d)
    end in
  copy 0; Buffer.contents out

(* A separate process parses just one draft. No prelude, rewriters, typing,
   directives, evaluation or access to the live notebook. Offsets are bytes. *)
let check source =
  let lexbuf = Lexing.from_string source in
  let result = try ignore (phrase lexbuf); `List [] with exn ->
    let loc, message = match Location.error_of_exn exn with
      | Some (`Ok err) ->
        let report = Format.asprintf "%a" Location.print_report err in
        let lines = String.split_on_char '\n' report in
        let msg = List.find_opt (String.starts_with ~prefix:"Error:") lines in
        err.main.loc, Option.value msg ~default:"Syntax error"
      | _ -> Location.curr lexbuf, (match exn with Failure msg -> msg | _ -> "Syntax error")
    in
    let len = String.length source in
    let rec boundary step i =
      if i > 0 && i < len && Char.code source.[i] land 0xc0 = 0x80
      then boundary step (i + step) else i in
    let start = boundary (-1) (min len (max 0 loc.loc_start.pos_cnum)) in
    let stop = boundary 1 (min len (max start loc.loc_end.pos_cnum)) in
    let message = if start >= String.length source && not (String.ends_with ~suffix:";;" (String.trim source))
      then "Incomplete phrase · end with ;;" else message in
    `List [`Assoc ["start", `Int start; "end", `Int stop; "message", `String (diagnostic_text message)]]
  in result

let with_cell_output path f =
  Out_channel.with_open_gen [Open_wronly; Open_creat; Open_trunc; Open_binary] 0o600 path (fun out ->
    pipe_output (output out) (fun writer ->
      dup2 writer Unix.stdout;
      dup2 Unix.stdout Unix.stderr;
      Fun.protect ~finally:(fun () ->
        redirect Filename.null Unix.stdout;
        dup2 Unix.stdout Unix.stderr) f))

let serve () =
  let input = Unix.in_channel_of_descr (Unix.dup ~cloexec:true Unix.stdin) in
  let reply = Unix.out_channel_of_descr (Unix.dup ~cloexec:true Unix.stdout) in
  let null = Unix.openfile Filename.null [Unix.O_RDONLY] 0 in
  dup2 null Unix.stdin; Unix.close null;
  let cwd = Sys.getcwd () and baseline = environment_vars () in
  (* Startup failures must use a bounded, framed diagnostic rather than
     disappearing into the detached worker's null stderr. *)
  dup2 Unix.stderr Unix.stdout;
  let diagnostics = Buffer.create 256 in
  let preload source =
    let fmt = Format.formatter_of_buffer diagnostics in
    let ok = Toploop.execute_phrase false fmt (parse source) in
    Format.pp_print_flush fmt ();
    ok in
  let fingerprint text =
    if String.length text > 256 * 1024 then "" else
    let hash = String.fold_left (fun h c ->
      Int64.mul (Int64.logxor h (Int64.of_int (Char.code c))) 0x100000001b3L)
      0xcbf29ce484222325L text in
    Printf.sprintf "%Lu" hash in
  let writes = ref [] and truncated = ref false in
  let written path text =
    try
      if List.length !writes >= 32 then truncated := true else
      let path = Unix.realpath path in
      if String.length path > 4096 || not (String.is_valid_utf_8 path) then truncated := true
      else writes := (`String path, `String (fingerprint text)) :: !writes
    with _ -> truncated := true in
  let startup () =
  initialize ();
  (* Publish a typed binding before compiling the prelude. Like pop, install
     its actual runtime value in the toplevel's table, not in user source. *)
  if not (preload "let notebook_rpc : string -> string = fun _ -> failwith \"No runner\";;")
    then failwith "Cannot initialize notebook RPC";
  Toploop.setvalue "notebook_rpc" (Obj.repr (notebook_rpc input reply));
  if not (preload "let capture_output : (Unix.file_descr -> 'a) -> 'a * string = fun _ -> failwith \"No pipe\";;")
    then failwith "Cannot initialize bounded capture";
  Toploop.setvalue "capture_output" (Obj.repr capture_output);
  if not (preload "let notebook_written : string -> string -> unit = fun _ _ -> ();;")
    then failwith "Cannot initialize notebook writes";
  Toploop.setvalue "notebook_written" (Obj.repr written);
  if not (preload (Interfaces.prelude ^ ";;")) then failwith "Cannot load notebook prelude";
  Env.summary !Toploop.toplevel_env in
  let hello = receive input in
  if Yojson.Safe.Util.member "protocol" hello <> `Int 1 then failwith "Invalid protocol";
  (match Yojson.Safe.Util.member "type" hello with
   | `String "prompt" ->
     send reply ["type", `String "prompt"; "name", `String "ocaml"; "protocol", `Int 1;
       "instructions", `String Interfaces.prompt; "jobs", `String Interfaces.jobs]; exit 0
   | `String "initialize" -> ()
   | _ -> failwith "Invalid initialization");
  let checking = Yojson.Safe.Util.member "check_only" hello = `Bool true in
  let initial = try if checking then Env.Env_empty else startup () with exn ->
    let message = try Format.asprintf "%a" Location.report_exception exn
      with _ -> Printexc.to_string exn in
    let message = Buffer.contents diagnostics ^ message in
    let length = min (String.length message) 8192 in
    send reply ["type", `String "error"; "message", `String (String.sub message 0 length)]; exit 1
  in
  if not checking then enable_cell_locations ();
  send reply ["type", `String "ready"; "name", `String "ocaml"; "protocol", `Int 1;
    "capabilities", `Assoc ["persistent", `Bool true; "inspect", `Bool true; "bindings", `Bool true;
      "stack", `Bool true; "pop", `Bool true; "managed_jobs", `Bool true; "diagnostics", `Bool true]];
  if checking then begin
    let request = receive input in
    if Yojson.Safe.Util.member "type" request <> `String "check" then failwith "Expected check";
    let code = Yojson.Safe.Util.(member "code" request |> to_string) in
    send reply ["type", `String "diagnostics"; "errors", check code]
  end else try while true do
    let rec next () =
      let msg = receive input in
      match Yojson.Safe.Util.member "type" msg with
      | `String "drain" when not Sys.win32 ->
        drain_helpers (); send reply ["type", `String "drained"]; next ()
      | `String "execute" -> msg
      | _ -> failwith "Unexpected host request" in
    let request = next () in
    let path = Yojson.Safe.Util.(member "output" request |> to_string) in
    let ok, overflow = with_cell_output path (fun () ->
      Sys.chdir cwd;
      let overrides = Yojson.Safe.Util.(member "env" request |> to_list |> List.map (function
        | `List [`String key; `String value] -> key,value
        | _ -> failwith "Invalid command environment")) in
      let ok = Fun.protect ~finally:(fun () -> restore_vars baseline)
        (fun () ->
          List.iter (fun (key,value) -> Unix.putenv key value) overrides;
          try handle initial request with exn -> report exn; false) in
      Format.pp_print_flush Format.std_formatter ();
      Format.pp_print_flush Format.err_formatter ();
      if not ok && Yojson.Safe.Util.member "action" request = `String "eval" then
        print_endline "Cell failed. New bindings were not saved; side effects may persist.";
      flush_all ();
      ok) in
    if overflow then (
      if ok && Yojson.Safe.Util.member "action" request = `String "eval" then ignore (pop ());
      Out_channel.with_open_bin path (fun out -> output_string out "Cell output exceeds 4 MiB\n"));
    let ok = ok && not overflow in
    let snapshot =
      if Yojson.Safe.Util.member "action" request = `String "inspect" then `List []
      else try environment initial with _ -> `List [] in
    (* Darwin's supervisor must stop detached direct children before we
       reap them on Drain. Exiting here would reparent them to launchd. *)
    if not Sys.win32 && children_alive () && Config.system <> "macosx" then
      drain_helpers ();
    let extra = if !writes = [] && not !truncated then [] else
      let paths, fingerprints = List.split (List.rev !writes) in
      ["writes", `Assoc ["paths", `List paths; "fingerprints", `List fingerprints;
                          "truncated", `Bool !truncated]] in
    writes := []; truncated := false;
    send reply (["type", `String "completed"; "status", `Int (if ok then 0 else 1);
      "depth", `Int (List.length !stack); "bindings", snapshot] @ extra)
  done with End_of_file -> ()

let () = try serve ()
with exn -> report exn; exit 1
