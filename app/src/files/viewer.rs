//! The file viewer: a file read-only beside the chat, its syntax coloured (or a picture, or
//! Markdown rendered), with Edit and Close.

use super::*;

/// Lines of a file shown, at most (a bigger one is cut, and says so).
const MAX_LINES: usize = 20_000;
/// Bytes of a file read, at most (a huge log is not read whole).
const MAX_BYTES: u64 = 4 << 20;
/// A picture is read whole, up to this (a bigger one is not shown).
const MAX_PICTURE_BYTES: u64 = 64 << 20;

/// A file shown read-only: its path and its lines, coloured (or, a picture, the picture).
pub(super) struct Shown {
    path: PathBuf,
    lines: std::rc::Rc<[Vec<Run>]>,
    cut: bool,
    picture: Option<std::sync::Arc<gpui::Image>>,
    /// A Markdown file's text (and its stamp, taken before it was read), for the rendered view.
    markdown: Option<(String, Option<libnevis::file::Stamp>)>,
}

/// The picture format of a file, by its extension (none: shown as text).
pub fn picture_format(path: &Path) -> Option<gpui::ImageFormat> {
    use gpui::ImageFormat::*;
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some(Png),
        "jpg" | "jpeg" => Some(Jpeg),
        "gif" => Some(Gif),
        "webp" => Some(Webp),
        "svg" => Some(Svg),
        "bmp" => Some(Bmp),
        _ => None,
    }
}

