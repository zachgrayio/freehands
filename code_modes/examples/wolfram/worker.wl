(* Freehands protocol v1. Only the code field is Wolfram Language source. *)
Begin["Freehands`Private`"];
$HistoryLength = 0;
lib = FileNameJoin[{DirectoryName[$InputFileName], "pipe.so"}];
protect = ForeignFunctionLoad[lib, "protect_pipes", {} -> "CInt"];
If[protect[] =!= 1, Exit[1]];
transfer = ForeignFunctionLoad[lib, "transfer",
    {"CInt", "OpaqueRawPointer", "CInt"} -> "CInt"];

receive[n_, header_:False] := Module[{buf, status},
    buf = RawMemoryAllocate["UnsignedInteger8", n];
    status = transfer[0, buf, n];
    If[header && status === 0, Exit[0]];
    If[status =!= 1, Exit[1]];
    RawMemoryImport[buf, {"ByteArray", n}]
];
send[msg_] := Module[{bytes, n},
    bytes = ExportByteArray[msg, "RawJSON", "Compact" -> True];
    n = Length[bytes];
    If[!ByteArrayQ[bytes] || n > 2000000, Exit[1]];
    If[transfer[1, RawMemoryExport[ByteArray[IntegerDigits[n, 256, 4]]], 4] =!= 1 ||
       transfer[1, RawMemoryExport[bytes], n] =!= 1, Exit[1]]
];
fatal[text_] := (send[<|"type" -> "error", "message" -> text|>]; Exit[1]);
request[] := Module[{n, msg},
    n = FromDigits[Normal[receive[4, True]], 256];
    If[n < 1 || n > 16*1024^2, fatal["Invalid frame size"]];
    msg = ImportByteArray[receive[n], "RawJSON"];
    If[!AssociationQ[msg], fatal["Expected a JSON object"]];
    msg
];

(* Inspect definitions without evaluating delayed values or formatting objects. *)
SetAttributes[kind, HoldAllComplete];
kind[s_] := Which[DownValues[s] =!= {}, "Functions", OwnValues[s] =!= {}, "Values", True, None];
bindings[] := Module[{rows = {}, group},
    Do[
        If[StringLength[name] > 160, Continue[]];
        group = ToExpression["Global`" <> name, InputForm, kind];
        If[StringQ[group], AppendTo[rows, {group, name, ""}]];
        If[Length[rows] == 512, Break[]],
        {name, Names["Global`*"]}];
    rows
];

run[code_] := Module[{held, result},
    held = ToExpression[code, InputForm, HoldComplete];
    If[Head[held] =!= HoldComplete, Return[1]];
    result = Apply[CompoundExpression, held];
    If[result =!= Null, WriteString[First[$Output], ToString[result, InputForm], "\n"]];
    If[result === $Failed || result === $Aborted || FailureQ[result], 1, 0]
];

cell[msg_] := Module[{out, env, cwd, status = 1, current, extra, success},
    out = OpenWrite[msg["output"], CharacterEncoding -> "UTF-8", PageWidth -> Infinity];
    If[Head[out] =!= OutputStream, fatal["Cannot open cell output"]];
    env = GetEnvironment[];
    cwd = Directory[];
    SetEnvironment[Rule @@@ msg["env"]];
    (* Confine stray Break/Continue to this cell, not the protocol loop. *)
    Block[{$Output = {out}, $Messages = {out}, $Context = "Global`",
           $ContextPath = {"System`", "Global`"}},
        (* Tagged and untagged Throw use different Catch forms. Never turn a
           thrown integer into a protocol status. *)
        Do[
            status = CheckAbort[
                Replace[Catch[Catch[success[run[msg["code"]]], _, Null &]], {
                    success[n : (0 | 1)] :> n, _ :> (Print["Uncaught control flow"]; 1)}],
                Print["Evaluation aborted"]; 1],
            {1}]
    ];
    Close[out];
    current = GetEnvironment[];
    extra = Complement[Keys[current], Keys[env]];
    SetEnvironment[Join[Complement[env, current], (# -> None &) /@ extra]];
    Do[ResetDirectory[], {Length[DirectoryStack[]]}];
    If[Directory[] =!= cwd, fatal["Cannot restore workspace directory"]];
    send[<|"type" -> "completed", "status" -> status, "bindings" -> bindings[]|>]
];

hello = request[];
If[hello["protocol"] =!= 1, fatal["Expected protocol 1"]];
identity = <|"protocol" -> 1, "name" -> "wolfram"|>;
Switch[hello["type"],
    "prompt",
    send[Join[identity, <|"type" -> "prompt", "instructions" ->
        "Evaluate Wolfram Language in one persistent local kernel. Use exact inputs for Reduce, FindInstance and Minimize. Use semicolons between statements. Print and the last non-Null result are shown; end with ; to suppress the result. Export plots to files. No front end, interactive input or background processes. Errors do not roll back definitions. Use Clear to reset symbols. Verify models against the actual implementation."|>]];
    Exit[0],
    "initialize",
    send[Join[identity, <|"type" -> "ready", "pid" -> $ProcessID,
        "capabilities" -> <|"persistent" -> True, "bindings" -> True|>|>]],
    _, fatal["Expected prompt or initialize"]
];
While[True,
    msg = request[];
    If[msg["type"] === "drain",
        (* Some importers leave a converter running. The host verifies cleanup. *)
        Scan[LinkClose, Links[]];
        send[<|"type" -> "drained"|>]; Continue[]];
    If[msg["type"] =!= "execute" || msg["action"] =!= "eval" ||
       !StringQ[msg["code"]] || !StringQ[msg["output"]] ||
       !MatchQ[msg["env"], {{_String, _String}...}], fatal["Expected eval"]];
    cell[msg]
];
