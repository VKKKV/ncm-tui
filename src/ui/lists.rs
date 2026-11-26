use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};

use super::theme::{BOLD, FOCUS_BG, MUTED, RED, TEXT, clean, time};
use super::{View, row, take_cols, take_rows};
use crate::keymap::KeymapHelp;
use crate::model::{BackendStatus, SETUP_COMMANDS};

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &View<'_>) {
    let (header, items) = take_rows(area, 1);
    let album_view = view.lists_title;
    let (label, hint, empty) = match view.tab {
        1 => ("SEARCH", "[/] search songs", "No results"),
        2 => ("QUEUE", "[x] clear", "Queue is empty"),
        3 if album_view.is_some() => (
            "ALBUM",
            view.lists_hint.unwrap_or("f favorite · Esc back"),
            "No album tracks",
        ),
        3 => (
            "LISTS",
            "[d] daily  [u] favorites  Enter play",
            "No lists or recommendations",
        ),
        _ => ("", "", "No results"),
    };
    let mut spans = vec![Span::styled(label, BOLD), Span::raw("  ")];
    if album_view.is_some() {
        spans.push(Span::styled(clean(album_view.unwrap_or_default()), TEXT));
        spans.push(Span::styled("  ", MUTED));
        spans.push(Span::styled(hint, MUTED));
    } else if matches!(view.tab, 1 | 3) && !view.query.is_empty() {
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
        let row_area = row(area, i as u16);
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
        if focused {
            frame.render_widget(Block::default().style(Style::new().bg(FOCUS_BG)), row_area);
        }
        let marker = if focused { "▌" } else { " " };
        let marker_style = if focused { RED } else { style };
        let state = if item.current {
            "▶"
        } else if !item.playable {
            "×"
        } else {
            " "
        };
        let (title, rest) = take_cols(row_area, columns - detail_width - duration_width);
        let (detail, duration) = take_cols(rest, detail_width);
        let secondary = if focused {
            MUTED.add_modifier(Modifier::BOLD)
        } else {
            MUTED
        };
        frame.render_widget(
            Line::from(vec![
                Span::styled(marker, marker_style),
                Span::styled(state, style),
                Span::raw(" "),
                Span::styled(clean(&item.title), style),
            ]),
            title,
        );
        frame.render_widget(Line::styled(clean(&item.detail), secondary), detail);
        if let Some(seconds) = item.duration {
            frame.render_widget(
                Line::styled(time(seconds), secondary).alignment(Alignment::Right),
                duration,
            );
        }
    }
}

pub(super) fn setup(frame: &mut Frame, area: Rect, view: &View<'_>) {
    let (heading, rest) = take_rows(area, 1);
    frame.render_widget(Line::styled("NCM-API SETUP", BOLD), heading);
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
        "Login uses a QR code. mpv is required for playback.",
        MUTED,
    ));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), notes);
}

const KEYMAP: &[&str] = &[
    "gt / gT  Tab/Shift+Tab  Cycle",
    "1–5   Jump to tab",
    "h/l   Focus rail/main",
    "j/k   Move · g/G   First/last",
    "Ctrl+u/d   Half page",
    "Enter   Play/Open tab or list",
    "/  Search (playlist in Lists)",
    ":   Command · Esc   Cancel",
    "Space   Toggle playback",
    "Daily first: sequential",
    "Daily finish: liked shuffle",
    "Liked playlist: shuffle",
    "Saved lists: sequential",
    "[ / ]   Previous/next track",
    "Left/Right   Seek −/+",
    "+/-   Adjust volume",
    "i/a   MUSIC control mode",
    "h/l   Previous/next track",
    "j/k   Volume down/up",
    "H/L   Seek −/+ · Space toggle",
    "Esc   Leave MUSIC",
    "Ctrl+a   Append · x   Clear",
    "d/u   Refresh daily/favorites",
    "A   Open current album",
    "f   Favorite album · Esc back",
    "r   Refresh · ? Help · q Quit",
];

const COMMANDS: &[&str] = &[
    ":q  :tab <n>  :refresh",
    ":play  :pause  :next  :prev",
    ":seek <seconds>  :vol <n>",
    ":search <q>  :playlist <query>",
    ":daily  :liked  :library",
    ":album  :setup  :login",
];

