use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::keymap::{BindingAction, KeySeq, Keymap, KeymapHelp, display_sequence, normalize};
const MAX_COUNT: i32 = 9_999;

#[derive(Debug, PartialEq)]
pub enum Action {
    None,
    Quit,
    Tab(usize),
    Cycle(i32),
    FocusRail,
    FocusMain,
    Move(i32),
    First,
    Last,
    Goto(usize),
    HalfPage(i32),
    Enter,
    Search(String),
    Command(String),
    Toggle,
    Next(i32),
    Prev(i32),
    AdjustVolume(i32),
    AdjustSeek(i32),
    Add,
    Clear,
    Refresh,
    Favorites,
    Like,
    Daily,
    Album,
    CurrentAlbum,
    Info,
    Favorite,
    Back,
    Current,
    NextMatch,
    PrevMatch,
    Remove,
    ShiftQueue(i32),
}

#[derive(Default)]
enum Mode {
    #[default]
    Normal,
    Confirm,
    Music,
    Editing(Editor),
}

struct Editor {
    search: bool,
    text: String,
    cursor: usize,
    history: Vec<String>,
    history_at: Option<usize>,
    draft: String,
    matches: Vec<String>,
    match_at: Option<usize>,
}

const HISTORY_LIMIT: usize = 32;
const COMMANDS: &[&str] = &[
    "add",
    "album",
    "albums",
    "back",
    "clear",
    "daily",
    "fav",
    "favorite",
    "help",
    "library",
    "like",
    "liked",
    "lists",
    "login",
    "next",
    "now",
    "pause",
    "play",
    "playlist",
    "playlists",
    "prev",
    "q",
    "qa",
    "qall",
    "queue",
    "quit",
    "refresh",
    "search",
    "seek",
    "setup",
    "tab",
    "vol",
];

#[derive(Default)]
struct History {
    command: Vec<String>,
    search: Vec<String>,
}

impl History {
    fn list(&self, search: bool) -> &Vec<String> {
        if search { &self.search } else { &self.command }
    }

    fn push(&mut self, search: bool, text: String) {
        if text.trim().is_empty() {
            return;
        }
        let list = if search {
            &mut self.search
        } else {
            &mut self.command
        };
        if list.last() == Some(&text) {
            return;
        }
        list.push(text);
        if list.len() > HISTORY_LIMIT {
            list.remove(0);
        }
    }
}

impl Editor {
    fn new(search: bool, history: Vec<String>) -> Self {
        Self {
            search,
            text: String::new(),
            cursor: 0,
            history,
            history_at: None,
            draft: String::new(),
            matches: Vec::new(),
            match_at: None,
        }
    }

    fn key(&mut self, code: KeyCode, control: bool) {
        if control {
            match code {
                KeyCode::Char('a') => self.cursor = 0,
                KeyCode::Char('e') => self.cursor = self.text.len(),
                KeyCode::Char('u') => {
                    self.text.drain(..self.cursor);
                    self.cursor = 0;
                    self.reset_completion();
                }
                KeyCode::Char('k') => {
                    self.text.truncate(self.cursor);
                    self.reset_completion();
                }
                KeyCode::Char('w') => self.delete_word(),
                _ => {}
            }
            return;
        }
        match code {
            KeyCode::Up => self.history_prev(),
            KeyCode::Down => self.history_next(),
            KeyCode::Tab => self.complete(),
            KeyCode::Left => self.cursor = self.prev_boundary(),
            KeyCode::Right => self.cursor = self.next_boundary(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Backspace => {
                let previous = self.prev_boundary();
                self.text.drain(previous..self.cursor);
                self.cursor = previous;
                self.reset_completion();
            }
            KeyCode::Delete => {
                self.text.drain(self.cursor..self.next_boundary());
                self.reset_completion();
            }
            KeyCode::Char(c) if !c.is_control() => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
                self.reset_completion();
            }
            _ => {}
        }
    }

