//! Which shell commands only look, for a turn in `Access::Read`.
//!
//! A command line is read as the shell reads it, quotes and all, so `rg 'a|b'` is one command and `ls & rm x` is two.
//! What cannot be told from the line alone, such as `$(…)`, `$NAME` or a file written with `>`, counts as more than
//! looking.

/// Whether every command `line` runs only reads.
pub(super) fn only_reads(line: &str) -> bool {
    only_reads_in(line, cfg!(windows))
}

fn only_reads_in(line: &str, windows: bool) -> bool {
    commands(line, windows).is_some_and(|commands| !commands.is_empty() && commands.iter().all(|words| reads(words)))
}

/// Whether the shell puts something else in place of a `$` before `next`.
fn expands(next: Option<char>, quoted: bool) -> bool {
    next.is_some_and(|next| next.is_alphanumeric() || "_{([@*#?!$-".contains(next) || (!quoted && matches!(next, '\'' | '"')))
}

/// Past `/dev/null` at `at`, blanks before it allowed, when nothing more of a name follows it.
fn past_null(chars: &[char], mut at: usize) -> Option<usize> {
    while matches!(chars.get(at), Some(' ' | '\t')) {
        at += 1;
    }
    let end = at + "/dev/null".len();
    let named = chars.get(at..end)?.iter().copied().eq("/dev/null".chars());
    (named && word_ends(chars.get(end))).then_some(end)
}

fn word_ends(next: Option<&char>) -> bool {
    next.is_none_or(|next| next.is_whitespace() || ";|&".contains(*next))
}

/// The commands a shell line runs, each as its words without their quotes. None when it does something words do not
/// show: a substitution, a variable, a group, a file read or written by the shell itself.
fn commands(line: &str, windows: bool) -> Option<Vec<Vec<String>>> {
    let chars: Vec<char> = line.chars().collect();
    let mut commands = Vec::new();
    let mut words: Vec<String> = Vec::new();
    // The word being read, and whether any of it was quoted.
    let mut word: Option<(String, bool)> = None;
    let mut at = 0;
    while let Some(&ch) = chars.get(at) {
        at += 1;
        match ch {
            '\'' | '"' => {
                let (text, _) = word.get_or_insert_default();
                let from = at;
                loop {
                    let inside = *chars.get(at)?;
                    at += 1;
                    match inside {
                        _ if inside == ch => break,
                        '\\' if ch == '"' && !windows => match *chars.get(at)? {
                            '\n' => at += 1,
                            escaped @ ('$' | '`' | '"' | '\\') => {
                                text.push(escaped);
                                at += 1;
                            }
                            _ => text.push('\\'),
                        },
                        '`' if ch == '"' => return None,
                        '$' if ch == '"' && expands(chars.get(at).copied(), true) => return None,
                        _ => text.push(inside),
                    }
                }
                // Windows has shells that do not read these quotes alike: nothing in them may end a command.
                if windows && chars[from..at].iter().any(|inside| "&|;<>\n".contains(*inside)) {
                    return None;
                }
                word.get_or_insert_default().1 = true;
            }
            '\\' if !windows => {
                let escaped = *chars.get(at)?;
                at += 1;
                if escaped != '\n' {
                    word.get_or_insert_default().0.push(escaped);
                }
            }
            '$' if expands(chars.get(at).copied(), false) => return None,
            '`' | '(' | ')' | '<' => return None,
            '\u{2018}'..='\u{201f}' if windows => return None,
            '{' => {
                let group: String = chars[at..].iter().take_while(|next| !next.is_whitespace()).collect();
                if windows || group.contains(',') || group.contains("..") {
                    return None;
                }
                word.get_or_insert_default().0.push(ch);
            }
            // A comment, whose quotes mean nothing.
            '#' if word.is_none() => return None,
            '>' => {
                // `2` in `2>&1` is no word of the command.
                match word.take() {
                    Some((text, false)) if text.chars().all(|digit| digit.is_ascii_digit()) => {}
                    Some((text, _)) => words.push(text),
                    None => {}
                }
                at = if chars.get(at) == Some(&'&') {
                    (matches!(chars.get(at + 1), Some('1' | '2')) && word_ends(chars.get(at + 2))).then_some(at + 2)?
                } else {
                    past_null(&chars, at)?
                };
            }
            '&' | '|' | ';' | '\n' => {
                words.extend(word.take().map(|(text, _)| text));
                if ch == '&' && chars.get(at) == Some(&'>') {
                    at = past_null(&chars, at + 1)?;
                    continue;
                }
                if !words.is_empty() {
                    commands.push(std::mem::take(&mut words));
                }
            }
            _ if ch.is_whitespace() => words.extend(word.take().map(|(text, _)| text)),
            _ => word.get_or_insert_default().0.push(ch),
        }
    }
    words.extend(word.map(|(text, _)| text));
    if !words.is_empty() {
        commands.push(words);
    }
    Some(commands)
}

