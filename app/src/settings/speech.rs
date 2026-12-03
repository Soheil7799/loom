//! The Speech to text page: the service's address, key and model, and its test.

use super::*;

impl Settings {
    /// Speech to text: the user's own service (Groq, OpenAI…) or a Whisper server of their
    /// own; its key pasted, never drawn; a test that sends a second of silence.
    pub(super) fn speech(&self, body: Sheet, values: &Value, theme: &Theme, cx: &mut Context<Self>) -> Sheet {
        let stacked = || div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(10.));
        let note = |text: &'static str| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let key_set = values["stt_key_set"].as_bool().unwrap_or(false);
        body.child(div().px(px(10.)).pb(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("The microphone in the message box, and voice messages sent to the Telegram bot. What you type is saved on Enter or on leaving the field."))
            .child(stacked().child("Address").child(note("An OpenAI-style transcription API: Groq, OpenAI, or a Whisper server of your own (speaches, LocalAI, whisper.cpp).")).child(self.field("stt_url")))
            .child(
                stacked().child("API key").child(note("Empty for a local server. Copy it from the service, then paste it here.")).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().text_size(px(12.)).text_color(if key_set { theme.ok } else { theme.quiet }).child(if key_set { "Set" } else { "Not set" }))
                        .child(small("paste-stt-key", "Paste from clipboard", theme, |_, cx| {
                            let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                            let key = text.trim();
                            // An API key is one word; anything else is not saved (and never echoed).
                            if !key.is_empty() && key.len() <= 512 && !key.contains(char::is_whitespace) {
                                Settings::set("stt_key", json!(key));
                                // Secrets aren't in loomd's feed: this window's copy (the test reads it) taken too.
                                loom_core::settings::adopt(loom_core::settings::Settings { stt_key: key.to_owned(), ..loom_core::settings::get() });
                            } else {
                                conn::tell("The clipboard holds no API key (one word, no spaces).");
                            }
                        }))
                        .when(key_set, |d| d.child(small("clear-stt-key", "Clear", theme, |_, _| {
                            Settings::set("stt_key", json!(""));
                            loom_core::settings::adopt(loom_core::settings::Settings { stt_key: String::new(), ..loom_core::settings::get() });
                        }))),
                ),
            )
            .child(stacked().child("Model").child(note("As the service names it (Groq: whisper-large-v3-turbo; OpenAI: whisper-1). A local server may need none.")).child(self.field("stt_model")))
            .child(stacked().child("Language").child(note("Empty: found from the speech. Or a code: fa, en, it…")).child(self.field("stt_language")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child("Test the service")
                            .child(note("Sends a second of silence to the address."))
                            .children(self.stt_test.clone().map(|said| div().id("stt-test").role(Role::Status).aria_label(said.clone()).text_size(px(12.)).child(said))),
                    )
                    .child(small("stt-test-button", "Test", theme, {
                        let this = cx.entity().downgrade();
                        move |_, cx| {
                            this.update(cx, |s, cx| s.test_speech(cx)).ok();
                        }
                    })),
            )
            .child(div().px(px(10.)).pt(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("What you record goes to the address above, and nowhere else."))
    }

    /// The fields as typed saved first (Enter may not have been pressed), then a second of
    /// silence sent; what came back said beside the button.
    pub(super) fn test_speech(&mut self, cx: &mut Context<Self>) {
        let changes: serde_json::Map<String, Value> = self.fields.iter().filter(|(name, ..)| name.starts_with("stt_")).map(|(name, input, _)| ((*name).to_owned(), json!(input.read(cx).text().trim()))).collect();
        self.stt_test = Some("Sending a second of silence…".into());
        cx.notify();
        let typed = |name: &str| changes[name].as_str().unwrap_or_default().to_owned();
        // This window's copy too (the test reads it), before loomd's feed says so.
        loom_core::settings::adopt(loom_core::settings::Settings { stt_url: typed("stt_url"), stt_model: typed("stt_model"), stt_language: typed("stt_language"), ..loom_core::settings::get() });
        let (done, answer) = async_channel::bounded::<String>(1);
        conn::command_then("loom window", "set_settings", json!({ "changes": changes }), move |_| {
            loom_core::stt::transcribe(loom_core::stt::silence(), "test.wav", "audio/wav", None, move |result| {
                let _ = done.try_send(match result {
                    Ok(_) => "It works.".to_owned(),
                    Err(why) => format!("It doesn't: {why}"),
                });
            });
        });
        cx.spawn(async move |this, cx| {
            if let Ok(said) = answer.recv().await {
                this.update(cx, |s, cx| {
                    s.stt_test = Some(said);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}
