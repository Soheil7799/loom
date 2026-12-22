//! The Telegram page: the bot's state and token, and the one account it answers.

use super::*;

/// A bot token as @BotFather gives it: digits, a colon, then letters, digits, `_` and `-`.
fn looks_like_token(text: &str) -> bool {
    text.split_once(':').is_some_and(|(id, secret)| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && secret.len() >= 20 && secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
}

impl Settings {
    /// The Telegram page: the bot's state (and linking an account by a code), its token and
    /// the one account it answers. The token is never drawn: pasted from the clipboard, or
    /// cleared.
    pub(super) fn telegram(&self, body: Sheet, values: &Value, theme: &Theme) -> Sheet {
        let mut state = self.bridges.as_ref().and_then(|f| f.items().iter().find(|i| i["id"] == "telegram").cloned()).unwrap_or_else(|| json!({ "state": "off" }));
        // The link code is the window's alone (`pairing`), as Remote's ticket.
        if let Some(pairing) = self.pairing.as_ref().and_then(|f| f.items().iter().find(|p| p["id"] == "telegram").cloned()) {
            state["code"] = pairing["code"].clone();
        }
        let link = Link::from_json(&state);
        let (dot, heading, words, code, candidate, bot) = match &link {
            Link::Off => (theme.quiet, "Off".to_owned(), "Switch it on to reach your agents from Telegram.".to_owned(), None, None, String::new()),
            Link::NeedsToken => (theme.quiet, "Needs a bot token".to_owned(), "Paste it below.".to_owned(), None, None, String::new()),
            Link::Connecting => (theme.wait, "Connecting…".to_owned(), String::new(), None, None, String::new()),
            Link::Connected { bot, user, code, candidate, problem } => {
                let mut words = if *user != 0 { format!("Linked to account {user}.") } else { "No account linked yet.".to_owned() };
                if let Some(problem) = problem {
                    words.push_str(&format!(" A message could not be sent: {problem}"));
                }
                (theme.ok, format!("Connected as @{bot}"), words, code.clone(), candidate.clone(), bot.clone())
            }
            Link::Failed(why) => (theme.err, "Can't connect".to_owned(), why.clone(), None, None, String::new()),
        };
        let line = || div().flex().items_center().gap(px(10.)).px(px(10.)).py(px(6.));
        let stacked = || div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(10.));
        let mut card = div()
            .id("telegram-state")
            .role(Role::Status)
            .aria_label(format!("{heading}. {words}"))
            // A row of the box its switch is in.
            .px(px(10.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().size(px(10.)).rounded_full().flex_shrink_0().bg(dot))
                    .child(div().flex().flex_col().child(div().font_weight(gpui::FontWeight::BOLD).child(heading)).when(!words.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(words)))),
            );
        if let Some(code) = code {
            let (copied, opened) = (code.clone(), format!("https://t.me/{bot}?start={code}"));
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .child("Send this code to the bot:")
                    .child(div().font_family(loom_ui::fonts::MONO).font_weight(gpui::FontWeight::BOLD).child(code))
                    .child(small("copy-code", "Copy", theme, move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))))
                    .child(small("open-telegram", "Open in Telegram", theme, move |_, cx| cx.open_url(&opened))),
            );
        }
        if let Some((id, name)) = candidate {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .child(div().flex_1().child(format!("{name} ({id}) sent the code. Link it if this is you.")))
                    .child(small("link-account", "Link this account", theme, move |_, _| Settings::set("telegram_user", json!(id)))),
            );
        }
        let token_set = values["telegram_token_set"].as_bool().unwrap_or(false);
        // Off, the switch above says so: no row repeating it.
        let body = if matches!(link, Link::Off) { body } else { body.child(card) };
        body.section("Setup")
            .child(
                stacked()
                    .child("Bot token")
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("Make a bot with @BotFather in Telegram (/newbot), copy the token it gives, then paste it here."))
                    .child(line().px_0().child(div().text_size(px(12.)).text_color(if token_set { theme.ok } else { theme.quiet }).child(if token_set { "Set" } else { "Not set" }))
                    .child(small("paste-token", "Paste from clipboard", theme, |_, cx| {
                        let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                        let token = text.trim();
                        // Never echoed: what the clipboard holds could be anything of the user's.
                        if looks_like_token(token) {
                            Settings::set("telegram_token", json!(token));
                        } else {
                            conn::tell("The clipboard holds no bot token (one looks like 123456:ABC…).");
                        }
                    }))
                    .when(token_set, |d| d.child(small("clear-token", "Clear", theme, |_, _| Settings::set("telegram_token", json!("")))))
                    .child(small("botfather", "Open BotFather", theme, |_, cx| cx.open_url("https://t.me/BotFather")))),
            )
            .child(
                stacked()
                    .child("Your Telegram account")
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("The bot answers this account only. Once it is connected, a code to link yours shows at the top; or type your user ID here (Enter saves it)."))
                    .child(div().w_full().child(self.mark("telegram_user", self.telegram_user.clone()))),
            )
            .child(div().px(px(10.)).pt(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("Messages pass through Telegram's servers. “Allow for this session” and ! commands stay in loom."))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_bot_token_is_taken_from_the_clipboard() {
        assert!(super::looks_like_token("123456:ABCdefGHIjklMNOpqrSTUvwx_-yz"));
        assert!(!super::looks_like_token("123456:short"));
        assert!(!super::looks_like_token("my password is hunter2hunter2hunter2"));
        assert!(!super::looks_like_token(":ABCdefGHIjklMNOpqrSTUvwx"));
    }
}
