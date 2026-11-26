//! The project's browser, live (core's `Screencast`: CDP frames): the page drawn as it is, and
//! the user's clicks, scrolls and keys passed to it, so a login or a captcha can be taken over
//! from loom.

use std::sync::Arc;

use gpui::{
    Bounds, Context, FocusHandle, Image, ImageFormat, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, ScrollEvent, Task, Window, canvas, div,
    img, prelude::*, px,
};
use loom_core::browser::{Screencast, Shown};
use loom_ui::theme::Theme;
use serde_json::{Value, json};

pub struct BrowserView {
    cast: Option<Screencast>,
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
                        }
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
        BrowserView { cast: Some(cast), frame: None, page: (0., 0.), title: String::new(), url: String::new(), ended: None, bounds: Bounds::default(), focus_handle, _follow: follow }
    }

    /// A point of the window as the page's CSS pixels (the frame is drawn scaled to fit).
    fn page_point(&self, p: Point<Pixels>) -> Option<(f64, f64)> {
        let (w, h) = (f32::from(self.bounds.size.width) as f64, f32::from(self.bounds.size.height) as f64);
        if w <= 0. || h <= 0. || self.page.0 <= 0. {
            return None;
        }
        let x = (f32::from(p.x - self.bounds.left()) as f64) / w * self.page.0;
        let y = (f32::from(p.y - self.bounds.top()) as f64) / h * self.page.1;
        Some((x.clamp(0., self.page.0), y.clamp(0., self.page.1)))
    }

    fn send(&self, method: &str, params: Value) {
        if let Some(cast) = &self.cast {
            cast.send(method, params);
        }
    }

    fn mouse(&self, kind: &str, p: Point<Pixels>, clicks: usize) {
        if let Some((x, y)) = self.page_point(p) {
            self.send("Input.dispatchMouseEvent", json!({ "type": kind, "x": x, "y": y, "button": if kind == "mouseMoved" { "none" } else { "left" }, "clickCount": clicks }));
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

impl Render for BrowserView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        let (w, h) = self.page;
        div()
            .id("browser")
            .role(Role::Region)
            .aria_label(format!("The project's browser: {}", if self.title.is_empty() { &self.url } else { &self.title }))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|b, e: &KeyDownEvent, _, cx| {
                let m = &e.keystroke.modifiers;
                let modifiers = i32::from(m.alt) | (i32::from(m.control) << 1) | (i32::from(m.platform) << 2) | (i32::from(m.shift) << 3);
                for event in key_events(&e.keystroke.key, e.keystroke.key_char.as_deref(), modifiers) {
                    b.send("Input.dispatchKeyEvent", event);
                }
                cx.stop_propagation();
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .flex()
                    .gap(px(10.))
                    .text_size(px(12.))
                    .text_color(theme.quiet)
                    .child(div().text_color(theme.fg).child(if self.title.is_empty() { "Browser".to_owned() } else { self.title.clone() }))
                    .child(div().flex_1().truncate().child(self.url.clone())),
            )
            .child(
                div()
                    .id("page")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .bg(theme.sidebar)
                    .on_mouse_down(MouseButton::Left, cx.listener(|b, e: &MouseDownEvent, window, cx| {
                        b.focus_handle.focus(window, cx);
                        b.mouse("mousePressed", e.position, e.click_count);
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|b, e: &MouseUpEvent, _, _| b.mouse("mouseReleased", e.position, e.click_count)))
                    .on_mouse_move(cx.listener(|b, e: &MouseMoveEvent, _, _| b.mouse("mouseMoved", e.position, 0)))
                    .on_scroll(cx.listener(|b, e: &ScrollEvent, _, _| {
                        let delta = e.delta.pixel_delta(px(20.));
                        if let Some((x, y)) = b.page_point(e.position) {
                            b.send("Input.dispatchMouseEvent", json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": -f32::from(delta.x), "deltaY": -f32::from(delta.y) }));
                        }
                    }))
                    .child(
                        canvas(move |bounds, _, cx| { this.update(cx, |b, _| b.bounds = bounds).ok(); }, |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .children(self.frame.clone().map(|frame| img(frame).size_full().object_fit(gpui::ObjectFit::Fill)))
                    .children(self.ended.clone().map(|why| div().p(px(16.)).text_color(theme.err).child(format!("The browser view ended: {why}"))))
                    .when(self.frame.is_none() && self.ended.is_none(), |d| d.child(div().p(px(16.)).text_color(theme.quiet).child(format!("Waiting for the page… ({w:.0}×{h:.0})")))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::key_events;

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
