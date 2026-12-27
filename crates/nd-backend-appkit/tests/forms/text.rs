//! Text fields, text area and combo box: AppKit classes, props, native edits through the field
//! editor, echo, reentrancy, IME composition, automation and the semantic tree.

use std::collections::VecDeque;

use nd_backend_appkit::objc2::rc::Retained;
use nd_backend_appkit::objc2::runtime::{AnyClass, AnyObject};
use nd_backend_appkit::objc2::{msg_send, sel};
use nd_backend_appkit::objc2_app_kit::{
    NSAccessibility, NSBorderType, NSButton, NSComboBox, NSControlSize, NSFocusRingType, NSFont, NSScrollView,
    NSSearchField, NSSecureTextField, NSText, NSTextField, NSTextFieldBezelStyle, NSTextView, NSView,
};
use nd_backend_appkit::objc2_foundation::{NSRange, NSSize, NSString};
use nd_components::forms::{
    FieldText, IconEdge, SelectChanged, TextChanged, TextEvent, TextFieldState, TextSubmitted, combo_box, search_field,
    secure_field, text_area, text_field,
};
use nd_components::{Icon, markdown_editor};
use nd_ui::prelude::*;
use nd_ui::semantics::SemanticAction;
use nd_ui::{Role, WindowId};

use super::{Checks, Rig};

struct Texts {
    name: SharedString,
    name_changes: Vec<String>,
    submits: Vec<String>,
    upper: SharedString,
    upper_changes: u32,
    late: FieldText,
    /// The edits of `late` the app has not answered.
    owed: VecDeque<TextChanged>,
    /// The last submit of `late`.
    sent: Option<TextSubmitted>,
    digits: FieldText,
    pass: SharedString,
    icons: Vec<IconEdge>,
    off: bool,
    notes: SharedString,
    notes_changes: u32,
    fruit: SharedString,
    fruit_picks: Vec<usize>,
    fruit_changes: Vec<String>,
    bound: Entity<TextFieldState>,
    query: Entity<TextFieldState>,
    md: Entity<TextFieldState>,
    searches: Vec<String>,
}

impl Render for Texts {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .gap_2()
            .p(px(12.))
            .child(
                text_field("name")
                    .text(self.name.clone())
                    .placeholder("Name")
                    .label("Full name")
                    .on_change(cx.listener(|this, e: &TextChanged, _, cx| {
                        this.name = e.text.clone();
                        this.name_changes.push(e.text.to_string());
                        cx.notify();
                    }))
                    .on_submit(cx.listener(|this, e: &TextSubmitted, _, _| this.submits.push(e.text.to_string()))),
            )
            .child(text_field("upper").text(self.upper.clone()).on_change(cx.listener(
                |this, e: &TextChanged, _, cx| {
                    this.upper = e.text.to_uppercase().into();
                    this.upper_changes += 1;
                    cx.notify();
                },
            )))
            .child(
                text_field("late")
                    .text(self.late.clone())
                    .on_change(cx.listener(|this, e: &TextChanged, _, _| this.owed.push_back(e.clone())))
                    .on_submit(cx.listener(|this, e: &TextSubmitted, _, _| this.sent = Some(e.clone()))),
            )
            .child(text_field("digits").text(self.digits.clone()).on_change(cx.listener(
                |this, e: &TextChanged, _, cx| {
                    match e.text.chars().all(|c| c.is_ascii_digit()) {
                        true => this.digits.apply(e),
                        false => this.digits.refuse(e),
                    }
                    cx.notify();
                },
            )))
            .child(
                secure_field("pass")
                    .text(self.pass.clone())
                    .placeholder("Password")
                    .trailing_icon(Icon::Eye, "Show password")
                    .on_change(cx.listener(|this, e: &TextChanged, _, cx| {
                        this.pass = e.text.clone();
                        cx.notify();
                    }))
                    .on_icon_click(
                        cx.listener(|this, e: &nd_components::forms::FieldIconClicked, _, _| this.icons.push(e.edge)),
                    ),
            )
            .child(text_field("off").placeholder("Off").disabled(self.off))
            .child(text_field("bound").bind(&self.bound))
            .child(search_field("search", &self.query).large().on_submit(cx.listener(
                |this, e: &TextSubmitted, window, cx| {
                    this.searches.push(e.text.to_string());
                    this.bound.update(cx, |s, cx| s.set_text("from app", window, cx));
                },
            )))
            .child(text_area("notes").text(self.notes.clone()).placeholder("Notes").min_lines(4).on_change(
                cx.listener(|this, e: &TextChanged, _, cx| {
                    this.notes = e.text.clone();
                    this.notes_changes += 1;
                    cx.notify();
                }),
            ))
            .child(text_area("page").borderless().text_size(px(19.)).min_lines(2))
            .child(markdown_editor("md", &self.md).min_lines(4))
            .child(
                combo_box("fruit", ["Apple", "Banana", "Cherry"])
                    .text(self.fruit.clone())
                    .placeholder("Fruit")
                    .on_change(cx.listener(|this, e: &TextChanged, _, cx| {
                        this.fruit = e.text.clone();
                        this.fruit_changes.push(e.text.to_string());
                        cx.notify();
                    }))
                    .on_select(cx.listener(|this, e: &SelectChanged, _, _| this.fruit_picks.push(e.index))),
            )
    }
}

