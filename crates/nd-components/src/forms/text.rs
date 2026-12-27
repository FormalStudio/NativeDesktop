//! Text entry: `text_field`, `secure_field`, `search_field`, `text_area`. `NSTextField`,
//! `NSSecureTextField`, `NSSearchField` and an `NSTextView` in a scroll view on AppKit.
//!
//! Text is the app's, either as a controlled value (`.text(value)` plus `.on_change`) or bound
//! to a [`TextFieldState`] entity (`.bind(&state)`). While the user edits, the field owns the
//! text: a value the app feeds back equals what the field held at the edit it answers, so nothing is
//! set. Another one goes under what was typed after that edit, and one that comes while an input method
//! composes waits until that ends (ARCHITECTURE.md 3.13).

use std::any::Any;
use std::rc::Rc;

use nd_ui::prelude::*;
use nd_ui::semantics::{Response, SemanticAction, Semantics, WidgetSemantics};
use nd_ui::{DispatchProps, EntityId, Key, Role, StyleRefinement, Styler, TextStyler, deferred};

use super::edits::{EditNumber, FieldText, heard};
use super::guard;
use crate::icon::Icon;

/// Fired on every user edit, with the field's whole text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextChanged {
    pub text: SharedString,
    /// For the [`FieldText`] that takes the edit.
    pub number: EditNumber,
    /// The app's own text that the field had by then, for the same.
    pub write: u64,
}

impl TextChanged {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), number: EditNumber::next(), write: u64::MAX }
    }
}

/// Return in a single-line field (or the search field's search action), or [`Window::submit_id`]: the text
/// as it was then, and what goes with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextSubmitted {
    pub text: SharedString,
    /// The area's [`draft`](TextArea::draft) when the user submitted.
    pub draft: DraftId,
    /// Files and pictures that were pasted before, and that the area's text does not say the app has
    /// ([`FieldText::took`]).
    pub pasted: Vec<Pasted>,
    /// The last edit that is in the text, for [`FieldText::submit`].
    pub edit: EditNumber,
    /// The app's own text that the field had by then, for [`FieldText::submit`].
    pub write: u64,
}

impl TextSubmitted {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), edit: EditNumber::next(), write: u64::MAX, ..Self::default() }
    }
}

/// Files or pictures of one paste, as the app was given them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pasted {
    Files(FilesPasted),
    Images(ImagesPasted),
}

impl Pasted {
    pub fn number(&self) -> EditNumber {
        match self {
            Pasted::Files(files) => files.number,
            Pasted::Images(images) => images.number,
        }
    }
}

/// Which draft a text area's text belongs to. The app gives it another one when it changes what goes with the
/// text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DraftId(pub u64, pub u64);

/// A submit that does not happen. Each Return and each [`Window::submit_id`] that returned true ends in one of
/// these or in one [`TextSubmitted`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotSubmitted {
    pub why: Unsent,
}

/// Why a message is not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unsent {
    /// The app replaced the text or what goes with it.
    Changed,
    /// The field is disabled.
    Disabled,
    /// The field was taken away.
    Gone,
    /// Files that were pasted before it could not be read.
    FilesUnread,
    /// What was typed before it needed a copy that the system refused.
    NotCopied,
    /// There is nothing to send.
    Empty,
}

impl std::fmt::Display for Unsent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Unsent::Changed => "the message changed before it could be sent",
            Unsent::Disabled => "the message field is disabled",
            Unsent::Gone => "the message field is gone",
            Unsent::FilesUnread => "the copied files could not be read",
            Unsent::NotCopied => "the text could not be copied",
            Unsent::Empty => "there is nothing to send",
        })
    }
}

impl std::error::Error for Unsent {}

/// A text field's editing ended, by Return or by focus leaving it, with its text: where an
/// inline rename commits. Escape ends it with [`TextCancelled`] instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEditingEnded {
    pub text: SharedString,
}

/// Escape in a text field: an inline edit is abandoned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextCancelled;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconEdge {
    Leading,
    Trailing,
}

/// A click on a field's leading or trailing icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldIconClicked {
    pub edge: IconEdge,
}

/// What last changed a [`TextFieldState`]'s text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextEvent {
    /// The user typed, pasted or deleted.
    Edited,
    /// The app called [`TextFieldState::set_text`].
    Replaced,
    /// Return in the field.
    Submitted,
}

