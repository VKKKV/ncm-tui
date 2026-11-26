use std::{path::Path, time::Duration};

use crossterm::event::{KeyCode as Code, KeyModifiers as Mods};

use crate::vim_config::VimConfig;

pub(crate) type Key = (Code, Mods);
pub(crate) type KeySeq = Vec<Key>;
pub(crate) const MAX_KEYS: usize = 8;
pub(crate) const DEFAULT_TIMEOUT_MS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BindingAction {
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
    Search,
    Command,
    Music,
    Toggle,
    Next,
    Prev,
    AdjustVolume(i32),
    AdjustSeek(i32),
    Add,
    ConfirmClear,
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

impl BindingAction {
    fn label(self) -> String {
        use BindingAction::*;
        match self {
            Quit => "quit",
            Tab(5) => "help",
            Tab(n) => return format!("tab {}", n + 1),
            Cycle(n) if n > 0 => "tab next",
            Cycle(_) => "tab previous",
            FocusRail => "focus rail",
            FocusMain => "focus main",
            Move(n) if n > 0 => "move down",
            Move(_) => "move up",
            First => "first row",
            Last => "last row",
            HalfPage(n) if n > 0 => "half page down",
            HalfPage(_) => "half page up",
            Search => "search",
            Command => "command line",
            Music => "music controls",
            Album => "open selected album",
            Like => "like selected song",
            Favorite => "favorite open album",
            Back => "back from album",
            Current => "jump to playing row",
            NextMatch => "next match",
            PrevMatch => "previous match",
            Remove => "remove queue item",
            ShiftQueue(n) if n > 0 => "move queue item down",
            ShiftQueue(_) => "move queue item up",
            _ => return format!("{self:?}"),
        }
        .into()
    }
}

pub(crate) fn normalize(code: Code, mut mods: Mods) -> Key {
    let code = match code {
        Code::BackTab | Code::Tab if code == Code::BackTab || mods.contains(Mods::SHIFT) => {
            mods.remove(Mods::SHIFT);
            Code::BackTab
        }
        Code::Char(c) if c.is_ascii_uppercase() => {
            mods.insert(Mods::SHIFT);
            Code::Char(c.to_ascii_lowercase())
        }
        Code::Char(c) if !c.is_alphabetic() => {
            mods.remove(Mods::SHIFT);
            Code::Char(c)
        }
        _ => code,
    };
    (code, mods)
}

fn angle_key(mut name: &str) -> Option<Key> {
    let mut mods = Mods::NONE;
    while name.len() > 1
        && let Some((modifier, rest)) = name.split_once('-')
    {
        mods.insert(match modifier.to_ascii_lowercase().as_str() {
            "c" | "ctrl" => Mods::CONTROL,
            "s" | "shift" => Mods::SHIFT,
            "a" | "m" | "alt" => Mods::ALT,
            _ => return None,
        });
        name = rest;
    }
    let code = match name.to_ascii_lowercase().as_str() {
        "cr" | "enter" | "return" => Code::Enter,
        "esc" | "escape" => Code::Esc,
        "tab" => Code::Tab,
        "space" => Code::Char(' '),
        "lt" => Code::Char('<'),
        "bslash" => Code::Char('\\'),
        "bar" => Code::Char('|'),
        "up" => Code::Up,
        "down" => Code::Down,
        "left" => Code::Left,
        "right" => Code::Right,
        "home" => Code::Home,
        "end" => Code::End,
        "pageup" => Code::PageUp,
        "pagedown" => Code::PageDown,
        "bs" | "backspace" => Code::Backspace,
        "del" | "delete" => Code::Delete,
        "ins" | "insert" => Code::Insert,
        token if token.len() > 1 && token.starts_with('f') => Code::F(
            token[1..]
                .parse::<u8>()
                .ok()
                .filter(|n| (1..=24).contains(n))?,
        ),
        _ if !mods.is_empty() => {
            let mut chars = name.chars();
            let c = chars.next().filter(|c| !c.is_control())?;
            if chars.next().is_some() {
                return None;
            }
            // In modifier notation the letter name is case-insensitive. Shift is explicit.
            Code::Char(c.to_ascii_lowercase())
        }
        _ => return None,
    };
    Some(normalize(code, mods))
}

pub(crate) fn parse_keys(mut text: &str, leader: &[Key], localleader: &[Key]) -> Option<KeySeq> {
    let mut keys = Vec::new();
    while !text.is_empty() {
        if let Some(rest) = text.strip_prefix('<') {
            let (name, tail) = rest.split_once('>')?;
            text = tail;
            if name.eq_ignore_ascii_case("leader") {
                keys.extend_from_slice(leader);
            } else if name.eq_ignore_ascii_case("localleader") {
                keys.extend_from_slice(localleader);
            } else {
                keys.push(angle_key(name)?);
            }
        } else {
            let ch = text.chars().next().filter(|ch| !ch.is_control())?;
            text = &text[ch.len_utf8()..];
            keys.push(normalize(Code::Char(ch), Mods::NONE));
        }
        if keys.len() > MAX_KEYS {
            return None;
        }
    }
    (!keys.is_empty()).then_some(keys)
}

pub(crate) fn vim_action(rhs: &str) -> Option<BindingAction> {
    use BindingAction::*;
    let rhs = rhs.trim();
    if rhs == ":" {
        return Some(Command);
    }
    let lower = rhs.to_ascii_lowercase();
    let (rhs, ex) = if lower.starts_with("<cmd>") {
        (&rhs[5..], true)
    } else if let Some(command) = rhs.strip_prefix(':') {
        (command, true)
    } else {
        (rhs, false)
    };
    let rhs = if rhs.to_ascii_lowercase().ends_with("<cr>") {
        &rhs[..rhs.len() - 4]
    } else {
        rhs
    }
    .trim();
    let tab = |digits: &str| {
        (digits.len() == 1 && digits.as_bytes()[0].is_ascii_digit())
            .then(|| usize::from(digits.as_bytes()[0] - b'0'))
            .filter(|n| (1..=5).contains(n))
            .map(|n| Tab(n - 1))
    };
    if ex {
        let parts: Vec<_> = rhs.split_ascii_whitespace().collect();
        return match parts.as_slice() {
            ["tabnext" | "tabn"] => Some(Cycle(1)),
            ["tabprevious" | "tabp" | "tabprev"] => Some(Cycle(-1)),
            ["tabnext" | "tabn", n] => tab(n),
            ["wincmd", "h"] => Some(FocusRail),
            ["wincmd", "l"] => Some(FocusMain),
            ["q" | "quit" | "qa" | "qall"] => Some(Quit),
            _ => None,
        };
    }
    match rhs {
        rhs if rhs
            .strip_suffix('h')
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<c-w>")) =>
        {
            return Some(FocusRail);
        }
        rhs if rhs
            .strip_suffix('l')
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<c-w>")) =>
        {
            return Some(FocusMain);
        }
        "gt" => return Some(Cycle(1)),
        "gT" => return Some(Cycle(-1)),
        "/" => return Some(Search),
        "?" => return Some(Tab(5)),
        _ => {}
    }
    if let Some(n) = rhs.strip_suffix("gt") {
        return tab(n);
    }
    let rhs = ["zz", "zv", "z."]
        .iter()
        .find_map(|suffix| rhs.strip_suffix(suffix))
        .unwrap_or(rhs);
    match rhs {
        "j" | "gj" => Some(Move(1)),
        "k" | "gk" => Some(Move(-1)),
        "gg" => Some(First),
        "G" => Some(Last),
        rhs if rhs.eq_ignore_ascii_case("<down>") => Some(Move(1)),
        rhs if rhs.eq_ignore_ascii_case("<up>") => Some(Move(-1)),
        rhs if rhs.eq_ignore_ascii_case("<c-d>") => Some(HalfPage(1)),
        rhs if rhs.eq_ignore_ascii_case("<c-u>") => Some(HalfPage(-1)),
        _ => None,
    }
}

#[derive(Debug)]
pub(crate) struct KeymapHelp {
    pub(crate) sources: Vec<String>,
    pub(crate) timeout_ms: u64,
    pub(crate) bindings: Vec<(String, String)>,
    pub(crate) warnings: usize,
    pub(crate) ignored: usize,
}

impl Default for KeymapHelp {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            bindings: Vec::new(),
            warnings: 0,
            ignored: 0,
        }
    }
}

