//! Lobby chat (PC port addition): T opens a prompt, Enter sends its line to the server, which
//! relays it to the game's members, and every member's event log shows it as
//! `[name]: line`, wrapped into lines of at most 50 characters.

use crate::ui::extras::TextInput;
use skate2_net::protocol::{CHAT_CHARACTERS, chat_character, valid_chat};

/// The widest line the event log shows a chat line in.
pub const LINE_CHARACTERS: usize = 50;

/// The open chat prompt: the line typed so far, the cursor's place in it (a byte offset), and
/// whether Ctrl+A selected the whole line (a key typed then replaces it, Backspace or Delete
/// clears it, Esc only lets it go, and an arrow, Home or End puts the cursor at that end of it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatPrompt {
    pub text: String,
    pub cursor: usize,
    pub selected: bool,
}

/// What a key did to the prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatOutcome {
    Open,
    Closed,
    /// Enter on a line worth sending: the line, trimmed.
    Send(String),
}

impl ChatPrompt {
    /// A key: the characters a chat line may hold up to the line's limit, editing, Enter and Esc,
    /// and Ctrl+A's selection of the whole line.
    pub fn input(&mut self, input: TextInput) -> ChatOutcome {
        if self.selected {
            self.selected = false;
            match input {
                TextInput::Insert(ref typed) if typed.chars().any(chat_character) => {
                    self.text.clear();
                    self.cursor = 0;
                }
                TextInput::Insert(_) => {
                    self.selected = true;
                    return ChatOutcome::Open;
                }
                TextInput::Backspace | TextInput::Delete => {
                    self.text.clear();
                    self.cursor = 0;
                    return ChatOutcome::Open;
                }
                TextInput::Cancel => return ChatOutcome::Open,
                TextInput::Left | TextInput::Home => {
                    self.cursor = 0;
                    return ChatOutcome::Open;
                }
                TextInput::Right | TextInput::End => {
                    self.cursor = self.text.len();
                    return ChatOutcome::Open;
                }
                TextInput::SelectAll => {
                    self.selected = true;
                    return ChatOutcome::Open;
                }
                TextInput::Accept => {}
            }
        }
        match input {
            TextInput::SelectAll => self.selected = !self.text.is_empty(),
            TextInput::Insert(typed) => {
                let room = CHAT_CHARACTERS.saturating_sub(self.text.chars().count());
                for character in typed.chars().filter(|&character| chat_character(character)).take(room) {
                    self.text.insert(self.cursor, character);
                    self.cursor += character.len_utf8();
                }
            }
            TextInput::Backspace if self.cursor > 0 => {
                self.cursor = self.before_cursor();
                self.text.remove(self.cursor);
            }
            TextInput::Delete if self.cursor < self.text.len() => {
                self.text.remove(self.cursor);
            }
            TextInput::Left => self.cursor = self.before_cursor(),
            TextInput::Right => self.cursor += self.text[self.cursor..].chars().next().map_or(0, char::len_utf8),
            TextInput::Home => self.cursor = 0,
            TextInput::End => self.cursor = self.text.len(),
            TextInput::Accept => {
                let line = self.text.trim();
                return if valid_chat(line) { ChatOutcome::Send(line.to_owned()) } else { ChatOutcome::Closed };
            }
            TextInput::Cancel => return ChatOutcome::Closed,
            TextInput::Backspace | TextInput::Delete => {}
        }
        ChatOutcome::Open
    }

    /// Where the character before the cursor starts.
    fn before_cursor(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(start, _)| start)
    }
}

/// A word's first `count` characters and the rest of it.
fn split_characters(word: &str, count: usize) -> (&str, &str) {
    word.split_at(word.char_indices().nth(count).map_or(word.len(), |(start, _)| start))
}

