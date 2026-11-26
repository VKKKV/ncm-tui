use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::theme::{ACCENT, BG, BOLD, MUTED, RED};
use super::{View, row};

const TABS: [&str; 6] = ["now", "search", "queue", "playlists", "albums", "help"];
const FULL_HORIZONTAL: u16 = 55;
const VERTICAL_WIDTH: u16 = 13;

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &View<'_>, horizontal: bool) {
    let mut spans = Vec::new();
    let offset = if horizontal {
        0
    } else {
        area.height.saturating_sub(TABS.len() as u16) / 2
    };
    for (index, label) in TABS.into_iter().enumerate() {
        let active = view.tab == index;
        let focused = view.rail_focused && view.rail_selection == index;
        let number = if index == 5 {
            "?".to_string()
        } else {
            (index + 1).to_string()
        };
        let style = if focused {
            Style::new()
                .fg(BG)
                .bg(ACCENT)
                .add_modifier(ratatui::style::Modifier::BOLD)
        } else if active {
            RED.add_modifier(ratatui::style::Modifier::BOLD)
        } else {
            MUTED
        };
        if horizontal {
            if index > 0 {
                spans.push(Span::raw("  "));
            }
            let tab = if area.width < FULL_HORIZONTAL && !active && !focused {
                number.to_string()
            } else {
                format!("{number} {label}")
            };
            spans.push(Span::styled(tab, style));
        } else {
            let marker = if focused { "▌" } else { " " };
            let number_style = if focused { style } else { MUTED };
            let row_area = row(area, offset + index as u16);
            let pad = row_area.width.saturating_sub(VERTICAL_WIDTH) / 2;
            let tab_area = Rect::new(
                row_area.x + pad,
                row_area.y,
                row_area.width.saturating_sub(pad),
                row_area.height,
            );
            frame.render_widget(
                Line::from(vec![
                    Span::styled(marker, if focused { RED } else { BOLD }),
                    Span::styled(format!("{number}  "), number_style),
                    Span::styled(format!("{label:<9}"), style),
                ]),
                tab_area,
            );
        }
    }
    if horizontal {
        frame.render_widget(Line::from(spans), area);
    }
}
