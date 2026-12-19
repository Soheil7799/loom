//! loom's small motions: things coming in fade and rise a little; what works breathes. Short
//! and quiet; GPUI drops them when the desktop asks for less motion (`App::reduce_motion`).

use std::time::Duration;

use gpui::{Animation, AnimationElement, AnimationExt, ElementId, Hsla, IntoElement, Styled, Svg, TimedTransformation, Transformation, ease_out_quint, px, svg};

/// `el` coming in: from transparent and `rise` pixels lower, over `ms` milliseconds.
pub fn enter<E: Styled + IntoElement + 'static>(el: E, id: impl Into<ElementId>, ms: u64, rise: f32) -> AnimationElement<E> {
    el.with_animation(id, Animation::new(Duration::from_millis(ms)).with_easing(ease_out_quint()), move |el, t| el.opacity(t).mt(px(rise * (1.0 - t))))
}

/// `el` fading in, nothing moving (an overlay's scrim, something already placed).
pub fn fade_in<E: Styled + IntoElement + 'static>(el: E, id: impl Into<ElementId>, ms: u64) -> AnimationElement<E> {
    el.with_animation(id, Animation::new(Duration::from_millis(ms)).with_easing(ease_out_quint()), |el, t| el.opacity(t))
}

/// A mark (the SVG at `path`, `size` px, in `colour`) breathing while something works: its
/// alpha between 60 % and full and back (it stays above 3:1), every working thing in step
/// (1.6 s, at most 30 frames a second). On the GPU: painted once, then faded by the window
/// in the scene it has, so nothing re-renders for it. Still with `reduce` (less motion).
pub fn breathing(path: &'static str, colour: Hsla, size: f32, reduce: bool) -> Svg {
    let mark = svg().path(path).size(px(size)).flex_shrink_0().text_color(colour);
    if reduce {
        return mark;
    }
    mark.with_timed_transformation(
        TimedTransformation::new(Duration::from_millis(1600)).from(Transformation::alpha(0.6)).to(Transformation::alpha(1.0)).with_easing(gpui::Easing::EaseInOut).alternate().with_max_fps(30.),
    )
}

/// Follows the desktop's wish for less motion, live: the desktop portal's reduced-motion
/// setting read and then watched (as gpui-base's `reduce_motion` does), any desktop with a
/// portal. Without a portal answer, GNOME's enable-animations, asked once in the background.
pub fn follow_desktop(cx: &mut gpui::App) {
    cx.spawn(async move |cx| {
        use ashpd::desktop::settings::{ReducedMotion, Settings};
        use futures::StreamExt as _;
        let reduces = |p: ReducedMotion| matches!(p, ReducedMotion::ReducedMotion);
        let portal = async {
            let settings = Settings::new().await.ok()?;
            let now = settings.reduced_motion().await.ok()?;
            Some((settings, now))
        };
        let Some((settings, now)) = portal.await else {
            eprintln!("loom: no desktop portal answer for reduced motion; GNOME's setting is read instead");
            let reduce = cx.background_executor().spawn(gnome_reduces()).await;
            cx.update(|cx| cx.set_reduce_motion(reduce));
            return;
        };
        cx.update(|cx| cx.set_reduce_motion(reduces(now)));
        let Ok(mut changes) = settings.receive_reduced_motion_changed().await else { return };
        while let Some(p) = changes.next().await {
            cx.update(|cx| {
                cx.set_reduce_motion(reduces(p));
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// GNOME's enable-animations is off.
async fn gnome_reduces() -> bool {
    std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "false")
}
