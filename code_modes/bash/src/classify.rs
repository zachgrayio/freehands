//! Scheduling hint, not a sandbox. Unknown syntax or options that can run
//! another program or write a file must take the ordinary serial path.
use ast::{
    Command, CommandPrefixOrSuffixItem as Item, IoFileRedirectKind as Kind,
    IoFileRedirectTarget as Target, IoRedirect,
};
use brush_parser::{Parser, ParserOptions, ast, unquote_str};

pub(crate) fn is_parallel_read_safe(command: &str) -> bool {
    // Bound parser work (including nesting) before invoking the recursive grammar.
    if command.len() > 2048
        || command.contains(['$', '`', '\0'])
        || command.matches(['(', '{']).count() > 8
        || command.as_bytes().windows(2).any(|pair| pair == b"\\\n")
        || command.to_ascii_lowercase().contains("transcript.json")
    {
        return false;
    }
    Parser::new(command.as_bytes(), &ParserOptions::default())
        .parse_program()
        .is_ok_and(|p| !p.complete_commands.is_empty() && p.complete_commands.iter().all(read_list))
}

fn read_list(list: &ast::CompoundList) -> bool {
    list.0.iter().all(|item| {
        matches!(item.1, ast::SeparatorOperator::Sequence)
            && (&item.0).into_iter().all(|(_, pipe)| {
                pipe.seq.iter().all(|cmd| match cmd {
                    Command::Simple(simple) => read_simple(simple),
                    Command::Compound(ast::CompoundCommand::Subshell(sub), redirects) => {
                        redirects.as_ref().is_none_or(|r| r.0.iter().all(sink))
                            && read_list(&sub.list)
                    }
                    _ => false,
                })
            })
    })
}

fn sink(r: &IoRedirect) -> bool {
    match r {
        IoRedirect::File(_, Kind::Write | Kind::Append, Target::Filename(w))
        | IoRedirect::OutputAndError(w, _) => w.value == "/dev/null",
        IoRedirect::File(_, Kind::DuplicateOutput, Target::Fd(1 | 2)) => true,
        IoRedirect::File(_, Kind::DuplicateOutput, Target::Duplicate(w)) => {
            matches!(w.value.as_str(), "1" | "2")
        }
        _ => false,
    }
}

// A quote at each end is not enough: 'foo'*'bar' still expands.
fn fully_quoted(raw: &str) -> bool {
    let Some(quote @ ('\'' | '"')) = raw.chars().next() else {
        return false;
    };
    raw[1..]
        .strip_suffix(quote)
        .is_some_and(|s| !s.contains(quote))
}

fn read_simple(cmd: &ast::SimpleCommand) -> bool {
    let Some(name) = &cmd.word_or_name else {
        return false;
    };
    let mut args = Vec::new();
    for item in cmd
        .prefix
        .iter()
        .flat_map(|p| &p.0)
        .chain(cmd.suffix.iter().flat_map(|s| &s.0))
    {
        match item {
            Item::IoRedirect(r) if sink(r) => (),
            Item::Word(w) => {
                // Do not let shell expansion manufacture an option after validation.
                let raw = w.value.as_str();
                if raw.contains(['*', '?', '[', '{']) && !fully_quoted(raw) {
                    return false;
                }
                let word = unquote_str(raw);
                if word.to_ascii_lowercase().contains("transcript.json") {
                    return false;
                }
                args.push(word);
            }
            _ => return false,
        }
    }
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let a = args.as_slice();
    match name.value.as_str() {
        "cd" | "pwd" | "echo" | "printf" | "true" | "false" | "test" | "[" | "which" | "sleep"
        | "cat" | "head" | "tail" | "nl" | "ls" | "stat" | "wc" | "grep" | "egrep" | "fgrep"
        | "jq" | "cut" | "tr" => true,
        "command" => matches!(a, ["-v", ..]),
        "file" => a.iter().all(|s| !short(s, 'C') && !s.starts_with("--comp")),
        "tree" => a.iter().all(|s| !short(s, 'o')),
        "rg" => a
            .iter()
            .all(|s| !s.starts_with("--pre") && !s.starts_with("--hostname-bin")),
        "fd" => a
            .iter()
            .all(|s| !short(s, 'x') && !short(s, 'X') && !s.starts_with("--exec")),
        "find" => a.iter().all(|s| {
            !matches!(
                *s,
                "-exec"
                    | "-execdir"
                    | "-ok"
                    | "-okdir"
                    | "-delete"
                    | "-fprint"
                    | "-fprint0"
                    | "-fprintf"
                    | "-fls"
            )
        }),
        "diff" => a
            .iter()
            .all(|s| !s.starts_with("--to") && !s.starts_with("--output")),
        "sort" => a
            .iter()
            .all(|s| !short(s, 'o') && !s.starts_with("--o") && !s.starts_with("--comp")),
        // A second positional operand is an output file.
        "uniq" => a.iter().all(|s| matches!(*s, "-c" | "-d" | "-u")),
        // Only a literal print range. Other scripts can write or execute commands.
        "sed" => {
            matches!(a, ["-n", range, ..] if range.strip_suffix('p').is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit() || b == b','))
            && a[2..].iter().all(|s| !s.starts_with('-')))
        }
        "awk" => {
            matches!(a, [script, ..] if !script.starts_with('-') && !script.contains(['>', '|', '<']) && !script.contains("system") && !script.contains('@') && a[1..].iter().all(|s| !s.starts_with('-')))
        }
        "git" => git_read(a),
        _ => false,
    }
}

