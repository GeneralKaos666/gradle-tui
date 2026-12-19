use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::App;
use crate::model::Task;
use crate::ui::theme;

pub struct TaskRow<'a> {
    pub label: Option<String>,
    pub task: Option<&'a Task>,
    pub selected: bool,
}

pub fn visible_rows<'a>(
    entries: &[(String, &'a Task)],
    selected: usize,
    height: usize,
) -> (Vec<TaskRow<'a>>, usize) {
    let mut total = 0usize;
    let mut selected_row = 0usize;
    let mut last: Option<&str> = None;
    for (index, (label, _task)) in entries.iter().enumerate() {
        let label = label.as_str();
        if last != Some(label) {
            total += 1;
            last = Some(label);
        }
        if index == selected {
            selected_row = total;
        }
        total += 1;
    }
    if height == 0 {
        return (Vec::new(), total);
    }
    let start = selected_row
        .saturating_sub(height / 2)
        .min(total.saturating_sub(height));

    let mut rows = Vec::new();
    let mut row = 0usize;
    last = None;
    for (index, (label, task)) in entries.iter().enumerate() {
        let label = label.as_str();
        if last != Some(label) {
            if row >= start && rows.len() < height {
                rows.push(TaskRow {
                    label: Some(label.to_string()),
                    task: None,
                    selected: false,
                });
            }
            row += 1;
            last = Some(label);
        }
        if row >= start && rows.len() < height {
            rows.push(TaskRow {
                label: None,
                task: Some(*task),
                selected: index == selected,
            });
        }
        row += 1;
        if row >= start + height {
            break;
        }
    }
    (rows, total)
}

fn truncate(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let total: usize = text
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| c.width().unwrap_or(0))
        .sum();
    if total <= width {
        return text.chars().filter(|c| !c.is_control()).collect::<String>();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars().filter(|c| !c.is_control()) {
        let w = c.width().unwrap_or(0);
        if used + w > width.saturating_sub(1) {
            out.push('…');
            return out;
        }
        out.push(c);
        used += w;
    }
    out
}

fn padding(display_name: &str, name_width: usize) -> usize {
    name_width.saturating_sub(display_name.width()) + 2
}

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let title = match &app.project {
        Some(project) => format!(" Tasks — {} ", project.root.display()),
        None => " Tasks ".to_string(),
    };
    let block = Block::bordered().title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let entries = app.display_rows();
    let inner_width = inner.width as usize;
    let content_height = inner.height.saturating_sub(1) as usize;
    let name_width = (inner_width / 2).clamp(4, 40);
    let desc_width = inner_width.saturating_sub(name_width + 4);

    let (visible_rows, _total) = visible_rows(&entries, app.selected, content_height);
    let mut rows: Vec<Line> = Vec::new();
    for row in visible_rows {
        if let Some(label) = row.label {
            rows.push(Line::from(Span::styled(label, theme::header())));
            continue;
        }
        let Some(task) = row.task else { continue };
        let marker = if row.selected { "> " } else { "  " };
        let display_name = task.display_name();
        let name_text = truncate(&display_name, name_width);
        let pad = padding(&name_text, name_width);
        let mut spans = vec![
            Span::raw(marker),
            Span::styled(
                name_text,
                Style::default().add_modifier(if row.selected {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
            ),
        ];
        if desc_width > 2
            && inner_width >= 58
            && let Some(description) = &task.description
        {
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled(
                truncate(description, desc_width),
                theme::muted(),
            ));
        }
        if row.selected {
            rows.push(Line::from(spans).style(theme::selected()));
        } else {
            rows.push(Line::from(spans));
        }
    }

    if entries.is_empty() {
        let message = if app.filter.is_empty() {
            match app.state {
                crate::app::State::Discovering => "loading tasks…",
                _ => "no tasks found — press R to refresh",
            }
        } else {
            "no matching tasks — Esc clears the filter"
        };
        rows.push(Line::from(Span::styled(message, theme::muted())));
    }

    frame.render_widget(Paragraph::new(rows), inner);

    if inner.height > 1 {
        let count = Line::from(Span::styled(
            format!("{} of {} tasks", entries.len(), app.tasks.tasks.len()),
            theme::muted(),
        ));
        let y = inner.y + inner.height - 1;
        frame.render_widget(
            count,
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, State};
    use crate::model::TaskList;
    use crate::ui::test_util::buffer_text;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    const TASKS: &str = r#"{"schema":1,"root":"/p","tasks":[
      {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"Assembles the outputs","internal":false},
      {"projectPath":":app","name":"assembleDebug","path":":app:assembleDebug","group":"build","description":"Builds debug","internal":false},
      {"projectPath":":app","name":"help","path":":app:help","group":null,"description":null,"internal":true},
      {"projectPath":":app","name":"notes","path":":app:notes","group":null,"description":"Prints notes","internal":false}]}"#;

    fn app() -> App {
        let mut app = App::new();
        app.state = State::Browsing;
        app.tasks = TaskList::from_json(TASKS.as_bytes()).unwrap();
        app.tasks.sorted();
        app
    }

    fn render(app: &App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| super::draw(f, f.area(), app)).unwrap();
        buffer_text(terminal.backend().buffer())
    }

    #[test]
    fn visible_rows_are_bounded_and_keep_the_selection() {
        let tasks: Vec<Task> = (0..10_000)
            .map(|index| Task {
                project_path: ":".to_string(),
                name: format!("task{index}"),
                path: format!(":task{index}"),
                group: Some("build".to_string()),
                description: Some("x".repeat(50)),
                internal: false,
            })
            .collect();
        let entries: Vec<(String, &Task)> = tasks
            .iter()
            .map(|task| ("build".to_string(), task))
            .collect();
        let (rows, total) = visible_rows(&entries, 9_999, 8);
        assert_eq!(total, 10_001);
        assert!(rows.len() <= 8, "built {} rows", rows.len());
        assert!(
            rows.iter()
                .any(|row| row.task.is_some_and(|t| t.name == "task9999"))
        );
    }

    #[test]
    fn shows_loading_while_discovering() {
        let mut a = app();
        a.tasks = crate::model::TaskList::default();
        a.state = crate::app::State::Discovering;
        let text = render(&a, 100, 20);
        assert!(text.contains("loading tasks"), "got:\n{text}");
    }

    #[test]
    fn empty_states_suggest_an_action() {
        let mut a = app();
        a.tasks = crate::model::TaskList::default();
        a.state = crate::app::State::Browsing;
        let text = render(&a, 100, 20);
        assert!(text.contains("press R to refresh"), "got:\n{text}");

        let mut a = app();
        a.filter = "zzz".to_string();
        let text = render(&a, 100, 20);
        assert!(text.contains("Esc clears the filter"), "got:\n{text}");
    }

    #[test]
    fn renders_group_headers_and_tasks() {
        let text = render(&app(), 100, 20);
        assert!(text.contains("build"), "got:\n{text}");
        assert!(text.contains("assembleDebug"), "got:\n{text}");
        assert!(text.contains("Builds debug"), "got:\n{text}");
    }

    #[test]
    fn hides_internal_tasks_by_default_and_shows_on_toggle() {
        let hidden = render(&app(), 100, 20);
        assert!(!hidden.contains(":app:help"), "got:\n{hidden}");
        let mut a = app();
        a.show_internal = true;
        let shown = render(&a, 100, 20);
        assert!(shown.contains(":app:help"), "got:\n{shown}");
    }

    #[test]
    fn ungrouped_described_task_stays_visible() {
        let text = render(&app(), 100, 20);
        assert!(text.contains(":app:notes"), "got:\n{text}");
    }

    #[test]
    fn renders_pinned_and_recent_sections_and_counts_tasks_once() {
        let mut a = app();
        a.usage.toggle_pin(":app:notes");
        a.usage.record(":app:assembleDebug", 10);
        let text = render(&a, 100, 20);
        assert!(text.contains("Pinned"), "got:\n{text}");
        assert!(text.contains("Recent"), "got:\n{text}");
        assert_eq!(text.matches(":app:notes").count(), 1, "got:\n{text}");
        assert_eq!(
            text.matches(":app:assembleDebug").count(),
            1,
            "got:\n{text}"
        );
        assert!(text.contains("3 of 4 tasks"), "got:\n{text}");
    }

    #[test]
    fn marks_the_selected_row() {
        let mut a = app();
        a.selected = 1;
        let text = render(&a, 100, 20);
        assert!(text.contains(">"), "got:\n{text}");
        assert_eq!(a.filtered()[a.selected].name, "assemble");
    }

    #[test]
    fn selected_row_is_reversed_not_color_dependent() {
        let mut a = app();
        a.selected = 0;
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|f| super::draw(f, f.area(), &a)).unwrap();
        let cell = &terminal.backend().buffer()[(1, 2)];
        assert!(
            cell.modifier.contains(Modifier::REVERSED),
            "modifier: {:?}",
            cell.modifier
        );
    }

    #[test]
    fn descriptions_are_dropped_below_60_columns() {
        let text = render(&app(), 40, 20);
        assert!(!text.contains("Builds debug"), "got:\n{text}");
        assert!(text.contains("assembleDebug"), "got:\n{text}");
    }

    #[test]
    fn long_descriptions_are_truncated_not_wrapped() {
        let mut a = app();
        a.tasks.tasks[0].description = Some("x".repeat(300));
        let text = render(&a, 60, 20);
        assert!(text.contains('…'), "got:\n{text}");
    }

    #[test]
    fn text_that_exactly_fits_is_not_truncated() {
        assert_eq!(truncate("abcd", 4), "abcd");
    }

    #[test]
    fn padding_uses_display_width() {
        assert_eq!(padding("abcd", 10), 8);
        assert_eq!(padding("日本", 10), 8);
    }
}
