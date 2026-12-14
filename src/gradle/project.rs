use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryPoint {
    Wrapper(PathBuf),
    WrapperViaSh(PathBuf),
    OnPath(PathBuf),
}

impl EntryPoint {
    pub fn label(&self) -> String {
        match self {
            EntryPoint::Wrapper(_) => "./gradlew".to_string(),
            EntryPoint::WrapperViaSh(_) => "sh ./gradlew".to_string(),
            EntryPoint::OnPath(path) => path.display().to_string(),
        }
    }

    pub fn path(&self) -> &Path {
        match self {
            EntryPoint::Wrapper(path)
            | EntryPoint::WrapperViaSh(path)
            | EntryPoint::OnPath(path) => path,
        }
    }

    pub fn program(&self) -> (OsString, Vec<OsString>) {
        match self {
            EntryPoint::Wrapper(path) | EntryPoint::OnPath(path) => {
                (path.as_os_str().to_os_string(), Vec::new())
            }
            EntryPoint::WrapperViaSh(path) => {
                (OsString::from("sh"), vec![path.as_os_str().to_os_string()])
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub root: PathBuf,
    pub entry: EntryPoint,
}

const SETTINGS_FILES: [&str; 2] = ["settings.gradle", "settings.gradle.kts"];
const BUILD_FILES: [&str; 2] = ["build.gradle", "build.gradle.kts"];

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn find_root(start: &Path) -> Option<PathBuf> {
    let mut build_fallback = None;
    for dir in start.ancestors() {
        if SETTINGS_FILES.iter().any(|name| dir.join(name).is_file()) {
            return Some(absolute(dir));
        }
        if build_fallback.is_none() && BUILD_FILES.iter().any(|name| dir.join(name).is_file()) {
            build_fallback = Some(dir.to_path_buf());
        }
    }
    build_fallback.map(|dir| absolute(&dir))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

pub fn find_entry(root: &Path, path_env: Option<&OsStr>) -> Option<EntryPoint> {
    let wrapper = root.join("gradlew");
    if wrapper.is_file() {
        let wrapper = absolute(&wrapper);
        return Some(if is_executable(&wrapper) {
            EntryPoint::Wrapper(wrapper)
        } else {
            EntryPoint::WrapperViaSh(wrapper)
        });
    }
    let path_env = path_env?;
    std::env::split_paths(path_env)
        .map(|dir| absolute(&dir.join("gradle")))
        .find(|candidate| is_executable(candidate))
        .map(EntryPoint::OnPath)
}

pub fn find_project(start: &Path, path_env: Option<&OsStr>) -> anyhow::Result<Project> {
    let root = find_root(start).ok_or_else(|| {
        anyhow::anyhow!(
            "no settings.gradle, settings.gradle.kts, build.gradle, or build.gradle.kts found in {} or any parent",
            start.display()
        )
    })?;
    let entry = find_entry(&root, path_env).ok_or_else(|| {
        anyhow::anyhow!(
            "no {} and no gradle on PATH (checked {})",
            root.join("gradlew").display(),
            path_env
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "<unset PATH>".to_string())
        )
    })?;
    Ok(Project { root, entry })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn finds_root_from_nested_dir() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(root.join("app/src/main")).unwrap();
        fs::write(root.join("settings.gradle.kts"), "").unwrap();
        assert_eq!(find_root(&root.join("app/src/main")), Some(root));
    }

    #[test]
    fn find_root_returns_none_without_build_files() {
        let dir = TempDir::new().unwrap();
        assert_eq!(find_root(dir.path()), None);
    }

    #[test]
    fn settings_file_wins_over_a_nested_build_file() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(root.join("app/src")).unwrap();
        fs::write(root.join("settings.gradle.kts"), "").unwrap();
        fs::write(root.join("app/build.gradle.kts"), "").unwrap();

        assert_eq!(find_root(&root.join("app/src")), Some(root));
    }

    #[test]
    fn build_file_is_used_when_no_settings_file_exists() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("plain");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("build.gradle"), "").unwrap();

        assert_eq!(find_root(&root.join("src")), Some(root));
    }

    #[test]
    fn find_project_makes_root_and_entry_absolute_for_a_relative_start() {
        let dir = tempfile::Builder::new()
            .prefix("gradle-tui-rel-")
            .tempdir_in(".")
            .unwrap();
        let absolute = dir.path().to_path_buf();
        let relative = absolute
            .strip_prefix(std::env::current_dir().unwrap())
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| absolute.clone());
        fs::write(absolute.join("settings.gradle.kts"), "").unwrap();
        fs::write(absolute.join("gradlew"), "#!/bin/sh\n").unwrap();
        chmod(&absolute.join("gradlew"), 0o755);

        let project = find_project(&relative, None).unwrap();
        assert!(project.root.is_absolute(), "root: {:?}", project.root);
        let entry = match project.entry {
            EntryPoint::Wrapper(path)
            | EntryPoint::WrapperViaSh(path)
            | EntryPoint::OnPath(path) => path,
        };
        assert!(entry.is_absolute(), "entry: {entry:?}");
    }

    #[test]
    fn picks_executable_wrapper() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("gradlew"), "#!/bin/sh\n").unwrap();
        chmod(&dir.path().join("gradlew"), 0o755);
        let entry = find_entry(dir.path(), None).unwrap();
        assert_eq!(entry, EntryPoint::Wrapper(dir.path().join("gradlew")));
        assert_eq!(entry.label(), "./gradlew");
    }

    #[test]
    fn non_executable_wrapper_runs_through_sh() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("gradlew"), "#!/bin/sh\n").unwrap();
        chmod(&dir.path().join("gradlew"), 0o644);
        let entry = find_entry(dir.path(), None).unwrap();
        assert_eq!(entry, EntryPoint::WrapperViaSh(dir.path().join("gradlew")));
        assert_eq!(entry.label(), "sh ./gradlew");
    }

    #[test]
    fn falls_back_to_gradle_on_path() {
        let dir = TempDir::new().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("gradle"), "#!/bin/sh\n").unwrap();
        chmod(&bin.join("gradle"), 0o755);
        let entry = find_entry(dir.path(), Some(bin.as_os_str())).unwrap();
        assert_eq!(entry, EntryPoint::OnPath(bin.join("gradle")));
        assert_eq!(entry.label(), bin.join("gradle").display().to_string());
    }

    #[test]
    fn returns_none_when_no_entry_exists() {
        let dir = TempDir::new().unwrap();
        assert_eq!(
            find_entry(dir.path(), Some(OsStr::new("/nonexistent"))),
            None
        );
    }

    #[test]
    fn find_project_reports_missing_build_file() {
        let dir = TempDir::new().unwrap();
        let err = find_project(dir.path(), Some(OsStr::new("/nonexistent"))).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("no settings.gradle"), "got: {msg}");
    }
}
