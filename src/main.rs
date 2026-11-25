mod app;
mod backend;
mod cover;
mod daily;
mod input;
mod keymap;
mod model;
mod ui;
mod vim_config;

use std::{
    env,
    ffi::OsString,
    io::{self, Stdout},
    path::PathBuf,
    time::{Duration, Instant},
};

use app::App;
use backend::{Backend, demo::Demo, ncm_cli::NcmCli};
use crossterm::{
    event::{self, DisableBracketedPaste, EnableBracketedPaste, Event},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};

const USAGE: &str = "Usage: ncm-tui [--demo] [--ncm-cli <path>] [--no-user-input]\n\
    CLI lookup: --ncm-cli, then NCM_CLI_BIN, then ncm-cli on PATH.";

#[derive(Default)]
struct Args {
    demo: bool,
    binary: Option<OsString>,
    no_user_input: bool,
}

impl Args {
    fn read(mut args: impl Iterator<Item = OsString>) -> Result<Option<Self>, String> {
        let mut options = Self::default();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--demo") => options.demo = true,
                Some("--ncm-cli") => {
                    options.binary = Some(
                        args.next()
                            .filter(|path| {
                                !path.is_empty() && !path.as_encoded_bytes().starts_with(b"--")
                            })
                            .ok_or("--ncm-cli needs a path")?,
                    );
                }
                Some("--no-user-input") => options.no_user_input = true,
                Some("--help" | "-h") => return Ok(None),
                _ => return Err(format!("Unknown argument: {}", arg.to_string_lossy())),
            }
        }
        Ok(Some(options))
    }
}

struct Screen;

impl Screen {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let screen = Self;
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
    }
}

fn run(terminal: &mut Terminal<CrosstermBackend<Stdout>>, mut app: App) -> io::Result<()> {
    let size = terminal.size()?;
    app.resize(size.width, size.height);
    let mut dirty = true;
    let mut draw_at = Instant::now();
    while !app.quit {
        let now = Instant::now();
        dirty |= app.tick(now);
        if dirty || now >= draw_at {
            terminal.draw(|frame| ui::draw(frame, &app.view(now)))?;
            draw_at = now + Duration::from_millis(250);
            dirty = false;
        }
        let wait = app
            .input_deadline()
            .map_or(Duration::from_millis(25), |deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(25))
            });
        if event::poll(wait)? {
            match event::read()? {
                Event::Key(key) => {
                    app.key(key);
                    dirty = true;
                }
                Event::Paste(text) => {
                    app.paste(&text);
                    dirty = true;
                }
                Event::Resize(width, height) => {
                    app.resize(width, height);
                    dirty = true;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    let options = match Args::read(env::args_os().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            println!("{USAGE}");
            return std::process::ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            return std::process::ExitCode::from(2);
        }
    };
    let backend: Box<dyn Backend> = if options.demo {
        Box::new(Demo::default())
    } else {
        let binary = options
            .binary
            .or_else(|| env::var_os("NCM_CLI_BIN").filter(|path| !path.is_empty()))
            .unwrap_or_else(|| "ncm-cli".into());
        Box::new(NcmCli::new(binary, !options.no_user_input))
    };
    let read_path = |name| {
        env::var_os(name)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    };
    let home = read_path("HOME");
    let xdg = read_path("XDG_CONFIG_HOME");
    let config = vim_config::VimConfig::load(home.as_deref(), xdg.as_deref());
    let keymap = keymap::Keymap::new(config, home.as_deref());
    let result = (|| {
        let _screen = Screen::enter()?;
        let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        run(&mut terminal, App::new(backend, options.demo, keymap)?)
    })();
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ncm-tui: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}
