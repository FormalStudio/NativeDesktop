//! `composer`: the message field of a chat window, after messages' composer. A text area that
//! grows from one line to [`COMPOSER_LINES`] and then scrolls, Return to send and Shift-Return
//! for a new line, a row of staged attachments above it, buttons to attach a file, open the
//! emoji picker and send.
//!
//! Composed from the platform's own controls: on AppKit the field is an `NSTextView` (spelling,
//! IME, the Character Viewer for emoji), the buttons `NSButton`s. Pasted or dropped images and
//! files become attachments instead of text.
//!
//! The app owns a [`Draft`] and hands every [`ComposerEvent`] to [`Draft::apply`], which keeps
//! the text and attachments and returns the [`Outgoing`] message when the user sends, or why it
//! cannot go. That may be long after the event: what the user typed since stays.

use std::ops::Deref;
use std::path::PathBuf;
use std::rc::Rc;

use nd_theme::Preset;
use nd_ui::StyleRefinement;
use nd_ui::prelude::*;

use super::image::image;
use super::pipeline::{ImageSource, fnv1a_bytes};
use crate::controls::{ButtonExt, icon_button};
use crate::forms::{
    DraftId, EditNumber, FieldText, FilesDropped, FilesPasted, FilesUnread, ImagesPasted, LabelTone, NotSubmitted,
    Pasted, PastedImage, TextChanged, TextStyle, TextSubmitted, Unsent, label, next_number, text_area,
};
use crate::icon::Icon;

/// The most lines the field grows to before it scrolls.
pub const COMPOSER_LINES: u16 = 8;
/// A staged attachment's thumbnail.
pub const ATTACHMENT_THUMB: f32 = 32.;
/// The most height the staged attachments take before they scroll: two rows and half of the third, which
/// shows that there is more.
pub const ATTACHMENTS_HEIGHT: f32 = 2.5 * ATTACHMENT_THUMB + 2. * 8.;
/// The field's height on one line, and the side of every button beside it: a button is as tall
/// as the line it sits on, so icons centre on the text, and stays on the bottom line as the
/// field grows (Messages' layout).
pub const COMPOSER_ROW: f32 = 31.;
/// WinUI's TextBox corner (ControlCornerRadius) and libadwaita's entry corner.
const FLUENT_RADIUS: f32 = 4.;
const ADWAITA_RADIUS: f32 = 9.;

/// A file staged to go with the next message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub id: SharedString,
    pub name: SharedString,
    /// Shown as a thumbnail; a file with none shows its icon.
    pub preview: Option<ImageSource>,
    pub path: Option<PathBuf>,
    pub bytes: Option<std::sync::Arc<[u8]>>,
}

/// Extensions a dropped file is previewed as an image for.
const IMAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "heic", "bmp"];

impl Attachment {
    pub fn file(id: impl Into<SharedString>, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let image = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
        Self {
            id: id.into(),
            name: name.into(),
            preview: image.then(|| ImageSource::from(path.clone())),
            path: Some(path),
            bytes: None,
        }
    }

    pub fn image(id: impl Into<SharedString>, pasted: &PastedImage) -> Self {
        let id: SharedString = id.into();
        let ext = pasted.mime.strip_prefix("image/").unwrap_or("png");
        Self {
            name: format!("Pasted image.{ext}").into(),
            // Keyed by content: ids restart with every new draft, and the decode cache outlives it.
            preview: Some(ImageSource::bytes(
                format!("pasted:{:016x}:{}", fnv1a_bytes(&pasted.bytes), pasted.bytes.len()),
                pasted.bytes.clone(),
            )),
            path: None,
            bytes: Some(pasted.bytes.clone()),
            id,
        }
    }
}

/// What the user did in the composer.
#[derive(Clone, Debug, PartialEq)]
pub enum ComposerEvent {
    Edited(TextChanged),
    /// The message is to go: Return or the send button, with the text the field had then and what was
    /// attached. A paste that was still under way is part of it.
    Send(Message),
    /// Instead of [`Self::Send`]: it does not go, and why. Each Return and each click ends in one of the two.
    NotSent(Unsent),
    /// The attach button: the app shows its file picker and calls [`Draft::attach`].
    Attach,
    EmojiPicker,
    Remove(SharedString),
    /// Files or pictures were pasted.
    Pasted(Pasted),
    /// Files were dropped.
    Files(Vec<PathBuf>),
    /// Files were pasted that could not be read, for the app to say. A send that waited for them ends in
    /// [`Self::NotSent`].
    FilesUnread,
}

/// A message as it was when the user sent it.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub text: SharedString,
    pub attachments: Vec<Attachment>,
    draft: DraftId,
    edit: EditNumber,
}

