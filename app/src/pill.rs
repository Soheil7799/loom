//! The "needs you" pill: while an agent waits on the user (a question, a permission) and
//! loom's window isn't in front, a small bar on top of every other window (a Wayland
//! layer-shell surface, top right), saying who asks and what, with Allow and Deny for a
//! permission and Open for the rest. It takes no keyboard focus (clicks only), so it never
//! steals typing from the app in front. Settings' "needs_you_pill" turns it off; a
//! compositor without layer-shell (X11, some Wayland ones) never shows it.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{App, AppContext as _, Bounds, Context, SharedString, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, prelude::*, px, size};
use loom_core::window::conn;
use loom_core::window::feed::Feed;
use loom_ui::button::small;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

use crate::agents::Agents;

/// What the pill says: the agent, its question, and how it can be answered from here.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub agent: u32,
    pub title: String,
    pub question: String,
    /// Its question entry and the options allowing and denying (a permission's), if both.
    pub permission: Option<(String, String, String)>,
    /// Others waiting besides it.
    pub more: usize,
}

/// The first agent waiting on the user, from the `overview` and `agents` items: its first
/// question (a permission answerable here unless it is a form).
pub fn first_ask(overview: &[Value], agents: &[Value]) -> Option<Ask> {
    let waiting: Vec<&Value> = overview.iter().filter(|o| o["questions"].as_array().is_some_and(|q| !q.is_empty())).collect();
    let first = waiting.first()?;
    let id = first["id"].as_str()?;
    let q = &first["questions"][0];
    let title = agents.iter().find(|a| a["id"].as_str() == Some(id)).and_then(|a| a["title"].as_str()).unwrap_or("An agent").to_owned();
    let permission = permission(q);
    Some(Ask { agent: id.parse().ok()?, title, question: q["title"].as_str().unwrap_or("asks you something").to_owned(), permission, more: waiting.len() - 1 })
}

/// Question `q` (an `overview` item's) as a permission answerable outside the chat: its entry
/// and the options allowing and denying it once; None for a form or anything else.
pub fn permission(q: &Value) -> Option<(String, String, String)> {
    let options = q["options"].as_array().map(Vec::as_slice).unwrap_or_default();
    // Once only: a standing allow (a plan's "and bypass permissions", "always") is the chat's,
    // where it is read in full, never a click on a bar over another app.
    let of = |kind: &str| options.iter().find(|o| o["kind"] == kind).and_then(|o| o["id"].as_str().map(str::to_owned));
    match (q["form"] == true, q["entry"].as_str(), of("allow_once"), of("reject_once")) {
        (false, Some(entry), Some(allow), Some(deny)) => Some((entry.to_owned(), allow, deny)),
        _ => None,
    }
}

/// The pill's window, and what it shows.
struct Pill {
    ask: Ask,
    main: WindowHandle<Agents>,
    /// When it last changed: a click within a moment of that is taken for the question
    /// before, so it does nothing (never Allow on a question not yet read).
    changed: std::time::Instant,
}

/// How long after the pill changes its buttons wait (Home's Allow and Deny too).
pub(crate) const SETTLE: std::time::Duration = std::time::Duration::from_millis(600);

impl Render for Pill {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let ask = self.ask.clone();
        let main = self.main;
        let mut text = format!("{} · {}", ask.title, ask.question);
        if ask.more > 0 {
            text.push_str(&format!(" (+{} waiting)", ask.more));
        }
        let changed = self.changed;
        let open = move |_: &mut Window, cx: &mut App| {
            main.update(cx, |agents, window, cx| {
                window.activate_window();
                agents.focus(ask.agent, window, cx);
            })
            .ok();
        };
        let answer = |option: String, agent: u32, entry: String| {
            move |_: &mut Window, _: &mut App| {
                if changed.elapsed() >= SETTLE {
                    conn::command("loom pill", "answer", json!({ "agent": agent.to_string(), "entry": entry, "option": option }));
                }
            }
        };
        let mut row = div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .rounded(px(10.))
            .bg(theme.window)
            .border_1()
            .border_color(theme.line)
            .text_size(px(13.))
            .text_color(theme.fg)
            .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(theme.wait))
            .child(div().flex_1().min_w_0().truncate().child(SharedString::from(text)));
        // Just changed: its buttons look off until they take clicks, then it draws again.
        let settling = self.changed.elapsed() < SETTLE;
        if settling {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SETTLE).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        if let Some((entry, allow, deny)) = &self.ask.permission {
            row = row
                .child(small("pill-allow", "Allow", &theme, answer(allow.clone(), self.ask.agent, entry.clone())).when(settling, |b| b.opacity(0.5)))
                .child(small("pill-deny", "Deny", &theme, answer(deny.clone(), self.ask.agent, entry.clone())).when(settling, |b| b.opacity(0.5)));
        }
        row.child(small("pill-open", "Open", &theme, open))
    }
}

/// The pill shown or gone as agents wait and loom's window comes and goes from the front.
struct Watch {
    main: WindowHandle<Agents>,
    overview: Option<Feed>,
    agents: Option<Feed>,
    shown: Option<WindowHandle<Pill>>,
    /// The compositor refused a layer-shell surface: never asked again this run.
    unsupported: bool,
}

