use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::theme::{BOLD, MUTED, RED, TEXT, clean, time};
use super::{View, take_cols};
use crate::model::BackendStatus;

fn backend(status: &BackendStatus) -> (&str, &str, Style) {
    match status {
        BackendStatus::Checking => ("◌", "checking", MUTED),
        BackendStatus::Ready => ("●", "ncm-cli", TEXT),
        BackendStatus::Demo => ("●", "demo", TEXT),
        BackendStatus::Setup(_) => ("●", "setup required", RED),
        BackendStatus::Error(_) => ("●", "backend error", RED),
    }
}

pub(super) fn top(frame: &mut Frame, area: Rect, status: &BackendStatus) {
    let (dot, _, style) = backend(status);
    let device = Line::from(vec![
        Span::styled(dot, style),
        Span::styled(" ncm-cli", MUTED),
    ]);
    let device_width = device.width() as u16;
    if area.width <= device_width {
        frame.render_widget(device, area);
        return;
    }
    let (keys, device_area) = take_cols(area, area.width - device_width);
    let mut spans = vec![Span::styled("KEYS  ", MUTED)];
    for (key, meaning) in [
        ("[j/k]", " ROW  "),
        ("[h/l]", " PANE  "),
        ("[/]", " SEARCH  "),
        ("[?]", " ALL"),
    ] {
        spans.push(Span::styled(key, TEXT));
        spans.push(Span::styled(meaning, MUTED));
    }
    frame.render_widget(Line::from(spans), keys);
    frame.render_widget(device, device_area);
}

pub(super) fn bottom(frame: &mut Frame, area: Rect, view: &View<'_>) {
    if view.confirm_clear {
        frame.render_widget(
            Line::styled("Clear queue? [y / Enter] yes  [n / Esc] cancel", RED),
            area,
        );
        return;
    }
    if let Some((buffer, cursor)) = view.editor {
        editor(frame, area, view.mode, buffer, cursor);
        return;
    }
    let (dot, backend, style) = backend(view.status);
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
        .map_or("––".into(), |i| format!("{:02}", i.saturating_add(1)));
    let length = view
        .playback
        .queue_len
        .map_or("––".into(), |n| format!("{n:02}"));
    let total = view
        .playback
        .track
        .as_ref()
        .map_or("–:––".into(), |t| time(t.duration));
    let pending = if view.pending { "  …" } else { "" };
    let suffix = format!(
        "  {playing}  {index}/{length}  {}/{total}  {}%  ? help",
        time(view.elapsed),
        view.playback.volume
    );
    let mut spans = vec![
        Span::styled(
            clean(view.mode),
            RED.add_modifier(ratatui::style::Modifier::BOLD),
        ),
        Span::styled(format!("  {dot} {backend}"), style),
        Span::styled(pending, MUTED),
    ];
    if area.width < 55 {
        spans.push(Span::styled(format!("  {playing}  ? help"), MUTED));
    } else {
        spans.push(Span::styled(suffix, MUTED));
    }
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
