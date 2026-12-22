//! What the message box holds, kept by loomd as it is typed (it outlives the window and
//! loomd), and what loomd puts back in it: a rewind's message, a queued one taken back.

use super::*;
use std::collections::HashMap;

/// How long after the last key the draft goes to loomd.
const PAUSE: std::time::Duration = std::time::Duration::from_millis(500);

/// The most a message's pictures weigh together: base64 makes them a third bigger, and loomd
/// takes 16 MiB at once.
pub(super) const MAX_PICTURES: usize = 11 << 20;

thread_local! {
    /// Each agent's draft (`set_draft`'s parameters) loomd has not said it keeps yet. Not in
    /// the chats: they are gone when the window's closing quits loom.
    static UNKEPT: RefCell<HashMap<u32, Value>> = RefCell::default();
}

/// The drafts loomd doesn't have yet, for quitting to send in its own way.
pub fn unkept() -> Vec<Value> {
    UNKEPT.with_borrow(|drafts| drafts.values().cloned().collect())
}

/// Sends loomd every draft it doesn't have yet (before it is stopped).
pub fn keep_all() {
    let agents: Vec<u32> = UNKEPT.with_borrow(|drafts| drafts.keys().copied().collect());
    agents.into_iter().for_each(keep);
}

/// Sends loomd `agent`'s draft, if it doesn't have it yet. Refused (messages were put back
/// meanwhile, loomd is gone), it stays: the chat brings both together when loomd's feed comes.
pub(super) fn keep(agent: u32) {
    let Some(draft) = UNKEPT.with_borrow(|drafts| drafts.get(&agent).cloned()) else { return };
    conn::command_result("loom window", "set_draft", draft.clone(), move |result| {
        if result.is_ok() {
            UNKEPT.with_borrow_mut(|drafts| {
                if drafts.get(&agent) == Some(&draft) {
                    drafts.remove(&agent);
                }
            });
        }
    });
}

/// What the chat and loomd last said to each other of the draft.
#[derive(Default)]
pub(super) struct Draft {
    /// The `inputs` item's `returned` last taken in (none: loomd's draft isn't in the box yet).
    returned: Option<String>,
    /// The conversation it was of (`session`; none before its first message).
    session: Option<String>,
    /// The last few texts sent: loomd's draft ends with one of them when it puts messages back.
    sent: Vec<String>,
    later: Option<Task<()>>,
}

impl Chat {
    /// The message box changed: loomd gets it once typing pauses.
    pub(super) fn draft_changed(&mut self, cx: &mut Context<Self>) {
        // (before loomd's draft is in the box, what is typed must not replace it there)
        let (Some(agent), Some(returned), Some(composer)) = (self.agent, &self.draft.returned, &self.composer) else { return };
        let text = composer.read(cx).text().to_string();
        let waiting = UNKEPT.with_borrow(|drafts| drafts.contains_key(&agent));
        if !waiting && self.draft.sent.last() == Some(&text) {
            return;
        }
        UNKEPT.with_borrow_mut(|drafts| drafts.insert(agent, json!({ "agent": agent.to_string(), "text": text, "returned": returned })));
        self.draft.later = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            this.update(cx, |chat, _| chat.keep_draft()).ok();
        }));
    }

    /// loomd gets the draft now.
    pub(super) fn keep_draft(&mut self) {
        self.draft.later = None;
        let Some(agent) = self.agent else { return };
        if let Some(text) = UNKEPT.with_borrow(|drafts| drafts.get(&agent).and_then(|d| d["text"].as_str().map(str::to_owned))) {
            if self.draft.sent.len() >= 4 {
                self.draft.sent.remove(0);
            }
            self.draft.sent.push(text);
        }
        keep(agent);
    }

    /// loomd's draft taken into the message box when it holds messages put back since last
    /// looked (or the chat, or loomd, just started). Its other changes are this box's own.
    pub(super) fn take_draft(&mut self, cx: &mut Context<Self>) {
        let (Some(item), Some(composer)) = (self.mine(&self.inputs), self.composer.clone()) else { return };
        let returned = item["returned"].as_str().unwrap_or_default();
        let session = item["session"].as_str().map(str::to_owned);
        let before = std::mem::replace(&mut self.draft.session, session);
        if self.draft.returned.as_deref() == Some(returned) {
            return;
        }
        // loomd started again and gave this id to another agent: the text here is not for it
        // (loomd has it, under the id its agent has now).
        if before.is_some() && before != self.draft.session {
            self.images.clear();
            self.draft.sent.clear();
            composer.update(cx, |c, cx| c.set_text("", cx));
        }
        let draft = item["draft"].as_str().unwrap_or_default().to_owned();
        let typed = composer.read(cx).text().to_string();
        let text = merged(&draft, &self.draft.sent, &typed);
        let pictures: Vec<String> = item["draft_images"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_owned)).collect();
        self.draft.returned = Some(returned.to_owned());
        // (with pictures taken: said to loomd in any case, or it would give them again)
        self.draft.sent = if pictures.is_empty() { vec![draft] } else { Vec::new() };
        if text != typed {
            composer.update(cx, |c, cx| c.set_text(&text, cx));
        }
        let given = !pictures.is_empty();
        for id in pictures {
            self.attach_blob(id, cx);
        }
        // An old copy waiting to go has the old `returned`: made again from the box as it is.
        if let Some(agent) = self.agent {
            UNKEPT.with_borrow_mut(|drafts| drafts.remove(&agent));
        }
        self.draft_changed(cx);
        if given {
            self.keep_draft();
        }
    }

    /// A picture of a message taken back, fetched from loomd and attached again.
    fn attach_blob(&mut self, id: String, cx: &mut Context<Self>) {
        let (sent, came) = async_channel::bounded(1);
        conn::command_result("loom window", "blob", json!({ "id": id }), move |result| {
            let _ = sent.try_send(result.ok().and_then(|r| r["data"].as_str().map(loom_proto::wire::bytes_of)));
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(bytes)) = came.recv().await else {
                return conn::tell_error("A picture of the message taken back is gone: attach it again.");
            };
            this.update(cx, |chat, cx| chat.attach(vec![std::sync::Arc::new(super::events::image_of(bytes))], cx)).ok();
        })
        .detach();
    }

    /// Pictures added to the message being written; those that would make it too heavy are
    /// left out, and said so.
    pub(super) fn attach(&mut self, pictures: Vec<std::sync::Arc<gpui::Image>>, cx: &mut Context<Self>) {
        let left = add_pictures(&mut self.images, pictures);
        if left > 0 {
            let which = if left == 1 { "A picture was".to_owned() } else { format!("{left} pictures were") };
            conn::tell_error(&format!("{which} not attached: one message takes up to {} MB of pictures in all.", MAX_PICTURES >> 20));
        }
        cx.notify();
    }
}

