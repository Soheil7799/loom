//! A scratch terminal (Ctrl+`): the user's shell in the project's folder, on a pty, its screen
//! kept by Ghostty's libghostty-vt and drawn as a grid of cells. Every libghostty call sits in
//! `Screen` (the one place to change if the engine ever is alacritty_terminal instead).
//!
//! Dragging selects cells; Ctrl+Shift+C copies them (the whole screen when none are). A
//! program that asks for the mouse (vim, htop) gets its clicks and wheel instead; Shift held
//! selects anyway. On the alternate screen without that, the wheel sends arrow keys (less).
//!
//! A wide character (CJK, emoji) keeps its two cells: libghostty puts a spacer cell after it,
//! drawn as a space, and the glyph spills over it.
//! The selection's ends are libghostty's tracked cells: they stay on their text as output
//! scrolls it, and copying (libghostty's formatter) joins wrapped lines back.

use std::io::{Read, Write};
use std::path::Path;

use gpui::{
    App, Bounds, ClipboardItem, Context, Element, ElementId, Entity, FocusHandle, Focusable, GlobalElementId, Hsla, KeyBinding, KeyDownEvent, LayoutId, NoAction, Pixels, Point, Role,
    ScrollEvent, ShapedLine, SharedString, Style, Task, TextAlign, TextRun, Window, actions, div, fill, point, prelude::*, px, relative, rgb, size,
};
use ghostty_vt::{RenderState, Terminal as Vt, TerminalOptions};
use loom_ui::fonts::MONO;
use loom_ui::theme::Theme;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

actions!(terminal, [Paste, Copy]);

/// The terminal's keys: paste, and the window's keys it must not take (they go to the shell).
pub fn bind_keys(cx: &mut App) {
    let c = Some("Terminal");
    cx.bind_keys([KeyBinding::new("ctrl-shift-v", Paste, c), KeyBinding::new("ctrl-shift-c", Copy, c)]);
    // A shell reads these itself (Ctrl+W deletes a word, Tab completes…): the window's own
    // bindings for them are switched off inside the terminal.
    let shells: [&'static str; 31] = [
        "tab", "shift-tab", "escape", "ctrl-w", "ctrl-shift-w", "ctrl-n", "ctrl-k", "ctrl-e", "ctrl-p", "ctrl-i", "ctrl-o", "ctrl-b", "ctrl-l", "ctrl-f", "ctrl-a", "ctrl-c", "ctrl-v", "ctrl-z", "ctrl-1",
        "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8", "ctrl-9", "alt-up", "alt-down", "ctrl-/", "ctrl-tab",
    ];
    cx.bind_keys(shells.iter().map(|k| KeyBinding::new(k, NoAction, c)));
}

/// One drawn cell run: text (one char per cell), its colour, background, bold, italic.
#[derive(Clone)]
struct Run {
    text: String,
    fg: Hsla,
    bg: Option<Hsla>,
    bold: bool,
    italic: bool,
}

/// A cell of the screen: (column, row).
type CursorAt = (u16, u16);

/// The screen as libghostty keeps it, and what the shell's keys become.
struct Screen {
    vt: Vt,
    render: RenderState,
    rows: ghostty_vt::render::RowIterator,
    cells: ghostty_vt::render::CellIterator,
    keys: ghostty_vt::key::Encoder,
    mouse: ghostty_vt::mouse::Encoder,
    /// The selection's ends, where the drag began and where it is.
    selection: Option<(ghostty_vt::screen::TrackedGridRef, ghostty_vt::screen::TrackedGridRef)>,
}

/// A colour of libghostty's as GPUI's.
fn colour(c: ghostty_vt::style::RgbColor) -> Hsla {
    rgb(u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)).into()
}

/// The 16 ANSI colours on a light theme: each at least 4.5:1 on a light pane (Ghostty's own
/// are for a dark one: its yellow and white vanish on linen). From GitHub's light terminal.
const LIGHT_ANSI: [[u8; 3]; 16] = [
    [0x24, 0x29, 0x2f], [0xb4, 0x23, 0x18], [0x1a, 0x7f, 0x37], [0x7d, 0x4e, 0x00], [0x05, 0x50, 0xae], [0x82, 0x50, 0xdf], [0x0a, 0x6b, 0x7c], [0x57, 0x60, 0x6a],
    [0x42, 0x4a, 0x53], [0xa4, 0x0e, 0x26], [0x11, 0x63, 0x29], [0x6e, 0x4b, 0x00], [0x03, 0x49, 0xb4], [0x66, 0x39, 0xba], [0x08, 0x5c, 0x6a], [0x1f, 0x23, 0x28],
];