/// Whether one command only reads: a program that does, with no option that has it write a file or run another.
fn reads(words: &[String]) -> bool {
    let Some((program, args)) = words.split_first() else { return true };
    // Among an option's letters, such as `o` in `sort -uo file`.
    let letter = |letters: &str| args.iter().any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains(|ch| letters.contains(ch)));
    // An option's name or the start of it, which many programs take for the whole.
    let starts = |names: &[&str]| args.iter().any(|arg| names.iter().any(|name| arg.starts_with(name)));
    match program.as_str() {
        "cd" | "ls" | "pwd" | "cat" | "head" | "tail" | "wc" | "nl" | "stat" | "which" | "whereis" | "dirname" | "basename" | "realpath" | "readlink"
        | "grep" | "egrep" | "fgrep" | "cut" | "tr" | "diff" | "cmp" | "comm" | "echo" => true,
        // `-v` sets a variable, PATH among them.
        "printf" => !starts(&["-v"]),
        "rg" => !starts(&["--pre=", "--hostname-bin"]) && !args.iter().any(|arg| arg == "--pre"),
        "ag" | "ack" => !starts(&["--pag", "--out", "--ackrc"]),
        "fd" | "fdfind" => !letter("xX") && !starts(&["--exec"]),
        "sort" => !letter("o") && !starts(&["--o", "--co"]),
        // Its second file is the one it writes.
        "uniq" => args.iter().filter(|arg| !arg.starts_with('-')).count() < 2,
        "tree" => !letter("oR") && !starts(&["--o"]),
        "file" => !letter("C") && !starts(&["--c"]),
        "find" => !args
            .iter()
            .any(|arg| matches!(arg.as_str(), "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir") || arg.starts_with("-fprint") || arg.starts_with("-fls")),
        "sed" => sed_reads(args),
        "git" => git_reads(args),
        _ => false,
    }
}

fn git_reads(mut args: &[String]) -> bool {
    // Before the command: where to run and whether to page, and nothing that sets what git runs.
    let (command, rest) = loop {
        match args {
            [dir, _, more @ ..] if dir == "-C" => args = more,
            [page, more @ ..] if page == "--no-pager" || page == "-P" => args = more,
            [command, rest @ ..] => break (command.as_str(), rest),
            [] => return false,
        }
    };
    // `--output` writes a file, `--ext-diff` runs a program, and `git grep -O` opens one.
    let writes = |arg: &String| {
        (arg.starts_with("--o") && !matches!(arg.as_str(), "--oneline" | "--only-matching" | "--or" | "--others" | "--ours"))
            || arg.starts_with("--ext")
            || (command == "grep" && arg.starts_with('-') && !arg.starts_with("--") && arg.contains('O'))
    };
    if rest.iter().any(writes) {
        return false;
    }
    let only = |allowed: &[&str]| rest.iter().all(|arg| allowed.contains(&arg.as_str()));
    match command {
        "status" | "log" | "diff" | "show" | "rev-parse" | "rev-list" | "ls-files" | "ls-tree" | "blame" | "shortlog" | "describe" | "merge-base"
        | "cat-file" | "grep" => true,
        "reflog" => !rest.iter().any(|arg| matches!(arg.as_str(), "expire" | "delete" | "drop" | "write")),
        "branch" => rest.iter().all(|arg| {
            matches!(
                arg.as_str(),
                "-a" | "-r"
                    | "-v"
                    | "-vv"
                    | "-av"
                    | "-avv"
                    | "-rv"
                    | "-l"
                    | "--all"
                    | "--remotes"
                    | "--verbose"
                    | "--list"
                    | "--show-current"
                    | "--merged"
                    | "--no-merged"
                    | "--no-color"
            ) || arg.starts_with("--sort=")
                || arg.starts_with("--format=")
        }),
        "tag" => only(&["-l", "--list"]),
        "remote" => only(&["-v", "--verbose"]),
        "stash" => matches!(rest.first().map(String::as_str), Some("list" | "show")),
        _ => false,
    }
}

