use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

const G_TIMEOUT: Duration = Duration::from_millis(350);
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
    HalfPage(i32),
    Enter,
    Search(String),
    Command(String),
    Toggle,
    Next,
    Prev,
    AdjustVolume(i32),
    AdjustSeek(i32),
    Add,
    Clear,
    Refresh,
    Favorites,
    Daily,
}

#[derive(Default)]
enum Mode {
    #[default]
    Normal,
    Confirm,
    Editing(Editor),
}

struct Editor {
    search: bool,
    text: String,
    cursor: usize,
}

impl Editor {
    fn new(search: bool) -> Self {
        Self {
            search,
            text: String::new(),
            cursor: 0,
        }
    }

    fn key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left => self.cursor = self.prev_boundary(),
            KeyCode::Right => self.cursor = self.next_boundary(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Backspace => {
                let previous = self.prev_boundary();
                self.text.drain(previous..self.cursor);
                self.cursor = previous;
            }
            KeyCode::Delete => {
                self.text.drain(self.cursor..self.next_boundary());
            }
            KeyCode::Char(c) if !c.is_control() => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            _ => {}
        }
    }

    fn prev_boundary(&self) -> usize {
        self.cursor
            - self.text[..self.cursor]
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
    g_deadline: Option<Instant>,
}

impl Input {
    pub fn mode(&self) -> &'static str {
        match &self.mode {
            Mode::Normal | Mode::Confirm => "NORMAL",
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

    /// Poll from the event loop, including when no key arrives, to resolve a lone `g`.
    pub fn tick(&mut self) -> Action {
        self.tick_at(Instant::now())
    }

    pub fn key(&mut self, event: KeyEvent) -> Action {
        self.key_at(event, Instant::now())
    }

    fn tick_at(&mut self, now: Instant) -> Action {
        if self.g_deadline.is_some_and(|deadline| now >= deadline) {
            self.g_deadline = None;
            Action::First
        } else {
            Action::None
        }
    }

    fn key_at(&mut self, event: KeyEvent, now: Instant) -> Action {
        if event.kind == KeyEventKind::Release {
            return Action::None;
        }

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
                return Action::None;
            }
            Mode::Editing(editor) => {
                if plain {
                    match event.code {
                        KeyCode::Esc => self.mode = Mode::Normal,
                        KeyCode::Enter => {
                            let search = editor.search;
                            let text = std::mem::take(&mut editor.text);
                            self.mode = Mode::Normal;
                            return if search {
                                Action::Search(text)
                            } else {
                                Action::Command(text)
                            };
                        }
                        code => editor.key(code),
                    }
                }
                return Action::None;
            }
            Mode::Normal => {}
        }

        if let Some(deadline) = self.g_deadline.take() {
            match (plain, event.code) {
                (true, KeyCode::Char(t @ ('t' | 'T'))) => {
                    return if now >= deadline {
                        Action::First
                    } else if t == 't' && !shifted {
                        Action::Cycle(1)
                    } else {
                        Action::Cycle(-1)
                    };
                }
                (true, KeyCode::Char('g')) if event.kind == KeyEventKind::Repeat => {
                    self.g_deadline = Some(deadline);
                    return Action::None;
                }
                _ => {}
            }
        }

        if plain && let KeyCode::Char(digit @ '0'..='9') = event.code {
            if self.count.is_none() && ('1'..='5').contains(&digit) {
                return Action::Tab(usize::from(digit as u8 - b'1'));
            }
            let digit = i32::from(digit as u8 - b'0');
            self.count = Some((self.count.unwrap_or(0) * 10 + digit).min(MAX_COUNT));
            return Action::None;
        }

        let count = self.count.take().unwrap_or(1).max(1);
        if event.modifiers == KeyModifiers::CONTROL {
            return match event.code {
                KeyCode::Char('c') => Action::Quit,
                KeyCode::Char('u') => Action::HalfPage(-count),
                KeyCode::Char('d') => Action::HalfPage(count),
                _ => Action::None,
            };
        }
        if !plain {
            return Action::None;
        }

