//! A small code editor: one buffer, one caret or selection, the lines in view drawn (no soft
//! wrap; long lines scroll sideways), coloured by syntax in the background, grouped undo,
//! and the platform's input handler (IME, dead keys) as loom's text field has. For reviewing
//! what agents wrote and making small edits, not a full IDE: no multi-caret, folding or LSP.
//!
//! shortcut: the buffer is a String with its line starts (an edit costs the file's size);
//! move to a rope if files over a few MB are to be edited (the viewer stops at 4 MB).

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardItem, Context, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, Hsla, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollHandle,
    ShapedLine, SharedString, Style, Task, TextAlign, TextRun, UTF16Selection, Window, actions,
    div, fill, point, prelude::*, px, relative, rgb, size,
};
use loom_proto::blocks::{Run, highlight};

use crate::fonts::MONO;
use crate::theme::Theme;

actions!(
    code_editor,
    [
        Left, Right, Up, Down, SelectLeft, SelectRight, SelectUp, SelectDown, WordLeft, WordRight,
        SelectWordLeft, SelectWordRight, Home, End, SelectHome, SelectEnd, DocStart, DocEnd,
        PageUp, PageDown, Backspace, Delete, DeleteWordLeft, Enter, Tab, SelectAll, Copy, Cut,
        Paste, Undo, Redo
    ]
);