/// `more` added to `images` while they fit in one message: how many did not.
fn add_pictures(images: &mut Vec<std::sync::Arc<gpui::Image>>, more: Vec<std::sync::Arc<gpui::Image>>) -> usize {
    let mut weight: usize = images.iter().map(|i| i.bytes.len()).sum();
    let mut left = 0;
    for image in more {
        if weight + image.bytes.len() > MAX_PICTURES {
            left += 1;
        } else {
            weight += image.bytes.len();
            images.push(image);
        }
    }
    left
}

/// The message box's text once loomd's `draft` is taken in, with `typed` there now. loomd puts
/// messages back before the draft it had, which is an older copy (one of `sent`) of what is
/// typed: that copy is left out, so nothing typed is lost or doubled.
fn merged(draft: &str, sent: &[String], typed: &str) -> String {
    let old_copy = std::iter::once(typed).chain(sent.iter().map(String::as_str)).any(|text| text.starts_with(draft));
    let put_back = if old_copy {
        ""
    } else {
        let ends_with = |copy: &str| if copy.trim().is_empty() { None } else { draft.strip_suffix(copy).filter(|rest| rest.is_empty() || rest.ends_with("\n\n")) };
        std::iter::once(typed).chain(sent.iter().map(String::as_str)).find_map(ends_with).unwrap_or(draft)
    };
    joined(put_back, typed)
}

/// Two messages as one, a blank line between.
pub(super) fn joined(first: &str, then: &str) -> String {
    match (first.trim().is_empty(), then.trim().is_empty()) {
        (true, _) => then.to_owned(),
        (_, true) => first.trim_end_matches('\n').to_owned(),
        _ => format!("{}\n\n{then}", first.trim_end_matches('\n')),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_is_never_lost_to_loomds_draft() {
        let sent = |texts: &[&str]| texts.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
        // The window starts: loomd's draft; typed before it came: both.
        assert_eq!(merged("kept", &[], ""), "kept");
        assert_eq!(merged("kept", &[], "new"), "kept\n\nnew");
        // A queued message taken back, more typed since loomd last got the draft.
        assert_eq!(merged("queued\n\nhalf", &sent(&["half"]), "half a line"), "queued\n\nhalf a line");
        assert_eq!(merged("queued\n\nhalf", &sent(&["half", "half a"]), "half a line"), "queued\n\nhalf a line");
        assert_eq!(merged("queued", &sent(&[""]), ""), "queued");
        // loomd started again, with the draft it saved last or one before.
        assert_eq!(merged("half", &sent(&["half"]), "half a line"), "half a line");
        assert_eq!(merged("ha", &sent(&["half"]), "changed"), "changed");
        assert_eq!(merged("", &sent(&["half"]), "half"), "half");
        // One that only ends as the draft does is no copy of it.
        assert_eq!(merged("do that", &sent(&["that"]), "that"), "do that\n\nthat");
    }

    #[test]
    fn pictures_past_what_one_message_takes_are_left_out() {
        let picture = |mb: usize| std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0; mb << 20]));
        let mut images = vec![picture(6)];
        assert_eq!(add_pictures(&mut images, vec![picture(6), picture(5), picture(1)]), 2);
        assert_eq!(images.len(), 2);
    }
}
