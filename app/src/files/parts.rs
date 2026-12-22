//! Small pieces the panel's tools share: icon buttons, header rows, empty lines, the reader box.

use super::*;

pub(super) fn rgb([r, g, b]: [u8; 3]) -> Hsla {
    gpui::Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }.into()
}

/// A small icon button (a header's): its `id`, what it does (its label and tooltip), its icon,
/// and what a click, Enter or Space does.
pub(super) fn icon_button(id: &'static str, label: &'static str, icon: &'static str, theme: &Theme, cx: &mut App, press: impl Fn(&mut Window, &mut App) + 'static) -> gpui::Stateful<gpui::Div> {
    let press = std::rc::Rc::new(press);
    let on_key = press.clone();
    let hover = theme.fg.opacity(0.06);
    loom_ui::focus::ring(div(), theme)
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .key_context("Button")
        .on_action(move |_: &loom_ui::button::Press, window, cx| on_key(window, cx))
        .on_click(move |_, window, cx| press(window, cx))
        .p(px(2.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle(id, cx), label, None))
        .child(crate::icons::icon(icon, theme.quiet, 16.))
}

/// A tab's header row: what it shows on the left, its buttons on the right.
pub(super) fn header_row(theme: &Theme) -> gpui::Div {
    div().flex().items_center().gap(px(4.)).h(px(32.)).flex_shrink_0().pl(px(12.)).pr(px(8.)).text_size(px(12.)).text_color(theme.quiet)
}

/// A quiet line saying why a tab is empty.
pub(super) fn empty(text: &'static str, theme: &Theme) -> gpui::AnyElement {
    div().px(px(12.)).py(px(8.)).text_size(px(13.)).text_color(theme.quiet).child(text).into_any_element()
}

/// Something still being read: nothing at first (a quick answer would only flicker a word),
/// then a quiet line. `id` tells its wait from another's.
pub fn loading(id: impl Into<gpui::ElementId>, theme: &Theme) -> gpui::AnyElement {
    use gpui::AnimationExt as _;
    div()
        .px(px(12.))
        .py(px(8.))
        .text_size(px(13.))
        .text_color(theme.quiet)
        .child("Loading…")
        .with_animation(id, gpui::Animation::new(std::time::Duration::from_millis(300)).with_steps(1), |d, t| d.opacity(t))
        .into_any_element()
}

/// Why something couldn't be read, where it would have been.
pub fn failed(why: String, theme: &Theme) -> gpui::AnyElement {
    div().id("read-failed").role(Role::Alert).aria_label(why.clone()).px(px(12.)).py(px(8.)).text_size(px(13.)).text_color(theme.err).child(why).into_any_element()
}

/// Whether git's status letters (`XY`) say the last commit doesn't have the file: there is
/// nothing to revert it to.
pub fn new_to_git(status: &str) -> bool {
    status == "??" || status.starts_with('A')
}

/// Asks before `path` (shown as `name`) goes to the desktop's trash; `done` runs once it is
/// there.
pub fn trash_dialog(name: &str, path: PathBuf, done: impl Fn(&mut App) + 'static, cx: &mut App) -> Entity<loom_ui::dialog::Dialog> {
    cx.new(|cx| {
        loom_ui::dialog::Dialog::new(format!("Move {name} to the trash?"), "It can be restored from the trash in your file manager.", cx)
            .destructive()
            .button("Keep it", |_, _| {}, cx)
            .button("Move to the trash", move |_, cx| {
                let trash = loom_core::paths::data_dir().join("Trash");
                match loom_core::files::to_desktop_trash(&trash, &path) {
                    Ok(_) => done(cx),
                    Err(err) => conn::tell_error(&format!("Not moved to the trash: {err}")),
                }
            }, cx)
    })
}

/// A long list the keyboard walks as the tree is walked: one stop for Tab, the arrows move the
/// selection (kept by its row's key, so it survives the list being read again).
pub(super) struct Walk {
    pub focus: FocusHandle,
    pub sel: Option<String>,
    pub scroll: gpui::UniformListScrollHandle,
}

impl Walk {
    pub fn new(cx: &mut App) -> Walk {
        Walk { focus: cx.focus_handle(), sel: None, scroll: gpui::UniformListScrollHandle::new() }
    }

    /// The selection moved by one row of `keys` (None: a row that can't be selected).
    pub fn step<'a>(&mut self, keys: impl Iterator<Item = Option<&'a str>>, by: isize) {
        if let Some((row, key)) = next_row(keys, self.sel.as_deref(), by) {
            self.sel = Some(key.to_owned());
            self.scroll.scroll_to_item(row, gpui::ScrollStrategy::Nearest);
        }
    }
}

/// The row `by` rows from the selected one (the first one, if none is), those that can't be
/// selected skipped; it stays at either end.
fn next_row<'a>(keys: impl Iterator<Item = Option<&'a str>>, sel: Option<&str>, by: isize) -> Option<(usize, &'a str)> {
    let picks: Vec<(usize, &str)> = keys.enumerate().filter_map(|(i, key)| Some((i, key?))).collect();
    let at = picks.iter().position(|(_, key)| Some(*key) == sel);
    let next = at.map_or(0, |i| i.saturating_add_signed(by).min(picks.len().saturating_sub(1)));
    picks.get(next).copied()
}

/// The box a file, diff or commit is read in, under a tab's list.
pub(super) fn reader(theme: &Theme) -> gpui::Div {
    div().flex_1().min_h_0().flex().flex_col().mx(px(8.)).mb(px(8.)).mt(px(4.)).rounded(px(8.)).bg(theme.sidebar).overflow_hidden()
}

#[cfg(test)]
mod tests {
    use super::next_row;

    #[test]
    fn the_arrows_skip_headings_and_stop_at_the_ends() {
        let keys = [None, Some("a"), Some("b"), None, Some("c")];
        let next = |sel, by| next_row(keys.iter().copied(), sel, by);
        assert_eq!(next(None, 1), Some((1, "a")));
        assert_eq!(next(Some("b"), 1), Some((4, "c")));
        assert_eq!(next(Some("c"), 1), Some((4, "c")));
        assert_eq!(next(Some("a"), -1), Some((1, "a")));
        // the selected one is gone from the list
        assert_eq!(next(Some("gone"), 1), Some((1, "a")));
        assert_eq!(next_row([None].into_iter(), None, 1), None);
    }
}
