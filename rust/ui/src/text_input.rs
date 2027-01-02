//! Reusable single-line GPUI text input with shaped text layout, grapheme-aware
//! cursor movement, pointer click/drag selection, IME composition, horizontal
//! scrolling, drawn caret, and optional sensitive masking.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, ElementInputHandler, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, Font, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    ParentElement, Pixels, Point, Render, ShapedLine, SharedString, Styled, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, Window, canvas, div, fill, point, px, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme;

const MASK_BULLET: char = '•';
const CARET_WIDTH: f32 = 1.5;

/// Events emitted by [`TextInput`] whenever its value changes or it takes focus.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum TextInputEvent {
    Changed(String),
    Focused,
}

/// Pure, display-independent single-line text editing buffer with UTF-8
/// grapheme-cluster cursor movement, selection, IME marked range, sensitive
/// masking, and horizontal scroll offset calculation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TextBuffer {
    text: String,
    /// Cursor position as a UTF-8 byte offset into `text` (always on a grapheme boundary).
    cursor: usize,
    /// Selection anchor as a UTF-8 byte offset into `text`. Equal to `cursor` when collapsed.
    anchor: usize,
    /// Active IME preedit/marked UTF-8 byte range inside `text`.
    marked_range: Option<Range<usize>>,
    max_chars: usize,
    masked: bool,
    scroll_offset_x: i32,
}

