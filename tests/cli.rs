use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_gradle-tui"))
}

#[test]
fn help_prints_usage_and_exits_zero() {
    let out = bin().arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("gradle-tui [PATH]"), "got:\n{text}");
    assert!(text.contains("/ search"), "got:\n{text}");
}

#[test]
fn version_prints_a_semver() {
    let out = bin().arg("--version").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.trim().starts_with("gradle-tui "), "got:\n{text}");
}

#[test]
fn unknown_flag_fails_with_a_message() {
    let out = bin().arg("--nope").output().unwrap();
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("unknown argument: --nope"), "got:\n{text}");
}
