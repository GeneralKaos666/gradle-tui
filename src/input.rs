use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Filter,
    Args,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Quit,
    Interrupt,
    OpenFilter,
    FilterChar(char),
    Backspace,
    CloseInput,
    RunSelected,
    OpenArgs,
    ConfirmArgs,
    CancelBuild,
    Rerun,
    ToggleInternal,
    TogglePin,
    Refresh,
    ToggleFocus,
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
    ToggleFollow,
    OpenHelp,
    CloseHelp,
}

pub fn map_key(key: KeyEvent, mode: InputMode) -> Option<Action> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Some(Action::Interrupt);
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) || key.modifiers.contains(KeyModifiers::ALT) {
        return None;
    }
    match mode {
        InputMode::Help => match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => Some(Action::CloseHelp),
            _ => None,
        },
        InputMode::Normal => match key.code {
            KeyCode::Char('q') => Some(Action::Quit),
            KeyCode::Char('/') => Some(Action::OpenFilter),
            KeyCode::Char('?') => Some(Action::OpenHelp),
            KeyCode::Char('a') => Some(Action::OpenArgs),
            KeyCode::Char('c') => Some(Action::CancelBuild),
            KeyCode::Char('r') => Some(Action::Rerun),
            KeyCode::Char('t') => Some(Action::ToggleInternal),
            KeyCode::Char('p') => Some(Action::TogglePin),
            KeyCode::Char('R') => Some(Action::Refresh),
            KeyCode::Char('f') => Some(Action::ToggleFollow),
            KeyCode::Char('j') | KeyCode::Down => Some(Action::Down),
            KeyCode::Char('k') | KeyCode::Up => Some(Action::Up),
            KeyCode::Char('g') | KeyCode::Home => Some(Action::Top),
            KeyCode::Char('G') | KeyCode::End => Some(Action::Bottom),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            KeyCode::Tab | KeyCode::BackTab => Some(Action::ToggleFocus),
            KeyCode::Enter => Some(Action::RunSelected),
            KeyCode::Esc => Some(Action::CloseInput),
            _ => None,
        },
        InputMode::Filter | InputMode::Args => match key.code {
            KeyCode::Esc => Some(Action::CloseInput),
            KeyCode::Backspace => Some(Action::Backspace),
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                Some(Action::FilterChar(c))
            }
            KeyCode::Enter if mode == InputMode::Args => Some(Action::ConfirmArgs),
            KeyCode::Enter => Some(Action::RunSelected),
            KeyCode::Down => Some(Action::Down),
            KeyCode::Up => Some(Action::Up),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    #[test]
    fn normal_navigation_and_commands_map() {
        assert_eq!(
            map_key(key(KeyCode::Char('j')), InputMode::Normal),
            Some(Action::Down)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('k')), InputMode::Normal),
            Some(Action::Up)
        );
        assert_eq!(
            map_key(key(KeyCode::Enter), InputMode::Normal),
            Some(Action::RunSelected)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('/')), InputMode::Normal),
            Some(Action::OpenFilter)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('?')), InputMode::Normal),
            Some(Action::OpenHelp)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('q')), InputMode::Normal),
            Some(Action::Quit)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('a')), InputMode::Normal),
            Some(Action::OpenArgs)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('c')), InputMode::Normal),
            Some(Action::CancelBuild)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('r')), InputMode::Normal),
            Some(Action::Rerun)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('t')), InputMode::Normal),
            Some(Action::ToggleInternal)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('R')), InputMode::Normal),
            Some(Action::Refresh)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('f')), InputMode::Normal),
            Some(Action::ToggleFollow)
        );
        assert_eq!(
            map_key(key(KeyCode::Tab), InputMode::Normal),
            Some(Action::ToggleFocus)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('g')), InputMode::Normal),
            Some(Action::Top)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('G')), InputMode::Normal),
            Some(Action::Bottom)
        );
    }

    #[test]
    fn key_releases_are_ignored() {
        let release = KeyEvent::new_with_kind(
            KeyCode::Char('q'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert_eq!(map_key(release, InputMode::Normal), None);
    }

    #[test]
    fn alt_modified_keys_are_ignored() {
        let alt =
            KeyEvent::new_with_kind(KeyCode::Char('q'), KeyModifiers::ALT, KeyEventKind::Press);
        assert_eq!(map_key(alt, InputMode::Normal), None);
        let alt_filter =
            KeyEvent::new_with_kind(KeyCode::Char('x'), KeyModifiers::ALT, KeyEventKind::Press);
        assert_eq!(map_key(alt_filter, InputMode::Filter), None);
    }

    #[test]
    fn ctrl_c_is_an_interrupt_not_a_quit() {
        assert_eq!(
            map_key(ctrl('c'), InputMode::Normal),
            Some(Action::Interrupt)
        );
    }

    #[test]
    fn filter_mode_types_printable_chars() {
        assert_eq!(
            map_key(key(KeyCode::Char('a')), InputMode::Filter),
            Some(Action::FilterChar('a'))
        );
        assert_eq!(
            map_key(key(KeyCode::Backspace), InputMode::Filter),
            Some(Action::Backspace)
        );
        assert_eq!(
            map_key(key(KeyCode::Esc), InputMode::Filter),
            Some(Action::CloseInput)
        );
        assert_eq!(
            map_key(key(KeyCode::Enter), InputMode::Filter),
            Some(Action::RunSelected)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('q')), InputMode::Filter),
            Some(Action::FilterChar('q'))
        );
    }

    #[test]
    fn args_mode_confirms_and_cancels() {
        assert_eq!(
            map_key(key(KeyCode::Enter), InputMode::Args),
            Some(Action::ConfirmArgs)
        );
        assert_eq!(
            map_key(key(KeyCode::Esc), InputMode::Args),
            Some(Action::CloseInput)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('#')), InputMode::Args),
            Some(Action::FilterChar('#'))
        );
    }

    #[test]
    fn help_mode_closes_on_escape_q_and_question_mark() {
        assert_eq!(
            map_key(key(KeyCode::Esc), InputMode::Help),
            Some(Action::CloseHelp)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('q')), InputMode::Help),
            Some(Action::CloseHelp)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('?')), InputMode::Help),
            Some(Action::CloseHelp)
        );
    }

    #[test]
    fn p_maps_to_toggle_pin_only_in_normal_mode() {
        assert_eq!(
            map_key(key(KeyCode::Char('p')), InputMode::Normal),
            Some(Action::TogglePin)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('p')), InputMode::Filter),
            Some(Action::FilterChar('p'))
        );
        assert_eq!(
            map_key(key(KeyCode::Char('p')), InputMode::Args),
            Some(Action::FilterChar('p'))
        );
    }
}
