//! loom's small motions: things coming in fade and rise a little; what works breathes. Short
//! and quiet; GPUI drops them when the desktop asks for less motion (`App::reduce_motion`).

use std::time::Duration;

use gpui::{Animation, AnimationElement, AnimationExt, ElementId, IntoElement, Styled, ease_out_quint, pulsating_between, px};

/// `el` coming in: from transparent and `rise` pixels lower, over `ms` milliseconds.
pub fn enter<E: Styled + IntoElement + 'static>(el: E, id: impl Into<ElementId>, ms: u64, rise: f32) -> AnimationElement<E> {
    el.with_animation(id, Animation::new(Duration::from_millis(ms)).with_easing(ease_out_quint()), move |el, t| el.opacity(t).mt(px(rise * (1.0 - t))))
}

/// `el` fading in, nothing moving (an overlay's scrim, something already placed).
pub fn fade_in<E: Styled + IntoElement + 'static>(el: E, id: impl Into<ElementId>, ms: u64) -> AnimationElement<E> {
    el.with_animation(id, Animation::new(Duration::from_millis(ms)).with_easing(ease_out_quint()), |el, t| el.opacity(t))
}

/// `el` breathing while something works: its opacity between 60 % and full (its mark stays above 3:1), every working
/// thing in step with the others (1.6 s, at most 30 frames a second).
pub fn breathe<E: Styled + IntoElement + 'static>(el: E, id: impl Into<ElementId>) -> AnimationElement<E> {
    el.with_animation(id, Animation::new(Duration::from_millis(1600)).repeat_synced().with_max_fps(30.).with_easing(pulsating_between(0.6, 1.0)), |el, t| el.opacity(t))
}

/// Follows the desktop's wish for less motion (GNOME's enable-animations): asked once in the
/// background at start (no process spawn on the UI thread), then GPUI told.
pub fn follow_desktop(cx: &mut gpui::App) {
    let task = cx.background_executor().spawn(async {
        std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "false")
    });
    cx.spawn(async move |cx| {
        let reduce = task.await;
        cx.update(|cx| cx.set_reduce_motion(reduce));
    })
    .detach();
}
