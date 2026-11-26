use std::{
    borrow::Cow,
    collections::HashSet,
    env,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crossterm::event::{KeyCode, KeyModifiers};

use crate::keymap::{BindingAction, Key, KeySeq, parse_keys, vim_action};

const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_MAPPINGS: usize = 500;
const RUNTIME_TIMEOUT: Duration = Duration::from_millis(3000);
const RUNTIME_OUTPUT: usize = 2 * 1024 * 1024;
const RUNTIME_MARKER: &str = "__NCM_TUI_VIM_MAP__";
const DEFAULT_LEADER: &[Key] = &[(KeyCode::Char('\\'), KeyModifiers::NONE)];

pub(crate) struct VimConfig {
    pub(crate) bindings: Vec<(KeySeq, BindingAction)>,
    pub(crate) timeout_ms: u64,
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) warnings: usize,
    pub(crate) ignored: usize,
}

impl Default for VimConfig {
    fn default() -> Self {
        Self {
            bindings: Vec::new(),
            timeout_ms: 300,
            sources: Vec::new(),
            warnings: 0,
            ignored: 0,
        }
    }
}

impl VimConfig {
    pub(crate) fn load(home: Option<&Path>, xdg_config_home: Option<&Path>) -> Self {
        let mut parser = Parser::default();
        if let Some(path) = nvim_config_path(home, xdg_config_home) {
            let lua = path.extension().is_some_and(|extension| extension == "lua");
            parser.read(path, if lua { Parser::lua } else { Parser::vim });
            if runtime_enabled(home, xdg_config_home)
                && let Some(runtime) = nvim_runtime(home, xdg_config_home)
            {
                parser.runtime(runtime);
            }
        } else {
            for path in vim_config_paths(home, xdg_config_home) {
                parser.read(path, Parser::vim);
            }
            if runtime_enabled(home, xdg_config_home)
                && let Some(runtime) = vim_runtime(home, xdg_config_home)
            {
                parser.runtime(runtime);
            }
        }
        parser.config
    }
}

struct RuntimeMap {
    lhs: String,
    rhs: String,
}

struct Runtime {
    source: &'static str,
    timeout_ms: Option<u64>,
    leader: Option<String>,
    maps: Vec<RuntimeMap>,
}

fn vim_config_paths(home: Option<&Path>, xdg_config_home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = home {
        paths.push(home.join(".vimrc"));
        paths.push(home.join(".vim/vimrc"));
        if let Some(path) = env::var_os("MYVIMRC").filter(|path| !path.is_empty()) {
            paths.push(PathBuf::from(path));
        }
    }
    if let Some(config_home) = xdg_config_home
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| home.map(|home| home.join(".config")))
    {
        paths.push(config_home.join("vim/vimrc"));
    }
    let mut seen = HashSet::new();
    paths.retain(|path| seen.insert(path.clone()));
    paths
}

fn runtime_enabled(home: Option<&Path>, xdg_config_home: Option<&Path>) -> bool {
    if env::var_os("NCM_TUI_NO_VIM_RUNTIME").is_some() {
        return false;
    }
    let Some(home) = home else {
        return false;
    };
    let actual_home = env::var_os("HOME").map(PathBuf::from);
    if actual_home.as_deref() != Some(home) {
        return false;
    }
    let actual_xdg = env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    actual_xdg.as_deref() == xdg_config_home
}

fn vim_config_path(home: Option<&Path>, xdg_config_home: Option<&Path>) -> Option<PathBuf> {
    vim_config_paths(home, xdg_config_home)
        .into_iter()
        .find(|path| path.is_file())
}

fn nvim_config_path(home: Option<&Path>, xdg_config_home: Option<&Path>) -> Option<PathBuf> {
    let home = home?;
    let config_home = xdg_config_home
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| Some(home.join(".config")))?;
    let app = env::var_os("NVIM_APPNAME")
        .filter(|name| !name.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("nvim"));
    let dir = config_home.join(app);
    ["init.lua", "init.vim"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

fn query_output(command: Command) -> Option<Vec<u8>> {
    query_output_with_timeout(command, RUNTIME_TIMEOUT)
}

fn query_output_with_timeout(mut command: Command, wait_timeout: Duration) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = thread::spawn(move || -> Option<Vec<u8>> {
        let mut output = Vec::new();
        stdout
            .take(RUNTIME_OUTPUT as u64 + 1)
            .read_to_end(&mut output)
            .ok()?;
        (output.len() <= RUNTIME_OUTPUT).then_some(output)
    });
    let deadline = Instant::now() + wait_timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    }
    reader.join().ok().flatten()
}

