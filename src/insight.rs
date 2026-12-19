const SUMMARY_LIMIT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildResult {
    Success,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildInsight {
    pub current_task: Option<String>,
    pub tasks_seen: usize,
    pub failed_task: Option<String>,
    pub failure_summary: Option<String>,
    pub result: Option<BuildResult>,
    expecting_summary: bool,
}

impl BuildInsight {
    pub fn observe(&mut self, line: &[u8]) {
        let text = crate::ui::ansi::plain_text(line);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }

        if trimmed == "* What went wrong:" {
            self.expecting_summary = true;
            return;
        }

        if self.expecting_summary {
            self.expecting_summary = false;
            if self.failure_summary.is_none() {
                self.failure_summary = Some(cap_summary(trimmed));
            }
        }

        if let Some(rest) = trimmed.strip_prefix("> Task ") {
            let mut tokens = rest.split_whitespace();
            if let Some(path) = tokens.next() {
                self.tasks_seen += 1;
                self.current_task = Some(path.to_string());
                if tokens.next() == Some("FAILED") {
                    self.failed_task = Some(path.to_string());
                }
            }
            return;
        }

        if let Some(rest) = trimmed.strip_prefix("Execution failed for task '")
            && self.failed_task.is_none()
            && let Some(end) = rest.find('\'')
        {
            self.failed_task = Some(rest[..end].to_string());
        }

        if trimmed.starts_with("BUILD SUCCESSFUL") {
            self.result = Some(BuildResult::Success);
        } else if trimmed.starts_with("BUILD FAILED") {
            self.result = Some(BuildResult::Failed);
        }
    }
}

fn cap_summary(text: &str) -> String {
    if text.chars().count() <= SUMMARY_LIMIT {
        return text.to_string();
    }
    let mut capped: String = text.chars().take(SUMMARY_LIMIT.saturating_sub(1)).collect();
    capped.push('…');
    capped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observe_lines(insight: &mut BuildInsight, lines: &[&str]) {
        for line in lines {
            insight.observe(line.as_bytes());
        }
    }

    #[test]
    fn counts_tasks_and_tracks_current_task() {
        let mut insight = BuildInsight::default();
        observe_lines(
            &mut insight,
            &[
                "> Task :app:preBuild UP-TO-DATE",
                "> Task :app:compileDebugKotlin",
            ],
        );
        assert_eq!(insight.tasks_seen, 2);
        assert_eq!(
            insight.current_task.as_deref(),
            Some(":app:compileDebugKotlin")
        );
        assert_eq!(insight.failed_task, None);
    }

    #[test]
    fn marks_failed_task_and_captures_summary_and_result() {
        let mut insight = BuildInsight::default();
        observe_lines(
            &mut insight,
            &[
                "> Task :app:test FAILED",
                "FAILURE: Build failed with an exception.",
                "",
                "* What went wrong:",
                "",
                "Execution failed for task ':app:test'.",
                "BUILD FAILED in 2s",
            ],
        );
        assert_eq!(insight.tasks_seen, 1);
        assert_eq!(insight.failed_task.as_deref(), Some(":app:test"));
        assert_eq!(
            insight.failure_summary.as_deref(),
            Some("Execution failed for task ':app:test'.")
        );
        assert_eq!(insight.result, Some(BuildResult::Failed));
    }

    #[test]
    fn failure_summary_and_execution_failed_extract_task_without_task_line() {
        let mut insight = BuildInsight::default();
        observe_lines(
            &mut insight,
            &[
                "* What went wrong:",
                "Execution failed for task ':app:missing'.",
            ],
        );
        assert_eq!(insight.failed_task.as_deref(), Some(":app:missing"));
        assert_eq!(
            insight.failure_summary.as_deref(),
            Some("Execution failed for task ':app:missing'.")
        );
    }

    #[test]
    fn strips_ansi_from_progress_and_failure_lines() {
        let mut insight = BuildInsight::default();
        insight.observe(b"\x1b[1m> Task \x1b[0m:app:test \x1b[31mFAILED\x1b[0m");
        insight.observe(b"\x1b[31mBUILD FAILED\x1b[0m in 1s");
        assert_eq!(insight.tasks_seen, 1);
        assert_eq!(insight.failed_task.as_deref(), Some(":app:test"));
        assert_eq!(insight.result, Some(BuildResult::Failed));
    }

    #[test]
    fn truncates_long_summary_to_200_chars() {
        let long = "x".repeat(250);
        let mut insight = BuildInsight::default();
        insight.observe(b"* What went wrong:");
        insight.observe(long.as_bytes());
        let summary = insight.failure_summary.unwrap();
        assert_eq!(summary.chars().count(), 200);
        assert!(summary.ends_with('…'));
        assert!(summary.chars().take(199).all(|c| c == 'x'));
    }

    #[test]
    fn detects_success_and_ignores_malformed_input() {
        let mut insight = BuildInsight::default();
        insight.observe(b"BUILD SUCCESSFUL in 3s");
        assert_eq!(insight.result, Some(BuildResult::Success));
        let mut other = BuildInsight::default();
        other.observe(b"\xff\xfe");
        other.observe(b"");
        other.observe(b"> Task ");
        other.observe(b"unrelated line");
        assert_eq!(other.tasks_seen, 0);
        assert_eq!(other.failed_task, None);
    }
}
