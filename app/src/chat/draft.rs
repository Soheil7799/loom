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

/// A picture attached to the message being written.
pub(super) struct Picture {
    pub image: std::sync::Arc<gpui::Image>,
    /// Its blob id in loomd, once it keeps it (`keep_picture`).
    id: Option<String>,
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
    /// The pictures last sent with it.
    sent_pictures: Vec<String>,
    /// loomd's pictures being fetched into the box: the draft's still.
    coming: Vec<String>,
    later: Option<Task<()>>,
}

impl Chat {
    /// The message box changed: loomd gets it once typing pauses.
    pub(super) fn draft_changed(&mut self, cx: &mut Context<Self>) {
        // (before loomd's draft is in the box, what is typed must not replace it there)
        let (Some(agent), Some(returned), Some(composer)) = (self.agent, &self.draft.returned, &self.composer) else { return };
        let text = composer.read(cx).text().to_string();
        let pictures = self.picture_ids();
        let waiting = UNKEPT.with_borrow(|drafts| drafts.contains_key(&agent));
        if !waiting && self.draft.sent.last() == Some(&text) && self.draft.sent_pictures == pictures {
            return;
        }
        UNKEPT.with_borrow_mut(|drafts| drafts.insert(agent, json!({ "agent": agent.to_string(), "text": text, "images": pictures, "returned": returned })));
        self.draft.later = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            this.update(cx, |chat, _| chat.keep_draft()).ok();
        }));
    }

    /// loomd gets the draft now.
    pub(super) fn keep_draft(&mut self) {
        self.draft.later = None;
        let Some(agent) = self.agent else { return };
        if let Some(draft) = UNKEPT.with_borrow(|drafts| drafts.get(&agent).cloned()) {
            if self.draft.sent.len() >= 4 {
                self.draft.sent.remove(0);
            }
            self.draft.sent.push(draft["text"].as_str().unwrap_or_default().to_owned());
            self.draft.sent_pictures = ids(&draft["images"]);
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
            self.draft.sent.clear();
            self.draft.coming.clear();
            self.images.clear();
            composer.update(cx, |c, cx| c.set_text("", cx));
        }
        let draft = item["draft"].as_str().unwrap_or_default().to_owned();
        let typed = composer.read(cx).text().to_string();
        let text = merged(&draft, &self.draft.sent, &typed);
        let pictures = ids(&item["draft_images"]);
        self.draft.returned = Some(returned.to_owned());
        self.draft.sent = vec![draft];
        self.draft.sent_pictures = pictures.clone();
        if text != typed {
            composer.update(cx, |c, cx| c.set_text(&text, cx));
        }
        let here = self.picture_ids();
        for id in pictures.into_iter().filter(|id| !here.contains(id)) {
            self.attach_blob(id, cx);
        }
        // Attached while loomd was away: it doesn't have them yet.
        for picture in self.images.iter().filter(|p| p.id.is_none()) {
            self.keep_picture(picture.image.clone(), cx);
        }
        // An old copy waiting to go has the old `returned`: made again from the box as it is.
        if let Some(agent) = self.agent {
            UNKEPT.with_borrow_mut(|drafts| drafts.remove(&agent));
        }
        self.draft_changed(cx);
    }

    /// The ids of the draft's pictures: those in the box loomd keeps, and those on their way
    /// from it.
    fn picture_ids(&self) -> Vec<String> {
        self.images.iter().filter_map(|p| p.id.as_ref()).chain(&self.draft.coming).cloned().collect()
    }

    /// `image`, in the box, given to loomd to keep: the draft names it once it has it.
    fn keep_picture(&self, image: std::sync::Arc<gpui::Image>, cx: &mut Context<Self>) {
        let (sent, came) = async_channel::bounded(1);
        conn::command_result("loom window", "keep_picture", json!({ "data": loom_core::api::wire::base64(&image.bytes) }), move |result| {
            // Refused (loomd is gone, or older): it is only in the box, and goes with the message.
            let _ = sent.try_send(result.ok().and_then(|r| r["id"].as_str().map(str::to_owned)));
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(id)) = came.recv().await else { return };
            this.update(cx, |chat, cx| {
                // (sent or taken out meanwhile: not in the box any more)
                let Some(picture) = chat.images.iter_mut().find(|p| p.id.is_none() && std::sync::Arc::ptr_eq(&p.image, &image)) else { return };
                picture.id = Some(id);
                chat.draft_changed(cx);
                chat.keep_draft();
            })
            .ok();
        })
        .detach();
    }

    /// A picture of loomd's draft (there since before the window started, or of a message
    /// taken back), fetched and attached again.
    fn attach_blob(&mut self, id: String, cx: &mut Context<Self>) {
        self.draft.coming.push(id.clone());
        let (sent, came) = async_channel::bounded(1);
        conn::command_result("loom window", "blob", json!({ "id": id }), move |result| {
            let _ = sent.try_send(result.ok().and_then(|r| r["data"].as_str().map(loom_proto::wire::bytes_of)));
        });
        cx.spawn(async move |this, cx| {
            let bytes = came.recv().await.ok().flatten();
            this.update(cx, |chat, cx| {
                // (the box is another agent's by now)
                let Some(at) = chat.draft.coming.iter().position(|c| *c == id) else { return };
                chat.draft.coming.remove(at);
                match bytes {
                    Some(bytes) => {
                        let image = std::sync::Arc::new(super::events::image_of(bytes));
                        chat.add(vec![Picture { image, id: Some(id) }], cx);
                    }
                    None => conn::tell_error("A picture of a message not sent yet is gone: attach it again."),
                }
                chat.draft_changed(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Pictures added to the message being written; those that would make it too heavy are
    /// left out, and said so.
    pub(super) fn attach(&mut self, pictures: Vec<std::sync::Arc<gpui::Image>>, cx: &mut Context<Self>) {
        let before = self.images.len();
        self.add(pictures.into_iter().map(|image| Picture { image, id: None }).collect(), cx);
        for picture in &self.images[before..] {
            self.keep_picture(picture.image.clone(), cx);
        }
    }

    fn add(&mut self, pictures: Vec<Picture>, cx: &mut Context<Self>) {
        let left = add_pictures(&mut self.images, pictures);
        if left > 0 {
            let which = if left == 1 { "A picture was".to_owned() } else { format!("{left} pictures were") };
            conn::tell_error(&format!("{which} not attached: one message takes up to {} MB of pictures in all.", MAX_PICTURES >> 20));
        }
        cx.notify();
    }
}

/// `more` added to `images` while they fit in one message: how many did not.
fn add_pictures(images: &mut Vec<Picture>, more: Vec<Picture>) -> usize {
    let mut weight: usize = images.iter().map(|p| p.image.bytes.len()).sum();
    let mut left = 0;
    for picture in more {
        if weight + picture.image.bytes.len() > MAX_PICTURES {
            left += 1;
        } else {
            weight += picture.image.bytes.len();
            images.push(picture);
        }
    }
    left
}

/// Blob ids, out of an item or a command.
fn ids(list: &Value) -> Vec<String> {
    list.as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_owned)).collect()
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
        let picture = |mb: usize| Picture { image: std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0; mb << 20])), id: None };
        let mut images = vec![picture(6)];
        assert_eq!(add_pictures(&mut images, vec![picture(6), picture(5), picture(1)]), 2);
        assert_eq!(images.len(), 2);
    }
}