pub fn bind_keys(cx: &mut App) {
    let c = Some("CodeEditor");
    cx.bind_keys([
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("ctrl-left", WordLeft, c),
        KeyBinding::new("ctrl-right", WordRight, c),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new("ctrl-home", DocStart, c),
        KeyBinding::new("ctrl-end", DocEnd, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("tab", Tab, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
        KeyBinding::new("ctrl-y", Redo, c),
    ]);
}

// ---- the buffer: text, lines, edits and undo (no GPUI) ------------------------------------

/// One change: at `start`, `old` became `new`; the selection before it.
#[derive(Clone, Debug, PartialEq)]
struct Edit {
    start: usize,
    old: String,
    new: String,
    sel_before: Range<usize>,
    at: Instant,
}

/// Typing or deleting this soon after the last edit, next to it, is one undo step with it.
const GROUP: Duration = Duration::from_millis(1000);

/// The text, where each line starts, and what undo and redo hold.
#[derive(Default)]
pub struct Buffer {
    text: String,
    starts: Vec<usize>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}

impl Buffer {
    pub fn new(text: &str) -> Buffer {
        let mut b = Buffer { text: text.to_owned(), ..Default::default() };
        b.reindex();
        b
    }

    fn reindex(&mut self) {
        self.starts = std::iter::once(0).chain(self.text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Line `row`'s byte range, its newline left out.
    pub fn line_range(&self, row: usize) -> Range<usize> {
        let start = self.starts[row.min(self.starts.len() - 1)];
        let end = self.starts.get(row + 1).map_or(self.text.len(), |next| next - 1);
        start..end
    }

    pub fn line(&self, row: usize) -> &str {
        &self.text[self.line_range(row)]
    }

    /// The line holding byte `offset`.
    pub fn row_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|s| *s <= offset).saturating_sub(1)
    }

    /// `range` replaced by `new` (the selection was `sel`); the caret after it. Typed or
    /// deleted characters next to the last edit join it as one undo step.
    pub fn edit(&mut self, range: Range<usize>, new: &str, sel: Range<usize>, now: Instant) -> usize {
        let old = self.text[range.clone()].to_owned();
        self.text.replace_range(range.clone(), new);
        self.reindex();
        self.redo.clear();
        let typing = old.is_empty() && !new.contains('\n') && !new.is_empty();
        let deleting = new.is_empty() && !old.contains('\n') && !old.is_empty();
        match self.undo.last_mut() {
            Some(last) if typing && last.old.is_empty() && now.duration_since(last.at) < GROUP && last.start + last.new.len() == range.start => {
                last.new.push_str(new);
                last.at = now;
            }
            Some(last) if deleting && last.new.is_empty() && now.duration_since(last.at) < GROUP && range.end == last.start => {
                last.old.insert_str(0, &old);
                last.start = range.start;
                last.at = now;
            }
            _ => self.undo.push(Edit { start: range.start, old, new: new.to_owned(), sel_before: sel, at: now }),
        }
        range.start + new.len()
    }

    /// The last edit taken back: the selection to restore.
    pub fn undo(&mut self) -> Option<Range<usize>> {
        let e = self.undo.pop()?;
        self.text.replace_range(e.start..e.start + e.new.len(), &e.old);
        self.reindex();
        let sel = e.sel_before.clone();
        self.redo.push(e);
        Some(sel)
    }

    /// The last undone edit made again: the caret after it.
    pub fn redo(&mut self) -> Option<Range<usize>> {
        let mut e = self.redo.pop()?;
        self.text.replace_range(e.start..e.start + e.old.len(), &e.new);
        self.reindex();
        let caret = e.start + e.new.len();
        e.at = Instant::now() - GROUP; // never joins the next edit
        self.undo.push(e);
        Some(caret..caret)
    }

    /// The next match of `query` after `from` (wrapping round), or before it.
    pub fn find(&self, query: &str, from: usize, backwards: bool) -> Option<Range<usize>> {
        if query.is_empty() {
            return None;
        }
        let hits: Vec<usize> = self.text.match_indices(query).map(|(i, _)| i).collect();
        let at = if backwards { hits.iter().rev().find(|i| **i < from).or(hits.last()) } else { hits.iter().find(|i| **i >= from).or(hits.first()) };
        at.map(|i| *i..*i + query.len())
    }
}

/// The char boundary before `offset`, and after it.
fn prev_char(text: &str, offset: usize) -> usize {
    text[..offset].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char(text: &str, offset: usize) -> usize {
    text[offset..].chars().next().map_or(offset, |c| offset + c.len_utf8())
}

/// Where the word before `offset` starts, and where the one after it ends.
fn word_left(text: &str, offset: usize) -> usize {
    let mut at = offset;
    let before: Vec<(usize, char)> = text[..offset].char_indices().collect();
    let mut it = before.into_iter().rev().peekable();
    while let Some((i, c)) = it.peek().copied() {
        if c.is_alphanumeric() || c == '_' { break }
        at = i;
        it.next();
    }
    while let Some((i, c)) = it.peek().copied() {
        if !(c.is_alphanumeric() || c == '_') { break }
        at = i;
        it.next();
    }
    at
}

fn word_right(text: &str, offset: usize) -> usize {
    let mut at = offset;
    let mut it = text[offset..].char_indices().peekable();
    while let Some((_, c)) = it.peek().copied() {
        if c.is_alphanumeric() || c == '_' { break }
        it.next();
        at += c.len_utf8();
    }
    while let Some((_, c)) = it.peek().copied() {
        if !(c.is_alphanumeric() || c == '_') { break }
        it.next();
        at += c.len_utf8();
    }
    at
}

// ---- the editor -----------------------------------------------------------------------------

/// The lines last drawn: where the text starts, the first row drawn, and those rows shaped.
#[derive(Default, Clone)]
struct Drawn {
    origin: Point<Pixels>,
    first: usize,
    lines: Vec<ShapedLine>,
    line_height: Pixels,
}

pub struct CodeEditor {
    pub focus_handle: FocusHandle,
    buffer: Buffer,
    sel: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    lang: String,
    fg: [u8; 3],
    /// Each line's colours (from the last highlight; a line whose text changed since draws
    /// plain until the next one).
    runs: Vec<Vec<Run>>,
    highlighting: Option<Task<()>>,
    /// Unsaved changes.
    pub dirty: bool,
    scroll: ScrollHandle,
    drawn: Drawn,
    /// The caret's x kept across up and down through shorter lines.
    goal_x: Option<Pixels>,
    dragging: bool,
}

impl Focusable for CodeEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

const FONT_SIZE: f32 = 13.5;

impl CodeEditor {
    /// `text`, coloured as `lang` (a file extension); plain text `fg`.
    pub fn new(text: &str, lang: &str, fg: [u8; 3], cx: &mut Context<Self>) -> CodeEditor {
        let mut editor = CodeEditor {
            focus_handle: cx.focus_handle().tab_stop(true),
            buffer: Buffer::new(text),
            sel: 0..0,
            reversed: false,
            marked: None,
            lang: lang.to_owned(),
            fg,
            runs: Vec::new(),
            highlighting: None,
            dirty: false,
            scroll: ScrollHandle::new(),
            drawn: Drawn::default(),
            goal_x: None,
            dragging: false,
        };
        editor.rehighlight(Duration::ZERO, cx);
        editor
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    /// The colours worked out again, `after` this long (edits in between start it over).
    fn rehighlight(&mut self, after: Duration, cx: &mut Context<Self>) {
        let (text, lang, fg) = (self.buffer.text().to_owned(), self.lang.clone(), self.fg);
        let work = cx.background_executor().spawn(async move { highlight(&lang, &text, fg) });
        let timer = cx.background_executor().timer(after);
        self.highlighting = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let runs = work.await;
            this.update(cx, |e, cx| {
                e.runs = runs;
                cx.notify();
            })
            .ok();
        }));
    }

    fn caret(&self) -> usize {
        if self.reversed { self.sel.start } else { self.sel.end }
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let anchor = if self.reversed { self.sel.end } else { self.sel.start };
        if offset < anchor {
            self.sel = offset..anchor;
            self.reversed = true;
        } else {
            self.sel = anchor..offset;
            self.reversed = false;
        }
        self.reveal(offset);
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.sel = offset..offset;
        self.reversed = false;
        self.reveal(offset);
        cx.notify();
    }

    /// `range` replaced by `text`, the caret after it.
    fn replace(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let caret = self.buffer.edit(range, text, self.sel.clone(), Instant::now());
        self.marked = None;
        self.dirty = true;
        self.goal_x = None;
        self.move_to(caret, cx);
        self.rehighlight(Duration::from_millis(250), cx);
    }

    /// Scrolls so the line holding `offset` is in view (and its x, roughly).
    fn reveal(&mut self, offset: usize) {
        let lh = self.line_height();
        let row = self.buffer.row_of(offset);
        let view = self.scroll.bounds();
        if view.size.height <= px(0.) {
            return;
        }
        let mut at = self.scroll.offset();
        let top = lh * row as f32;
        let shown = -at.y;
        if top < shown {
            at.y = -top;
        } else if top + lh > shown + view.size.height {
            at.y = -(top + lh - view.size.height);
        }
        self.scroll.set_offset(at);
    }

    fn line_height(&self) -> Pixels {
        if self.drawn.line_height > px(0.) { self.drawn.line_height } else { px(FONT_SIZE * 1.5) }
    }

    /// The x of byte `offset` on its line, where drawn.
    fn x_of(&self, offset: usize) -> Option<Pixels> {
        let row = self.buffer.row_of(offset);
        let line = self.drawn.lines.get(row.checked_sub(self.drawn.first)?)?;
        Some(line.x_for_index(offset - self.buffer.line_range(row).start))
    }

    /// The byte nearest to `x` on line `row` (drawn), else its end.
    fn offset_at(&self, row: usize, x: Pixels) -> usize {
        let range = self.buffer.line_range(row);
        match row.checked_sub(self.drawn.first).and_then(|i| self.drawn.lines.get(i)) {
            Some(line) => range.start + line.closest_index_for_x(x).min(range.len()),
            None => range.end,
        }
    }

    /// The caret moved `rows` lines up or down, keeping its x.
    fn vertical(&mut self, rows: isize, select: bool, cx: &mut Context<Self>) {
        let caret = self.caret();
        let x = self.goal_x.or_else(|| self.x_of(caret)).unwrap_or_default();
        let row = (self.buffer.row_of(caret) as isize + rows).clamp(0, self.buffer.line_count() as isize - 1) as usize;
        let to = self.offset_at(row, x);
        if select { self.select_to(to, cx) } else { self.move_to(to, cx) }
        self.goal_x = Some(x);
    }

    fn rows_in_view(&self) -> isize {
        ((self.scroll.bounds().size.height / self.line_height()) as isize - 1).max(1)
    }

    fn index_for_point(&self, p: Point<Pixels>) -> usize {
        let lh = self.line_height();
        let local = p - self.drawn.origin;
        let row = ((local.y / lh).floor().max(0.) as usize).min(self.buffer.line_count() - 1);
        self.offset_at(row, local.x)
    }

    /// The next match of `query` (after the selection, or before it), selected and shown.
    pub fn find(&mut self, query: &str, backwards: bool, cx: &mut Context<Self>) -> bool {
        let from = if backwards { self.sel.start } else { self.sel.end };
        match self.buffer.find(query, from, backwards) {
            Some(range) => {
                self.sel = range.clone();
                self.reversed = false;
                self.reveal(range.start);
                cx.notify();
                true
            }
            None => false,
        }
    }

    /// Saved: no unsaved changes now.
    pub fn mark_saved(&mut self, cx: &mut Context<Self>) {
        self.dirty = false;
        cx.notify();
    }

    fn utf16_to_offset(&self, n: usize) -> usize {
        let mut count = 0;
        for (i, c) in self.buffer.text().char_indices() {
            if count >= n {
                return i;
            }
            count += c.len_utf16();
        }
        self.buffer.text().len()
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.buffer.text()[..offset.min(self.buffer.text().len())].encode_utf16().count()
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.utf16_to_offset(r.start)..self.utf16_to_offset(r.end)
    }

    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(r.start)..self.offset_to_utf16(r.end)
    }

    // ---- actions ----

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.sel.is_empty() { prev_char(self.buffer.text(), self.sel.start) } else { self.sel.start };
        self.goal_x = None;
        self.move_to(to, cx);
    }
    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.sel.is_empty() { next_char(self.buffer.text(), self.sel.end) } else { self.sel.end };
        self.goal_x = None;
        self.move_to(to, cx);
    }
    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        let to = prev_char(self.buffer.text(), self.caret());
        self.select_to(to, cx);
    }
    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        let to = next_char(self.buffer.text(), self.caret());
        self.select_to(to, cx);
    }
    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let to = word_left(self.buffer.text(), self.caret());
        self.move_to(to, cx);
    }
    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        let to = word_right(self.buffer.text(), self.caret());
        self.move_to(to, cx);
    }
    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let to = word_left(self.buffer.text(), self.caret());
        self.select_to(to, cx);
    }
    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let to = word_right(self.buffer.text(), self.caret());
        self.select_to(to, cx);
    }
    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, false, cx);
    }
    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, false, cx);
    }
    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, true, cx);
    }
    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, true, cx);
    }
    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows_in_view();
        self.vertical(-rows, false, cx);
    }
    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows_in_view();
        self.vertical(rows, false, cx);
    }
    /// Home: the line's first non-blank character, then its very start.
    fn home_of(&self) -> usize {
        let range = self.buffer.line_range(self.buffer.row_of(self.caret()));
        let line = &self.buffer.text()[range.clone()];
        let indent = range.start + (line.len() - line.trim_start().len());
        if self.caret() == indent { range.start } else { indent }
    }
    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.home_of();
        self.move_to(to, cx);
    }
    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.line_range(self.buffer.row_of(self.caret())).end;
        self.move_to(to, cx);
    }
    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.home_of();
        self.select_to(to, cx);
    }
    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.line_range(self.buffer.row_of(self.caret())).end;
        self.select_to(to, cx);
    }
    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }
    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.text().len();
        self.move_to(to, cx);
    }
    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let range = if self.sel.is_empty() { prev_char(self.buffer.text(), self.sel.start)..self.sel.start } else { self.sel.clone() };
        if !range.is_empty() {
            self.replace(range, "", cx);
        }
    }
    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let range = if self.sel.is_empty() { self.sel.start..next_char(self.buffer.text(), self.sel.start) } else { self.sel.clone() };
        if !range.is_empty() {
            self.replace(range, "", cx);
        }
    }
    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let start = word_left(self.buffer.text(), self.sel.start);
        if start < self.sel.end {
            self.replace(start..self.sel.end, "", cx);
        }
    }
    /// Enter: a new line, indented as the one it is on.
    fn enter(&mut self, _: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        let line = self.buffer.line(self.buffer.row_of(self.sel.start));
        let indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        self.replace(self.sel.clone(), &format!("\n{indent}"), cx);
    }
    /// Tab: a tab where the file indents with tabs, else four spaces.
    fn tab(&mut self, _: &Tab, _: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.buffer.text().lines().any(|l| l.starts_with('\t'));
        self.replace(self.sel.clone(), if tabs { "\t" } else { "    " }, cx);
    }
    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.sel = 0..self.buffer.text().len();
        self.reversed = false;
        cx.notify();
    }
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.sel.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.buffer.text()[self.sel.clone()].to_owned()));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sel.is_empty() {
            self.copy(&Copy, window, cx);
            self.replace(self.sel.clone(), "", cx);
        }
    }
    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.replace(self.sel.clone(), &text.replace("\r\n", "\n"), cx);
        }
    }
    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.buffer.undo() {
            self.sel = sel.clone();
            self.dirty = true;
            self.reveal(sel.start);
            self.rehighlight(Duration::from_millis(250), cx);
            cx.notify();
        }
    }
    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.buffer.redo() {
            self.sel = sel.clone();
            self.dirty = true;
            self.reveal(sel.start);
            self.rehighlight(Duration::from_millis(250), cx);
            cx.notify();
        }
    }

    fn on_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        let at = self.index_for_point(e.position);
        self.goal_x = None;
        if e.click_count >= 2 {
            // A double click: the word under it.
            let text = self.buffer.text();
            self.sel = word_left(text, next_char(text, at).min(text.len()))..word_right(text, at);
            self.reversed = false;
            cx.notify();
            return;
        }
        if e.modifiers.shift { self.select_to(at, cx) } else { self.move_to(at, cx) }
        self.dragging = true;
    }
    fn on_mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            let at = self.index_for_point(e.position);
            self.select_to(at, cx);
        }
    }
    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.dragging = false;
    }

    /// Line `row`'s runs: its colours when they still fit its text, else one plain run.
    fn runs_for(&self, row: usize, text: &str, theme: &Theme) -> Vec<TextRun> {
        let font = gpui::Font { family: MONO.into(), ..Default::default() };
        let plain = |len: usize, color: Hsla| TextRun { len, font: font.clone(), color, background_color: None, underline: None, strikethrough: None };
        match self.runs.get(row).filter(|r| r.iter().map(|r| r.text.len()).sum::<usize>() == text.len() && !r.is_empty()) {
            Some(runs) => runs
                .iter()
                .filter(|r| !r.text.is_empty())
                .map(|r| TextRun {
                    len: r.text.len(),
                    font: gpui::Font { family: MONO.into(), weight: if r.bold { gpui::FontWeight::BOLD } else { gpui::FontWeight::NORMAL }, style: if r.italic { gpui::FontStyle::Italic } else { gpui::FontStyle::Normal }, ..Default::default() },
                    color: rgb(u32::from(r.rgb[0]) << 16 | u32::from(r.rgb[1]) << 8 | u32::from(r.rgb[2])).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                })
                .collect(),
            None if text.is_empty() => Vec::new(),
            None => vec![plain(text.len(), theme.fg)],
        }
    }
}

