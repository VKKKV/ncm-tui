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
                }
                KeyCode::Char('k') => self.text.truncate(self.cursor),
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

/// Maps terminal keys to actions. Unprefixed `1`–`5` switch tabs immediately.
/// Counts for row and half-page motion start with `6`–`9` or a leading `0`
/// (for example, `03j`).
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

    /// Pending count/keys for the status line (`:set showcmd` equivalent).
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

    /// The editor buffer and a UTF-8 byte offset on a character boundary.
    pub fn editor(&self) -> Option<(&str, usize)> {
        match &self.mode {
            Mode::Editing(editor) => Some((&editor.text, editor.cursor)),
            _ => None,
        }
    }

    pub fn confirming(&self) -> bool {
        matches!(self.mode, Mode::Confirm)
    }

    /// Insert single-line text into the active editor at its byte cursor.
    pub fn paste(&mut self, text: &str) {
        if let Mode::Editing(editor) = &mut self.mode {
            let text: String = text
                .chars()
                .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
                .collect();
            editor.text.insert_str(editor.cursor, &text);
            editor.cursor += text.len();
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
        // Esc cancels a pending count/prefix before it reaches App, so it does
        // not also close the album view or setup overlay.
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

        // A repeat of an ambiguous single key (for example held `g`) does not
        // stand in for a second deliberate press or extend the deadline.
        if self.pending.as_slice() == [key] && event.kind == KeyEventKind::Repeat {
            return;
        }
        self.pending.push(key);
        let (exact, prefix) = self.keymap.lookup(&self.pending);
        if let Some(exact) = exact {
            self.shorter = Some(exact);
        }
        if prefix {
            self.deadline = Some(now + self.keymap.timeout());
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    impl Input {
        fn key_at(&mut self, event: KeyEvent, now: Instant) -> Action {
            let mut actions = self.dispatch_at(event, now);
            assert!(actions.len() <= 1);
            actions.pop().unwrap_or(Action::None)
        }

        fn key(&mut self, event: KeyEvent) -> Action {
            self.key_at(event, Instant::now())
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ch(c: char) -> KeyEvent {
        key(KeyCode::Char(c))
    }

    #[test]
    fn normal_bindings() {
        let mut input = Input::default();
        for (code, expected) in [
            (KeyCode::Char('q'), Action::Quit),
            (KeyCode::Char('?'), Action::Tab(5)),
            (KeyCode::Tab, Action::Cycle(1)),
            (KeyCode::BackTab, Action::Cycle(-1)),
            (KeyCode::Char('h'), Action::FocusRail),
            (KeyCode::Char('l'), Action::FocusMain),
            (KeyCode::Char('j'), Action::Move(1)),
            (KeyCode::Char('k'), Action::Move(-1)),
            (KeyCode::Char('G'), Action::Last),
            (KeyCode::Enter, Action::Enter),
            (KeyCode::Char(' '), Action::Toggle),
            (KeyCode::Char(']'), Action::Next(1)),
            (KeyCode::Char('['), Action::Prev(1)),
            (KeyCode::Char('+'), Action::AdjustVolume(5)),
            (KeyCode::Char('-'), Action::AdjustVolume(-5)),
            (KeyCode::Right, Action::AdjustSeek(5)),
            (KeyCode::Left, Action::AdjustSeek(-5)),
            (KeyCode::Char('r'), Action::Refresh),
            (KeyCode::Char('u'), Action::Favorites),
            (KeyCode::Char('d'), Action::Daily),
            (KeyCode::Char('A'), Action::Album),
            (KeyCode::Char('f'), Action::Like),
            (KeyCode::Char('F'), Action::Favorite),
            (KeyCode::Esc, Action::Back),
        ] {
            assert_eq!(input.key(key(code)), expected, "{code:?}");
        }
        assert_eq!(
            input.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT)),
            Action::Cycle(-1)
        );
        assert_eq!(input.tick_at(Instant::now()), Action::None);
    }

    #[test]
    fn i_and_a_enter_music_control_mode_and_escape_returns() {
        for opener in ['i', 'a'] {
            let mut input = Input::default();
            assert_eq!(input.mode(), "NORMAL");
            assert_eq!(input.key(ch(opener)), Action::None);
            assert_eq!(input.mode(), "MUSIC");
            assert_eq!(input.key(ch('h')), Action::Prev(1));
            assert_eq!(input.key(ch('l')), Action::Next(1));
            assert_eq!(input.key(ch('j')), Action::AdjustVolume(-5));
            assert_eq!(input.key(ch('k')), Action::AdjustVolume(5));
            assert_eq!(input.key(ch(' ')), Action::Toggle);
            assert_eq!(input.key(key(KeyCode::Left)), Action::Prev(1));
            assert_eq!(input.key(key(KeyCode::Right)), Action::Next(1));
            assert_eq!(input.key(key(KeyCode::Down)), Action::AdjustVolume(-5));
            assert_eq!(input.key(key(KeyCode::Up)), Action::AdjustVolume(5));
            assert_eq!(input.key(ch('H')), Action::AdjustSeek(-5));
            assert_eq!(input.key(ch('L')), Action::AdjustSeek(5));
            assert_eq!(input.key(key(KeyCode::Esc)), Action::None);
            assert_eq!(input.mode(), "NORMAL");
        }
    }

    #[test]
    fn ctrl_a_still_appends_after_music_mode_was_added() {
        let mut input = Input::default();
        assert_eq!(
            input.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)),
            Action::Add
        );
    }

    #[test]
    fn direct_tabs_and_explicit_counts() {
        let mut input = Input::default();
        for (index, digit) in ('1'..='5').enumerate() {
            assert_eq!(input.key(ch(digit)), Action::Tab(index));
        }
        for digit in ['0', '3', '2'] {
            assert_eq!(input.key(ch(digit)), Action::None);
        }
        assert_eq!(input.key(ch('j')), Action::Move(32));
        assert_eq!(input.key(ch('j')), Action::Move(1));
        assert_eq!(input.key(ch('6')), Action::None);
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        assert_eq!(input.key(ctrl_u), Action::HalfPage(-6));
        assert_eq!(input.key(ctrl_d), Action::HalfPage(1));
        assert_eq!(input.key(ch('7')), Action::None);
        // Esc first cancels the pending count; it only acts as Back afterwards.
        assert_eq!(input.key(key(KeyCode::Esc)), Action::None);
        assert_eq!(input.key(key(KeyCode::Esc)), Action::Back);
        assert_eq!(input.key(ch('k')), Action::Move(-1));
        for _ in 0..12 {
            assert_eq!(input.key(ch('9')), Action::None);
        }
        assert_eq!(input.key(ch('k')), Action::Move(-MAX_COUNT));
    }

    #[test]
    fn gg_jumps_first_and_lone_g_is_a_prefix() {
        let mut input = Input::default();
        let now = Instant::now();
        let before_deadline = now + input.keymap.timeout() - Duration::from_millis(1);
        let deadline = now + input.keymap.timeout();

        // A lone `g` is a namespace prefix; timing out discards it without moving.
        assert_eq!(input.key_at(ch('g'), now), Action::None);
        assert_eq!(input.tick_at(before_deadline), Action::None);
        assert_eq!(input.tick_at(deadline), Action::None);

        // `gg` is immediate.
        assert_eq!(input.key_at(ch('g'), now), Action::None);
        assert_eq!(input.key_at(ch('g'), before_deadline), Action::First);

        // `g` followed by an unbound key re-dispatches only the second key.
        assert_eq!(input.key_at(ch('g'), now), Action::None);
        assert_eq!(
            input.dispatch_at(ch('j'), before_deadline),
            [Action::Move(1)]
        );

        // A prefix that expires leaves nothing to execute.
        assert_eq!(input.key_at(ch('g'), now), Action::None);
        assert_eq!(input.dispatch_at(ch('t'), deadline), []);

        // `{count}gg` jumps to an absolute row and `{count}gt` to an absolute tab.
        for key in ['0', '3', 'g', 'g'] {
            let action = input.key_at(ch(key), now);
            if key == 'g' && action != Action::None {
                assert_eq!(action, Action::Goto(2));
            }
        }
        for (index, key) in ['0', '2', 'g', 't'].into_iter().enumerate() {
            let action = input.key_at(ch(key), now);
            if index == 3 {
                assert_eq!(action, Action::Tab(1));
            }
        }

        let release = KeyEvent::new_with_kind(
            KeyCode::Char('g'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        let shifted_t = KeyEvent::new(KeyCode::Char('T'), KeyModifiers::SHIFT);
        for (second, expected) in [(ch('t'), Action::Cycle(1)), (shifted_t, Action::Cycle(-1))] {
            assert_eq!(input.key_at(ch('g'), now), Action::None);
            assert_eq!(input.key_at(release, before_deadline), Action::None);
            assert_eq!(input.key_at(second, before_deadline), expected);
            assert_eq!(input.tick_at(deadline), Action::None);
        }
    }

    fn with_bindings(bindings: &[(&str, BindingAction)], timeout_ms: u64) -> Input {
        use crate::{keymap::parse_keys, vim_config::VimConfig};
        Input::new(Keymap::new(
            VimConfig {
                bindings: bindings
                    .iter()
                    .map(|(keys, action)| (parse_keys(keys, &[], &[]).unwrap(), *action))
                    .collect(),
                timeout_ms,
                ..VimConfig::default()
            },
            None,
        ))
    }

    #[test]
    fn leader_matches_and_uses_timeout_for_shorter_action() {
        let mut input = with_bindings(
            &[
                (" tn", BindingAction::Cycle(1)),
                (" tp", BindingAction::Cycle(-1)),
            ],
            200,
        );
        let now = Instant::now();
        let step = Duration::from_millis(150);
        for (tail, action) in [('n', Action::Cycle(1)), ('p', Action::Cycle(-1))] {
            assert_eq!(input.key_at(ch(' '), now), Action::None);
            assert_eq!(input.key_at(ch('t'), now + step), Action::None);
            assert_eq!(input.key_at(ch(tail), now + step * 2), action);
            assert_eq!(input.deadline(), None);
        }
        assert_eq!(input.key_at(ch(' '), now), Action::None);
        assert_eq!(input.tick_at(now + step), Action::None);
        assert_eq!(
            input.tick_at(now + Duration::from_millis(200)),
            Action::Toggle
        );
        assert_eq!(input.key_at(ch(' '), now), Action::None);
        assert_eq!(input.key_at(ch('t'), now + step), Action::None);
        assert_eq!(
            input.dispatch_at(ch('j'), now + step * 2),
            [Action::Toggle, Action::Move(1)]
        );
    }

    #[test]
    fn eight_keys_match_and_prefix_only_timeout_discards() {
        let mut input = with_bindings(
            &[
                ("abcdefgh", BindingAction::Tab(3)),
                ("wx", BindingAction::Quit),
            ],
            200,
        );
        let now = Instant::now();
        for c in "abcdefg".chars() {
            assert_eq!(input.key_at(ch(c), now), Action::None);
        }
        assert_eq!(input.key_at(ch('h'), now), Action::Tab(3));
        assert_eq!(input.key_at(ch('w'), now), Action::None);
        assert_eq!(
            input.tick_at(now + Duration::from_millis(200)),
            Action::None
        );
        assert_eq!(
            input.key_at(ch('j'), now + Duration::from_millis(201)),
            Action::Move(1)
        );
    }

    #[test]
    fn explicit_override_count_and_modal_reprocessing() {
        use BindingAction as B;
        let mut input = with_bindings(
            &[
                ("j", B::Move(-1)),
                ("z", B::Move(1)),
                ("zz", B::Last),
                ("/q", B::Quit),
                (" tq", B::Quit),
                ("xq", B::Quit),
            ],
            200,
        );
        let now = Instant::now();
        for c in ['0', '3', 'z'] {
            assert_eq!(input.key_at(ch(c), now), Action::None);
        }
        assert_eq!(
            input.dispatch_at(ch('j'), now),
            [Action::Move(3), Action::Move(-1)]
        );
        assert_eq!(input.key_at(ch('/'), now), Action::None);
        assert_eq!(input.key_at(ch(' '), now), Action::None);
        for c in ['t', 'q'] {
            assert_eq!(input.key_at(ch(c), now), Action::None);
        }
        assert_eq!(input.editor(), Some((" tq", 3)));
        assert_eq!(input.key_at(key(KeyCode::Esc), now), Action::None);
        assert_eq!(input.key_at(ch('x'), now), Action::None);
        assert_eq!(input.key_at(ch('y'), now), Action::Clear);
        assert!(!input.confirming());
    }

    #[test]
    fn search_edits_utf8_with_a_byte_cursor() {
        let mut input = Input::default();
        assert_eq!(input.mode(), "NORMAL");
        assert_eq!(input.editor(), None);
        assert_eq!(input.key(ch('/')), Action::None);
        assert_eq!(input.mode(), "SEARCH");
        for c in ['晴', '🙂', 'q'] {
            assert_eq!(input.key(ch(c)), Action::None);
        }
        assert_eq!(input.editor(), Some(("晴🙂q", 8)));
        assert_eq!(input.key(key(KeyCode::Left)), Action::None);
        assert_eq!(input.editor(), Some(("晴🙂q", 7)));
        assert_eq!(input.key(key(KeyCode::Backspace)), Action::None);
        assert_eq!(input.editor(), Some(("晴q", 3)));
        assert_eq!(input.key(key(KeyCode::Home)), Action::None);
        assert_eq!(input.key(key(KeyCode::Backspace)), Action::None);
        assert_eq!(input.key(key(KeyCode::Delete)), Action::None);
        assert_eq!(input.editor(), Some(("q", 0)));
        assert_eq!(input.key(ch('月')), Action::None);
        assert_eq!(input.editor(), Some(("月q", 3)));
        assert_eq!(input.key(key(KeyCode::Home)), Action::None);
        assert_eq!(input.key(key(KeyCode::Right)), Action::None);
        assert_eq!(input.editor(), Some(("月q", 3)));
        assert_eq!(input.key(key(KeyCode::End)), Action::None);
        assert_eq!(input.key(key(KeyCode::Delete)), Action::None);
        assert_eq!(input.editor(), Some(("月q", 4)));
        assert_eq!(input.key(key(KeyCode::Enter)), Action::Search("月q".into()));
        assert_eq!(input.mode(), "NORMAL");
        assert_eq!(input.editor(), None);
    }

    #[test]
    fn command_input_captures_bindings_and_can_cancel() {
        let mut input = Input::default();
        assert_eq!(input.key(ch(':')), Action::None);
        assert_eq!(input.mode(), "COMMAND");
        for c in ['x', '/', 'q'] {
            assert_eq!(input.key(ch(c)), Action::None);
        }
        assert_eq!(
            input.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Action::None
        );
        assert_eq!(input.editor(), Some(("x/q", 3)));
        assert!(!input.confirming());
        assert_eq!(input.key(key(KeyCode::Esc)), Action::None);
        assert_eq!(input.mode(), "NORMAL");
        assert_eq!(input.key(ch(':')), Action::None);
        assert_eq!(input.editor(), Some(("", 0)));
        assert_eq!(input.key(ch('q')), Action::None);
        assert_eq!(input.key(key(KeyCode::Enter)), Action::Command("q".into()));
        assert_eq!(input.key(ch('q')), Action::Quit);
    }

    #[test]
    fn confirmation_owns_keys_until_confirmed_or_cancelled() {
        let mut input = Input::default();
        for (response, expected) in [
            (ch('y'), Action::Clear),
            (key(KeyCode::Enter), Action::Clear),
            (ch('n'), Action::None),
            (key(KeyCode::Esc), Action::None),
        ] {
            assert_eq!(input.key(ch('x')), Action::None);
            assert!(input.confirming());
            assert_eq!(input.mode(), "NORMAL");
            assert_eq!(input.editor(), None);
            assert_eq!(input.key(ch('q')), Action::None);
            assert_eq!(input.key(ch('/')), Action::None);
            assert!(input.confirming());
            assert_eq!(input.key(response), expected);
            assert!(!input.confirming());
            assert_eq!(input.key(ch('q')), Action::Quit);
        }
    }

    #[test]
    fn repeats_work_and_releases_are_ignored() {
        let mut input = Input::default();
        let event = |c, kind| KeyEvent::new_with_kind(KeyCode::Char(c), KeyModifiers::NONE, kind);
        assert_eq!(input.key(event('j', KeyEventKind::Repeat)), Action::Move(1));
        assert_eq!(input.key(event('q', KeyEventKind::Release)), Action::None);
        assert_eq!(input.key(ch('/')), Action::None);
        assert_eq!(input.key(event('晴', KeyEventKind::Repeat)), Action::None);
        assert_eq!(input.key(event('晴', KeyEventKind::Release)), Action::None);
        assert_eq!(input.editor(), Some(("晴", 3)));
    }

    #[test]
    fn paste_only_inserts_single_line_text_in_editors() {
        let mut input = Input::default();
        input.paste("q/x");
        assert_eq!(input.mode(), "NORMAL");
        assert!(!input.confirming());
        assert_eq!(input.key(ch('x')), Action::None);
        input.paste("y\nn\u{1b}");
        assert!(input.confirming());
        assert_eq!(input.key(key(KeyCode::Esc)), Action::None);

        for opener in ['/', ':'] {
            assert_eq!(input.key(ch(opener)), Action::None);
            assert_eq!(input.key(ch('月')), Action::None);
            assert_eq!(input.key(key(KeyCode::Home)), Action::None);
            input.paste("晴\r\n\t\u{1b}\u{2028}\u{2029}🙂q/x");
            assert_eq!(input.editor(), Some(("晴🙂q/x月", "晴🙂q/x".len())));
            assert_eq!(input.key(key(KeyCode::Esc)), Action::None);
        }
    }

    #[test]
    fn ctrl_c_quits_from_every_mode() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        for opener in ['x', '/', ':'] {
            let mut input = Input::default();
            assert_eq!(input.key(ch(opener)), Action::None);
            assert_eq!(input.key(ctrl_c), Action::Quit);
        }
        let mut input = Input::default();
        assert_eq!(input.key(ch('i')), Action::None);
        assert_eq!(input.key(ctrl_c), Action::Quit);
    }

    #[test]
    fn editor_supports_readline_keys_and_history() {
        let mut input = Input::default();
        assert_eq!(input.key(ch(':')), Action::None);
        for c in "vol 55".chars() {
            assert_eq!(input.key(ch(c)), Action::None);
        }
        assert_eq!(
            input.key(key(KeyCode::Enter)),
            Action::Command("vol 55".into())
        );

        assert_eq!(input.key(ch(':')), Action::None);
        assert_eq!(input.key(key(KeyCode::Up)), Action::None);
        assert_eq!(input.editor(), Some(("vol 55", 6)));
        assert_eq!(input.key(key(KeyCode::Down)), Action::None);
        assert_eq!(input.editor(), Some(("", 0)));

        for c in "abc def".chars() {
            input.key(ch(c));
        }
        let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(input.key(ctrl_w), Action::None);
        assert_eq!(input.editor(), Some(("abc ", 4)));
        assert_eq!(input.key(ctrl_w), Action::None);
        assert_eq!(input.editor(), Some(("", 0)));

        for c in "hello".chars() {
            input.key(ch(c));
        }
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(input.key(ctrl_u), Action::None);
        assert_eq!(input.editor(), Some(("", 0)));

        for c in "hi there".chars() {
            input.key(ch(c));
        }
        let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
        let ctrl_k = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert_eq!(input.key(ctrl_a), Action::None);
        assert_eq!(input.key(ctrl_k), Action::None);
        assert_eq!(input.editor(), Some(("", 0)));
    }

    #[test]
    fn command_line_tab_completes_command_names() {
        let mut input = Input::default();
        assert_eq!(input.key(ch(':')), Action::None);
        for c in "pla".chars() {
            assert_eq!(input.key(ch(c)), Action::None);
        }
        assert_eq!(input.key(key(KeyCode::Tab)), Action::None);
        assert_eq!(input.editor(), Some(("play", 4)));
        assert_eq!(input.key(key(KeyCode::Tab)), Action::None);
        assert_eq!(input.editor(), Some(("playlist", 8)));
        assert_eq!(input.key(key(KeyCode::Tab)), Action::None);
        assert_eq!(input.editor(), Some(("playlists", 9)));
        // Search mode has no command completion.
        assert_eq!(input.key(key(KeyCode::Esc)), Action::None);
        assert_eq!(input.key(ch('/')), Action::None);
        for c in "pla".chars() {
            input.key(ch(c));
        }
        assert_eq!(input.key(key(KeyCode::Tab)), Action::None);
        assert_eq!(input.editor(), Some(("pla", 3)));
    }

    #[test]
    fn showcmd_reports_count_and_pending_prefix() {
        let mut input = Input::default();
        assert_eq!(input.showcmd(), None);
        assert_eq!(input.key(ch('0')), Action::None);
        assert_eq!(input.showcmd().as_deref(), Some("0"));
        assert_eq!(input.key(ch('3')), Action::None);
        assert_eq!(input.showcmd().as_deref(), Some("3"));
        assert_eq!(input.key(ch('g')), Action::None);
        assert_eq!(input.showcmd().as_deref(), Some("3g"));
        assert_eq!(input.key(key(KeyCode::Esc)), Action::None);
        assert_eq!(input.showcmd(), None);
    }
}
