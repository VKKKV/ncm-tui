use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::theme::{BOLD, DIM_RED, MUTED, RED};
use super::{View, row};

const TABS: [&str; 5] = ["now", "search", "queue", "lists", "help"];

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &View<'_>, horizontal: bool) {
    let mut spans = Vec::new();
    for (index, label) in TABS.into_iter().enumerate() {
        let active = view.tab == index;
        let focused = view.rail_focused && view.rail_selection == index;
        let number = index + 1;
        let style = if active { RED } else { MUTED };
        let style = if focused {
            style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            style
        };
        if horizontal {
            if index > 0 {
                spans.push(Span::raw("  "));
            }
            let tab = if area.width < 43 && !active && !focused {
                number.to_string()
            } else {
                format!("{number} {label}")
            };
            spans.push(Span::styled(tab, style));
        } else {
            let marker = if focused { "›" } else { " " };
            let stub = if active { "──" } else { "─ " };
            frame.render_widget(
                Line::from(vec![
                    Span::styled(marker, BOLD),
                    Span::styled(format!("{number}  "), MUTED),
                    Span::styled(format!("{label:>13}"), style),
                    Span::raw(" "),
                    Span::styled(stub, if active { DIM_RED } else { MUTED }),
                ]),
                row(area, index as u16),
            );
        }
    }
    if horizontal {
        frame.render_widget(Line::from(spans), area);
    }
}
