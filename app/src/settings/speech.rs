//! The Speech to text page: the engine (a model on this computer, or a service), the model's
//! download, the service's address, key and model, and the test.

use super::*;

impl Settings {
    /// Speech to text: a tinyasr model on this computer (downloaded here), or the user's own
    /// service (Groq, OpenAI…) or Whisper server, its key pasted, never drawn; a test that
    /// hears a second of silence.
    pub(super) fn speech(&self, body: Sheet, values: &Value, theme: &Theme, cx: &mut Context<Self>) -> Sheet {
        let stacked = || div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(10.));
        let note = |text: &'static str| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let key_set = values["stt_key_set"].as_bool().unwrap_or(false);
        let local = values["stt_local"].as_str().unwrap_or_default().to_owned();
        let engines: Vec<Choice> = std::iter::once((String::new(), "A service".to_owned(), "its address below"))
            .chain(loom_core::asr::MODELS.iter().map(|(name, size, _)| {
                let here = if loom_core::asr::ready(name) { "downloaded" } else { "" };
                ((*name).to_owned(), format!("{} ({} MB)", name.replace('-', ", "), size / 1_000_000), here)
            }))
            .collect();
        let body = body
            .child(div().px(px(10.)).pb(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("The microphone in the message box (Ctrl+Shift+Space), and voice messages sent to the Telegram bot. What you type is saved on Enter or on leaving the field."))
            .child(control_row("Engine", "A model on this computer (its languages, by code): words appear as you speak, and nothing you say leaves this machine. Or a service.", self.dropdown("stt_local", "Engine", engines, &local, None, theme, cx), theme));
        if !local.is_empty() {
            return self.speech_test(body.child(self.model_row(&local, theme, cx)).child(stacked().child("Language").child(note("Empty: found from the speech, among the model's. Or one of its codes: fa, en, it…")).child(self.field("stt_language"))), &local, theme, cx);
        }
        let body = body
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
            .child(stacked().child("Language").child(note("Empty: found from the speech. Or a code: fa, en, it…")).child(self.field("stt_language")));
        self.speech_test(body, "", theme, cx)
    }

    /// The chosen model: downloaded, or a button fetching it (how far it got beside it).
    fn model_row(&self, name: &str, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let size = loom_core::asr::MODELS.iter().find(|m| m.0 == name).map_or(0, |m| m.1 / 1_000_000);
        let ready = loom_core::asr::ready(name);
        // (a download's word only under its own model)
        let fetch = self.stt_fetch.as_ref().filter(|f| f.0 == name);
        let fetching = self.stt_fetch.as_ref().is_some_and(|f| f.2);
        let said = if ready { format!("Downloaded, in {}", loom_core::asr::dir().display()) } else { fetch.map(|f| f.1.clone()).unwrap_or_else(|| format!("Not downloaded yet: {size} MB, once.")) };
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(6.))
            .child(div().flex_1().min_w_0().flex().flex_col().child("Model").child(div().id("stt-fetch").role(Role::Status).aria_label(said.clone()).text_size(px(12.)).text_color(if ready { theme.ok } else { theme.quiet }).child(said)))
            .when(!ready && !fetching, |d| {
                let (this, name) = (cx.entity().downgrade(), name.to_owned());
                d.child(small("stt-download", "Download", theme, move |_, cx| {
                    this.update(cx, |s, cx| s.download_model(name.clone(), cx)).ok();
                }))
            })
    }

    /// Model `name` fetched off the main loop, how far it got said as it goes.
    fn download_model(&mut self, name: String, cx: &mut Context<Self>) {
        if self.stt_fetch.as_ref().is_some_and(|f| f.2) {
            return;
        }
        self.stt_fetch = Some((name.clone(), "Starting the download…".to_owned(), true));
        cx.notify();
        let (tell, told) = async_channel::unbounded::<(String, bool)>();
        let model = name.clone();
        std::thread::spawn(move || {
            let last = std::cell::Cell::new(u64::MAX);
            let result = loom_core::asr::download(&name, |done, of| {
                let percent = done * 100 / of.max(1);
                if last.replace(percent) != percent {
                    let _ = tell.send_blocking((format!("Downloading: {percent}%"), true));
                }
            });
            let _ = tell.send_blocking((
                match result {
                    Ok(()) => "Downloaded.".to_owned(),
                    Err(why) => format!("The download stopped: {why}"),
                },
                false,
            ));
        });
        cx.spawn(async move |this, cx| {
            while let Ok((said, running)) = told.recv().await {
                if this.update(cx, |s, cx| { s.stt_fetch = Some((model.clone(), said, running)); cx.notify(); }).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The test, and where what is said goes.
    fn speech_test(&self, body: Sheet, local: &str, theme: &Theme, cx: &mut Context<Self>) -> Sheet {
        let note = |text: &'static str| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let (what, sends, goes) = if local.is_empty() {
            ("Test the service", "Sends a second of silence to the address.", "What you record goes to the address above, and nowhere else.")
        } else {
            ("Test the model", "Hears a second of silence with it.", "What you record stays on this computer.")
        };
        body.child(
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
                            .child(what)
                            .child(note(sends))
                            .children(self.stt_test.clone().map(|said| div().id("stt-test").role(Role::Status).aria_label(said.clone()).text_size(px(12.)).child(said))),
                    )
                    .child(small("stt-test-button", "Test", theme, {
                        let this = cx.entity().downgrade();
                        move |_, cx| {
                            this.update(cx, |s, cx| s.test_speech(cx)).ok();
                        }
                    })),
            )
            .child(div().px(px(10.)).pt(px(8.)).text_size(px(12.)).text_color(theme.quiet).child(goes))
    }

    /// The fields as typed saved first (Enter may not have been pressed), then a second of
    /// silence sent; what came back said beside the button.
    pub(super) fn test_speech(&mut self, cx: &mut Context<Self>) {
        let changes: serde_json::Map<String, Value> = self.fields.iter().filter(|(name, ..)| name.starts_with("stt_")).map(|(name, input, _)| ((*name).to_owned(), json!(input.read(cx).text().trim()))).collect();
        self.stt_test = Some("Testing…".into());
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