/// A colour of GPUI's as libghostty's.
fn ghostty_rgb(c: Hsla) -> ghostty_vt::style::RgbColor {
    let c = c.to_rgb();
    let byte = |v: f32| (v * 255.0).round() as u8;
    ghostty_vt::style::RgbColor { r: byte(c.r), g: byte(c.g), b: byte(c.b) }
}

impl Screen {
    /// The theme's text and background as the terminal's own (what a program's "default"
    /// colour is), and on a light theme ANSI colours that read on it; only when they changed.
    fn set_colours(&mut self, fg: Hsla, bg: Hsla) {
        let (fg, bg) = (ghostty_rgb(fg), ghostty_rgb(bg));
        if self.vt.default_fg_color().ok().flatten() == Some(fg) && self.vt.default_bg_color().ok().flatten() == Some(bg) {
            return;
        }
        let light = loom_proto::palette::contrast([bg.r, bg.g, bg.b], [0; 3]) > loom_proto::palette::contrast([bg.r, bg.g, bg.b], [255; 3]);
        let palette = light.then(|| {
            let mut p = ghostty_vt::style::Palette::default();
            for (i, [r, g, b]) in LIGHT_ANSI.into_iter().enumerate() {
                p.0[i] = ghostty_vt::style::RgbColor { r, g, b };
            }
            p
        });
        let _ = self.vt.set_default_fg_color(Some(fg)).and_then(|vt| vt.set_default_bg_color(Some(bg))).and_then(|vt| vt.set_default_color_palette(palette));
        // Asked (CSI ? 996 n), a program learns which: some pick their colours by it.
        self.vt.set_color_scheme(Some(if light { ghostty_vt::terminal::ColorScheme::Light } else { ghostty_vt::terminal::ColorScheme::Dark }));
    }

    fn new(cols: u16, rows: u16) -> Result<Screen, String> {
        let e = |e: ghostty_vt::Error| e.to_string();
        Ok(Screen {
            vt: Vt::new(TerminalOptions { cols, rows, ..Default::default() }).map_err(e)?,
            render: RenderState::new().map_err(e)?,
            rows: ghostty_vt::render::RowIterator::new().map_err(e)?,
            cells: ghostty_vt::render::CellIterator::new().map_err(e)?,
            keys: ghostty_vt::key::Encoder::new().map_err(e)?,
            mouse: ghostty_vt::mouse::Encoder::new().map_err(e)?,
            selection: None,
        })
    }

    /// The shell's output read; what the terminal answers back (queries), and its new title.
    fn feed(&mut self, bytes: &[u8]) -> (Vec<u8>, Option<String>) {
        self.vt.vt_write(bytes);
        let (mut back, mut title) = (Vec::new(), None);
        for event in self.vt.events() {
            match event {
                ghostty_vt::Event::PtyWrite(b) => back.extend(b),
                ghostty_vt::Event::TitleChanged(t) => title = Some(t),
                _ => {}
            }
        }
        (back, title)
    }

    fn size(&self) -> (u16, u16) {
        (self.vt.cols().unwrap_or(80), self.vt.rows().unwrap_or(24))
    }

    fn resize(&mut self, cols: u16, rows: u16, cell: (u32, u32)) {
        let _ = self.vt.resize(cols, rows, cell.0, cell.1);
    }

    fn scroll(&mut self, lines: isize) {
        self.vt.scroll_viewport(ghostty_vt::terminal::ScrollViewport::Delta(lines));
    }

    /// A selection begun at cell `at` (column, row of the view).
    fn select_from(&mut self, at: (u16, u16)) {
        let point = || ghostty_vt::terminal::Point::Viewport(ghostty_vt::terminal::PointCoordinate { x: at.0, y: u32::from(at.1) });
        self.selection = self.vt.track_grid_ref(point()).ok().zip(self.vt.track_grid_ref(point()).ok());
    }

    /// The selection's moving end taken to cell `at`.
    fn select_to(&mut self, at: (u16, u16)) {
        if let Some((_, end)) = &mut self.selection {
            let _ = end.set(&mut self.vt, ghostty_vt::terminal::Point::Viewport(ghostty_vt::terminal::PointCoordinate { x: at.0, y: u32::from(at.1) }));
        }
    }

    /// Both ends of the selection (column, row of the whole screen, scrollback included).
    fn selection_ends(&self) -> Option<((u16, u32), (u16, u32))> {
        let (a, b) = self.selection.as_ref()?;
        let at = |t: &ghostty_vt::screen::TrackedGridRef| t.point(ghostty_vt::terminal::PointSpace::Screen).ok().flatten().map(|p| (p.x, p.y));
        Some((at(a)?, at(b)?))
    }

