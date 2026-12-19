//! Diagrams: SVG drawn as a picture, Mermaid drawn by libnevis (the Notes editor's renderer),
//! kept by key and shown as a row (the picture, or its code once toggled).

use super::*;
use super::render::{Act, Do, Segs, code_block, fg, font_px, quiet};
use super::rows::Part;
use gpui::{AnyElement, AvailableSpace, Bounds, ElementId, GlobalElementId, LayoutId, SharedString, Style};
use std::sync::Arc;

/// Mermaid blocks already read, by `diagram_key`: drawn or not.
const KNOWN_MAX: usize = 1024;

thread_local! {
    static KNOWN: RefCell<std::collections::HashMap<u64, bool>> = RefCell::default();
}

/// Whether a code block is drawn as a diagram: SVG always, Mermaid when it is a kind libnevis
/// draws (flowchart, state, class, Gantt, sequence); anything else shows as its code. Each
/// Mermaid block is read once (rows are cut and drawn every frame).
pub fn drawable(lang: &str, code: &str) -> bool {
    if lang.eq_ignore_ascii_case("svg") {
        return true;
    }
    if !lang.eq_ignore_ascii_case("mermaid") {
        return false;
    }
    let key = diagram_key(lang, code);
    if let Some(known) = KNOWN.with_borrow(|known| known.get(&key).copied()) {
        return known;
    }
    let drawn = mermaid_kind(&between_fences(&fenced(code)));
    KNOWN.with_borrow_mut(|known| {
        if known.len() >= KNOWN_MAX {
            known.clear();
        }
        known.insert(key, drawn);
    });
    drawn
}

/// Whether libnevis draws this Mermaid code: the kinds `libnevis::diagrams::make` tries, in its
/// order.
fn mermaid_kind(code: &str) -> bool {
    use libnevis::nevis_core::{classes, flowchart, gantt, sequence, state};
    flowchart::parse(code).is_some() || state::parse(code).is_some() || classes::parse(code).is_some() || gantt::parse(code).is_some() || sequence::parse(code).is_some()
}

/// A Mermaid block with its fences, as `libnevis::diagrams::make` reads it.
fn fenced(code: &str) -> String {
    format!("```mermaid\n{code}\n```")
}

/// The lines between a block's fences, cut as `libnevis::diagrams::make` cuts them (its private
/// `code`), so `drawable` reads exactly what `make` will.
fn between_fences(source: &str) -> String {
    let fence = |line: &&str| line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~");
    source.lines().skip(1).take_while(|line| !fence(line)).collect::<Vec<_>>().join("\n")
}

/// A diagram as kept: an SVG's picture (and its size, see `svg_size`), or a Mermaid diagram's
/// layouts.
#[derive(Clone)]
pub enum Diagram {
    Svg(Arc<gpui::Image>, Option<(f32, f32)>),
    Mermaid(Rc<RefCell<Layouts>>),
}

/// The widths one Mermaid diagram keeps a layout for (the same block in a reply and in a
/// narrower message of the user's).
const ROOMS: usize = 4;

/// A Mermaid diagram laid out at the widths it was drawn at, for one text size and theme.
pub struct Layouts {
    /// The block with its fences.
    source: String,
    /// The text size and theme the layouts are for (another drops them all).
    look: Option<(Pixels, Theme)>,
    /// By width; `None` where libnevis drew nothing.
    by_room: Vec<(Pixels, Option<libnevis::diagrams::Diagram>)>,
    /// libnevis drew nothing (never expected: `drawable` read it the same way): shown as code.
    failed: bool,
    /// A paint error was logged (once per diagram, not every frame).
    logged: bool,
}

impl Layouts {
    fn new(code: &str) -> Layouts {
        Layouts { source: fenced(code), look: None, by_room: Vec::new(), failed: false, logged: false }
    }

