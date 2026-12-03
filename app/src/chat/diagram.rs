//! Diagrams: drawn off the UI thread once per code, kept by key, and shown as a row (the
//! picture, or its code once toggled).

use super::*;
use super::render::{Act, Do, Segs, code_block, fg, font_px, quiet, theme};
use super::rows::Part;
use gpui::{AnyElement, SharedString};

impl Chat {
    /// Draws a diagram off the UI thread (Mermaid runs a headless browser), once.
    pub(super) fn draw_diagram(&mut self, lang: String, code: String, cx: &mut Context<Self>) {
        let key = diagram_key(&lang, &code);
        if self.diagrams.borrow().contains_key(&key) {
            return;
        }
        self.diagrams.borrow_mut().insert(key, Diagram::Drawing);
        let dark = Theme::of(cx).window.l < 0.5;
        let work = cx.background_executor().spawn(async move {
            let svg = if lang.eq_ignore_ascii_case("mermaid") { loom_core::diagram::mermaid(&code, dark) } else { Ok(code) };
            svg.map(|svg| std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, svg.into_bytes())))
        });
        cx.spawn(async move |this, cx| {
            let drawn = work.await;
            this.update(cx, |chat, cx| {
                chat.diagrams.borrow_mut().insert(key, match drawn {
                    Ok(image) => Diagram::Ready(image),
                    Err(why) => Diagram::Failed(why),
                });
                // Its row changes height.
                chat.list.remeasure();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// A diagram as drawn: being drawn, its picture, or why it couldn't be.
pub enum Diagram {
    Drawing,
    Ready(std::sync::Arc<gpui::Image>),
    Failed(String),
}

/// The chat's diagrams, by `diagram_key`.
pub type Diagrams = Rc<std::cell::RefCell<std::collections::HashMap<u64, Diagram>>>;

/// A diagram's key: its language and code.
pub fn diagram_key(lang: &str, code: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (lang.to_ascii_lowercase(), code).hash(&mut hasher);
    hasher.finish()
}

/// The tallest a diagram is drawn (an SVG can say any size it likes).
const TALLEST: f32 = 1600.0;

/// A diagram row: its picture (or code, once toggled), and a button to switch.
#[allow(clippy::too_many_arguments)]
pub(super) fn diagram_row(lang: &str, code: &str, lines: &[Vec<loom_proto::blocks::Run>], part: &Part, segs: &mut Segs, act: &Do, diagrams: &Diagrams, toggled: bool) -> AnyElement {
    let key = diagram_key(lang, code);
    let id = format!("diagram-{key:x}");
    let (on_click, click_id) = (act.clone(), id.clone());
    let switch = div()
        .id(SharedString::from(id.clone()))
        .role(A11yRole::Button)
        .aria_label(if toggled { "Show the diagram" } else { "Show the code" })
        .tab_index(0)
        .px(px(8.0))
        .rounded(px(6.0))
        .text_size(px(font_px() * 0.85))
        .text_color(quiet())
        .cursor_pointer()
        .hover(|s| s.text_color(fg(1.0)))
        .focus_visible(|s| s.text_color(fg(1.0)))
        .on_click(move |_, window, cx| on_click(Act::Toggle(click_id.clone()), window, cx))
        .child(if toggled { "Diagram" } else { "Code" });
    if toggled {
        // The code box has its own header (language, Copy): only the switch above it.
        return div().flex().flex_col().child(div().flex().justify_end().child(switch)).child(code_block(lang, code, lines, part, segs, act)).into_any_element();
    }
    let head = div().flex().justify_between().items_center().pb(px(4.0)).text_size(px(font_px() * 0.85)).text_color(quiet()).child(lang.to_owned()).child(switch);
    segs.skip();
    let body = match diagrams.borrow().get(&key) {
        Some(Diagram::Ready(image)) => div()
            .id(SharedString::from(format!("{id}-picture")))
            .role(A11yRole::Image)
            .aria_label(format!("A {lang} diagram"))
            .max_h(px(TALLEST))
            .child(gpui::img(image.clone()).max_w_full().max_h(px(TALLEST)).object_fit(gpui::ObjectFit::Contain))
            .into_any_element(),
        Some(Diagram::Failed(why)) => div().text_color(theme().err).child(format!("Couldn't draw it: {why}")).into_any_element(),
        _ => div().text_color(quiet()).child("Drawing the diagram…").into_any_element(),
    };
    div().flex().flex_col().mb(px(14.0)).child(head).child(body).into_any_element()
}
