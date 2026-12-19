//! The Graph tool: the project's commit graph, its lanes drawn, and a commit opened from it.

use super::*;

/// A commit's lines drawn at most (each is an element of its own).
const COMMIT_LINES: usize = 3000;

impl Files {
    /// Commit `hash` of the project shown: its message, the files it touched and its diff.
    fn show_commit(&mut self, hash: String, cx: &mut Context<Self>) {
        let Some(repo) = self.project.clone() else { return };
        let asked = hash.clone();
        let read = cx.background_executor().spawn(async move { loom_core::files::git(&repo, &["-c", "core.quotePath=false", "show", "--stat", "-p", "--format=%H%n%an, %ar%n%n%B", &asked]) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let said = read.await.unwrap_or_else(|why| format!("git show failed: {why}"));
            this.update(cx, |f, cx| {
                f.diff_of = None;
                f.commit = Some((hash, said));
                cx.notify();
            })
            .ok();
        }));
    }

    /// The project's graph read (off the window's thread); kept only if the panel still shows
    /// that project when it comes.
    pub(super) fn read_graph(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.project.clone() else { return };
        let asked = repo.clone();
        let read = cx.background_executor().spawn(async move {
            let commits = loom_core::lanes::read_graph(&repo, 0)?;
            let remotes = loom_core::files::git(&repo, &["remote"]).unwrap_or_default().lines().map(str::to_owned).collect();
            Ok((commits, remotes))
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |f, cx| {
                if f.project.as_ref() == Some(&asked) {
                    f.graph = Some(read);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The project's commit graph; a commit opened from it read below.
    pub(super) fn graph_tab(&mut self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.project.is_none() {
            return empty("Open an agent: its project's commits show here.", theme);
        }
        let reading = self.commit.is_some();
        let graph = match &self.graph {
            None => empty("Reading…", theme),
            Some(Err(why)) => div().px(px(12.)).py(px(8.)).text_size(px(13.)).text_color(theme.quiet).child(format!("No graph: {why}")).into_any_element(),
            Some(Ok((commits, remotes))) => {
                let this = cx.entity().downgrade();
                let open: OpenCommit = std::rc::Rc::new(move |hash, cx| {
                    this.update(cx, |f, cx| f.show_commit(hash, cx)).ok();
                });
                graph_list(commits, remotes, theme, open).pt(px(4.)).map(|d| if reading { d.max_h(px(240.)).flex_shrink_0() } else { d.flex_1().min_h_0() }).into_any_element()
            }
        };
        let commit = self.commit.as_ref().map(|(hash, said)| {
            reader(theme)
                .child(header_row(theme).child(format!("Commit {hash}")))
                .child(
                    div()
                        .id("commit-shown")
                        .role(Role::Document)
                        .aria_label(format!("Commit {hash}"))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(12.))
                        .pb(px(8.))
                        .font(fonts::font(fonts::MONO, FontWeight::NORMAL))
                        .text_size(px(12.))
                        // Each line its own element: a huge commit is cut (git show has the rest).
                        .children(said.lines().take(COMMIT_LINES).map(|line| div().whitespace_nowrap().text_color(diff_color(line, theme)).child(line.to_owned())).collect::<Vec<_>>())
                        .when(said.lines().nth(COMMIT_LINES).is_some(), |d| d.child(div().pt(px(6.)).text_color(theme.quiet).child(format!("… cut at {COMMIT_LINES} lines")))),
                )
        });
        div().flex_1().min_h_0().flex().flex_col().child(graph).children(commit).into_any_element()
    }
}

/// A diff line's colour: added, removed, a hunk's head, or context.
fn diff_color(line: &str, theme: &Theme) -> Hsla {
    match line.as_bytes().first() {
        Some(b'+') if !line.starts_with("+++") => theme.ok,
        Some(b'-') if !line.starts_with("---") => theme.err,
        Some(b'@') => theme.accent,
        _ => theme.quiet,
    }
}
/// A lane's width, and its colours.
const LANE: f32 = 12.0;
const LANE_COLOURS: [u32; 7] = [0x7aa3f7, 0x9ecf6b, 0xe0b069, 0xf7758f, 0xba99f7, 0x7dcfff, 0xff9e64];

/// The commits as rows: each one's lanes drawn at its left (the lines crossing it, curving
/// between lanes at their ends; its dot, hollow for a merge), then its hash, branches and
/// tags, subject and age.
fn graph_list(commits: &[loom_core::lanes::GraphCommit], remotes: &[String], theme: &Theme, open: OpenCommit) -> gpui::Stateful<gpui::Div> {
    const ROW: f32 = 24.0;
    let pairs: Vec<(&str, Vec<&str>)> = commits.iter().map(|c| (c.hash.as_str(), c.parents.iter().map(String::as_str).collect())).collect();
    let layout = std::rc::Rc::new(loom_core::lanes::layout(&pairs));
    let rows = commits.len();
    let mut crossing: Vec<Vec<usize>> = vec![Vec::new(); rows];
    for (i, e) in layout.edges.iter().enumerate() {
        for row in crossing.iter_mut().take(e.to.unwrap_or(rows.saturating_sub(1)).min(rows.saturating_sub(1)) + 1).skip(e.row) {
            row.push(i);
        }
    }
    let width = layout.width as f32 * LANE + 4.0;
    div().id("graph").role(Role::List).aria_label("Commits, newest first").overflow_y_scroll().flex().flex_col().children(commits.iter().enumerate().map(|(r, c)| {
        let (layout, edges, merge, under) = (layout.clone(), std::mem::take(&mut crossing[r]), c.parents.len() > 1, theme.pane);
        let badges = loom_core::files::ref_badges(&c.refs, remotes);
        let (open, hash) = (open.clone(), c.hash.clone());
        div()
            .id(("commit", r))
            .role(Role::ListItem)
            .aria_label(format!("{} {}, {}, {}", c.hash, c.subject, c.author, c.age))
            .tab_index(0)
            .cursor_pointer()
            .hover(|d| d.bg(theme.hover()))
            .focus_visible(|d| d.bg(theme.accent.opacity(0.14)))
            .on_click(move |_, _, cx| open(hash.clone(), cx))
            .h(px(ROW))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .text_size(px(12.))
            .child(gpui::canvas(|_, _, _| {}, move |bounds, _, window, _| paint_lanes(window, bounds, &layout, &edges, (r, rows), merge, under)).w(px(width)).h_full().flex_shrink_0())
            .child(div().font_family(loom_ui::fonts::MONO).text_color(theme.quiet).child(c.hash.clone()))
            .children(badges.into_iter().map(|(name, kind)| div().px(px(4.)).rounded(px(4.)).text_size(px(11.)).bg(if kind == "head" { theme.accent.opacity(0.25) } else { theme.pane }).child(name)))
            .child(div().flex_1().min_w_0().truncate().child(c.subject.clone()))
            .child(div().text_color(theme.quiet).child(short_age(&c.age)))
    }))
}

/// "4 minutes ago" as "4 min"; under a minute "just now" ("30 seconds" read as a length).
fn short_age(age: &str) -> String {
    if age.contains(" second") {
        return "just now".to_owned();
    }
    let mut short = age.replace(" ago", "");
    for (long, s) in [(" minutes", " min"), (" minute", " min"), (" hours", " h"), (" hour", " h"), (" days", " d"), (" day", " d"), (" weeks", " w"), (" week", " w"), (" months", " mo"), (" month", " mo"), (" years", " y"), (" year", " y")] {
        short = short.replace(long, s);
    }
    short
}

/// Row `r`'s slice of the graph (of `rows`), in `bounds`: the lines crossing it, then its
/// commit's dot.
fn paint_lanes(window: &mut Window, bounds: gpui::Bounds<gpui::Pixels>, layout: &loom_core::lanes::Layout, edges: &[usize], (r, rows): (usize, usize), merge: bool, under: Hsla) {
    let h = f32::from(bounds.size.height);
    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let x = |lane: usize| ox + lane as f32 * LANE + LANE / 2.0 + 2.0;
    let y = |row: usize| oy + (row as f32 - r as f32) * h + h / 2.0;
    let at = |x: f32, y: f32| gpui::point(px(x), px(y));
    let colour = |lane: usize| gpui::rgb(LANE_COLOURS[lane % LANE_COLOURS.len()]);
    for &i in edges {
        let e = layout.edges[i];
        let (x1, y1, xl) = (x(e.from), y(e.row), x(e.lane));
        let mut path = gpui::PathBuilder::stroke(px(2.));
        path.move_to(at(x1, y1));
        match e.to {
            None => {
                if e.from != e.lane {
                    path.cubic_bezier_to(at(xl, y1 + h), at(x1, y1 + h / 2.0), at(xl, y1 + h / 2.0));
                }
                path.line_to(at(xl, oy + (rows as f32 - r as f32) * h));
            }
            Some(to) => {
                let (x2, y2) = (x(e.at), y(to));
                if to == e.row + 1 || (e.from == e.lane && e.lane == e.at) {
                    if e.from == e.at {
                        path.line_to(at(x2, y2));
                    } else {
                        path.cubic_bezier_to(at(x2, y2), at(x1, y1 + h / 2.0), at(x2, y2 - h / 2.0));
                    }
                } else {
                    if e.from != e.lane {
                        path.cubic_bezier_to(at(xl, y1 + h), at(x1, y1 + h / 2.0), at(xl, y1 + h / 2.0));
                    }
                    path.line_to(at(xl, if e.lane == e.at { y2 } else { y2 - h }));
                    if e.lane != e.at {
                        path.cubic_bezier_to(at(x2, y2), at(xl, y2 - h / 2.0), at(x2, y2 - h / 2.0));
                    }
                }
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, colour(e.lane).opacity(0.9));
        }
    }
    let lane = layout.lanes[r];
    let (cx, cy, radius) = (x(lane), oy + h / 2.0, if merge { 3.5 } else { 4.0 });
    let dot = gpui::Bounds::new(at(cx - radius, cy - radius), gpui::size(px(radius * 2.0), px(radius * 2.0)));
    if merge {
        // hollow: a ring, the panel's colour inside (over the lines)
        window.paint_quad(gpui::quad(dot, px(radius), under, px(1.5), colour(lane), gpui::BorderStyle::Solid));
    } else {
        window.paint_quad(gpui::fill(dot, colour(lane)).corner_radii(px(radius)));
    }
}
