(* Build-time only. Read interfaces with the same compiler that evaluates cells.
   The runtime never reads .cmi files from the workspace or the build machine. *)
let () =
  Out_channel.with_open_bin "interfaces.ml" (fun out ->
    Printf.fprintf out "let prompt = %S\nlet jobs = %S\n"
      (In_channel.with_open_bin "prompt.txt" In_channel.input_all)
      (In_channel.with_open_bin "jobs.txt" In_channel.input_all);
    Printf.fprintf out "let prelude = %S\nlet all = [|\n"
      (Printf.sprintf "let rg_bash_init = %S\n%s"
         (In_channel.with_open_bin "rg.bash" In_channel.input_all)
         (In_channel.with_open_bin "prelude.ml" In_channel.input_all));
    Array.iteri (fun i dir -> if i > 0 then (
      let files = Sys.readdir dir in
      Array.sort String.compare files;
      Array.iter (fun file -> if Filename.check_suffix file ".cmi" then (
        let cmi = Cmi_format.read_cmi (Filename.concat dir file) in
        Printf.fprintf out "  (%S, %S);\n" cmi.cmi_name (Marshal.to_string cmi [])
      )) files
    )) Sys.argv;
    output_string out "|]\n")
