//! What the user does to the conversation: a row's act, the message menu, quoting,
//! mentioning, copying, and pictures fetched.

use super::*;

impl Chat {
    /// Opens or closes the group or call `id` (a click or Enter on its line): its message is
    /// made again and its rows laid out again.
    pub(super) fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        // A card's findings, once sent, stay as they were sent.
        let sent = |card: &str| self.messages.borrow().iter().any(|m| m.id == card && m.question.as_ref().is_some_and(|q| !q.answer.is_empty()));
        if id.starts_with("fix:") && model::card_of(id).is_some_and(sent) {
            return;
        }
        if !self.toggled.remove(id) {
            self.toggled.insert(id.to_owned());
        }
        // At the conversation's end the list would follow it, the row clicked moving away: the
        // view stays where it is instead.
        if self.list.logical_scroll_top().item_ix >= self.list.item_count() {
            self.list.scroll_by(-self.list.viewport_bounds().size.height);
        }
        // A finished turn's line (Enter or a click), or every turn (Alt+O): their groups.
        if id.starts_with("turn-") || id == model::ALL_TOOLS {
            return self.refold(|f| id == model::ALL_TOOLS || f.key == id, cx);
        }
        if id.starts_with("diagram-") {
            // A diagram shown as its code, or back: only its row changes height.
            for row in self.index.borrow().diagram_rows(&self.messages.borrow(), id) {
                self.list.remeasure_items(row..row + 1);
            }
            return cx.notify();
        }
        // A finding's Fix / Skip, or a card sent: its card.
        let card = model::card_of(id);
        let found = self.messages.borrow().iter().position(|m| m.id == id || m.tools.iter().any(|t| t.id == id) || (m.question.is_some() && card == Some(m.id.as_str())));
        let Some(at) = found else { return };
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        self.remake(&[at], fg);
        cx.notify();
    }

    /// The groups of the finished turns `which` picks made again (folded or opened), and
    /// their rows laid out again.
    fn refold(&mut self, which: impl Fn(&model::Fold) -> bool, cx: &mut Context<Self>) {
        let groups: Vec<usize> = self.sources.iter().enumerate().filter(|(_, s)| s.fold.as_ref().is_some_and(&which)).map(|(at, _)| at).collect();
        if groups.is_empty() {
            return cx.notify();
        }
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        self.remake(&groups, fg);
        self.sel.borrow_mut().set_selection(None);
        cx.notify();
    }

    /// Messages `which` (in order) made again from their sources, the reader kept in place.
    fn remake(&self, which: &[usize], fg: [u8; 3]) {
        let (Some(&first), Some(&last)) = (which.first(), which.last()) else { return };
        let (mut messages, mut index) = (self.messages.borrow_mut(), self.index.borrow_mut());
        // Only those rows: the ones before and after keep their measured heights.
        let old = index.first[first]..index.rows_of(last).end;
        let place = rows::Place::of(&self.list, old.start, &index, &messages, &self.sources).filter(|_| self.list.logical_scroll_top().item_ix < old.end);
        for &at in which {
            messages[at] = self.sources[at].message(fg, &self.toggled);
        }
        *index = RowIndex::new(&messages);
        self.list.splice(old.clone(), index.rows_of(last).end - old.start);
        if let Some(place) = place {
            place.keep(&self.list, &index, &messages, &self.sources.iter().map(|s| s.id.as_str()).collect::<Vec<_>>());
        }
    }

    /// A sent picture fetched from loomd (`blob`), once; its row drawn again when it comes.
    /// shortcut: kept whole for the chat's life (a big screenshot decodes to tens of MB for a
    /// 96 px square); keep a thumbnail instead if many pictures make it heavy.
    pub(super) fn fetch_picture(&mut self, id: String, cx: &mut Context<Self>) {
        self.pictures.borrow_mut().insert(id.clone(), None);
        // Its bytes; none (gone from loomd's memory, or loomd away): its empty square stays.
        let (sent, came) = async_channel::bounded::<Vec<u8>>(1);
        conn::command_result("loom window", "blob", json!({ "id": id }), move |result| {
            if let Some(data) = result.ok().and_then(|r| r["data"].as_str().map(loom_proto::wire::bytes_of)) {
                let _ = sent.try_send(data);
            }
        });
        cx.spawn(async move |this, cx| {
            let Ok(bytes) = came.recv().await else { return };
            this.update(cx, |chat, cx| {
                // Its 96 px square was kept while it came: no row changes height.
                chat.pictures.borrow_mut().insert(id, Some(std::sync::Arc::new(image_of(bytes))));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether button `key` was pressed less than `within` ago; else it is now.
    pub(super) fn pressed_lately(&mut self, key: &str, within: std::time::Duration) -> bool {
        if self.pressed.get(key).is_some_and(|at| at.elapsed() < within) {
            return true;
        }
        self.pressed.insert(key.to_owned(), std::time::Instant::now());
        false
    }

    pub(super) fn act(&mut self, act: render::Act, cx: &mut Context<Self>) {
        use render::Act;
        match act {
            Act::Toggle(id) => self.toggle(&id, cx),
            Act::Answer { entry, option } => self.answer(&entry, json!({ "option": option }), cx),
            // A double click presses once ("Log in" twice would start two logins); pressed
            // again later (a retry), it runs again.
            Act::Press(entry) => {
                if self.pressed_lately(&entry, std::time::Duration::from_secs(2)) {
                    return;
                }
                match self.agent {
                    Some(agent) => conn::command("loom window", "press", json!({ "agent": agent.to_string(), "entry": entry })),
                    None => println!("PRESS {entry}"),
                }
            }
            Act::Trust => {
                if let Some(agent) = self.agent {
                    cx.emit(AskTrust(agent));
                }
            }
            Act::Pick { entry, field, option } => {
                if let Some(model) = self.forms.borrow_mut().get_mut(&entry) {
                    let on = match &model.fields.get(field).map(|f| &f.kind) {
                        Some(loom_core::agent::form::Kind::Choice { multi: true, picked, .. }) => !picked.get(option).copied().unwrap_or(false),
                        _ => true,
                    };
                    model.set_picked(field, option, on);
                }
                self.redraw_question(&entry, cx);
            }
            Act::Flag { entry, field } => {
                if let Some(model) = self.forms.borrow_mut().get_mut(&entry) {
                    let on = matches!(model.fields.get(field).map(|f| &f.kind), Some(loom_core::agent::form::Kind::Flag { on: true }));
                    model.set_flag(field, !on);
                }
                self.redraw_question(&entry, cx);
            }
            Act::Send { entry, skip } => self.send_form(&entry, skip, cx),
            Act::OpenFile(path) => cx.emit(OpenFile(path.into(), None)),
            Act::Link(link) => self.open_link(&link, cx),
            Act::FixFindings(entry) => self.fix_findings(&entry, cx),
            Act::Rewind(n) => {
                if let (Some(agent), Some(source)) = (self.agent, self.sources.get(n)) {
                    cx.emit(Rewind(agent, source.id.clone()));
                }
            }
            Act::Reveal(n) => {
                self.reveal(n);
                cx.notify();
            }
            Act::CopyMessage(n) => {
                if let Some(source) = self.sources.get(n) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(source.text.clone()));
                    self.show_copied(format!("reply:{n}"), cx);
                }
            }
            Act::CopyText(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                self.show_copied(text, cx);
            }
            Act::Menu(..) | Act::DenyWhy(_) => {}
        }
    }

    /// The Copy that copied `key` reads Copied for a moment (1.2 s), then Copy again.
    pub(super) fn show_copied(&mut self, key: String, cx: &mut Context<Self>) {
        render::set_copied(cx.entity_id(), Some(key));
        cx.notify();
        self._copied = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1200)).await;
            this.update(cx, |_, cx| {
                render::set_copied(cx.entity_id(), None);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Message `n`'s right-click menu: what is selected copied, the message
    /// copied whole, edit from it (one of the user's), or quoted into the message box.
    pub(super) fn message_menu(&mut self, n: usize, at: gpui::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.sources.get(n).is_none() {
            return;
        }
        let this = cx.entity().downgrade();
        let menu = cx.new(|cx| self.message_items(n, &this, loom_ui::menu::Menu::new("The message's menu", window, cx)));
        loom_ui::menu::show(self, |v| &mut v.option_menu, menu, at, window, cx, |v, window, cx| {
            v.focus(window, cx);
        });
    }

    /// Message `n`'s menu items added to `menu` (also under a link's own).
    pub(super) fn message_items(&self, n: usize, this: &gpui::WeakEntity<Chat>, menu: loom_ui::menu::Menu) -> loom_ui::menu::Menu {
        let Some(source) = self.sources.get(n) else { return menu };
        let mine = self.messages.borrow().get(n).is_some_and(|m| m.role == model::Role::User);
        let selected = self.selected_text();
        let text = source.text.clone();
        let quoted = selected.clone().unwrap_or_else(|| text.trim().to_owned());
        let (rewind, quote) = (this.clone(), this.clone());
        let editable = self.agent.is_some();
        let has_selection = selected.is_some();
        menu.item("Copy", move |_, cx| {
            if let Some(t) = &selected {
                cx.write_to_clipboard(ClipboardItem::new_string(t.clone()));
            }
        })
        .hint("Ctrl+C")
        .enabled(has_selection)
        .item("Copy the whole message", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        .item("Edit from here", move |_, cx| {
            rewind.update(cx, |c, cx| c.act(render::Act::Rewind(n), cx)).ok();
        })
        .enabled(mine && editable)
        .section()
        .item("Quote in your reply", move |window, cx| {
            quote.update(cx, |c, cx| c.quote(&quoted, window, cx)).ok();
        })
        .enabled(self.composer.is_some())
    }

    /// `@path` at the end of the message box, which takes the focus.
    pub fn mention(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else { return };
        composer.update(cx, |c, cx| {
            let before = c.text().to_string();
            let gap = if before.is_empty() || before.ends_with(char::is_whitespace) { "" } else { " " };
            c.set_text(&format!("{before}{gap}@{path} "), cx);
        });
        let focus = composer.read(cx).focus_handle(cx);
        focus.focus(window, cx);
    }

    /// `text` as a quote (`> ` lines) at the end of the message box, which takes the focus.
    pub(super) fn quote(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else { return };
        let quote: String = text.lines().map(|l| format!("> {l}\n")).collect();
        composer.update(cx, |c, cx| {
            let before = c.text().trim_end().to_owned();
            let joined = if before.is_empty() { format!("{quote}\n") } else { format!("{before}\n\n{quote}\n") };
            c.set_text(&joined, cx);
        });
        let focus = composer.read(cx).focus_handle(cx);
        focus.focus(window, cx);
    }

    pub(super) fn copy(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The selected text, in reading order across messages.
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.sel.borrow().selection()?;
        if sel.is_empty() {
            return None;
        }
        let messages = self.messages.borrow();
        Some(select::selected_text(|m| messages.get(m).map(render::segment_texts).unwrap_or_default(), &sel))
    }

    /// Selects messages `a` through `b` whole (debug: `select:` in devhooks).
    pub fn select_messages(&mut self, a: usize, b: usize, cx: &mut Context<Self>) {
        let Some(last) = self.messages.borrow().len().checked_sub(1) else { return };
        self.sel.borrow_mut().set_selection(Some(Selection { anchor: select::pos(a.min(last), 0, 0), head: select::pos(b.min(last), usize::MAX, usize::MAX) }));
        cx.notify();
    }
}

/// The picture `bytes` are, of the type they say.
pub(super) fn image_of(bytes: Vec<u8>) -> gpui::Image {
    let format = gpui::ImageFormat::from_mime_type(image_mime(&bytes)).unwrap_or(gpui::ImageFormat::Png);
    gpui::Image::from_bytes(format, bytes)
}

/// A picture's type by its first bytes (what loomd kept: PNG mostly, JPEG, GIF or WebP).
pub(super) fn image_mime(bytes: &[u8]) -> &'static str {
    match bytes {
        [0xff, 0xd8, ..] => "image/jpeg",
        [b'G', b'I', b'F', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => "image/png",
    }
}