fn runtime_from_marker(output: Vec<u8>, source: &'static str) -> Option<Runtime> {
    let text = String::from_utf8(output).ok()?;
    let (_, json) = text.rsplit_once(RUNTIME_MARKER)?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let maps = value
        .get("maps")
        .and_then(serde_json::Value::as_array)
        .map(|maps| {
            maps.iter()
                .filter_map(|map| {
                    Some(RuntimeMap {
                        lhs: map.get("lhs")?.as_str()?.to_owned(),
                        rhs: map.get("rhs")?.as_str()?.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Runtime {
        source,
        timeout_ms: value.get("timeout").and_then(serde_json::Value::as_u64),
        leader: value
            .get("leader")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        maps,
    })
}

fn vim_runtime(home: Option<&Path>, xdg_config_home: Option<&Path>) -> Option<Runtime> {
    let path = vim_config_path(home, xdg_config_home)?;
    let script = [
        "silent echo \"",
        RUNTIME_MARKER,
        "\" . json_encode({\"maps\": filter(maplist(), 'v:val.mode =~# \"n\" && v:val.buffer == 0 && v:val.expr == 0 && v:val.rhs != \"\"'), \"timeout\": &timeoutlen, \"leader\": get(g:, \"mapleader\", \"\\\\\")})",
    ]
    .concat();
    let mut command = Command::new("vim");
    command
        .args(["-es", "-Nu"])
        .arg(path)
        .args(["-i", "NONE", "-n"])
        .args(["-c", "redir! > /dev/stdout"])
        .args(["-c", &script])
        .args(["-c", "redir END", "-c", "qa!"]);
    runtime_from_marker(query_output(command)?, "vim runtime")
}

fn nvim_runtime(home: Option<&Path>, xdg_config_home: Option<&Path>) -> Option<Runtime> {
    nvim_config_path(home, xdg_config_home)?;
    // Query the maps after startup so sourced files and plugin configuration are
    // included. The static parser remains the fallback when Neovim is unavailable.
    let script = format!(
        r#"lua local m=vim.api.nvim_get_keymap("n"); local out={{timeout=vim.o.timeoutlen, leader=vim.g.mapleader, maps={{}}}}; for _,x in ipairs(m) do if x.buffer==0 and x.expr==0 and type(x.rhs)=="string" and x.rhs~="" then out.maps[#out.maps+1]={{lhs=x.lhs,rhs=x.rhs}} end end; io.stdout:write("{RUNTIME_MARKER}" .. vim.fn.json_encode(out))"#
    );
    let mut command = Command::new("nvim");
    command
        .arg("--headless")
        .arg("-c")
        .arg(script)
        .arg("-c")
        .arg("qa!");
    runtime_from_marker(query_output(command)?, "nvim runtime")
}

fn read_config(path: &Path) -> io::Result<String> {
    let mut options = File::options();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK lets us reject a FIFO after opening it without waiting for a writer.
        options.custom_flags(0o4000);
    }
    #[cfg(not(target_os = "linux"))]
    if !path.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_string(&mut text)?;
    if text.len() > MAX_FILE_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

#[derive(Default)]
struct Parser {
    config: VimConfig,
    leader: KeySeq,
    localleader: KeySeq,
    mappings: usize,
}

#[derive(Clone, Copy)]
enum Setting {
    Leader,
    LocalLeader,
    Timeout,
}

impl Parser {
    fn read(&mut self, path: PathBuf, parse: fn(&mut Self, &str)) {
        match read_config(&path) {
            Ok(text) => {
                self.config.sources.push(path);
                parse(self, text.strip_prefix('\u{feff}').unwrap_or(&text));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(_) => self.config.warnings += 1,
        }
    }

    fn setting(&mut self, setting: Setting, value: Option<&str>) {
        let valid = match setting {
            Setting::Leader | Setting::LocalLeader => {
                let keys = value.and_then(|text| {
                    if text.is_empty() {
                        Some(Vec::new())
                    } else {
                        parse_keys(text, &[], &[])
                    }
                });
                if let Some(keys) = keys {
                    let target = if matches!(setting, Setting::Leader) {
                        &mut self.leader
                    } else {
                        &mut self.localleader
                    };
                    *target = keys;
                    true
                } else {
                    false
                }
            }
            Setting::Timeout => {
                if let Some(value) = value.and_then(timeout_ms) {
                    self.config.timeout_ms = value;
                    true
                } else {
                    false
                }
            }
        };
        if !valid {
            self.config.warnings += 1;
        }
    }

    fn count_mapping(&mut self) -> bool {
        if self.mappings == MAX_MAPPINGS {
            self.config.warnings += 1;
        }
        self.mappings = (self.mappings + 1).min(MAX_MAPPINGS + 1);
        self.mappings <= MAX_MAPPINGS
    }

    fn mapping(&mut self, lhs: &str, rhs: &str) {
        if [lhs, rhs].iter().any(|text| {
            let text = text.to_ascii_lowercase();
            ["<sid>", "<plug>", "<snr>"]
                .iter()
                .any(|marker| text.contains(marker))
        }) || [":call", "<cmd>call"].iter().any(|prefix| {
            rhs.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
                && rhs[prefix.len()..].starts_with(char::is_whitespace)
        }) {
            self.config.ignored += 1;
            return;
        }
        let leader = if self.leader.is_empty() {
            DEFAULT_LEADER
        } else {
            &self.leader
        };
        let localleader = if self.localleader.is_empty() {
            DEFAULT_LEADER
        } else {
            &self.localleader
        };
        let Some(keys) = parse_keys(lhs, leader, localleader) else {
            self.config.warnings += 1;
            return;
        };
        let Some(action) = vim_action(rhs) else {
            self.config.ignored += 1;
            return;
        };
        self.replace(keys, action);
    }

    fn replace(&mut self, keys: KeySeq, action: BindingAction) {
        if let Some((_, previous)) = self
            .config
            .bindings
            .iter_mut()
            .find(|(lhs, _)| *lhs == keys)
        {
            *previous = action;
        } else {
            self.config.bindings.push((keys, action));
        }
    }

    fn runtime(&mut self, runtime: Runtime) {
        self.config.sources.push(PathBuf::from(runtime.source));
        if let Some(timeout) = runtime.timeout_ms {
            self.setting(Setting::Timeout, Some(&timeout.to_string()));
        }
        if let Some(leader) = runtime.leader {
            self.setting(Setting::Leader, Some(&leader));
        }
        for map in runtime.maps {
            let plugin_mapping = [map.lhs.to_ascii_lowercase(), map.rhs.to_ascii_lowercase()]
                .iter()
                .any(|text| {
                    ["<sid>", "<plug>", "<snr>"]
                        .iter()
                        .any(|marker| text.contains(marker))
                });
            if plugin_mapping {
                continue;
            }
            let Some(keys) = parse_keys(&map.lhs, &[], &[]) else {
                continue;
            };
            let Some(action) = crate::keymap::vim_action(&map.rhs) else {
                continue;
            };
            if !self.count_mapping() {
                continue;
            }
            self.replace(keys, action);
        }
    }

    fn vim(&mut self, text: &str) {
        let mut lines = text.lines().peekable();
        let mut functions = 0usize;
        while let Some(line) = lines.next() {
            if let Some(marker) = vim_heredoc(line) {
                if !lines.by_ref().any(|line| line.trim() == marker) {
                    self.config.warnings += 1;
                }
                continue;
            }
            let mut logical = line.to_owned();
            while let Some(next) = lines.peek().map(|line| line.trim_start()) {
                if let Some(rest) = next.strip_prefix('\\') {
                    logical.push_str(rest);
                } else if !next.starts_with("\"\\ ") {
                    break;
                }
                lines.next();
            }
            let mut rest = logical.as_str();
            loop {
                rest = rest.trim_start_matches(|ch: char| ch == ':' || ch.is_whitespace());
                if rest.starts_with('"') || rest.is_empty() {
                    break;
                }
                let command_end = rest.find(|ch: char| ch.is_whitespace() || ch == '|');
                let (command, body) = rest.split_at(command_end.unwrap_or(rest.len()));
                let normal = matches!(command, "map" | "nmap" | "nnoremap" | "noremap");
                let other_mode = other_vim_map(command);
                if matches!(
                    command,
                    "function" | "function!" | "func" | "func!" | "def" | "def!"
                ) && body.contains('(')
                {
                    functions += 1;
                } else if matches!(command, "endfunction" | "endfunc" | "enddef") {
                    functions = functions.saturating_sub(1);
                }
                // Only split commands with known quoting rules. An arbitrary Ex command
                // (such as :autocmd) may own the whole remainder of the line.
                if !(normal || other_mode || matches!(command, "let" | "set")) {
                    break;
                }
                let (body, next) = vim_segment(body, command);
                if functions == 0 {
                    if normal || other_mode {
                        if !body.trim().is_empty() && self.count_mapping() {
                            if normal {
                                self.vim_mapping(body);
                            } else {
                                self.config.ignored += 1;
                            }
                        }
                    } else if command == "let"
                        && let Some((name, value)) = body.split_once('=')
                    {
                        let setting = match name.trim() {
                            "mapleader" | "g:mapleader" => Some(Setting::Leader),
                            "maplocalleader" | "g:maplocalleader" => Some(Setting::LocalLeader),
                            _ => None,
                        };
                        if let Some(setting) = setting {
                            match vim_literal(value.trim()) {
                                Ok(Some(value)) => self.setting(setting, Some(&value)),
                                Ok(None) => self.config.ignored += 1,
                                Err(()) => self.config.warnings += 1,
                            }
                        }
                    } else if command == "set" {
                        for option in body.split_whitespace() {
                            if let Some(value) = option.strip_prefix("timeoutlen=") {
                                self.setting(Setting::Timeout, Some(value));
                            }
                        }
                    }
                }
                let Some(next) = next else { break };
                rest = next;
            }
        }
        if functions != 0 {
            self.config.warnings += 1;
        }
    }

    fn vim_mapping(&mut self, mut body: &str) {
        let lhs = loop {
            body = body.trim_start();
            let end = body.find(char::is_whitespace).unwrap_or(body.len());
            let (word, rest) = body.split_at(end);
            body = rest;
            match word.to_ascii_lowercase().as_str() {
                "<silent>" | "<script>" | "<nowait>" | "<unique>" => (),
                "<buffer>" | "<expr>" => {
                    self.config.ignored += 1;
                    return;
                }
                _ => break word,
            }
        };
        let rhs = body.trim_start();
        if lhs.is_empty() {
            self.config.warnings += 1;
        } else if !rhs.is_empty() {
            self.mapping(lhs, rhs);
        }
    }
}

fn other_vim_map(command: &str) -> bool {
    matches!(command, "map!" | "noremap!")
        || ["i", "v", "x", "s", "o", "c", "t", "l"]
            .iter()
            .any(|mode| matches!(command.strip_prefix(*mode), Some("map" | "noremap")))
}

fn timeout_ms(text: &str) -> Option<u64> {
    let negative = text.starts_with('-');
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(if negative {
        50
    } else {
        digits.parse::<u64>().unwrap_or(u64::MAX).clamp(50, 1000)
    })
}

fn vim_heredoc(line: &str) -> Option<&str> {
    let line = line.trim_start_matches(|ch: char| ch == ':' || ch.is_whitespace());
    let (command, body) = line.split_once(char::is_whitespace)?;
    let marker = match command {
        "lua" | "python" | "python3" | "py" | "py3" | "ruby" | "perl" | "tcl" | "mzscheme" => {
            body.trim_start().strip_prefix("<<")?
        }
        "let" | "const" | "var" => body.split_once('=')?.1.trim_start().strip_prefix("<<")?,
        _ => return None,
    };
    marker
        .split_whitespace()
        .find(|word| !matches!(*word, "trim" | "eval"))
        .or(Some("."))
}

fn vim_segment<'a>(text: &'a str, command: &str) -> (&'a str, Option<&'a str>) {
    let mut chars = text.char_indices();
    let mut quote = None;
    let mut saw_literal = false;
    while let Some((index, ch)) = chars.next() {
        match (quote, ch) {
            (Some('\''), '\'') if chars.clone().next().is_some_and(|(_, ch)| ch == '\'') => {
                chars.next();
            }
            (Some(open), close) if open == close => quote = None,
            (Some('"'), '\\') | (None, '\\' | '\u{16}') => {
                chars.next();
            }
            (None, '|') => return (&text[..index], Some(&text[index + 1..])),
            (None, '"') if command == "set" || (command == "let" && saw_literal) => {
                return (&text[..index], None);
            }
            (None, '"' | '\'') if command == "let" => {
                quote = Some(ch);
                saw_literal = true;
            }
            _ => (),
        }
    }
    (text, None)
}

fn vim_literal(text: &str) -> Result<Option<String>, ()> {
    let mut chars = text.chars();
    let quote = chars.next().ok_or(())?;
    if !matches!(quote, '\'' | '"') {
        return Ok(None);
    }
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' if quote == '\'' && chars.as_str().starts_with('\'') => {
                chars.next();
                value.push(ch);
            }
            ch if ch == quote => return Ok(chars.as_str().trim().is_empty().then_some(value)),
            '\\' if quote == '"' => match chars.next().ok_or(())? {
                '\\' => value.push('\\'),
                '"' => value.push('"'),
                '<' => value.push('<'),
                ch => value.push(ch),
            },
            _ => value.push(ch),
        }
    }
    Err(())
}

#[derive(Clone, Copy, PartialEq)]
enum Lua<'a> {
    Word(&'a str),
    Punct(char),
    Quoted(&'a str),
    Long(&'a str),
}

struct Token<'a> {
    kind: Lua<'a>,
    new_line: bool,
    close: Option<usize>,
}

// Lex strings and comments as opaque spans. Pair delimiters and Lua blocks
// in one pass, so skipping a callback never inspects its statements or commas.
fn lua_tokens(mut text: &str) -> (Vec<Token<'_>>, bool) {
    use Lua::*;
    let mut tokens: Vec<Token<'_>> = Vec::new();
    let mut stack = Vec::new();
    let mut new_line = true;
    while !text.is_empty() {
        let trimmed = text.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
        new_line |= text[..text.len() - trimmed.len()].contains(['\r', '\n']);
        text = trimmed;
        let Some(first) = text.chars().next() else {
            break;
        };
        let (kind, rest) = if let Some(comment) = text.strip_prefix("--") {
            if let Some(level) = long_level(comment) {
                let Some((body, rest)) = long_span(comment, level) else {
                    return (tokens, false);
                };
                new_line |= body.contains(['\r', '\n']);
                text = rest;
            } else {
                text = &comment[comment.find(['\r', '\n']).unwrap_or(comment.len())..];
            }
            continue;
        } else if let Some(level) = long_level(text) {
            let Some((body, rest)) = long_span(text, level) else {
                return (tokens, false);
            };
            let body = body
                .strip_prefix("\r\n")
                .or_else(|| body.strip_prefix("\n\r"))
                .or_else(|| body.strip_prefix(['\n', '\r']))
                .unwrap_or(body);
            (Long(body), rest)
        } else if matches!(first, '\'' | '"') {
            let Some((body, rest)) = lua_quote_span(&text[1..], first) else {
                return (tokens, false);
            };
            (Quoted(body), rest)
        } else if first.is_ascii_alphanumeric() || first == '_' {
            let end = text
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                .unwrap_or(text.len());
            (Word(&text[..end]), &text[end..])
        } else {
            (Punct(first), &text[first.len_utf8()..])
        };

        let close = match kind {
            Punct('(') => Some(Punct(')')),
            Punct('[') => Some(Punct(']')),
            Punct('{') => Some(Punct('}')),
            Word("function" | "if" | "do") => Some(Word("end")),
            Word("repeat") => Some(Word("until")),
            _ => None,
        };
        if let Some(close) = close {
            stack.push((tokens.len(), close));
        } else if matches!(kind, Punct(')' | ']' | '}') | Word("end" | "until")) {
            let Some((opening, expected)) = stack.pop() else {
                return (tokens, false);
            };
            if kind != expected {
                return (tokens, false);
            }
            tokens[opening].close = Some(tokens.len());
        }
        tokens.push(Token {
            kind,
            new_line,
            close: None,
        });
        new_line = false;
        text = rest;
    }
    (tokens, stack.is_empty())
}

fn long_level(text: &str) -> Option<usize> {
    let rest = text.strip_prefix('[')?;
    let stripped = rest.trim_start_matches('=');
    stripped
        .starts_with('[')
        .then_some(rest.len() - stripped.len())
}

fn long_span(text: &str, level: usize) -> Option<(&str, &str)> {
    let body = &text[level + 2..];
    let end = format!("]{}]", "=".repeat(level));
    body.split_once(&end)
}

fn lua_quote_span(text: &str, quote: char) -> Option<(&str, &str)> {
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        rest = &rest[ch.len_utf8()..];
        match ch {
            ch if ch == quote => return Some((&text[..text.len() - rest.len() - 1], rest)),
            '\r' | '\n' => return None,
            '\\' => {
                let escaped = rest.chars().next()?;
                rest = &rest[escaped.len_utf8()..];
                rest = match escaped {
                    'z' => rest.trim_start_matches(|ch: char| ch.is_ascii_whitespace()),
                    '\r' => rest.strip_prefix('\n').unwrap_or(rest),
                    '\n' => rest.strip_prefix('\r').unwrap_or(rest),
                    _ => rest,
                };
            }
            _ => (),
        }
    }
    None
}

fn lua_string(kind: Lua<'_>) -> Option<Cow<'_, str>> {
    let text = match kind {
        Lua::Long(text) => return Some(Cow::Borrowed(text)),
        Lua::Quoted(text) if !text.contains('\\') => return Some(Cow::Borrowed(text)),
        Lua::Quoted(text) => text,
        _ => return None,
    };
    let mut value = Vec::with_capacity(text.len());
    let mut bytes = text.bytes().peekable();
    while let Some(byte) = bytes.next() {
        let decoded = match byte {
            b'\\' => match bytes.next()? {
                b'a' => 7,
                b'b' => 8,
                b'f' => 12,
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'v' => 11,
                ch @ (b'\\' | b'\'' | b'"') => ch,
                ch @ (b'\r' | b'\n') => {
                    if matches!(bytes.peek(), Some(b'\r' | b'\n')) && bytes.peek() != Some(&ch) {
                        bytes.next();
                    }
                    b'\n'
                }
                b'z' => {
                    while bytes.peek().is_some_and(u8::is_ascii_whitespace) {
                        bytes.next();
                    }
                    continue;
                }
                b'x' => {
                    let hi = char::from(bytes.next()?).to_digit(16)?;
                    let lo = char::from(bytes.next()?).to_digit(16)?;
                    (hi * 16 + lo) as u8
                }
                first @ b'0'..=b'9' => {
                    let mut decimal = u16::from(first - b'0');
                    for _ in 0..2 {
                        let Some(&digit @ b'0'..=b'9') = bytes.peek() else {
                            break;
                        };
                        bytes.next();
                        decimal = decimal * 10 + u16::from(digit - b'0');
                    }
                    u8::try_from(decimal).ok()?
                }
                _ => return None,
            },
            byte => byte,
        };
        value.push(decoded);
    }
    String::from_utf8(value).ok().map(Cow::Owned)
}

fn lua_path(tokens: &[Token<'_>], at: usize) -> (usize, Option<Setting>, bool) {
    use Lua::*;
    let kind = |index| tokens.get(index).map(|token: &Token<'_>| token.kind);
    if kind(at) != Some(Word("vim")) || kind(at + 1) != Some(Punct('.')) {
        return (at + 1, None, false);
    }
    let result = match (kind(at + 2), kind(at + 3), kind(at + 4)) {
        (Some(Word("keymap")), Some(Punct('.')), Some(Word("set")))
        | (Some(Word("api")), Some(Punct('.')), Some(Word("nvim_set_keymap"))) => (None, true),
        (Some(Word("g")), Some(Punct('.')), Some(Word("mapleader"))) => {
            (Some(Setting::Leader), false)
        }
        (Some(Word("g")), Some(Punct('.')), Some(Word("maplocalleader"))) => {
            (Some(Setting::LocalLeader), false)
        }
        (Some(Word("opt" | "o")), Some(Punct('.')), Some(Word("timeoutlen"))) => {
            (Some(Setting::Timeout), false)
        }
        _ => return (at + 1, None, false),
    };
    (at + 5, result.0, result.1)
}

fn lua_statement_end(tokens: &[Token<'_>], at: usize) -> bool {
    use Lua::*;
    match tokens.get(at) {
        None => true,
        Some(token) if token.kind == Punct(';') => true,
        Some(token) => {
            token.new_line && matches!(token.kind, Word(word) if !matches!(word, "and" | "or"))
        }
    }
}

// The returned ranges use token indices from the whole file, including inside
// a table. A trailing separator is accepted for tables only.
fn lua_fields<'a>(
    tokens: &'a [Token<'_>],
    open: usize,
    table: bool,
) -> impl Iterator<Item = std::ops::Range<usize>> + 'a {
    let end = tokens[open].close.unwrap_or(open);
    let mut first = open + 1;
    let mut at = first;
    std::iter::from_fn(move || {
        while at < end {
            if let Some(close) = tokens[at].close {
                at = close + 1;
            } else if tokens[at].kind == Lua::Punct(',')
                || (table && tokens[at].kind == Lua::Punct(';'))
            {
                let field = first..at;
                at += 1;
                first = at;
                return Some(field);
            } else {
                at += 1;
            }
        }
        let field = first..end;
        let trailing = !table && first == end && first > open + 1;
        first = end + 1;
        (!field.is_empty() || trailing).then_some(field)
    })
}

fn lua_normal(tokens: &[Token<'_>], range: std::ops::Range<usize>) -> Option<bool> {
    let normal = |text: &str| matches!(text, "n" | "normal");
    match &tokens[range.clone()] {
        [token] => lua_string(token.kind).map(|text| normal(&text)),
        [first, ..] if first.kind == Lua::Punct('{') && first.close == Some(range.end - 1) => {
            let mut matched = false;
            for item in lua_fields(tokens, range.start, true) {
                let [token] = &tokens[item] else { return None };
                matched |= normal(&lua_string(token.kind)?);
            }
            Some(matched)
        }
        _ => None,
    }
}

fn lua_global_static(tokens: &[Token<'_>], range: std::ops::Range<usize>) -> bool {
    use Lua::*;
    if tokens[range.start].kind != Punct('{') || tokens[range.start].close != Some(range.end - 1) {
        return false;
    }
    for field in lua_fields(tokens, range.start, true) {
        let (name, value) = match &tokens[field] {
            [name, eq, value @ ..] if eq.kind == Punct('=') => {
                let Word(name) = name.kind else { return false };
                (Cow::Borrowed(name), value)
            }
            [left, name, right, eq, value @ ..]
                if left.kind == Punct('[') && right.kind == Punct(']') && eq.kind == Punct('=') =>
            {
                let Some(name) = lua_string(name.kind) else {
                    return false;
                };
                (name, value)
            }
            _ => return false,
        };
        if value.is_empty()
            || (matches!(name.as_ref(), "buffer" | "expr")
                && !matches!(value, [value] if value.kind == Word("false")))
        {
            return false;
        }
    }
    true
}

impl Parser {
    fn lua(&mut self, text: &str) {
        use Lua::*;
        let (tokens, complete) = lua_tokens(text);
        if !complete {
            self.config.warnings += 1;
        }
        let mut aliases = HashSet::new();
        let mut at = 0;
        while let Some(token) = tokens.get(at) {
            if token.new_line || at == 0 || tokens[at - 1].kind == Punct(';') {
                let local = token.kind == Word("local");
                let start = at + usize::from(local);
                let (after, setting, direct_map) = lua_path(&tokens, start);
                let kind = |index| tokens.get(index).map(|token: &Token<'_>| token.kind);
                if kind(after) == Some(Punct('=')) && kind(after + 1) != Some(Punct('=')) {
                    let value = after + 1;
                    if let Some(setting) = setting.filter(|_| !local) {
                        let literal = match (setting, kind(value), kind(value + 1)) {
                            (Setting::Timeout, Some(Punct('-')), Some(Word(number)))
                                if lua_statement_end(&tokens, value + 2) =>
                            {
                                Some(Cow::Owned(format!("-{number}")))
                            }
                            (Setting::Timeout, Some(Word(number)), _)
                                if lua_statement_end(&tokens, value + 1) =>
                            {
                                Some(Cow::Borrowed(number))
                            }
                            (Setting::Leader | Setting::LocalLeader, Some(kind), _)
                                if lua_statement_end(&tokens, value + 1) =>
                            {
                                lua_string(kind)
                            }
                            _ => None,
                        };
                        if let Some(literal) = literal {
                            self.setting(setting, Some(&literal));
                        } else if kind(value).is_none() || kind(value) == Some(Punct(';')) {
                            self.config.warnings += 1;
                        } else {
                            self.config.ignored += 1;
                        }
                    } else if after == start + 1
                        && let Some(Word(name)) = kind(start)
                    {
                        let (end, _, is_map) = lua_path(&tokens, value);
                        if is_map && lua_statement_end(&tokens, end) {
                            aliases.insert(name);
                        } else {
                            aliases.remove(name);
                        }
                    }
                } else if local && let Some(Word(name)) = kind(start) {
                    aliases.remove(name);
                } else if kind(after) == Some(Punct('('))
                    && (direct_map
                        || (after == start + 1
                            && matches!(kind(start), Some(Word(name)) if aliases.contains(name))))
                {
                    if let Some(close) = tokens[after].close
                        && self.count_mapping()
                    {
                        if lua_statement_end(&tokens, close + 1) {
                            self.lua_mapping(&tokens, after);
                        } else {
                            self.config.ignored += 1;
                        }
                    }
                    at = after;
                }
            }
            at = if let Some(close) = tokens[at].close {
                close + 1
            } else if matches!(
                tokens[at].kind,
                Punct('(' | '{' | '[') | Word("function" | "if" | "do" | "repeat")
            ) {
                break;
            } else {
                at + 1
            };
        }
    }

    fn lua_mapping(&mut self, tokens: &[Token<'_>], open: usize) {
        let fields: Vec<_> = lua_fields(tokens, open, false).take(5).collect();
        if fields.iter().any(|field| field.is_empty()) {
            self.config.warnings += 1;
            return;
        }
        if !matches!(fields.len(), 3 | 4) || lua_normal(tokens, fields[0].clone()) != Some(true) {
            self.config.ignored += 1;
            return;
        }
        let string = |field: usize| {
            let [token] = &tokens[fields[field].clone()] else {
                return None;
            };
            lua_string(token.kind)
        };
        if let (Some(lhs), Some(rhs)) = (string(1), string(2))
            && fields
                .get(3)
                .is_none_or(|opts| lua_global_static(tokens, opts.clone()))
        {
            self.mapping(&lhs, &rhs);
        } else {
            self.config.ignored += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BindingAction::*;
    use std::fs;

    const VIM_ENTRY: &str = r#"" nnoremap badA j
let mapleader = " " " leader applies to subsequent mappings
let g:maplocalleader = 'xy'
set number timeoutlen=400
nnoremap <silent> <script> <nowait> <unique> <Leader>tn :tabn<CR>
nmap <Leader>tp :tabp<CR>
nnoremap <LocalLeader>h :wincmd h<CR>
map <Leader>q :q<CR> | " nnoremap badB j
nnoremap <Leader>l
  \ :wincmd l<CR>
nnoremap <Leader>q :write<CR>
nnoremap <silent> <expr> badC j
nnoremap <buffer> badD k
nnoremap badE :call Something()<CR>
nnoremap badF <Plug>(plugin)
nnoremap <Bogus> j
vnoremap badG j
map! badH k
let sample = "nnoremap badI j | nnoremap badJ j"
nnoremap badK :echo "not an inline comment"<CR>
function! Example()
  nnoremap badL j
endfunction
let sample =<< trim END
  nnoremap badM j
END
source not-read.vim
"#;

    const LUA_ENTRY: &str = r#"-- vim.keymap.set('n', 'badA', 'j')
--[=[
vim.keymap.set('n', 'badB', 'j')
]=]
local sample = [==[
vim.keymap.set('n', 'badC', 'j')
]==]
local quoted = "vim.keymap.set(\"n\", \"badD\", \"j\")"
require('not_read')
local map = vim.keymap.set
local km = vim.api.nvim_set_keymap
vim.g.mapleader = ' '
vim.g.maplocalleader = [[ab]]
vim.opt.timeoutlen = 25
vim.o.timeoutlen = 200
map({ 'x', 'normal' }, '<Leader>q', [=[<cmd>quit<cr>]=], {
  desc = "Quote: \"Quit\", plus ), } and end", meta = { 'buffer', true },
})
map('n', '<C-d>', '<C-d>zz')
map('n', '<C-u>', '<C-u>zz')
map('n', '\"', 'j')
km('n', '<LocalLeader>l', '<cmd>wincmd l<cr>', { expr = false })
vim.keymap.set('n', '<Leader>tn', ':tabnext 4<CR>')
vim.api.nvim_set_keymap('n', 'zz', 'gT', {})
map('n', '<Leader>q', '<cmd>buffers<cr>')
map('!', 'badE', 'j')
map({ 'x', 'v' }, 'badF', 'k')
map('n', 'badG', 'j', { buffer = true })
map('n', 'badH', 'j', { ['expr'] = true })
map('n', 'badI', 'j', options)
map('n', 'badJ', function()
  if something then
    vim.keymap.set('n', 'badK', 'j')
  end
  return (function(_, _) return 'x', 'y' end)(1, 2)
end, { desc = 'an actual callback' })
map('n', 'badL', 'g' .. 't')
local setup = function()
  vim.keymap.set('n', 'badM', 'j')
end
map = user_function
map('n', 'badN', 'j')
"#;

    fn binding(lhs: &str, action: BindingAction) -> (KeySeq, BindingAction) {
        (parse_keys(lhs, &[], &[]).unwrap(), action)
    }

    #[test]
    fn vimscript_fixture() {
        let mut parser = Parser::default();
        parser.vim(VIM_ENTRY);
        let config = parser.config;
        assert_eq!(config.timeout_ms, 400);
        assert_eq!((config.warnings, config.ignored), (1, 8));
        assert_eq!(
            config.bindings,
            [
                binding(" tn", Cycle(1)),
                binding(" tp", Cycle(-1)),
                binding("xyh", FocusRail),
                binding(" q", Quit),
                binding(" l", FocusMain),
            ]
        );
    }

    #[test]
    fn lua_fixture() {
        let mut parser = Parser::default();
        parser.lua(LUA_ENTRY);
        let config = parser.config;
        assert_eq!(config.timeout_ms, 200);
        assert_eq!((config.warnings, config.ignored), (0, 8));
        assert_eq!(
            config.bindings,
            [
                binding(" q", Quit),
                binding("<C-d>", HalfPage(1)),
                binding("<C-u>", HalfPage(-1)),
                binding("\"", Move(1)),
                binding("abl", FocusMain),
                binding(" tn", Tab(3)),
                binding("zz", Cycle(-1)),
            ]
        );
    }

    #[test]
    fn leaders_apply_in_source_order_and_dynamic_settings_keep_previous_values() {
        let mut parser = Parser::default();
        assert_eq!(parser.config.timeout_ms, 300);
        parser.vim(
            r#"nnoremap <Leader>a j
               let g:mapleader = 'ab' | nnoremap <Leader>a k
               let g:mapleader = 'z' . 'z'
               nnoremap <LocalLeader>b gt
               set timeoutlen=2000"#,
        );
        assert_eq!(parser.config.timeout_ms, 1000);
        parser.lua(
            r#"vim.g.mapleader = 'z' .. 'z'
               vim.keymap.set('n', '<Leader>a', 'gg')
               vim.g.maplocalleader = [[<Space>]]
               vim.keymap.set('n', '<LocalLeader>b', 'gT')
               vim.g.mapleader = ''
               vim.keymap.set('n', '<leader>a', 'k')
               vim.o.timeoutlen = -2
               vim.o.timeoutlen = 300 + 100"#,
        );
        assert_eq!(parser.config.timeout_ms, 50);
        assert_eq!((parser.config.warnings, parser.config.ignored), (0, 3));
        assert_eq!(
            parser.config.bindings,
            [
                binding("\\a", Move(-1)),
                binding("aba", First),
                binding("\\b", Cycle(1)),
                binding(" b", Cycle(-1)),
            ]
        );
    }

    #[test]
    fn malformed_and_dynamic_lua_do_not_create_partial_mappings() {
        let mut parser = Parser::default();
        parser.lua(
            r#"vim.keymap.set('n', 'a', 'j'); vim.keymap.set('n', 'a', 'k')
               vim.keymap.set(mode, 'a', 'j')
               vim.keymap.set({ 'n', mode }, 'b', 'j')
               vim.keymap.set('n', 'a', 'j', {}, 'extra')
               vim.keymap.set('n', 'b', 'k',)
               vim.keymap.set('n', 'b', function()
                 vim.keymap.set('n', 'c', 'k')"#,
        );
        assert_eq!((parser.config.warnings, parser.config.ignored), (2, 3));
        assert_eq!(parser.config.bindings, [binding("a", Move(-1))]);
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let test_dir = std::env::temp_dir().join(format!(
                    "ncm-tui-vim-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&test_dir) {
                    Ok(()) => return Self(test_dir),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => panic!("test scratch directory: {error}"),
                }
            }
        }

        fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn runtime_maps_override_static_bindings() {
        let mut parser = Parser::default();
        parser.vim("let mapleader=' '\nnnoremap <Leader>q :tabn<CR>\n");
        parser.runtime(Runtime {
            source: "nvim runtime",
            timeout_ms: Some(200),
            leader: Some(" ".into()),
            maps: vec![
                RuntimeMap {
                    lhs: " q".into(),
                    rhs: "<Cmd>q<CR>".into(),
                },
                RuntimeMap {
                    lhs: "<C-d>".into(),
                    rhs: "<C-d>zz".into(),
                },
                RuntimeMap {
                    lhs: "x".into(),
                    rhs: "gcc".into(),
                },
            ],
        });
        assert_eq!(parser.config.timeout_ms, 200);
        assert_eq!(
            parser.config.sources.last().unwrap(),
            Path::new("nvim runtime")
        );
        assert_eq!(
            parser.config.bindings,
            [binding(" q", Quit), binding("<C-d>", HalfPage(1))]
        );
        assert_eq!(parser.config.ignored, 0);
    }

    #[test]
    fn load_prefers_nvim_config_and_does_not_follow_includes() {
        let dir = TestDir::new();
        dir.write(".vimrc", VIM_ENTRY);
        dir.write("xdg/vim/vimrc", "nnoremap <Leader>bad :tabnext<CR>\n");
        dir.write("xdg/nvim/init.vim", "nnoremap <leader>q :tabn<CR>\n");
        let init_lua = dir.write("xdg/nvim/init.lua", LUA_ENTRY);
        dir.write("not-read.vim", "nnoremap err j\n");
        dir.write(
            "xdg/nvim/lua/not_read.lua",
            "vim.keymap.set('n', 'err', 'j')\n",
        );
        let config = VimConfig::load(Some(&dir.0), Some(&dir.0.join("xdg")));
        assert_eq!(config.sources, [init_lua]);
        assert_eq!(config.bindings.len(), 7);
        assert!(config.bindings.contains(&binding(" tn", Tab(3))));
        assert!(!config.bindings.contains(&binding(" tp", Cycle(-1))));
        assert_eq!(
            (config.timeout_ms, config.warnings, config.ignored),
            (200, 0, 8)
        );
    }

    #[test]
    fn load_falls_back_to_vim_without_nvim_config() {
        let dir = TestDir::new();
        let vimrc = dir.write(
            ".vimrc",
            "let mapleader=' '\nnnoremap <Leader>tn :tabn<CR>\n",
        );
        let config = VimConfig::load(Some(&dir.0), None);
        assert_eq!(config.sources, [vimrc]);
        assert_eq!(config.bindings, [binding(" tn", Cycle(1))]);
    }

    #[test]
    fn load_ignores_vim_when_nvim_files_are_oversized_or_invalid() {
        let dir = TestDir::new();
        dir.write(".vimrc", "nnoremap a k\n");
        let mut oversized = b"nnoremap a j\n\"".to_vec();
        oversized.resize(MAX_FILE_BYTES + 1, b'x');
        dir.write(".config/nvim/init.vim", &oversized);
        let oversized = VimConfig::load(Some(&dir.0), Some(Path::new("")));
        assert_eq!(oversized.warnings, 1);
        assert!(oversized.sources.is_empty());
        assert!(oversized.bindings.is_empty());

        dir.write(".config/nvim/init.lua", b"\xff");
        let invalid = VimConfig::load(Some(&dir.0), None);
        assert_eq!(invalid.warnings, 1);
        assert!(invalid.sources.is_empty());
        assert!(invalid.bindings.is_empty());
    }

    #[test]
    fn mapping_budget_counts_duplicates_and_continues_parsing_settings() {
        let dir = TestDir::new();
        dir.write(
            ".vimrc",
            format!(
                "{}nnoremap b j\nset timeoutlen=501\n",
                "nnoremap a j\n".repeat(MAX_MAPPINGS)
            ),
        );
        let config = VimConfig::load(Some(&dir.0), None);
        assert_eq!(config.bindings, [binding("a", Move(1))]);
        assert_eq!((config.timeout_ms, config.warnings), (501, 1));
    }

    #[test]
    fn unclosed_lua_call_does_not_consume_mapping_budget() {
        let mut parser = Parser {
            mappings: MAX_MAPPINGS - 1,
            ..Parser::default()
        };
        parser.lua("vim.keymap.set('n', 'a', 'j'");
        assert_eq!(parser.mappings, MAX_MAPPINGS - 1);
        assert_eq!(parser.config.warnings, 1);
    }

    #[test]
    fn query_output_drains_large_stdout_without_deadlock_and_kills_on_timeout() {
        let mut large = std::process::Command::new("sh");
        large.args(["-c", "head -c 131072 /dev/zero | tr '\\0' 'a'"]);
        let bytes = query_output_with_timeout(large, Duration::from_millis(1500))
            .expect("128 KiB stdout must drain concurrently");
        assert_eq!(bytes.len(), 131_072);

        let mut oversized = std::process::Command::new("sh");
        oversized.args([
            "-c",
            &format!("head -c {} /dev/zero", RUNTIME_OUTPUT + 1024),
        ]);
        assert!(query_output_with_timeout(oversized, Duration::from_millis(1500)).is_none());

        let mut hanging = std::process::Command::new("sleep");
        hanging.arg("10");
        assert!(query_output_with_timeout(hanging, Duration::from_millis(50)).is_none());
    }
}