/// Text a field binds to, for views that keep it as an entity. Observers see every change;
/// [`TextFieldState::last_event`] says whether the user or the app made it.
#[derive(Clone, Debug, Default)]
pub struct TextFieldState {
    text: FieldText,
    placeholder: Option<SharedString>,
    last_event: Option<TextEvent>,
    /// Views that show this state through a bound field; `set_text` re-renders them.
    viewers: Vec<EntityId>,
}

impl TextFieldState {
    pub fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self::default()
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Starts with `text`, as if the app had set it.
    pub fn with_text(mut self, text: impl Into<SharedString>) -> Self {
        self.text.set(text);
        self
    }

    pub fn text(&self) -> &SharedString {
        self.text.text()
    }

    pub fn placeholder_text(&self) -> Option<&SharedString> {
        self.placeholder.as_ref()
    }

    pub fn last_event(&self) -> Option<TextEvent> {
        self.last_event
    }

    /// Replaces the text from the app. A field showing it takes the new text unless the user is
    /// composing with an input method, in which case it lands when composition ends.
    pub fn set_text(&mut self, text: impl Into<SharedString>, _window: &mut Window, cx: &mut Context<Self>) {
        self.text.set(text);
        self.last_event = Some(TextEvent::Replaced);
        self.changed(cx);
    }

    /// Takes the text the user submitted ([`FieldText::submit`]), and leaves what was typed since.
    pub fn submit(&mut self, submitted: &TextSubmitted, cx: &mut Context<Self>) -> Result<SharedString, Unsent> {
        let text = self.text.submit(submitted)?;
        self.last_event = Some(TextEvent::Replaced);
        self.changed(cx);
        Ok(text)
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.notify();
        for viewer in self.viewers.clone() {
            (**cx).notify(viewer);
        }
    }

    fn record(&mut self, edit: Option<&TextChanged>, event: TextEvent, cx: &mut Context<Self>) {
        if let Some(edit) = edit {
            self.text.apply(edit);
        }
        self.last_event = Some(event);
        self.changed(cx);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FieldStyle {
    #[default]
    Plain,
    /// Characters hidden; never readable back through automation.
    Secure,
    /// The platform's search field: magnifier, clear button, rounded on macOS.
    Search,
}

/// An icon inside a field's edge. `label` names it for accessibility and its tooltip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldIcon {
    pub icon: Icon,
    pub label: SharedString,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextFieldProps {
    pub text: FieldText,
    pub placeholder: Option<SharedString>,
    pub field: FieldStyle,
    pub leading: Option<FieldIcon>,
    pub trailing: Option<FieldIcon>,
    pub editable: bool,
    /// The platform's largest field size, for a field that heads a pane, like a sidebar's search.
    pub large: bool,
    /// The characters selected each time the field takes focus, instead of all of them: a file
    /// name's stem in a rename.
    pub select_on_focus: Option<std::ops::Range<usize>>,
    /// Accessible name when no visible label names the field.
    pub label: Option<SharedString>,
    pub enabled: bool,
    pub tooltip: Option<SharedString>,
    pub style: StyleRefinement,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextAreaProps {
    pub text: FieldText,
    pub placeholder: Option<SharedString>,
    pub editable: bool,
    /// Lines of height the area asks for before the app's style sizes it.
    pub min_lines: u16,
    /// Grows with its text from `min_lines` up to this many lines, then scrolls.
    pub max_lines: Option<u16>,
    /// Return fires [`TextSubmitted`]; Shift-Return or Option-Return inserts a line break.
    pub submit_on_return: bool,
    /// Pasted or dropped images arrive as [`ImagesPasted`] and dropped files as
    /// [`FilesDropped`], instead of as text.
    pub accepts_media: bool,
    /// Pasted files arrive as [`FilesPasted`] instead of as text.
    pub takes_files: bool,
    /// What the text belongs to ([`TextArea::draft`]).
    pub draft: DraftId,
    /// Opens the emoji picker at the caret each time it changes: the platform's (the Character
    /// Viewer, the Windows emoji panel) or, where there is none, nd's own. The chosen emoji goes
    /// in at the caret.
    pub emoji_picker: u64,
    /// Points kept clear at the trailing edge, inside the field's outline: room for a button
    /// laid over it (a chat bar's send button).
    pub trailing_room: f32,
    /// Styles the text paragraph by paragraph as it changes ([`TextArea::styles`]).
    pub styles: Option<Styler>,
    /// The widest the text runs, in points: wider, the text is centred with the rest as margin.
    pub max_measure: Option<f32>,
    /// No bezel, outline, focus ring or fill: the text sits on whatever is behind the area.
    pub borderless: bool,
    pub label: Option<SharedString>,
    pub enabled: bool,
    pub tooltip: Option<SharedString>,
    pub style: StyleRefinement,
}

/// An image the user pasted or dropped into a text area that accepts media.
#[derive(Clone, PartialEq, Eq)]
pub struct PastedImage {
    pub bytes: std::sync::Arc<[u8]>,
    /// `image/png`, `image/tiff`, ...
    pub mime: SharedString,
}

impl std::fmt::Debug for PastedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PastedImage({}, {} bytes)", self.mime, self.bytes.len())
    }
}

/// Images pasted or dropped into a text area that accepts media.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImagesPasted {
    pub images: Vec<PastedImage>,
    /// For the [`FieldText`] of the draft that takes them ([`FieldText::took`]).
    pub number: EditNumber,
}

