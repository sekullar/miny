//! Text of a message box while it is edited: caret, selection, undo and the editing keys.

use crate::model::{AppKey, KeyMods};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextEdit {
    pub text: String,
    /// UTF-8 byte offset of the caret.
    pub cursor: usize,
    /// Other end of the selection, if any.
    pub anchor: Option<usize>,
    /// Earlier texts with their carets, the newest last.
    pub history: Vec<(String, usize)>,
}

/// What an editing key did.
#[derive(Debug, PartialEq, Eq)]
pub struct Edited {
    pub redraw: bool,
    pub copy: Option<String>,
}

impl TextEdit {
    /// Handles a key that edits the text or moves the caret. `None` for every other key, among them
    /// Enter without a modifier, pasting, and keys that have nothing to act on in an empty box.
    pub fn key(&mut self, key: &AppKey, text: Option<&str>, mods: KeyMods) -> Option<Edited> {
        let printable = text.filter(|v| !v.is_empty() && !v.chars().any(char::is_control));
        let redraw = |redraw| Some(Edited { redraw, copy: None });
        // AltGr arrives as Ctrl+Alt (`@`, `{`, `\`, `€`, `|`).
        if let (true, true, Some(value)) = (mods.ctrl, mods.alt, printable) {
            self.insert(value);
            return redraw(true);
        }
        if let (AppKey::Char(c), true, false, false) = (key, mods.ctrl, mods.alt, mods.shift) {
            return match c.to_ascii_lowercase().as_str() {
                "a" => {
                    self.select_all();
                    redraw(true)
                }
                "u" => redraw(self.kill_line(false)),
                "k" => redraw(self.kill_line(true)),
                "w" => redraw(self.delete_prev_word()),
                "z" => redraw(self.undo()),
                "c" => Some(Edited { redraw: false, copy: Some(self.selected_text()?) }),
                "x" => Some(Edited { redraw: true, copy: Some(self.cut_selection()?) }),
                _ => None,
            };
        }
        let changed = match key {
            AppKey::Enter if (mods.ctrl || mods.shift) && !mods.alt => {
                self.insert("\n");
                true
            }
            AppKey::Backspace if mods.ctrl || mods.alt => self.delete_prev_word(),
            AppKey::Backspace => self.backspace(),
            AppKey::Delete if mods.ctrl || mods.alt => self.delete_next_word(),
            AppKey::Delete => self.delete_forward(),
            _ if mods.alt => return None,
            AppKey::Left => {
                self.move_left(mods.ctrl, mods.shift);
                true
            }
            AppKey::Right => {
                self.move_right(mods.ctrl, mods.shift);
                true
            }
            AppKey::Up | AppKey::Down if self.text.is_empty() => return None,
            AppKey::Up if mods.ctrl => {
                self.set_cursor(0, mods.shift);
                true
            }
            AppKey::Down if mods.ctrl => {
                self.set_cursor(usize::MAX, mods.shift);
                true
            }
            AppKey::Up | AppKey::Down => {
                self.move_vertical(*key == AppKey::Down, mods.shift);
                true
            }
            _ if mods.ctrl => return None,
            AppKey::Home => {
                self.move_line_home(mods.shift);
                true
            }
            AppKey::End => {
                self.move_line_end(mods.shift);
                true
            }
            AppKey::Space => {
                self.insert(" ");
                true
            }
            AppKey::Char(_) => {
                self.insert(printable?);
                true
            }
            _ => return None,
        };
        redraw(changed)
    }

    fn clamp_cursor(&mut self) {
        let len = self.text.len();
        let mut cur = self.cursor.min(len);
        while cur > 0 && !self.text.is_char_boundary(cur) {
            cur -= 1;
        }
        self.cursor = cur;
        if let Some(mut anchor) = self.anchor {
            anchor = anchor.min(len);
            while anchor > 0 && !self.text.is_char_boundary(anchor) {
                anchor -= 1;
            }
            self.anchor = (anchor != cur).then_some(anchor);
        }
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let len = self.text.len();
        let cur = self.cursor.min(len);
        let anchor = self.anchor?.min(len);
        if anchor == cur
            || !self.text.is_char_boundary(cur)
            || !self.text.is_char_boundary(anchor)
        {
            return None;
        }
        Some(if anchor < cur {
            (anchor, cur)
        } else {
            (cur, anchor)
        })
    }

