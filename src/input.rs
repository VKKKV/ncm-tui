use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::keymap::{BindingAction, KeySeq, Keymap, KeymapHelp, normalize};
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
    Like,
    Daily,
    Album,
    Favorite,
    Back,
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
    keymap: Keymap,
    pending: KeySeq,
    shorter: Option<BindingAction>,
    deadline: Option<Instant>,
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
                    (KeyCode::Char('h'), KeyModifiers::NONE) | (KeyCode::Left, _) => Action::Prev,
                    (KeyCode::Char('l'), KeyModifiers::NONE) | (KeyCode::Right, _) => Action::Next,
                    (KeyCode::Char('j'), KeyModifiers::NONE) | (KeyCode::Down, _) => {
                        Action::AdjustVolume(-5)
                    }
                    (KeyCode::Char('k'), KeyModifiers::NONE) | (KeyCode::Up, _) => {
                        Action::AdjustVolume(5)
                    }
                    (KeyCode::Char('h'), KeyModifiers::SHIFT) => Action::AdjustSeek(-5),
                    (KeyCode::Char('l'), KeyModifiers::SHIFT) => Action::AdjustSeek(5),
                    (KeyCode::Char('['), KeyModifiers::NONE) => Action::Prev,
                    (KeyCode::Char(']'), KeyModifiers::NONE) => Action::Next,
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
            B::Cycle(delta) => Action::Cycle(delta),
            B::FocusRail => Action::FocusRail,
            B::FocusMain => Action::FocusMain,
            B::Move(delta) => Action::Move(delta * count),
            B::First => Action::First,
            B::Last => Action::Last,
            B::HalfPage(delta) => Action::HalfPage(delta * count),
            B::Enter => Action::Enter,
            B::Search | B::Command => {
                self.mode = Mode::Editing(Editor::new(binding == B::Search));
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
            B::Next => Action::Next,
            B::Prev => Action::Prev,
            B::AdjustVolume(delta) => Action::AdjustVolume(delta),
            B::AdjustSeek(delta) => Action::AdjustSeek(delta),
            B::Add => Action::Add,
            B::Refresh => Action::Refresh,
            B::Favorites => Action::Favorites,
            B::Like => Action::Like,
            B::Daily => Action::Daily,
            B::Album => Action::Album,
            B::Favorite => Action::Favorite,
            B::Back => Action::Back,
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
            (KeyCode::Char(']'), Action::Next),
            (KeyCode::Char('['), Action::Prev),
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
            assert_eq!(input.key(ch('h')), Action::Prev);
            assert_eq!(input.key(ch('l')), Action::Next);
            assert_eq!(input.key(ch('j')), Action::AdjustVolume(-5));
            assert_eq!(input.key(ch('k')), Action::AdjustVolume(5));
            assert_eq!(input.key(ch(' ')), Action::Toggle);
            assert_eq!(input.key(key(KeyCode::Left)), Action::Prev);
            assert_eq!(input.key(key(KeyCode::Right)), Action::Next);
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
        assert_eq!(input.key(key(KeyCode::Esc)), Action::Back);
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
        let before_deadline = now + input.keymap.timeout() - Duration::from_millis(1);
        let deadline = now + input.keymap.timeout();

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
        assert_eq!(
            input.dispatch_at(ch('j'), before_deadline),
            [Action::First, Action::Move(1)]
        );
        assert_eq!(input.tick_at(deadline), Action::None);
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