    /// The selected columns of each row in view: (row, first column, last column).
    fn selected_spans(&self) -> Vec<(u16, u16, u16)> {
        let Some(ends) = self.selection_ends() else { return Vec::new() };
        let origin = ghostty_vt::terminal::Point::Viewport(ghostty_vt::terminal::PointCoordinate { x: 0, y: 0 });
        let Some(top) = self.vt.grid_ref(origin).ok().and_then(|g| self.vt.point_from_grid_ref(&g, ghostty_vt::terminal::PointSpace::Screen).ok().flatten()) else { return Vec::new() };
        let (cols, rows) = self.size();
        spans(ends, cols, top.y, rows)
    }

    /// The selected text, wrapped lines joined and line ends trimmed (None: nothing selected).
    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection.as_ref()?;
        let sel = ghostty_vt::selection::Selection::new(a.snapshot(&self.vt).ok()??, b.snapshot(&self.vt).ok()??, false);
        let sel = sel.to_ordered(&self.vt, ghostty_vt::selection::Order::Forward).ok()?;
        let bytes = self.vt.format_selection_alloc(ghostty_vt::selection::FormatOptions::new().with_selection(&sel).with_unwrap(true).with_trim(true)).ok()??;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Whether the program running asks for mouse events.
    fn wants_mouse(&self) -> bool {
        use ghostty_vt::terminal::Mode;
        [Mode::X10_MOUSE, Mode::NORMAL_MOUSE, Mode::BUTTON_MOUSE, Mode::ANY_MOUSE].iter().any(|m| self.vt.mode(*m).unwrap_or(false))
    }

    fn alt_screen(&self) -> bool {
        use ghostty_vt::terminal::Mode;
        [Mode::ALT_SCREEN, Mode::ALT_SCREEN_SAVE, Mode::ALT_SCREEN_LEGACY].iter().any(|m| self.vt.mode(*m).unwrap_or(false))
    }

    /// A mouse event on cell `at` (column, row) as the bytes the program reads, in the format
    /// it asked for; empty when it asked for none of this kind.
    fn encode_mouse(&mut self, action: ghostty_vt::mouse::Action, button: Option<ghostty_vt::mouse::Button>, at: (u16, u16), m: &gpui::Modifiers, pressed: bool) -> Vec<u8> {
        use ghostty_vt::key::Mods;
        use ghostty_vt::mouse::{EncoderSize, Event, Position};
        let (cols, rows) = self.size();
        // Whole-pixel cells of 10 × 20, the event at a cell's middle: the encoder only needs
        // to find the cell again (pixel formats get these pixels, close enough).
        let (cw, ch) = (10u32, 20u32);
        let mut mods = Mods::empty();
        mods.set(Mods::SHIFT, m.shift);
        mods.set(Mods::CTRL, m.control);
        mods.set(Mods::ALT, m.alt);
        let Ok(mut event) = Event::new() else { return Vec::new() };
        event.set_action(action).set_button(button).set_mods(mods).set_position(Position { x: (u32::from(at.0) * cw + cw / 2) as f32, y: (u32::from(at.1) * ch + ch / 2) as f32 });
        self.mouse.set_options_from_terminal(&self.vt).set_any_button_pressed(pressed).set_track_last_cell(true).set_size(EncoderSize {
            screen_width: u32::from(cols) * cw,
            screen_height: u32::from(rows) * ch,
            cell_width: cw,
            cell_height: ch,
            padding_top: 0,
            padding_bottom: 0,
            padding_right: 0,
            padding_left: 0,
        });
        let mut out = Vec::new();
        let _ = self.mouse.encode_to_vec(&event, &mut out);
        out
    }

    fn bracketed_paste(&self) -> bool {
        self.vt.mode(ghostty_vt::terminal::Mode::BRACKETED_PASTE).unwrap_or(false)
    }

