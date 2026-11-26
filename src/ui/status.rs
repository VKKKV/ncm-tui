use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::View;
use super::theme::{BOLD, MUTED, RED, TEXT, clean, time, time_fixed};
use crate::model::BackendStatus;

fn backend(status: &BackendStatus) -> (&str, Style) {
    match status {
        BackendStatus::Checking => ("checking", MUTED),
        BackendStatus::Ready => ("ncm-tui", TEXT),
        BackendStatus::Setup(_) => ("setup required", RED),
        BackendStatus::Error(_) => ("backend error", RED),
    }
}

pub(super) fn top(frame: &mut Frame, area: Rect, status: &BackendStatus) {
    let (backend, style) = backend(status);
    frame.render_widget(Line::from(vec![Span::styled(backend, style)]), area);
}

fn mode_style(mode: &str) -> Style {
    match mode {
        "MUSIC" => Style::new()
            .fg(Color::Rgb(6, 6, 6))
            .bg(Color::Rgb(255, 62, 62))
            .add_modifier(Modifier::BOLD),
        "NORMAL" => Style::new()
            .fg(Color::Rgb(237, 237, 237))
            .bg(Color::Rgb(34, 34, 34))
            .add_modifier(Modifier::BOLD),
        _ => Style::new()
            .fg(Color::Rgb(6, 6, 6))
            .bg(Color::Rgb(190, 150, 70))
            .add_modifier(Modifier::BOLD),
    }
}

pub(super) fn bottom(frame: &mut Frame, area: Rect, view: &View<'_>) {
    if view.confirm_clear {
        frame.render_widget(
            Line::styled("Clear queue? [y / Enter] yes  [n / Esc] cancel", RED),
            area,
        );
        return;
    }
    if view.mode.eq_ignore_ascii_case("MUSIC") {
        frame.render_widget(
            Line::styled(
                "MUSIC  h/l prev·next  j/k vol  H/L ±5s  Space play  Esc exit",
                MUTED,
            ),
            area,
        );
        return;
    }
    if let Some((buffer, cursor)) = view.editor {
        editor(frame, area, view.mode, buffer, cursor);
        return;
    }
    let playing = if view.buffering {
        "buffering"
    } else if view.playback.playing {
        "playing"
    } else if view.playback.track.is_some() {
        "paused"
    } else {
        "stopped"
    };
    let index = view
        .playback
        .queue_index
        .map_or("––".into(), |i| format!("{:>3}", i.saturating_add(1)));
    let length = view
        .playback
        .queue_len
        .map_or("––".into(), |n| format!("{n:<3}"));
    let total = view
        .playback
        .track
        .as_ref()
        .map_or_else(|| "–:––".into(), |t| time(t.duration));
    let position = format!("{index}/{length}");
    let raw_mode = clean(view.mode).to_ascii_uppercase();
    let mode_padding = " ".repeat(8usize.saturating_sub(raw_mode.chars().count()));
    let mode_style = mode_style(&raw_mode);
    let pending = if view.pending { "·" } else { " " };
    let showcmd = format!("{:<8}", view.showcmd.as_deref().unwrap_or(""));
    let total_label = format!("{total:<5}");
    let clock = format!("{}/{total_label}", time_fixed(view.elapsed, 5));
    let focus = if view.rail_focused { "rail" } else { "main" };
    let suffix = format!(
        "  {playing:<9}  {position}  {clock}  {:>3}%  FOCUS {focus:<4}  ? help",
        view.playback.volume
    );
    let middle = format!(
        "  {playing:<9}  {position}  {:>3}%  FOCUS {focus:<4}  ? help",
        view.playback.volume
    );
    let compact = format!("  {playing:<9}  FOCUS {focus:<4}  ? help");
    let available = usize::from(area.width.saturating_sub(17));
    let text = [&suffix, &middle, &compact]
        .into_iter()
        .find(|text| Span::raw(*text).width() <= available)
        .unwrap_or(&compact);
    let spans = vec![
        Span::styled(raw_mode, mode_style),
        Span::raw(mode_padding),
        Span::styled(pending, MUTED),
        Span::styled(showcmd, MUTED),
        Span::styled(text.to_owned(), MUTED),
    ];
    frame.render_widget(Line::from(spans), area);
}

fn editor(frame: &mut Frame, area: Rect, mode: &str, buffer: &str, cursor: usize) {
    let prompt = if mode.eq_ignore_ascii_case("search") {
        "/"
    } else {
        ":"
    };
    let mode_prefix = format!("{mode}  ");
    let show_mode = usize::from(area.width) > Span::raw(&mode_prefix).width() + 4;
    let prefix = if show_mode { mode_prefix.as_str() } else { "" };
    let prefix_width = Span::raw(prefix).width() as u16 + 1;
    let width = usize::from(area.width.saturating_sub(prefix_width));
    let cursor = buffer.floor_char_boundary(cursor.min(buffer.len()));
    let before = clean(&buffer[..cursor]);
    let after = clean(&buffer[cursor..]);
    let mut start = before.len();
    let mut cursor_col = 0;
    if width > 0 {
        for (index, _) in before.char_indices().rev() {
            let columns = Span::raw(&before[index..]).width();
            if columns >= width {
                break;
            }
            start = index;
            cursor_col = columns;
        }
    }
    frame.render_widget(
        Line::from(vec![
            Span::styled(prefix, RED),
            Span::styled(prompt, BOLD),
            Span::styled(&before[start..], TEXT),
            Span::styled(after, TEXT),
        ]),
        area,
    );
    if width > 0 && area.height > 0 {
        frame.set_cursor_position((area.x + prefix_width + cursor_col as u16, area.y));
    }
}