/// What goes with a message, read as a slice.
#[derive(Clone, Debug)]
pub struct Attachments {
    files: Vec<Attachment>,
    /// Another one with every change of the app's or the user's, but not with a paste: a message that waits
    /// for that is still the same.
    change: u64,
}

impl Default for Attachments {
    fn default() -> Self {
        Self { files: Vec::new(), change: next_number() }
    }
}

impl PartialEq for Attachments {
    fn eq(&self, other: &Self) -> bool {
        self.files == other.files
    }
}

impl Deref for Attachments {
    type Target = [Attachment];

    fn deref(&self) -> &[Attachment] {
        &self.files
    }
}

impl<'a> IntoIterator for &'a Attachments {
    type Item = &'a Attachment;
    type IntoIter = std::slice::Iter<'a, Attachment>;

    fn into_iter(self) -> Self::IntoIter {
        self.files.iter()
    }
}

impl From<Vec<Attachment>> for Attachments {
    fn from(files: Vec<Attachment>) -> Self {
        Self { files, ..Self::default() }
    }
}

impl Attachments {
    pub fn push(&mut self, attachment: Attachment) {
        self.files.push(attachment);
        self.change = next_number();
    }

    pub fn retain(&mut self, keep: impl FnMut(&Attachment) -> bool) {
        let before = self.files.len();
        self.files.retain(keep);
        if self.files.len() != before {
            self.change = next_number();
        }
    }

    pub fn clear(&mut self) {
        self.retain(|_| false);
    }
}

/// What a paste stages. Its ids come from its number, so the draft and a message that is sent before the app
/// got to the paste name them alike.
fn staged(pasted: &Pasted) -> Vec<Attachment> {
    let id = |at: usize| format!("pasted-{}-{at}", pasted.number());
    match pasted {
        Pasted::Files(FilesPasted { files: Ok(paths), .. }) => {
            paths.iter().enumerate().map(|(at, path)| Attachment::file(id(at), path.clone())).collect()
        }
        Pasted::Files(FilesPasted { files: Err(FilesUnread), .. }) => Vec::new(),
        Pasted::Images(pasted) => {
            pasted.images.iter().enumerate().map(|(at, image)| Attachment::image(id(at), image)).collect()
        }
    }
}

/// The message being written: text, staged attachments, and the emoji picker request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub text: FieldText,
    pub attachments: Attachments,
    pub emoji_requests: u64,
    /// The last edit and the last paste that were applied, also when the text is another one since.
    seen: EditNumber,
    taken: EditNumber,
    next_id: u64,
}

/// A message the user sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    /// Trimmed; `None` when only attachments go.
    pub text: Option<SharedString>,
    pub attachments: Vec<Attachment>,
}

impl Draft {
    pub fn can_send(&self) -> bool {
        !self.text.trim().is_empty() || !self.attachments.is_empty()
    }

    /// Another one after every change that is not the user's typing or a paste.
    fn draft(&self) -> DraftId {
        DraftId(self.text.writes(), self.attachments.change)
    }

    fn id(&mut self) -> SharedString {
        self.next_id += 1;
        format!("attachment-{}", self.next_id).into()
    }

    pub fn attach(&mut self, path: impl Into<PathBuf>) {
        let id = self.id();
        self.attachments.push(Attachment::file(id, path));
    }

    /// Applies `event`. When the user sends, returns the message and clears the draft, or returns why it
    /// does not go and leaves the draft.
    ///
    /// An app that makes something else of what is typed calls [`FieldText::answer`] on the text after this.
    pub fn apply(&mut self, event: &ComposerEvent) -> Option<Result<Outgoing, Unsent>> {
        match event {
            ComposerEvent::Edited(edit) => {
                self.text = self.text.seen_to(self.seen, self.taken);
                self.text.apply(edit);
                self.seen = self.text.seen();
            }
            ComposerEvent::Send(message) if message.draft != self.draft() || message.edit < self.seen => {
                return Some(Err(Unsent::Changed));
            }
            ComposerEvent::Send(message) => {
                let text = message.text.trim();
                if text.is_empty() && message.attachments.is_empty() {
                    return Some(Err(Unsent::Empty));
                }
                let out = Outgoing {
                    text: (!text.is_empty()).then(|| SharedString::from(text.to_owned())),
                    attachments: message.attachments.clone(),
                };
                self.text.set("");
                self.seen = self.seen.max(message.edit);
                self.attachments = Attachments::default();
                return Some(Ok(out));
            }
            ComposerEvent::NotSent(why) => return Some(Err(*why)),
            ComposerEvent::Attach | ComposerEvent::FilesUnread => {}
            ComposerEvent::EmojiPicker => self.emoji_requests += 1,
            ComposerEvent::Remove(id) => self.attachments.retain(|a| &a.id != id),
            ComposerEvent::Pasted(pasted) => {
                self.attachments.files.extend(staged(pasted));
                self.taken = self.taken.max(pasted.number());
            }
            ComposerEvent::Files(paths) => {
                for path in paths {
                    self.attach(path.clone());
                }
            }
        }
        None
    }
}