    /// The rows in view as runs of cells of one look, the cursor's cell (when shown), and
    /// the default background.
    fn snapshot(&mut self, fallback_fg: Hsla) -> (Vec<Vec<Run>>, Option<CursorAt>, Option<Hsla>) {
        let Screen { vt, render, rows, cells, .. } = self;
        let Ok(snap) = render.update(vt) else { return (Vec::new(), None, None) };
        let colors = snap.colors().ok();
        let default_fg = colors.as_ref().map_or(fallback_fg, |c| colour(c.foreground));
        let cursor = snap.cursor_visible().unwrap_or(false).then(|| snap.cursor_viewport().ok().flatten()).flatten().map(|c| (c.x, c.y));
        let mut out = Vec::new();
        if let Ok(mut row_it) = rows.update(&snap) {
            while let Some(row) = row_it.next() {
                let mut runs: Vec<Run> = Vec::new();
                if let Ok(mut cell_it) = cells.update(row) {
                    while let Some(cell) = cell_it.next() {
                        let style = cell.style().ok();
                        let mut fg = cell.fg_color().ok().flatten().map_or(default_fg, colour);
                        let mut bg = cell.bg_color().ok().flatten().map(colour);
                        if style.as_ref().is_some_and(|s| s.inverse) {
                            let back = bg.unwrap_or(colors.as_ref().map_or(gpui::black(), |c| colour(c.background)));
                            bg = Some(fg);
                            fg = back;
                        }
                        if style.as_ref().is_some_and(|s| s.faint) {
                            fg = fg.opacity(0.6);
                        }
                        let graphemes = cell.graphemes().unwrap_or_default();
                        let ch: String = if graphemes.is_empty() { " ".into() } else { graphemes.into_iter().collect() };
                        let (bold, italic) = style.as_ref().map_or((false, false), |s| (s.bold, s.italic));
                        match runs.last_mut() {
                            Some(r) if r.fg == fg && r.bg == bg && r.bold == bold && r.italic == italic => r.text.push_str(&ch),
                            _ => runs.push(Run { text: ch, fg, bg, bold, italic }),
                        }
                    }
                }
                out.push(runs);
            }
        }
        (out, cursor, colors.map(|c| colour(c.background)))
    }

    /// A key pressed, as the bytes the shell reads (libghostty's encoder, with the terminal's
    /// modes); None for a key it doesn't know.
    fn encode(&mut self, key: &str, text: Option<&str>, m: &gpui::Modifiers) -> Option<Vec<u8>> {
        use ghostty_vt::key::{Action, Event, Key, Mods};
        let named = match key {
            "enter" => Key::Enter,
            "backspace" => Key::Backspace,
            "tab" => Key::Tab,
            "escape" => Key::Escape,
            "space" => Key::Space,
            "up" => Key::ArrowUp,
            "down" => Key::ArrowDown,
            "left" => Key::ArrowLeft,
            "right" => Key::ArrowRight,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "delete" => Key::Delete,
            "insert" => Key::Insert,
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_lowercase() => Key::try_from(Key::A as i32 + i32::from(k.as_bytes()[0] - b'a')).ok()?,
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() => Key::try_from(Key::Digit0 as i32 + i32::from(k.as_bytes()[0] - b'0')).ok()?,
            k if k.starts_with('f') && k[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) => Key::try_from(Key::F1 as i32 + i32::from(k[1..].parse::<u8>().ok()? - 1)).ok()?,
            _ => Key::Unidentified,
        };
        // Shift+Enter is Enter to a shell (an encoded one would print as junk at a prompt).
        if named == Key::Enter && !m.control && !m.alt {
            return Some(b"\r".to_vec());
        }
        let mut mods = Mods::empty();
        mods.set(Mods::SHIFT, m.shift);
        mods.set(Mods::CTRL, m.control);
        mods.set(Mods::ALT, m.alt);
        mods.set(Mods::SUPER, m.platform);
        let mut event = Event::new().ok()?;
        event.set_action(Action::Press).set_key(named).set_mods(mods);
        // What it types (none with Ctrl: the encoder makes the control code).
        let typed = text.filter(|t| !t.is_empty() && !m.control);
        if let Some(t) = typed {
            event.set_utf8(Some(t));
            if let Some(c) = key.chars().next().filter(|_| key.chars().count() == 1) {
                event.set_unshifted_codepoint(c);
            }
        } else if let Some(c) = key.chars().next().filter(|_| key.chars().count() == 1) {
            event.set_unshifted_codepoint(c);
        }
        if named == Key::Unidentified && typed.is_none() {
            return None;
        }
        self.keys.set_options_from_terminal(&self.vt);
        let mut out = Vec::new();
        self.keys.encode_to_vec(&event, &mut out).ok()?;
        if out.is_empty() {
            // A character the encoder left to the text (a key of another layout).
            out.extend(typed?.as_bytes());
        }
        Some(out)
    }
}

pub struct Terminal {
    pub focus_handle: FocusHandle,
    screen: Screen,
    /// What goes to the shell (its writer thread).
    to_shell: std::sync::mpsc::Sender<Vec<u8>>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    pub title: String,
    pub exited: bool,
    /// A cell's size as last measured, and where the grid's first cell was drawn.
    cell: (Pixels, Pixels),
    origin: Point<Pixels>,
    _read: Task<()>,
}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

const FONT_SIZE: f32 = 13.;

/// The terminal font setting as loomd last said (set by the window as settings change).
pub struct TerminalFont(pub String);

impl gpui::Global for TerminalFont {}

thread_local! {
    /// The setting last read and its font, so a frame only compares a string.
    static FONT: std::cell::RefCell<(String, gpui::Font, f32)> = std::cell::RefCell::new({
        let spec = loom_core::settings::get().terminal_font;
        let (font, size) = font_setting(&spec);
        (spec, font, size)
    });
}

