use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders};
use ratatui_image::picker::Picker;

use super::take_rows;
use super::theme::{MUTED, RULE};
use crate::cover::Art;

pub(super) fn panel(
    frame: &mut Frame,
    area: Rect,
    label: &str,
    art: Option<&Art>,
    seed: &str,
    picker: Option<&Picker>,
) {
    let max_height = (area.width / 2).saturating_add(1).min(18);
    let image_height = area.height.saturating_sub(1).min(max_height);
    if image_height < 3 || area.height < 4 {
        return;
    }
    let height = image_height + 1;
    let block = Rect::new(
        area.x,
        area.y + area.height.saturating_sub(height) / 2,
        area.width,
        height,
    );
    let (heading, body) = take_rows(block, 1);
    frame.render_widget(Line::styled(label, MUTED), heading);
    picture(frame, body, art, seed, picker);
}

pub(super) fn picture(
    frame: &mut Frame,
    area: Rect,
    art: Option<&Art>,
    seed: &str,
    picker: Option<&Picker>,
) {
    let max_height = (area.width / 2).saturating_add(1).min(18);
    let height = area.height.min(max_height);
    let width = area.width.min(2 * height.saturating_sub(1));
    if width < 3 || height < 3 {
        return;
    }
    let border = Block::default().borders(Borders::ALL).border_style(RULE);
    let outer = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    let inner = border.inner(outer);
    frame.render_widget(border, outer);

    if let Some(art) = art
        && art.render(frame, inner, picker)
    {
        return;
    }

    let hash = seed.bytes().fold(0x811c9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    });
    let width = u32::from(inner.width);
    let height = 2 * u32::from(inner.height);
    for dy in 0..inner.height {
        for dx in 0..inner.width {
            let pixel = |y| {
                let x = u32::from(dx);
                let [r, g, b] = match art {
                    Some(art) => art.sample(x, y, width, height),
                    None => procedural(hash, x * 64 / width, y * 64 / height),
                };
                Color::Rgb(r, g, b)
            };
            let y = 2 * u32::from(dy);
            if let Some(cell) = frame.buffer_mut().cell_mut((inner.x + dx, inner.y + dy)) {
                cell.set_symbol("▀").set_fg(pixel(y)).set_bg(pixel(y + 1));
            }
        }
    }
}

pub(super) fn sidebar(frame: &mut Frame, area: Rect, wide: bool, view: &super::View<'_>) {
    if area.width < 3 || area.height < 4 {
        return;
    }
    if view.playback.track.is_none() && view.album_title.is_none() {
        return;
    }
    let title = view.album_title.unwrap_or_else(|| {
        view.playback
            .track
            .as_ref()
            .map_or("Nothing playing", |track| track.title.as_str())
    });
    let show_playlist =
        wide && view.playlist_title.is_some() && view.playlist_art.is_some() && area.height >= 9;
    if show_playlist {
        let album_height = area.height.saturating_sub(1) / 2;
        let (album, rest) = take_rows(area, album_height);
        let (_, playlist) = take_rows(rest, 1);
        panel(
            frame,
            album,
            "ALBUM",
            view.album_art,
            title,
            view.image_picker,
        );
        panel(
            frame,
            playlist,
            view.playlist_label,
            view.playlist_art,
            view.playlist_title.unwrap_or("Playlist"),
            view.image_picker,
        );
    } else {
        panel(
            frame,
            area,
            "ALBUM",
            view.album_art,
            title,
            view.image_picker,
        );
    }
}

fn procedural(seed: u32, x: u32, y: u32) -> [u8; 3] {
    let dx = x.abs_diff(19 + (seed & 15));
    let dy = y.abs_diff(19 + ((seed >> 4) & 15));
    let rings = (dx * dx + dy * dy) / 38;
    let stripe = (x + y * (1 + ((seed >> 8) & 3))) / 9;
    let light = ((rings * 3) % 41 + (stripe % 4) * 9 + (63 - y) / 2) as u8;
    [
        30 + (seed >> 16 & 95) as u8 + light,
        22 + (seed >> 24 & 63) as u8 + light / 2,
        35 + (seed >> 9 & 95) as u8 + light,
    ]
}
