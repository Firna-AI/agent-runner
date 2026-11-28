//! Select a process name and one safe command word from its argument list.

use std::path::Path;

pub(super) fn label(executable: &Path, command: &[u8]) -> Option<String> {
    let executable = executable.file_name()?.to_str()?;
    let mut words = command.split(|byte| *byte == 0);
    let invoked = basename(std::str::from_utf8(words.next()?).ok()?)?;
    let runtime = interpreter(executable);
    let original = invoked == executable || (runtime.is_some() && runtime == interpreter(invoked));
    if let Some(runtime) = runtime {
        if !original {
            return None;
        }
        let mut args = words
            .map_while(|word| std::str::from_utf8(word).ok())
            .peekable();
        if matches!(runtime, "deno" | "bun") && args.peek() == Some(&"run") {
            args.next();
        }
        let script = loop {
            let argument = args.next()?;
            if argument == "--" || (runtime == "python" && argument == "-m") {
                break args.next()?;
            }
            if !argument.starts_with('-') {
                break argument;
            }
            if !safe_flag(runtime, argument) {
                return None;
            }
        };
        let program = basename(script)?;
        Some(with_command(program, args.next()))
    } else {
        let command = if original {
            words.next().and_then(|word| std::str::from_utf8(word).ok())
        } else {
            None
        };
        Some(with_command(executable, command))
    }
}

fn interpreter(name: &str) -> Option<&str> {
    match name {
        "node" | "nodejs" => Some("node"),
        "bun" | "deno" | "ruby" | "perl" | "php" | "bash" | "sh" | "zsh" | "dash" | "python" => {
            Some(name)
        }
        _ if name.strip_prefix("python").is_some_and(|version| {
            !version.is_empty()
                && version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        }) =>
        {
            Some("python")
        }
        _ => None,
    }
}

fn safe_flag(runtime: &str, flag: &str) -> bool {
    let option = flag.split_once('=').map_or(flag, |(option, _)| option);
    matches!(
        option,
        "--no-warnings" | "--enable-source-maps" | "--watch" | "--inspect" | "--inspect-brk"
    ) || (runtime == "python"
        && matches!(
            flag,
            "-u" | "-B" | "-E" | "-I" | "-s" | "-S" | "-q" | "-v" | "-O" | "-OO"
        ))
        || (runtime == "deno" && (flag == "-A" || option.starts_with("--allow-")))
}

fn basename(path: &str) -> Option<&str> {
    Path::new(path).file_name()?.to_str()
}

fn with_command(program: &str, word: Option<&str>) -> String {
    if let Some(word) = word.filter(|word| {
        (1..=20).contains(&word.len())
            && word.starts_with(|ch: char| ch.is_ascii_lowercase())
            && word
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
    }) {
        format!("{program} {word}")
    } else {
        program.to_owned()
    }
}