    fn delete_word(&mut self) {
        let mut start = self.cursor;
        while start > 0 && self.text[..start].ends_with(char::is_whitespace) {
            start = self.prev_boundary_of(start);
        }
        while start > 0 && !self.text[..start].ends_with(char::is_whitespace) {
            start = self.prev_boundary_of(start);
        }
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.reset_completion();
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        self.reset_completion();
        let at = match self.history_at {
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(index) => index - 1,
        };
        self.history_at = Some(at);
        self.text = self.history[at].clone();
        self.cursor = self.text.len();
    }

    fn history_next(&mut self) {
        self.reset_completion();
        match self.history_at {
            None => {}
            Some(index) if index + 1 < self.history.len() => {
                self.history_at = Some(index + 1);
                self.text = self.history[index + 1].clone();
                self.cursor = self.text.len();
            }
            Some(_) => {
                self.history_at = None;
                self.text = std::mem::take(&mut self.draft);
                self.cursor = self.text.len();
            }
        }
    }

    fn complete(&mut self) {
        if self.search {
            return;
        }
        if self.text.trim_start().is_empty() {
            return;
        }
        if self.match_at.is_none() {
            let prefix = self.text.trim_start();
            if prefix.contains(char::is_whitespace) {
                return;
            }
            self.matches = COMMANDS
                .iter()
                .filter(|command| command.starts_with(prefix))
                .map(|command| command.to_string())
                .collect();
            if self.matches.is_empty() {
                return;
            }
        }
        let next = self
            .match_at
            .map_or(0, |index| (index + 1) % self.matches.len());
        self.match_at = Some(next);
        self.text = self.matches[next].clone();
        self.cursor = self.text.len();
    }

    fn reset_completion(&mut self) {
        self.matches.clear();
        self.match_at = None;
    }

    fn prev_boundary(&self) -> usize {
        self.prev_boundary_of(self.cursor)
    }

    fn prev_boundary_of(&self, at: usize) -> usize {
        at - self.text[..at]
            .chars()
            .next_back()
            .map_or(0, char::len_utf8)
    }

    fn next_boundary(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }
}

#[derive(Default)]
pub struct Input {
    mode: Mode,
    count: Option<i32>,
    keymap: Keymap,
    pending: KeySeq,
    shorter: Option<BindingAction>,
    deadline: Option<Instant>,
    history: History,
}

impl Input {
    pub fn new(keymap: Keymap) -> Self {
        Self {
            keymap,
            ..Self::default()
        }
    }

    pub fn help(&self) -> &KeymapHelp {
        &self.keymap.help
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn showcmd(&self) -> Option<String> {
        if !matches!(self.mode, Mode::Normal) || (self.pending.is_empty() && self.count.is_none()) {
            return None;
        }
        let mut text = String::new();
        if let Some(count) = self.count {
            text.push_str(&count.to_string());
        }
        if !self.pending.is_empty() {
            text.push_str(&display_sequence(&self.pending));
        }
        Some(text)
    }
    pub fn mode(&self) -> &'static str {
        match &self.mode {
            Mode::Normal | Mode::Confirm => "NORMAL",
            Mode::Music => "MUSIC",
            Mode::Editing(editor) if editor.search => "SEARCH",
            Mode::Editing(_) => "COMMAND",
        }
    }

    pub fn editor(&self) -> Option<(&str, usize)> {
        match &self.mode {
            Mode::Editing(editor) => Some((&editor.text, editor.cursor)),
            _ => None,
        }
    }

    pub fn confirming(&self) -> bool {
        matches!(self.mode, Mode::Confirm)
    }

    pub fn cancel(&mut self) {
        self.reset_sequence();
        if matches!(self.mode, Mode::Confirm) {
            self.mode = Mode::Normal;
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Mode::Editing(editor) = &mut self.mode {
            let text: String = text
                .chars()
                .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
                .collect();
            editor.text.insert_str(editor.cursor, &text);
            editor.cursor += text.len();
            editor.reset_completion();
        }
    }

    pub fn tick_at(&mut self, now: Instant) -> Action {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.flush()
        } else {
            Action::None
        }
    }

