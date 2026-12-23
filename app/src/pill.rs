//! The "needs you" pill: while an agent waits on the user (a question, a permission) and
//! loom's window isn't in front, a small bar on top of every other window (a Wayland
//! layer-shell surface, top right), saying who asks and what, with Allow and Deny for a
//! permission and Open for the rest. It takes no keyboard focus (clicks only), so it never
//! steals typing from the app in front. Settings' "needs_you_pill" turns it off; a
//! compositor without layer-shell (X11, some Wayland ones) never shows it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{App, AppContext as _, Bounds, Context, SharedString, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, prelude::*, px, size};
use loom_core::window::conn;
use loom_core::window::feed::Feed;
use loom_ui::button::small;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

use crate::agents::{Agents, TextScale};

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
    // A permission it can't show whole: no Allow here, opened to be read.
    let (question, permission) = match permission(q) {
        Some((entry, allow, deny)) if readable(q, &allow, PILL_READABLE) => (q["title"].as_str().unwrap_or_default().to_owned(), Some((entry, allow, deny))),
        Some((_, allow, _)) => (read_it_there(q, &allow), None),
        None => (q["title"].as_str().unwrap_or("asks you something").to_owned(), None),
    };
    Some(Ask { agent: id.parse().ok()?, title, question, permission, more: waiting.len() - 1 })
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

/// What keeps Allow and Deny (and Alt+Y / Alt+N) on Home and in a chat from answering a
/// permission nobody read: each waits `SETTLE` from when it came, from the last answer (the
/// keyboard then on the next one, a second click on the place) and from what is shown last
/// moving; a key that answered one answers nothing more until let go (a held key repeats);
/// one answered here takes no second answer.
#[derive(Default)]
pub(crate) struct Settle {
    from: Option<Instant>,
    held: bool,
    /// Answered here, until loomd says it is gone: each agent's entry, and whether allowed.
    answered: std::collections::HashMap<u32, (String, bool)>,
}

impl Settle {
    /// Whether agent `agent`'s permission `entry`, shown `since`, takes an answer at `now`
    /// (`by_key`: from Alt+Y / Alt+N).
    pub(crate) fn ready(&self, agent: u32, entry: &str, since: Instant, by_key: bool, now: Instant) -> bool {
        !(by_key && self.held) && self.answered(agent, entry).is_none() && !self.settling(since, now)
    }

    /// Whether a permission shown `since` still settles at `now` (its buttons look off).
    pub(crate) fn settling(&self, since: Instant, now: Instant) -> bool {
        now.saturating_duration_since(self.from.map_or(since, |from| from.max(since))) < SETTLE
    }

    /// Whether agent `agent`'s permission `entry` was answered here: allowed or not.
    pub(crate) fn answered(&self, agent: u32, entry: &str) -> Option<bool> {
        self.answered.get(&agent).filter(|(e, _)| e == entry).map(|(_, allowed)| *allowed)
    }

    /// One answered at `now`: every other waits the settle delay again.
    pub(crate) fn answer(&mut self, agent: u32, entry: String, allow: bool, by_key: bool, now: Instant) {
        self.answered.insert(agent, (entry, allow));
        self.held = by_key;
        self.from = Some(now);
    }

    /// The rows moved at `now`: every permission waits the settle delay again.
    pub(crate) fn moved(&mut self, now: Instant) {
        self.from = Some(now);
    }

    /// Whether what is shown moved (or was answered) less than the settle delay before `now`: a
    /// click on what just came under the pointer waits too.
    pub(crate) fn moving(&self, now: Instant) -> bool {
        self.from.is_some_and(|from| now.saturating_duration_since(from) < SETTLE)
    }

    /// A key let go.
    pub(crate) fn released(&mut self) {
        self.held = false;
    }

    /// The permissions still waiting (`asks`, each agent's entry): the others' answers forgotten.
    pub(crate) fn gone(&mut self, asks: &std::collections::HashMap<u32, String>) {
        self.answered.retain(|agent, (entry, _)| asks.get(agent) == Some(entry));
    }
}