type OnEvent = Rc<dyn Fn(&ComposerEvent, &mut Window, &mut App)>;

pub struct Composer {
    id: SharedString,
    draft: Draft,
    placeholder: SharedString,
    enabled: bool,
    attach: bool,
    send_icon: Icon,
    send_tooltip: SharedString,
    send_fill: Option<Hsla>,
    on_event: Option<OnEvent>,
    style: StyleRefinement,
}

/// The message field over `draft`. Each conversation's needs an id of its own: files pasted in one
/// can arrive late, and go to the field with that id.
pub fn composer(id: impl Into<SharedString>, draft: &Draft) -> Composer {
    Composer {
        id: id.into(),
        draft: draft.clone(),
        placeholder: "Message".into(),
        enabled: true,
        attach: true,
        send_icon: Icon::CircleArrowUp,
        send_tooltip: "Send".into(),
        send_fill: None,
        on_event: None,
        style: StyleRefinement::default(),
    }
}

impl Composer {
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.enabled = !disabled;
        self
    }

    /// No attach button; pasted and dropped files still stage.
    pub fn without_attach(mut self) -> Self {
        self.attach = false;
        self
    }

    /// The send button's icon and tooltip, for a send that is not a new message: a check while
    /// editing one.
    pub fn send_icon(mut self, icon: Icon, tooltip: impl Into<SharedString>) -> Self {
        self.send_icon = icon;
        self.send_tooltip = tooltip.into();
        self
    }

    /// Fills the send button with `color` instead of the accent: an SMS conversation's green,
    /// read from the app's theme (`theme.fill(FillRole::Success)`).
    pub fn send_fill(mut self, color: Hsla) -> Self {
        self.send_fill = Some(color);
        self
    }

    pub fn on_event(mut self, f: impl Fn(&ComposerEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_event = Some(Rc::new(f));
        self
    }
}

impl FluentBuilder for Composer {}