/// The event log's lines for a member's chat line: `[name]: line`, broken at spaces into lines of
/// at most [`LINE_CHARACTERS`] characters; a word wider than a line fills the line it starts on and
/// goes on in the next.
#[must_use]
pub fn lines(name: &str, text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for mut word in format!("[{name}]: {text}").split(' ').filter(|word| !word.is_empty()) {
        let gap = usize::from(!current.is_empty());
        let append = |current: &mut String, part: &str| {
            if gap == 1 {
                current.push(' ');
            }
            current.push_str(part);
        };
        let used = current.chars().count() + gap;
        if used + word.chars().count() <= LINE_CHARACTERS {
            append(&mut current, word);
            continue;
        }
        if word.chars().count() > LINE_CHARACTERS {
            let (head, rest) = split_characters(word, LINE_CHARACTERS.saturating_sub(used));
            if !head.is_empty() {
                append(&mut current, head);
                word = rest;
            }
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }
        while word.chars().count() > LINE_CHARACTERS {
            let (head, rest) = split_characters(word, LINE_CHARACTERS);
            lines.push(head.to_owned());
            word = rest;
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Prints a member's chat line in the console window, a quiet launch's too. A console with text
/// selected holds its writers, so a thread of its own writes, and a line that cannot be written is
/// let go.
pub fn print_to_console(name: &str, text: &str) {
    use std::io::Write;
    static CONSOLE: std::sync::OnceLock<std::sync::mpsc::Sender<String>> = std::sync::OnceLock::new();
    let console = CONSOLE.get_or_init(|| {
        let (sender, lines) = std::sync::mpsc::channel::<String>();
        let writer = move || {
            for line in lines {
                let _ = writeln!(std::io::stdout(), "{line}");
            }
        };
        let _ = std::thread::Builder::new().name("chat console".to_owned()).spawn(writer);
        sender
    });
    let _ = console.send(format!("[{name}]: {text}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> ChatPrompt {
        let mut prompt = ChatPrompt::default();
        prompt.input(TextInput::Insert(text.to_owned()));
        prompt
    }

    #[test]
    fn the_prompt_takes_what_a_line_may_hold_up_to_the_limit_and_sends_it_trimmed() {
        let mut prompt = typed("  hey\tthere\u{e5}!  ");
        assert_eq!(prompt.text, "  heythere!  ");
        assert_eq!(prompt.input(TextInput::Accept), ChatOutcome::Send("heythere!".into()));
        let mut prompt = typed(&"a".repeat(CHAT_CHARACTERS + 20));
        assert_eq!(prompt.text.len(), CHAT_CHARACTERS);
        prompt.input(TextInput::Home);
        prompt.input(TextInput::Delete);
        prompt.input(TextInput::Insert("bc".into()));
        assert!(prompt.text.starts_with('b') && prompt.text.len() == CHAT_CHARACTERS);
        assert_eq!(typed("   ").input(TextInput::Accept), ChatOutcome::Closed);
        assert_eq!(typed("hi").input(TextInput::Cancel), ChatOutcome::Closed);
    }

    #[test]
    fn the_cursor_moves_and_deletes_by_whole_letters() {
        let mut prompt = typed("y\u{f6}t\u{e4}");
        prompt.input(TextInput::Backspace);
        assert_eq!(prompt.text, "y\u{f6}t");
        prompt.input(TextInput::Left);
        prompt.input(TextInput::Left);
        assert_eq!(prompt.cursor, 1);
        prompt.input(TextInput::Insert("\u{e4}".into()));
        assert_eq!(prompt.text, "y\u{e4}\u{f6}t");
        prompt.input(TextInput::Delete);
        prompt.input(TextInput::Right);
        prompt.input(TextInput::Right);
        assert_eq!((prompt.text.as_str(), prompt.cursor), ("y\u{e4}t", 4));
        let full = typed(&"\u{e4}".repeat(CHAT_CHARACTERS + 20));
        assert_eq!(full.text.chars().count(), CHAT_CHARACTERS);
        assert_eq!(full.cursor, full.text.len());
    }

    #[test]
    fn ctrl_a_selects_the_line_for_the_next_key_to_replace_or_clear() {
        let mut prompt = typed("hello there");
        prompt.input(TextInput::SelectAll);
        assert!(prompt.selected);
        assert_eq!(prompt.input(TextInput::Insert("x".into())), ChatOutcome::Open);
        assert_eq!((prompt.text.as_str(), prompt.cursor, prompt.selected), ("x", 1, false), "a key replaces the line");
        prompt.input(TextInput::SelectAll);
        prompt.input(TextInput::Backspace);
        assert_eq!((prompt.text.as_str(), prompt.cursor, prompt.selected), ("", 0, false), "Backspace clears it");
        let mut prompt = typed("keep me");
        prompt.input(TextInput::SelectAll);
        assert_eq!(prompt.input(TextInput::Cancel), ChatOutcome::Open, "Esc lets the selection go and keeps the prompt");
        assert_eq!((prompt.text.as_str(), prompt.selected), ("keep me", false));
        assert_eq!(prompt.input(TextInput::Cancel), ChatOutcome::Closed);
        let mut prompt = typed("abc");
        prompt.input(TextInput::SelectAll);
        prompt.input(TextInput::Left);
        assert_eq!((prompt.cursor, prompt.selected), (0, false));
        prompt.input(TextInput::SelectAll);
        prompt.input(TextInput::Delete);
        assert!(prompt.text.is_empty());
        let mut prompt = typed("send me");
        prompt.input(TextInput::SelectAll);
        assert_eq!(prompt.input(TextInput::Accept), ChatOutcome::Send("send me".into()), "Enter sends the selected line");
        let mut empty = ChatPrompt::default();
        empty.input(TextInput::SelectAll);
        assert!(!empty.selected, "nothing to select");
        let mut prompt = typed("x");
        prompt.input(TextInput::SelectAll);
        prompt.input(TextInput::Insert("\u{e5}".into()));
        assert_eq!((prompt.text.as_str(), prompt.selected), ("x", true), "a key the line cannot take replaces nothing");
    }

    #[test]
    fn a_name_of_any_letters_wraps_between_them() {
        for name in ["\u{e9}".repeat(120), "\u{1f6f9}".repeat(51), format!("a{}", "\u{4e2d}".repeat(70))] {
            let wrapped = lines(&name, "hey \u{e4}\u{f6}");
            assert!(wrapped.iter().all(|line| line.chars().count() <= LINE_CHARACTERS));
            assert_eq!(wrapped.concat().replace(' ', ""), format!("[{name}]:hey\u{e4}\u{f6}"));
        }
    }

    #[test]
    fn a_chat_line_wraps_at_fifty_characters_behind_its_name() {
        assert_eq!(lines("Rob", "hi all"), ["[Rob]: hi all"]);
        let wrapped = lines("Rob", &"word ".repeat(40).trim_end().to_owned());
        assert!(wrapped.iter().all(|line| line.len() <= LINE_CHARACTERS));
        assert!(wrapped[0].starts_with("[Rob]: word word"));
        assert_eq!(wrapped.join(" "), format!("[Rob]: {}", "word ".repeat(40).trim_end()));
        let long = lines("Rob", &"x".repeat(120));
        assert_eq!(long, [format!("[Rob]: {}", "x".repeat(43)), "x".repeat(50), "x".repeat(27)]);
        let long = lines("Rob", &"\u{e4}".repeat(120));
        assert_eq!(long, [format!("[Rob]: {}", "\u{e4}".repeat(43)), "\u{e4}".repeat(50), "\u{e4}".repeat(27)]);
    }
}