impl Files {
    /// Shows `path` read-only, coloured by its extension: read and coloured off the UI
    /// thread, at most MAX_BYTES and MAX_LINES of it.
    pub fn show(&mut self, path: &Path, fg: [u8; 3], cx: &mut Context<Self>) {
        // It reads beside the chat: the panel keeps its tool, and the diff open in it.
        self.go_to = None;
        self.reveal(path, cx);
        let path = path.to_owned();
        let work = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                use std::io::Read;
                let stamp = libnevis::file::stamp(&path);
                let mut bytes = Vec::new();
                let picture = picture_format(&path);
                let limit = if picture.is_some() { MAX_PICTURE_BYTES } else { MAX_BYTES };
                let read = std::fs::File::open(&path).and_then(|f| f.take(limit + 1).read_to_end(&mut bytes));
                read.and_then(|_| {
                    if let Some(format) = picture {
                        if bytes.len() as u64 > limit {
                            return Err(std::io::Error::other("the picture is over 64 MB"));
                        }
                        return Ok((Vec::new(), false, Some(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes))), None));
                    }
                    let mut cut = bytes.len() as u64 > MAX_BYTES;
                    bytes.truncate(MAX_BYTES as usize);
                    let text = String::from_utf8_lossy(&bytes);
                    cut |= text.lines().count() > MAX_LINES;
                    let kept: String = text.lines().take(MAX_LINES).collect::<Vec<_>>().join("\n");
                    let lang = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_owned();
                    // A Markdown file is read rendered (whole: a cut one shows its lines).
                    let markdown = (matches!(lang.as_str(), "md" | "markdown") && !cut).then(|| (kept.clone(), stamp));
                    Ok((highlight(&lang, &kept, fg), cut, None, markdown))
                })
            }
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let shown = work.await;
            this.update(cx, |f, cx| {
                match shown {
                    Ok((lines, cut, picture, mut markdown)) => {
                        f.file_list.reset(lines.len());
                        if let Some(line) = f.go_to.take() {
                            f.file_list.scroll_to_reveal_item(line.saturating_sub(1));
                            // Asked for at a line: its lines shown (the rendered view has none).
                            markdown = None;
                        }
                        // Another file (or this one again, changed): what was selected goes.
                        f.read_sel.borrow_mut().set_selection(None);
                        f.shown = Some(Shown { path, lines: lines.into(), cut, picture, markdown });
                    }
                    Err(err) => conn::tell_error(&format!("{}: {err}", path.display())),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// The file shown in the viewer, if one is.
    pub fn shown_path(&self) -> Option<PathBuf> {
        self.shown.as_ref().map(|s| s.path.clone())
    }

    /// Shows `path` (as `show`) at `line` (from 1).
    pub fn show_at(&mut self, path: &Path, line: usize, fg: [u8; 3], cx: &mut Context<Self>) {
        self.show(path, fg, cx);
        self.go_to = Some(line);
    }

    /// The file read (as lines, not a picture or rendered Markdown) read and coloured again,
    /// at the line at its top: the theme changed.
    pub(super) fn recolour(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.shown.as_ref().filter(|s| s.picture.is_none() && s.markdown.is_none()).map(|s| s.path.clone()) else { return };
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        self.show_at(&path, self.file_list.logical_scroll_top().item_ix + 1, fg, cx);
    }

    /// The file read dropped (a view or page taking the middle; no focus to give back).
    pub fn drop_file(&mut self) {
        self.shown = None;
    }

    /// The file read closed.
    pub fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = None;
        // The keys go back to the tree it came from (the close button they were on is gone).
        self.tree_focus.focus(window, cx);
        cx.notify();
    }

    /// The selection in the file read, copied (its lines joined by newlines); with none, the
    /// key goes on (the chat's selection, say).
    fn copy_read(&mut self, cx: &mut Context<Self>) {
        let (Some(shown), Some(selection)) = (self.shown.as_ref(), self.read_sel.borrow().selection().filter(|s| !s.is_empty())) else { return cx.propagate() };
        let lines = shown.lines.iter().enumerate().map(|(i, runs)| (i, runs.iter().map(|r| r.text.as_str()).collect::<String>()));
        let text = libnevis::select::selected_text(&selection, lines, |_, _| "\n");
        if !text.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    /// Every line of the file read selected (Ctrl+A). Not a Markdown file's: its rendered view
    /// selects its own, and the lines here are its source, never drawn.
    fn select_all_read(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.shown.as_ref().filter(|_| self.rendered_now().is_none()).and_then(|s| s.lines.len().checked_sub(1)) else { return };
        let (start, end) = (libnevis::select::Pos { seg: 0, byte: 0 }, libnevis::select::Pos { seg: last, byte: usize::MAX });
        self.read_sel.borrow_mut().set_selection(Some(libnevis::select::Selection { anchor: start, head: end }));
        cx.notify();
    }

    /// The rendered view of the file shown, if it is a Markdown file's and was drawn.
    fn rendered_now(&self) -> Option<&Entity<libnevis::editor::Editor>> {
        let (path, view) = self.rendered.as_ref()?;
        (self.shown.as_ref()?.path == *path).then_some(view)
    }

    /// The rendered view of the Markdown file shown, made the first time it is drawn: libnevis's
    /// mirror (the rendered half of its side-by-side view), which reads only, saves nothing and
    /// watches nothing. A double-click on it, as Edit, opens the file in the editor; a web link
    /// opens in the browser.
    fn rendered_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<libnevis::editor::Editor>> {
        let shown = self.shown.as_ref()?;
        let (text, stamp) = shown.markdown.as_ref()?;
        if let Some((path, editor)) = &self.rendered
            && *path == shown.path
        {
            return Some(editor.clone());
        }
        let path = shown.path.clone();
        // (the source, never drawn, only gives the mirror its text, links and look)
        let source = crate::editor::note_editor(path.clone(), text, *stamp, libnevis::Options::default(), window, cx);
        let view = source.update(cx, |s, cx| s.new_mirror(window, cx));
        let edit = path.clone();
        cx.subscribe(&view, move |_, _, event: &libnevis::editor::Event, cx| match event {
            libnevis::editor::Event::EditAt(_) => cx.emit(EditFile(edit.clone())),
            libnevis::editor::Event::OpenUrl(url) => crate::chat::open_outside(url, cx),
            _ => {}
        })
        .detach();
        self.rendered = Some((path, view.clone()));
        Some(view)
    }

    /// The file opened (text or a picture), read-only, with Edit and Close: the pane the
    /// window shows beside the chat.
    pub fn file_reader(&mut self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let rendered = self.rendered_view(window, cx);
        let shown = self.shown.as_ref()?;
        let name = self.project.as_ref().and_then(|root| shown.path.strip_prefix(root).ok()).unwrap_or(&shown.path).display().to_string();
        let edit = (!shown.cut && shown.picture.is_none()).then(|| shown.path.clone());
        let this = cx.entity().downgrade();
        let header = header_row(theme)
            .child(crate::icons::file_icon(&shown.path, false, 14., theme))
            .child(div().flex_1().min_w_0().truncate().child(format!("{name}{}", if shown.cut { " (cut: too long to edit)" } else { "" })))
            // The file opened to edit, in place of the chat (a cut one is not: it would lose its end).
            .children(edit.map(|path| {
                loom_ui::button::small("edit-file", "Edit", theme, move |_, cx| {
                    this.update(cx, |_, cx| cx.emit(EditFile(path.clone()))).ok();
                })
                .text_size(px(12.))
            }))
            .child(
                loom_ui::focus::ring(div(), theme)
                    .id("close-file")
                    .role(Role::Button)
                    .tab_index(0)
                    .p(px(3.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.hover()))
                    .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle("close-file", cx), "Close the file", Some("Esc")))
                    .on_click(cx.listener(|f, _, window, cx| f.close_file(window, cx)))
                    .child(crate::icons::icon(crate::icons::CLOSE, theme.quiet, 14.)),
            );
        let body = if let Some(editor) = rendered {
            div().flex_1().min_h_0().child(editor).into_any_element()
        } else if let Some(picture) = shown.picture.clone() {
            div()
                .id("picture")
                .role(Role::Image)
                .aria_label(shown.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                .flex_1()
                .min_h_0()
                .p(px(8.))
                .child(gpui::img(picture).size_full().object_fit(gpui::ObjectFit::ScaleDown))
                .into_any_element()
        } else {
            let lines = shown.lines.clone();
            let number = theme.quiet;
            let mono = fonts::font(fonts::MONO, FontWeight::NORMAL);
            // Long lines wrap (rows of any height; only those in view are drawn): each line one
            // selectable text (libnevis select: drag, double and triple clicks; Ctrl+C copies),
            // its runs' colours on it.
            self.read_sel.borrow_mut().begin_frame();
            let (sel, highlight) = (self.read_sel.clone(), theme.accent.opacity(0.3));
            let bold = fonts::font(fonts::MONO, FontWeight::BOLD);
            gpui::list(self.file_list.clone(), move |i, _, _| {
                let mut text = String::new();
                let mut text_runs = Vec::new();
                for r in &lines[i] {
                    text.push_str(&r.text);
                    let font = if r.bold { bold.clone() } else { mono.clone() };
                    text_runs.push(gpui::TextRun { len: r.text.len(), font, color: rgb(r.rgb), background_color: None, underline: None, strikethrough: None });
                }
                // The row's own width and font: a list hands its rows neither.
                div()
                    .w_full()
                    .flex()
                    .px(px(8.))
                    .font(mono.clone())
                    .text_size(px(12.))
                    .child(div().w(px(44.)).flex_shrink_0().text_color(number).child(format!("{}", i + 1)))
                    // Code reads left to right, even a line that starts with a Persian comment.
                    .child(div().flex_1().min_w_0().whitespace_normal().text_direction(gpui::TextDirection::Ltr).child(libnevis::select::SelectableText::new(text.into(), text_runs, Vec::new(), i, sel.clone(), highlight)))
                    .into_any_element()
            })
            .w_full()
            .flex_1()
            .px(px(8.))
            .pb(px(8.))
            .font(fonts::font(fonts::MONO, FontWeight::NORMAL))
            .text_size(px(12.))
            .into_any_element()
        };
        Some(
            div()
                .id("file-pane")
                .role(Role::Document)
                .aria_label(format!("{name}, read-only"))
                .key_context("FilePane")
                .track_focus(&self.pane_focus)
                // A press selects from there (its count: a word, the line); a drag extends it.
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|f, e: &gpui::MouseDownEvent, window, cx| {
                    // (not taken back from a Markdown file's rendered view: it took the press first,
                    // and its own Ctrl+C and Ctrl+A work on its selection)
                    if !f.rendered_now().is_some_and(|view| view.focus_handle(cx).contains_focused(window, cx)) {
                        f.pane_focus.focus(window, cx);
                    }
                    f.read_sel.borrow_mut().press_at(e.position, e.click_count, e.modifiers.shift);
                    cx.notify();
                }))
                .on_mouse_move(cx.listener(|f, e: &gpui::MouseMoveEvent, _, cx| {
                    let mut sel = f.read_sel.borrow_mut();
                    if e.pressed_button != Some(gpui::MouseButton::Left) {
                        sel.end_drag();
                    } else if sel.drag_at(e.position) {
                        drop(sel);
                        cx.notify();
                    }
                }))
                .on_mouse_up(gpui::MouseButton::Left, cx.listener(|f, e: &gpui::MouseUpEvent, _, cx| {
                    f.read_sel.borrow_mut().release(e.position, e.click_count);
                    cx.notify();
                }))
                .on_action(cx.listener(|f, _: &CopyRead, _, cx| f.copy_read(cx)))
                .on_action(cx.listener(|f, _: &SelectAllRead, _, cx| f.select_all_read(cx)))
                .on_action(cx.listener(|f, _: &CloseFile, window, cx| f.close_file(window, cx)))
                .size_full()
                .flex()
                .flex_col()
                .child(div().px(px(8.)).py(px(4.)).border_b_1().border_color(theme.line).child(header))
                .child(body)
                .into_any_element(),
        )
    }
}