fn sed_reads(args: &[String]) -> bool {
    let mut scripts = Vec::new();
    let mut files = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-e" | "--expression" => match args.next() {
                Some(script) => scripts.push(script),
                None => return false,
            },
            "-n" | "-E" | "-r" | "-s" | "-u" | "-z" | "-nE" | "-En" | "-nr" | "-rn" | "--quiet" | "--silent" | "--regexp-extended" => {}
            _ if arg.starts_with('-') => return false,
            _ => files.push(arg),
        }
    }
    // Without `-e` the script is the first word that is no option.
    if scripts.is_empty() {
        scripts.extend(files.first());
    }
    !scripts.is_empty() && scripts.iter().all(|script| sed_script_reads(script).is_some())
}

/// Some when a sed script is made only of commands that print, drop or replace lines: not `w`, `r` or `e`.
fn sed_script_reads(script: &str) -> Option<()> {
    let mut rest = script.trim_start_matches([' ', ';', '\n']);
    while !rest.is_empty() {
        // The lines it is for: `10,20`, `/from/,/to/`, `$!`.
        loop {
            rest = rest.trim_start_matches(|ch: char| ch.is_ascii_digit() || " ,$!+~".contains(ch));
            let Some(pattern) = rest.strip_prefix('/') else { break };
            rest = sed_part(pattern, '/')?;
        }
        let command = rest.chars().next()?;
        rest = &rest[command.len_utf8()..];
        match command {
            'p' | 'd' | 'q' | '=' => {}
            's' => {
                let mark = rest.chars().next().filter(char::is_ascii_punctuation).filter(|mark| *mark != '\\')?;
                rest = sed_part(sed_part(&rest[1..], mark)?, mark)?;
                rest = rest.trim_start_matches(|ch: char| ch.is_ascii_digit() || "gpiI".contains(ch));
            }
            _ => return None,
        }
        let after = rest.trim_start_matches(' ');
        if !after.is_empty() && !after.starts_with([';', '\n']) {
            return None;
        }
        rest = after.trim_start_matches([' ', ';', '\n']);
    }
    Some(())
}