/// The terminal font now, worked out again only when the setting changed.
fn current_font(cx: &App) -> (gpui::Font, f32) {
    FONT.with(|f| {
        let mut f = f.borrow_mut();
        if let Some(spec) = cx.try_global::<TerminalFont>().map(|t| t.0.as_str())
            && spec != f.0
        {
            let (font, size) = font_setting(spec);
            *f = (spec.to_owned(), font, size);
        }
        (f.1.clone(), f.2)
    })
}

/// The terminal font setting ("JetBrains Mono, Vazirmatn 10": families, the first one's,
/// then the size in points) as a font with its fallbacks (Vazirmatn always among them, for
/// Persian) and its size in pixels.
fn font_setting(spec: &str) -> (gpui::Font, f32) {
    let spec = spec.trim();
    let (names, size) = match spec.rsplit_once(' ').and_then(|(names, size)| Some((names, size.parse::<f32>().ok().filter(|s| *s > 0.)?))) {
        Some((names, points)) => (names, points * 4. / 3.),
        None => (spec, FONT_SIZE),
    };
    let mut families: Vec<String> = names.split(',').map(|f| f.trim().to_owned()).filter(|f| !f.is_empty()).collect();
    if families.is_empty() {
        families.push(MONO.to_owned());
    }
    let first = families.remove(0);
    if !families.iter().any(|f| f == loom_ui::fonts::PERSIAN) {
        families.push(loom_ui::fonts::PERSIAN.to_owned());
    }
    let font = gpui::Font { family: first.into(), fallbacks: Some(gpui::FontFallbacks::from_fonts(families)), ..Default::default() };
    (font, size.clamp(6., 48.))
}

/// A shell started on a pty, not yet a view: its pty, process, output and input.
pub struct Started {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    screen: Screen,
}

/// The user's shell started in `cwd`, on a pty (TERM xterm-256color), 80 × 24 until drawn.
pub fn start(cwd: &Path) -> Result<Started, String> {
    if !cwd.is_dir() {
        return Err(format!("{} is not a folder", cwd.display()));
    }
    let (cols, rows) = (80u16, 24u16);
    let pair = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).map_err(|e| e.to_string())?;
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/bash".into());
    let mut cmd = CommandBuilder::new(&shell);
    cmd.cwd(cwd);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);
    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    Ok(Started { master: pair.master, child, reader, writer, screen: Screen::new(cols, rows)? })
}