    fn push_undo(&mut self) {
        const MAX_UNDO: usize = 64;
        if self.history.len() >= MAX_UNDO {
            self.history.remove(0);
        }
        self.history
            .push((self.text.clone(), self.cursor));
    }

    fn delete_selection_inner(&mut self) -> bool {
        let Some((start, end)) = self.selection_range() else {
            return false;
        };
        self.text.drain(start..end);
        self.cursor = start;
        self.anchor = None;
        true
    }

    pub fn insert(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        self.clamp_cursor();
        self.push_undo();
        let _ = self.delete_selection_inner();
        let pos = self.cursor;
        self.text.insert_str(pos, value);
        self.cursor = pos + value.len();
        self.anchor = None;
    }

    pub fn backspace(&mut self) -> bool {
        self.clamp_cursor();
        if self.selection_range().is_some() {
            self.push_undo();
            return self.delete_selection_inner();
        }
        if self.cursor == 0 {
            return false;
        }
        let Some((prev, _)) = self.text[..self.cursor]
            .char_indices()
            .next_back()
        else {
            return false;
        };
        self.push_undo();
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.anchor = None;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        self.clamp_cursor();
        if self.selection_range().is_some() {
            self.push_undo();
            return self.delete_selection_inner();
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let Some(ch) = self.text[self.cursor..].chars().next() else {
            return false;
        };
        let end = self.cursor + ch.len_utf8();
        self.push_undo();
        self.text.drain(self.cursor..end);
        self.anchor = None;
        true
    }

    pub fn delete_prev_word(&mut self) -> bool {
        self.clamp_cursor();
        if self.selection_range().is_some() {
            self.push_undo();
            return self.delete_selection_inner();
        }
        if self.cursor == 0 {
            return false;
        }
        let start = prev_word_boundary(&self.text, self.cursor);
        if start >= self.cursor {
            return false;
        }
        self.push_undo();
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.anchor = None;
        true
    }

    pub fn delete_next_word(&mut self) -> bool {
        self.clamp_cursor();
        if self.selection_range().is_some() {
            self.push_undo();
            return self.delete_selection_inner();
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let end = next_word_boundary(&self.text, self.cursor);
        if end <= self.cursor {
            return false;
        }
        self.push_undo();
        self.text.drain(self.cursor..end);
        self.anchor = None;
        true
    }

    pub fn move_left(&mut self, by_word: bool, extend_selection: bool) {
        self.clamp_cursor();
        if !extend_selection {
            if let Some((start, _)) = self.selection_range()
                && !by_word
            {
                self.cursor = start;
                self.anchor = None;
                return;
            }
            self.anchor = None;
        } else if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = if by_word {
            prev_word_boundary(&self.text, self.cursor)
        } else {
            self.text[..self.cursor]
                .char_indices()
                .next_back()
                .map_or(0, |(idx, _)| idx)
        };
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    pub fn move_right(&mut self, by_word: bool, extend_selection: bool) {
        self.clamp_cursor();
        if !extend_selection {
            if let Some((_, end)) = self.selection_range()
                && !by_word
            {
                self.cursor = end;
                self.anchor = None;
                return;
            }
            self.anchor = None;
        } else if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = if by_word {
            next_word_boundary(&self.text, self.cursor)
        } else {
            self.text[self.cursor..]
                .chars()
                .next()
                .map_or(self.text.len(), |c| {
                    self.cursor + c.len_utf8()
                })
        };
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    pub fn move_line_home(&mut self, extend_selection: bool) {
        self.clamp_cursor();
        if extend_selection {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        let line_start = self.text[..self.cursor]
            .rfind('\n')
            .map_or(0, |idx| idx + 1);
        self.cursor = line_start;
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    pub fn move_line_end(&mut self, extend_selection: bool) {
        self.clamp_cursor();
        if extend_selection {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        let line_end = self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |rel| self.cursor + rel);
        self.cursor = line_end;
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    /// Move the caret to `target`, optionally extending the selection.
    pub fn set_cursor(&mut self, target: usize, extend_selection: bool) {
        self.clamp_cursor();
        if extend_selection {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = target.min(self.text.len());
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    /// Up / Down between the composer's logical (newline separated) lines, keeping the column.
    /// On the first line Up goes to the very start, on the last line Down goes to the very end.
    pub fn move_vertical(&mut self, down: bool, extend_selection: bool) {
        self.clamp_cursor();
        let text = &self.text;
        let line_start = text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
        let col = text[line_start..self.cursor].chars().count();
        let target = if down {
            match text[self.cursor..].find('\n') {
                None => text.len(),
                Some(rel) => {
                    let next_start = self.cursor + rel + 1;
                    let next_end = text[next_start..].find('\n').map_or(text.len(), |r| next_start + r);
                    text[next_start..next_end]
                        .char_indices()
                        .nth(col)
                        .map_or(next_end, |(i, _)| next_start + i)
                }
            }
        } else if line_start == 0 {
            0
        } else {
            let prev_end = line_start - 1;
            let prev_start = text[..prev_end].rfind('\n').map_or(0, |i| i + 1);
            text[prev_start..prev_end]
                .char_indices()
                .nth(col)
                .map_or(prev_end, |(i, _)| prev_start + i)
        };
        self.set_cursor(target, extend_selection);
    }

    /// Ctrl+U / Ctrl+K: delete from the caret back to the line start / forward to the line end.
    pub fn kill_line(&mut self, to_end: bool) -> bool {
        self.clamp_cursor();
        if self.selection_range().is_some() {
            return self.backspace();
        }
        let text = &self.text;
        let (start, end) = if to_end {
            let line_end = text[self.cursor..]
                .find('\n')
                .map_or(text.len(), |rel| self.cursor + rel);
            // At the end of a line Ctrl+K joins with the next line.
            (self.cursor, if line_end == self.cursor { (line_end + 1).min(text.len()) } else { line_end })
        } else {
            (text[..self.cursor].rfind('\n').map_or(0, |i| i + 1), self.cursor)
        };
        if start >= end {
            return false;
        }
        self.push_undo();
        self.text.drain(start..end);
        self.cursor = start;
        self.anchor = None;
        true
    }

    pub fn select_all(&mut self) {
        if self.text.is_empty() {
            self.cursor = 0;
            self.anchor = None;
        } else {
            self.anchor = Some(0);
            self.cursor = self.text.len();
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev_text, prev_cursor)) = self.history.pop() else {
            return false;
        };
        self.text = prev_text;
        self.cursor = prev_cursor;
        self.anchor = None;
        self.clamp_cursor();
        true
    }

    pub fn selected_text(&self) -> Option<String> {
        self.selection_range()
            .map(|(start, end)| self.text[start..end].to_owned())
    }

    pub fn cut_selection(&mut self) -> Option<String> {
        self.clamp_cursor();
        let selected = self.selected_text()?;
        self.push_undo();
        let _ = self.delete_selection_inner();
        Some(selected)
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn prev_word_boundary(s: &str, pos: usize) -> usize {
    let mut pos = pos.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    if pos == 0 {
        return 0;
    }
    let chars: Vec<(usize, char)> = s[..pos].char_indices().collect();
    let mut idx = chars.len();
    // If right after a newline, stop immediately before that newline so a single Ctrl+Backspace
    // joins lines cleanly instead of eating the previous line's last word too.
    if idx > 0 && chars[idx - 1].1 == '\n' {
        return chars[idx - 1].0;
    }
    // 1. Skip trailing horizontal whitespace (spaces / tabs).
    while idx > 0 && matches!(chars[idx - 1].1, ' ' | '\t') {
        idx -= 1;
    }
    if idx == 0 {
        return 0;
    }
    if chars[idx - 1].1 == '\n' {
        return chars[idx].0;
    }
    // 2. Skip one contiguous run of either word chars (Unicode alphanumeric / '_') or punctuation.
    if is_word_char(chars[idx - 1].1) {
        while idx > 0 && is_word_char(chars[idx - 1].1) {
            idx -= 1;
        }
    } else {
        while idx > 0 && !is_word_char(chars[idx - 1].1) && !chars[idx - 1].1.is_whitespace() {
            idx -= 1;
        }
    }
    chars.get(idx).map_or(pos, |&(byte_idx, _)| byte_idx)
}

fn next_word_boundary(s: &str, pos: usize) -> usize {
    let mut pos = pos.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    if pos >= s.len() {
        return s.len();
    }
    let chars: Vec<(usize, char)> = s[pos..].char_indices().collect();
    let mut idx = 0usize;
    if chars[idx].1 == '\n' {
        return pos + chars[idx].1.len_utf8();
    }
    while idx < chars.len() && matches!(chars[idx].1, ' ' | '\t') {
        idx += 1;
    }
    if idx >= chars.len() {
        return s.len();
    }
    if chars[idx].1 == '\n' {
        return pos + chars[idx].0;
    }
    if is_word_char(chars[idx].1) {
        while idx < chars.len() && is_word_char(chars[idx].1) {
            idx += 1;
        }
    } else {
        while idx < chars.len() && !is_word_char(chars[idx].1) && !chars[idx].1.is_whitespace() {
            idx += 1;
        }
    }
    chars
        .get(idx)
        .map_or(s.len(), |&(rel_byte, _)| pos + rel_byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: KeyMods = KeyMods { ctrl: false, shift: false, alt: false };
    const CTRL: KeyMods = KeyMods { ctrl: true, ..PLAIN };
    const SHIFT: KeyMods = KeyMods { shift: true, ..PLAIN };

    fn ch(c: &str) -> AppKey {
        AppKey::Char(c.to_owned())
    }

    #[test]
    fn keys_edit_the_text_and_leave_the_rest_to_the_caller() {
        for key in [AppKey::Up, AppKey::Down] {
            assert!(TextEdit::default().key(&key, None, KeyMods::default()).is_none(), "an agent's menu may want it");
        }
        let mut e = TextEdit::default();
        let changed = Some(Edited { redraw: true, copy: None });
        for c in ["ş", "u"] {
            assert_eq!(e.key(&ch(c), Some(c), PLAIN), changed);
        }
        assert_eq!(e.key(&ch("q"), Some("@"), KeyMods { alt: true, ..CTRL }), changed);
        assert_eq!(e.key(&AppKey::Enter, None, SHIFT), changed);
        assert_eq!((e.text.as_str(), e.cursor), ("şu@\n", 5));
        e.key(&AppKey::Left, None, KeyMods { shift: true, ..CTRL });
        assert!(e.selection_range().is_some());
        e.key(&ch("a"), Some("\u{1}"), CTRL);
        assert_eq!(e.key(&ch("c"), None, CTRL), Some(Edited { redraw: false, copy: Some("şu@\n".to_owned()) }));
        e.key(&ch("x"), None, CTRL);
        assert_eq!(e.text, "");
        e.key(&ch("z"), None, CTRL);
        assert_eq!(e.text, "şu@\n");

        e = TextEdit::default();
        for (key, mods) in [
            (AppKey::Enter, PLAIN),
            (AppKey::Escape, PLAIN),
            (AppKey::Tab, PLAIN),
            (AppKey::PageUp, PLAIN),
            (AppKey::Home, CTRL),
            (AppKey::Up, PLAIN),
            (ch("v"), CTRL),
            (ch("c"), CTRL),
        ] {
            assert_eq!(e.key(&key, None, mods), None, "{key:?}");
        }
        assert_eq!(e, TextEdit::default());
    }
}