    pub fn dispatch_at(&mut self, event: KeyEvent, now: Instant) -> Vec<Action> {
        if event.kind == KeyEventKind::Release {
            return Vec::new();
        }
        if event.code == KeyCode::Char('c') && event.modifiers.contains(KeyModifiers::CONTROL) {
            return vec![Action::Quit];
        }
        let mut actions = Vec::new();
        let expired = self.tick_at(now);
        if expired != Action::None {
            actions.push(expired);
        }
        if actions.last() != Some(&Action::Quit) {
            self.accept(event, now, &mut actions);
        }
        actions
    }

    fn modal_key(&mut self, event: KeyEvent) -> Action {
        let shifted = event.modifiers == KeyModifiers::SHIFT;
        let plain = shifted || event.modifiers.is_empty();
        match &mut self.mode {
            Mode::Confirm => {
                if plain {
                    match event.code {
                        KeyCode::Char('y') | KeyCode::Enter => {
                            self.mode = Mode::Normal;
                            return Action::Clear;
                        }
                        KeyCode::Char('n') | KeyCode::Esc => self.mode = Mode::Normal,
                        _ => {}
                    }
                }
                Action::None
            }
            Mode::Editing(editor) => {
                if event.modifiers.contains(KeyModifiers::CONTROL)
                    && let KeyCode::Char(c) = event.code
                {
                    editor.key(KeyCode::Char(c.to_ascii_lowercase()), true);
                    return Action::None;
                }
                if !event.modifiers.is_empty() && event.modifiers != KeyModifiers::SHIFT {
                    return Action::None;
                }
                match event.code {
                    KeyCode::Esc => self.mode = Mode::Normal,
                    KeyCode::Enter => {
                        let search = editor.search;
                        let text = std::mem::take(&mut editor.text);
                        self.history.push(search, text.clone());
                        self.mode = Mode::Normal;
                        return if search {
                            Action::Search(text)
                        } else {
                            Action::Command(text)
                        };
                    }
                    code => editor.key(code, false),
                }
                Action::None
            }
            Mode::Music => {
                if !plain {
                    return Action::None;
                }
                let key = normalize(event.code, event.modifiers);
                match key {
                    (KeyCode::Esc, _) => {
                        self.mode = Mode::Normal;
                        Action::None
                    }
                    (KeyCode::Char(' '), KeyModifiers::NONE) => Action::Toggle,
                    (KeyCode::Char('h'), KeyModifiers::NONE) | (KeyCode::Left, _) => {
                        Action::Prev(1)
                    }
                    (KeyCode::Char('l'), KeyModifiers::NONE) | (KeyCode::Right, _) => {
                        Action::Next(1)
                    }
                    (KeyCode::Char('j'), KeyModifiers::NONE) | (KeyCode::Down, _) => {
                        Action::AdjustVolume(-5)
                    }
                    (KeyCode::Char('k'), KeyModifiers::NONE) | (KeyCode::Up, _) => {
                        Action::AdjustVolume(5)
                    }
                    (KeyCode::Char('h'), KeyModifiers::SHIFT) => Action::AdjustSeek(-5),
                    (KeyCode::Char('l'), KeyModifiers::SHIFT) => Action::AdjustSeek(5),
                    (KeyCode::Char('['), KeyModifiers::NONE) => Action::Prev(1),
                    (KeyCode::Char(']'), KeyModifiers::NONE) => Action::Next(1),
                    (KeyCode::Char('+'), KeyModifiers::NONE) => Action::AdjustVolume(5),
                    (KeyCode::Char('-'), KeyModifiers::NONE) => Action::AdjustVolume(-5),
                    _ => Action::None,
                }
            }
            Mode::Normal => Action::None,
        }
    }

