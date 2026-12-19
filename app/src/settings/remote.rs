//! The Remote page: the iroh bridge, pairing by QR code, and the paired devices.

use super::*;


fn str_of_in(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_owned()
}

/// `text` as a QR code `side` pixels wide, dark on light whatever the theme (scanners want
/// that), with two modules of quiet zone.
fn qr_code(text: &str, side: f32) -> impl IntoElement {
    let code = qrcode::QrCode::new(text.as_bytes()).ok();
    let label = if code.is_some() { "The pairing code, to scan" } else { "The pairing code couldn't be drawn: copy the ticket" };
    div().id("qr").role(Role::Image).aria_label(label).size(px(side)).flex_shrink_0().child(
        gpui::canvas(|_, _, _| {}, move |bounds, _, window, _| {
            let Some(code) = &code else { return };
            let modules = code.width();
            let cell = (f32::from(bounds.size.width.min(bounds.size.height)) / (modules + 4) as f32).floor().max(1.0);
            let whole = cell * (modules + 4) as f32;
            let origin = bounds.origin;
            window.paint_quad(gpui::fill(gpui::Bounds::new(origin, gpui::size(px(whole), px(whole))), gpui::white()));
            for (i, color) in code.to_colors().iter().enumerate() {
                if *color == qrcode::Color::Dark {
                    let (x, y) = ((i % modules + 2) as f32 * cell, (i / modules + 2) as f32 * cell);
                    window.paint_quad(gpui::fill(gpui::Bounds::new(gpui::point(origin.x + px(x), origin.y + px(y)), gpui::size(px(cell), px(cell))), gpui::black()));
                }
            }
        })
        .size_full(),
    )
}