pub(crate) struct Keymap {
    bindings: Vec<(KeySeq, BindingAction)>,
    pub(crate) help: KeymapHelp,
}

impl Keymap {
    pub(crate) fn new(config: VimConfig, home: Option<&Path>) -> Self {
        let mut map = Self::default();
        map.help.timeout_ms = config.timeout_ms;
        map.help.warnings = config.warnings;
        map.help.ignored = config.ignored;
        map.help.sources = config
            .sources
            .iter()
            .map(
                |path| match home.and_then(|home| path.strip_prefix(home).ok()) {
                    Some(relative) => format!("~/{}", relative.display()),
                    None => path.display().to_string(),
                },
            )
            .collect();
        for (sequence, action) in config.bindings {
            map.help
                .bindings
                .push((action.label(), display_sequence(&sequence)));
            if let Some((_, old_action)) = map.bindings.iter_mut().find(|(lhs, _)| lhs == &sequence)
            {
                *old_action = action;
            } else {
                map.bindings.push((sequence, action));
            }
        }
        map.help
            .bindings
            .sort_unstable_by(|(_, a), (_, b)| a.cmp(b));
        map
    }

    pub(crate) fn timeout(&self) -> Duration {
        Duration::from_millis(self.help.timeout_ms)
    }

    pub(crate) fn lookup(&self, sequence: &[Key]) -> (Option<BindingAction>, bool) {
        let mut exact = None;
        let mut prefix = false;
        for (lhs, action) in &self.bindings {
            if lhs == sequence {
                exact = Some(*action);
            } else if lhs.starts_with(sequence) {
                prefix = true;
            }
            if exact.is_some() && prefix {
                break;
            }
        }
        (exact, prefix)
    }
}