        match event.code {
            KeyCode::Char('q') => Action::Quit,
            KeyCode::Char('?') => Action::Tab(4),
            KeyCode::Tab if !shifted => Action::Cycle(1),
            KeyCode::Tab | KeyCode::BackTab => Action::Cycle(-1),
            KeyCode::Char('h') => Action::FocusRail,
            KeyCode::Char('l') => Action::FocusMain,
            KeyCode::Char('j') | KeyCode::Down => Action::Move(count),
            KeyCode::Char('k') | KeyCode::Up => Action::Move(-count),
            KeyCode::Char('g') if event.kind == KeyEventKind::Press => {
                self.g_deadline = Some(now + G_TIMEOUT);
                Action::None
            }
            KeyCode::Char('G') => Action::Last,
            KeyCode::Enter => Action::Enter,
            KeyCode::Char(c @ ('/' | ':')) => {
                self.mode = Mode::Editing(Editor::new(c == '/'));
                Action::None
            }
            KeyCode::Char(' ') => Action::Toggle,
            KeyCode::Char(']') => Action::Next,
            KeyCode::Char('[') => Action::Prev,
            KeyCode::Char('+') => Action::AdjustVolume(5),
            KeyCode::Char('-') => Action::AdjustVolume(-5),
            KeyCode::Right => Action::AdjustSeek(5),
            KeyCode::Left => Action::AdjustSeek(-5),
            KeyCode::Char('a') => Action::Add,
            KeyCode::Char('x') => {
                self.mode = Mode::Confirm;
                Action::None
            }
            KeyCode::Char('r') => Action::Refresh,
            KeyCode::Char('u') => Action::Favorites,
            KeyCode::Char('d') => Action::Daily,
            _ => Action::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            (KeyCode::Char('?'), Action::Tab(4)),
            (KeyCode::Tab, Action::Cycle(1)),
            (KeyCode::BackTab, Action::Cycle(-1)),
            (KeyCode::Char('h'), Action::FocusRail),
            (KeyCode::Char('l'), Action::FocusMain),
            (KeyCode::Char('j'), Action::Move(1)),
            (KeyCode::Char('k'), Action::Move(-1)),
            (KeyCode::Char('G'), Action::Last),
            (KeyCode::Enter, Action::Enter),
            (KeyCode::Char(' '), Action::Toggle),
            (KeyCode::Char(']'), Action::Next),
            (KeyCode::Char('['), Action::Prev),
            (KeyCode::Char('+'), Action::AdjustVolume(5)),
            (KeyCode::Char('-'), Action::AdjustVolume(-5)),
            (KeyCode::Right, Action::AdjustSeek(5)),
            (KeyCode::Left, Action::AdjustSeek(-5)),
            (KeyCode::Char('a'), Action::Add),
            (KeyCode::Char('r'), Action::Refresh),
            (KeyCode::Char('u'), Action::Favorites),
            (KeyCode::Char('d'), Action::Daily),
        ] {
            assert_eq!(input.key(key(code)), expected, "{code:?}");
        }
        assert_eq!(
            input.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT)),
            Action::Cycle(-1)
        );
        assert_eq!(input.tick(), Action::None);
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
        assert_eq!(input.key(key(KeyCode::Esc)), Action::None);
        assert_eq!(input.key(ch('k')), Action::Move(-1));
        for _ in 0..12 {
            assert_eq!(input.key(ch('9')), Action::None);
        }
        assert_eq!(input.key(ch('k')), Action::Move(-MAX_COUNT));
    }

    #[test]
    fn g_times_out_and_tab_sequences_resolve_immediately() {
        let mut input = Input::default();
        let now = Instant::now();
        let before_deadline = now + G_TIMEOUT - Duration::from_millis(1);
        let deadline = now + G_TIMEOUT;

        assert_eq!(input.key_at(ch('g'), now), Action::None);
        assert_eq!(input.tick_at(before_deadline), Action::None);
        assert_eq!(input.tick_at(deadline), Action::First);
        assert_eq!(input.tick_at(deadline), Action::None);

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

        assert_eq!(input.key_at(ch('g'), now), Action::None);
        assert_eq!(input.key_at(ch('t'), deadline), Action::First);
        assert_eq!(input.tick_at(deadline), Action::None);

        assert_eq!(input.key_at(ch('g'), now), Action::None);
        assert_eq!(input.key_at(ch('j'), before_deadline), Action::Move(1));
        assert_eq!(input.tick_at(deadline), Action::None);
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
    fn ctrl_c_quits_only_in_normal_mode() {
        let mut input = Input::default();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        for opener in ['x', '/', ':'] {
            assert_eq!(input.key(ch(opener)), Action::None);
            assert_eq!(input.key(ctrl_c), Action::None);
            assert_eq!(input.key(key(KeyCode::Esc)), Action::None);
        }
        assert_eq!(input.key(ctrl_c), Action::Quit);
    }
}