impl Settings {
    /// The remote bridge: your agents on your other devices, over iroh. Pairing shows a QR
    /// code (this computer's address and a one-time code); a device that uses it is added only
    /// when the user says yes here.
    pub(super) fn remote(&self, body: Sheet, values: &Value, theme: &Theme) -> Sheet {
        let mut state = self.bridges.as_ref().and_then(|f| f.items().iter().find(|i| i["id"] == "remote").cloned()).unwrap_or_else(|| json!({ "state": "off" }));
        if let Some(pairing) = self.pairing.as_ref().and_then(|f| f.items().iter().find(|p| p["id"] == "remote").cloned()) {
            state["ticket"] = pairing["ticket"].clone();
        }
        let str_of = |key: &str| state[key].as_str().unwrap_or("").to_owned();
        let up = state["state"] == "online";
        let (dot, heading, words) = match state["state"].as_str().unwrap_or("off") {
            "off" => (theme.quiet, "Off".to_owned(), "Switch it on to reach your agents from your other devices.".to_owned()),
            "connecting" => (theme.wait, "Starting…".to_owned(), String::new()),
            "online" => {
                let relay = state["relay"].as_str().map_or_else(|| "no relay yet".to_owned(), |r| format!("through {r}"));
                let mut words = format!("This computer is {}…, {relay}.", str_of("node").chars().take(10).collect::<String>());
                if let Some(problem) = state["problem"].as_str() {
                    words.push(' ');
                    words.push_str(problem);
                }
                (theme.ok, "Online".to_owned(), words)
            }
            _ => (theme.err, "Can't start".to_owned(), str_of("why")),
        };
        let note = |text: String| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let mut card = div()
            .id("remote-state")
            .role(Role::Status)
            .aria_label(format!("{heading}. {words}"))
            // A row of the box its switch is in.
            .px(px(10.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().size(px(10.)).rounded_full().flex_shrink_0().bg(dot))
                    .child(div().flex().flex_col().child(div().font_weight(gpui::FontWeight::BOLD).child(heading)).when(!words.is_empty(), |d| d.child(note(words)))),
            );
        let ticket = str_of("ticket");
        if up && !ticket.is_empty() {
            let copied = ticket.clone();
            card = card.child(
                div()
                    .flex()
                    .gap(px(16.))
                    .child(qr_code(&ticket, 220.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(div().text_size(px(13.)).child("Scan this with the loom app, or paste the ticket into: loom-remote pair <ticket>. You confirm the device here before it is added."))
                            .child(div().font_family(loom_ui::fonts::MONO).text_size(px(12.)).text_color(theme.quiet).truncate().child(ticket))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(small("copy-ticket", "Copy ticket", theme, move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))))
                                    .child(small("cancel-pairing", "Cancel", theme, |_, _| conn::command("loom window", "pairing", json!({ "open": false })))),
                            ),
                    ),
            );
        }
        if up && state["candidate"].is_object() {
            let (id, name) = (str_of_in(&state["candidate"], "id"), str_of_in(&state["candidate"], "name"));
            let short: String = id.chars().take(10).collect();
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .child(div().flex_1().child(format!("“{name}” ({short}…) used the code. Pair it if it is yours.")))
                    .child(small("pair-it", "Pair it", theme, move |_, _| conn::command("loom window", "pair_confirm", json!({ "id": id }))))
                    .child(small("refuse-device", "Refuse", theme, |_, _| conn::command("loom window", "pairing", json!({ "open": false })))),
            );
        }
        let online: Vec<String> = state["online"].as_array().into_iter().flatten().filter_map(|i| i.as_str().map(str::to_owned)).collect();
        let devices: Vec<(String, String)> = values["remote_devices"].as_array().into_iter().flatten().map(|d| (str_of_in(d, "id"), str_of_in(d, "name"))).collect();
        // A ticket without the relay would be good on this network only.
        let can_pair = up && (!state["relay"].is_null() || !state["problem"].is_null());
        // Off, the switch above says so: no row repeating it.
        let off = state["state"].as_str().unwrap_or("off") == "off";
        let mut body = if off { body } else { body.child(card) }.section("Devices");
        for (i, (id, name)) in devices.iter().enumerate() {
            let short: String = id.chars().take(10).collect();
            let kept: Vec<Value> = devices.iter().filter(|(d, _)| d != id).map(|(id, name)| json!({ "id": id, "name": name })).collect();
            body = body.child(
                div()
                    .id(("device", i))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .child(div().flex_1().flex().flex_col().child(name.clone()).child(note(format!("{short}…{}", if online.contains(id) { " · connected now" } else { "" }))))
                    .child(small(("remove-device", i), "Remove", theme, move |_, _| Settings::set("remote_devices", json!(kept))).aria_label(format!("Remove {name}"))),
            );
        }
        body.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(6.))
                .child(div().flex_1().flex().flex_col().child("Pair a device").child(note(if can_pair { "The code works for ten minutes.".into() } else { "Once Remote is online, with a relay.".into() })))
                .when(can_pair, |d| d.child(small("show-code", "Show code", theme, |_, _| conn::command("loom window", "pairing", json!({ "open": true }))))),
        )
        .child(div().px(px(10.)).text_size(px(12.)).text_color(theme.quiet).child("A paired device can do what the Telegram bot can: read replies, send messages, answer questions. “Allow for this session” and ! commands stay in loom."))
        .section("Connection")
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(10.))
                .py(px(6.))
                .child("Relay")
                .child(note("Helps your devices find each other, and passes their traffic when they can't connect directly. Your own (iroh-relay) or, empty, the public ones of n0, who make iroh. Enter saves it.".into()))
                .child(self.field("remote_relay")),
        )
        .child(div().px(px(10.)).pt(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("Everything is end-to-end encrypted between your devices: a relay passes it on but can't read it. On the same network, devices connect directly."))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pairing_ticket_fits_a_qr_code() {
        // A ticket is a few hundred characters (node, relay, code): it must encode.
        let ticket = "loom1".to_owned() + &"a".repeat(400);
        assert!(qrcode::QrCode::new(ticket.as_bytes()).is_ok());
    }
}
