use ratatui::{
    style::{Color, Style},
    symbols::border,
    text::Span,
    widgets::Block,
};

pub const BORDER: Color = Color::Rgb(44, 82, 100);
pub const TITLE: Color = Color::Rgb(0, 200, 220);
pub const LABEL: Color = Color::Rgb(112, 122, 134);
pub const VALUE: Color = Color::Rgb(226, 228, 222);
pub const ACCENT: Color = Color::Rgb(0, 200, 220);
pub const LIT: Color = Color::Rgb(255, 196, 64);
pub const GOOD: Color = Color::Rgb(70, 214, 120);
pub const WARN: Color = Color::Rgb(255, 176, 56);
pub const FAULT: Color = Color::Rgb(255, 86, 86);
pub const DIM: Color = Color::Rgb(62, 68, 78);
pub const GRID: Color = Color::Rgb(36, 42, 52);
pub const HELD: Color = Color::Rgb(150, 154, 168);
pub const PASSBAND: Color = Color::Rgb(20, 34, 56);
pub const TUNED: Color = FAULT;

/// A rounded panel with its title in the top border.
pub fn panel(title: impl Into<String>) -> Block<'static> {
    Block::bordered()
        .border_set(border::ROUNDED)
        .border_style(Style::new().fg(BORDER))
        .title(Span::styled(
            format!(" {} ", title.into()),
            Style::new().fg(TITLE).bold(),
        ))
}

/// Green, amber or red by how far along a scale `fraction` sits.
pub fn heat(fraction: f32) -> Color {
    if fraction < 0.6 {
        GOOD
    } else if fraction < 0.8 {
        WARN
    } else {
        FAULT
    }
}
