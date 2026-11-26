//! The keyboard cheatsheet (Ctrl+/): every shortcut, by what it is for, keys drawn as caps.

use gtk::{gdk, glib, prelude::*};

pub use loom_proto::shortcuts::SECTIONS;

/// The keys of one shortcut as caps: "Ctrl+Shift+P" → [Ctrl] + [Shift] + [P], alternatives
/// side by side, a note in parentheses after them.
pub fn keys(text: &str) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    line.set_valign(gtk::Align::Center);
    let (keys, note) = match text.split_once(" (") {
        Some((keys, note)) => (keys, Some(note.trim_end_matches(')'))),
        None => (text, None),
    };
    for (i, alternative) in keys.split(" / ").enumerate() {
        if i > 0 {
            let or = gtk::Label::new(Some("or"));
            or.add_css_class("key-or");
            line.append(&or);
        }
        // "Ctrl++" would be Ctrl and +; no shortcut here ends in a bare "+".
        for (j, part) in alternative.split('+').enumerate() {
            if j > 0 {
                let plus = gtk::Label::new(Some("+"));
                plus.add_css_class("key-plus");
                line.append(&plus);
            }
            let cap = gtk::Label::new(Some(part));
            cap.add_css_class("keycap");
            line.append(&cap);
        }
    }
    if let Some(note) = note {
        let note = gtk::Label::new(Some(note));
        note.add_css_class("key-note");
        line.append(&note);
    }
    line
}

pub fn open(parent: &impl IsA<gtk::Window>) {
    let window = gtk::Window::builder()
        .title("Keyboard shortcuts")
        .transient_for(parent)
        .modal(true)
        .default_width(1080)
        .default_height(720)
        .build();
    window.add_css_class("loom");
    window.add_css_class("cheatsheet");

    let sections = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(16)
        .row_spacing(16)
        .valign(gtk::Align::Start)
        .build();
    for (title, shortcuts) in SECTIONS {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 2);
        card.add_css_class("cheat-card");
        let heading = gtk::Label::builder().label(*title).xalign(0.0).build();
        heading.add_css_class("cheat-heading");
        card.append(&heading);
        for (keys_text, what) in *shortcuts {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.add_css_class("cheat-row");
            let what = gtk::Label::builder().label(*what).xalign(0.0).hexpand(true).wrap(true).max_width_chars(30).build();
            row.append(&what);
            row.append(&keys(keys_text));
            card.append(&row);
        }
        let child = gtk::FlowBoxChild::builder().child(&card).focusable(false).build();
        sections.append(&child);
    }

    let title = gtk::Label::builder().label("Keyboard shortcuts").xalign(0.0).build();
    title.add_css_class("cheat-title");
    let subtitle = gtk::Label::builder().label("Esc closes · the command palette (Ctrl+Shift+P) finds every action by name").xalign(0.0).build();
    subtitle.add_css_class("dim");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    content.add_css_class("cheat-content");
    content.append(&title);
    content.append(&subtitle);
    content.append(&sections);
    let scroller = gtk::ScrolledWindow::builder().child(&content).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();
    window.set_child(Some(&scroller));

    let keys_controller = gtk::EventControllerKey::new();
    let weak = window.downgrade();
    keys_controller.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape
            && let Some(window) = weak.upgrade()
        {
            window.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys_controller);
    window.present();
}