/// Follows what waits on the user for the window `main`: the pill opens and closes with it.
pub fn follow(main: WindowHandle<Agents>, cx: &mut App) {
    let (wake, woken) = async_channel::bounded::<()>(1);
    let feed = |resource: &str| {
        let wake = wake.clone();
        Feed::new(resource, move || {
            let _ = wake.try_send(());
        })
    };
    let watch = Rc::new(RefCell::new(Watch { main, overview: feed("overview"), agents: feed("agents"), shown: None, unsupported: false }));
    // A question coming wakes it at once; the window leaving the front is looked at each
    // second (GPUI tells a view, not the app, of that).
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            while wake.try_send(()).is_ok() || !wake.is_closed() {
                executor.timer(std::time::Duration::from_secs(1)).await;
            }
        })
        .detach();
    cx.spawn(async move |cx| {
        while woken.recv().await.is_ok() {
            cx.update(|cx| refresh(&watch, cx));
        }
    })
    .detach();
}

fn refresh(watch: &Rc<RefCell<Watch>>, cx: &mut App) {
    let mut w = watch.borrow_mut();
    // (drained either way: what isn't taken would pile up)
    for feed in [&w.overview, &w.agents].into_iter().flatten() {
        feed.update();
    }
    // Off (or never possible here): a pill shown goes.
    if !loom_core::settings::get().needs_you_pill || loom_core::settings::notices_held() || w.unsupported {
        if let Some(shown) = w.shown.take() {
            shown.update(cx, |_, window, _| window.remove_window()).ok();
        }
        return;
    }
    let ask = match (&w.overview, &w.agents) {
        (Some(o), Some(a)) => first_ask(&o.items(), &a.items()),
        _ => None,
    };
    let in_front = w.main.update(cx, |_, window, _| window.is_window_active()).unwrap_or(true);
    let wanted = ask.filter(|_| !in_front && !w.unsupported && loom_core::settings::get().needs_you_pill);
    match (wanted, w.shown) {
        (None, Some(shown)) => {
            shown.update(cx, |_, window, _| window.remove_window()).ok();
            w.shown = None;
        }
        (Some(ask), Some(shown)) => {
            let gone = shown
                .update(cx, |pill, _, cx| {
                    if pill.ask != ask {
                        pill.ask = ask.clone();
                        pill.changed = std::time::Instant::now();
                        cx.notify();
                    }
                })
                .is_err();
            if gone {
                w.shown = None;
            }
        }
        (Some(ask), None) => {
            let main = w.main;
            let options = WindowOptions {
                kind: WindowKind::LayerShell(LayerShellOptions {
                    namespace: "loom-needs-you".into(),
                    layer: Layer::Top,
                    anchor: Anchor::TOP | Anchor::RIGHT,
                    exclusive_zone: None,
                    exclusive_edge: None,
                    margin: Some((px(12.), px(12.), px(0.), px(0.))),
                    keyboard_interactivity: KeyboardInteractivity::None,
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: size(px(460.), px(44.)) })),
                window_background: WindowBackgroundAppearance::Transparent,
                focus: false,
                show: true,
                ..Default::default()
            };
            match cx.open_window(options, |_, cx| cx.new(|_| Pill { ask, main, changed: std::time::Instant::now() })) {
                Ok(shown) => w.shown = Some(shown),
                Err(err) => {
                    eprintln!("loom: no needs-you pill on this desktop: {err}");
                    w.unsupported = true;
                }
            }
        }
        (None, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pill_says_the_first_waiting_agent_and_how_to_answer_it() {
        let agents = json!([{ "id": "3", "title": "fix auth" }, { "id": "4", "title": "docs" }]);
        let overview = json!([
            { "id": "2", "questions": [] },
            { "id": "3", "questions": [{ "entry": "e9", "title": "Run cargo test", "form": false, "options": [{ "id": "o1", "kind": "allow_once" }, { "id": "o2", "kind": "reject_once" }] }] },
            { "id": "4", "questions": [{ "entry": "e2", "title": "Which one?", "form": true, "options": [] }] },
        ]);
        let ask = first_ask(overview.as_array().unwrap(), agents.as_array().unwrap()).unwrap();
        assert_eq!((ask.agent, ask.title.as_str(), ask.question.as_str(), ask.more), (3, "fix auth", "Run cargo test", 1));
        assert_eq!(ask.permission, Some(("e9".into(), "o1".into(), "o2".into())));
        let plan = json!([{ "id": "3", "questions": [{ "entry": "e5", "title": "Ready to code?", "form": false, "options": [{ "id": "bypass", "kind": "allow_always" }, { "id": "edits", "kind": "allow_always" }, { "id": "keep", "kind": "reject_once" }] }] }]);
        assert_eq!(first_ask(plan.as_array().unwrap(), agents.as_array().unwrap()).unwrap().permission, None, "a plan's standing allows are answered in the chat");
        let form = json!([{ "id": "4", "questions": [{ "entry": "e2", "title": "Which one?", "form": true, "options": [{ "id": "a", "kind": "allow_once" }, { "id": "b", "kind": "reject_once" }] }] }]);
        assert_eq!(first_ask(form.as_array().unwrap(), agents.as_array().unwrap()).unwrap().permission, None, "a form is answered in the chat");
        assert_eq!(first_ask(&[], agents.as_array().unwrap()), None);
    }
}
