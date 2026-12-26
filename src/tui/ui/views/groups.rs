//! Tables whose rows sit under group headers. The cursor counts list rows
//! only, so a header is never selected as a row.

use crate::tui::format;
use crate::tui::ui::columns::{ColumnFit, TableLayout};
use crate::tui::ui::pane::PaneHits;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row};
use std::cell::Cell as Shared;
use std::ops::Range;

/// Where one group is in the drawn table. `list` rows count what the cursor
/// moves over; `drawn` rows count the headers too.
struct Group<'a> {
    label: Option<&'a str>,
    list: usize,
    len: usize,
    /// The drawn row where the group starts: its header, if it has one.
    top: usize,
    /// The drawn row of its first list row.
    drawn: usize,
    /// Whether the list rows are drawn, and not only the header.
    open: bool,
}

#[derive(Default)]
pub(super) struct GroupedRows<'a> {
    count: usize,
    groups: Vec<Group<'a>>,
    len: usize,
}

impl<'a> GroupedRows<'a> {
    pub(super) fn push(&mut self, label: Option<&'a str>, open: bool, len: usize) {
        let top = self.count;
        let drawn = top + usize::from(label.is_some());
        self.groups.push(Group {
            label,
            list: self.len,
            len,
            top,
            drawn,
            open,
        });
        self.count = drawn + if open { len } else { 0 };
        self.len += len;
    }

    pub(super) fn count(&self) -> usize {
        self.count
    }

    pub(super) fn visible(
        &self,
        range: Range<usize>,
        header: impl Fn(&str, Range<usize>) -> Row<'static>,
        member: impl Fn(usize) -> Row<'static>,
    ) -> Vec<Row<'static>> {
        let mut rows = Vec::with_capacity(range.len());
        for group in &self.groups {
            if group.top >= range.end {
                break;
            }
            if let Some(label) = group.label
                && range.contains(&group.top)
            {
                rows.push(header(label, group.list..group.list + group.len));
            }
            if group.open {
                let start = group.drawn.max(range.start);
                let end = (group.drawn + group.len).min(range.end);
                rows.extend((start..end).map(|i| member(group.list + i - group.drawn)));
            }
        }
        rows
    }

    /// The drawn row of list row `selected`: its header in a closed group.
    pub(super) fn cursor(&self, selected: usize, viewport: &Shared<usize>) -> Option<usize> {
        let group = self
            .groups
            .iter()
            .find(|group| selected < group.list + group.len)?;
        if !group.open {
            return Some(group.top);
        }
        let row = group.drawn + selected - group.list;
        if selected == group.list {
            // Scrolling up to a group's first row shows its header.
            viewport.set(viewport.get().min(group.top));
        }
        Some(row)
    }

    /// Records click targets for the rows drawn in `rect`, whose first row is
    /// row `offset` of the table. A header gets none, so a click on one cannot
    /// pick a row. In a closed group a click on the header picks the group.
    pub(super) fn push_hits(&self, hits: &PaneHits<'_>, rect: Rect, offset: usize) {
        let cells = |rows: usize| u16::try_from(rows).unwrap_or(u16::MAX);
        let bottom = offset + usize::from(rect.height);
        for group in &self.groups {
            let (first, len) = if group.open {
                (group.drawn, group.len)
            } else {
                (group.top, group.drawn - group.top)
            };
            let from = first.max(offset);
            let to = (first + len).min(bottom);
            if from < to {
                hits.push_rows(
                    Rect {
                        y: rect.y + cells(from - offset),
                        height: cells(to - from),
                        ..rect
                    },
                    group.list + from - first,
                );
            }
        }
    }
}

/// A header's label and row count, across the shown columns of `columns`.
pub(super) fn header_cell(
    prefix: &str,
    label: &str,
    count: usize,
    columns: Range<usize>,
    fit: &ColumnFit,
    layout: &TableLayout,
) -> Cell<'static> {
    let widths: Vec<u16> = columns
        .filter(|&idx| fit.shows(idx))
        .map(|idx| layout.width(idx))
        .collect();
    let span = u16::try_from(widths.len()).unwrap_or(u16::MAX);
    let width = widths.iter().sum::<u16>() + layout.spacing * span.saturating_sub(1);
    let count = format!(" ({count})");
    let room = usize::from(width)
        .saturating_sub(count.len())
        .saturating_sub(format::display_width(prefix));
    let label = if format::display_width(label) > room {
        format::pad_or_clip(label, room)
    } else {
        label.to_string()
    };
    Cell::from(Line::from(vec![
        Span::styled(format!("{prefix}{label}"), format::bold()),
        Span::styled(count, format::dim()),
    ]))
    .column_span(span)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_headers_and_members_are_formatted() {
        let mut groups = GroupedRows::default();
        groups.push(Some("first"), true, 500);
        groups.push(Some("closed"), false, 100);
        groups.push(Some("last"), true, 500);
        let rows = groups.visible(
            500..504,
            |label, members| Row::new([format!("{label} {}", members.len())]),
            |i| Row::new([i.to_string()]),
        );
        assert_eq!(
            rows,
            ["499", "closed 100", "last 500", "600"].map(|text| Row::new([text]))
        );
        let viewport = Shared::new(503);
        assert_eq!(groups.cursor(550, &viewport), Some(501));
        assert_eq!(groups.cursor(600, &viewport), Some(503));
        assert_eq!(viewport.get(), 502);
    }
}
