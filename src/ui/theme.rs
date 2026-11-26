use std::borrow::Cow;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;

pub(super) const BG: Color = Color::Rgb(6, 6, 6);
pub(super) const ACCENT: Color = Color::Rgb(255, 62, 62);
pub(super) const TEXT: Style = Style::new().fg(Color::Rgb(237, 237, 237));
pub(super) const MUTED: Style = Style::new().fg(Color::Rgb(125, 125, 125));
pub(super) const RULE: Style = Style::new().fg(Color::Rgb(42, 42, 42));
pub(super) const RED: Style = Style::new().fg(Color::Rgb(255, 62, 62));
pub(super) const FOCUS_BG: Color = Color::Rgb(42, 42, 42);
pub(super) const BOLD: Style = TEXT.add_modifier(Modifier::BOLD);

pub(super) fn clean(text: &str) -> Cow<'_, str> {
    if text.chars().any(char::is_control) {
        Cow::Owned(
            text.chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect(),
        )
    } else {
        Cow::Borrowed(text)
    }
}

pub(super) fn time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "–:––".into();
    }
    let seconds = seconds as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub(super) fn time_fixed(seconds: f64, width: usize) -> String {
    let text = time(seconds);
    if text.chars().count() >= width {
        text
    } else {
        format!("{text:>width$}")
    }
}

pub(super) fn rule(width: u16) -> Line<'static> {
    Line::styled("─".repeat(usize::from(width)), RULE)
}