fn class(view: &NSView) -> String {
    view.class().name().to_string_lossy().into_owned()
}

fn field(rig: &Rig, w: WindowId, id: &str) -> Retained<NSTextField> {
    rig.view(w, id).downcast::<NSTextField>().unwrap_or_else(|_| panic!("{id} is not a text field"))
}

fn editor_of(window: &NSView, field: &NSTextField) -> Retained<NSText> {
    let w = window.window().expect("in a window");
    w.makeFirstResponder(Some(field));
    field.currentEditor().expect("field editor")
}

fn insert(editor: &AnyObject, text: &str) {
    let ns = NSString::from_str(text);
    let _: () = unsafe { msg_send![editor, insertText: &*ns] };
}

pub fn run(rig: &Rig, c: &mut Checks) {
    let w = rig.open("Text", |cx| {
        let bound = cx.new(|_| TextFieldState::default());
        let query = cx.new(|_| TextFieldState::default());
        let md = cx.new(|_| TextFieldState::default().with_text("intro\n- [ ] one\n- [x] two\n# Three"));
        Texts {
            name: SharedString::default(),
            name_changes: Vec::new(),
            submits: Vec::new(),
            upper: SharedString::default(),
            upper_changes: 0,
            late: "".into(),
            owed: Default::default(),
            sent: None,
            digits: "".into(),
            pass: SharedString::default(),
            icons: Vec::new(),
            off: true,
            notes: SharedString::default(),
            notes_changes: 0,
            fruit: SharedString::default(),
            fruit_picks: Vec::new(),
            fruit_changes: Vec::new(),
            bound,
            query,
            md,
            searches: Vec::new(),
        }
    });
    rig.pump();
    let id = w.id();

    // Classes.
    let name = field(rig, id, "name");
    c.check(class(&name) == "NSTextField", "text_field mounts as NSTextField");
    let pass = field(rig, id, "pass");
    c.check(pass.downcast_ref::<NSSecureTextField>().is_some(), "secure_field mounts as NSSecureTextField");
    c.check(rig.view(id, "search").downcast::<NSSearchField>().is_ok(), "search_field mounts as NSSearchField");
    let combo = rig.view(id, "fruit").downcast::<NSComboBox>().expect("combo");
    c.check(class(&combo) == "NSComboBox", "combo_box mounts as NSComboBox");
    let scroll = rig.view(id, "notes").downcast::<NSScrollView>().expect("text_area is a scroll view");
    let notes = scroll.documentView().and_then(|v| v.downcast::<NSTextView>().ok()).expect("text view");
    // nd's NSTextView subclass, which reads pasted and dropped media when asked to.
    let area_class = class(&notes);
    c.check(
        area_class.contains("NdAreaView"),
        &format!("text_area mounts as an NSTextView in NSScrollView ({area_class})"),
    );
    // The area wears a text field's rounded bezel and the scroll view owns the focus ring, so it
    // matches the fields beside it instead of the square scroll view bezel.
    let bezel = scroll.subviews().iter().find_map(|v| v.downcast::<NSTextField>().ok());
    c.check(
        scroll.borderType() == NSBorderType::NoBorder
            && bezel.is_some_and(|b| b.isBezeled() && b.bezelStyle() == NSTextFieldBezelStyle::RoundedBezel),
        "text_area draws a rounded text field bezel",
    );
    c.check(scroll.focusRingType() == NSFocusRingType::Exterior, "text_area's focus ring goes round its bezel");
    let notes_size = notes.font().map_or(0., |f| f.pointSize());
    c.check(notes_size == NSFont::systemFontSize(), &format!("text_area starts at the system size ({notes_size})"));

    // Borderless: no bezel, border, fill or focus ring; the app's text size reaches the font.
    let page_scroll = rig.view(id, "page").downcast::<NSScrollView>().expect("borderless text_area is a scroll view");
    let page = page_scroll.documentView().and_then(|v| v.downcast::<NSTextView>().ok()).expect("text view");
    c.check(
        page_scroll.borderType() == NSBorderType::NoBorder
            && !page_scroll.subviews().iter().any(|v| v.downcast::<NSTextField>().is_ok()),
        "borderless text_area has no bezel or border",
    );
    c.check(
        !page_scroll.drawsBackground() && !page_scroll.contentView().drawsBackground() && !page.drawsBackground(),
        "borderless text_area draws no fill",
    );
    c.check(page_scroll.focusRingType() == NSFocusRingType::None, "borderless text_area has no focus ring");
    let page_size = page.font().map_or(0., |f| f.pointSize());
    c.check(page_size == 19., &format!(".text_size() reaches the text area's font ({page_size})"));

    // Live preview: outside the caret's paragraph the syntax takes no room. Each task line
    // opens on its box, so both texts start one mark in; a hidden `# ` leaves the heading at
    // the line's start.
    let md_scroll =
        rig.view(id, "md").downcast::<NSScrollView>().unwrap_or_else(|_| panic!("markdown editor is a scroll view"));
    let md =
        md_scroll.documentView().and_then(|v| v.downcast::<NSTextView>().ok()).unwrap_or_else(|| panic!("text view"));
    let x_of = |needle: &str| {
        let source = md.string().to_string();
        let index = source.find(needle).map_or(0, |i| source[..i].encode_utf16().count());
        let layout = unsafe { md.layoutManager() }.unwrap_or_else(|| panic!("layout manager"));
        let glyph = layout.glyphIndexForCharacterAtIndex(index);
        let line = unsafe { layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, std::ptr::null_mut()) };
        line.origin.x + layout.locationForGlyphAtIndex(glyph).x
    };
    let em = md.font().map_or(0., |f| f.pointSize());
    let start = x_of("intro");
    let (one, two, three) = (x_of("one") - start, x_of("two") - start, x_of("Three") - start);
    c.check(
        (one - two).abs() < 0.5 && (one - f64::from(nd_ui::MARK_WIDTH) * em).abs() < 1.,
        &format!("concealed task lines start on their box ({one}, {two}, em {em})"),
    );
    c.check(three.abs() < 0.5, &format!("a concealed heading starts at the line's start ({three})"));

    // Props.
    c.check(name.placeholderString().is_some_and(|p| p.to_string() == "Name"), "placeholder reaches NSTextField");
    c.check(name.accessibilityLabel().is_some_and(|l| l.to_string() == "Full name"), "label reaches accessibility");
    c.check(!field(rig, id, "off").isEnabled(), "disabled field is not enabled");
    rig.update(&w, |v, cx| {
        v.off = false;
        cx.notify();
    });
    rig.pump();
    c.check(field(rig, id, "off").isEnabled(), "enabling the field reaches it");
    let combo_items = combo.numberOfItems();
    c.check(combo_items == 3, &format!("combo box has its 3 options ({combo_items})"));

    // Trailing icon: a borderless button inside the secure field, text kept clear of it.
    let icon = pass.subviews().iter().find_map(|v| v.downcast::<NSButton>().ok());
    c.check(icon.as_ref().is_some_and(|b| !b.isBordered()), "secure field holds a borderless icon button");
    if let Some(icon) = &icon {
        let pass_width = pass.bounds().size.width;
        let text_rect = pass.cell().map(|cell| cell.drawingRectForBounds(pass.bounds()));
        let clear =
            text_rect.is_some_and(|r| r.origin.x + r.size.width <= icon.frame().origin.x + 0.5 && pass_width > 0.);
        c.check(clear, "secure field's text rect stops before its icon");
        // A host that resizes the field after mount (a SwiftUI form row) keeps the icon centred.
        let mounted = pass.frame().size;
        for size in [NSSize::new(mounted.width + 80., mounted.height + 14.), mounted] {
            pass.setFrameSize(size);
            pass.layoutSubtreeIfNeeded();
            let (b, f) = (pass.bounds(), icon.frame());
            let off = (f.origin.y + f.size.height / 2.) - (b.origin.y + b.size.height / 2.);
            let edge = b.size.width - (f.origin.x + f.size.width);
            c.check(
                off.abs() <= 0.5 && edge > 0. && edge < b.size.width / 4.,
                &format!("icon stays centred and trailing at {}x{} (off {off}, edge {edge})", size.width, size.height),
            );
        }
        let _ = unsafe { icon.sendAction_to(icon.action(), icon.target().as_deref()) };
        rig.pump();
        c.check(rig.read(&w, |v| v.icons == [IconEdge::Trailing]), "icon click arrives as FieldIconClicked");
        let editor = editor_of(&w.window.contentView().expect("content"), &pass);
        insert(&editor, "pw");
        rig.pump();
        let editor_frame = editor.frame();
        c.check(
            editor_frame.origin.x + editor_frame.size.width <= icon.frame().origin.x + 0.5,
            "field editor sits clear of the icon",
        );
        c.check(rig.read(&w, |v| v.pass == "pw"), "secure edit arrives as TextChanged");
    }
    c.check(rig.node(id, "pass").is_some_and(|n| n.value.is_none()), "secure field exposes no value");

    // Native edit through the field editor, then echo.
    let content = w.window.contentView().expect("content");
    let editor = editor_of(&content, &name);
    insert(&editor, "Ada");
    editor.setSelectedRange(NSRange::new(1, 0));
    rig.pump();
    rig.pump();
    c.check(rig.read(&w, |v| v.name == "Ada"), "typing arrives as TextChanged");
    c.check(rig.read(&w, |v| v.name_changes.len() == 1), "one TextChanged per edit");
    let sel = editor.selectedRange();
    c.check(sel.location == 1 && sel.length == 0, "feeding the text back leaves the caret alone (no set)");

    // Return submits.
    let _: () = unsafe { msg_send![&*editor, doCommandBySelector: sel!(insertNewline:)] };
    rig.pump();
    c.check(rig.read(&w, |v| v.submits == ["Ada"]), "Return arrives as TextSubmitted");

    // Reentrancy: the handler rewrites the text it was told about.
    let upper = field(rig, id, "upper");
    let editor = editor_of(&content, &upper);
    insert(&editor, "abc");
    rig.pump();
    rig.pump();
    c.check(rig.read(&w, |v| v.upper == "ABC" && v.upper_changes == 1), "handler rewrite emits once");
    c.check(upper.stringValue().to_string() == "ABC", "handler rewrite reaches the field");

    // An app that answers an edit when the user has typed on, and one that leaves its text as it was.
    let late = field(rig, id, "late");
    let editor = editor_of(&content, &late);
    let app = |change: &dyn Fn(&mut Texts)| {
        rig.update(&w, |v, cx| {
            change(v);
            cx.notify();
        });
        rig.pump();
        rig.pump();
    };
    let hears = |count: usize| {
        app(&|v| {
            for edit in v.owed.drain(..count.min(v.owed.len())) {
                v.late.apply(&edit);
            }
        });
    };
    let shown = || late.stringValue().to_string();
    for (typed, answers, text) in [("a", 0, "a"), ("b", 0, "ab"), ("c", 1, "abc"), ("d", 2, "abcd")] {
        insert(&editor, typed);
        rig.pump();
        hears(answers);
        c.check(shown() == text, &format!("typed {typed}, answered {answers}: {}", shown()));
    }
    hears(usize::MAX);
    let sends = || {
        rig.app.borrow_mut().submit_id(id, "late");
        rig.pump();
    };
    let takes = |text: &str| {
        app(&|v| {
            let sent = v.sent.take().expect("the submit");
            assert_eq!(v.late.submit(&sent).as_deref(), Ok(text));
        });
    };
    sends();
    insert(&editor, "yo");
    rig.pump();
    takes("abcd");
    c.check(shown() == "yo", &format!("sent late, what was typed since stays ({})", shown()));
    c.check(rig.read(&w, |v| v.owed.back().is_some_and(|e| e.text == "yo")), "and the app hears it");
    hears(usize::MAX);
    c.check(rig.read(&w, |v| v.late == "yo") && shown() == "yo", "and both end with it");

    // It takes what was sent once text was typed on both sides, and the caret stays where it was.
    sends();
    insert(&editor, "x");
    editor.setSelectedRange(NSRange::new(0, 0));
    insert(&editor, "y\u{1f600}");
    rig.pump();
    takes("yo");
    c.check(shown() == "y\u{1f600}x", &format!("typed on both sides of a text that went ({})", shown()));
    let caret = editor.selectedRange();
    c.check((caret.location, caret.length) == (3, 0), &format!("the caret stays between them ({caret:?})"));
    // A text of its own replaces what it has not heard of as well.
    app(&|v| v.late.set(""));
    c.check(shown().is_empty(), &format!("emptied ({})", shown()));
    hears(usize::MAX);
    c.check(rig.read(&w, |v| v.late.is_empty()), "what was typed before that is gone");

    // It formats each edit, and gets to that once the next one is there.
    let formats = || {
        app(&|v| {
            let edit = v.owed.pop_front().expect("an edit");
            v.late.answer(&edit, edit.text.to_uppercase());
        });
    };
    insert(&editor, "a");
    insert(&editor, "b");
    rig.pump();
    formats();
    c.check(shown() == "ab", &format!("the user has typed on ({})", shown()));
    formats();
    c.check(rig.read(&w, |v| v.late == "AB") && shown() == "AB", &format!("formatted late ({})", shown()));
    app(&|v| v.late.set(""));
    hears(usize::MAX);

    // Undo does not bring back what was sent, whatever the user did before the app took it.
    let undo = |redo: bool| {
        let manager = editor.undoManager().expect("an undo manager");
        match redo {
            true if manager.canRedo() => manager.redo(),
            false if manager.canUndo() => manager.undo(),
            _ => {}
        }
        rig.pump();
    };
    type Between<'a> = &'a dyn Fn();
    let cases: [(&str, Between, &str); 5] = [
        ("nothing", &|| {}, ""),
        ("typed", &|| insert(&editor, "x"), "x"),
        (
            "deleted",
            &|| {
                // SAFETY: selecting has no requirement.
                unsafe { editor.selectAll(None) };
                insert(&editor, "");
            },
            "",
        ),
        ("undone", &|| undo(false), ""),
        (
            "undone and redone",
            &|| {
                undo(false);
                undo(true);
            },
            "",
        ),
    ];
    for (what, between, left) in cases {
        insert(&editor, "ab");
        rig.pump();
        sends();
        between();
        rig.pump();
        hears(1);
        takes("ab");
        c.check(shown() == left, &format!("{what} behind a message ({})", shown()));
        for redo in [false, false, true, true, false] {
            undo(redo);
            c.check(
                [left, ""].contains(&shown().as_str()),
                &format!("{what}, then undo or redo ({redo}: {})", shown()),
            );
        }
        hears(usize::MAX);
        app(&|v| v.late.set(""));
        hears(usize::MAX);
    }

    // It is as many edits behind as one likes.
    for _ in 0..257 {
        insert(&editor, "b");
    }
    rig.pump();
    hears(1);
    insert(&editor, "x");
    rig.pump();
    hears(usize::MAX);
    c.check(shown() == "b".repeat(257) + "x", &format!("257 edits behind ({})", shown()));
    let digits = field(rig, id, "digits");
    let editor = editor_of(&content, &digits);
    for typed in ["1", "x", "2"] {
        insert(&editor, typed);
        rig.pump();
        rig.pump();
    }
    let text = digits.stringValue().to_string();
    c.check(text == "12" && rig.read(&w, |v| v.digits == "12"), &format!("a refused letter goes ({text})"));

    // Automation.
    let r = rig.perform(id, "name", SemanticAction::SetValue("Grace".into()));
    c.check(r.is_ok() && rig.read(&w, |v| v.name == "Grace"), "SetValue reaches the app");
    c.check(name.stringValue().to_string() == "Grace", "SetValue shows in the field");
    let r = rig.perform(id, "name", SemanticAction::Type("!".into()));
    c.check(r.is_ok() && rig.read(&w, |v| v.name == "Grace!"), "Type appends through the app");
    let r = rig.perform(id, "fruit", SemanticAction::Type("Kiwi".into()));
    c.check(r.is_ok() && rig.read(&w, |v| v.fruit == "Kiwi"), "Type into an unfocused combo box");

    // IME composition: an app write waits until editing ends.
    let editor = editor_of(&content, &name);
    let marked = NSString::from_str("か");
    let _: () = unsafe {
        msg_send![&*editor, setMarkedText: &*marked, selectedRange: NSRange::new(1, 0), replacementRange: NSRange::new(usize::MAX >> 1, 0)]
    };
    let composing: bool = unsafe { msg_send![&*editor, hasMarkedText] };
    rig.pump();
    rig.update(&w, |v, cx| {
        v.name = "Reset".into();
        cx.notify();
    });
    rig.pump();
    let held = editor.string().to_string();
    c.check(composing && held.contains('か'), &format!("app write waits during composition ({held})"));
    let _: () = unsafe { msg_send![&*editor, unmarkText] };
    w.window.makeFirstResponder(None);
    rig.pump();
    rig.pump();
    let landed = name.stringValue().to_string();
    c.check(landed == "Resetか", &format!("app write lands when composition ends, under what was composed ({landed})"));

    // More than one app write while it composes: the last one counts, and nothing of the composed text but
    // what was committed.
    let editor = editor_of(&content, &name);
    let anywhere = NSRange::new(usize::MAX >> 1, 0);
    for (marked, write) in [("h", "One"), ("hi", "Other")] {
        let marked = NSString::from_str(marked);
        let caret = NSRange::new(marked.length(), 0);
        let _: () =
            unsafe { msg_send![&*editor, setMarkedText: &*marked, selectedRange: caret, replacementRange: anywhere] };
        rig.pump();
        app(&|v| v.name = write.into());
    }
    let _: () = unsafe { msg_send![&*editor, insertText: &*NSString::from_str("か"), replacementRange: anywhere] };
    rig.pump();
    rig.pump();
    let landed = name.stringValue().to_string();
    c.check(landed == "Otherか", &format!("the last write lands under what was committed ({landed})"));
    c.check(rig.read(&w, |v| v.name == "Otherか"), "and the app hears it");

    // Text area.
    w.window.makeFirstResponder(Some(&notes));
    insert(&notes, "Hello");
    rig.pump();
    rig.pump();
    c.check(rig.read(&w, |v| v.notes == "Hello" && v.notes_changes == 1), "text area edit arrives as TextChanged");
    let placeholder: Option<Retained<AnyObject>> = unsafe { msg_send![&*notes, placeholderAttributedString] };
    c.check(placeholder.is_some(), "text area has a placeholder");
    let line =
        unsafe { notes.layoutManager() }.zip(notes.font()).map_or(0., |(lm, font)| lm.defaultLineHeightForFont(&font));
    let height = scroll.frame().size.height;
    c.check(line > 0. && height >= 4. * line, &format!("min_lines sizes the area ({height} for line {line})"));
    let r = rig.perform(id, "notes", SemanticAction::SetValue("Two\nlines".into()));
    c.check(r.is_ok() && rig.read(&w, |v| v.notes == "Two\nlines"), "SetValue on the text area reaches the app");

    // Combo box pick.
    combo.selectItemAtIndex(1);
    rig.pump();
    rig.pump();
    c.check(rig.read(&w, |v| v.fruit_picks == [1]), "picking an item arrives as SelectChanged");
    c.check(rig.read(&w, |v| v.fruit == "Banana"), "picking an item arrives as TextChanged");

    // Bound state and the search field; the search handler writes the bound state's text.
    let r = rig.perform(id, "bound", SemanticAction::SetValue("bound text".into()));
    let bound = rig.read(&w, |v| v.bound.clone());
    let state = |e: &Entity<TextFieldState>| {
        let app = rig.app.borrow();
        let s = e.read(&app);
        (s.text().to_string(), s.last_event())
    };
    c.check(r.is_ok() && state(&bound) == ("bound text".into(), Some(TextEvent::Edited)), "edit reaches a bound state");
    let search = rig.view(id, "search").downcast::<NSSearchField>().expect("search");
    let large =
        if AnyClass::get(c"NSGlassEffectView").is_some() { NSControlSize::ExtraLarge } else { NSControlSize::Large };
    c.check(search.controlSize() == large, "large() is the largest control size");
    c.check(search.frame().size.height >= 28., &format!("large() field is tall ({})", search.frame().size.height));
    let r = rig.perform(id, "search", SemanticAction::SetValue("query".into()));
    let query = rig.read(&w, |v| v.query.clone());
    c.check(r.is_ok() && state(&query).0 == "query", "search field edit reaches its state");
    let _ = unsafe { search.sendAction_to(search.action(), search.target().as_deref()) };
    rig.pump();
    rig.pump();
    c.check(rig.read(&w, |v| v.searches == ["query"]), "search action arrives as TextSubmitted");
    c.check(state(&query).1 == Some(TextEvent::Submitted), "search submit reaches its state");
    c.check(field(rig, id, "bound").stringValue().to_string() == "from app", "set_text reaches a bound field");

    // Semantic tree.
    let node = rig.node(id, "name").expect("name node");
    c.check(node.role == Role::TextField, "text field role");
    c.check(node.value.as_deref() == Some("Otherか"), &format!("text field value ({:?})", node.value));
    c.check(node.placeholder.as_deref() == Some("Name"), "text field placeholder");
    c.check(rig.node(id, "search").is_some_and(|n| n.role == Role::SearchBox), "search field role");
    c.check(rig.node(id, "notes").is_some_and(|n| n.role == Role::TextArea), "text area role");
    c.check(
        rig.node(id, "fruit").is_some_and(|n| n.role == Role::ComboBox && n.value.as_deref() == Some("Banana")),
        "combo box role and value",
    );

    rig.close(w);
}
