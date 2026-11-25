use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use super::theme::{BOLD, MUTED, RED, TEXT, clean, time};
use super::{View, row, take_cols, take_rows};
use crate::model::{BackendStatus, SETUP_COMMANDS};

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &View<'_>) {
    let (header, items) = take_rows(area, 1);
    let (label, hint, empty) = match view.tab {
        1 => ("SEARCH", "[/] search songs", "No results"),
        2 => ("QUEUE", "[x] clear", "Queue is empty"),
        3 => (
            "LISTS",
            "[d] daily  [u] favorites  [/] search",
            "No lists or recommendations",
        ),
        _ => ("", "", "No results"),
    };
    let mut spans = vec![Span::styled(label, BOLD), Span::raw("  ")];
    if matches!(view.tab, 1 | 3) && !view.query.is_empty() {
        spans.push(Span::styled("/ ", MUTED));
        spans.push(Span::styled(clean(view.query), TEXT));
    } else {
        spans.push(Span::styled(hint, MUTED));
    }
    frame.render_widget(Line::from(spans), header);
    if view.notice.is_none() || !view.rows.is_empty() {
        rows(frame, items, view, empty);
    }
}

pub(super) fn rows(frame: &mut Frame, area: Rect, view: &View<'_>, empty: &str) {
    if area.is_empty() {
        return;
    }
    if view.rows.is_empty() {
        frame.render_widget(Line::styled(empty, MUTED), row(area, 0));
        return;
    }
    let selected = view.selected.min(view.rows.len() - 1);
    let height = usize::from(area.height);
    let start = selected
        .saturating_sub(height / 2)
        .min(view.rows.len().saturating_sub(height));
    let columns = area.width;
    let duration_width = if columns >= 20 { 7 } else { 0 };
    let detail_width = if columns >= 32 {
        (columns - duration_width) / 2
    } else {
        0
    };
    for (i, item) in view.rows.iter().skip(start).take(height).enumerate() {
        let focused = start + i == selected && !view.rail_focused && view.tab != 0;
        let style = if !item.playable {
            MUTED
        } else if focused || item.current {
            BOLD
        } else {
            TEXT
        };
        let style = if focused && !item.playable {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        };
        let marker = if focused { "›" } else { " " };
        let state = if item.current {
            "▶"
        } else if !item.playable {
            "×"
        } else {
            " "
        };
        let (title, rest) = take_cols(row(area, i as u16), columns - detail_width - duration_width);
        let (detail, duration) = take_cols(rest, detail_width);
        frame.render_widget(
            Line::from(vec![
                Span::styled(marker, style),
                Span::styled(state, style),
                Span::raw(" "),
                Span::styled(clean(&item.title), style),
            ]),
            title,
        );
        frame.render_widget(Line::styled(clean(&item.detail), MUTED), detail);
        if let Some(seconds) = item.duration {
            frame.render_widget(
                Line::styled(time(seconds), MUTED).alignment(Alignment::Right),
                duration,
            );
        }
    }
}

pub(super) fn setup(frame: &mut Frame, area: Rect, view: &View<'_>) {
    let (heading, rest) = take_rows(area, 1);
    frame.render_widget(Line::styled("NCM-CLI SETUP", BOLD), heading);
    let (commands, notes) = take_rows(rest, SETUP_COMMANDS.len() as u16);
    render_commands(frame, commands);
    let reason = match view.status {
        BackendStatus::Setup(reason) | BackendStatus::Error(reason) => Some(reason.as_str()),
        _ => None,
    };
    let mut lines = Vec::new();
    if let Some(reason) = reason {
        lines.push(Line::styled(clean(reason), RED));
    }
    lines.push(Line::styled(
        "Run these in your shell, then press r to retry.",
        MUTED,
    ));
    lines.push(Line::styled(
        "Linux playback uses mpv. Use --demo to try the TUI offline.",
        MUTED,
    ));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), notes);
}

const KEYMAP: &[&str] = &[
    "gt / gT  Tab/Shift+Tab   Cycle",
    "1–5   Jump to tab",
    "h/l   Focus rail/main",
    "j/k   Move · g/G   First/last",
    "Ctrl+u/d   Half page",
    "Enter   Play/Open tab or list",
    "/  Search (playlist in Lists)",
    ":   Command · Esc   Cancel",
    "Space   Toggle playback",
    "[ / ]   Previous/next track",
    "Left/Right   Seek −/+",
    "+/-   Adjust volume",
    "a   Append · x   Clear queue",
    "d/u   Refresh daily/favorites",
    "r   Refresh · ? Help · q Quit",
];

const COMMANDS: &[&str] = &[
    ":q  :tab <n>  :refresh",
    ":play  :pause  :next  :prev",
    ":seek <seconds>  :vol <n>",
    ":search <q>  :playlist <query>",
    ":setup  :login",
];

pub(super) fn help(frame: &mut Frame, area: Rect) {
    let columns = area.width;
    let (keys, setup) = if columns >= 62 {
        let (keys, rest) = take_cols(area, columns - 33);
        (keys, take_cols(rest, 1).1)
    } else {
        take_rows(area, KEYMAP.len() as u16 + 2)
    };
    frame.render_widget(Line::styled("KEYMAP", BOLD), row(keys, 0));
    for (i, key) in KEYMAP.iter().enumerate() {
        frame.render_widget(Line::styled(*key, TEXT), row(keys, i as u16 + 1));
    }
    frame.render_widget(Line::styled("COMMANDS", BOLD), row(setup, 0));
    for (i, command) in COMMANDS.iter().enumerate() {
        frame.render_widget(Line::styled(*command, TEXT), row(setup, i as u16 + 1));
    }
    let offset = COMMANDS.len() as u16 + 2;
    frame.render_widget(Line::styled("SETUP", BOLD), row(setup, offset));
    render_commands(frame, take_rows(setup, offset + 1).1);
}

fn render_commands(frame: &mut Frame, area: Rect) {
    for (i, command) in SETUP_COMMANDS.iter().enumerate() {
        frame.render_widget(Line::styled(*command, TEXT), row(area, i as u16));
    }
}