impl ImagesPasted {
    pub fn new(images: Vec<PastedImage>) -> Self {
        Self { images, number: EditNumber::next() }
    }
}

/// Files dropped into a text area that accepts media.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilesDropped {
    pub paths: Vec<std::path::PathBuf>,
}

/// Files pasted into a text area that [takes them](TextArea::on_paste_files). One paste is one of
/// these and nothing else: what the copy has beside its files (their names as text, a picture) is
/// left out. It comes before anything that was typed behind the paste.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilesPasted {
    pub files: Result<Vec<std::path::PathBuf>, FilesUnread>,
    /// For the [`FieldText`] of the draft that takes them ([`FieldText::took`]).
    pub number: EditNumber,
}

impl FilesPasted {
    pub fn new(files: Result<Vec<std::path::PathBuf>, FilesUnread>) -> Self {
        Self { files, number: EditNumber::next() }
    }
}

/// The clipboard has files, or could have, and they were not all read: the application they were copied
/// in did not hand them over, something else was copied meanwhile, or one is not a file of this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilesUnread;

impl std::fmt::Display for FilesUnread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the copied files could not be read")
    }
}

impl std::error::Error for FilesUnread {}

/// A text field with a list of suggestions (`NSComboBox`). The text is free; picking a
/// suggestion fills it and fires [`SelectChanged`](super::SelectChanged) as well.
#[derive(Clone, Debug, PartialEq)]
pub struct ComboBoxProps {
    pub text: FieldText,
    pub options: Vec<SharedString>,
    pub placeholder: Option<SharedString>,
    pub editable: bool,
    /// Completes typed text from the options, as `NSComboBox.completes` does.
    pub completes: bool,
    pub label: Option<SharedString>,
    pub enabled: bool,
    pub tooltip: Option<SharedString>,
    pub style: StyleRefinement,
}

/// Widget kind of `combo_box`.
pub struct ComboBoxKind;

/// Widget kind of `text_field`, `secure_field` and `search_field`.
pub struct TextFieldKind;
/// Widget kind of `text_area`.
pub struct TextAreaKind;

/// Props of a text-entry widget, for the builder they share.
pub trait TextProps: WidgetSemantics + Clone {
    fn text_mut(&mut self) -> &mut FieldText;
    fn placeholder_mut(&mut self) -> &mut Option<SharedString>;
    fn style_mut(&mut self) -> &mut StyleRefinement;
    fn enabled_mut(&mut self) -> &mut bool;
    fn tooltip_mut(&mut self) -> &mut Option<SharedString>;
    fn label_mut(&mut self) -> &mut Option<SharedString>;
    fn editable_mut(&mut self) -> &mut bool;
}

macro_rules! text_props {
    ($props:ty) => {
        impl TextProps for $props {
            fn text_mut(&mut self) -> &mut FieldText {
                &mut self.text
            }
            fn placeholder_mut(&mut self) -> &mut Option<SharedString> {
                &mut self.placeholder
            }
            fn style_mut(&mut self) -> &mut StyleRefinement {
                &mut self.style
            }
            fn enabled_mut(&mut self) -> &mut bool {
                &mut self.enabled
            }
            fn tooltip_mut(&mut self) -> &mut Option<SharedString> {
                &mut self.tooltip
            }
            fn label_mut(&mut self) -> &mut Option<SharedString> {
                &mut self.label
            }
            fn editable_mut(&mut self) -> &mut bool {
                &mut self.editable
            }
        }
    };
}

