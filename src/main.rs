#![forbid(unsafe_code)]

mod app;
mod backend;
mod clipboard;
mod cover;
mod daily;
mod headless;
mod input;
mod keymap;
mod model;
mod mpris;
mod session;
mod ui;
mod vim_config;

use std::{
    env,
    ffi::OsString,
    io::{self, Stdout, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use app::App;
use backend::{Backend, ncm_api::NcmApi};
use crossterm::{
    event::{self, DisableBracketedPaste, EnableBracketedPaste, Event},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use ratatui_image::picker::{Picker, ProtocolType};

const USAGE: &str = "Usage: ncm-tui [--login] [--import-session <path>] [--headless] [--no-resume] [--no-mpris]\n\
       ncm-tui ctl <command>\n\
    --login                  scan a NetEase QR code and save the session cookie.\n\
    --import-session <path>  import a CNMPlayer TOML session or a plain cookie file.\n\
    --headless, --daemon     run without a TUI and listen on the control socket.\n\
    --no-resume              start without restoring the previous queue.\n\
    --no-mpris               disable desktop media controls (MPRIS).\n\
    ctl <command>            control a running headless instance and print JSON.\n\
    ctl help                 list headless commands.";

#[derive(Default)]
struct Args {
    login: bool,
    import_session: Option<OsString>,
    headless: bool,
    no_resume: bool,
    no_mpris: bool,
    ctl: Option<Vec<String>>,
}

impl Args {
    fn read(args: impl Iterator<Item = OsString>) -> Result<Option<Self>, String> {
        let mut options = Self::default();
        let mut args = args;
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--login") => options.login = true,
                Some("--headless" | "--daemon") => options.headless = true,
                Some("--no-resume") => options.no_resume = true,
                Some("--no-mpris") => options.no_mpris = true,
                Some("ctl") => {
                    let command: Vec<String> =
                        args.map(|arg| arg.to_string_lossy().into_owned()).collect();
                    if command.is_empty() {
                        return Err("ctl needs a command".into());
                    }
                    if command.iter().any(|arg| arg.contains(['\n', '\r'])) {
                        return Err("ctl commands must not contain newlines".into());
                    }
                    options.ctl = Some(command);
                    break;
                }
                Some("--import-session") => {
                    options.import_session = Some(
                        args.next()
                            .filter(|path| {
                                !path.is_empty() && !path.as_encoded_bytes().starts_with(b"--")
                            })
                            .ok_or("--import-session needs a path")?,
                    );
                }
                Some("--help" | "-h") => return Ok(None),
                _ => return Err(format!("Unknown argument: {}", arg.to_string_lossy())),
            }
        }
        Ok(Some(options))
    }
}

struct Screen {
    clear_images: bool,
}

impl Screen {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let screen = Self {
            clear_images: false,
        };
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if self.clear_images {
            let mut stdout = io::stdout();
            let _ = stdout.write_all(b"\x1b_Ga=d,d=A,q=2\x1b\\");
            let _ = stdout.flush();
        }
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
    }
}

fn image_picker() -> Picker {
    let kitty_hint = env::var_os("KITTY_WINDOW_ID").is_some()
        || env::var("TERM_PROGRAM").is_ok_and(|value| {
            value.eq_ignore_ascii_case("ghostty") || value.eq_ignore_ascii_case("kitty")
        })
        || env::var("TERM").is_ok_and(|value| value.contains("kitty") || value.contains("ghostty"));
    if env::var("NCM_TUI_IMAGE_PROTOCOL").is_ok_and(|value| {
        value.eq_ignore_ascii_case("halfblocks") || value.eq_ignore_ascii_case("none")
    }) {
        return Picker::halfblocks();
    }

    if env::var_os("TMUX").is_some() {
        let mut picker = Picker::halfblocks();
        if kitty_hint {
            picker.set_protocol_type(ProtocolType::Kitty);
        }
        return picker;
    }
    let mut picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    if kitty_hint && picker.protocol_type() != ProtocolType::Kitty {
        picker.set_protocol_type(ProtocolType::Kitty);
    }
    picker
}

pub(crate) fn shutdown_signal() -> io::Result<Arc<AtomicBool>> {
    let flag = Arc::new(AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(sig, Arc::clone(&flag))?;
    }
    Ok(flag)
}

fn run(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    mut app: App,
    mut media: Option<mpris::Service>,
) -> io::Result<()> {
    let stop = shutdown_signal()?;
    let size = terminal.size()?;
    app.resize(size.width, size.height);
    let mut dirty = true;
    let mut draw_at = Instant::now();
    while !app.quit && !stop.load(Ordering::Relaxed) {
        if let Some(media) = &media {
            dirty |= media.drain(&mut app);
            if app.is_quit() {
                break;
            }
        }
        let now = Instant::now();
        dirty |= app.tick(now);
        if let Some(media) = &mut media {
            media.publish(app.media_snapshot(now), now);
        }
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
    if let Some(command) = options.ctl {
        let command = command.join("\u{1f}");
        return match headless::client(&command) {
            Ok((response, ok)) => {
                println!("{response}");
                if ok {
                    std::process::ExitCode::SUCCESS
                } else {
                    std::process::ExitCode::FAILURE
                }
            }
            Err(error) => {
                eprintln!("ncm-tui ctl: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if options.headless && options.login {
        eprintln!("ncm-tui: --headless and --login cannot be combined");
        return std::process::ExitCode::from(2);
    }
    if let Some(path) = options.import_session {
        return match backend::ncm_api::import_session(Path::new(&path)) {
            Ok(()) => {
                println!("Session imported.");
                std::process::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("ncm-tui import-session: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if options.login {
        return match backend::ncm_api::login() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("ncm-tui login: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let backend: Box<dyn Backend> = match NcmApi::new() {
        Ok(api) => Box::new(api),
        Err(error) => {
            eprintln!("ncm-tui: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let factory: crate::app::BackendFactory =
        Box::new(|| NcmApi::new().map(|api| Box::new(api) as Box<dyn Backend>));
    if options.headless {
        let mut app = match App::with_factory(backend, Some(factory), keymap::Keymap::default()) {
            Ok(app) => app,
            Err(error) => {
                eprintln!("ncm-tui: {error}");
                return std::process::ExitCode::FAILURE;
            }
        };
        app.disable_daily_autoplay();
        if options.no_resume {
            app.disable_resume();
        }
        return match headless::run(app, options.no_mpris) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("ncm-tui headless: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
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
        let mut app = App::with_factory(backend, Some(factory), keymap)?;
        if options.no_resume {
            app.disable_resume();
        }
        let media = (!options.no_mpris)
            .then(|| mpris::Service::start(&app, true))
            .flatten();
        let mut screen = Screen::enter()?;
        let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        let picker = image_picker();
        screen.clear_images = picker.protocol_type() == ProtocolType::Kitty;
        app.set_image_picker(picker);
        run(&mut terminal, app, media)
    })();
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ncm-tui: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}