impl Default for Keymap {
    fn default() -> Self {
        use BindingAction::*;
        let bindings = [
            ("gt", Cycle(1)),
            ("gT", Cycle(-1)),
            ("<Tab>", Cycle(1)),
            ("<S-Tab>", Cycle(-1)),
            ("1", Tab(0)),
            ("2", Tab(1)),
            ("3", Tab(2)),
            ("4", Tab(3)),
            ("5", Tab(4)),
            ("j", Move(1)),
            ("<Down>", Move(1)),
            ("k", Move(-1)),
            ("<Up>", Move(-1)),
            ("h", FocusRail),
            ("l", FocusMain),
            ("gg", First),
            ("g.", Current),
            ("G", Last),
            ("n", NextMatch),
            ("N", PrevMatch),
            ("D", Remove),
            ("J", ShiftQueue(1)),
            ("K", ShiftQueue(-1)),
            ("<C-u>", HalfPage(-1)),
            ("<C-d>", HalfPage(1)),
            ("<CR>", Enter),
            ("/", Search),
            (":", Command),
            (" ", Toggle),
            ("[", Prev),
            ("]", Next),
            ("+", AdjustVolume(5)),
            ("-", AdjustVolume(-5)),
            ("<Left>", AdjustSeek(-5)),
            ("<Right>", AdjustSeek(5)),
            ("i", Music),
            ("a", Music),
            ("<C-a>", Add),
            ("x", ConfirmClear),
            ("r", Refresh),
            ("u", Favorites),
            ("d", Daily),
            ("A", Album),
            ("f", Like),
            ("F", Favorite),
            ("<Esc>", Back),
            ("q", Quit),
            ("<C-c>", Quit),
            ("?", Tab(5)),
        ]
        .into_iter()
        .map(|(lhs, action)| {
            (
                parse_keys(lhs, &[], &[]).expect("valid default key notation"),
                action,
            )
        })
        .collect();
        Self {
            bindings,
            help: KeymapHelp::default(),
        }
    }
}