impl EntityInputHandler for CodeEditor {
    fn text_for_range(&mut self, range_utf16: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual.replace(self.range_to_utf16(&range));
        Some(self.buffer.text()[range].to_owned())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.sel), reversed: self.reversed })
    }

    fn set_selected_text_range(&mut self, range_utf16: Range<usize>, _: &mut Window, cx: &mut Context<Self>) {
        self.sel = self.range_from_utf16(&range_utf16);
        self.reversed = false;
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.offset_to_utf16(self.buffer.text().len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range_utf16: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let range = range_utf16.map(|r| self.range_from_utf16(&r)).or(self.marked.clone()).unwrap_or(self.sel.clone());
        self.replace(range, text, cx);
    }

    fn replace_and_mark_text_in_range(&mut self, range_utf16: Option<Range<usize>>, text: &str, selected_utf16: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        let range = range_utf16.map(|r| self.range_from_utf16(&r)).or(self.marked.clone()).unwrap_or(self.sel.clone());
        let start = range.start;
        self.replace(range, text, cx);
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
        if let Some(sel) = selected_utf16 {
            let base = self.offset_to_utf16(start);
            self.sel = self.range_from_utf16(&(base + sel.start..base + sel.end));
        }
        cx.notify();
    }

    fn bounds_for_range(&mut self, range_utf16: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let lh = self.line_height();
        let row = self.buffer.row_of(range.start);
        let x = self.x_of(range.start)?;
        let top = self.drawn.origin.y + lh * row as f32;
        Some(Bounds::new(point(self.drawn.origin.x + x, top), size(px(2.), lh)))
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.offset_to_utf16(self.index_for_point(p)))
    }
}