    /// Its layout `room` wide, made on first need.
    fn at(&mut self, room: Pixels, font: Pixels, theme: Theme, window: &Window) -> Option<&libnevis::diagrams::Diagram> {
        if self.look != Some((font, theme)) {
            self.look = Some((font, theme));
            self.by_room.clear();
        }
        let at = match self.by_room.iter().position(|(r, _)| *r == room) {
            Some(at) => at,
            None => {
                if self.by_room.len() >= ROOMS {
                    self.by_room.remove(0);
                }
                let drawn = libnevis::diagrams::make(&self.source, room, font, &crate::editor::style(&theme), window);
                self.failed |= drawn.is_none();
                self.by_room.push((room, drawn));
                self.by_room.len() - 1
            }
        };
        self.by_room[at].1.as_ref()
    }
}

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
    font: Pixels,
    theme: Theme,
    laid: Rc<RefCell<Layouts>>,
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
        let (font, theme, laid) = (self.font, self.theme, self.laid.clone());
        let id = window.request_measured_layout(style, move |known, available, window, _| {
            let mut laid = laid.borrow_mut();
            let room = match (known.width, available.width) {
                (Some(room), _) | (None, AvailableSpace::Definite(room)) => room,
                // No width given (a sizing pass): the last layout's size, else one at the widest.
                _ => match laid.by_room.last() {
                    Some((room, _)) if laid.look == Some((font, theme)) => *room,
                    _ => px(COLUMN_MAX),
                },
            };
            let height = laid.at(room, font, theme, window).map_or(px(0.), |d| d.size.height);
            if laid.failed {
                // Drawn as its code from the next frame (diagram_row reads `failed`).
                window.refresh();
            }
            gpui::size(room, height)
        });
        (id, ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut Window, _: &mut App) {}

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        let mut laid = self.laid.borrow_mut();
        let Some(drawn) = laid.at(bounds.size.width, self.font, self.theme, window) else { return };
        let origin = point(bounds.origin.x + (bounds.size.width - drawn.size.width) / 2., bounds.origin.y);
        if let Err(e) = drawn.paint(origin, window, cx)
            && !std::mem::replace(&mut laid.logged, true)
        {
            eprintln!("loom: couldn't paint a Mermaid diagram: {e}");
        }
    }
}

/// The most of a diagram's code its accessible label reads.
const LABEL_MAX: usize = 300;

/// The tallest a diagram is drawn (an SVG can say any size it likes).
const TALLEST: f32 = 1600.0;

/// A diagram row: its picture (or code, once toggled), and a button to switch.
#[allow(clippy::too_many_arguments)]
pub(super) fn diagram_row(lang: &str, code: &str, lines: &[Vec<loom_proto::blocks::Run>], part: &Part, segs: &mut Segs, act: &Do, diagrams: &Diagrams, toggled: bool) -> AnyElement {
    let key = diagram_key(lang, code);
    let kept = diagrams
        .borrow_mut()
        .entry(key)
        .or_insert_with(|| {
            if lang.eq_ignore_ascii_case("svg") { Diagram::Svg(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, code.as_bytes().to_vec())), svg_size(code)) } else { Diagram::Mermaid(Rc::new(RefCell::new(Layouts::new(code)))) }
        })
        .clone();
    if let Diagram::Mermaid(laid) = &kept
        && laid.borrow().failed
    {
        return code_block(lang, code, lines, part, segs, act);
    }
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
    let picture = div().id(SharedString::from(format!("{id}-picture"))).role(A11yRole::Image);
    let body = match kept {
        // Its room kept from its size before the picture is ready, so the row's height stays
        // put when it comes: at most its own width, as tall as its shape says (a padding in
        // percent is of the width), at most TALLEST.
        Diagram::Svg(image, Some((w, h))) => picture
            .aria_label(format!("A {lang} diagram"))
            .relative()
            .w_full()
            .max_w(px(w))
            .max_h(px(TALLEST))
            .overflow_hidden()
            .child(div().pb(gpui::relative(h / w)))
            .child(gpui::img(image).absolute().inset_0().size_full().object_fit(gpui::ObjectFit::Contain)),
        Diagram::Svg(image, None) => picture.aria_label(format!("A {lang} diagram")).max_h(px(TALLEST)).child(gpui::img(image).max_w_full().max_h(px(TALLEST)).object_fit(gpui::ObjectFit::Contain)),
        // Its code read out (Mermaid reads as text; an SVG's markup wouldn't).
        Diagram::Mermaid(laid) => picture.aria_label(diagram_label(lang, code)).w_full().child(Mermaid { font: px(font_px()), theme: super::render::theme(), laid }),
    };
    div().flex().flex_col().mb(px(14.0)).child(head).child(body).into_any_element()
}

