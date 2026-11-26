use std::borrow::Cow;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

pub(super) const BG_RGB: (u8, u8, u8) = (6, 6, 6);
pub(super) const BG: Color = Color::Rgb(BG_RGB.0, BG_RGB.1, BG_RGB.2);
pub(super) const ACCENT: Color = Color::Rgb(255, 62, 62);
pub(super) const TEXT: Style = Style::new().fg(Color::Rgb(237, 237, 237));
pub(super) const MUTED: Style = Style::new().fg(Color::Rgb(125, 125, 125));
pub(super) const RULE: Style = Style::new().fg(Color::Rgb(42, 42, 42));
pub(super) const RED: Style = Style::new().fg(Color::Rgb(255, 62, 62));
pub(super) const FOCUS_BG: Color = Color::Rgb(42, 42, 42);
pub(super) const BOLD: Style = TEXT.add_modifier(Modifier::BOLD);

pub(super) fn fit(raw: &str, max_width: usize) -> Cow<'_, str> {
    match clean(raw) {
        Cow::Borrowed(text) => truncate(text, max_width),
        Cow::Owned(text) => Cow::Owned(truncate(&text, max_width).into_owned()),
    }
}

fn truncate(text: &str, max_width: usize) -> Cow<'_, str> {
    if max_width == 0 {
        return Cow::Borrowed("");
    }
    if Span::raw(text).width() <= max_width {
        return Cow::Borrowed(text);
    }
    let budget = max_width.saturating_sub(Span::raw("…").width());
    let mut out = String::new();
    let mut used = 0;
    for grapheme in Line::raw(text).styled_graphemes(Style::default()) {
        let width = Span::raw(grapheme.symbol).width();
        if used + width > budget {
            break;
        }
        out.push_str(grapheme.symbol);
        used += width;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    Cow::Owned(out)
}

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

pub(super) fn wrap_text(raw: &str, width: u16) -> Vec<String> {
    let width = usize::from(width);
    if width == 0 {
        return Vec::new();
    }
    let clean = clean(raw);
    if clean.is_empty() {
        return vec![String::new()];
    }
    if Span::raw(clean.as_ref()).width() <= width {
        return vec![clean.into_owned()];
    }
    let line = Line::raw(clean.as_ref());
    let graphemes: Vec<(&str, usize, bool)> = line
        .styled_graphemes(Style::default())
        .filter_map(|grapheme| {
            let sym_width = Span::raw(grapheme.symbol).width();
            (sym_width <= width).then_some((
                grapheme.symbol,
                sym_width,
                grapheme.symbol.chars().all(char::is_whitespace),
            ))
        })
        .collect();
    if graphemes.is_empty() {
        return vec![String::new()];
    }
    let mut rows = Vec::new();
    let mut start = 0;
    while start < graphemes.len() {
        let mut end = start;
        let mut cells = 0;
        while end < graphemes.len() {
            let sym_width = graphemes[end].1;
            if cells + sym_width > width {
                break;
            }
            cells += sym_width;
            end += 1;
        }
        if end == start {
            end = start + 1;
        }
        if end == graphemes.len() {
            let text: String = graphemes[start..end].iter().map(|(s, _, _)| *s).collect();
            rows.push(text.trim_end().to_owned());
            break;
        }
        let break_ws = if graphemes[end].2 {
            Some(end)
        } else {
            (start..end).rev().find(|&i| graphemes[i].2)
        };
        let (slice_end, next_start) = if let Some(ws) = break_ws {
            let mut slice_end = ws;
            while slice_end > start && graphemes[slice_end - 1].2 {
                slice_end -= 1;
            }
            let mut next = ws + 1;
            while next < graphemes.len() && graphemes[next].2 {
                next += 1;
            }
            if slice_end > start {
                (slice_end, next)
            } else {
                (end, end)
            }
        } else {
            (end, end)
        };
        let text: String = graphemes[start..slice_end]
            .iter()
            .map(|(s, _, _)| *s)
            .collect();
        rows.push(text);
        start = next_start.max(start + 1);
    }
    rows
}
