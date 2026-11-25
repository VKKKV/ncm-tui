mod app;
mod backend;
mod cover;
mod input;
mod model;
mod ui;

use std::{
    env,
    ffi::OsString,
    io::{self, Stdout},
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
        if event::poll(Duration::from_millis(25))? {
            match event::read()? {
                Event::Key(key) => {
                    let size = terminal.size()?;
                    app.key(key, (size.width, size.height));
                    dirty = true;
                }
                Event::Paste(text) => {
                    app.paste(&text);
                    dirty = true;
                }
                Event::Resize(..) => dirty = true,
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
    let result = (|| {
        let _screen = Screen::enter()?;
        let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        run(&mut terminal, App::new(backend, options.demo)?)
    })();
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ncm-tui: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}