fn short(arg: &str, flag: char) -> bool {
    arg.starts_with('-') && !arg.starts_with("--") && arg.contains(flag)
}

fn git_read(mut args: &[&str]) -> bool {
    loop {
        match args {
            ["--no-pager", rest @ ..] | ["-C", _, rest @ ..] => args = rest,
            ["-c", setting, rest @ ..]
                if setting.starts_with("color.ui=") || setting.starts_with("core.quotepath=") =>
            {
                args = rest
            }
            _ => break,
        }
    }
    let Some((&sub, rest)) = args.split_first() else {
        return false;
    };
    match sub {
        "branch" | "tag" => rest.iter().all(|s| {
            matches!(
                *s,
                "--list" | "-l" | "-a" | "-r" | "-v" | "-vv" | "--show-current"
            )
        }),
        "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" | "blame" | "cat-file"
        | "merge-base" | "describe" => rest.iter().all(|s| {
            !s.starts_with("--out")
                && !s.starts_with("--ext")
                && !s.starts_with("--textconv")
                && !s.starts_with("--filters")
                && !s.starts_with("--open-files-in-pager")
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_parallel_read_safe as read;
    #[test]
    #[ignore = "run this timing check alone, without concurrent builds or process-heavy undo tests"]
    fn typical_pipeline_latency() {
        // Use individual timings so a scheduler pause only affects one sample.
        let mut samples = [std::time::Duration::ZERO; 101];
        for sample in &mut samples {
            let start = std::time::Instant::now();
            assert!(read("cd src && rg foo 2>/dev/null | sort | head -n 20"));
            *sample = start.elapsed();
        }
        samples.sort_unstable();
        let median = samples[samples.len() / 2];
        eprintln!("Median classification time: {median:?}");
        assert!(median < std::time::Duration::from_millis(1));
    }
    #[test]
    fn reads() {
        for s in [
            "cd src && rg -n \"foo\" 2>/dev/null | sort | head -n 20",
            "cat x 2>&1",
            "cat x 1>&2",
            "cat x >/dev/null",
            "rg \"rm -rf\" src/",
            "rg \"[0-9]+\" src/",
            "(pwd; ls) || true",
            "rg 'rm -rf' src/",
            "sed -n '1,10p' src/lib.rs",
            "find . -name '*.rs'",
            "git -C src --no-pager log -1",
            "git diff",
            "git branch --show-current",
            "sleep 0.3",
        ] {
            assert!(read(s), "expected a read: {s}");
        }
    }
    #[test]
    fn barriers() {
        for s in [
            "",
            "cat 'bad",
            "cat x; rm y",
            "cat a | tee b",
            "ls &",
            "ls >out",
            "cat x 2>>x",
            "git diff --output=x",
            "git checkout x",
            "git branch new",
            "git tag v1",
            "git -c alias.a=foo a",
            "sed -n 'w out' x",
            "sed -i 's/x/y/' a",
            "find . -delete",
            "find . -exec rm {} +",
            "fd -X rm",
            "rg --pre=foo x",
            "rg --hostname-bin=foo x",
            "sort ''*''",
            "git log --output=out",
            "cat >|out",
            "cat &>out",
            "cat <>out",
            "cat $ASSISTANT_SESSION",
            "cat 'transcript'.json",
            "cat >(tee out)",
            "sort -o x",
            "sort '--output=x'",
            "uniq a b",
            "cat $FREEHANDS_SESSION",
            "cat transcript.json",
            "echo $(pwd)",
            "cat <(pwd)",
            "python -c x",
            "echo `pwd`",
            "f() { pwd; }",
            "echo ok\nrm x",
            "ls &&",
            "awk 'BEGIN {system(\"x\")}'",
        ] {
            assert!(!read(s), "expected a barrier: {s}");
        }
        assert!(!read(&format!("cat {}", "x".repeat(2045))));
    }
}
