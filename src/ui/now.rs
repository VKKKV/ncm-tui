use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use super::theme::{BOLD, MUTED, RED, RULE, TEXT, clean, fit, rule, time_fixed, wrap_text};
use super::{View, cover, lists, row, take_rows};
use crate::model::BackendStatus;

pub(super) fn header(
    frame: &mut Frame,
    area: Rect,
    view: &View<'_>,
    cover_height: u16,
    list: bool,
) {
    let width = usize::from(area.width);
    frame.render_widget(Line::styled(fit("NOW PLAYING", width), MUTED), row(area, 0));
    let track = view.playback.track.as_ref();
    let title = track.map_or("Nothing playing", |t| t.title.as_str());
    if track.is_some() {
        let mut spans = Vec::new();
        let mut avail = width;
        if let Some(liked) = view.playback.liked {
            let heart = if liked { "♥" } else { "♡" };
            avail = avail.saturating_sub(Span::raw(heart).width() + 1);
            spans.push(Span::styled(heart, if liked { RED } else { MUTED }));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(fit(title, avail).into_owned(), BOLD));
        frame.render_widget(Line::from(spans), row(area, 1));
    } else {
        frame.render_widget(
            Line::styled(fit(title, width).into_owned(), BOLD),
            row(area, 1),
        );
    }
    if let Some(track) = track {
        let mut detail = String::from(clean(&track.artist).as_ref());
        if !track.album.is_empty() {
            if !track.artist.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(clean(&track.album).as_ref());
        }
        frame.render_widget(
            Line::styled(fit(&detail, width).into_owned(), MUTED),
            row(area, 2),
        );
    }
    let (_, remaining) = take_rows(area, 3);
    let (picture, remaining) = take_rows(remaining, cover_height);
    if cover_height > 0 && view.playback.track.is_some() && view.track_overlay.is_none() {
        cover::picture(frame, picture, view.album_art, title, view.image_picker);
    }
    frame.render_widget(rule(area.width), row(remaining, 0));
    if let Some(track) = track {
        progress(frame, row(remaining, 1), view.elapsed, track.duration);
    }
    let (_, feedback) = take_rows(remaining, 2);
    let feedback = match view.status {
        BackendStatus::Error(reason) | BackendStatus::Setup(reason) => {
            let (error, rest) = take_rows(feedback, 1);
            frame.render_widget(Line::styled(clean(reason), RED), error);
            rest
        }
        _ => feedback,
    };
    if !list && let Some(notice) = view.notice {
        frame.render_widget(
            Paragraph::new(Line::styled(clean(notice), RED)).wrap(Wrap { trim: true }),
            feedback,
        );
        return;
    }
    if let Some(message) = view.message {
        frame.render_widget(
            Paragraph::new(Line::styled(clean(message), MUTED)).wrap(Wrap { trim: true }),
            feedback,
        );
    }
}

fn progress(frame: &mut Frame, area: Rect, elapsed: f64, duration: f64) {
    let elapsed_label = time_fixed(elapsed, 5);
    let width = usize::from(area.width);
    let label_width = elapsed_label.chars().count();
    let bar = width.saturating_sub(label_width + 2).min(40);
    let fraction = if elapsed.is_finite() && duration.is_finite() && duration > 0.0 {
        (elapsed / duration).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = (bar as f64 * fraction).floor() as usize;
    let tip = if filled > 0 && filled < bar {
        "╸"
    } else {
        ""
    };
    let remainder = bar - filled - usize::from(!tip.is_empty());
    let line = Line::from(vec![
        Span::styled("━".repeat(filled), TEXT),
        Span::styled(tip, TEXT),
        Span::styled("─".repeat(remainder), RULE),
        Span::styled(if bar > 0 { "  " } else { "" }, MUTED),
        Span::styled(elapsed_label, MUTED),
    ]);
    frame.render_widget(line, area);
}

pub(super) fn body(frame: &mut Frame, content: Rect, view: &View<'_>) {
    if content.is_empty() {
        return;
    }
    if view.playback.track.is_none() {
        frame.render_widget(Line::styled("LAST KNOWN QUEUE", MUTED), row(content, 0));
        let (_, queue) = take_rows(content, 1);
        lists::rows(frame, queue, view, "Queue is empty");
        return;
    }
    if view.lyrics.is_empty() {
        frame.render_widget(Line::styled("No lyrics available", MUTED), row(content, 0));
        return;
    }
    lyrics(frame, content, view);
}

pub(super) fn lyrics(frame: &mut Frame, content: Rect, view: &View<'_>) {
    if content.is_empty() {
        return;
    }
    if view.lyrics.is_empty() {
        frame.render_widget(Line::styled("No lyrics available", MUTED), row(content, 0));
        return;
    }
    let next = view
        .lyrics
        .partition_point(|lyric| lyric.at <= view.elapsed);
    let current = next.checked_sub(1);
    let mut visual = Vec::new();
    let mut current_span = None;
    for (index, lyric) in view.lyrics.iter().enumerate() {
        let is_current = current == Some(index);
        let start_row = visual.len();
        for line in wrap_text(&lyric.text, content.width) {
            visual.push((line, is_current));
        }
        if is_current {
            current_span = Some((start_row, visual.len()));
        }
    }
    let max_rows = usize::from(content.height);
    let total = visual.len();
    let scroll = if total <= max_rows {
        0
    } else if let Some((cur_start, cur_end)) = current_span {
        let cur_len = cur_end.saturating_sub(cur_start);
        cur_start
            .saturating_sub(max_rows.saturating_sub(cur_len) / 2)
            .min(total.saturating_sub(max_rows))
    } else {
        0
    };
    for (y, (line, is_current)) in visual.into_iter().skip(scroll).take(max_rows).enumerate() {
        let style = if is_current { BOLD } else { MUTED };
        frame.render_widget(Line::styled(line, style), row(content, y as u16));
    }
}