pub(crate) fn display_sequence(sequence: &[Key]) -> String {
    sequence
        .iter()
        .map(|&(code, mods)| {
            let mut name = String::new();
            for (flag, label) in [(Mods::CONTROL, "ctrl-"), (Mods::ALT, "alt-")] {
                if mods.contains(flag) {
                    name.push_str(label);
                }
            }
            match code {
                Code::Char(c) if c != ' ' && mods == Mods::SHIFT => {
                    name.push(c.to_ascii_uppercase())
                }
                _ => {
                    if mods.contains(Mods::SHIFT) {
                        name.push_str("shift-");
                    }
                    match code {
                        Code::Char(' ') => name.push_str("space"),
                        Code::Char(c) => name.push(c),
                        Code::BackTab => name.push_str("shift-tab"),
                        Code::F(n) => name.push_str(&format!("f{n}")),
                        code => name.push_str(&format!("{code:?}").to_ascii_lowercase()),
                    }
                }
            }
            name
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notation_matches_terminal_keys() {
        for (notation, code, mods) in [
            ("G", Code::Char('G'), Mods::NONE),
            ("T", Code::Char('t'), Mods::SHIFT),
            ("?", Code::Char('?'), Mods::SHIFT),
            ("<C-d>", Code::Char('d'), Mods::CONTROL),
            ("<C-Up>", Code::Up, Mods::CONTROL),
            ("<S-Tab>", Code::BackTab, Mods::SHIFT),
            ("<CR>", Code::Enter, Mods::NONE),
            ("<Esc>", Code::Esc, Mods::NONE),
            ("<Space>", Code::Char(' '), Mods::NONE),
            ("<lt>", Code::Char('<'), Mods::SHIFT),
            ("<Bslash>", Code::Char('\\'), Mods::NONE),
            ("<Bar>", Code::Char('|'), Mods::SHIFT),
            ("<M-x>", Code::Char('x'), Mods::ALT),
            ("<S-x>", Code::Char('X'), Mods::NONE),
            ("<A-F5>", Code::F(5), Mods::ALT),
        ] {
            assert_eq!(
                parse_keys(notation, &[], &[]),
                Some(vec![normalize(code, mods)]),
                "{notation}"
            );
        }
        let leader = parse_keys("<Space>t", &[], &[]).unwrap();
        assert_eq!(
            parse_keys("<Leader>n", &leader, &[]),
            parse_keys(" tn", &[], &[])
        );
        assert_eq!(
            parse_keys("<LocalLeader>q", &[], &leader),
            parse_keys(" tq", &[], &[])
        );
        for bad in ["", "123456789", "<bad>", "<Leader", "<Plug>foo"] {
            assert!(parse_keys(bad, &leader, &[]).is_none(), "{bad}");
        }
    }

    #[test]
    fn rhs_allows_only_documented_actions() {
        use BindingAction::*;
        for (rhs, expected) in [
            ("<Cmd>q<CR>", Quit),
            (":tabn 3<cr>", Tab(2)),
            ("4gt", Tab(3)),
            ("gT", Cycle(-1)),
            (":tabprev", Cycle(-1)),
            ("gt", Cycle(1)),
            (":wincmd h", FocusRail),
            ("<C-w>l", FocusMain),
            ("gjzz", Move(1)),
            ("gkz.", Move(-1)),
            ("<Up>", Move(-1)),
            ("gg", First),
            ("G", Last),
            ("<C-d>zz", HalfPage(1)),
            ("<C-u>zv", HalfPage(-1)),
            ("/", Search),
            (":", Command),
            ("?", Tab(5)),
        ] {
            assert_eq!(vim_action(rhs), Some(expected), "{rhs}");
        }
        for rhs in [
            "q",
            "n",
            "N",
            "tabnext",
            ":q!",
            ":q | call Foo()",
            ":bp",
            ":resize -2",
            "<Plug>x",
            "fzz",
            "6gt",
            ":tabn +1",
            "<cmd>q<cr>j",
            "<C-w>H",
            "<C-w>hzz",
        ] {
            assert_eq!(vim_action(rhs), None, "{rhs}");
        }
    }
}
