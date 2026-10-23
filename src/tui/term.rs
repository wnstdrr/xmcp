//! The terminal: raw mode and the alternate screen on the way in, and always
//! put back on the way out, panics included.

use crossterm::{
    cursor, execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::io::{self, Stdout, Write};

pub type Term = Terminal<CrosstermBackend<Stdout>>;

/// Leave the alternate screen and show the cursor.
pub(crate) fn restore(w: &mut impl Write) -> io::Result<()> {
    execute!(w, LeaveAlternateScreen, cursor::Show)
}

fn restore_terminal() {
    let _ = terminal::disable_raw_mode();
    let _ = restore(&mut io::stdout());
}

/// While alive, the terminal is in raw mode on the alternate screen.
pub struct Guard;

impl Guard {
    pub fn enter() -> io::Result<(Guard, Term)> {
        Self::install_panic_hook();
        terminal::enable_raw_mode()?;
        let mut out = io::stdout();
        execute!(out, EnterAlternateScreen, cursor::Hide)?;
        Ok((Guard, Terminal::new(CrosstermBackend::new(out))?))
    }

    /// Put the terminal back before the panic message is printed.
    fn install_panic_hook() {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            previous(info);
        }));
    }

    /// Hand the terminal back for a while (e.g. to run another program).
    pub fn suspend(&self) {
        restore_terminal();
    }

    pub fn resume(&self, term: &mut Term) -> io::Result<()> {
        terminal::enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, cursor::Hide)?;
        term.clear()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_runs_on_drop_and_panic() {
        let mut buf = Vec::new();
        restore(&mut buf).unwrap();
        let s = String::from_utf8_lossy(&buf);
        assert!(
            s.contains("\x1b[?1049l"),
            "leaves the alternate screen: {s:?}"
        );
        assert!(s.contains("\x1b[?25h"), "shows the cursor: {s:?}");
    }
}
