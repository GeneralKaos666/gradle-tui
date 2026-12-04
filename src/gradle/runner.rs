use std::process::Command;

use crate::gradle::project::{EntryPoint, Project};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSpec {
    pub task_path: String,
    pub extra_args: Vec<String>,
}

pub fn tokenize_args(input: &str) -> anyhow::Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some(active) if c == active => quote = None,
            Some(_) => current.push(c),
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    has_token = true;
                }
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                        has_token = true;
                    }
                }
                c if c.is_whitespace() => {
                    if has_token {
                        args.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                }
                c => {
                    current.push(c);
                    has_token = true;
                }
            },
        }
    }

    if quote.is_some() {
        anyhow::bail!("unterminated quote");
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

const SAFE_SHELL_CHARS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_./:=@%+,^~-";

pub fn shell_quote(value: &str) -> String {
    if value.chars().all(|c| SAFE_SHELL_CHARS.contains(c)) {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn render_command(entry: &EntryPoint, spec: &RunSpec) -> String {
    let mut parts = vec![entry.label()];
    parts.push(shell_quote(&spec.task_path));
    parts.extend(spec.extra_args.iter().map(|arg| shell_quote(arg)));
    parts.join(" ")
}

pub fn build_command(project: &Project, spec: &RunSpec) -> Command {
    let (program, prefix) = project.entry.program();
    let mut command = Command::new(program);
    command.args(prefix).arg(&spec.task_path);
    command.args(&spec.extra_args);
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn tokenizes_plain_args() {
        let args = tokenize_args("--info -Pfoo=bar :app:assembleDebug").unwrap();
        assert_eq!(args, vec!["--info", "-Pfoo=bar", ":app:assembleDebug"]);
    }

    #[test]
    fn tokenizes_quoted_args_with_spaces() {
        let args = tokenize_args(r#"-Pmsg="hello world" -Pother='two words'"#).unwrap();
        assert_eq!(args, vec!["-Pmsg=hello world", "-Pother=two words"]);
    }

    #[test]
    fn keeps_globs_and_variables_literal() {
        let args = tokenize_args("-Pglob=*.kt -Pvar=$HOME `x`").unwrap();
        assert_eq!(args, vec!["-Pglob=*.kt", "-Pvar=$HOME", "`x`"]);
    }

    #[test]
    fn errors_on_unterminated_quote() {
        assert!(tokenize_args("-Pmsg=\"oops").is_err());
    }

    #[test]
    fn quotes_spaces_for_display() {
        assert_eq!(shell_quote("plain"), "plain");
        assert_eq!(shell_quote("two words"), "'two words'");
        assert_eq!(shell_quote("it's"), r#"'it'\''s'"#);
    }

    #[test]
    fn renders_wrapper_command_with_args() {
        let entry = EntryPoint::Wrapper(PathBuf::from("/p/gradlew"));
        let spec = RunSpec {
            task_path: ":app:assembleDebug".into(),
            extra_args: vec!["-Pfoo=bar".into(), "--info".into()],
        };
        assert_eq!(
            render_command(&entry, &spec),
            "./gradlew :app:assembleDebug -Pfoo=bar --info"
        );
    }

    #[test]
    fn renders_sh_wrapper_and_display_quotes_spaces() {
        let entry = EntryPoint::WrapperViaSh(PathBuf::from("/p/gradlew"));
        let spec = RunSpec { task_path: "run".into(), extra_args: vec!["-Pmsg=two words".into()] };
        assert_eq!(
            render_command(&entry, &spec),
            "sh ./gradlew run '-Pmsg=two words'"
        );
    }
}
