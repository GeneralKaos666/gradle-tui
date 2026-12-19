use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

const COLORS: [Color; 8] = [
    Color::Black,
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::Gray,
];

const BRIGHT: [Color; 8] = [
    Color::DarkGray,
    Color::LightRed,
    Color::LightGreen,
    Color::LightYellow,
    Color::LightBlue,
    Color::LightMagenta,
    Color::LightCyan,
    Color::White,
];

fn flush(spans: &mut Vec<Span<'static>>, current: &mut String, style: Style) {
    if !current.is_empty() {
        spans.push(Span::styled(std::mem::take(current), style));
    }
}

fn color_256(index: u8) -> Color {
    match index {
        0..=7 => COLORS[index as usize],
        8..=15 => BRIGHT[(index - 8) as usize],
        16..=231 => {
            let value = index - 16;
            let r = value / 36;
            let g = (value % 36) / 6;
            let b = value % 6;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color::Rgb(level(r), level(g), level(b))
        }
        _ => {
            let level = index.saturating_sub(232) * 10 + 8;
            Color::Rgb(level, level, level)
        }
    }
}

fn apply_sgr(style: &mut Style, params: &str) {
    if params.is_empty() {
        *style = Style::default();
        return;
    }
    let numbers: Vec<u16> = params
        .split(';')
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(0))
        .collect();
    let mut index = 0;
    while index < numbers.len() {
        let number = numbers[index];
        match number {
            0 => *style = Style::default(),
            1 => *style = style.add_modifier(Modifier::BOLD),
            2 => *style = style.add_modifier(Modifier::DIM),
            3 => *style = style.add_modifier(Modifier::ITALIC),
            4 => *style = style.add_modifier(Modifier::UNDERLINED),
            22 => *style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => *style = style.remove_modifier(Modifier::ITALIC),
            24 => *style = style.remove_modifier(Modifier::UNDERLINED),
            30..=37 => style.fg = Some(COLORS[(number - 30) as usize]),
            39 => style.fg = None,
            40..=47 => style.bg = Some(COLORS[(number - 40) as usize]),
            49 => style.bg = None,
            90..=97 => style.fg = Some(BRIGHT[(number - 90) as usize]),
            100..=107 => style.bg = Some(BRIGHT[(number - 100) as usize]),
            38 | 48 => {
                let is_fg = number == 38;
                let mut consumed = 1;
                if let Some(kind) = numbers.get(index + 1) {
                    match kind {
                        5 => {
                            if let Some(value) = numbers.get(index + 2) {
                                let color = color_256(*value as u8);
                                if is_fg {
                                    style.fg = Some(color)
                                } else {
                                    style.bg = Some(color)
                                }
                            }
                            consumed = 3;
                        }
                        2 => {
                            if numbers.len() >= index + 5 {
                                let color = Color::Rgb(
                                    numbers[index + 2] as u8,
                                    numbers[index + 3] as u8,
                                    numbers[index + 4] as u8,
                                );
                                if is_fg {
                                    style.fg = Some(color)
                                } else {
                                    style.bg = Some(color)
                                }
                            }
                            consumed = 5;
                        }
                        _ => {}
                    }
                }
                index += consumed;
                continue;
            }
            _ => {}
        }
        index += 1;
    }
}

pub fn parse(bytes: &[u8]) -> Vec<Span<'static>> {
    let text = String::from_utf8_lossy(bytes);
    let mut spans = Vec::new();
    let mut current = String::new();
    let mut style = Style::default();
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
        if c != '\x1b' {
            current.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                let mut params = String::new();
                let mut final_byte = None;
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        final_byte = Some(next);
                        break;
                    }
                    params.push(next);
                }
                if final_byte == Some('m') {
                    flush(&mut spans, &mut current, style);
                    apply_sgr(&mut style, &params);
                }
            }
            Some(']' | 'P' | 'X' | '^' | '_') => {
                while let Some(next) = chars.next() {
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some('(' | ')' | '*' | '+') => {
                chars.next();
            }
            Some(_) | None => {}
        }
    }
    flush(&mut spans, &mut current, style);
    spans
}

#[allow(dead_code)]
pub fn plain_text(bytes: &[u8]) -> String {
    parse(bytes)
        .into_iter()
        .map(|span| span.content.into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[Span]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn strips_ansi_and_keeps_text() {
        let spans = parse(b"\x1b[31mred\x1b[0m plain");
        assert_eq!(text(&spans), "red plain");
        assert_eq!(spans[0].style.fg, Some(ratatui::style::Color::Red));
    }

    #[test]
    fn unknown_sequences_are_dropped() {
        let spans = parse(b"\x1b]0;title\x07hi");
        assert_eq!(text(&spans), "hi");
    }

    #[test]
    fn charset_designator_is_dropped() {
        let spans = parse(b"\x1b(Bhi");
        assert_eq!(text(&spans), "hi");
    }

    #[test]
    fn invalid_utf8_is_replaced_not_dropped() {
        let spans = parse(b"a\xffb");
        let text = text(&spans);
        assert!(text.contains('a') && text.contains('b'), "got {text:?}");
    }

    #[test]
    fn empty_sgr_resets_the_style() {
        let spans = parse(b"\x1b[31mred\x1b[m plain");
        assert_eq!(text(&spans), "red plain");
        assert_eq!(spans[0].style.fg, Some(Color::Red));
        assert_eq!(spans[1].style, Style::default());
    }

    #[test]
    fn bright_sgr_uses_the_bright_palette() {
        let spans = parse(b"\x1b[91mhi\x1b[104m!");
        assert_eq!(spans[0].style.fg, Some(Color::LightRed));
        assert_eq!(spans[1].style.bg, Some(Color::LightBlue));
    }

    #[test]
    fn indexed_bright_colors_use_the_bright_palette() {
        assert_eq!(color_256(8), Color::DarkGray);
        assert_eq!(color_256(9), Color::LightRed);
        assert_eq!(color_256(15), Color::White);
    }

    #[test]
    fn grayscale_colors_match_xterm() {
        assert_eq!(color_256(232), Color::Rgb(8, 8, 8));
        assert_eq!(color_256(255), Color::Rgb(238, 238, 238));
    }

    #[test]
    fn dcs_and_apc_payloads_are_dropped() {
        assert_eq!(text(&parse(b"\x1bPpayload\x1b\\hi")), "hi");
        assert_eq!(text(&parse(b"\x1b_payload\x1b\\hi")), "hi");
    }

    #[test]
    fn plain_text_strips_sgr_and_osc_sequences() {
        assert_eq!(
            super::plain_text(b"\x1b[31mred\x1b[0m \x1b]0;title\x07plain"),
            "red plain"
        );
    }
}