text_props!(TextFieldProps);
text_props!(TextAreaProps);
text_props!(ComboBoxProps);

fn respond_text(text: &str, enabled: bool, editable: bool, action: &SemanticAction) -> Option<Response> {
    let next = match action {
        SemanticAction::SetValue(v) => v.clone(),
        SemanticAction::Type(t) => format!("{text}{t}"),
        _ => return None,
    };
    if let Some(refused) = guard(enabled) {
        return Some(refused);
    }
    if !editable {
        return Some(super::not_taken("the field is read-only"));
    }
    Some(Ok(Box::new(TextChanged::new(next))))
}

fn submit_text(text: &FieldText, enabled: bool, draft: DraftId) -> Option<Box<dyn Any>> {
    Some(match enabled {
        true => Box::new(TextSubmitted {
            text: text.to_string().into(),
            draft,
            edit: text.seen(),
            write: text.writes(),
            pasted: Vec::new(),
        }),
        false => Box::new(NotSubmitted { why: Unsent::Disabled }),
    })
}

impl WidgetSemantics for TextFieldProps {
    fn semantics(&self) -> Semantics {
        let role = if self.field == FieldStyle::Search { Role::SearchBox } else { Role::TextField };
        let name = self.label.clone().or_else(|| self.tooltip.clone()).unwrap_or_default();
        let mut s = Semantics::new(role, name.to_string())
            .placeholder(self.placeholder.as_ref().map(|p| p.to_string()))
            .enabled(self.enabled);
        if self.field != FieldStyle::Secure {
            s = s.value(self.text.to_string());
        }
        s
    }

    fn respond(&self, action: &SemanticAction) -> Option<Response> {
        respond_text(&self.text, self.enabled, self.editable, action)
    }

    fn submit(&self) -> Option<Box<dyn Any>> {
        submit_text(&self.text, self.enabled, DraftId::default())
    }
}

impl WidgetSemantics for TextAreaProps {
    fn semantics(&self) -> Semantics {
        let name = self.label.clone().or_else(|| self.tooltip.clone()).unwrap_or_default();
        Semantics::new(Role::TextArea, name.to_string())
            .value(self.text.to_string())
            .placeholder(self.placeholder.as_ref().map(|p| p.to_string()))
            .enabled(self.enabled)
    }

    fn respond(&self, action: &SemanticAction) -> Option<Response> {
        respond_text(&self.text, self.enabled, self.editable, action)
    }

    fn submit(&self) -> Option<Box<dyn Any>> {
        submit_text(&self.text, self.enabled, self.draft)
    }
}

impl WidgetSemantics for ComboBoxProps {
    fn semantics(&self) -> Semantics {
        let name = self.label.clone().or_else(|| self.tooltip.clone()).unwrap_or_default();
        Semantics::new(Role::ComboBox, name.to_string())
            .value(self.text.to_string())
            .placeholder(self.placeholder.as_ref().map(|p| p.to_string()))
            .enabled(self.enabled)
    }

    fn respond(&self, action: &SemanticAction) -> Option<Response> {
        respond_text(&self.text, self.enabled, self.editable, action)
    }

    fn submit(&self) -> Option<Box<dyn Any>> {
        submit_text(&self.text, self.enabled, DraftId::default())
    }
}

type Handler<E> = Rc<dyn Fn(&E, &mut Window, &mut App)>;

/// The builder every text widget shares. Use the aliases: [`TextField`], [`TextArea`].
pub struct TextInput<P: TextProps> {
    element: NativeElement<P>,
    bound: Option<Entity<TextFieldState>>,
    on_change: Option<Handler<TextChanged>>,
    on_submit: Option<Handler<TextSubmitted>>,
    on_not_submitted: Option<Handler<NotSubmitted>>,
    on_icon: Option<Handler<FieldIconClicked>>,
}

pub type TextField = TextInput<TextFieldProps>;
pub type TextArea = TextInput<TextAreaProps>;
pub type ComboBox = TextInput<ComboBoxProps>;

fn field(id: impl Into<SharedString>, style: FieldStyle) -> TextField {
    let props = TextFieldProps {
        text: SharedString::default().into(),
        placeholder: None,
        field: style,
        leading: None,
        trailing: None,
        editable: true,
        large: false,
        select_on_focus: None,
        label: None,
        enabled: true,
        tooltip: None,
        style: StyleRefinement::default(),
    };
    TextInput::new(NativeElement::described::<TextFieldKind>(Key::Id(id.into()), props).focusable())
}

