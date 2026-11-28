//! A vertical scrollbar over a scrolling area: shown while it scrolls or the pointer is on it,
//! faded out after a moment of rest (always shown when the desktop doesn't hide scrollbars).
//! Its thumb drags the content; a click on its track moves a page toward the click.
//!
//! Modelled on gpui-base's `Scrollbar` (Longbridge gpui-kit, Apache-2.0,
//! https://github.com/longbridge/gpui-kit): the same handle trait over GPUI's three scroll
//! handles, the same thumb geometry, its "Scrolling" show mode. Vertical only, drawn in
//! loom's theme. Put it as the last child of a `.relative()` element around the area:
//! `.child(scrollbar::vertical("chat-bar", &list_state))`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, CursorStyle, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, LayoutId, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ScrollHandle, Size, Style, UniformListScrollHandle, Window, fill, point, px, size,
};

use crate::theme::Theme;

/// The bar's width: the thumb sits at its right, 2 px in.
pub const WIDTH: Pixels = px(12.);
const THUMB: Pixels = px(4.);
const THUMB_ACTIVE: Pixels = px(8.);
const INSET: Pixels = px(2.);
const MIN_THUMB: Pixels = px(32.);
/// Shown this long after the content last moved, then faded over `FADE`.
const IDLE: Duration = Duration::from_millis(1000);
const FADE: Duration = Duration::from_millis(300);

/// A scroll handle the bar reads and moves (gpui-base's `ScrollbarHandle`).
pub trait ScrollbarHandle: 'static {
    /// Bounds of the viewport the scrollbar overlays.
    fn viewport_bounds(&self) -> Bounds<Pixels>;
    /// The current offset (negative as the content scrolls down).
    fn offset(&self) -> Point<Pixels>;
    fn set_offset(&self, offset: Point<Pixels>);
    /// The full size of the content.
    fn content_size(&self) -> Size<Pixels>;
    fn start_drag(&self) {}
    fn end_drag(&self) {}
}

impl ScrollbarHandle for ScrollHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.bounds()
    }
    fn offset(&self) -> Point<Pixels> {
        ScrollHandle::offset(self)
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        ScrollHandle::set_offset(self, offset);
    }
    fn content_size(&self) -> Size<Pixels> {
        (self.max_offset() + self.bounds().size.into()).into()
    }
}

impl ScrollbarHandle for UniformListScrollHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().base_handle.bounds()
    }
    fn offset(&self) -> Point<Pixels> {
        self.0.borrow().base_handle.offset()
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        self.0.borrow_mut().base_handle.set_offset(offset)
    }
    fn content_size(&self) -> Size<Pixels> {
        let base = &self.0.borrow().base_handle;
        (base.max_offset() + base.bounds().size.into()).into()
    }
}

impl ScrollbarHandle for ListState {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        ListState::viewport_bounds(self)
    }
    fn offset(&self) -> Point<Pixels> {
        self.scroll_px_offset_for_scrollbar()
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        self.set_offset_from_scrollbar(offset);
    }
    fn content_size(&self) -> Size<Pixels> {
        self.viewport_bounds().size + self.max_offset_for_scrollbar().into()
    }
    fn start_drag(&self) {
        self.scrollbar_drag_started();
    }
    fn end_drag(&self) {
        self.scrollbar_drag_ended();
    }
}

/// A vertical scrollbar for the area `handle` scrolls.
pub fn vertical<H: ScrollbarHandle + Clone>(id: impl Into<ElementId>, handle: &H) -> Scrollbar {
    Scrollbar { id: id.into(), handle: Rc::new(handle.clone()) }
}

pub struct Scrollbar {
    id: ElementId,
    handle: Rc<dyn ScrollbarHandle>,
}

#[derive(Default)]
struct State {
    last_offset: Pixels,
    moved_at: Option<Instant>,
    /// Dragging the thumb: where on the thumb it was grabbed.
    grab: Option<Pixels>,
    hovered: bool,
    /// A redraw is due when the rest is over (one timer, not a frame each frame).
    waking: bool,
}

/// Where the thumb is on a track: its top, length and how far it can travel; and how far the
/// content can scroll. None when everything shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Thumb {
    top: Pixels,
    length: Pixels,
    travel: Pixels,
    extent: Pixels,
}

fn thumb(track: Bounds<Pixels>, viewport: Pixels, content: Pixels, offset: Pixels) -> Option<Thumb> {
    let extent = content - viewport;
    if extent <= px(1.) || viewport <= px(0.) {
        return None;
    }
    let track_len = track.size.height - INSET * 2.;
    let length = (track_len * (viewport / content)).max(MIN_THUMB).min(track_len);
    let travel = track_len - length;
    let top = track.top() + INSET + travel * (-offset / extent).clamp(0., 1.);
    Some(Thumb { top, length, travel, extent })
}

/// The offset that puts the thumb's grabbed point at `y`.
fn offset_for(t: Thumb, track: Bounds<Pixels>, y: Pixels, grab: Pixels) -> Pixels {
    if t.travel <= px(0.) {
        return px(0.);
    }
    -t.extent * ((y - track.top() - INSET - grab) / t.travel).clamp(0., 1.)
}

impl Element for Scrollbar {
    type RequestLayoutState = ();
    /// Its hitbox, only while there is something to scroll.
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let style = Style {
            position: gpui::Position::Absolute,
            inset: gpui::Edges { top: px(0.).into(), bottom: px(0.).into(), right: px(0.).into(), left: gpui::Length::Auto },
            size: Size { width: WIDTH.into(), height: gpui::Length::Auto },
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, _: &mut App) -> Option<Hitbox> {
        // As gpui-base's: a Normal hitbox, and none when everything shows, so the strip under
        // it stays the content's.
        let h = &self.handle;
        thumb(bounds, h.viewport_bounds().size.height, h.content_size().height, h.offset().y)?;
        Some(window.insert_hitbox(bounds, HitboxBehavior::Normal))
    }