impl Terminal {
    /// The view of a started shell.
    pub fn new(started: Started, cx: &mut Context<Self>) -> Terminal {
        let Started { master, child, mut reader, mut writer, screen } = started;
        let (to_shell, from_window) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(bytes) = from_window.recv() {
                if writer.write_all(&bytes).and_then(|()| writer.flush()).is_err() {
                    break;
                }
            }
        });
        // The shell's output, read on a thread of its own and fed to the screen here.
        let (out, output) = async_channel::unbounded::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || out.send_blocking(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let read = cx.spawn(async move |this, cx| {
            while let Ok(mut bytes) = output.recv().await {
                // What else came meanwhile, fed in one go (one frame for a burst).
                while let Ok(more) = output.try_recv() {
                    bytes.extend(more);
                }
                if this.update(cx, |t, cx| t.feed(&bytes, cx)).is_err() {
                    return;
                }
            }
            this.update(cx, |t, cx| {
                t.exited = true;
                cx.notify();
            })
            .ok();
        });
        Terminal {
            focus_handle: cx.focus_handle().tab_stop(true),
            screen,
            to_shell,
            master,
            child,
            title: String::new(),
            exited: false,
            cell: (px(FONT_SIZE * 0.6), px((FONT_SIZE * 1.35).round())),
            origin: Point::default(),
            _read: read,
        }
    }

    fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let (back, title) = self.screen.feed(bytes);
        if !back.is_empty() {
            let _ = self.to_shell.send(back);
        }
        if let Some(t) = title {
            self.title = t;
        }
        cx.notify();
    }

    fn write(&mut self, bytes: Vec<u8>) {
        let _ = self.to_shell.send(bytes);
        self.screen.selection = None;
        // Typing brings the view back to the prompt.
        self.screen.vt.scroll_viewport(ghostty_vt::terminal::ScrollViewport::Bottom);
    }

    /// The grid fits `cols` × `rows` cells of `cell` size now: the screen and the pty told.
    fn fit(&mut self, cols: u16, rows: u16, cell: (Pixels, Pixels)) {
        self.cell = cell;
        if (cols, rows) != self.screen.size() && cols > 1 && rows > 1 {
            self.screen.resize(cols, rows, (f32::from(cell.0) as u32, f32::from(cell.1) as u32));
            let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if let Some(bytes) = self.screen.encode(&k.key, k.key_char.as_deref(), &k.modifiers) {
            self.write(bytes);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        self.paste_text(text);
    }

    /// `text` typed into the shell as one paste.
    fn paste_text(&mut self, text: String) {
        // A pasted text's own end-of-paste mark would let it run commands: taken out.
        let text = text.replace("\x1b[201~", "").replace("\r\n", "\r").replace('\n', "\r");
        let bytes = if self.screen.bracketed_paste() { format!("\x1b[200~{text}\x1b[201~") } else { text };
        self.write(bytes.into_bytes());
    }

    /// Ctrl+Shift+C: the selected cells copied, or the whole screen when none are.
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.screen.selected_text().unwrap_or_else(|| {
            let (rows, _, _) = self.screen.snapshot(gpui::white());
            let rows: Vec<String> = rows.iter().map(|r| r.iter().map(|run| run.text.as_str()).collect::<String>().trim_end().to_owned()).collect();
            rows.join("\n").trim_end().to_owned()
        });
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// The cell under a point of the window (clamped to the grid).
    fn cell_at(&self, at: Point<Pixels>) -> (u16, u16) {
        let (cols, rows) = self.screen.size();
        let x = (f32::from(at.x - self.origin.x) / f32::from(self.cell.0)).floor().clamp(0., f32::from(cols - 1));
        let y = (f32::from(at.y - self.origin.y) / f32::from(self.cell.1)).floor().clamp(0., f32::from(rows - 1));
        (x as u16, y as u16)
    }

    /// A mouse event handed to the program when it asked for the mouse (and Shift isn't
    /// held); false when it goes to loom's own selection instead.
    #[allow(clippy::wrong_self_convention)] // ("to" as in sent to, not a conversion)
    fn to_program(&mut self, action: ghostty_vt::mouse::Action, button: Option<gpui::MouseButton>, at: Point<Pixels>, m: &gpui::Modifiers, pressed: bool) -> bool {
        use ghostty_vt::mouse::Button;
        if m.shift || !self.screen.wants_mouse() {
            return false;
        }
        let button = button.map(|b| match b {
            gpui::MouseButton::Left => Button::Left,
            gpui::MouseButton::Right => Button::Right,
            gpui::MouseButton::Middle => Button::Middle,
            _ => Button::Unknown,
        });
        let bytes = self.screen.encode_mouse(action, button, self.cell_at(at), m, pressed);
        if !bytes.is_empty() {
            let _ = self.to_shell.send(bytes);
        }
        self.screen.selection = None;
        true
    }

    fn on_scroll(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let lines = (f32::from(e.delta.pixel_delta(self.cell.1).y) / f32::from(self.cell.1)).round() as isize;
        if lines == 0 {
            return;
        }
        // Up is a positive delta: wheel button 4 (or the up arrow), as many as lines.
        if !e.modifiers.shift && self.screen.wants_mouse() {
            let button = if lines > 0 { ghostty_vt::mouse::Button::Four } else { ghostty_vt::mouse::Button::Five };
            let at = self.cell_at(e.position);
            for _ in 0..lines.unsigned_abs() {
                let bytes = self.screen.encode_mouse(ghostty_vt::mouse::Action::Press, Some(button), at, &e.modifiers, false);
                let _ = self.to_shell.send(bytes);
            }
            return;
        }
        if self.screen.alt_screen() {
            let key = if lines > 0 { "up" } else { "down" };
            for _ in 0..lines.unsigned_abs() {
                if let Some(bytes) = self.screen.encode(key, None, &gpui::Modifiers::default()) {
                    let _ = self.to_shell.send(bytes);
                }
            }
            return;
        }
        self.screen.scroll(-lines);
        cx.notify();
    }
}

impl Render for Terminal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("terminal")
            .role(Role::Terminal)
            .aria_label(if self.title.is_empty() { "Terminal".to_owned() } else { format!("Terminal: {}", self.title) })
            .key_context("Terminal")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_any_mouse_down(cx.listener(|t, e: &gpui::MouseDownEvent, window, cx| {
                t.focus_handle.focus(window, cx);
                if t.to_program(ghostty_vt::mouse::Action::Press, Some(e.button), e.position, &e.modifiers, true) {
                    return;
                }
                if e.button == gpui::MouseButton::Left {
                    let at = t.cell_at(e.position);
                    t.screen.select_from(at);
                    cx.notify();
                }
                // A middle click pastes what was last selected anywhere (the primary selection).
                if e.button == gpui::MouseButton::Middle
                    && let Some(text) = cx.read_from_primary().and_then(|c| c.text())
                {
                    t.paste_text(text);
                }
            }))
            .on_mouse_move(cx.listener(|t, e: &gpui::MouseMoveEvent, _, cx| {
                if t.to_program(ghostty_vt::mouse::Action::Motion, e.pressed_button, e.position, &e.modifiers, e.pressed_button.is_some()) {
                    return;
                }
                if e.pressed_button == Some(gpui::MouseButton::Left) && t.screen.selection.is_some() {
                    let at = t.cell_at(e.position);
                    t.screen.select_to(at);
                    cx.notify();
                }
            }))
            .capture_any_mouse_up(cx.listener(|t, e: &gpui::MouseUpEvent, _, cx| {
                if t.to_program(ghostty_vt::mouse::Action::Release, Some(e.button), e.position, &e.modifiers, false) {
                    return;
                }
                // A click without a drag selects nothing.
                if e.button == gpui::MouseButton::Left && t.screen.selection_ends().is_some_and(|(a, b)| a == b) {
                    t.screen.selection = None;
                    cx.notify();
                } else if e.button == gpui::MouseButton::Left
                    && let Some(text) = t.screen.selected_text()
                {
                    // Selected: offered as the primary selection, for a middle click anywhere.
                    cx.write_to_primary(ClipboardItem::new_string(text));
                }
            }))
            .size_full()
            .p(px(6.))
            .child(Grid { term: cx.entity() })
    }
}

