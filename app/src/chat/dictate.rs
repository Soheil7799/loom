//! The microphone in the message box (Ctrl+Shift+Space): on this computer, words appear as
//! they are said; through a service, the recording is sent when it stops and its text added.

use super::*;

/// Dictation under way.
pub(super) struct Dictation {
    how: Listening,
    /// The message box's text when it started: what is said goes after it.
    before: String,
    /// Stopped, its last words still to come.
    stopping: bool,
    _heard: Option<Task<()>>,
}

enum Listening {
    Live(loom_core::asr::Live),
    /// A service's: the recording, sent once finished (taken then).
    Recording(Option<loom_core::stt::Recording>),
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
        let before = self.composer.as_ref().map(|c| c.read(cx).text().trim_end().to_owned()).unwrap_or_default();
        let s = loom_core::settings::get();
        if s.stt_local.is_empty() {
            match loom_core::stt::record() {
                Ok(recording) => self.dictation = Some(Dictation { how: Listening::Recording(Some(recording)), before, stopping: false, _heard: None }),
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
                self.dictation = Some(Dictation { how: Listening::Live(live), before, stopping: false, _heard: Some(task) });
            }
            Err(why) => conn::tell_error(&format!("Can't listen: {why}")),
        }
    }

    fn heard(&mut self, heard: loom_core::asr::Heard, window: &mut Window, cx: &mut Context<Self>) {
        use loom_core::asr::Heard;
        match heard {
            Heard::Words(said) => {
                let Some(d) = &self.dictation else { return };
                // shortcut: what is typed while dictating is overwritten by the next words; keep a caret-aware insert if that bites.
                let text = [d.before.as_str(), said.as_str()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
                if let Some(composer) = &self.composer {
                    composer.update(cx, |c, cx| c.set_text(&text, cx));
                }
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
                .hover(|d| d.bg(theme.fg.opacity(0.08)))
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
