use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui_image::picker::Picker;

use super::theme::{BG, BOLD, MUTED, RED, RULE, TEXT, clean, time};
use super::{TrackOverlay, cover, take_cols, take_rows};

pub(super) fn bounds(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let width = max_width.min(area.width.saturating_sub(2));
    let height = max_height.min(area.height.saturating_sub(2));
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

pub(super) fn centered(
    frame: &mut Frame,
    area: Rect,
    max_width: u16,
    max_height: u16,
    title: &str,
    footer: &str,
) -> Option<Rect> {
    let rect = bounds(area, max_width, max_height);
    if rect.width < 12 || rect.height < 6 {
        return None;
    }
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(RULE)
        .style(Style::new().bg(BG))
        .title(Line::styled(title.to_owned(), BOLD))
        .title_bottom(Line::styled(footer.to_owned(), MUTED).alignment(Alignment::Right));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.width >= 16 {
        let (_, padded) = take_cols(inner, 1);
        let (padded, _) = take_cols(padded, padded.width.saturating_sub(1));
        Some(padded)
    } else {
        Some(inner)
    }
}

pub(super) fn track_info_bounds(area: Rect) -> Rect {
    bounds(area, 72, 20)
}

pub(super) fn track_info(
    frame: &mut Frame,
    area: Rect,
    info: &TrackOverlay<'_>,
    picker: Option<&Picker>,
) {
    let Some(inner) = centered(frame, area, 72, 20, " TRACK INFO ", " Esc close ") else {
        return;
    };
    let mut lines = vec![
        Line::styled(clean(info.title).into_owned(), BOLD),
        Line::from(vec![
            Span::styled("Artist   ", MUTED),
            Span::styled(
                if info.artist.is_empty() {
                    "Unknown".to_owned()
                } else {
                    clean(info.artist).into_owned()
                },
                TEXT,
            ),
        ]),
        Line::from(vec![
            Span::styled("Album    ", MUTED),
            Span::styled(
                if info.album.is_empty() {
                    "Unknown".to_owned()
                } else {
                    clean(info.album).into_owned()
                },
                TEXT,
            ),
        ]),
        Line::from(vec![
            Span::styled("Duration ", MUTED),
            Span::styled(time(info.duration), TEXT),
        ]),
        Line::from(vec![
            Span::styled("Source   ", MUTED),
            Span::styled(clean(info.source).into_owned(), TEXT),
        ]),
        Line::from(vec![
            Span::styled("Liked    ", MUTED),
            match info.liked {
                Some(true) => Span::styled("♥ Liked", RED),
                Some(false) => Span::styled("♡ Not liked", MUTED),
                None => Span::styled("Unknown", MUTED),
            },
        ]),
        Line::from(vec![
            Span::styled("Status   ", MUTED),
            if info.playable {
                Span::styled("Playable", TEXT)
            } else {
                Span::styled("Unavailable", RED)
            },
        ]),
    ];
    let seed = if info.album.is_empty() {
        info.title
    } else {
        info.album
    };
    if inner.width >= 44 && inner.height >= 7 {
        let art_height = inner.height.min(11);
        let art_width = (art_height.saturating_mul(2)).min(inner.width / 3 + 4);
        let (art_col, rest) = take_cols(inner, art_width);
        let (_, text_col) = take_cols(rest, 2);
        cover::picture(frame, art_col, info.art, seed, picker);
        if text_col.height > lines.len() as u16 + 1 {
            lines.insert(3, Line::default());
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), text_col);
    } else if inner.height >= 14 {
        let (art_row, rest) = take_rows(inner, 6);
        let (_, text_row) = take_rows(rest, 1);
        cover::picture(frame, art_row, info.art, seed, picker);
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), text_row);
    } else {
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}