impl Styled for Composer {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl IntoElement for Composer {
    fn into_any_element(self) -> AnyElement {
        let Composer { id, draft, placeholder, enabled, attach, send_icon, send_tooltip, send_fill, on_event, style } =
            self;
        let child = |suffix: &str| SharedString::from(format!("{id}.{suffix}"));
        let send = move |event: ComposerEvent| {
            let on = on_event.clone();
            move |window: &mut Window, cx: &mut App| {
                if let Some(on) = &on {
                    on(&event, window, cx);
                }
            }
        };
        let look = Preset::current();
        let sender = send.clone();
        let emit = move |event: ComposerEvent, window: &mut Window, cx: &mut App| sender(event)(window, cx);
        let chips = draft.attachments.iter().map(|a| {
            let thumb = match &a.preview {
                Some(source) => image(source.clone())
                    .id(child(&format!("thumb.{}", a.id)))
                    .alt(a.name.clone())
                    .size(px(ATTACHMENT_THUMB))
                    .flex_none()
                    .rounded_md()
                    .into_any_element(),
                None => label("\u{1f4ce}").text_style(TextStyle::Title3).flex_none().into_any_element(),
            };
            let remove = icon_button(child(&format!("remove.{}", a.id)), Icon::X)
                .flex_none()
                .tooltip(format!("Remove {}", a.name))
                .on_click({
                    let f = send(ComposerEvent::Remove(a.id.clone()));
                    move |_, w, cx| f(w, cx)
                });
            h_flex()
                .id(child(&format!("chip.{}", a.id)))
                .gap_1()
                .max_w(px(220.))
                .min_h(px(ATTACHMENT_THUMB))
                .child(thumb)
                .child(label(a.name.clone()).text_style(TextStyle::Caption1).tone(LabelTone::Secondary).min_w_0())
                .child(remove)
        });
        let field = {
            let (edit, submit, images, files) = (emit.clone(), emit.clone(), emit.clone(), emit.clone());
            let (pasted, unsent) = (emit.clone(), emit.clone());
            let attached = draft.clone();
            let submitted = move |e: &TextSubmitted| {
                if e.draft != attached.draft() {
                    return ComposerEvent::NotSent(Unsent::Changed);
                }
                let more = e.pasted.iter().filter(|pasted| pasted.number() > attached.taken);
                let attachments = attached.attachments.iter().cloned().chain(more.flat_map(staged)).collect();
                ComposerEvent::Send(Message { text: e.text.clone(), attachments, draft: e.draft, edit: e.edit })
            };
            text_area(child("field"))
                .text(draft.text.seen_to(draft.seen, draft.taken))
                .placeholder(placeholder.clone())
                .label(placeholder)
                .min_lines(1)
                .max_lines(COMPOSER_LINES)
                .submit_on_return()
                .accepts_media()
                .emoji_picker(draft.emoji_requests)
                .disabled(!enabled)
                .rounded(px(match look {
                    Preset::Fluent => FLUENT_RADIUS,
                    Preset::Adwaita => ADWAITA_RADIUS,
                    _ => COMPOSER_ROW / 2.,
                }))
                .draft(draft.draft())
                .on_change(move |e: &TextChanged, w, cx| edit(ComposerEvent::Edited(e.clone()), w, cx))
                .on_submit(move |e: &TextSubmitted, w, cx| submit(submitted(e), w, cx))
                .on_not_submitted(move |e: &NotSubmitted, w, cx| unsent(ComposerEvent::NotSent(e.why), w, cx))
                .on_images(move |e: &ImagesPasted, w, cx| {
                    images(ComposerEvent::Pasted(Pasted::Images(e.clone())), w, cx)
                })
                .on_files(move |e: &FilesDropped, w, cx| files(ComposerEvent::Files(e.paths.clone()), w, cx))
                .on_paste_files(move |e: &FilesPasted, w, cx| {
                    let event = match &e.files {
                        Ok(_) => ComposerEvent::Pasted(Pasted::Files(e.clone())),
                        Err(FilesUnread) => ComposerEvent::FilesUnread,
                    };
                    pasted(event, w, cx);
                })
        };
        // Messages' round buttons on macOS; WinUI's subtle buttons and libadwaita's flat circular
        // ones elsewhere, which show a fill only under the pointer.
        let square = |button: nd_ui::Button| {
            let button = button.size(px(COMPOSER_ROW)).flex_none();
            match look {
                Preset::Fluent => button.bezel(nd_ui::Bezel::Borderless),
                Preset::Adwaita => button.bezel(nd_ui::Bezel::Borderless).rounded_full(),
                _ => button.bezel(nd_ui::Bezel::Circle),
            }
        };
        let attach_button = attach.then(|| {
            square(icon_button(child("attach"), Icon::Plus)).tooltip("Attach Files").disabled(!enabled).on_click({
                let f = send(ComposerEvent::Attach);
                move |_, w, cx| f(w, cx)
            })
        });
        let emoji = square(icon_button(child("emoji"), Icon::Smile)).tooltip("Emoji").disabled(!enabled).on_click({
            let f = send(ComposerEvent::EmojiPicker);
            move |_, w, cx| f(w, cx)
        });
        // Only a message that can go shows the send button, a filled arrow in the accent (or the
        // app's fill), as in Messages; Return sends either way.
        let has_send = enabled && draft.can_send();
        // WinUI's accent button and libadwaita's suggested circular one carry a paper plane beside
        // the field, as Phone Link and Fractal send; Messages' arrow sits inside it.
        let inside = look == Preset::MacOs;
        let send_icon = if inside { send_icon } else { send_icon.replace_fallback(Icon::CircleArrowUp, Icon::Send) };
        let send_button = has_send.then(|| {
            let button = icon_button(child("send"), send_icon).size(px(COMPOSER_ROW)).flex_none();
            match look {
                Preset::Fluent => button,
                Preset::Adwaita => button.rounded_full(),
                _ => button.bezel(nd_ui::Bezel::Circle),
            }
            .prominent()
            .when_some(send_fill, |button, fill| button.bg(fill))
            .tooltip(send_tooltip)
            .on_click({
                let field = child("field");
                move |_, w, cx| {
                    // The button is drawn with the field, which answers.
                    w.submit_id(cx, &field);
                }
            })
        });
        // Messages' bar: 9 pt between the plus button, the field and the emoji button.
        let row = h_flex().w_full().flex_none().items_end().gap(px(9.)).children(attach_button);
        let row = if inside {
            // The send button sits inside the field's outline at its trailing end, on the last
            // line, as Messages draws it; the text wraps before it.
            row.child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(field.w_full().when(has_send, |f| f.trailing_room(COMPOSER_ROW)))
                    .children(send_button.map(|b| b.absolute().right_0().bottom_0())),
            )
            .child(emoji)
        } else {
            row.child(div().flex_1().min_w_0().child(field.w_full())).child(emoji).children(send_button)
        };
        // In a window too short for all of it the attachments give way, down to one row.
        let attachments = (!draft.attachments.is_empty()).then(|| {
            v_flex()
                .id(child("attachments"))
                .w_full()
                .min_h(px(ATTACHMENT_THUMB))
                .max_h(px(ATTACHMENTS_HEIGHT))
                .overflow_y_scroll()
                .child(h_flex().w_full().flex_none().flex_wrap().gap_2().children(chips))
        });
        let mut root = v_flex().id(id.clone()).w_full().max_h_full().gap_2().children(attachments).child(row);
        nd_gpui::gpui::Refineable::refine(root.style(), &style);
        root.into_any_element()
    }
}
