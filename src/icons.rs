//! Icons for files by their kind (loom-core's `file_icons`: Catppuccin's, in Mocha), as GTK
//! icons, made once for each kind.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use gtk::{gio, glib};
use loom_core::file_icons::{name_for, svg};

thread_local! {
    static MADE: RefCell<HashMap<&'static str, gio::Icon>> = RefCell::default();
}

/// The icon for a file (by its name) or a folder.
pub fn for_file(path: &Path, is_dir: bool) -> gio::Icon {
    let name = name_for(path, is_dir);
    // Made once for each kind: a leaked name is a few bytes, there are a few hundred kinds.
    if let Some(icon) = MADE.with(|m| m.borrow().get(name.as_str()).cloned()) {
        return icon;
    }
    let icon: gio::Icon = match svg(&name) {
        Some(svg) => gio::BytesIcon::new(&glib::Bytes::from_owned(svg.into_bytes())).into(),
        None => gio::ThemedIcon::new(if is_dir { "folder-symbolic" } else { "text-x-generic-symbolic" }).into(),
    };
    MADE.with(|m| m.borrow_mut().insert(Box::leak(name.into_boxed_str()), icon.clone()));
    icon
}