/// What follows a sed pattern or replacement that ends at `mark`. None when it does not end, or when it opens a `[`
/// it does not close: not every sed ends that one at the same `mark`.
fn sed_part(text: &str, mark: char) -> Option<&str> {
    let mut chars = text.char_indices();
    let mut open = false;
    while let Some((at, ch)) = chars.next() {
        match ch {
            '\\' => drop(chars.next()),
            _ if ch == mark => return (!open).then(|| &text[at + ch.len_utf8()..]),
            '[' if !open => {
                open = true;
                // A `]` that comes first is one of the characters.
                let inside = text[at + 1..].strip_prefix('^').unwrap_or(&text[at + 1..]);
                if inside.starts_with(']') {
                    return None;
                }
            }
            ']' => open = false,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_as_the_shell_reads_it() {
        let split = |line: &str| commands(line, false);
        let words = |lines: &[&[&str]]| Some(lines.iter().map(|words| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>()).collect::<Vec<_>>());
        assert_eq!(split(r#"rg "a|b" 'c;d' e\ f"#), words(&[&["rg", "a|b", "c;d", "e f"]]));
        assert_eq!(split("ls 2>&1 | wc -l"), words(&[&["ls"], &["wc", "-l"]]));
        assert_eq!(split("ls -d x 2>/dev/null; pwd &>/dev/null"), words(&[&["ls", "-d", "x"], &["pwd"]]));
        assert_eq!(split("a & b && c || d |& e\nf"), words(&[&["a"], &["b"], &["c"], &["d"], &["e"], &["f"]]));
        assert_eq!(split(r#"grep "foo$" x"#), words(&[&["grep", "foo$", "x"]]));
        assert_eq!(split("git show HEAD@{1}"), words(&[&["git", "show", "HEAD@{1}"]]));
        // A quoted 2 is a word, and what follows it a file for the shell to write.
        assert_eq!(split(r#"uniq a "2">/dev/null"#), words(&[&["uniq", "a", "2"]]));
        for unclear in [
            "echo 'open",
            "echo \"$HOME\"",
            "echo $x",
            "echo $'a'",
            "ls > a",
            "ls >/dev/nullx",
            "ls >&a",
            "(ls)",
            "cat < a",
            "find . -{delete,x}",
            "ls # '\nrm x '",
            "echo \"`ls`\"",
        ] {
            assert_eq!(split(unclear), None, "{unclear}");
        }
        // Where cmd or PowerShell may read the line, quotes hide nothing and a backslash escapes nothing.
        assert_eq!(commands(r#"echo ^" & del x ""#, true), None);
        assert_eq!(commands(r#"echo "\" & del x"#, true), words(&[&["echo", "\\"], &["del", "x"]]));
    }

    /// The searches agents write, each of which was once refused, and ended its whole task with it.
    #[test]
    fn ordinary_searches_only_read() {
        let quoted_separators = [
            "grep -nE 'fn git|fn git_with_timeout|fn gh' crates/umbratic-engine/src/providers.rs",
            r#"grep -n "fn preview\|files\.\|html" src/engine.rs | head -n 40"#,
            r#"rg -n "log_(error|warn|info)!" crates/umbratic-engine/src/"#,
            r##"grep -n "^    fn \|^fn \|#\[test\]" /p/local.rs | tail -n 60"##,
            r#"rg -n "^(pub )?(async )?(fn |struct Running)|config\.json" /p/providers.rs | head -n 120"#,
            "sed -n '10,20p;30p' a.rs",
        ];
        let portable = [
            "ls -la relay relay/src packages/app/src/remote tests/app/remote-*.test.mjs 2>&1",
            "ls -la src/remote/ relay/src/ 2>&1; ls -la relay/",
            "cd crates && git -C .. --no-pager log --oneline -5",
            "sed -n '/^fn a/,/^}/p' a.rs",
            "sed -E 's/[a-z]+/x/g' a.rs",
            "find . -name '*.rs' 2>/dev/null | sort -u",
            "echo '---'",
        ];
        for line in quoted_separators {
            assert!(only_reads_in(line, false), "{line}");
            // Windows shells do not agree on quotes around `|` or `;`, so these stay refused on Windows.
            assert!(!only_reads_in(line, true), "{line}");
        }
        for line in portable {
            assert!(only_reads_in(line, false), "{line}");
            assert!(only_reads_in(line, true), "{line}");
            assert!(only_reads(line), "{line}");
        }
    }

    #[test]
    fn what_writes_or_runs_another_program_is_no_reading() {
        for line in [
            "ls & rm -rf src",
            "ls &rm x",
            "echo 'a' | sh",
            "sort -o README.md /dev/null",
            "sort -uo a b",
            "sort --outp=a b",
            "sort --compress-program=./x a",
            "uniq a b",
            "fd . src -x rm",
            "fd . -HX rm",
            "fd . --exec-batch rm",
            "rg --pre ./x a",
            "rg --pre=./x a",
            "ag --pager ./x a",
            "tree -o a",
            "file -C -m a",
            "printf -v PATH /tmp/evil",
            "sed -n 'w a' b",
            "sed 's/a/b/w c' d",
            "sed 's/a/touch x/e' d",
            "sed '1e touch x' d",
            "sed -n '/a/w b' c",
            "sed -ni p a",
            "sed p a -i",
            "sed -e p -e 'w a' b",
            "sed 's/[/]/w x/' a",
            "git diff --output=a",
            "git diff --outp a",
            "git log --ext-diff",
            "git grep -Oless a",
            "git grep -O./x a",
            "git reflog expire --all",
            "git branch --unset-upstream",
            "git branch --set-upstream-to=a",
            "git -c alias.status='!rm x' status",
            "git --exec-path=. status",
            "PATH=. ls",
            "./ls",
        ] {
            assert!(!only_reads_in(line, false), "{line}");
            assert!(!only_reads_in(line, true), "{line}");
            assert!(!only_reads(line), "{line}");
        }
    }
}
