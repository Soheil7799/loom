//! loom's text input: multi-line (Shift+Enter adds a line, Enter submits), lines wrap, the box
//! grows to MAX_ROWS rows then scrolls, and each line takes its own direction, Persian ones right
//! to left. Caret, clicks and selection come from `lines::Lines` (bidi-aware).
//!
//! Derived from Zed's GPUI `examples/input.rs` (Apache-2.0, Copyright Zed Industries, Inc.; the
//! licence is `vendor/zed/LICENSE-APACHE`), changed: multi-line, bidi, loom's theme.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ScrollEvent, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::*;

use crate::lines::{self, Lines};
use crate::theme::Theme;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Up,
        Down,
        SelectUp,
        SelectDown,
        Enter,
        Newline,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
    ]
);

pub struct TextInput {
    pub focus_handle: FocusHandle,
    /// What a screen reader calls it ("Message").
    pub label: SharedString,
    pub content: SharedString,
    pub placeholder: SharedString,
    pub selected_range: Range<usize>,
    pub selection_reversed: bool,
    pub marked_range: Option<Range<usize>>,
    /// The text as last laid out, and the text it was laid out for.
    pub last_lines: Option<(SharedString, Lines)>,
    /// The visible text area (the box's inside).
    pub last_bounds: Option<Bounds<Pixels>>,
    /// How far the text is scrolled up inside the box.
    pub scroll: Pixels,
    /// Scroll so the caret shows on the next layout (it moved, or text changed).
    pub keep_caret_visible: bool,
    pub is_selecting: bool,
    /// Drawn without its own box (its owner draws one around it and more).
    pub bare: bool,
}

/// Enter was pressed with this text (the box empties itself).
pub struct Submit(pub String);

impl gpui::EventEmitter<Submit> for TextInput {}

/// The keys a text input answers, in its key context.
pub fn bind_keys(cx: &mut App) {
    let context = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("shift-up", SelectUp, context),
        KeyBinding::new("shift-down", SelectDown, context),
        KeyBinding::new("enter", Enter, context),
        KeyBinding::new("shift-enter", Newline, context),
    ]);
}

/// The box grows up to this many rows, then scrolls.
const MAX_ROWS: usize = 8;
const LINE_HEIGHT: f32 = 20.5;

/// The grapheme boundary before `offset` ('\n' is one, so Backspace at a line start joins it
/// to the line above).
pub fn prev_boundary(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .rev()
        .find_map(|(idx, _)| (idx < offset).then_some(idx))
        .unwrap_or(0)
}

/// The start and end of the hard line holding `offset`.
pub fn line_bounds(text: &str, offset: usize) -> (usize, usize) {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    (start, end)
}