/// An SVG's size as GPUI draws it (usvg's rule: its width and height in px, else its viewBox's),
/// read from the root tag. None when it says neither, or in other units.
fn svg_size(code: &str) -> Option<(f32, f32)> {
    let start = code.find("<svg")?;
    let tag = &code[start..start + code[start..].find('>')?];
    let attr = |name: &str| {
        // Whole names only ("width", not "stroke-width").
        let (at, _) = tag.match_indices(name).find(|(i, _)| tag[..*i].ends_with(char::is_whitespace))?;
        let rest = tag[at + name.len()..].trim_start().strip_prefix('=')?.trim_start();
        let quote = rest.chars().next().filter(|q| *q == '"' || *q == '\'')?;
        let rest = &rest[1..];
        Some(&rest[..rest.find(quote)?])
    };
    let length = |v: &str| v.trim().trim_end_matches("px").parse::<f32>().ok().filter(|n| n.is_finite() && *n > 0.0);
    match (attr("width"), attr("height")) {
        (Some(w), Some(h)) => Some((length(w)?, length(h)?)),
        (None, None) => {
            let view: Vec<f32> = attr("viewBox")?.split(|c: char| c == ',' || c.is_whitespace()).filter(|n| !n.is_empty()).map(|n| n.parse().ok()).collect::<Option<_>>()?;
            match view[..] {
                [_, _, w, h] if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 => Some((w, h)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A diagram's accessible label: its kind, then its code (cut at `LABEL_MAX` characters).
fn diagram_label(lang: &str, code: &str) -> String {
    let mut chars = code.chars();
    let head: String = chars.by_ref().take(LABEL_MAX).collect();
    let more = if chars.next().is_some() { "…" } else { "" };
    format!("A {lang} diagram: {head}{more}")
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

    #[test]
    fn the_label_reads_the_code_cut_short() {
        assert_eq!(super::diagram_label("mermaid", "graph TD\n  A --> B"), "A mermaid diagram: graph TD\n  A --> B");
        let long = "é".repeat(super::LABEL_MAX + 5);
        assert_eq!(super::diagram_label("mermaid", &long), format!("A mermaid diagram: {}…", "é".repeat(super::LABEL_MAX)));
    }

    #[test]
    fn an_svg_size_is_its_width_and_height_else_its_view_box() {
        use super::svg_size;
        assert_eq!(svg_size(r#"<?xml version="1.0"?><svg xmlns="x" stroke-width="3" width="200" height="100px" viewBox="0 0 20 10">"#), Some((200.0, 100.0)));
        assert_eq!(svg_size("<svg viewBox='0,0 300 150'><rect/></svg>"), Some((300.0, 150.0)));
        assert_eq!(svg_size(r#"<svg width="50%" height="100"/>"#), None);
        assert_eq!(svg_size(r#"<svg width="100" viewBox="0 0 2 1"/>"#), None);
        assert_eq!(svg_size("<svg><rect/></svg>"), None);
        assert_eq!(svg_size(r#"<svg viewBox="0 0 0 10"/>"#), None);
    }

    #[test]
    fn drawable_reads_what_libnevis_reads() {
        // A trailing line break, or a fence inside, cut as libnevis cuts it.
        assert!(drawable("mermaid", "graph TD\n  A --> B\n"));
        assert_eq!(super::between_fences(&super::fenced("graph TD\r\n  A --> B\n```\nmore")), "graph TD\n  A --> B");
    }
}
