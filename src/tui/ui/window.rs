use ratatui::widgets::TableState;
use std::ops::Range;

/// Ratatui's `visible_rows` for single-line rows without margins. Keep absolute
/// indices for hit testing and scrolling, but select within the rendered slice.
pub(super) struct Window {
    pub range: Range<usize>,
    pub state: TableState,
}

impl Window {
    pub fn new(count: usize, offset: usize, selected: Option<usize>, height: u16) -> Self {
        let height = usize::from(height);
        let last = count.saturating_sub(1);
        let selected = selected.filter(|_| count > 0).map(|i| i.min(last));
        let mut start = offset.min(last);
        if let Some(i) = selected {
            start = start.min(i).max((i + 1).saturating_sub(height));
        }
        let range = start..count.min(start.saturating_add(height));
        let state = TableState::default()
            .with_selected(selected.filter(|i| range.contains(i)).map(|i| i - start));
        Self { range, state }
    }

    pub fn offset(&self) -> usize {
        self.range.start + self.state.offset()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::layout::{Constraint, Rect};
    use ratatui::widgets::{HighlightSpacing, Row, StatefulWidget, Table};

    #[test]
    fn window_matches_full_table_buffer_and_scroll_position() {
        for count in [0, 1, 13] {
            for height in [0, 1, 4, 15] {
                let area = Rect::new(0, 0, 10, height + 1);
                let render = |range: Range<usize>, state: &mut TableState| {
                    let mut buffer = Buffer::empty(area);
                    Table::new(
                        range.map(|i| Row::new([i.to_string()])),
                        [Constraint::Length(7)],
                    )
                    .header(Row::new(["index"]))
                    .highlight_spacing(HighlightSpacing::Always)
                    .highlight_symbol(">")
                    .render(area, &mut buffer, state);
                    buffer
                };
                for offset in [0, 3, 12, 30] {
                    for selected in [None, Some(0), Some(5), Some(12), Some(30)] {
                        let mut full = TableState::default()
                            .with_offset(offset)
                            .with_selected(selected);
                        let mut window = Window::new(count, offset, selected, height);
                        assert!(window.range.len() <= usize::from(height));
                        assert_eq!(
                            render(0..count, &mut full),
                            render(window.range.clone(), &mut window.state)
                        );
                        assert_eq!(
                            full.offset(),
                            window.offset(),
                            "{count} {height} {offset} {selected:?}"
                        );
                    }
                }
            }
        }
    }
}
