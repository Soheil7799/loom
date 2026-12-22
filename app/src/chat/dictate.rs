//! The microphone in the message box (Ctrl+Shift+Space): on this computer, words appear as
//! they are said; through a service, the recording is sent when it stops and its text added.

use super::*;

/// Dictation under way.
pub(super) struct Dictation {
    how: Listening,
    /// The message box's text when it started, or as the user changed it since: what is said
    /// goes after it.
    before: String,
    /// The text last seen in the box: another one there now is the user's typing.
    shown: String,
    /// What was said so far, and how much of it is in `before` (bytes).
    said: String,
    typed_at: usize,
    /// Stopped, its last words still to come.
    stopping: bool,
    _heard: Option<Task<()>>,
}

enum Listening {
    Live(loom_core::asr::Live),
    /// A service's: the recording, sent once finished (taken then).
    Recording(Option<loom_core::stt::Recording>),
}

impl Dictation {
    /// The message box's text with all that was `said`, `now` being in it: typed since the
    /// last words, it is kept, and only what is said from there on goes after it.
    fn with(&mut self, said: String, now: &str) -> String {
        if now != self.shown {
            self.before = now.to_owned();
            self.typed_at = self.said.len();
        }
        // (words heard before the typing and heard better since stay as they were typed around)
        let new = said.get(said.ceil_char_boundary(self.typed_at)..).unwrap_or_default().trim_start();
        let text = [self.before.trim_end(), new].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
        self.shown = if new.is_empty() { self.before.clone() } else { text };
        self.said = said;
        self.shown.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_while_dictating_is_kept() {
        let mut d = Dictation { how: Listening::Recording(None), before: "Note:".into(), shown: "Note:".into(), said: String::new(), typed_at: 0, stopping: false, _heard: None };
        assert_eq!(d.with("fix".into(), "Note:"), "Note: fix");
        assert_eq!(d.with("fix the".into(), "Note: fix"), "Note: fix the");
        // The user corrects and adds to it: what is said next goes after.
        assert_eq!(d.with("fix the".into(), "Note: mend the, "), "Note: mend the, ");
        assert_eq!(d.with("fix the test".into(), "Note: mend the, "), "Note: mend the, test");
        assert_eq!(d.with("fix the tests now".into(), "Note: mend the, test"), "Note: mend the, tests now");
    }
}

impl Chat {
    pub(super) fn dictating(&self) -> bool {
        self.dictation.is_some()
    }

    /// The microphone's button and key: starts listening, or stops.
    pub(super) fn toggle_dictation(&mut self, _: &Dictate, window: &mut Window, cx: &mut Context<Self>) {
        match self.dictation.as_mut() {
            // Pressed again while finishing: given up (a recorder that won't stop is killed).
            Some(d) if d.stopping => self.dictation = None,
            Some(d) => {
                d.stopping = true;
                match &mut d.how {
                    Listening::Live(live) => live.stop(),
                    Listening::Recording(recording) => {
                        let recording = recording.take();
                        self.send_recording(recording, window, cx);
                    }
                }
            }
            None => self.start_dictation(window, cx),
        }
        cx.notify();
    }

    fn start_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !loom_core::stt::configured() {
            let s = loom_core::settings::get();
            conn::tell(if s.stt_enabled && !s.stt_local.is_empty() {
                "The speech model isn't downloaded yet: Settings → Speech to text."
            } else {
                "Speech to text is off, or has no address: Settings → Speech to text."
            });
            return;
        }
        let before = self.composer.as_ref().map(|c| c.read(cx).text().to_string()).unwrap_or_default();
        let dictation = |how, heard| Dictation { how, shown: before.clone(), before: before.clone(), said: String::new(), typed_at: 0, stopping: false, _heard: heard };
        let s = loom_core::settings::get();
        if s.stt_local.is_empty() {
            match loom_core::stt::record() {
                Ok(recording) => self.dictation = Some(dictation(Listening::Recording(Some(recording)), None)),
                Err(why) => conn::tell_error(&format!("Can't listen: {why}")),
            }
            return;
        }
        let (out, heard) = async_channel::unbounded();
        match loom_core::asr::listen(&s.stt_local, &s.stt_language, out) {
            Ok(live) => {
                let task = cx.spawn_in(window, async move |this, cx| {
                    while let Ok(heard) = heard.recv().await {
                        if this.update_in(cx, |c, window, cx| c.heard(heard, window, cx)).is_err() {
                            break;
                        }
                    }
                });
                self.dictation = Some(dictation(Listening::Live(live), Some(task)));
            }
            Err(why) => conn::tell_error(&format!("Can't listen: {why}")),
        }
    }