/// The cells, as many as fit (the terminal resized to that).
struct Grid {
    term: Entity<Terminal>,
}

struct Painted {
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    backgrounds: Vec<(Bounds<Pixels>, Hsla)>,
    cursor: Option<Bounds<Pixels>>,
    selected: Vec<Bounds<Pixels>>,
}

/// A selection's selected columns in the rows in view: its ends (column, screen row) in
/// either order, the view's width, its first screen row and its height; (view row, first
/// column, last column) for each selected row that shows.
fn spans(ends: ((u16, u32), (u16, u32)), cols: u16, top: u32, rows: u16) -> Vec<(u16, u16, u16)> {
    let ((c0, r0), (c1, r1)) = if (ends.0.1, ends.0.0) <= (ends.1.1, ends.1.0) { ends } else { (ends.1, ends.0) };
    let last = top + u32::from(rows) - 1;
    (r0.max(top)..=r1.min(last))
        .map(|r| ((r - top) as u16, if r == r0 { c0 } else { 0 }, if r == r1 { c1 } else { cols.saturating_sub(1) }))
        .collect()
}

impl Element for Grid {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Painted {
        let theme = Theme::of(cx);
        // The font the settings name (the scratch and tray terminals), read as drawn.
        let (font, font_px) = current_font(cx);
        let font_size = px(font_px);
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font);
        let cell_w = text_system.advance(font_id, font_size, 'm').map(|a| a.width).unwrap_or(px(font_px * 0.6));
        // Rounded to whole device pixels, so rows meet without seams at a fractional scale.
        let scale = window.scale_factor();
        let cell_h = px((font_px * 1.35 * scale).round() / scale);
        let cols = (f32::from(bounds.size.width) / f32::from(cell_w)).floor().max(2.) as u16;
        let rows = (f32::from(bounds.size.height) / f32::from(cell_h)).floor().max(2.) as u16;
        let (lines, cursor, selection) = self.term.update(cx, |t, _| {
            t.fit(cols, rows, (cell_w, cell_h));
            t.origin = bounds.origin;
            t.screen.set_colours(theme.fg, theme.pane);
            let (lines, cursor, _) = t.screen.snapshot(theme.fg);
            (lines, cursor, t.screen.selected_spans())
        });
        let selected = selection.into_iter().map(|(r, c0, c1)| Bounds::new(point(bounds.origin.x + cell_w * f32::from(c0), bounds.origin.y + cell_h * f32::from(r)), size(cell_w * f32::from(c1 - c0 + 1), cell_h))).collect();
        let mut shaped = Vec::new();
        let mut backgrounds = Vec::new();
        for (y, runs) in lines.iter().enumerate() {
            let top = bounds.origin.y + cell_h * y as f32;
            let mut text = String::new();
            let mut text_runs = Vec::new();
            let mut col = 0usize;
            for run in runs {
                let cells = run.text.chars().count();
                if let Some(bg) = run.bg {
                    backgrounds.push((Bounds::new(point(bounds.origin.x + cell_w * col as f32, top), size(cell_w * cells as f32, cell_h)), bg));
                }
                text_runs.push(TextRun {
                    len: run.text.len(),
                    font: gpui::Font { weight: if run.bold { gpui::FontWeight::BOLD } else { gpui::FontWeight::NORMAL }, style: if run.italic { gpui::FontStyle::Italic } else { gpui::FontStyle::Normal }, ..font.clone() },
                    color: run.fg,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                text.push_str(&run.text);
                col += cells;
            }
            if text.trim().is_empty() {
                continue;
            }
            // Each character exactly one cell wide: the grid stays a grid.
            let line = window.text_system().shape_line(SharedString::from(text), font_size, &text_runs, Some(cell_w));
            shaped.push((point(bounds.origin.x, top), line));
        }
        let cursor = cursor.map(|(x, y)| Bounds::new(point(bounds.origin.x + cell_w * x as f32, bounds.origin.y + cell_h * y as f32), size(cell_w, cell_h)));
        Painted { lines: shaped, backgrounds, cursor, selected }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, _: Bounds<Pixels>, _: &mut (), p: &mut Painted, window: &mut Window, cx: &mut App) {
        let theme = Theme::of(cx);
        for (b, colour) in &p.backgrounds {
            window.paint_quad(fill(*b, *colour));
        }
        for b in &p.selected {
            window.paint_quad(fill(*b, theme.accent.opacity(0.35)));
        }
        let cell_h = px((FONT_SIZE * 1.35).round());
        for (at, line) in &p.lines {
            let _ = line.paint(*at, cell_h, TextAlign::Left, None, window, cx);
        }
        if let Some(c) = p.cursor {
            let focused = self.term.read(cx).focus_handle.is_focused(window);
            // A block while the terminal has focus, an outline otherwise.
            if focused {
                window.paint_quad(fill(c, theme.accent.opacity(0.7)));
            } else {
                window.paint_quad(gpui::outline(c, theme.accent, gpui::BorderStyle::Solid));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_font_setting_gives_families_with_persian_and_a_size() {
        let (font, size) = super::font_setting("Iosevka, Noto Sans Mono 12");
        assert_eq!(font.family.as_ref(), "Iosevka");
        assert_eq!(font.fallbacks.map(|f| f.fallback_list().to_vec()), Some(vec!["Noto Sans Mono".to_owned(), "Vazirmatn".to_owned()]));
        assert_eq!(size, 16.);
        let (font, size) = super::font_setting("Fira Code");
        assert_eq!((font.family.as_ref(), size), ("Fira Code", super::FONT_SIZE));
    }

    use super::*;

    #[test]
    fn spans_read_in_order_and_clip_to_the_view() {
        // Either drag direction, one view of 10 rows from screen row 0.
        assert_eq!(spans(((6, 0), (5, 1)), 80, 0, 10), vec![(0, 6, 79), (1, 0, 5)]);
        assert_eq!(spans(((5, 1), (6, 0)), 80, 0, 10), vec![(0, 6, 79), (1, 0, 5)]);
        // Begun above the view (scrolled off): its rows in view only, from column 0.
        assert_eq!(spans(((3, 2), (4, 6)), 80, 5, 10), vec![(0, 0, 79), (1, 0, 4)]);
        // All of it scrolled off.
        assert!(spans(((0, 0), (4, 1)), 80, 5, 10).is_empty());
    }

    #[test]
    fn light_ansi_colours_read_on_every_light_pane() {
        for (id, _, _, day) in loom_proto::palette::THEMES {
            let pane = ghostty_rgb(gpui::rgb(u32::from_str_radix(&day[2][1..], 16).unwrap()).into());
            for (i, c) in LIGHT_ANSI.iter().enumerate() {
                assert!(loom_proto::palette::contrast(*c, [pane.r, pane.g, pane.b]) >= 4.5, "{id}: colour {i}");
            }
        }
    }

    #[test]
    fn the_theme_is_the_terminals_default() {
        let mut screen = Screen::new(20, 3).unwrap();
        let (ink, paper) = (gpui::rgb(0x1c2129).into(), gpui::rgb(0xfbfaf7).into());
        screen.set_colours(ink, paper);
        assert_eq!(screen.vt.default_bg_color().unwrap(), Some(ghostty_rgb(paper)));
        assert_eq!(screen.vt.default_color_palette().unwrap().0[3], ghostty_vt::style::RgbColor { r: 0x7d, g: 0x4e, b: 0x00 });
        // A dark theme: Ghostty's own palette back.
        screen.set_colours(paper, ink);
        assert_eq!(screen.vt.default_color_palette().unwrap().0[3], ghostty_vt::style::Palette::default().0[3]);
    }

    #[test]
    fn selection_follows_its_text_and_copies_it() {
        let mut screen = Screen::new(20, 3).unwrap();
        screen.feed(b"hello world\r\n");
        screen.select_from((0, 0));
        screen.select_to((4, 0));
        assert_eq!(screen.selected_text().as_deref(), Some("hello"));
        // Three more lines push "hello" off the top: the selection goes with it.
        screen.feed(b"a\r\nb\r\nc\r\n");
        assert_eq!(screen.selected_text().as_deref(), Some("hello"));
        assert!(screen.selected_spans().is_empty());
    }
}
