use std::collections::VecDeque;

/// Maximum complete command-line size accepted by the command text grammar.
pub const CONSOLE_EDITOR_REQUEST_MAX: usize =
    sentinel_plugin_abi::COMMAND_NAME_MAX + 1 + sentinel_plugin_abi::COMMAND_ARGS_MAX;
/// Maximum number of submitted requests retained for history navigation.
pub const CONSOLE_EDITOR_HISTORY_MAX: usize = 64;
/// Maximum number of Unicode scalar values exposed by one editor view.
pub const CONSOLE_EDITOR_WIDTH_MAX: usize = 256;

const DEFAULT_HISTORY_ENTRIES: usize = 32;
const DEFAULT_WIDTH: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleEditorLimits {
    /// Maximum UTF-8 bytes in the complete request line.
    pub request_bytes: usize,
    /// Maximum submitted lines retained for Up/Down navigation.
    pub history_entries: usize,
    /// Maximum Unicode scalar values in a rendered view.
    pub width: usize,
}

impl Default for ConsoleEditorLimits {
    fn default() -> Self {
        Self {
            request_bytes: CONSOLE_EDITOR_REQUEST_MAX,
            history_entries: DEFAULT_HISTORY_ENTRIES,
            width: DEFAULT_WIDTH,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsoleEditError {
    InvalidRequestLimit,
    InvalidHistoryLimit,
    InvalidWidth,
    RequestTooLong { max_bytes: usize },
    InvalidUtf8,
    InvalidControlCharacter,
    InvalidRequest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Draft {
    text: String,
    caret: usize,
}

#[derive(Clone, Debug)]
pub struct ConsoleEditor {
    limits: ConsoleEditorLimits,
    buffer: String,
    caret: usize,
    history: VecDeque<String>,
    history_cursor: Option<usize>,
    history_draft: Option<Draft>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleEditorView {
    /// Visible UTF-8 text, containing at most `width` Unicode scalar values.
    pub text: String,
    /// Byte offset in the full editor buffer where `text` starts.
    pub start_byte: usize,
    /// Caret column measured in Unicode scalar values from the view start.
    pub caret_column: usize,
    pub clipped_left: bool,
    pub clipped_right: bool,
}

impl Default for ConsoleEditor {
    fn default() -> Self {
        Self::with_limits(ConsoleEditorLimits::default())
            .expect("the built-in console editor limits are valid")
    }
}

impl ConsoleEditor {
    pub fn with_limits(limits: ConsoleEditorLimits) -> Result<Self, ConsoleEditError> {
        if limits.request_bytes == 0 || limits.request_bytes > CONSOLE_EDITOR_REQUEST_MAX {
            return Err(ConsoleEditError::InvalidRequestLimit);
        }
        if limits.history_entries > CONSOLE_EDITOR_HISTORY_MAX {
            return Err(ConsoleEditError::InvalidHistoryLimit);
        }
        if limits.width == 0 || limits.width > CONSOLE_EDITOR_WIDTH_MAX {
            return Err(ConsoleEditError::InvalidWidth);
        }
        Ok(Self {
            limits,
            buffer: String::new(),
            caret: 0,
            history: VecDeque::new(),
            history_cursor: None,
            history_draft: None,
        })
    }

    pub fn limits(&self) -> ConsoleEditorLimits {
        self.limits
    }

    /// Current line contents. Caret positions are byte offsets at UTF-8 boundaries.
    pub fn text(&self) -> &str {
        &self.buffer
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// Insert UTF-8 text at the caret. Oversized or disallowed input is rejected
    /// atomically; no prefix is silently truncated.
    pub fn insert(&mut self, text: &str) -> Result<(), ConsoleEditError> {
        self.insert_validated(text)
    }

    /// Validate bytes as UTF-8 and insert them at the caret.
    pub fn insert_bytes(&mut self, bytes: &[u8]) -> Result<(), ConsoleEditError> {
        if self.buffer.len().saturating_add(bytes.len()) > self.limits.request_bytes {
            return Err(ConsoleEditError::RequestTooLong {
                max_bytes: self.limits.request_bytes,
            });
        }
        let text = std::str::from_utf8(bytes).map_err(|_| ConsoleEditError::InvalidUtf8)?;
        self.insert_validated(text)
    }

    fn insert_validated(&mut self, text: &str) -> Result<(), ConsoleEditError> {
        if self.buffer.len().saturating_add(text.len()) > self.limits.request_bytes {
            return Err(ConsoleEditError::RequestTooLong {
                max_bytes: self.limits.request_bytes,
            });
        }
        if text.is_empty() {
            return Ok(());
        }

        let mut candidate = self.buffer.clone();
        candidate.insert_str(self.caret, text);
        validate_text_controls(&candidate)?;

        self.leave_history();
        self.buffer = candidate;
        self.caret += text.len();
        Ok(())
    }

    /// Move left by one Unicode scalar value.
    pub fn left(&mut self) -> bool {
        if self.caret == 0 {
            return false;
        }
        self.caret = self.buffer[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        true
    }

    /// Move right by one Unicode scalar value.
    pub fn right(&mut self) -> bool {
        let Some(ch) = self.buffer[self.caret..].chars().next() else {
            return false;
        };
        self.caret += ch.len_utf8();
        true
    }

    pub fn home(&mut self) -> bool {
        if self.caret == 0 {
            return false;
        }
        self.caret = 0;
        true
    }

    pub fn end(&mut self) -> bool {
        if self.caret == self.buffer.len() {
            return false;
        }
        self.caret = self.buffer.len();
        true
    }

    /// Delete the previous Unicode scalar value.
    pub fn backspace(&mut self) -> bool {
        if self.caret == 0 {
            return false;
        }
        let start = self.buffer[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        self.leave_history();
        self.buffer.replace_range(start..self.caret, "");
        self.caret = start;
        true
    }

    /// Delete the Unicode scalar value at the caret.
    pub fn delete(&mut self) -> bool {
        let Some(ch) = self.buffer[self.caret..].chars().next() else {
            return false;
        };
        let end = self.caret + ch.len_utf8();
        self.leave_history();
        self.buffer.replace_range(self.caret..end, "");
        true
    }

    /// Submit the current grammar-valid request. An invalid line remains in the
    /// editor for correction. Blank lines clear without producing a request.
    pub fn enter(&mut self) -> Result<Option<String>, ConsoleEditError> {
        if self.buffer.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
            self.reset_line();
            return Ok(None);
        }
        super::split_request(self.buffer.as_bytes())
            .map_err(|_| ConsoleEditError::InvalidRequest)?;

        let request = std::mem::take(&mut self.buffer);
        self.caret = 0;
        self.history_cursor = None;
        self.history_draft = None;
        if self.limits.history_entries > 0 {
            if self.history.len() == self.limits.history_entries {
                self.history.pop_front();
            }
            self.history.push_back(request.clone());
        }
        Ok(Some(request))
    }

    /// Recall an older submitted request, preserving the unsent draft on first use.
    pub fn history_up(&mut self) -> bool {
        let index = match self.history_cursor {
            Some(0) => return false,
            Some(index) => index - 1,
            None => {
                let Some(index) = self.history.len().checked_sub(1) else {
                    return false;
                };
                self.history_draft = Some(Draft {
                    text: self.buffer.clone(),
                    caret: self.caret,
                });
                index
            }
        };
        self.show_history(index);
        true
    }

    /// Move toward newer history and restore the unsent draft after the newest line.
    pub fn history_down(&mut self) -> bool {
        let Some(index) = self.history_cursor else {
            return false;
        };
        if index + 1 < self.history.len() {
            self.show_history(index + 1);
        } else {
            let draft = self.history_draft.take().unwrap_or(Draft {
                text: String::new(),
                caret: 0,
            });
            self.buffer = draft.text;
            self.caret = draft.caret;
            self.history_cursor = None;
        }
        true
    }

    fn show_history(&mut self, index: usize) {
        if let Some(line) = self.history.get(index) {
            self.buffer.clone_from(line);
            self.caret = self.buffer.len();
            self.history_cursor = Some(index);
        }
    }

    fn leave_history(&mut self) {
        self.history_cursor = None;
        self.history_draft = None;
    }

    fn reset_line(&mut self) {
        self.buffer.clear();
        self.caret = 0;
        self.history_cursor = None;
        self.history_draft = None;
    }

    /// Return a width-bounded view containing the caret position.
    pub fn view(&self) -> ConsoleEditorView {
        let char_count = self.buffer.chars().count();
        let caret_char = self.buffer[..self.caret].chars().count();
        let start_char = caret_char.saturating_sub(self.limits.width);
        let end_char = start_char.saturating_add(self.limits.width).min(char_count);
        let start_byte = self
            .buffer
            .char_indices()
            .nth(start_char)
            .map_or(self.buffer.len(), |(index, _)| index);
        let text = self
            .buffer
            .chars()
            .skip(start_char)
            .take(end_char - start_char)
            .collect();
        ConsoleEditorView {
            text,
            start_byte,
            caret_column: caret_char - start_char,
            clipped_left: start_char > 0,
            clipped_right: end_char < char_count,
        }
    }
}

fn validate_text_controls(text: &str) -> Result<(), ConsoleEditError> {
    let mut quoted = false;
    let mut escaped = false;
    for ch in text.chars() {
        if ch.is_control() && (ch != '\t' || quoted) {
            return Err(ConsoleEditError::InvalidControlCharacter);
        }
        if quoted && escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(request_bytes: usize, history_entries: usize, width: usize) -> ConsoleEditor {
        ConsoleEditor::with_limits(ConsoleEditorLimits {
            request_bytes,
            history_entries,
            width,
        })
        .unwrap()
    }

    fn submit(editor: &mut ConsoleEditor, text: &str) {
        editor.insert(text).unwrap();
        assert_eq!(editor.enter().unwrap().as_deref(), Some(text));
    }

    #[test]
    fn defaults_are_bounded_and_empty() {
        let editor = ConsoleEditor::default();
        assert_eq!(editor.text(), "");
        assert_eq!(editor.caret(), 0);
        assert_eq!(editor.history_len(), 0);
        assert_eq!(editor.limits().request_bytes, CONSOLE_EDITOR_REQUEST_MAX);
        assert!(editor.limits().history_entries <= CONSOLE_EDITOR_HISTORY_MAX);
        assert!((1..=CONSOLE_EDITOR_WIDTH_MAX).contains(&editor.limits().width));
    }

    #[test]
    fn invalid_limits_are_rejected() {
        let valid = ConsoleEditorLimits::default();
        for request_bytes in [0, CONSOLE_EDITOR_REQUEST_MAX + 1, usize::MAX] {
            assert!(matches!(
                ConsoleEditor::with_limits(ConsoleEditorLimits {
                    request_bytes,
                    ..valid
                }),
                Err(ConsoleEditError::InvalidRequestLimit)
            ));
        }
        for history_entries in [CONSOLE_EDITOR_HISTORY_MAX + 1, usize::MAX] {
            assert!(matches!(
                ConsoleEditor::with_limits(ConsoleEditorLimits {
                    history_entries,
                    ..valid
                }),
                Err(ConsoleEditError::InvalidHistoryLimit)
            ));
        }
        for width in [0, CONSOLE_EDITOR_WIDTH_MAX + 1, usize::MAX] {
            assert!(matches!(
                ConsoleEditor::with_limits(ConsoleEditorLimits { width, ..valid }),
                Err(ConsoleEditError::InvalidWidth)
            ));
        }
    }

    #[test]
    fn insert_places_text_at_caret() {
        let mut editor = editor(32, 2, 8);
        editor.insert("ac").unwrap();
        assert!(editor.left());
        editor.insert("b").unwrap();
        assert_eq!(editor.text(), "abc");
        assert_eq!(editor.caret(), 2);
        editor.insert("").unwrap();
        assert_eq!(editor.text(), "abc");
        assert_eq!(editor.caret(), 2);
    }

    #[test]
    fn insert_preserves_utf8_and_uses_byte_offsets() {
        let mut editor = editor(32, 2, 8);
        editor.insert("aé🦀").unwrap();
        assert_eq!(editor.caret(), 7);
        assert!(editor.left());
        editor.insert("界").unwrap();
        assert_eq!(editor.text(), "aé界🦀");
        assert_eq!(editor.caret(), 6);
        assert!(editor.text().is_char_boundary(editor.caret()));
    }

    #[test]
    fn oversized_insert_is_atomic() {
        let mut editor = editor(4, 2, 4);
        editor.insert("ab").unwrap();
        editor.left();
        assert_eq!(
            editor.insert("cde"),
            Err(ConsoleEditError::RequestTooLong { max_bytes: 4 })
        );
        assert_eq!(editor.text(), "ab");
        assert_eq!(editor.caret(), 1);
        editor.insert("cd").unwrap();
        assert_eq!(editor.text(), "acdb");
        assert_eq!(editor.enter().unwrap().as_deref(), Some("acdb"));
    }

    #[test]
    fn utf8_insert_limit_counts_bytes() {
        let mut editor = editor(5, 0, 2);
        editor.insert("é界").unwrap();
        assert_eq!(editor.text().len(), 5);
        assert_eq!(
            editor.insert("x"),
            Err(ConsoleEditError::RequestTooLong { max_bytes: 5 })
        );
        assert_eq!(editor.text(), "é界");
        assert_eq!(editor.caret(), 5);
    }

    #[test]
    fn invalid_utf8_bytes_are_rejected_without_change() {
        let mut editor = editor(16, 0, 4);
        editor.insert("ok").unwrap();
        assert_eq!(
            editor.insert_bytes(&[0xc3, 0x28]),
            Err(ConsoleEditError::InvalidUtf8)
        );
        assert_eq!(editor.text(), "ok");
        assert_eq!(editor.caret(), 2);
        editor.insert_bytes("é".as_bytes()).unwrap();
        assert_eq!(editor.text(), "oké");
    }

    #[test]
    fn text_controls_follow_the_request_grammar() {
        let mut outside_quote = editor(32, 0, 8);
        outside_quote.insert("ping\tvalue").unwrap();
        assert_eq!(outside_quote.text(), "ping\tvalue");
        let mut quoted_editor = ConsoleEditor::with_limits(ConsoleEditorLimits {
            request_bytes: 32,
            history_entries: 0,
            width: 8,
        })
        .unwrap();
        quoted_editor.insert("ping \"two words\"").unwrap();
        quoted_editor.home();
        for _ in 0..7 {
            quoted_editor.right();
        }
        let before = quoted_editor.text().to_owned();
        assert_eq!(
            quoted_editor.insert("\t"),
            Err(ConsoleEditError::InvalidControlCharacter)
        );
        assert_eq!(quoted_editor.text(), before);
        let mut input = editor(32, 0, 8);
        for control in ["\0", "\n", "\r", "\u{7f}", "\u{85}"] {
            assert_eq!(
                input.insert(control),
                Err(ConsoleEditError::InvalidControlCharacter)
            );
            assert_eq!(input.text(), "");
        }
    }

    #[test]
    fn oversized_byte_input_is_rejected_before_decoding() {
        let mut editor = editor(4, 0, 4);
        assert_eq!(
            editor.insert_bytes(&[0xff; 5]),
            Err(ConsoleEditError::RequestTooLong { max_bytes: 4 })
        );
        assert_eq!(editor.text(), "");
        assert_eq!(editor.caret(), 0);
    }

    #[test]
    fn left_and_right_move_by_unicode_scalar_and_stop_at_edges() {
        let mut editor = editor(16, 0, 4);
        assert!(!editor.left());
        assert!(!editor.right());
        editor.insert("aé🦀").unwrap();
        assert!(!editor.right());
        for caret in [3, 1, 0] {
            assert!(editor.left());
            assert_eq!(editor.caret(), caret);
        }
        assert!(!editor.left());
        for caret in [1, 3, 7] {
            assert!(editor.right());
            assert_eq!(editor.caret(), caret);
        }
        assert!(!editor.right());
    }

    #[test]
    fn home_and_end_move_to_boundaries() {
        let mut editor = editor(16, 0, 4);
        assert!(!editor.home());
        assert!(!editor.end());
        editor.insert("é界").unwrap();
        assert!(editor.home());
        assert_eq!(editor.caret(), 0);
        assert!(!editor.home());
        assert!(editor.end());
        assert_eq!(editor.caret(), 5);
        assert!(!editor.end());
    }

    #[test]
    fn backspace_removes_the_previous_scalar() {
        let mut editor = editor(16, 0, 4);
        assert!(!editor.backspace());
        editor.insert("aé🦀z").unwrap();
        editor.left();
        assert!(editor.backspace());
        assert_eq!(editor.text(), "aéz");
        assert_eq!(editor.caret(), 3);
        assert!(editor.backspace());
        assert_eq!(editor.text(), "az");
        assert_eq!(editor.caret(), 1);
        editor.home();
        assert!(!editor.backspace());
        assert_eq!(editor.text(), "az");
    }

    #[test]
    fn delete_removes_the_next_scalar() {
        let mut editor = editor(16, 0, 4);
        assert!(!editor.delete());
        editor.insert("aé🦀z").unwrap();
        assert!(!editor.delete());
        editor.home();
        editor.right();
        assert!(editor.delete());
        assert_eq!(editor.text(), "a🦀z");
        assert_eq!(editor.caret(), 1);
        assert!(editor.delete());
        assert_eq!(editor.text(), "az");
        assert_eq!(editor.caret(), 1);
        editor.end();
        assert!(!editor.delete());
    }

    #[test]
    fn enter_returns_owned_text_and_resets_editing() {
        let mut editor = editor(32, 2, 8);
        editor.insert("ping\té  ").unwrap();
        editor.home();
        let request = editor.enter().unwrap();
        assert_eq!(request.as_deref(), Some("ping\té  "));
        assert_eq!(request.as_ref().unwrap().as_bytes(), "ping\té  ".as_bytes());
        assert_eq!(editor.text(), "");
        assert_eq!(editor.caret(), 0);
        assert_eq!(editor.history_len(), 1);
        editor.insert("next").unwrap();
        assert_eq!(editor.text(), "next");
    }

    #[test]
    fn blank_enter_returns_no_request_and_clears_text() {
        let mut editor = editor(16, 2, 4);
        assert_eq!(editor.enter(), Ok(None));
        editor.insert(" \t  ").unwrap();
        editor.home();
        assert_eq!(editor.enter(), Ok(None));
        assert_eq!(editor.text(), "");
        assert_eq!(editor.caret(), 0);
        assert_eq!(editor.history_len(), 0);
    }

    #[test]
    fn enter_rejects_an_invalid_request_and_keeps_the_line() {
        let mut editor = editor(16, 2, 4);
        editor.insert(" ping").unwrap();
        assert_eq!(editor.enter(), Err(ConsoleEditError::InvalidRequest));
        assert_eq!(editor.text(), " ping");
        assert_eq!(editor.history_len(), 0);
    }

    #[test]
    fn history_navigation_restores_the_unsent_draft_and_caret() {
        let mut editor = editor(32, 3, 8);
        assert!(!editor.history_up());
        assert!(!editor.history_down());
        submit(&mut editor, "first");
        submit(&mut editor, "second");
        editor.insert("é draft").unwrap();
        editor.home();
        editor.right();
        assert_eq!(editor.caret(), 2);
        assert!(editor.history_up());
        assert_eq!(editor.text(), "second");
        assert_eq!(editor.caret(), 6);
        assert!(editor.history_up());
        assert_eq!(editor.text(), "first");
        assert!(!editor.history_up());
        assert!(editor.history_down());
        assert_eq!(editor.text(), "second");
        assert!(editor.history_down());
        assert_eq!(editor.text(), "é draft");
        assert_eq!(editor.caret(), 2);
        assert!(!editor.history_down());
    }

    #[test]
    fn history_evicts_the_oldest_entry_at_capacity() {
        let mut editor = editor(16, 2, 4);
        for text in ["one", "two", "three", "four"] {
            submit(&mut editor, text);
            assert!(editor.history_len() <= 2);
        }
        assert_eq!(editor.history_len(), 2);
        assert!(editor.history_up());
        assert_eq!(editor.text(), "four");
        assert!(editor.history_up());
        assert_eq!(editor.text(), "three");
        assert!(!editor.history_up());
    }

    #[test]
    fn zero_history_capacity_still_returns_requests() {
        let mut editor = editor(16, 0, 4);
        submit(&mut editor, "ping");
        assert_eq!(editor.history_len(), 0);
        assert!(!editor.history_up());
        assert!(!editor.history_down());
    }

    #[test]
    fn editing_recalled_text_detaches_without_changing_history() {
        let mut editor = editor(32, 2, 8);
        submit(&mut editor, "ping");
        editor.insert("old draft").unwrap();
        editor.history_up();
        editor.insert("!").unwrap();
        assert!(!editor.history_down());
        assert_eq!(editor.text(), "ping!");
        assert!(editor.history_up());
        assert_eq!(editor.text(), "ping");
        assert!(editor.history_down());
        assert_eq!(editor.text(), "ping!");
    }

    #[test]
    fn deleting_recalled_text_detaches_without_changing_history() {
        let mut editor = editor(32, 2, 8);
        submit(&mut editor, "ping");
        editor.history_up();
        assert!(editor.backspace());
        assert_eq!(editor.text(), "pin");
        assert!(!editor.history_down());
        editor.history_up();
        editor.home();
        assert!(editor.delete());
        assert_eq!(editor.text(), "ing");
        assert!(!editor.history_down());
        editor.history_up();
        assert_eq!(editor.text(), "ping");
    }

    #[test]
    fn rejected_and_noop_edits_preserve_history_navigation() {
        let mut editor = editor(5, 2, 4);
        submit(&mut editor, "ping");
        editor.insert("draft").unwrap();
        editor.home();
        editor.history_up();
        assert_eq!(
            editor.insert("!!"),
            Err(ConsoleEditError::RequestTooLong { max_bytes: 5 })
        );
        assert_eq!(
            editor.insert_bytes(&[0xff]),
            Err(ConsoleEditError::InvalidUtf8)
        );
        editor.insert("").unwrap();
        assert!(!editor.delete());
        editor.home();
        assert!(!editor.backspace());
        assert!(editor.history_down());
        assert_eq!(editor.text(), "draft");
        assert_eq!(editor.caret(), 0);
    }

    #[test]
    fn enter_from_history_resets_navigation_and_records_the_request() {
        let mut editor = editor(16, 3, 4);
        submit(&mut editor, "one");
        submit(&mut editor, "two");
        editor.insert("draft").unwrap();
        editor.history_up();
        editor.history_up();
        assert_eq!(editor.enter().unwrap().as_deref(), Some("one"));
        assert_eq!(editor.history_len(), 3);
        assert!(!editor.history_down());
        assert!(editor.history_up());
        assert_eq!(editor.text(), "one");
        editor.history_down();
        assert_eq!(editor.text(), "");
        assert_eq!(editor.caret(), 0);
    }

    #[test]
    fn view_is_bounded_and_keeps_the_caret_visible() {
        let mut editor = editor(32, 0, 3);
        editor.insert("aé界🦀z").unwrap();
        let view = editor.view();
        assert_eq!(view.text, "界🦀z");
        assert_eq!(view.start_byte, 3);
        assert_eq!(view.caret_column, 3);
        assert!(view.clipped_left);
        assert!(!view.clipped_right);
        editor.home();
        let view = editor.view();
        assert_eq!(view.text, "aé界");
        assert_eq!(view.start_byte, 0);
        assert_eq!(view.caret_column, 0);
        assert!(!view.clipped_left);
        assert!(view.clipped_right);
    }

    #[test]
    fn minimum_width_view_and_empty_view_are_valid() {
        let mut editor = editor(8, 0, 1);
        let view = editor.view();
        assert_eq!(view.text, "");
        assert_eq!(view.caret_column, 0);
        assert!(!view.clipped_left);
        assert!(!view.clipped_right);
        editor.insert("é🦀").unwrap();
        let view = editor.view();
        assert_eq!(view.text, "🦀");
        assert_eq!(view.caret_column, 1);
        assert_eq!(view.start_byte, 2);
        editor.home();
        assert_eq!(editor.view().text, "é");
    }

    #[test]
    fn global_request_and_history_caps_are_enforced() {
        let mut editor = ConsoleEditor::with_limits(ConsoleEditorLimits {
            request_bytes: CONSOLE_EDITOR_REQUEST_MAX,
            history_entries: CONSOLE_EDITOR_HISTORY_MAX,
            width: CONSOLE_EDITOR_WIDTH_MAX,
        })
        .unwrap();
        let name = "x".repeat(sentinel_plugin_abi::COMMAND_NAME_MAX);
        let line = format!(
            "{name} {}",
            "x".repeat(sentinel_plugin_abi::COMMAND_ARGS_MAX)
        );
        assert_eq!(line.len(), CONSOLE_EDITOR_REQUEST_MAX);
        editor.insert(&line).unwrap();
        assert_eq!(
            editor.insert("x"),
            Err(ConsoleEditError::RequestTooLong {
                max_bytes: CONSOLE_EDITOR_REQUEST_MAX
            })
        );
        let request = editor.enter().unwrap().unwrap();
        assert_eq!(request.as_bytes().len(), CONSOLE_EDITOR_REQUEST_MAX);
        for _ in 0..CONSOLE_EDITOR_HISTORY_MAX {
            submit(&mut editor, "ping");
        }
        assert_eq!(editor.history_len(), CONSOLE_EDITOR_HISTORY_MAX);
        for _ in 0..CONSOLE_EDITOR_HISTORY_MAX {
            assert!(editor.history_up());
            assert_eq!(editor.text(), "ping");
            assert!(editor.text().len() <= CONSOLE_EDITOR_REQUEST_MAX);
            assert!(editor.view().text.chars().count() <= CONSOLE_EDITOR_WIDTH_MAX);
        }
        assert!(!editor.history_up());
    }
}