/// A single-line text field.
pub fn text_field(id: impl Into<SharedString>) -> TextField {
    field(id, FieldStyle::Plain)
}

/// A password field: characters hidden, value never exposed to automation reads.
pub fn secure_field(id: impl Into<SharedString>) -> TextField {
    field(id, FieldStyle::Secure)
}

/// The platform's search field, bound to `state`.
pub fn search_field(id: impl Into<SharedString>, state: &Entity<TextFieldState>) -> TextField {
    field(id, FieldStyle::Search).bind(state)
}

/// Multi-line text, scrolling inside its frame.
pub fn text_area(id: impl Into<SharedString>) -> TextArea {
    let props = TextAreaProps {
        text: SharedString::default().into(),
        placeholder: None,
        editable: true,
        min_lines: 3,
        max_lines: None,
        submit_on_return: false,
        accepts_media: false,
        takes_files: false,
        draft: DraftId::default(),
        emoji_picker: 0,
        trailing_room: 0.,
        styles: None,
        max_measure: None,
        borderless: false,
        label: None,
        enabled: true,
        tooltip: None,
        style: StyleRefinement::default(),
    };
    TextInput::new(NativeElement::described::<TextAreaKind>(Key::Id(id.into()), props).focusable().takes_return())
}

/// A text field with suggestions.
pub fn combo_box(id: impl Into<SharedString>, options: impl IntoIterator<Item = impl Into<SharedString>>) -> ComboBox {
    let props = ComboBoxProps {
        text: SharedString::default().into(),
        options: options.into_iter().map(Into::into).collect(),
        placeholder: None,
        editable: true,
        completes: true,
        label: None,
        enabled: true,
        tooltip: None,
        style: StyleRefinement::default(),
    };
    TextInput::new(NativeElement::described::<ComboBoxKind>(Key::Id(id.into()), props).focusable())
}

impl<P: TextProps> TextInput<P> {
    fn new(element: NativeElement<P>) -> Self {
        Self { element, bound: None, on_change: None, on_submit: None, on_not_submitted: None, on_icon: None }
    }

    /// The controlled text: a string, or a [`FieldText`] in an app that answers an edit later or refuses it.
    pub fn text(mut self, text: impl Into<FieldText>) -> Self {
        *self.element.props_mut().text_mut() = text.into().rendered();
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        *self.element.props_mut().placeholder_mut() = Some(placeholder.into());
        self
    }

    /// Names the field for accessibility when no visible label does.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        *self.element.props_mut().label_mut() = Some(label.into());
        self
    }

    /// Selectable but not editable.
    pub fn read_only(mut self, read_only: bool) -> Self {
        *self.element.props_mut().editable_mut() = !read_only;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        *self.element.props_mut().enabled_mut() = !disabled;
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        *self.element.props_mut().tooltip_mut() = Some(tooltip.into());
        self
    }

    /// Text and placeholder come from `state`, and edits go back into it.
    pub fn bind(mut self, state: &Entity<TextFieldState>) -> Self {
        self.bound = Some(state.clone());
        self
    }

    pub fn on_change(mut self, f: impl Fn(&TextChanged, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(f));
        self
    }

    pub fn on_submit(mut self, f: impl Fn(&TextSubmitted, &mut Window, &mut App) + 'static) -> Self {
        self.on_submit = Some(Rc::new(f));
        self
    }

    /// A submit does not happen, and why. A field that is taken away still says so.
    pub fn on_not_submitted(mut self, f: impl Fn(&NotSubmitted, &mut Window, &mut App) + 'static) -> Self {
        self.on_not_submitted = Some(Rc::new(f));
        self
    }

    pub fn props(&self) -> &P {
        self.element.props()
    }

    fn finish(self, state: Option<Entity<TextFieldState>>) -> AnyElement {
        let Self { mut element, on_change, on_submit, on_not_submitted, on_icon, .. } = self;
        let style = element.style().clone();
        *element.props_mut().style_mut() = style;
        let changed_state = state.clone();
        element = element.on(move |e: &TextChanged, window, cx| {
            heard(e.number);
            if let Some(state) = &changed_state {
                state.update(cx, |s, cx| s.record(Some(e), TextEvent::Edited, cx));
            }
            if let Some(f) = &on_change {
                f(e, window, cx);
            }
        });
        element = element.on_last(move |e: &TextSubmitted, window, cx| {
            if let Some(state) = &state {
                state.update(cx, |s, cx| s.record(None, TextEvent::Submitted, cx));
            }
            if let Some(f) = &on_submit {
                f(e, window, cx);
            }
        });
        if let Some(f) = on_not_submitted {
            element = element.on_last(move |e: &NotSubmitted, window, cx| f(e, window, cx));
        }
        if let Some(f) = on_icon {
            element = element.on(move |e: &FieldIconClicked, window, cx| f(e, window, cx));
        }
        element.into_any_element()
    }
}

