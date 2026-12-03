//! The project's browser, live (core's `Screencast`: CDP frames): the page drawn as it is, and
//! the user's clicks, scrolls and keys passed to it, so a login or a captcha can be taken over
//! from loom. Its bar: Back, Forward, Reload (Stop while loading), the address (Ctrl+L; Enter
//! goes there) and Close (back to the chat). loom's own shortcuts still work over the page.

use std::sync::Arc;

use gpui::{
    Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, Image, ImageFormat, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, ScrollEvent, SharedString, Task,
    Window, canvas, div, img, prelude::*, px,
};
use loom_core::browser::{Screencast, Shown};
use loom_ui::theme::Theme;
use serde_json::{Value, json};

gpui::actions!(browser, [Back, Forward, Reload, ToAddress, Paste]);

/// The browser's keys over its page (the address box keeps its own).
pub fn bind_keys(cx: &mut gpui::App) {
    let page = Some("Browser && !Input");
    cx.bind_keys([
        gpui::KeyBinding::new("alt-left", Back, page),
        gpui::KeyBinding::new("alt-right", Forward, page),
        gpui::KeyBinding::new("f5", Reload, page),
        gpui::KeyBinding::new("ctrl-r", Reload, page),
        gpui::KeyBinding::new("ctrl-l", ToAddress, Some("Browser")),
        gpui::KeyBinding::new("ctrl-v", Paste, page),
    ]);
}

/// Back to the chat.
pub struct Close;

impl EventEmitter<Close> for BrowserView {}

pub struct BrowserView {
    cast: Option<Screencast>,
    /// The address box (Enter goes there).
    address: Entity<crate::field::Input>,
    /// What loom last put in the address box.
    address_shown: String,
    loading: bool,
    /// Whether the page's history has a page before and after this one (Back, Forward).
    can_go: (bool, bool),
    /// The size the page was last laid out for (`Screencast::fit`).
    fitted: (u32, u32),
    frame: Option<Arc<Image>>,
    /// The page's size in CSS pixels, as the last frame showed it.
    page: (f64, f64),
    title: String,
    url: String,
    ended: Option<String>,
    /// Where the frame is drawn (to turn the pointer into page pixels).
    bounds: Bounds<Pixels>,
    focus_handle: FocusHandle,
    _follow: Task<()>,
}

