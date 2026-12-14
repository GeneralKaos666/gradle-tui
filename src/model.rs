use anyhow::bail;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub project_path: String,
    pub name: String,
    pub path: String,
    pub group: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub internal: bool,
}

impl Task {
    pub fn group_label(&self) -> &str {
        match (&self.group, self.internal) {
            (Some(group), _) => group.as_str(),
            (None, true) => "internal",
            (None, false) => "other",
        }
    }

    pub fn display_name(&self) -> String {
        if self.project_path == ":" {
            self.name.clone()
        } else {
            self.path.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub stream: LogStream,
    pub bytes: Vec<u8>,
    pub replace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub cancelled: bool,
    pub killed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskList {
    pub schema: u32,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub gradle_version: Option<String>,
    #[serde(default)]
    pub tasks: Vec<Task>,
}

impl TaskList {
    pub fn from_json(bytes: &[u8]) -> anyhow::Result<TaskList> {
        let list: TaskList = serde_json::from_slice(bytes)?;
        if list.schema != 1 {
            bail!("unsupported task dump schema {} (expected 1)", list.schema);
        }
        let mut list = list;
        list.tasks.retain(|task| task.path != ":gradleTuiDump");
        Ok(list)
    }

    pub fn sorted(&mut self) {
        self.tasks.sort_by_key(|t| {
            (
                t.internal,
                t.group.clone().unwrap_or_else(|| "~other".to_string()),
                t.path.clone(),
            )
        });
    }

    #[cfg(test)]
    pub fn groups(&self) -> Vec<(String, Vec<&Task>)> {
        let mut groups: Vec<(String, Vec<&Task>)> = Vec::new();
        for task in &self.tasks {
            let label = task.group_label();
            match groups.last_mut() {
                Some((current, tasks)) if current == label => tasks.push(task),
                _ => groups.push((label.to_string(), vec![task])),
            }
        }
        groups
    }

    pub fn filter_indices(&self, query: &str) -> Vec<usize> {
        if query.is_empty() {
            return (0..self.tasks.len()).collect();
        }
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|term| term.to_lowercase())
            .collect();
        let mut hits: Vec<(u16, usize)> = self
            .tasks
            .iter()
            .enumerate()
            .filter_map(|(index, task)| {
                let mut score = 0u16;
                for term in &terms {
                    score += match_rank(term, task)? as u16;
                }
                Some((score, index))
            })
            .collect();
        hits.sort_by_key(|(score, index)| (*score, *index));
        hits.into_iter().map(|(_, index)| index).collect()
    }

    #[cfg(test)]
    pub fn filter(&self, query: &str) -> Vec<&Task> {
        self.filter_indices(query)
            .into_iter()
            .map(|index| &self.tasks[index])
            .collect()
    }
}

fn match_rank(query: &str, task: &Task) -> Option<u8> {
    let fields = [
        task.name.to_lowercase(),
        task.path.to_lowercase(),
        task.description.as_deref().unwrap_or("").to_lowercase(),
    ];
    for (rank, field) in fields.iter().enumerate() {
        if field.contains(query) {
            return Some(rank as u8);
        }
    }
    fields
        .iter()
        .position(|field| is_subsequence(query, field))
        .map(|rank| 3 + rank as u8)
}

fn is_subsequence(query: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    query.chars().all(|needle| chars.any(|c| c == needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = r#"{
      "schema": 1,
      "gradleVersion": "9.9.3",
      "root": "/tmp/proj",
      "tasks": [
        {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"Assembles the outputs","internal":false},
        {"projectPath":":app","name":"assembleDebug","path":":app:assembleDebug","group":"build","description":null,"internal":false},
        {"projectPath":":app","name":"notes","path":":app:notes","group":null,"description":"Prints notes","internal":false},
        {"projectPath":":app","name":"help","path":":app:help","group":null,"description":null,"internal":true}
      ]
    }"#;

    fn parsed() -> TaskList {
        let mut list = TaskList::from_json(DUMP.as_bytes()).expect("valid dump");
        list.sorted();
        list
    }

    #[test]
    fn parses_dump_json_with_nulls() {
        let list = parsed();
        assert_eq!(list.tasks.len(), 4);
        assert_eq!(list.gradle_version.as_deref(), Some("9.9.3"));
        let app = list
            .tasks
            .iter()
            .find(|t| t.name == "assembleDebug")
            .unwrap();
        assert_eq!(app.group.as_deref(), Some("build"));
        assert_eq!(app.description, None);
    }

    #[test]
    fn rejects_unknown_schema() {
        let bad = r#"{"schema": 99, "tasks": []}"#;
        assert!(TaskList::from_json(bad.as_bytes()).is_err());
    }

    #[test]
    fn root_task_display_name_is_bare() {
        let list = parsed();
        let root = list.tasks.iter().find(|t| t.name == "assemble").unwrap();
        assert_eq!(root.display_name(), "assemble");
    }

    #[test]
    fn subproject_task_display_name_is_path() {
        let list = parsed();
        let app = list
            .tasks
            .iter()
            .find(|t| t.name == "assembleDebug")
            .unwrap();
        assert_eq!(app.display_name(), ":app:assembleDebug");
    }

    #[test]
    fn sorts_groups_then_paths_then_internal() {
        let list = parsed();
        let names: Vec<&str> = list.tasks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["assembleDebug", "assemble", "notes", "help"]);
    }

    #[test]
    fn ungrouped_described_task_is_not_internal() {
        let list = parsed();
        let notes = list.tasks.iter().find(|t| t.name == "notes").unwrap();
        assert!(!notes.internal);
        assert_eq!(notes.group, None);
        assert_eq!(notes.description.as_deref(), Some("Prints notes"));
    }

    #[test]
    fn groups_use_group_name_or_other() {
        let list = parsed();
        let labels: Vec<String> = list.groups().iter().map(|(g, _)| g.clone()).collect();
        assert_eq!(labels, vec!["build", "other", "internal"]);
    }

    #[test]
    fn group_label_prefers_group_then_internal_then_other() {
        let list = parsed();
        let label = |name: &str| {
            list.tasks
                .iter()
                .find(|task| task.name == name)
                .unwrap()
                .group_label()
        };
        assert_eq!(label("assemble"), "build");
        assert_eq!(label("notes"), "other");
        assert_eq!(label("help"), "internal");
    }

    #[test]
    fn filter_is_case_insensitive_and_fuzzy() {
        let list = parsed();
        let hits: Vec<&str> = list
            .filter("adbg")
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(hits, vec!["assembleDebug"]);
        assert!(list.filter("zzz").is_empty());
    }

    #[test]
    fn dump_task_is_filtered_out() {
        let dump = r#"{"schema":1,"root":"/p","tasks":[
          {"projectPath":":","name":"gradleTuiDump","path":":gradleTuiDump","group":"gradle-tui","description":"d","internal":false},
          {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"B","internal":false}]}"#;
        let list = TaskList::from_json(dump.as_bytes()).unwrap();
        assert_eq!(list.tasks.len(), 1);
        assert_eq!(list.tasks[0].name, "assemble");
    }