    fn accept(&mut self, event: KeyEvent, now: Instant, actions: &mut Vec<Action>) {
        if !matches!(self.mode, Mode::Normal) {
            let action = self.modal_key(event);
            if action != Action::None {
                actions.push(action);
            }
            return;
        }

        let key = normalize(event.code, event.modifiers);

        if key == (KeyCode::Esc, KeyModifiers::NONE)
            && (self.count.is_some() || !self.pending.is_empty())
        {
            self.reset_sequence();
            return;
        }
        let was_pending = !self.pending.is_empty();
        if !was_pending && let (KeyCode::Char(digit @ '0'..='9'), KeyModifiers::NONE) = key {
            let is_binding = self.keymap.lookup(&[key]) != (None, false);
            if self.count.is_some() || (!('1'..='5').contains(&digit) && !is_binding) {
                let digit = i32::from(digit as u8 - b'0');
                self.count = Some((self.count.unwrap_or_default() * 10 + digit).min(MAX_COUNT));
                return;
            }
        }

        if self.pending.as_slice() == [key] && event.kind == KeyEventKind::Repeat {
            return;
        }
        self.pending.push(key);
        let (exact, prefix) = self.keymap.lookup(&self.pending);
        if let Some(exact) = exact {
            self.shorter = Some(exact);
        }
        if prefix {
            let timeout = self.keymap.timeout();
            self.deadline = (!timeout.is_zero()).then_some(now + timeout);
            return;
        }
        let action = self.flush();
        let retry = was_pending && exact.is_none() && action != Action::Quit;
        if action != Action::None {
            actions.push(action);
        }
        if retry {
            self.accept(event, now, actions);
        }
    }

    fn reset_sequence(&mut self) {
        self.pending.clear();
        self.shorter = None;
        self.count = None;
        self.deadline = None;
    }

    fn flush(&mut self) -> Action {
        self.deadline = None;
        self.pending.clear();
        let count = self.count.take().unwrap_or(1).max(1);
        let Some(binding) = self.shorter.take() else {
            return Action::None;
        };
        use BindingAction as B;
        match binding {
            B::Quit => Action::Quit,
            B::Tab(tab) => Action::Tab(tab),
            B::Cycle(delta) if count > 1 && delta > 0 => Action::Tab((count - 1) as usize),
            B::Cycle(delta) => Action::Cycle(delta.saturating_mul(count)),
            B::FocusRail => Action::FocusRail,
            B::FocusMain => Action::FocusMain,
            B::Move(delta) => Action::Move(delta.saturating_mul(count)),
            B::First if count > 1 => Action::Goto((count - 1) as usize),
            B::First => Action::First,
            B::Last if count > 1 => Action::Goto((count - 1) as usize),
            B::Last => Action::Last,
            B::HalfPage(delta) => Action::HalfPage(delta.saturating_mul(count)),
            B::Enter => Action::Enter,
            B::Search | B::Command => {
                let search = binding == B::Search;
                self.mode = Mode::Editing(Editor::new(search, self.history.list(search).clone()));
                Action::None
            }
            B::Music => {
                self.mode = Mode::Music;
                Action::None
            }
            B::ConfirmClear => {
                self.mode = Mode::Confirm;
                Action::None
            }
            B::Toggle => Action::Toggle,
            B::Next => Action::Next(count),
            B::Prev => Action::Prev(count),
            B::AdjustVolume(delta) => Action::AdjustVolume(delta.saturating_mul(count)),
            B::AdjustSeek(delta) => Action::AdjustSeek(delta.saturating_mul(count)),
            B::Add => Action::Add,
            B::Refresh => Action::Refresh,
            B::Favorites => Action::Favorites,
            B::Like => Action::Like,
            B::Daily => Action::Daily,
            B::Album => Action::Album,
            B::CurrentAlbum => Action::CurrentAlbum,
            B::Info => Action::Info,
            B::Favorite => Action::Favorite,
            B::Back => Action::Back,
            B::Current => Action::Current,
            B::NextMatch => Action::NextMatch,
            B::PrevMatch => Action::PrevMatch,
            B::Remove => Action::Remove,
            B::ShiftQueue(delta) => Action::ShiftQueue(delta.saturating_mul(count)),
        }
    }
}