impl TextField {
    pub fn secure(mut self) -> Self {
        self.element.props_mut().field = FieldStyle::Secure;
        self
    }

    pub fn search(mut self) -> Self {
        self.element.props_mut().field = FieldStyle::Search;
        self
    }

    /// The platform's largest field size: extra large (36 pt) on macOS 26, large before it.
    pub fn large(mut self) -> Self {
        self.element.props_mut().large = true;
        self
    }

    /// An icon at the field's leading edge; clicks fire [`FieldIconClicked`].
    pub fn leading_icon(mut self, icon: Icon, label: impl Into<SharedString>) -> Self {
        self.element.props_mut().leading = Some(FieldIcon { icon, label: label.into() });
        self
    }

    /// An icon at the field's trailing edge (a reveal or clear button).
    pub fn trailing_icon(mut self, icon: Icon, label: impl Into<SharedString>) -> Self {
        self.element.props_mut().trailing = Some(FieldIcon { icon, label: label.into() });
        self
    }

    pub fn on_icon_click(mut self, f: impl Fn(&FieldIconClicked, &mut Window, &mut App) + 'static) -> Self {
        self.on_icon = Some(Rc::new(f));
        self
    }

    /// Selects the characters in `range` (counted in chars) each time the field takes focus,
    /// as Finder selects a name without its extension. Focus it with `window.focus_id(cx, id)`.
    pub fn select_on_focus(mut self, range: std::ops::Range<usize>) -> Self {
        self.element.props_mut().select_on_focus = Some(range);
        self
    }

    /// Return, or focus leaving the field, with its text: where an inline rename commits.
    pub fn on_end_editing(mut self, f: impl Fn(&TextEditingEnded, &mut Window, &mut App) + 'static) -> Self {
        self.element = self.element.on(f);
        self
    }

    /// Escape: the edit is abandoned, and editing ends without [`TextEditingEnded`].
    pub fn on_cancel(mut self, f: impl Fn(&TextCancelled, &mut Window, &mut App) + 'static) -> Self {
        self.element = self.element.on(f);
        self
    }
}

impl TextArea {
    pub fn min_lines(mut self, lines: u16) -> Self {
        self.element.props_mut().min_lines = lines;
        self
    }

    /// Grows with its text up to `lines`, then scrolls.
    pub fn max_lines(mut self, lines: u16) -> Self {
        self.element.props_mut().max_lines = Some(lines);
        self
    }

    /// Return submits ([`TextInput::on_submit`]); Shift-Return inserts a line break. A send button
    /// submits the same way with `window.submit_id(cx, id)`.
    pub fn submit_on_return(mut self) -> Self {
        self.element.props_mut().submit_on_return = true;
        self
    }

    /// Takes pasted and dropped images, and dropped files, as events instead of text. Pasted files
    /// are for [`TextArea::on_paste_files`].
    pub fn accepts_media(mut self) -> Self {
        self.element.props_mut().accepts_media = true;
        self
    }

    /// Keeps `points` clear at the trailing edge, inside the outline, for a button the app lays
    /// over the field there; the text wraps before it.
    pub fn trailing_room(mut self, points: f32) -> Self {
        self.element.props_mut().trailing_room = points.max(0.);
        self
    }

    /// Opens the emoji picker at the caret whenever `request` changes (the platform's, or nd's
    /// own where it has none); pass a counter the app bumps. The chosen emoji goes in at the caret.
    pub fn emoji_picker(mut self, request: u64) -> Self {
        self.element.props_mut().emoji_picker = request;
        self
    }

