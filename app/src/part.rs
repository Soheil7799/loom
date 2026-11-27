//! A piece of an entity's drawing as a view of its own, so a parent can cache it
//! (`.cached(..)`): `draw` runs again only when the entity notifies, not whenever the window
//! redraws for something else (a chat's streaming marks the root dirty many times a second).

use gpui::{AnyElement, Context, Entity, IntoElement, Render, Subscription, Window};

pub struct Part<T: 'static> {
    of: Entity<T>,
    draw: fn(&mut T, &mut Window, &mut Context<T>) -> AnyElement,
    _follow: Subscription,
}

impl<T: 'static> Part<T> {
    pub fn new(of: &Entity<T>, draw: fn(&mut T, &mut Window, &mut Context<T>) -> AnyElement, cx: &mut Context<Self>) -> Self {
        Part { of: of.clone(), draw, _follow: cx.observe(of, |_, _, cx| cx.notify()) }
    }
}

impl<T: 'static> Render for Part<T> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draw = self.draw;
        self.of.update(cx, |of, cx| draw(of, window, cx))
    }
}
