//! Diagrams: SVG drawn as a picture, Mermaid drawn by libnevis (the Notes editor's renderer),
//! kept by key and shown as a row (the picture, or its code once toggled).

use super::*;
use super::render::{Act, Do, Segs, code_block, fg, font_px, quiet};
use super::rows::Part;
use gpui::{AnyElement, AvailableSpace, Bounds, ElementId, GlobalElementId, LayoutId, SharedString, Style};
use std::sync::Arc;

/// Whether a code block is drawn as a diagram: SVG always, Mermaid when it is a kind libnevis
/// draws (flowchart, state, class, Gantt, sequence); anything else shows as its code.
pub fn drawable(lang: &str, code: &str) -> bool {
    use libnevis::nevis_core::{classes, flowchart, gantt, sequence, state};
    match lang.to_ascii_lowercase().as_str() {
        "svg" => true,
        // The same kinds, in the same order, as `libnevis::diagrams::make` tries.
        "mermaid" => flowchart::parse(code).is_some() || state::parse(code).is_some() || classes::parse(code).is_some() || gantt::parse(code).is_some() || sequence::parse(code).is_some(),
        _ => false,
    }
}

/// A diagram as kept: an SVG's picture, or a Mermaid diagram as last laid out.
#[derive(Clone)]
pub enum Diagram {
    Svg(Arc<gpui::Image>),
    Mermaid(Laid),
}

/// A Mermaid diagram as laid out: for this room, text size and theme (any change lays it out
/// again).
type Laid = Rc<RefCell<Option<(Pixels, Pixels, Theme, Option<libnevis::diagrams::Diagram>)>>>;

/// The chat's diagrams, by `diagram_key`.
pub type Diagrams = Rc<RefCell<std::collections::HashMap<u64, Diagram>>>;

/// A diagram's key: its language and code.
pub fn diagram_key(lang: &str, code: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (lang.to_ascii_lowercase(), code).hash(&mut hasher);
    hasher.finish()
}

/// A Mermaid diagram as an element: as wide as its row, as tall as libnevis draws it there.
struct Mermaid {
    /// The block with its fences (what `libnevis::diagrams::make` reads).
    source: String,
    font: Pixels,
    theme: Theme,
    laid: Laid,
}

impl Element for Mermaid {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, window: &mut Window, _: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let (source, font, theme, laid) = (self.source.clone(), self.font, self.theme, self.laid.clone());
        let id = window.request_measured_layout(style, move |known, available, window, _| {
            let room = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => px(COLUMN_MAX),
            });
            let mut laid = laid.borrow_mut();
            if !matches!(&*laid, Some((r, f, t, _)) if *r == room && *f == font && *t == theme) {
                let drawn = libnevis::diagrams::make(&source, room, font, &crate::editor::style(&theme), window);
                *laid = Some((room, font, theme, drawn));
            }
            let height = laid.as_ref().and_then(|(.., drawn)| drawn.as_ref()).map_or(px(0.), |d| d.size.height);
            gpui::size(room, height)
        });
        (id, ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut Window, _: &mut App) {}

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        if let Some((.., Some(drawn))) = &*self.laid.borrow() {
            let origin = point(bounds.origin.x + (bounds.size.width - drawn.size.width) / 2., bounds.origin.y);
            if let Err(e) = drawn.paint(origin, window, cx) {
                eprintln!("loom: couldn't paint a Mermaid diagram: {e}");
            }
        }
    }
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
    let kept = diagrams
        .borrow_mut()
        .entry(key)
        .or_insert_with(|| {
            if lang.eq_ignore_ascii_case("svg") { Diagram::Svg(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, code.as_bytes().to_vec()))) } else { Diagram::Mermaid(Laid::default()) }
        })
        .clone();
    let picture = div().id(SharedString::from(format!("{id}-picture"))).role(A11yRole::Image).aria_label(format!("A {lang} diagram"));
    let body = match kept {
        Diagram::Svg(image) => picture.max_h(px(TALLEST)).child(gpui::img(image).max_w_full().max_h(px(TALLEST)).object_fit(gpui::ObjectFit::Contain)),
        Diagram::Mermaid(laid) => picture.w_full().child(Mermaid { source: format!("```mermaid\n{code}\n```"), font: px(font_px()), theme: super::render::theme(), laid }),
    };
    div().flex().flex_col().mb(px(14.0)).child(head).child(body).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::drawable;

    #[test]
    fn libnevis_kinds_are_drawn_and_the_rest_show_as_code() {
        for code in [
            "graph TD\n  A[Start] --> B{Ok?}\n  B -->|yes| C[Done]",
            "flowchart LR\n  a --> b",
            "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Busy",
            "classDiagram\n  Animal <|-- Duck\n  Animal : +int age",
            "gantt\n  title Plan\n  dateFormat YYYY-MM-DD\n  section A\n  Task one :a1, 2026-01-01, 3d",
            "sequenceDiagram\n  Alice->>Bob: Hi\n  Bob-->>Alice: Hello",
        ] {
            assert!(drawable("mermaid", code), "not drawn: {code}");
        }
        for code in ["pie title Pets\n  \"Dogs\" : 3\n  \"Cats\" : 2", "erDiagram\n  CUSTOMER ||--o{ ORDER : places", "mindmap\n  root((loom))\n    chat", "gitGraph\n  commit\n  branch dev", "not a diagram"] {
            assert!(!drawable("mermaid", code), "drawn: {code}");
        }
        assert!(drawable("SVG", "<svg/>"));
        assert!(!drawable("rust", "graph TD\n  A --> B"));
    }
}
