//! `xmcp tui`: the terminal dashboard. Agents as a stack of cards (the selected
//! one previews its conversation), the project feed and chat, and what needs you.

pub mod app;
pub mod context;
pub mod data;
pub mod state;
pub mod term;
pub mod text;
pub mod view;

use std::path::PathBuf;
use std::time::Duration;

/// Run the dashboard (or, with `headless`, print the feed) until `q`.
pub fn run(_project: Option<PathBuf>, _headless: bool) -> anyhow::Result<()> {
    use crossterm::event::{self, Event, KeyCode};
    use ratatui::widgets::{Block, Borders};
    let (_guard, mut term) = term::Guard::enter()?;
    loop {
        term.draw(|f| {
            f.render_widget(
                Block::default().borders(Borders::ALL).title("xmcp"),
                f.area(),
            )
        })?;
        if event::poll(Duration::from_millis(100))?
            && let Event::Key(k) = event::read()?
            && k.code == KeyCode::Char('q')
        {
            return Ok(());
        }
    }
}