impl Render for CodeEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div()
            .id("code-editor")
            .key_context("CodeEditor")
            .track_focus(&self.focus_handle)
            .role(gpui::Role::MultilineTextInput)
            .aria_label("File")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .bg(theme.window)
            .cursor_text()
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(Lines { editor: cx.entity() })
    }
}

/// The editor's lines: as tall as all of them, only those in view shaped and painted.
struct Lines {
    editor: Entity<CodeEditor>,
}

struct Prepainted {
    drawn: Drawn,
    gutter: Vec<(Point<Pixels>, ShapedLine)>,
    selection: Vec<Bounds<Pixels>>,
    cursor: Option<Bounds<Pixels>>,
}

impl Element for Lines {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let e = self.editor.read(cx);
        let lh = px(FONT_SIZE * 1.5);
        let longest = (0..e.buffer.line_count()).map(|r| e.buffer.line(r).chars().count()).max().unwrap_or(0);
        let digits = e.buffer.line_count().to_string().len();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        // Wide enough for the longest line (sideways scrolling), tall enough for all of them.
        style.min_size.width = px((longest + digits + 4) as f32 * FONT_SIZE * 0.62).into();
        style.size.height = (lh * e.buffer.line_count() as f32 + px(FONT_SIZE * 4.)).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Prepainted {
        let theme = Theme::of(cx);
        let e = self.editor.read(cx);
        let font_size = px(FONT_SIZE);
        let lh = px(FONT_SIZE * 1.5);
        let digits = e.buffer.line_count().to_string().len();
        let gutter_w = px((digits + 2) as f32 * FONT_SIZE * 0.62);
        let origin = point(bounds.origin.x + gutter_w, bounds.origin.y + px(4.));
        // The rows the window shows of this element.
        let view = window.content_mask().bounds;
        let first = (((view.top() - origin.y) / lh).floor().max(0.)) as usize;
        let last = ((((view.bottom() - origin.y) / lh).ceil().max(0.)) as usize).min(e.buffer.line_count());
        let first = first.min(last);
        let quiet_run = |len| TextRun { len, font: gpui::Font { family: MONO.into(), ..Default::default() }, color: theme.quiet, background_color: None, underline: None, strikethrough: None };
        let mut lines = Vec::new();
        let mut gutter = Vec::new();
        for row in first..last {
            // shortcut: a tab is drawn as the font draws it (no tab stops); expand tabs with an
            // offset map if tab-indented files look wrong.
            let text = e.buffer.line(row).to_owned();
            let runs = e.runs_for(row, &text, &theme);
            lines.push(window.text_system().shape_line(SharedString::from(text), font_size, &runs, None));
            let number = SharedString::from((row + 1).to_string());
            let len = number.len();
            gutter.push((point(bounds.origin.x + px(6.), origin.y + lh * row as f32), window.text_system().shape_line(number, font_size, &[quiet_run(len)], None)));
        }
        let drawn = Drawn { origin, first, lines, line_height: lh };
        // Where the selection and caret go (on drawn lines only).
        let x_at = |offset: usize| -> Option<Pixels> {
            let row = e.buffer.row_of(offset);
            let line = drawn.lines.get(row.checked_sub(first)?)?;
            Some(line.x_for_index(offset - e.buffer.line_range(row).start))
        };
        let mut selection = Vec::new();
        if !e.sel.is_empty() {
            let (a, b) = (e.buffer.row_of(e.sel.start), e.buffer.row_of(e.sel.end));
            for row in a.max(first)..=b.min(last.saturating_sub(1)) {
                let range = e.buffer.line_range(row);
                let x0 = if row == a { x_at(e.sel.start).unwrap_or_default() } else { px(0.) };
                let x1 = if row == b { x_at(e.sel.end).unwrap_or_default() } else { x_at(range.end).unwrap_or_default() + px(FONT_SIZE * 0.5) };
                selection.push(Bounds::from_corners(point(origin.x + x0, origin.y + lh * row as f32), point(origin.x + x1, origin.y + lh * (row + 1) as f32)));
            }
        }
        let caret = e.caret();
        let cursor = x_at(caret).map(|x| Bounds::new(point(origin.x + x, origin.y + lh * e.buffer.row_of(caret) as f32), size(px(2.), lh)));
        Prepainted { drawn, gutter, selection, cursor }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), p: &mut Prepainted, window: &mut Window, cx: &mut App) {
        let theme = Theme::of(cx);
        let focus = self.editor.read(cx).focus_handle.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.editor.clone()), cx);
        let lh = p.drawn.line_height;
        for b in &p.selection {
            window.paint_quad(fill(*b, theme.accent.opacity(0.28)));
        }
        for (at, number) in &p.gutter {
            let _ = number.paint(*at, lh, TextAlign::Left, None, window, cx);
        }
        for (i, line) in p.drawn.lines.iter().enumerate() {
            let at = point(p.drawn.origin.x, p.drawn.origin.y + lh * (p.drawn.first + i) as f32);
            let _ = line.paint(at, lh, TextAlign::Left, None, window, cx);
        }
        if focus.is_focused(window)
            && let Some(c) = p.cursor
        {
            window.paint_quad(fill(c, theme.accent));
        }
        let drawn = std::mem::take(&mut p.drawn);
        self.editor.update(cx, |e, _| e.drawn = drawn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_rows_follow_the_text() {
        let b = Buffer::new("one\ntwo\n\nfour");
        assert_eq!(b.line_count(), 4);
        assert_eq!((b.line(1), b.line(2), b.line(3)), ("two", "", "four"));
        assert_eq!((b.row_of(0), b.row_of(4), b.row_of(8), b.row_of(13)), (0, 1, 2, 3));
    }

    #[test]
    fn typing_is_one_undo_step_and_redo_brings_it_back() {
        let mut b = Buffer::new("fn x");
        let t = Instant::now();
        let mut at = 4;
        for c in ["(", ")", " ", "{"] {
            at = b.edit(at..at, c, at..at, t);
        }
        assert_eq!(b.text(), "fn x() {");
        assert_eq!(b.undo(), Some(4..4));
        assert_eq!(b.text(), "fn x");
        assert_eq!(b.redo(), Some(8..8));
        assert_eq!(b.text(), "fn x() {");
        // A new line ends the step: it undoes on its own.
        b.edit(8..8, "\n", 8..8, t);
        b.undo();
        assert_eq!(b.text(), "fn x() {");
    }

    #[test]
    fn backspacing_is_one_undo_step() {
        let mut b = Buffer::new("hello");
        let t = Instant::now();
        b.edit(4..5, "", 5..5, t);
        b.edit(3..4, "", 4..4, t);
        assert_eq!(b.text(), "hel");
        b.undo();
        assert_eq!(b.text(), "hello");
    }

    #[test]
    fn find_wraps_round_both_ways() {
        let b = Buffer::new("a x b x c");
        assert_eq!(b.find("x", 0, false), Some(2..3));
        assert_eq!(b.find("x", 3, false), Some(6..7));
        assert_eq!(b.find("x", 7, false), Some(2..3), "wraps to the first");
        assert_eq!(b.find("x", 2, true), Some(6..7), "wraps to the last");
        assert_eq!(b.find("", 0, false), None);
    }

    #[test]
    fn words_end_at_punctuation() {
        let t = "let foo_bar = baz;";
        assert_eq!(word_right(t, 0), 3);
        assert_eq!(word_right(t, 3), 11);
        assert_eq!(word_left(t, 11), 4);
        assert_eq!(word_left(t, 4), 0);
    }
}
