//! The decoder's own panel: its face readouts, then its events, newest at the bottom.

use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};
use sdrmm_receiver::Entry;

use crate::{
    app::App,
    theme::{self, ACCENT, DIM, FAULT, LABEL, VALUE},
};

const KIND_WIDTH: usize = 10;

pub fn draw(frame: &mut Frame, app: &mut App, area: Rect) {
    let journal = &app.decodes.journal;
    let name = app.receiver.descriptor().map_or_else(
        || app.receiver.mode().to_owned(),
        |descriptor| descriptor.name,
    );
    let mut block = theme::panel(name);
    if journal.lost > 0 {
        block = block.title(Span::styled(
            format!(" {} lost ", journal.lost),
            Style::new().fg(FAULT),
        ));
    }
    let count = journal.entries.len();
    if count > 0 {
        block = block.title(
            Line::from(Span::styled(format!(" {count} "), Style::new().fg(LABEL))).right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    app.hits.log = inner;
    let mut lines = vec![readouts(&journal.readouts())];
    let room = usize::from(inner.height.saturating_sub(1));
    let end = count.saturating_sub(app.log_scroll.min(count.saturating_sub(room)));
    let start = end.saturating_sub(room);
    lines.extend(journal.entries.range(start..end).map(entry_line));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn readouts(pairs: &[(String, String)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, (label, value)) in pairs.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("  ·  ", Style::new().fg(DIM)));
        }
        spans.push(Span::styled(format!("{label} "), Style::new().fg(LABEL)));
        spans.push(Span::styled(value.clone(), Style::new().fg(VALUE).bold()));
    }
    Line::from(spans)
}

fn entry_line(entry: &Entry) -> Line<'static> {
    let text = if entry.suspect { LABEL } else { VALUE };
    let mut spans = vec![
        Span::styled(format!("{} ", entry.time), Style::new().fg(LABEL)),
        Span::styled(
            format!("{:<KIND_WIDTH$} ", entry.kind),
            Style::new().fg(ACCENT),
        ),
        Span::styled(entry.text.clone(), Style::new().fg(text)),
    ];
    for (label, value) in &entry.fields {
        spans.push(Span::styled(format!("   {label} "), Style::new().fg(LABEL)));
        spans.push(Span::styled(value.clone(), Style::new().fg(text)));
    }
    Line::from(spans)
}