    fn paint(&mut self, id: Option<&GlobalElementId>, _: Option<&InspectorElementId>, track: Bounds<Pixels>, _: &mut (), hitbox: &mut Option<Hitbox>, window: &mut Window, cx: &mut App) {
        let handle = self.handle.clone();
        let state = window.with_element_state(id.expect("a scrollbar has an id"), |state: Option<Rc<RefCell<State>>>, _| {
            let state = state.unwrap_or_default();
            (state.clone(), state)
        });
        let Some(hitbox) = hitbox.as_ref() else {
            // Nothing to scroll any more: a drag that was going on ends here (no release
            // listener is set without a thumb).
            if state.borrow_mut().grab.take().is_some() {
                handle.end_drag();
            }
            return;
        };
        let viewport = handle.viewport_bounds().size.height;
        let offset = handle.offset();
        let Some(t) = thumb(track, viewport, handle.content_size().height, offset.y) else { return };
        let now = Instant::now();
        let (alpha, active) = {
            let mut s = state.borrow_mut();
            if s.last_offset != offset.y {
                s.last_offset = offset.y;
                s.moved_at = Some(now);
            }
            s.hovered = hitbox.is_hovered(window);
            let active = s.hovered || s.grab.is_some();
            let alpha = if active || !cx.should_auto_hide_scrollbars() {
                1.
            } else {
                match s.moved_at.map(|at| now.duration_since(at)) {
                    Some(d) if d < IDLE => {
                        // Drawn again once, when the rest is over, to start fading.
                        if !s.waking {
                            s.waking = true;
                            let state = state.clone();
                            window
                                .spawn(cx, async move |cx| {
                                    cx.background_executor().timer(IDLE - d).await;
                                    state.borrow_mut().waking = false;
                                    cx.update(|window, _| window.refresh()).ok();
                                })
                                .detach();
                        }
                        1.
                    }
                    Some(d) if d < IDLE + FADE => {
                        window.request_animation_frame();
                        1. - (d - IDLE).as_secs_f32() / FADE.as_secs_f32()
                    }
                    _ => 0.,
                }
            };
            (alpha, active)
        };
        if alpha > 0. {
            let theme = Theme::of(cx);
            let width = if active { THUMB_ACTIVE } else { THUMB };
            let quad = Bounds::new(point(track.right() - INSET - width, t.top), size(width, t.length));
            window.paint_quad(fill(quad, theme.fg.opacity((if active { 0.45 } else { 0.28 }) * alpha)).corner_radii(width / 2.));
            window.set_cursor_style(CursorStyle::Arrow, hitbox);
        }

        let (down_handle, down_state, down_hitbox) = (handle.clone(), state.clone(), hitbox.clone());
        let shown = alpha > 0.;
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            // A faded bar takes no press: the content's under it.
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !shown || !down_hitbox.is_hovered(window) {
                return;
            }
            // The bar's press: nothing under it (a chat's selection) starts too.
            cx.stop_propagation();
            let y = e.position.y;
            if y >= t.top && y <= t.top + t.length {
                down_state.borrow_mut().grab = Some(y - t.top);
                down_handle.start_drag();
            } else {
                // A page toward the click.
                let page = down_handle.viewport_bounds().size.height;
                let mut at = down_handle.offset();
                at.y = if y < t.top { (at.y + page).min(px(0.)) } else { (at.y - page).max(-t.extent) };
                down_handle.set_offset(at);
            }
            window.refresh();
        });
        let (move_handle, move_state, move_hitbox) = (handle.clone(), state.clone(), hitbox.clone());
        let hovered_then = state.borrow().hovered;
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let grab = move_state.borrow().grab;
            if grab.is_some() && e.pressed_button != Some(MouseButton::Left) {
                // Released where no release reached the bar: the drag is over.
                move_state.borrow_mut().grab = None;
                move_handle.end_drag();
                return window.refresh();
            }
            match grab {
                Some(grab) if e.pressed_button == Some(MouseButton::Left) => {
                    let mut at = move_handle.offset();
                    at.y = offset_for(t, track, e.position.y, grab);
                    move_handle.set_offset(at);
                    window.refresh();
                }
                _ if move_hitbox.is_hovered(window) != hovered_then => window.refresh(),
                _ => {}
            }
        });
        let (up_handle, up_state) = (handle, state);
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
            if phase == DispatchPhase::Bubble && e.button == MouseButton::Left && up_state.borrow_mut().grab.take().is_some() {
                up_handle.end_drag();
                window.refresh();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_follows_the_offset_and_back() {
        let track = Bounds::new(point(px(0.), px(100.)), size(WIDTH, px(404.)));
        assert_eq!(thumb(track, px(400.), px(400.), px(0.)), None, "everything shows: no thumb");
        let t = thumb(track, px(400.), px(1600.), px(0.)).unwrap();
        assert_eq!((t.top, t.length, t.extent), (px(102.), px(100.), px(1200.)), "a quarter shown: a quarter long, at the top");
        let end = thumb(track, px(400.), px(1600.), px(-1200.)).unwrap();
        assert_eq!(end.top + end.length, px(502.), "at the end: at the bottom");
        assert_eq!(offset_for(t, track, px(102.) + px(150.), px(0.)), px(-600.), "dragged half way: half way");
        assert!(thumb(track, px(400.), px(400_000.), px(0.)).unwrap().length >= MIN_THUMB);
    }
}