    fn heard(&mut self, heard: loom_core::asr::Heard, window: &mut Window, cx: &mut Context<Self>) {
        use loom_core::asr::Heard;
        match heard {
            Heard::Words(said) => {
                let (Some(d), Some(composer)) = (&mut self.dictation, &self.composer) else { return };
                composer.update(cx, |c, cx| {
                    let text = d.with(said, c.text());
                    if text != c.text() {
                        // (typing before the end: the caret stays there)
                        let caret = c.selection();
                        let at_end = caret.end == c.text().len();
                        c.set_text(&text, cx);
                        if !at_end {
                            c.select(caret, cx);
                        }
                    }
                });
            }
            Heard::Failed(why) => {
                self.dictation = None;
                conn::tell_error(&format!("Dictation stopped: {why}"));
            }
            Heard::End => {
                self.dictation = None;
                // Back to the message box, unless the user went elsewhere meanwhile.
                if let Some(composer) = &self.composer
                    && (self.mic_focus.is_focused(window) || self.focus_handle.contains_focused(window, cx))
                {
                    composer.read(cx).focus_handle(cx).focus(window, cx);
                }
            }
        }
        cx.notify();
    }

    /// A service's recording finished (off the main loop), sent, and its text added.
    fn send_recording(&mut self, recording: Option<loom_core::stt::Recording>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(recording) = recording else { return };
        let (done, recorded) = async_channel::bounded::<Result<Vec<u8>, String>>(1);
        std::thread::spawn(move || {
            let _ = done.send_blocking(recording.finish());
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let audio = recorded.recv().await.unwrap_or_else(|_| Err("the recording stopped".to_owned()));
            let (said, heard) = async_channel::bounded::<Result<String, String>>(1);
            match audio {
                Ok(audio) => loom_core::stt::transcribe(audio, "voice.wav", "audio/wav", None, move |r| {
                    let _ = said.try_send(r);
                }),
                Err(why) => {
                    let _ = said.try_send(Err(why));
                }
            }
            let result = heard.recv().await.unwrap_or_else(|_| Err("the transcription stopped".to_owned()));
            this.update_in(cx, |c, window, cx| match result {
                Ok(text) => c.heard(loom_core::asr::Heard::Words(text), window, cx),
                Err(why) => c.heard(loom_core::asr::Heard::Failed(why), window, cx),
            })
            .ok();
            this.update_in(cx, |c, window, cx| c.heard(loom_core::asr::Heard::End, window, cx)).ok();
        });
        if let Some(d) = self.dictation.as_mut() {
            d._heard = Some(task);
        }
    }

    /// The microphone's button, beside Send: shown with speech to text on.
    pub(super) fn mic_button(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let on = self.dictating();
        if !on && !loom_core::stt::configured() {
            return None;
        }
        let stopping = self.dictation.as_ref().is_some_and(|d| d.stopping);
        // (one name: the pressed state says whether it listens)
        let label = if stopping { "Dictate (finishing; press again to drop it)" } else { "Dictate" };
        let this = cx.entity().downgrade();
        Some(
            loom_ui::focus::ring(div(), theme)
                .id("mic")
                .role(A11yRole::Button)
                .tab_index(0)
                .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
                .map(|d| crate::tips::tip_focus_label(d, &self.mic_focus, label, Some("Ctrl+Shift+Space")))
                .size(px(32.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .bg(if on { theme.accent.opacity(0.16) } else { theme.fg.opacity(0.0) })
                .hover(|d| d.bg(theme.hover()))
                .on_click(move |_, window, cx| {
                    this.update(cx, |c, cx| c.toggle_dictation(&Dictate, window, cx)).ok();
                })
                .child(if on {
                    loom_ui::motion::breathing(crate::icons::MIC, theme.accent, 16., cx.reduce_motion() || stopping).into_any_element()
                } else {
                    crate::icons::icon(crate::icons::MIC, theme.quiet, 16.).into_any_element()
                }),
        )
    }
}