impl TextBuffer {
    pub(crate) fn new(initial: impl Into<String>, max_chars: usize, masked: bool) -> Self {
        let mut text = String::new();
        append_sanitized(&mut text, &initial.into(), max_chars);
        let len = text.len();
        Self {
            text,
            cursor: len,
            anchor: len,
            marked_range: None,
            max_chars,
            masked,
            scroll_offset_x: 0,
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub(crate) const fn is_masked(&self) -> bool {
        self.masked
    }

    pub(crate) const fn cursor(&self) -> usize {
        self.cursor
    }

    pub(crate) const fn selection_range(&self) -> Range<usize> {
        if self.anchor <= self.cursor {
            self.anchor..self.cursor
        } else {
            self.cursor..self.anchor
        }
    }

    pub(crate) const fn is_reversed(&self) -> bool {
        self.cursor < self.anchor
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    pub(crate) fn marked_range(&self) -> Option<Range<usize>> {
        self.marked_range.clone()
    }

    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn scroll_offset_x(&self) -> f32 {
        self.scroll_offset_x as f32
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn set_scroll_offset_x(&mut self, offset: f32) {
        self.scroll_offset_x = offset.max(0.0).round() as i32;
    }

    /// Returns the string shown on screen (masked with `•` per character for
    /// sensitive inputs) and maps a raw UTF-8 byte offset to a display byte
    /// offset.
    pub(crate) fn display_text(&self) -> String {
        if self.masked {
            let count = self.text.chars().count();
            std::iter::repeat_n(MASK_BULLET, count).collect()
        } else {
            self.text.clone()
        }
    }

    pub(crate) fn raw_to_display_offset(&self, raw: usize) -> usize {
        let raw = self.clamp_char_boundary(raw);
        if !self.masked {
            return raw;
        }
        self.text[..raw].chars().count() * MASK_BULLET.len_utf8()
    }

    pub(crate) fn display_to_raw_offset(&self, display: usize) -> usize {
        if !self.masked {
            return self.clamp_grapheme_boundary(display);
        }
        let bullet_len = MASK_BULLET.len_utf8();
        let target_chars = display / bullet_len;
        let raw = self
            .text
            .char_indices()
            .nth(target_chars)
            .map_or(self.text.len(), |(idx, _)| idx);
        self.clamp_grapheme_boundary(raw)
    }

    pub(crate) fn set_text(&mut self, value: impl Into<String>, select_all: bool) {
        self.text.clear();
        append_sanitized(&mut self.text, &value.into(), self.max_chars);
        self.marked_range = None;
        self.cursor = self.text.len();
        self.anchor = if select_all { 0 } else { self.cursor };
        self.scroll_offset_x = 0;
    }

    pub(crate) fn select_all(&mut self) {
        self.marked_range = None;
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    pub(crate) fn selected_text(&self) -> Option<&str> {
        if self.masked || !self.has_selection() {
            return None;
        }
        Some(&self.text[self.selection_range()])
    }

    pub(crate) fn set_cursor(&mut self, raw_offset: usize, extend_selection: bool) {
        let offset = self.clamp_grapheme_boundary(raw_offset);
        self.marked_range = None;
        if extend_selection && !self.has_selection() {
            self.anchor = self.clamp_grapheme_boundary(self.anchor);
        }
        self.cursor = offset;
        if !extend_selection {
            self.anchor = offset;
        }
    }

    pub(crate) fn select_word_at(&mut self, raw_offset: usize) {
        let offset = self.clamp_grapheme_boundary(raw_offset);
        self.marked_range = None;
        if self.text.is_empty() {
            self.anchor = 0;
            self.cursor = 0;
            return;
        }
        let mut start = 0;
        let mut end = self.text.len();
        for (idx, word) in self.text.split_word_bound_indices() {
            let word_end = idx + word.len();
            if offset >= idx && offset <= word_end {
                start = idx;
                end = word_end;
                if offset < word_end {
                    break;
                }
            }
        }
        self.anchor = start;
        self.cursor = end;
    }

    pub(crate) fn move_left(&mut self, extend: bool) {
        self.marked_range = None;
        if !extend && self.has_selection() {
            let start = self.clamp_grapheme_boundary(self.selection_range().start);
            self.cursor = start;
            self.anchor = start;
            return;
        }
        if extend && !self.has_selection() {
            self.anchor = self.clamp_grapheme_boundary(self.anchor);
        }
        let next = self.previous_grapheme(self.cursor);
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub(crate) fn move_right(&mut self, extend: bool) {
        self.marked_range = None;
        if !extend && self.has_selection() {
            let end = self.clamp_grapheme_boundary(self.selection_range().end);
            self.cursor = end;
            self.anchor = end;
            return;
        }
        if extend && !self.has_selection() {
            self.anchor = self.clamp_grapheme_boundary(self.anchor);
        }
        let next = self.next_grapheme(self.cursor);
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub(crate) fn move_word_left(&mut self, extend: bool) {
        self.marked_range = None;
        if extend && !self.has_selection() {
            self.anchor = self.clamp_grapheme_boundary(self.anchor);
        }
        let next = self.previous_word(self.cursor);
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub(crate) fn move_word_right(&mut self, extend: bool) {
        self.marked_range = None;
        if extend && !self.has_selection() {
            self.anchor = self.clamp_grapheme_boundary(self.anchor);
        }
        let next = self.next_word(self.cursor);
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub(crate) fn move_home(&mut self, extend: bool) {
        self.marked_range = None;
        if extend && !self.has_selection() {
            self.anchor = self.clamp_grapheme_boundary(self.anchor);
        }
        self.cursor = 0;
        if !extend {
            self.anchor = 0;
        }
    }

    pub(crate) fn move_end(&mut self, extend: bool) {
        self.marked_range = None;
        if extend && !self.has_selection() {
            self.anchor = self.clamp_grapheme_boundary(self.anchor);
        }
        self.cursor = self.text.len();
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub(crate) fn insert(&mut self, incoming: &str) -> bool {
        let range = self
            .marked_range
            .take()
            .unwrap_or_else(|| self.selection_range());
        self.replace_utf8_range(range, incoming, false, None, true)
    }

    pub(crate) fn backspace(&mut self) -> bool {
        if let Some(marked) = self.marked_range.take() {
            return self.replace_utf8_range(marked, "", false, None, true);
        }
        let range = if self.has_selection() {
            self.selection_range()
        } else {
            let prev = self.previous_grapheme(self.cursor);
            if prev == self.cursor {
                return false;
            }
            prev..self.cursor
        };
        self.replace_utf8_range(range, "", false, None, true)
    }

    pub(crate) fn delete_word_backward(&mut self) -> bool {
        self.marked_range = None;
        let range = if self.has_selection() {
            self.selection_range()
        } else {
            let prev = self.previous_word(self.cursor);
            if prev == self.cursor {
                return false;
            }
            prev..self.cursor
        };
        self.replace_utf8_range(range, "", false, None, true)
    }

    pub(crate) fn delete_forward(&mut self) -> bool {
        self.marked_range = None;
        let range = if self.has_selection() {
            self.selection_range()
        } else {
            let next = self.next_grapheme(self.cursor);
            if next == self.cursor {
                return false;
            }
            self.cursor..next
        };
        self.replace_utf8_range(range, "", false, None, true)
    }

    pub(crate) fn cut(&mut self) -> Option<String> {
        let selected = self.selected_text()?.to_owned();
        let range = self.selection_range();
        self.replace_utf8_range(range, "", false, None, true);
        Some(selected)
    }

    pub(crate) fn unmark(&mut self) {
        self.marked_range = None;
    }

    pub(crate) fn replace_utf8_range(
        &mut self,
        range: Range<usize>,
        incoming: &str,
        mark: bool,
        relative_selection_utf16: Option<Range<usize>>,
        align_selection_to_grapheme: bool,
    ) -> bool {
        let start = self.clamp_char_boundary(range.start);
        let end = self.clamp_char_boundary(range.end).max(start);
        let existing_chars = self.text.chars().count();
        let removed_chars = self.text[start..end].chars().count();
        let remaining_budget = self
            .max_chars
            .saturating_sub(existing_chars.saturating_sub(removed_chars));
        let mut sanitized = String::new();
        append_sanitized(&mut sanitized, incoming, remaining_budget);

        let before = self.text.clone();
        self.text.replace_range(start..end, &sanitized);
        let inserted_end = start + sanitized.len();

        if mark && !sanitized.is_empty() {
            self.marked_range = Some(start..inserted_end);
        } else {
            self.marked_range = None;
        }

        if let Some(rel) = relative_selection_utf16 {
            let rel_start = utf16_to_utf8_in_str(&sanitized, rel.start);
            let rel_end = utf16_to_utf8_in_str(&sanitized, rel.end);
            self.anchor = self.clamp_char_boundary(start + rel_start);
            self.cursor = self.clamp_char_boundary(start + rel_end);
        } else {
            let pos = if align_selection_to_grapheme {
                self.clamp_grapheme_boundary(inserted_end)
            } else {
                self.clamp_char_boundary(inserted_end)
            };
            self.anchor = pos;
            self.cursor = pos;
        }

        self.text != before || start != end
    }

    pub(crate) fn utf8_to_utf16(&self, offset: usize) -> usize {
        let offset = self.clamp_char_boundary(offset);
        self.text[..offset].encode_utf16().count()
    }

    pub(crate) fn utf16_to_utf8(&self, utf16_offset: usize) -> usize {
        self.clamp_char_boundary(utf16_to_utf8_in_str(&self.text, utf16_offset))
    }

    pub(crate) fn range_to_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.utf8_to_utf16(range.start)..self.utf8_to_utf16(range.end)
    }

    pub(crate) fn range_from_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.utf16_to_utf8(range.start)..self.utf16_to_utf8(range.end)
    }

    /// Updates horizontal scroll offset so the caret stays visible within
    /// `viewport_width` with a small trailing margin.
    pub(crate) fn update_scroll_for_caret(
        &mut self,
        caret_x: f32,
        viewport_width: f32,
        line_width: f32,
    ) -> f32 {
        let viewport = viewport_width.max(1.0);
        let max_scroll = (line_width + CARET_WIDTH + 4.0 - viewport).max(0.0);
        let mut offset = self.scroll_offset_x().clamp(0.0, max_scroll);
        if caret_x < offset {
            offset = caret_x;
        } else if caret_x + CARET_WIDTH > offset + viewport {
            offset = (caret_x + CARET_WIDTH - viewport).min(max_scroll);
        }
        offset = offset.clamp(0.0, max_scroll);
        self.set_scroll_offset_x(offset);
        offset
    }

    fn clamp_char_boundary(&self, byte_offset: usize) -> usize {
        let mut idx = byte_offset.min(self.text.len());
        while idx > 0 && !self.text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn clamp_grapheme_boundary(&self, byte_offset: usize) -> usize {
        let target = self.clamp_char_boundary(byte_offset);
        if self.text.is_empty() || target == 0 || target == self.text.len() {
            return target;
        }
        let mut last = 0;
        for (idx, _) in self.text.grapheme_indices(true) {
            if idx == target {
                return idx;
            }
            if idx > target {
                return last;
            }
            last = idx;
        }
        last
    }

    fn previous_grapheme(&self, offset: usize) -> usize {
        let offset = self.clamp_grapheme_boundary(offset);
        self.text[..offset]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(idx, _)| idx)
    }

    fn next_grapheme(&self, offset: usize) -> usize {
        let offset = self.clamp_grapheme_boundary(offset);
        if offset >= self.text.len() {
            return self.text.len();
        }
        self.text[offset..]
            .grapheme_indices(true)
            .nth(1)
            .map_or(self.text.len(), |(rel, _)| offset + rel)
    }

    fn previous_word(&self, offset: usize) -> usize {
        let offset = self.clamp_grapheme_boundary(offset);
        if offset == 0 {
            return 0;
        }
        let mut candidate = 0;
        for (idx, word) in self.text[..offset].split_word_bound_indices() {
            if !word.chars().all(char::is_whitespace) {
                candidate = idx;
            }
        }
        candidate
    }

    fn next_word(&self, offset: usize) -> usize {
        let offset = self.clamp_grapheme_boundary(offset);
        if offset >= self.text.len() {
            return self.text.len();
        }
        for (rel, word) in self.text[offset..].split_word_bound_indices() {
            if !word.chars().all(char::is_whitespace) {
                return offset + rel + word.len();
            }
        }
        self.text.len()
    }
}

fn utf16_to_utf8_in_str(text: &str, utf16_offset: usize) -> usize {
    let mut utf16 = 0;
    for (idx, ch) in text.char_indices() {
        if utf16 >= utf16_offset {
            return idx;
        }
        utf16 += ch.len_utf16();
    }
    text.len()
}

fn append_sanitized(target: &mut String, incoming: &str, max_chars: usize) {
    let mut count = target.chars().count();
    for ch in incoming.chars() {
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        target.push(ch);
        count += 1;
    }
}

/// Visual styling options for [`TextInput`].
#[derive(Clone, Debug)]
pub(crate) struct TextInputStyle {
    pub(crate) font_size: f32,
    pub(crate) line_height: f32,
    pub(crate) font_family: Option<SharedString>,
    pub(crate) height: f32,
}

impl Default for TextInputStyle {
    fn default() -> Self {
        Self::field()
    }
}

impl TextInputStyle {
    pub(crate) fn field() -> Self {
        Self {
            font_size: theme::TEXT_BODY,
            line_height: theme::TEXT_BODY_LINE_HEIGHT,
            font_family: cfg!(target_os = "linux").then(|| SharedString::from("Inter")),
            height: 24.0,
        }
    }

    pub(crate) fn compact() -> Self {
        Self {
            font_size: theme::TEXT_LABEL,
            line_height: theme::TEXT_LABEL_LINE_HEIGHT,
            height: 20.0,
            ..Self::field()
        }
    }

    pub(crate) fn search() -> Self {
        Self {
            font_size: 14.5,
            line_height: 20.0,
            height: 28.0,
            ..Self::field()
        }
    }
}

/// Reusable GPUI single-line text input view.
///
/// Shares a caller-supplied [`FocusHandle`] so existing modal focus checks and
/// quit-dismiss focus restoration stay intact while gaining native GPUI IME
/// composition, shaped caret/selection rendering, pointer drag selection, and
/// horizontal scrolling.
pub(crate) struct TextInput {
    focus_handle: FocusHandle,
    buffer: TextBuffer,
    placeholder: SharedString,
    style: TextInputStyle,
    disabled: bool,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    selecting: bool,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    pub(crate) fn with_focus_handle(
        focus_handle: FocusHandle,
        initial: impl Into<String>,
        placeholder: impl Into<SharedString>,
        max_chars: usize,
        masked: bool,
        style: TextInputStyle,
    ) -> Self {
        Self {
            focus_handle,
            buffer: TextBuffer::new(initial, max_chars, masked),
            placeholder: placeholder.into(),
            style,
            disabled: false,
            last_layout: None,
            last_bounds: None,
            selecting: false,
        }
    }

    pub(crate) fn set_text(
        &mut self,
        value: impl Into<String>,
        select_all: bool,
        cx: &mut Context<Self>,
    ) {
        self.buffer.set_text(value, select_all);
        cx.notify();
    }

    pub(crate) fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            if disabled {
                self.selecting = false;
                self.buffer.unmark();
            }
            cx.notify();
        }
    }

    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.buffer.select_all();
        cx.notify();
    }

    pub(crate) fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    fn emit_change(&mut self, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Changed(self.buffer.text().to_owned()));
        cx.notify();
    }

    fn offset_for_mouse(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return self.buffer.text().len();
        };
        let Some(line) = &self.last_layout else {
            return 0;
        };
        if self.buffer.is_empty() {
            return 0;
        }
        let local_x = f32::from(position.x - bounds.origin.x) + self.buffer.scroll_offset_x();
        let display_idx = line.closest_index_for_x(px(local_x.max(0.0)));
        self.buffer.display_to_raw_offset(display_idx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        cx.emit(TextInputEvent::Focused);
        if self.disabled {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let offset = self.offset_for_mouse(event.position);
        match event.click_count {
            0 | 1 => {
                self.buffer.set_cursor(offset, event.modifiers.shift);
                self.selecting = true;
            }
            2 => {
                self.buffer.select_word_at(offset);
                self.selecting = false;
            }
            _ => {
                self.buffer.select_all();
                self.selecting = false;
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selecting {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        let offset = self.offset_for_mouse(event.position);
        self.buffer.set_cursor(offset, true);
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let key = &event.keystroke;
        let ctrl = key.modifiers.control || key.modifiers.platform;
        let shift = key.modifiers.shift;
        let alt = key.modifiers.alt;

        if alt {
            return;
        }

        let handled = match key.key.as_str() {
            "left" => {
                if ctrl {
                    self.buffer.move_word_left(shift);
                } else {
                    self.buffer.move_left(shift);
                }
                true
            }
            "right" => {
                if ctrl {
                    self.buffer.move_word_right(shift);
                } else {
                    self.buffer.move_right(shift);
                }
                true
            }
            "home" => {
                self.buffer.move_home(shift);
                true
            }
            "end" => {
                self.buffer.move_end(shift);
                true
            }
            "backspace" => {
                let changed = if ctrl {
                    self.buffer.delete_word_backward()
                } else {
                    self.buffer.backspace()
                };
                if changed {
                    self.emit_change(cx);
                }
                true
            }
            "delete" => {
                if self.buffer.delete_forward() {
                    self.emit_change(cx);
                }
                true
            }
            "a" if ctrl => {
                self.buffer.select_all();
                true
            }
            "c" if ctrl => {
                if let Some(selected) = self.buffer.selected_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
                }
                true
            }
            "x" if ctrl => {
                if let Some(cut) = self.buffer.cut() {
                    cx.write_to_clipboard(ClipboardItem::new_string(cut));
                    self.emit_change(cx);
                }
                true
            }
            "v" if ctrl => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                    && self.buffer.insert(&text)
                {
                    self.emit_change(cx);
                }
                true
            }
            "insert" if shift && !ctrl && !alt => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                    && self.buffer.insert(&text)
                {
                    self.emit_change(cx);
                }
                true
            }
            _ => false,
        };

        if handled {
            cx.stop_propagation();
            cx.notify();
        }
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.buffer.is_masked() {
            return None;
        }
        let range = self.buffer.range_from_utf16(range_utf16);
        adjusted_range.replace(self.buffer.range_to_utf16(range.clone()));
        Some(self.buffer.text()[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(self.buffer.selection_range()),
            reversed: self.buffer.is_reversed(),
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.buffer
            .marked_range()
            .map(|range| self.buffer.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let range = range_utf16
            .map(|range| self.buffer.range_from_utf16(range))
            .or_else(|| self.buffer.marked_range())
            .unwrap_or_else(|| self.buffer.selection_range());
        if self
            .buffer
            .replace_utf8_range(range, text, false, None, false)
        {
            self.emit_change(cx);
        } else {
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let range = range_utf16
            .map(|range| self.buffer.range_from_utf16(range))
            .or_else(|| self.buffer.marked_range())
            .unwrap_or_else(|| self.buffer.selection_range());
        if self
            .buffer
            .replace_utf8_range(range, new_text, true, new_selected_range_utf16, false)
        {
            self.emit_change(cx);
        } else {
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_layout.as_ref()?;
        let raw_range = self.buffer.range_from_utf16(range_utf16);
        let display_start = self.buffer.raw_to_display_offset(raw_range.start);
        let display_end = self.buffer.raw_to_display_offset(raw_range.end);
        let scroll = px(self.buffer.scroll_offset_x());
        let start_x = line.x_for_index(display_start) - scroll;
        let end_x = line.x_for_index(display_end) - scroll;
        Some(Bounds::from_corners(
            point(bounds.origin.x + start_x, bounds.origin.y),
            point(bounds.origin.x + end_x, bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let raw = self.offset_for_mouse(point);
        Some(self.buffer.utf8_to_utf16(raw))
    }
}

struct PaintState {
    line: ShapedLine,
    scroll_offset_x: Pixels,
    selection_quad: Option<PaintQuad>,
    caret_quad: Option<PaintQuad>,
}

impl Render for TextInput {
    #[allow(clippy::too_many_lines)] // Keeps text shaping, horizontal scroll, and IME registration together.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let prepaint_entity = entity.clone();
        let focus_handle = self.focus_handle.clone();
        let focused = self.focus_handle.is_focused(window);
        let disabled = self.disabled;
        let style = self.style.clone();

        div()
            .track_focus(&self.focus_handle)
            .flex_1()
            .min_w_0()
            .h(px(style.height))
            .cursor_text()
            .flex()
            .items_center()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        prepaint_entity.update(cx, |this, _| {
                            let is_empty = this.buffer.is_empty();
                            let display_text = if is_empty {
                                this.placeholder.clone()
                            } else {
                                SharedString::from(this.buffer.display_text())
                            };
                            let text_color = if is_empty {
                                theme::TEXT_MUTED
                            } else {
                                theme::TEXT
                            };
                            let mut font = Font {
                                weight: FontWeight::NORMAL,
                                ..window.text_style().font()
                            };
                            if let Some(family) = &this.style.font_family {
                                font.family = family.clone();
                            }
                            let runs = build_text_runs(
                                &display_text,
                                font,
                                text_color.into(),
                                (!is_empty)
                                    .then(|| {
                                        this.buffer.marked_range().map(|range| {
                                            this.buffer.raw_to_display_offset(range.start)
                                                ..this.buffer.raw_to_display_offset(range.end)
                                        })
                                    })
                                    .flatten(),
                            );
                            let font_size = px(this.style.font_size);
                            let line = window.text_system().shape_line(
                                display_text,
                                font_size,
                                &runs,
                                None,
                            );
                            let display_cursor = if is_empty {
                                0
                            } else {
                                this.buffer.raw_to_display_offset(this.buffer.cursor())
                            };
                            let caret_x = f32::from(line.x_for_index(display_cursor));
                            let scroll = if is_empty {
                                this.buffer.set_scroll_offset_x(0.0);
                                0.0
                            } else {
                                this.buffer.update_scroll_for_caret(
                                    caret_x,
                                    f32::from(bounds.size.width),
                                    f32::from(line.width()),
                                )
                            };
                            let scroll_px = px(scroll);
                            let line_height = px(this.style.line_height);
                            let top_pad = ((bounds.size.height - line_height) * 0.5).max(px(0.0));
                            let sel_top = bounds.origin.y + top_pad;
                            let selection_quad =
                                (focused && !is_empty && this.buffer.has_selection()).then(|| {
                                    let sel = this.buffer.selection_range();
                                    let start_x = line
                                        .x_for_index(this.buffer.raw_to_display_offset(sel.start))
                                        - scroll_px;
                                    let end_x = line
                                        .x_for_index(this.buffer.raw_to_display_offset(sel.end))
                                        - scroll_px;
                                    fill(
                                        Bounds::from_corners(
                                            point(bounds.origin.x + start_x, sel_top),
                                            point(bounds.origin.x + end_x, sel_top + line_height),
                                        ),
                                        theme::ACCENT_SOFT,
                                    )
                                });
                            let caret_quad = (focused
                                && !this.disabled
                                && !this.buffer.has_selection())
                            .then(|| {
                                fill(
                                    Bounds::new(
                                        point(
                                            bounds.origin.x + px(caret_x) - scroll_px,
                                            sel_top + px(1.0),
                                        ),
                                        size(px(CARET_WIDTH), (line_height - px(2.0)).max(px(8.0))),
                                    ),
                                    theme::ACCENT,
                                )
                            });
                            this.last_bounds = Some(bounds);
                            this.last_layout = Some(line.clone());
                            PaintState {
                                line,
                                scroll_offset_x: scroll_px,
                                selection_quad,
                                caret_quad,
                            }
                        })
                    },
                    move |bounds, paint_state, window, cx| {
                        if !disabled {
                            window.handle_input(
                                &focus_handle,
                                ElementInputHandler::new(bounds, entity.clone()),
                                cx,
                            );
                        }
                        let line_height = px(style.line_height);
                        let top_pad = ((bounds.size.height - line_height) * 0.5).max(px(0.0));
                        let origin = point(
                            bounds.origin.x - paint_state.scroll_offset_x,
                            bounds.origin.y + top_pad,
                        );
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            if let Some(quad) = paint_state.selection_quad {
                                window.paint_quad(quad);
                            }
                            let _ = paint_state.line.paint(
                                origin,
                                line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            if let Some(quad) = paint_state.caret_quad {
                                window.paint_quad(quad);
                            }
                        });
                    },
                )
                .size_full(),
            )
    }
}

fn build_text_runs(
    display_text: &str,
    font: Font,
    color: gpui::Hsla,
    marked_range: Option<Range<usize>>,
) -> Vec<TextRun> {
    let total = display_text.len();
    if total == 0 {
        return Vec::new();
    }
    let Some(marked) = marked_range.filter(|r| r.start < r.end && r.end <= total) else {
        return vec![TextRun {
            len: total,
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
    };
    let mut runs = Vec::new();
    if marked.start > 0 {
        runs.push(TextRun {
            len: marked.start,
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs.push(TextRun {
        len: marked.end - marked.start,
        font: font.clone(),
        color,
        background_color: None,
        underline: Some(UnderlineStyle {
            color: Some(color),
            thickness: px(1.0),
            wavy: false,
        }),
        strikethrough: None,
    });
    if marked.end < total {
        runs.push(TextRun {
            len: total - marked.end,
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_movement_and_backspace_respect_clusters_and_selection() {
        // Combining acute accent (e + \u{0301}) and a multi-codepoint flag emoji.
        let mut buf = TextBuffer::new("cafe\u{0301} 🇺🇸 ok", 64, false);
        assert_eq!(buf.cursor(), buf.text().len());

        buf.move_left(false); // k
        buf.move_left(false); // o
        buf.move_left(false); // space
        let after_flag = buf.cursor();
        buf.move_left(false); // whole flag grapheme in one step
        assert_eq!(&buf.text()[buf.cursor()..after_flag], "🇺🇸");

        buf.move_right(true); // select whole flag
        assert_eq!(buf.selected_text(), Some("🇺🇸"));
        assert!(buf.insert("x"));
        assert_eq!(buf.text(), "cafe\u{0301} x ok");

        // Backspacing over e + combining acute removes the whole grapheme cluster.
        buf.set_cursor("cafe\u{0301}".len(), false);
        assert!(buf.backspace());
        assert_eq!(buf.text(), "caf x ok");
    }

    #[test]
    fn word_navigation_and_delete_word_backward() {
        let mut buf = TextBuffer::new("api-server studio tmux", 64, false);
        buf.move_word_left(false);
        assert_eq!(&buf.text()[buf.cursor()..], "tmux");
        buf.move_word_left(true);
        assert_eq!(buf.selected_text(), Some("studio "));
        assert!(buf.delete_word_backward());
        assert_eq!(buf.text(), "api-server tmux");
        buf.move_home(false);
        buf.move_word_right(false);
        assert_eq!(&buf.text()[..buf.cursor()], "api");
    }

    #[test]
    fn masked_buffer_hides_characters_and_refuses_copy_or_cut() {
        let mut buf = TextBuffer::new("s3cr3t", 64, true);
        assert_eq!(buf.display_text(), "••••••");
        buf.select_all();
        assert_eq!(buf.selected_text(), None);
        assert_eq!(buf.cut(), None);
        assert_eq!(buf.text(), "s3cr3t");

        // Display offsets round-trip cleanly across 3-byte bullet glyphs.
        let disp = buf.raw_to_display_offset(3);
        assert_eq!(disp, 3 * '•'.len_utf8());
        assert_eq!(buf.display_to_raw_offset(disp), 3);
    }

    #[test]
    fn ime_utf16_offsets_and_marked_composition_replace_cleanly() {
        let mut buf = TextBuffer::new("a😀b", 64, false);
        // UTF-16 lengths: 'a'=1, '😀'=2, 'b'=1.
        assert_eq!(buf.utf8_to_utf16(buf.text().len()), 4);
        assert_eq!(buf.utf16_to_utf8(3), "a😀".len());

        buf.set_cursor("a😀".len(), false);
        let range = buf.selection_range();
        buf.replace_utf8_range(range, "nihon", true, Some(5..5), false);
        assert_eq!(buf.text(), "a😀nihonb");
        let marked = buf.marked_range().expect("marked composition range");
        assert_eq!(&buf.text()[marked.clone()], "nihon");
        buf.replace_utf8_range(marked, "日本", false, None, false);
        assert_eq!(buf.text(), "a😀日本b");
        assert_eq!(buf.marked_range(), None);
    }

    #[test]
    fn ime_combining_accent_preserves_committed_base_character() {
        let mut buf = TextBuffer::new("e", 64, false);
        let range = buf.selection_range();
        buf.replace_utf8_range(range, "\u{0301}", true, Some(1..1), false);
        assert_eq!(buf.text(), "e\u{0301}");
        let marked = buf.marked_range().expect("marked combining accent");
        assert_eq!(marked, 1..3);
        assert_eq!(buf.range_to_utf16(marked.clone()), 1..2);

        // Updating the marked combining mark replaces only the mark, never deleting 'e'.
        let update_range = buf.range_from_utf16(1..2);
        buf.replace_utf8_range(update_range, "\u{0302}", true, Some(1..1), false);
        assert_eq!(buf.text(), "e\u{0302}");
        let updated_marked = buf.marked_range().expect("updated combining mark");
        assert_eq!(updated_marked, 1..3);

        // Committing the combining mark preserves 'e' and clears marked state.
        buf.replace_utf8_range(updated_marked, "\u{0301}", false, None, false);
        assert_eq!(buf.text(), "e\u{0301}");
        assert_eq!(buf.marked_range(), None);
    }

    #[test]
    fn editing_that_joins_graphemes_keeps_selection_and_copy_aligned() {
        let mut buf = TextBuffer::new("🇺x🇸", 64, false);
        buf.move_home(false);
        buf.move_right(false);
        assert!(buf.delete_forward());
        assert_eq!(buf.text(), "🇺🇸");

        buf.move_right(true);
        assert_eq!(buf.selection_range(), 0.."🇺🇸".len());
        assert_eq!(buf.selected_text(), Some("🇺🇸"));
        assert_eq!(buf.raw_to_display_offset(buf.selection_range().start), 0);
        assert_eq!(
            buf.raw_to_display_offset(buf.selection_range().end),
            "🇺🇸".len()
        );
    }

    #[test]
    fn horizontal_scroll_tracks_caret_within_viewport() {
        let mut buf = TextBuffer::new("long text", 64, false);
        assert!((buf.update_scroll_for_caret(250.0, 200.0, 300.0) - 51.5).abs() < 1.0);
        // Caret moving back left of viewport scrolls left.
        assert!((buf.update_scroll_for_caret(10.0, 200.0, 300.0) - 10.0).abs() < 1.0);
        // Text shorter than viewport clamps scroll to 0.
        assert!(buf.update_scroll_for_caret(40.0, 200.0, 80.0).abs() < f32::EPSILON);
    }
}
