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
/// portal. Without a portal answer, GNOME's enable-animations, read and watched the same way.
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
            let (said, mut heard) = futures::channel::mpsc::unbounded();
            std::thread::spawn(move || watch_gnome(&said));
            while let Some(reduce) = heard.next().await {
                cx.update(|cx| {
                    cx.set_reduce_motion(reduce);
                    cx.refresh_windows();
                });
            }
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

/// Says whether GNOME's enable-animations is off, now and at each change (a thread's work: it
/// ends with `gsettings`, or with whoever listens).
fn watch_gnome(said: &futures::channel::mpsc::UnboundedSender<bool>) {
    use std::io::BufRead as _;
    use std::process::{Command, Stdio};
    const KEY: [&str; 2] = ["org.gnome.desktop.interface", "enable-animations"];
    // Watched before it is read: a change in between is not missed. (setpriv: it ends with loom; KILL, as a launcher may have left TERM blocked)
    let monitor = Command::new("setpriv").args(["--pdeathsig", "KILL", "gsettings", "monitor"]).args(KEY).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let now = Command::new("gsettings").arg("get").args(KEY).output();
    let off = now.is_ok_and(|o| o.status.success() && animations_off(&String::from_utf8_lossy(&o.stdout)));
    let mut listening = said.unbounded_send(off).is_ok();
    let Ok(mut monitor) = monitor else { return };
    if let Some(out) = monitor.stdout.take() {
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            listening = listening && said.unbounded_send(animations_off(&line)).is_ok();
            if !listening {
                break;
            }
        }
    }
    let _ = monitor.kill();
    let _ = monitor.wait();
}

/// `gsettings`' line on enable-animations ("false", or "enable-animations: false") says off.
fn animations_off(line: &str) -> bool {
    line.trim().rsplit(' ').next() == Some("false")
}

#[cfg(test)]
mod tests {
    #[test]
    fn gsettings_is_read_and_watched() {
        assert!(super::animations_off("false\n") && super::animations_off("enable-animations: false"));
        assert!(!super::animations_off("true\n") && !super::animations_off("enable-animations: true") && !super::animations_off(""));
    }
}