/// The longest tool line the pill's Allow stands beside: what fits beside its buttons, whole.
const PILL_READABLE: usize = 30;

/// Whether all that permission question `q` (`allow`: its allow-once option) asks can be read
/// where it is shown with Allow (Home's row, the pill), at most `longest` characters, so Allow
/// allows only what was read: a tool's plain permission (a plan to approve, a page to open,
/// say what in their conversation only), its line whole (not a heredoc's first line, not cut).
pub(crate) fn readable(q: &Value, allow: &str, longest: usize) -> bool {
    let title = q["title"].as_str().unwrap_or_default();
    // (the allow-once id of core's provider::claude::tools: renamed there, Allow is only no
    // longer offered outside the chat)
    allow == "allow-once" && !title.contains(['\n', '…']) && title.chars().count() <= longest
}

/// What a permission says instead where Allow isn't offered for it (`readable` false).
pub(crate) fn read_it_there(q: &Value, allow: &str) -> String {
    if allow == "allow-once" {
        return "Wants to run a long command: open it to read it".to_owned();
    }
    let title = q["title"].as_str().unwrap_or("It asks something").split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{title}: open it to read it")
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
        let more = if ask.more > 0 { format!(" (+{} waiting)", ask.more) } else { String::new() };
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
            // (who asks gives way: a permission with Allow is shown whole, `PILL_READABLE`)
            .child(div().flex_1().min_w_0().flex().child(div().min_w_0().truncate().child(SharedString::from(format!("{} · ", ask.title)))).child(div().when(ask.permission.is_some(), |d| d.flex_shrink_0()).min_w_0().truncate().child(SharedString::from(format!("{}{more}", ask.question)))));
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
                        pill.changed = Instant::now();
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
            // As big as loom's own window draws things.
            let zoom = TextScale::of(cx);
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
                window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: size(px(460.) * zoom, px(44.) * zoom) })),
                window_background: WindowBackgroundAppearance::Transparent,
                focus: false,
                show: true,
                ..Default::default()
            };
            let shown = cx.open_window(options, |window, cx| {
                window.set_zoom(zoom, cx);
                cx.new(|_| Pill { ask, main, changed: Instant::now() })
            });
            match shown {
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
            { "id": "3", "questions": [{ "entry": "e9", "title": "Run cargo test", "form": false, "options": [{ "id": "allow-once", "kind": "allow_once" }, { "id": "o2", "kind": "reject_once" }] }] },
            { "id": "4", "questions": [{ "entry": "e2", "title": "Which one?", "form": true, "options": [] }] },
        ]);
        let ask = first_ask(overview.as_array().unwrap(), agents.as_array().unwrap()).unwrap();
        assert_eq!((ask.agent, ask.title.as_str(), ask.question.as_str(), ask.more), (3, "fix auth", "Run cargo test", 1));
        assert_eq!(ask.permission, Some(("e9".into(), "allow-once".into(), "o2".into())));
        let plan = json!([{ "id": "3", "questions": [{ "entry": "e5", "title": "Ready to code?", "form": false, "options": [{ "id": "bypass", "kind": "allow_always" }, { "id": "edits", "kind": "allow_always" }, { "id": "keep", "kind": "reject_once" }] }] }]);
        assert_eq!(first_ask(plan.as_array().unwrap(), agents.as_array().unwrap()).unwrap().permission, None, "a plan's standing allows are answered in the chat");
        let form = json!([{ "id": "4", "questions": [{ "entry": "e2", "title": "Which one?", "form": true, "options": [{ "id": "a", "kind": "allow_once" }, { "id": "b", "kind": "reject_once" }] }] }]);
        assert_eq!(first_ask(form.as_array().unwrap(), agents.as_array().unwrap()).unwrap().permission, None, "a form is answered in the chat");
        assert_eq!(first_ask(&[], agents.as_array().unwrap()), None);
    }

    #[test]
    fn a_permission_just_shown_takes_no_answer() {
        let now = Instant::now();
        assert!(!Settle::default().ready(1, "e1", now, false, now + SETTLE / 2), "within the settle delay: nothing sent");
        assert!(Settle::default().ready(1, "e1", now, false, now + SETTLE));
    }

    #[test]
    fn a_second_press_never_answers_the_next_permission_unread() {
        // Two permissions, both shown long ago: A is answered by Alt+Y, the keyboard moves to B.
        let t0 = Instant::now();
        let shown = t0;
        let at = |ms: u64| t0 + SETTLE * 3 + std::time::Duration::from_millis(ms);
        let mut settle = Settle::default();
        assert!(settle.ready(1, "a", shown, true, at(0)));
        settle.answer(1, "a".into(), true, true, at(0));
        // Pressed again fast (or a double click): B waits the settle delay again, A takes no second answer.
        assert!(!settle.ready(2, "b", shown, true, at(80)), "double press: B is not answered");
        assert!(!settle.ready(2, "b", shown, false, at(80)), "double click: B is not answered");
        assert!(!settle.ready(1, "a", shown, false, at(2000)), "A answered once only");
        assert_eq!(settle.answered(1, "a"), Some(true));
        // Held: the key's repeats answer nothing, however long it is held.
        assert!(!settle.ready(2, "b", shown, true, at(5000)), "held key: B is not answered");
        assert!(settle.ready(2, "b", shown, false, at(5000)), "a click on B, read and settled, is");
        // Let go and pressed again, once B has settled: B is answered.
        settle.released();
        assert!(settle.ready(2, "b", shown, true, at(5000)));
        // Rows moving under the pointer: the settle delay again.
        settle.moved(at(6000));
        assert!(!settle.ready(2, "b", shown, false, at(6100)) && settle.ready(2, "b", shown, false, at(7000)));
        // A gone from loomd: its answer forgotten.
        settle.gone(&std::collections::HashMap::from([(2, "b".to_owned())]));
        assert_eq!(settle.answered(1, "a"), None);
    }

    #[test]
    fn allow_stands_only_beside_what_can_be_read_whole() {
        let q = |title: &str| json!({ "title": title });
        assert!(readable(&q("deploy prod"), "allow-once", 80));
        assert!(!readable(&q("cat > notes.txt <<EOF\nline one\nEOF"), "allow-once", 80), "a heredoc");
        assert!(!readable(&q("cat > notes.txt <<EOF …"), "allow-once", 80), "a line cut");
        assert!(!readable(&q(&"x".repeat(81)), "allow-once", 80), "too long for the row");
        assert!(!readable(&q("Approve Plan"), "exit-plan-default", 80), "a plan, read in its conversation");
        assert!(!readable(&q("Sign in"), "open", 80), "a page to open");
    }

    #[test]
    fn the_pill_offers_allow_only_beside_a_line_it_shows_whole() {
        let agents = json!([{ "id": "3", "title": "fix auth" }]);
        let asking = |title: &str, allow: &str| json!([{ "id": "3", "questions": [{ "entry": "e1", "title": title, "form": false, "options": [{ "id": allow, "kind": "allow_once" }, { "id": "no", "kind": "reject_once" }] }] }]);
        let ask = |o: Value| first_ask(o.as_array().unwrap(), agents.as_array().unwrap()).unwrap();
        assert!(ask(asking("cargo test", "allow-once")).permission.is_some());
        let heredoc = ask(asking("cat > a <<EOF\nx\nEOF", "allow-once"));
        assert_eq!((heredoc.permission, heredoc.question.as_str()), (None, "Wants to run a long command: open it to read it"));
        assert_eq!(ask(asking(&"x".repeat(PILL_READABLE + 1), "allow-once")).permission, None, "longer than the pill shows");
        let plan = ask(asking("Approve Plan", "exit-plan-default"));
        assert_eq!((plan.permission, plan.question.as_str()), (None, "Approve Plan: open it to read it"));
    }
}
