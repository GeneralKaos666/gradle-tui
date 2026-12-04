use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context};

use crate::gradle::project::Project;
use crate::model::TaskList;

pub const INIT_SCRIPT: &str = include_str!("init.gradle");

pub struct DiscoveryOutput {
    pub list: TaskList,
    pub warning: Option<String>,
}

pub fn dump_args(init: &Path, out: &Path) -> Vec<String> {
    vec![
        "-I".to_string(),
        init.display().to_string(),
        format!("-PgradleTuiOut={}", out.display()),
        "gradleTuiDump".to_string(),
        "-Dorg.gradle.configureondemand=false".to_string(),
        "--quiet".to_string(),
        "--console=plain".to_string(),
    ]
}

pub fn build_dump_command(project: &Project, init: &Path, out: &Path) -> Command {
    let (program, prefix) = project.entry.program();
    let mut command = Command::new(program);
    command.args(prefix).args(dump_args(init, out));
    command
}

pub fn parse_dump_json(bytes: &[u8]) -> anyhow::Result<TaskList> {
    TaskList::from_json(bytes)
}

fn output_tail(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(stderr));
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(20);
    lines[start..].join("\n")
}

pub fn run_dump(project: &Project) -> anyhow::Result<TaskList> {
    let mut init = tempfile::Builder::new()
        .prefix("gradle-tui-init-")
        .suffix(".gradle")
        .tempfile()?;
    init.write_all(INIT_SCRIPT.as_bytes())?;

    let out_dir = tempfile::tempdir()?;
    let out = out_dir.path().join("tasks.json");

    let output = build_dump_command(project, init.path(), &out)
        .output()
        .context("failed to start gradle for task discovery")?;

    if !output.status.success() {
        bail!(
            "gradle task discovery failed with {}\n{}",
            output.status,
            output_tail(&output.stdout, &output.stderr)
        );
    }

    let bytes = fs::read(&out).with_context(|| {
        format!(
            "gradle did not write the task dump to {} (output:\n{})",
            out.display(),
            output_tail(&output.stdout, &output.stderr)
        )
    })?;
    parse_dump_json(&bytes)
}

pub fn parse_tasks_text(_text: &str) -> TaskList {
    todo!()
}

pub fn run_fallback(_project: &Project) -> anyhow::Result<TaskList> {
    todo!()
}

pub fn discover(_project: &Project) -> anyhow::Result<DiscoveryOutput> {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradle::project::EntryPoint;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn shim(dir: &TempDir, body: &str) -> EntryPoint {
        let path = dir.path().join("gradle");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        EntryPoint::OnPath(path)
    }

    #[test]
    fn dump_args_name_init_output_and_task() {
        let args = dump_args(Path::new("/tmp/init.gradle"), Path::new("/tmp/out.json"));
        assert!(args.contains(&"-I".to_string()));
        assert!(args.contains(&"/tmp/init.gradle".to_string()));
        assert!(args.contains(&"-PgradleTuiOut=/tmp/out.json".to_string()));
        assert!(args.contains(&"gradleTuiDump".to_string()));
        assert!(args.contains(&"--console=plain".to_string()));
        assert!(args.contains(&"--quiet".to_string()));
        assert!(args.contains(&"-Dorg.gradle.configureondemand=false".to_string()));
    }

    #[test]
    fn init_script_writes_json_and_never_prints() {
        assert!(INIT_SCRIPT.contains("gradleTuiDump"));
        assert!(INIT_SCRIPT.contains("gradleTuiOut"));
        assert!(!INIT_SCRIPT.contains("println"));
        assert!(!INIT_SCRIPT.contains("System.out"));
    }

    #[test]
    fn run_dump_reads_the_json_file_the_script_writes() {
        let dir = TempDir::new().unwrap();
        let entry = shim(
            &dir,
            r#"out=""
for a in "$@"; do
  case "$a" in -PgradleTuiOut=*) out="${a#-PgradleTuiOut=}" ;; esac
done
cat > "$out" <<'EOF'
{"schema":1,"gradleVersion":"9.9.3","root":"/proj","tasks":[
 {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"Builds","internal":false}]}
EOF"#,
        );
        let project = Project { root: dir.path().to_path_buf(), entry };
        let list = run_dump(&project).unwrap();
        assert_eq!(list.tasks.len(), 1);
        assert_eq!(list.tasks[0].name, "assemble");
        assert_eq!(list.gradle_version.as_deref(), Some("9.9.3"));
    }

    #[test]
    fn run_dump_fails_when_json_is_missing() {
        let dir = TempDir::new().unwrap();
        let entry = shim(&dir, "exit 0");
        let project = Project { root: dir.path().to_path_buf(), entry };
        assert!(run_dump(&project).is_err());
    }

    #[test]
    fn parse_dump_rejects_garbage() {
        assert!(parse_dump_json(b"not json").is_err());
    }
}