impl TextInput {
    /// An empty input called `label` (for screen readers), showing `placeholder` while empty.
    pub fn new(label: impl Into<SharedString>, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> TextInput {
        TextInput {
            focus_handle: cx.focus_handle().tab_stop(true),
            label: label.into(),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: None,
            last_bounds: None,
            scroll: px(0.),
            keep_caret_visible: true,
            is_selecting: false,
            bare: false,
        }
    }

    /// Drops the selection, keeping the caret (when the chat starts its own selection).
    pub fn collapse_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let at = self.cursor_offset();
            self.selected_range = at..at;
            cx.notify();
        }
    }

    /// Whether the caret's line reads right to left (arrows then follow the screen).
    fn rtl(&self) -> bool {
        let (a, b) = line_bounds(&self.content, self.cursor_offset());
        lines::line_align(&self.content[a..b]) == TextAlign::Right
    }

    fn vertical_target(&self, dir: i32) -> usize {
        let at = self.cursor_offset();
        match &self.last_lines {
            Some((text, lines)) if *text == self.content => {
                lines.vertical(at, dir, self.content.len())
            }
            _ if dir < 0 => 0,
            _ => self.content.len(),
        }
    }

    /// Whether the caret is on the first (`top`) or last visual row: ↑ there, or ↓, goes to
    /// whoever holds the input (a chat recalls earlier messages with it).
    pub fn caret_on_edge(&self, top: bool) -> bool {
        match &self.last_lines {
            Some((text, lines)) if *text == self.content => {
                let row = (lines.caret(self.cursor_offset()).y / px(LINE_HEIGHT)).round() as usize;
                if top { row == 0 } else { row + 1 >= lines.row_count() }
            }
            _ => true,
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        if self.caret_on_edge(true) {
            return cx.propagate();
        }
        self.move_to(self.vertical_target(-1), window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        if self.caret_on_edge(false) {
            return cx.propagate();
        }
        self.move_to(self.vertical_target(1), window, cx);
    }

    /// Replaces the text, the caret at its end (or start).
    pub fn set_text(&mut self, text: impl Into<SharedString>, caret_at_end: bool, cx: &mut Context<Self>) {
        self.content = text.into();
        let at = if caret_at_end { self.content.len() } else { 0 };
        self.selected_range = at..at;
        // An IME's text being composed belonged to the old text.
        self.marked_range = None;
        self.selection_reversed = false;
        self.keep_caret_visible = true;
        cx.notify();
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.vertical_target(-1), window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.vertical_target(1), window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        self.send(window, cx);
    }

    /// Hands the text on (`Submit`) and empties the box; nothing when blank.
    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.trim().is_empty() {
            return;
        }
        cx.emit(Submit(self.content.to_string()));
        self.reset(window, cx);
    }

    fn on_scroll(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_height = px(LINE_HEIGHT);
        let dy = e.delta.pixel_delta(line_height).y;
        let rows = self.last_lines.as_ref().map_or(1, |(_, l)| l.row_count());
        let max = line_height * rows.saturating_sub(MAX_ROWS) as f32;
        let scroll = (self.scroll - dy).clamp(px(0.), max);
        if scroll != self.scroll {
            self.scroll = scroll;
            self.keep_caret_visible = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.rtl() {
            return self.forward(window, cx);
        }
        self.backward(window, cx)
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.rtl() {
            return self.backward(window, cx);
        }
        self.forward(window, cx)
    }

    fn backward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.rtl() {
            self.next_boundary(self.cursor_offset())
        } else {
            self.previous_boundary(self.cursor_offset())
        };
        self.select_to(to, window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.rtl() {
            self.previous_boundary(self.cursor_offset())
        } else {
            self.next_boundary(self.cursor_offset())
        };
        self.select_to(to, window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(line_bounds(&self.content, self.cursor_offset()).0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(line_bounds(&self.content, self.cursor_offset()).1, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                window.play_system_bell();
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        window.request_virtual_keyboard();

        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        match cx.read_from_clipboard().and_then(|item| item.text()) {
            Some(text) => self.replace_text_in_range(None, &text.replace("\r\n", "\n"), window, cx),
            // Not text (a picture): whoever holds the input may take it.
            None => cx.propagate(),
        }
    }

    /// Replaces the `range` of the text with `text`, the caret after it.
    /// A range that isn't in the text (or not on character boundaries) changes nothing.
    pub fn replace_range(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let mut content = self.content.to_string();
        if range.start > range.end || content.get(range.clone()).is_none() {
            return;
        }
        content.replace_range(range.clone(), text);
        self.marked_range = None;
        self.selection_reversed = false;
        let at = range.start + text.len();
        self.content = content.into();
        self.selected_range = at..at;
        self.keep_caret_visible = true;
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            // Nothing selected here: let the chat copy its selection.
            cx.propagate();
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.content[self.selected_range.clone()].to_string(),
        ));
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.keep_caret_visible = true;
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// Where the text's top-left corner is on screen (scrolled).
    fn text_origin(&self) -> Option<Point<Pixels>> {
        self.last_bounds
            .map(|b| point(b.left(), b.top() - self.scroll))
    }

    fn laid_out(&self) -> Option<&Lines> {
        match &self.last_lines {
            Some((text, lines)) if *text == self.content => Some(lines),
            _ => None,
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        match (self.laid_out(), self.text_origin()) {
            (Some(lines), Some(origin)) => {
                lines.index_at(position - origin).min(self.content.len())
            }
            _ => 0,
        }
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.keep_caret_visible = true;
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        prev_boundary(&self.content, offset)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn reset(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_lines = None;
        self.scroll = px(0.);
        self.is_selecting = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        self.keep_caret_visible = true;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.keep_caret_visible = true;

        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let (lines, origin) = (self.laid_out()?, self.text_origin()?);
        let (a, b) = (lines.caret(range.start), lines.caret(range.end));
        // The range's first row: from its start to its end when on the same row.
        let right = if a.y == b.y { a.x.max(b.x) } else { a.x };
        Some(Bounds::from_corners(
            origin + point(a.x.min(right), a.y),
            origin + point(right, a.y + lines.line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let index = self.laid_out()?.index_at(point - self.text_origin()?);
        Some(self.offset_to_utf16(index.min(self.content.len())))
    }
}

struct TextElement {
    input: Entity<TextInput>,
    /// Its text, for screen readers: a text run under the field's node, so it is read (and
    /// reviewed) as text, not only as the field's value.
    text: SharedString,
}

struct PrepaintState {
    /// Every hard line shaped (wrapped at the box's width) and where its top is.
    lines: Vec<(gpui::WrappedLine, TextAlign, Pixels)>,
    /// What `lines` hold, for hit-testing.
    model: Option<(SharedString, Lines)>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

/// The runs for `text`: one style, the IME's marked range underlined.
fn runs_for(text: &str, marked: Option<&Range<usize>>, run: TextRun) -> Vec<TextRun> {
    let Some(marked) = marked else {
        return vec![TextRun { len: text.len(), ..run }];
    };
    [
        TextRun { len: marked.start, ..run.clone() },
        TextRun {
            len: marked.end - marked.start,
            underline: Some(UnderlineStyle {
                color: Some(run.color),
                thickness: px(1.0),
                wavy: false,
            }),
            ..run.clone()
        },
        TextRun { len: text.len() - marked.end, ..run },
    ]
    .into_iter()
    .filter(|run| run.len > 0)
    .collect()
}

/// `text` shaped as hard lines wrapped at `width`.
fn shape(
    text: &SharedString,
    runs: &[TextRun],
    font_size: Pixels,
    width: Pixels,
    window: &Window,
) -> Vec<gpui::WrappedLine> {
    window
        .text_system()
        .shape_text(text.clone(), font_size, runs, Some(width), None)
        .map(|lines| lines.into_vec())
        .unwrap_or_default()
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        // (needed to be in the accessibility tree)
        Some("text".into())
    }

    fn a11y_role(&self) -> Option<gpui::Role> {
        Some(gpui::Role::TextRun)
    }

    fn write_a11y_info(&self, node: &mut gpui::accesskit::Node) {
        node.set_value(self.text.to_string());
        node.set_character_lengths(self.text.chars().map(|c| c.len_utf8() as u8).collect::<Vec<_>>());
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        // As tall as the text's rows at the width it gets, up to MAX_ROWS.
        let text = self.input.read(cx).content.clone();
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let run = text_style.to_run(text.len());
        let line_height = window.line_height();
        let layout = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.unwrap_or(match available.width {
                gpui::AvailableSpace::Definite(w) => w,
                _ => px(10_000.),
            });
            let rows: usize = shape(&text, std::slice::from_ref(&run), font_size, width, window)
                .iter()
                .map(|l| l.wrap_boundaries().len() + 1)
                .sum();
            gpui::size(width, line_height * rows.clamp(1, MAX_ROWS) as f32)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = Theme::of(cx);
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let width = bounds.size.width;
        let run = TextRun {
            len: 0,
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let shaped = shape(
            &content,
            &runs_for(&content, input.marked_range.as_ref(), run.clone()),
            font_size,
            width,
            window,
        );
        let model = Lines::new(&content, shaped.iter().map(|l| &***l), width, line_height);

        // Keep the caret's row in view after it moved; leave a wheel scroll alone.
        let visible = bounds.size.height;
        let caret = model.caret(cursor);
        let max_scroll = (line_height * model.row_count() as f32 - visible).max(px(0.));
        let mut scroll = input.scroll.min(max_scroll);
        if input.keep_caret_visible {
            if caret.y < scroll {
                scroll = caret.y;
            } else if caret.y + line_height > scroll + visible {
                scroll = caret.y + line_height - visible;
            }
        }
        let origin = point(bounds.left(), bounds.top() - scroll);

        // The placeholder shows in an empty box, in its own colour.
        let lines = if content.is_empty() {
            let placeholder = input.placeholder.clone();
            let run = TextRun {
                color: theme.quiet,
                ..run
            };
            let align = lines::line_align(&placeholder);
            shape(&placeholder, &runs_for(&placeholder, None, run), font_size, width, window)
                .into_iter()
                .map(|l| (l, align, origin.y))
                .collect()
        } else {
            let mut top = origin.y;
            shaped
                .into_iter()
                .zip(lines::split(&content))
                .map(|(l, (_, text))| {
                    let t = top;
                    top += l.size(line_height).height;
                    (l, lines::line_align(text), t)
                })
                .collect()
        };

        let selection = model
            .spans(selected_range.start, selected_range.end)
            .into_iter()
            .map(|b| fill(Bounds::new(origin + b.origin, b.size), theme.accent.opacity(0.25)))
            .collect();
        let cursor = selected_range.is_empty().then(|| {
            fill(
                Bounds::new(origin + caret, size(px(2.), line_height)),
                theme.accent,
            )
        });
        self.input.update(cx, |input, _| {
            input.scroll = scroll;
            input.keep_caret_visible = false;
        });
        PrepaintState {
            lines,
            model: Some((content, model)),
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let line_height = window.line_height();
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for quad in prepaint.selection.drain(..) {
                window.paint_quad(quad)
            }
            for (line, align, top) in &prepaint.lines {
                let at = point(bounds.left(), *top);
                let line_bounds = Bounds::new(at, size(bounds.size.width, line.size(line_height).height));
                line.paint(at, line_height, *align, Some(line_bounds), window, cx)
                    .ok();
            }
            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });

        let model = prepaint.model.take();
        self.input.update(cx, |input, _cx| {
            input.last_lines = model;
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let focused = self.focus_handle.is_focused(window);
        div()
            .id(gpui::ElementId::Name(self.label.clone()))
            .role(gpui::Role::MultilineTextInput)
            .aria_label(self.label.clone())
            .aria_value(self.content.clone())
            .aria_placeholder(self.placeholder.clone())
            .flex()
            .key_context("TextInput")
            // (a tab stop: its handle says so, as every field's)
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::enter))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .when(!self.bare, |d| d.bg(theme.fg.opacity(0.04)).rounded(px(8.)).border_1().border_color(if focused { theme.accent } else { theme.line }))
            .text_color(theme.fg)
            .line_height(px(LINE_HEIGHT))
            .text_size(px(14.67))
            .px(px(12.))
            .py(px(8.))
            .child(div().w_full().child(TextElement { input: cx.entity(), text: self.content.clone() }))
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backspace_at_a_line_start_joins_the_lines() {
        let t = "abc\nسلام";
        let at = 4; // the start of the Persian line
        let prev = prev_boundary(t, at);
        assert_eq!(prev, 3, "the line break is the boundary before");
        let joined = t[..prev].to_owned() + &t[at..];
        assert_eq!(joined, "abcسلام");
        assert_eq!(prev_boundary(t, 0), 0);
    }

    #[test]
    fn line_bounds_per_hard_line() {
        let t = "one\nسلام\n\nend";
        assert_eq!(line_bounds(t, 1), (0, 3));
        assert_eq!(line_bounds(t, 3), (0, 3));
        assert_eq!(line_bounds(t, 4), (4, 12));
        assert_eq!(line_bounds(t, 13), (13, 13));
        assert_eq!(line_bounds(t, t.len()), (14, 17));
    }
}