impl BrowserView {
    /// The browser running on `port` (a project's).
    pub fn new(port: u16, window: &mut Window, cx: &mut Context<Self>) -> BrowserView {
        let (tx, rx) = async_channel::unbounded::<Shown>();
        let cast = Screencast::start(port, move |shown| {
            let _ = tx.send_blocking(shown);
        });
        let follow = cx.spawn(async move |this, cx| {
            while let Ok(shown) = rx.recv().await {
                let alive = this.update(cx, |b, cx| {
                    match shown {
                        Shown::Frame { jpeg, width, height } => {
                            b.frame = Some(Arc::new(Image::from_bytes(ImageFormat::Jpeg, jpeg)));
                            b.page = (width, height);
                        }
                        Shown::Page { title, url } => {
                            b.title = title;
                            b.url = url;
                            b.address_follows(cx);
                        }
                        Shown::Loading(on) => b.loading = on,
                        Shown::History { back, forward } => b.can_go = (back, forward),
                        Shown::Ended(why) => b.ended = Some(why),
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let address = crate::field::make("Address (Ctrl+L)", "Type an address", crate::field::Kind { kept: true, one_line: true, ..Default::default() }, cx);
        cx.subscribe_in(&address, window, |b, _, e: &crate::field::InputEvent, window, cx| {
            if let crate::field::InputEvent::Submit(typed) = e {
                match address_of(typed) {
                    Some(url) => {
                        b.send("Page.navigate", json!({ "url": url }));
                        b.focus_handle.focus(window, cx);
                    }
                    None => loom_core::window::conn::tell("Type an address, such as example.com: loom's browser has no search."),
                }
            }
        })
        .detach();
        BrowserView { cast: Some(cast), address, address_shown: String::new(), loading: false, can_go: (false, false), fitted: (0, 0), frame: None, page: (0., 0.), title: String::new(), url: String::new(), ended: None, bounds: Bounds::default(), focus_handle, _follow: follow }
    }

    /// A point of the window as the page's CSS pixels (the frame is drawn whole, to scale, in
    /// the middle of its place).
    fn page_point(&self, p: Point<Pixels>) -> Option<(f64, f64)> {
        let (w, h) = (f32::from(self.bounds.size.width) as f64, f32::from(self.bounds.size.height) as f64);
        if w <= 0. || h <= 0. || self.page.0 <= 0. || self.page.1 <= 0. {
            return None;
        }
        let scale = (w / self.page.0).min(h / self.page.1);
        let (left, top) = ((w - self.page.0 * scale) / 2., (h - self.page.1 * scale) / 2.);
        let x = (f32::from(p.x - self.bounds.left()) as f64 - left) / scale;
        let y = (f32::from(p.y - self.bounds.top()) as f64 - top) / scale;
        Some((x.clamp(0., self.page.0), y.clamp(0., self.page.1)))
    }

    /// The address box shows the page's address, unless the user changed what it showed (they
    /// are typing one).
    fn address_follows(&mut self, cx: &mut Context<Self>) {
        let url = if self.url == "about:blank" { String::new() } else { self.url.clone() };
        let was = std::mem::replace(&mut self.address_shown, url.clone());
        self.address.update(cx, |a, cx| {
            if a.text() == was {
                a.set_text(&url, cx);
            }
        });
    }

    /// Back or forward in the page's history (-1, 1).
    fn go(&self, step: i32) {
        self.send("Runtime.evaluate", json!({ "expression": format!("history.go({step})") }));
    }

    fn reload_or_stop(&self) {
        // (Alt+Left/Right with nothing there: the page itself ignores it)
        if self.loading { self.send("Page.stopLoading", json!({})) } else { self.send("Page.reload", json!({})) }
    }

    /// The address box, its text selected to type over (Ctrl+L).
    fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.address.focus_handle(cx).focus(window, cx);
        self.address.update(cx, |a, cx| a.select_all(cx));
    }

    /// loom's clipboard into the page (the browser's own screen has another one).
    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.send("Input.insertText", json!({ "text": text }));
        }
    }

    fn send(&self, method: &str, params: Value) {
        if let Some(cast) = &self.cast {
            cast.send(method, params);
        }
    }

    fn mouse(&self, kind: &str, button: &str, p: Point<Pixels>, clicks: usize) {
        if let Some((x, y)) = self.page_point(p) {
            self.send("Input.dispatchMouseEvent", json!({ "type": kind, "x": x, "y": y, "button": button, "clickCount": clicks }));
        }
    }

    /// The page laid out for the view's size, once it settles (a few pixels' change is not worth
    /// a new layout).
    fn fit_to(&mut self, bounds: Bounds<Pixels>) {
        let (w, h) = (f32::from(bounds.size.width) as u32, f32::from(bounds.size.height) as u32);
        if w.abs_diff(self.fitted.0) > 8 || h.abs_diff(self.fitted.1) > 8 {
            self.fitted = (w, h);
            if let Some(cast) = &self.cast {
                cast.fit(w, h);
            }
        }
    }
}

/// A key press as the page gets it (CDP): a key down, with its text when it types one, and up.
/// `key` is GPUI's name for it; `typed` the text it would type.
pub fn key_events(key: &str, typed: Option<&str>, modifiers: i32) -> Vec<Value> {
    let special = |name: &str, code: i32, text: &str| (name.to_owned(), code, text.to_owned());
    let (name, code, text) = match key {
        "enter" => special("Enter", 13, "\r"),
        "backspace" => special("Backspace", 8, ""),
        "tab" => special("Tab", 9, ""),
        "escape" => special("Escape", 27, ""),
        "delete" => special("Delete", 46, ""),
        "left" => special("ArrowLeft", 37, ""),
        "up" => special("ArrowUp", 38, ""),
        "right" => special("ArrowRight", 39, ""),
        "down" => special("ArrowDown", 40, ""),
        "home" => special("Home", 36, ""),
        "end" => special("End", 35, ""),
        "pageup" => special("PageUp", 33, ""),
        "pagedown" => special("PageDown", 34, ""),
        _ => match typed.and_then(|t| t.chars().next()) {
            Some(c) if !c.is_control() => {
                let text = if modifiers & 2 != 0 || modifiers & 1 != 0 { String::new() } else { c.to_string() };
                // A key code only for letters and digits: others' would be an editing key's.
                (c.to_string(), if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() as i32 } else { 0 }, text)
            }
            _ => return Vec::new(),
        },
    };
    let mut down = json!({ "type": if text.is_empty() { "rawKeyDown" } else { "keyDown" }, "key": name, "windowsVirtualKeyCode": code, "modifiers": modifiers });
    if !text.is_empty() {
        down["text"] = json!(text);
    }
    vec![down, json!({ "type": "keyUp", "key": name, "windowsVirtualKeyCode": code, "modifiers": modifiers })]
}

impl BrowserView {
    /// The bar: Back, Forward, Reload (Stop while loading), the address, Close.
    fn bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let button = move |id: &'static str, icon: &'static str, label: &'static str, on: bool, run: fn(&mut BrowserView, &mut Window, &mut Context<BrowserView>), theme: &Theme| {
            let this = this.clone();
            loom_ui::focus::ring(div(), theme)
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .when(!on, |d| d.aria_description("not available now"))
                .when(!on, |d| d.opacity(0.35))
                .tab_index(0)
                .size(px(28.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|d| d.bg(theme.fg.opacity(0.08)))
                .active(|d| d.bg(theme.fg.opacity(0.14)))
                .on_click(move |_, window, cx| {
                    if on {
                        this.update(cx, |b, cx| run(b, window, cx)).ok();
                    }
                })
                .map(|d| crate::tips::tip(d, label, None))
                .child(crate::icons::icon(icon, theme.quiet, 16.))
        };
        let title: SharedString = if self.title.is_empty() { "Browser".into() } else { self.title.clone().into() };
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .h(px(40.))
            .flex_shrink_0()
            .relative()
            .border_b_1()
            .border_color(theme.line)
            .child(button("browser-back", crate::icons::BACK, "Back (Alt+Left)", self.can_go.0, |b, _, _| b.go(-1), theme))
            .child(button("browser-forward", crate::icons::FORWARD, "Forward (Alt+Right)", self.can_go.1, |b, _, _| b.go(1), theme))
            .child(if self.loading {
                button("browser-stop", crate::icons::CLOSE, "Stop loading", true, |b, _, _| b.reload_or_stop(), theme)
            } else {
                button("browser-reload", crate::icons::RELOAD, "Reload (F5)", true, |b, _, _| b.reload_or_stop(), theme)
            })
            .child(
                div()
                    .id("browser-address")
                    .flex_1()
                    .min_w_0()
                    .mx(px(4.))
                    .font(loom_ui::fonts::font(loom_ui::fonts::MONO, gpui::FontWeight::NORMAL))
                    .text_size(px(12.))
                    // the page's title, which the bar has no room for
                    .map(|d| crate::tips::tip(d, title, None))
                    .child(self.address.clone()),
            )
            // the page in the user's own browser (loom's logins stay in loom's)
            .child(button("browser-outside", crate::icons::EXTERNAL, "Open in your own browser", web(&self.url), |b, _, cx| cx.open_url(&b.url), theme))
            .child(button("browser-close", crate::icons::CLOSE, "Close the browser (back to the chat)", true, |_, _, cx| cx.emit(Close), theme))
            // loading: a thin line under the bar
            .when(self.loading, |d| d.child(div().absolute().left_0().right_0().bottom_0().h(px(2.)).bg(theme.accent)))
    }
}

/// What the page's place says when there is no page to draw.
fn empty(theme: &Theme, head: &str, says: String) -> impl IntoElement + use<> {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(crate::icons::icon(crate::icons::GLOBE, theme.quiet.opacity(0.6), 32.))
        .child(div().text_size(px(15.)).text_color(theme.fg).child(head.to_owned()))
        .when(!says.is_empty(), |d| d.child(div().text_size(px(13.)).text_color(theme.quiet).child(says)))
}

/// Whether `url` is a web page (one the user's own browser can open).
fn web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// Whether a key pressed over the page goes to it: typing and editing keys (Ctrl+A, C, X, Z,
/// Y), not loom's shortcuts (Alt+…, Ctrl+K…), which stay loom's.
fn to_page(key: &str, m: &gpui::Modifiers) -> bool {
    // (F1-F12 are loom's: F2 renames, F5 reloads through loom)
    if m.alt || m.platform || (key.len() > 1 && key.starts_with('f') && key[1..].chars().all(|c| c.is_ascii_digit())) {
        return false;
    }
    !m.control || matches!(key, "a" | "c" | "x" | "z" | "y" | "backspace" | "delete" | "left" | "right" | "home" | "end")
}

/// What to open for `typed`: an address as is, or a bare host with https:// before it; none for
/// words (loom's browser has no search: typed words never leave loom).
fn address_of(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    if typed.contains("://") || typed.starts_with("about:") {
        return Some(typed.to_owned());
    }
    let host = typed.split(['/', '?', '#']).next().unwrap_or("");
    (host.contains('.') || host.starts_with("localhost")).then(|| format!("https://{typed}"))
}

impl Render for BrowserView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        let blank = !self.loading && (self.url.is_empty() || self.url == "about:blank");
        div()
            .id("browser")
            .role(Role::Region)
            .aria_label(format!("The project's browser: {}", if self.title.is_empty() { &self.url } else { &self.title }))
            .track_focus(&self.focus_handle)
            // (a context of its own: Alt+Left is the page's Back here, not loom's other pane)
            .key_context("Browser")
            .on_action(cx.listener(|b, _: &Back, _, _| b.go(-1)))
            .on_action(cx.listener(|b, _: &Forward, _, _| b.go(1)))
            .on_action(cx.listener(|b, _: &Reload, _, _| b.reload_or_stop()))
            .on_action(cx.listener(|b, _: &ToAddress, window, cx| b.focus_address(window, cx)))
            .on_action(cx.listener(|b, _: &Paste, _, cx| b.paste(cx)))
            .on_key_down(cx.listener(|b, e: &KeyDownEvent, window, cx| {
                // (the address box has its own keys)
                if !b.focus_handle.is_focused(window) {
                    return;
                }
                let m = e.keystroke.modifiers;
                // loom's shortcuts (Alt+1, Ctrl+K…) stay loom's; the page gets typing and editing
                if !to_page(&e.keystroke.key, &m) {
                    return;
                }
                let modifiers = i32::from(m.alt) | (i32::from(m.control) << 1) | (i32::from(m.platform) << 2) | (i32::from(m.shift) << 3);
                for event in key_events(&e.keystroke.key, e.keystroke.key_char.as_deref(), modifiers) {
                    b.send("Input.dispatchKeyEvent", event);
                }
                cx.stop_propagation();
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(self.bar(&theme, cx))
            .child(
                div()
                    .id("page")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .bg(theme.sidebar)
                    .on_mouse_down(MouseButton::Left, cx.listener(|b, e: &MouseDownEvent, window, cx| {
                        b.focus_handle.focus(window, cx);
                        b.mouse("mousePressed", "left", e.position, e.click_count);
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|b, e: &MouseUpEvent, _, _| b.mouse("mouseReleased", "left", e.position, e.click_count)))
                    // the page's own menus and middle clicks (a link in a new tab)
                    .on_mouse_down(MouseButton::Right, cx.listener(|b, e: &MouseDownEvent, _, _| b.mouse("mousePressed", "right", e.position, e.click_count)))
                    .on_mouse_up(MouseButton::Right, cx.listener(|b, e: &MouseUpEvent, _, _| b.mouse("mouseReleased", "right", e.position, e.click_count)))
                    .on_mouse_down(MouseButton::Middle, cx.listener(|b, e: &MouseDownEvent, _, _| b.mouse("mousePressed", "middle", e.position, e.click_count)))
                    .on_mouse_up(MouseButton::Middle, cx.listener(|b, e: &MouseUpEvent, _, _| b.mouse("mouseReleased", "middle", e.position, e.click_count)))
                    .on_mouse_move(cx.listener(|b, e: &MouseMoveEvent, _, _| b.mouse("mouseMoved", "none", e.position, 0)))
                    .on_scroll(cx.listener(|b, e: &ScrollEvent, _, _| {
                        let delta = e.delta.pixel_delta(px(20.));
                        if let Some((x, y)) = b.page_point(e.position) {
                            b.send("Input.dispatchMouseEvent", json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": -f32::from(delta.x), "deltaY": -f32::from(delta.y) }));
                        }
                    }))
                    .child(
                        canvas(move |bounds, _, cx| {
                            this.update(cx, |b, _| {
                                b.bounds = bounds;
                                b.fit_to(bounds);
                            })
                            .ok();
                        }, |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .map(|d| match (&self.ended, &self.frame) {
                        (Some(why), _) => d.child(empty(&theme, "The browser closed", format!("{why}. Open it again from the globe on the right."))),
                        // a blank page: what to do, not a black slab
                        _ if blank => d.child(empty(&theme, "No page open", "Type an address above (Ctrl+L), or an agent opens one here.".into())),
                        (None, Some(frame)) => d.child(img(frame.clone()).size_full().object_fit(gpui::ObjectFit::Contain)),
                        (None, None) => d.child(empty(&theme, "Opening the page…", String::new())),
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::key_events;

    #[test]
    fn an_address_is_opened_and_words_never_searched() {
        use super::address_of;
        assert_eq!(address_of(" example.com "), Some("https://example.com".into()));
        assert_eq!(address_of("localhost:3000/x"), Some("https://localhost:3000/x".into()));
        assert_eq!(address_of("http://a.b/c?d"), Some("http://a.b/c?d".into()));
        assert_eq!(address_of("about:blank"), Some("about:blank".into()));
        assert_eq!(address_of("my bank login"), None, "words: no search engine gets them");
        assert_eq!(address_of("notes"), None);
    }

    #[test]
    fn loom_keeps_its_shortcuts_over_the_page() {
        use super::to_page;
        let m = |control, alt| gpui::Modifiers { control, alt, ..Default::default() };
        assert!(to_page("a", &m(false, false)) && to_page("c", &m(true, false)), "typing and copying");
        assert!(!to_page("1", &m(false, true)) && !to_page("k", &m(true, false)), "Alt+1, Ctrl+K stay loom's");
    }

    #[test]
    fn keys_reach_the_page_as_cdp_wants() {
        let enter = key_events("enter", None, 0);
        assert_eq!((enter[0]["key"].as_str(), enter[0]["windowsVirtualKeyCode"].as_i64(), enter[0]["text"].as_str()), (Some("Enter"), Some(13), Some("\r")));
        let a = key_events("a", Some("a"), 0);
        assert_eq!((a[0]["type"].as_str(), a[0]["text"].as_str(), a[0]["windowsVirtualKeyCode"].as_i64()), (Some("keyDown"), Some("a"), Some(65)));
        let dollar = key_events("4", Some("$"), 8);
        assert_eq!((dollar[0]["text"].as_str(), dollar[0]["windowsVirtualKeyCode"].as_i64()), (Some("$"), Some(0)), "typed, not Home");
        let ctrl_a = key_events("a", Some("a"), 2);
        assert!(ctrl_a[0].get("text").is_none(), "Ctrl+A selects, it doesn't type");
        assert!(key_events("f13", None, 0).is_empty());
    }
}