pub(super) fn help(frame: &mut Frame, area: Rect, view: &View<'_>) {
    if area.is_empty() {
        return;
    }
    let help = Help::new(view.vim_keymap, area.width);
    let offset = view.help_offset.min(help.max_offset(area.height));
    for (x, width, lines) in help.columns {
        let column = Rect::new(area.x + x, area.y, width, area.height);
        for (y, line) in lines
            .into_iter()
            .skip(offset)
            .take(usize::from(area.height))
            .enumerate()
        {
            frame.render_widget(line, row(column, y as u16));
        }
    }
}

pub(super) struct Help<'a> {
    columns: Vec<(u16, u16, Vec<Line<'a>>)>,
}

impl<'a> Help<'a> {
    pub(super) fn new(keymap: &'a KeymapHelp, width: u16) -> Self {
        let mut keys = vec![Line::styled("KEYMAP", BOLD)];
        keys.extend(KEYMAP.iter().map(|&key| Line::styled(key, TEXT)));

        let mut info = vec![Line::styled("COMMANDS", BOLD)];
        info.extend(COMMANDS.iter().map(|&command| Line::styled(command, TEXT)));
        info.push(Line::default());
        info.push(Line::styled("SETUP", BOLD));
        info.extend(SETUP_COMMANDS.map(|command| Line::styled(command, TEXT)));

        let mut vim = vec![Line::styled("VIM KEYMAP", BOLD)];
        vim.extend(
            keymap
                .sources
                .iter()
                .map(|path| Line::styled(clean(path), TEXT)),
        );
        vim.push(Line::styled(
            format!("timeout {} ms", keymap.timeout_ms),
            MUTED,
        ));
        if keymap.sources.is_empty() {
            vim.push(Line::styled("defaults / no config found", MUTED));
        } else if keymap.bindings.is_empty() {
            vim.push(Line::styled("defaults", MUTED));
        }
        vim.extend(
            keymap
                .bindings
                .iter()
                .map(|(action, keys)| Line::styled(format!("{action}  {keys}"), TEXT)),
        );
        if keymap.warnings != 0 || keymap.ignored != 0 {
            vim.push(Line::styled(
                format!("{} warnings · {} ignored", keymap.warnings, keymap.ignored),
                MUTED,
            ));
        }

        let columns = if width >= 62 {
            let setup_width = 32;
            let keys_width = width - setup_width - 1;
            info.push(Line::default());
            info.extend(vim);
            vec![
                (0, keys_width, wrap_rows(keys, keys_width)),
                (keys_width + 1, setup_width, wrap_rows(info, setup_width)),
            ]
        } else {
            info.push(Line::default());
            info.extend(keys);
            info.push(Line::default());
            info.extend(vim);
            vec![(0, width, wrap_rows(info, width))]
        };
        Self { columns }
    }

    pub(super) fn max_offset(&self, height: u16) -> usize {
        self.columns
            .iter()
            .map(|(_, _, lines)| lines.len().saturating_sub(usize::from(height)))
            .max()
            .unwrap_or(0)
    }
}

// Preserve every displayable part of a path or binding at narrow widths.
fn wrap_rows(lines: Vec<Line<'_>>, width: u16) -> Vec<Line<'_>> {
    let mut rows = Vec::new();
    let width = usize::from(width);
    for line in lines {
        if line.width() <= width {
            rows.push(line);
            continue;
        }
        let mut text = String::new();
        let mut cells = 0;
        for grapheme in line.styled_graphemes(Style::default()) {
            let size = Span::raw(grapheme.symbol).width();
            if size > width {
                continue;
            }
            if cells + size > width {
                rows.push(Line::styled(std::mem::take(&mut text), line.style));
                cells = 0;
            }
            text.push_str(grapheme.symbol);
            cells += size;
        }
        rows.push(Line::styled(text, line.style));
    }
    rows
}

fn render_commands(frame: &mut Frame, area: Rect) {
    for (i, command) in SETUP_COMMANDS.iter().enumerate() {
        frame.render_widget(Line::styled(*command, TEXT), row(area, i as u16));
    }
}