    /// Styles the text as it changes: `styler` gets one paragraph at a time with the state the
    /// paragraph before it handed on, so an edit restyles only the paragraphs it touched (and
    /// the ones after, while that state changes). Styling never moves the caret, the selection
    /// or the scroll position, and never adds an undo step. A styler's
    /// [`edit`](TextStyler::edit) may also take Return, Tab, Shift-Tab and Command-B/I.
    pub fn styles(mut self, styler: impl TextStyler) -> Self {
        self.element.props_mut().styles = Some(Styler::new(styler));
        self.element.dispatch_props().take_tab();
        self
    }

    /// Keeps the text at most `points` wide, centred in the area, the room either side a
    /// margin: a document column that stays readable in a wide window.
    pub fn max_measure(mut self, points: f32) -> Self {
        self.element.props_mut().max_measure = Some(points.max(1.));
        self
    }

    /// Drops the field chrome (bezel, outline, focus ring and fill) for an area that is the
    /// page itself, a document editor filling its window. The text keeps its place and sits on
    /// whatever is behind the area.
    pub fn borderless(mut self) -> Self {
        self.element.props_mut().borderless = true;
        self
    }

    pub fn on_images(mut self, f: impl Fn(&ImagesPasted, &mut Window, &mut App) + 'static) -> Self {
        self.element = self.element.on(move |e: &ImagesPasted, window, cx| {
            heard(e.number);
            f(e, window, cx);
        });
        self
    }

    /// Says which draft the text belongs to, for an area whose message has more than its text. A submit that
    /// waits for a paste is for the draft it was made in: with another one here it does not happen.
    pub fn draft(mut self, draft: DraftId) -> Self {
        self.element.props_mut().draft = draft;
        self
    }

    pub fn on_files(mut self, f: impl Fn(&FilesDropped, &mut Window, &mut App) + 'static) -> Self {
        self.element = self.element.on(f);
        self
    }

    /// Takes pasted files as an event, and none of their names as text. Input that comes while the
    /// clipboard's owner still has to answer waits for it, Return included, so a message is
    /// submitted after its files have arrived. If they cannot be read, the event says so, and a
    /// submit that waited does not happen: the text stays for the user to send again. Nor does it when
    /// the app replaces the text or the [`draft`](Self::draft), disables the field or takes it away before the
    /// files are there. [`on_not_submitted`](TextInput::on_not_submitted) says which.
    ///
    /// A field that is gone by then takes nothing. Give the field of each conversation an id of its
    /// own, or files pasted in one can arrive in the next.
    pub fn on_paste_files(mut self, f: impl Fn(&FilesPasted, &mut Window, &mut App) + 'static) -> Self {
        self.element.props_mut().takes_files = true;
        self.element = self.element.on(move |e: &FilesPasted, window, cx| {
            heard(e.number);
            f(e, window, cx);
        });
        self
    }
}

impl ComboBox {
    pub fn completes(mut self, completes: bool) -> Self {
        self.element.props_mut().completes = completes;
        self
    }

    /// The user picked a suggestion; its text arrives as a [`TextChanged`] too.
    pub fn on_select(mut self, f: impl Fn(&super::SelectChanged, &mut Window, &mut App) + 'static) -> Self {
        self.element = self.element.on(f);
        self
    }
}

impl<P: TextProps> Styled for TextInput<P> {
    fn style(&mut self) -> &mut StyleRefinement {
        self.element.style()
    }
}

impl<P: TextProps> FluentBuilder for TextInput<P> {}

impl<P: TextProps> InteractiveElement for TextInput<P> {
    fn dispatch_props(&mut self) -> &mut DispatchProps {
        self.element.dispatch_props()
    }
}

impl<P: TextProps> IntoElement for TextInput<P> {
    fn into_any_element(mut self) -> AnyElement {
        match self.bound.take() {
            None => self.finish(None),
            // The state is read while the tree reconciles, so the field shows its latest text.
            Some(state) => deferred(move |_window, cx| {
                if let Some(view) = cx.rendering_view()
                    && !state.read(cx).viewers.contains(&view)
                {
                    state.update(cx, |s, _| s.viewers.push(view));
                }
                let s = state.read(cx);
                let (text, placeholder) = (s.text.clone(), s.placeholder.clone());
                let props = self.element.props_mut();
                *props.text_mut() = text;
                if props.placeholder_mut().is_none() {
                    *props.placeholder_mut() = placeholder;
                }
                self.finish(Some(state))
            }),
        }
    }
}