    #[test]
    fn only_the_generated_dump_task_is_removed() {
        let dump = r#"{"schema":1,"root":"/p","tasks":[
          {"projectPath":":","name":"gradleTuiDump","path":":gradleTuiDump","group":"gradle-tui","description":"d","internal":false},
          {"projectPath":":","name":"userTask","path":":userTask","group":"gradle-tui","description":"real","internal":false}]}"#;
        let list = TaskList::from_json(dump.as_bytes()).unwrap();
        assert_eq!(list.tasks.len(), 1);
        assert_eq!(list.tasks[0].path, ":userTask");
    }

    #[test]
    fn filter_matches_multiple_space_separated_terms() {
        let list = parsed();
        let hits: Vec<&str> = list
            .filter("assemble debug")
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(hits, vec!["assembleDebug"]);
    }

    #[test]
    fn filter_prefers_name_and_path_over_description() {
        let dump = r#"{"schema":1,"root":"/p","tasks":[
          {"projectPath":":","name":"help","path":":help","group":"help","description":null,"internal":false},
          {"projectPath":":app","name":"bootstrap","path":":app:bootstrap","group":"app","description":"prints :help text","internal":false}]}"#;
        let mut list = TaskList::from_json(dump.as_bytes()).unwrap();
        list.sorted();
        let hits: Vec<&str> = list
            .filter(":help")
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(hits, vec!["help", "bootstrap"]);
    }

    #[test]
    fn filter_matches_description() {
        let list = parsed();
        let hits: Vec<&str> = list
            .filter("assembles")
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(hits, vec!["assemble"]);
    }
}
