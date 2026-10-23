//! `xmcp tui`: the terminal dashboard. Agents as a stack of cards (the selected
//! one previews its conversation), the project feed and chat, and what needs you.

pub mod app;
pub mod context;
pub mod data;
pub mod headless;
pub mod settings;
pub mod state;
pub mod term;
pub mod text;
pub mod view;

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the dashboard re-reads the DB.
const REFRESH: Duration = Duration::from_millis(500);

/// Run the dashboard (or, with `headless`, print the feed) until `q`.
pub fn run(project: Option<PathBuf>, headless: bool) -> anyhow::Result<()> {
    use crossterm::event::{self, Event, KeyEventKind};
    let db = crate::root::global_db_from_env();
    let cfg = crate::config::load_default();
    let skills_dir = crate::skills::skills_dir(&cfg);
    let project = project.map(|p| crate::root::canonical(&p).to_string_lossy().into_owned());
    if headless {
        let Some(db) = db.as_deref() else {
            anyhow::bail!("global activity is off (XMCP_GLOBAL=0 or no HOME)")
        };
        let env = std::env::var_os(crate::root::ENV_VAR).map(PathBuf::from);
        let home = crate::root::project_key(env.as_deref(), &std::env::current_dir()?);
        return headless::run(db, &skills_dir, project.as_deref(), &home);
    }
    let mut ctx = context::projects_dir().map(context::ContextWatch::new);
    let (_guard, mut term) = term::Guard::enter()?;
    let env = std::env::var_os(crate::root::ENV_VAR).map(PathBuf::from);
    let home = std::env::current_dir()
        .ok()
        .map(|cwd| crate::root::project_key(env.as_deref(), &cwd));
    let mut app = app::App {
        ui: state::Ui::default(),
        snap: data::Snapshot::default(),
        project,
        home,
    };
    let mut refreshed: Option<Instant> = None;
    loop {
        if refreshed.is_none_or(|t| t.elapsed() >= REFRESH) {
            // A DB that can't be read right now: keep showing the last snapshot.
            if let Some(mut next) = data::snapshot(
                db.as_deref(),
                &skills_dir,
                app.project.as_deref(),
                app.ui.card_lines,
            ) {
                if let Some(ctx) = ctx.as_mut() {
                    for c in &mut next.cards {
                        c.ctx_tokens = ctx.refresh(&c.member.session_id);
                    }
                }
                app.ui.keep_selection(&app.snap, &next);
                app.snap = next;
            }
            refreshed = Some(Instant::now());
        }
        term.draw(|f| view::draw(f, &app.snap, &app.ui))?;
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        let Event::Key(k) = event::read()? else {
            continue;
        };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        match app::on_key(&mut app, k) {
            Some(app::Effect::Quit) => return Ok(()),
            Some(app::Effect::Settings) => match crate::config::config_path() {
                Some(path) => app.ui.settings = Some(settings::SettingsUi::open(&path)),
                None => app.ui.status_line = Some("no HOME and no $XMCP_CONFIG".into()),
            },
            Some(e) => {
                let Some(db) = db.as_deref() else {
                    app.ui.status_line = Some("global activity is off (XMCP_GLOBAL=0)".into());
                    continue;
                };
                app.ui.status_line = Some(app::apply(&e, db, &skills_dir).unwrap_or_else(|e| e));
                refreshed = None;
            }
            None => {}
        }
    }
}
