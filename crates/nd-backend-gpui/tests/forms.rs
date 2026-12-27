//! Tier 2: the drawn forms controls on the GPUI backend inside GPUI's headless app. Pointer and
//! key input go through the window's own input path (`App::synthesize`), automation through
//! `App::perform`; checks read the app's state and the events it heard. Goldens compare the
//! gallery in light and dark with `tests/goldens/<os>/forms-{light,dark}.png` (`ND_UPDATE_GOLDENS=1`
//! records them; a mismatch writes `<golden>.actual.png`).

mod common;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use nd_backend_gpui::GpuiHost;
use nd_components::Icon;
use nd_components::forms::*;
use nd_gpui::gpui::{HeadlessAppContext, WindowAppearance};
use nd_theme::{OsTheme, Preset, Scheme, ThemeRegistry};
use nd_ui::prelude::*;
use nd_ui::semantics::{ActionError, MouseButton, PointerPhase, SemanticAction, SyntheticInput};
use nd_ui::{Keystroke, NodeId, Point, SemanticNode, WindowId};

type Log = Rc<RefCell<Vec<String>>>;

struct Gallery {
    log: Log,
    animated: bool,
    /// The segmented control shows icons in place of its titles.
    icons: bool,
    /// The app took the first field out.
    gone: bool,
    /// The app empties the first field when it is submitted.
    chat: bool,
    text: SharedString,
    secure: SharedString,
    search: SharedString,
    area: SharedString,
    emoji_requests: u64,
    /// The area is a message's, which takes files and pictures.
    message: bool,
    combo: SharedString,
    nd: SharedString,
    check: bool,
    mixed: bool,
    on: bool,
    select: usize,
    seg: usize,
    radio: usize,
    slider: f32,
    stepper: f64,
    date: CivilDateTime,
    day: CivilDateTime,
    color: Hsla,
}

impl Gallery {
    fn new(log: Log) -> Self {
        Self {
            log,
            animated: false,
            icons: false,
            gone: false,
            chat: false,
            text: "".into(),
            secure: "".into(),
            search: "".into(),
            area: "First line\nSecond line".into(),
            emoji_requests: 0,
            message: false,
            combo: "".into(),
            nd: "".into(),
            check: false,
            mixed: true,
            on: false,
            select: 1,
            seg: 0,
            radio: 0,
            slider: 0.25,
            stepper: 3.,
            date: CivilDateTime::date(2026, 10, 13),
            day: CivilDateTime::date(2026, 10, 13),
            color: rgb(0x3584e4).into(),
        }
    }
}

/// A handler that logs `name:value`, applies the value and re-renders. Applying inside the
/// handler is the reentrancy case: the new prop must not make the control report again.
macro_rules! on {
    ($cx:ident, $ev:ty, $name:literal, |$this:ident, $e:ident| $value:expr $(, $apply:expr)?) => {
        $cx.listener(move |$this: &mut Gallery, $e: &$ev, _window, cx| {
            let shown = format!("{}:{}", $name, $value);
            $this.log.borrow_mut().push(shown);
            $($apply;)?
            cx.notify();
        })
    };
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = || h_flex().gap(px(12.)).items_center();
        v_flex()
            .size_full()
            .p(px(16.))
            .gap(px(12.))
            .child(
                row()
                    .access_key("N")
                    .when(!self.gone, |row| {
                        row.child(
                            text_field("text")
                                .text(self.text.clone())
                                .placeholder("Name")
                                .w(px(180.))
                                .on_change(on!(cx, TextChanged, "text", |this, e| e.text, this.text = e.text.clone()))
                                .on_submit(on!(
                                    cx,
                                    TextSubmitted,
                                    "submit",
                                    |this, e| e.text,
                                    if this.chat {
                                        this.text = "".into();
                                    }
                                )),
                        )
                    })
                    .child(
                        secure_field("secure")
                            .text(self.secure.clone())
                            .placeholder("Password")
                            .w(px(150.))
                            .on_change(on!(cx, TextChanged, "secure", |this, e| e.text, this.secure = e.text.clone())),
                    )
                    .child(
                        text_field("search")
                            .search()
                            .text(self.search.clone())
                            .placeholder("Search")
                            .w(px(150.))
                            .on_change(on!(cx, TextChanged, "search", |this, e| e.text, this.search = e.text.clone())),
                    ),
            )
            .child(
                row()
                    .child(
                        text_area("area")
                            .emoji_picker(self.emoji_requests)
                            .when(self.message, |area| {
                                area.submit_on_return()
                                    .accepts_media()
                                    .on_images(on!(cx, ImagesPasted, "pictures", |this, e| e.images.len()))
                                    .on_paste_files(on!(cx, FilesPasted, "files", |this, e| format!("{:?}", e.files)))
                                    .on_submit(on!(cx, TextSubmitted, "sent", |this, e| e.text, this.area = "".into()))
                            })
                            .text(self.area.clone())
                            .min_lines(3)
                            .w(px(220.))
                            .on_change(on!(cx, TextChanged, "area", |this, e| e.text, this.area = e.text.clone())),
                    )
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .child(
                                combo_box("combo", ["Apple", "Banana", "Cherry"])
                                    .text(self.combo.clone())
                                    .placeholder("Fruit")
                                    .w(px(170.))
                                    .on_change(on!(
                                        cx,
                                        TextChanged,
                                        "combo",
                                        |this, e| e.text,
                                        this.combo = e.text.clone()
                                    ))
                                    .on_select(on!(cx, SelectChanged, "pick", |this, e| e.index)),
                            )
                            .child(
                                text_field("nd")
                                    .text(self.nd.clone())
                                    .placeholder("nd focus")
                                    .focusable()
                                    .w(px(170.))
                                    .on_change(on!(cx, TextChanged, "nd", |this, e| e.text, this.nd = e.text.clone())),
                            ),
                    ),
            )
            .child(
                row()
                    .access_key("C")
                    .child(checkbox("check", "Check").checked(self.check).on_toggle(on!(
                        cx,
                        Toggled,
                        "check",
                        |this, e| e.checked,
                        this.check = e.checked
                    )))
                    .child(checkbox("mixed", "Mixed").checked(false).mixed(self.mixed).on_toggle(on!(
                        cx,
                        Toggled,
                        "mixed",
                        |this, e| e.checked,
                        this.mixed = false
                    )))
                    .child(
                        checkbox("off", "Disabled")
                            .disabled(true)
                            .on_toggle(on!(cx, Toggled, "off", |this, e| e.checked)),
                    )
                    .child(switch("switch").label("Wi-Fi").checked(self.on).on_toggle(on!(
                        cx,
                        Toggled,
                        "switch",
                        |this, e| e.checked,
                        this.on = e.checked
                    )))
                    .child(switch("switch-on").label("On").checked(true)),
            )
            .child(
                row()
                    .child(
                        select("select", ["Name", "Date", "Size"])
                            .selected(self.select)
                            .label("Sort")
                            .w(px(120.))
                            .on_change(on!(cx, SelectChanged, "select", |this, e| e.index, this.select = e.index)),
                    )
                    .child(
                        segmented("seg", ["Day", "Week", "Month"])
                            .when(self.icons, |s| s.icons([Icon::Calendar, Icon::Clock, Icon::Moon]))
                            .selected(self.seg)
                            .label("Range")
                            .on_change(on!(cx, SelectChanged, "seg", |this, e| e.index, this.seg = e.index)),
                    )
                    .child(
                        radio_group("radio", ["One", "Two"])
                            .horizontal()
                            .selected(self.radio)
                            .label("Count")
                            .on_change(on!(cx, SelectChanged, "radio", |this, e| e.index, this.radio = e.index)),
                    ),
            )
            .child(
                row()
                    .child(
                        slider("slider", self.slider)
                            .range(0.0..=1.0)
                            .step(0.25)
                            .ticks(5)
                            .label("Volume")
                            .w(px(200.))
                            .on_change(on!(cx, SliderChanged, "slider", |this, e| e.value, this.slider = e.value)),
                    )
                    .child(stepper("stepper", self.stepper).range(0.0..=5.0).label("Copies").on_change(on!(
                        cx,
                        StepperChanged,
                        "stepper",
                        |this, e| e.value,
                        this.stepper = e.value
                    )))
                    .child(stepper("stepper-field", 2.5).with_field(1).label("Scale")),
            )
            .child(
                row()
                    .child(
                        date_picker("date", self.date)
                            .label("Due")
                            .presentation(DatePickerStyle::Stepper)
                            .w(px(150.))
                            .on_change(on!(cx, DateChanged, "date", |this, e| e.value, this.date = e.value)),
                    )
                    .child(color_well("color", self.color).label("Tint").on_change(on!(
                        cx,
                        ColorChanged,
                        "color",
                        |this, e| e.color,
                        this.color = e.color
                    )))
                    .child(link("link", "Read the docs").url("https://example.com").keep_internal().on_click(on!(
                        cx,
                        LinkActivated,
                        "link",
                        |this, e| e.url.clone().unwrap_or_default()
                    ))),
            )
            .child(
                row()
                    .child(
                        date_picker("day", self.day)
                            .label("Day")
                            .presentation(DatePickerStyle::Graphical)
                            .on_change(on!(cx, DateChanged, "day", |this, e| e.value, this.day = e.value)),
                    )
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .child(label("Settings").text_style(TextStyle::Title2))
                            .child(label("Supporting text").secondary())
                            .child(label("Something went wrong").tone(LabelTone::Danger))
                            .child(progress(Some(0.4)).id("bar").label("Copying"))
                            .child(progress(Some(0.65)).circular().id("ring").label("Upload"))
                            .when(self.animated, |d| d.child(spinner().id("spinner")).child(progress(None).id("busy"))),
                    ),
            )
    }
}

fn headless() -> HeadlessAppContext {
    let text = nd_gpui::gpui_platform::current_platform(true).text_system();
    HeadlessAppContext::with_platform(text, Arc::new(()), nd_gpui::gpui_platform::current_headless_renderer)
}

fn settle(cx: &mut HeadlessAppContext, host: &GpuiHost) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|cx| {
            host.pump(cx);
            host.draw(cx);
        });
    }
    cx.run_until_parked();
}

struct Rig {
    cx: HeadlessAppContext,
    host: GpuiHost,
    window: WindowId,
    log: Log,
    view: Rc<RefCell<Option<nd_ui::Entity<Gallery>>>>,
}

const SIZE: (f32, f32) = (680., 760.);

fn open_with(appearance: WindowAppearance, animated: bool) -> Rig {
    open_in(Preset::current(), appearance, animated)
}

fn open_in(preset: Preset, appearance: WindowAppearance, animated: bool) -> Rig {
    let mut cx = headless();
    let log: Log = Rc::default();
    let view = Rc::new(RefCell::new(None));
    let (l, v) = (log.clone(), view.clone());
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let handle = app.open_window(
                WindowOptions::main("forms").title("Forms").size(size(px(SIZE.0), px(SIZE.1))),
                |_, cx| {
                    let entity = cx.new(|_| Gallery { animated, ..Gallery::new(l) });
                    *v.borrow_mut() = Some(entity.clone());
                    entity
                },
            );
            window = Some(handle.id());
        })
    });
    // The windows paint from the theme registry; pin its scheme as the OS would report it.
    let mut registry = ThemeRegistry::new(preset);
    let scheme = if matches!(appearance, WindowAppearance::Dark) { Scheme::Dark } else { Scheme::Light };
    registry.set_os(OsTheme { scheme: Some(scheme), ..registry.os().clone() });
    host.backend().set_theme(registry);
    settle(&mut cx, &host);
    Rig { cx, host, window: window.expect("window"), log, view }
}

fn open() -> Rig {
    open_with(WindowAppearance::Light, false)
}

fn open_icons() -> Rig {
    let mut rig = open();
    let entity = rig.view.borrow().clone().expect("view");
    rig.cx.update(|cx| {
        rig.host.update(cx, |app| {
            entity.update(app, |g, cx| {
                g.icons = true;
                cx.notify();
            })
        })
    });
    rig.settle();
    rig
}

fn find<'a>(node: &'a SemanticNode, f: &impl Fn(&SemanticNode) -> bool) -> Option<&'a SemanticNode> {
    if f(node) {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, f))
}

impl Rig {
    fn node(&self, id: &str) -> SemanticNode {
        self.host.read(|app| {
            let tree = app.semantic_window(self.window).expect("window");
            find(&tree.root, &|n| n.test_id.as_deref() == Some(id)).cloned().unwrap_or_else(|| panic!("no {id}"))
        })
    }

    fn id(&self, id: &str) -> NodeId {
        self.node(id).id
    }

    fn settle(&mut self) {
        settle(&mut self.cx, &self.host);
    }

    fn input(&mut self, inputs: Vec<SyntheticInput>) {
        let window = self.window;
        self.cx.update(|cx| {
            self.host.update(cx, |app| {
                for input in &inputs {
                    app.synthesize(window, input).expect("posted");
                }
            })
        });
        self.settle();
    }

    /// A left click at `at`, a fraction of the node's bounds.
    fn click_at(&mut self, id: &str, fx: f32, fy: f32) {
        let b = self.node(id).bounds.unwrap_or_else(|| panic!("{id} laid out"));
        let at = Point { x: b.origin.x + b.size.width * fx, y: b.origin.y + b.size.height * fy };
        let inputs = [PointerPhase::Down, PointerPhase::Up]
            .into_iter()
            .map(|phase| SyntheticInput::Pointer { phase, at, button: MouseButton::Left, click_count: 1 })
            .collect();
        self.input(inputs);
    }

    fn click(&mut self, id: &str) {
        self.click_at(id, 0.5, 0.5);
    }

    fn keys(&mut self, keys: &[&'static str]) {
        let inputs = keys.iter().map(|k| SyntheticInput::Key(Keystroke::parse(k).expect("keystroke"))).collect();
        self.input(inputs);
    }

    fn perform(&mut self, id: &str, action: SemanticAction) -> Result<(), ActionError> {
        let node = self.id(id);
        let result = self.cx.update(|cx| self.host.update(cx, |app| app.perform(node, &action)));
        self.settle();
        result
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn read<R>(&mut self, f: impl FnOnce(&Gallery) -> R) -> R {
        let entity = self.view.borrow().clone().expect("view");
        self.host.read(|app| f(entity.read(app)))
    }
}

/// A settings row whose help runs far past a narrow window, with a stepper beside it.
struct NarrowForm;

impl Render for NarrowForm {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let help = "Row size in the list and columns views, from the smallest to the largest, \
                    stepped with Ctrl+= and Ctrl+- there and kept for the next launch.";
        nd_components::form().child(
            nd_components::form_section().child(
                nd_components::form_row("List zoom")
                    .help(help)
                    .child(stepper("zoom", 1.).range(0.0..=2.0).label("List zoom")),
            ),
        )
    }
}

/// The narrow window's width: a settings window dragged to its smallest.
const NARROW: f32 = 320.;

fn open_narrow() -> Rig {
    let mut cx = headless();
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("narrow").size(size(px(NARROW), px(400.)));
            window = Some(app.open_window(options, |_, cx| cx.new(|_| NarrowForm)).id());
        })
    });
    settle(&mut cx, &host);
    Rig { cx, host, window: window.expect("window"), log: Rc::default(), view: Rc::default() }
}

/// A bordered area beside a borderless one, as a document editor fills its window.
struct Pages;

impl Render for Pages {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .p(px(16.))
            .gap(px(16.))
            .child(text_area("boxed").min_lines(4).w(px(160.)))
            .child(text_area("bare").borderless().min_lines(4).w(px(160.)))
    }
}

const PAGES: (f32, f32) = (400., 160.);

fn open_pages() -> Rig {
    let mut cx = headless();
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("pages").size(size(px(PAGES.0), px(PAGES.1)));
            window = Some(app.open_window(options, |_, cx| cx.new(|_| Pages)).id());
        })
    });
    let mut registry = ThemeRegistry::new(Preset::current());
    registry.set_os(OsTheme { scheme: Some(Scheme::Light), ..registry.os().clone() });
    host.backend().set_theme(registry);
    settle(&mut cx, &host);
    Rig { cx, host, window: window.expect("window"), log: Rc::default(), view: Rc::default() }
}

/// One field of each kind, over an app that answers their edits at once or when it is told to.
struct Fields {
    texts: [FieldText; 5],
    /// What the app makes of an edit; without it the edit is owed.
    at_once: Option<fn(&str) -> String>,
    /// The app gives mere strings.
    plain: bool,
    placeholder: &'static str,
    owed: std::collections::VecDeque<(usize, TextChanged)>,
    /// The last submit of each.
    submitted: [Option<TextSubmitted>; 5],
    log: Log,
}

const FIELDS: [&str; 5] = ["text", "secure", "search", "area", "combo"];

impl Fields {
    fn heard(&mut self, at: usize, edit: &TextChanged) {
        self.log.borrow_mut().push(edit.text.to_string());
        match self.at_once {
            Some(answer) => self.answers(at, edit, answer),
            None => self.owed.push_back((at, edit.clone())),
        }
    }

    fn shows(&self, at: usize) -> FieldText {
        let text = &self.texts[at];
        if self.plain { text.text().controlled() } else { text.clone() }
    }

    /// The app takes what was submitted, or empties the field.
    fn clear(&mut self, at: usize) {
        match self.submitted[at].take() {
            _ if self.plain => self.texts[at] = "".into(),
            Some(submitted) => drop(self.texts[at].submit(&submitted).expect("the text")),
            None => self.texts[at].set(""),
        }
    }

    fn answers(&mut self, at: usize, edit: &TextChanged, answer: fn(&str) -> String) {
        let text = &mut self.texts[at];
        match answer(&edit.text) {
            answer if self.plain => *text = answer.into(),
            answer if *answer == *edit.text => text.apply(edit),
            answer if *answer == **text => text.refuse(edit),
            answer => text.answer(edit, answer),
        }
    }
}

macro_rules! wired {
    ($this:ident, $cx:ident, $at:literal, $field:expr) => {
        $field
            .text($this.shows($at))
            .placeholder($this.placeholder)
            .w(px(200.))
            .on_change($cx.listener(|this: &mut Fields, e: &TextChanged, _, cx| {
                this.heard($at, e);
                if this.at_once.is_some() {
                    cx.notify();
                }
            }))
            .on_submit($cx.listener(|this: &mut Fields, e: &TextSubmitted, _, cx| {
                this.log.borrow_mut().push(format!("sent {}", e.text));
                this.submitted[$at] = Some(e.clone());
                if this.at_once.is_some() {
                    this.clear($at);
                    cx.notify();
                }
            }))
    };
}

impl Render for Fields {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p(px(16.))
            .gap(px(12.))
            .child(wired!(self, cx, 0, text_field("text")))
            .child(wired!(self, cx, 1, secure_field("secure")))
            .child(wired!(self, cx, 2, text_field("search").search()))
            .child(wired!(self, cx, 3, text_area("area").submit_on_return()))
            .child(wired!(self, cx, 4, combo_box("combo", ["North", "South"])))
    }
}

struct FieldsRig {
    rig: Rig,
    fields: nd_ui::Entity<Fields>,
}

impl FieldsRig {
    fn open(at_once: Option<fn(&str) -> String>) -> Self {
        Self::with(at_once, false)
    }

    fn with(at_once: Option<fn(&str) -> String>, plain: bool) -> Self {
        let mut cx = headless();
        let log = Log::default();
        let (heard, opened) = (log.clone(), Rc::new(RefCell::new(None)));
        let sink = opened.clone();
        let mut window = None;
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                let options = WindowOptions::main("fields").size(size(px(400.), px(400.)));
                let handle = app.open_window(options, |_, cx| {
                    let owed = Default::default();
                    let fields = cx.new(|_| Fields {
                        texts: Default::default(),
                        at_once,
                        plain,
                        placeholder: "",
                        owed,
                        submitted: Default::default(),
                        log: heard,
                    });
                    *sink.borrow_mut() = Some(fields.clone());
                    fields
                });
                window = Some(handle.id());
            })
        });
        settle(&mut cx, &host);
        let fields = opened.take().expect("the view");
        Self { rig: Rig { cx, host, window: window.expect("window"), log, view: Rc::default() }, fields }
    }

    /// The app does something, in an update of its own.
    fn app(&mut self, f: impl FnOnce(&mut Fields)) {
        self.rig.cx.update(|cx| {
            self.rig.host.update(cx, |app| {
                self.fields.update(app, |fields, cx| {
                    f(fields);
                    cx.notify();
                })
            })
        });
        self.rig.settle();
    }

    /// Without a click, which a combo box's open list would take.
    fn focus(&mut self, id: &str) {
        let window = self.rig.window;
        self.rig.cx.update(|cx| self.rig.host.update(cx, |app| assert!(app.focus_id(window, id))));
        self.rig.settle();
    }

    /// The app answers the oldest edits it owes.
    fn answer(&mut self, edits: usize) {
        self.app(|fields| {
            for (at, edit) in fields.owed.drain(..edits.min(fields.owed.len())) {
                fields.texts[at].apply(&edit);
            }
        });
    }

    /// The app has all it is owed, and the field with the focus shows what the app has.
    fn ends(&mut self, at: usize) -> String {
        self.answer(usize::MAX);
        let shown = self.shown();
        assert_eq!(shown, self.text(at));
        shown
    }

    fn text(&self, at: usize) -> String {
        self.rig.host.read(|app| self.fields.read(app).texts[at].to_string())
    }

    /// What is in the field with the focus, as the next key finds it.
    fn shown(&mut self) -> String {
        self.rig.take();
        self.rig.keys(&["end", "!"]);
        let mut text = self.rig.take().pop().expect("the edit");
        assert_eq!(text.pop(), Some('!'), "{text}");
        self.rig.keys(&["backspace"]);
        self.rig.take();
        text
    }
}

/// Settling again produces nothing: the value the app fed back is no new report.
fn quiet(rig: &mut Rig) {
    rig.settle();
    assert_eq!(rig.take(), Vec::<String>::new(), "no echo after the app applied the value");
}

mod forms {
    use super::*;

    pub fn checkbox_click_and_space_toggle() {
        let mut rig = open();
        rig.click("check");
        assert_eq!(rig.take(), ["check:true"]);
        assert!(rig.read(|g| g.check));
        assert_eq!(rig.node("check").checked, Some(true));
        quiet(&mut rig);
        rig.keys(&["space"]);
        assert_eq!(rig.take(), ["check:false"], "Space toggles the focused checkbox");
        quiet(&mut rig);
        rig.click("mixed");
        assert_eq!(rig.take(), ["mixed:true"], "a mixed checkbox checks");
    }

    pub fn access_keys_toggle_and_focus_the_first_control() {
        let mut rig = open_in(Preset::Fluent, WindowAppearance::Light, false);
        let mut alt = Keystroke::parse("a").expect("keystroke");
        alt.key = "alt".into();
        rig.input(vec![SyntheticInput::Key(alt.clone())]);
        rig.keys(&["c"]);
        assert_eq!(rig.take(), ["check:true"], "C toggles the checkbox its row's key reaches");
        rig.keys(&["alt-c"]);
        assert_eq!(rig.take(), ["check:false"]);
        rig.input(vec![SyntheticInput::Key(alt)]);
        rig.keys(&["n", "k"]);
        assert_eq!(rig.take(), ["text:k"], "N focuses the text field, which a press does not act on");
    }

    pub fn switch_click_and_space_toggle() {
        let mut rig = open();
        rig.click("switch");
        assert_eq!(rig.take(), ["switch:true"]);
        quiet(&mut rig);
        rig.keys(&["space"]);
        assert_eq!(rig.take(), ["switch:false"]);
        quiet(&mut rig);
    }

    /// WinUI sets the off knob 4 px in from the track's outer edge on every side; the track's
    /// outline once pushed it a pixel right and down.
    pub fn fluent_switch_knob_is_centred() {
        if crate::common::no_captures() {
            return;
        }
        let rig = open_in(Preset::Fluent, WindowAppearance::Light, false);
        let b = rig.node("switch").bounds.expect("switch laid out");
        let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
        let image = image::load_from_memory(&capture.png).expect("png").to_luma8();
        let scale = image.width() as f32 / SIZE.0;
        let (x0, y0) = ((b.origin.x * scale).round() as u32, (b.origin.y * scale).round() as u32);
        let (x1, y1) = (x0 + (b.size.width * scale).round() as u32, y0 + (b.size.height * scale).round() as u32);
        // The knob is TextFillColorSecondary, darker than the ControlStrongStroke outline.
        let knob: Vec<(u32, u32)> = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .filter(|&(x, y)| image.get_pixel(x, y).0[0] < 120)
            .collect();
        let left = knob.iter().map(|p| p.0).min().expect("knob drawn") - x0;
        let top = knob.iter().map(|p| p.1).min().expect("knob drawn") - y0;
        let bottom = y1 - 1 - knob.iter().map(|p| p.1).max().expect("knob drawn");
        let inset = (4. * scale).round() as u32;
        assert_eq!((left, top, bottom), (inset, inset, inset), "knob insets left, top, bottom at {scale}x");
    }

    /// WinUI shows a focus visual for keyboard focus only: a click on a switch draws no ring,
    /// a key on it then does.
    pub fn a_click_draws_no_focus_ring() {
        if crate::common::no_captures() {
            return;
        }
        let mut rig = open_in(Preset::Fluent, WindowAppearance::Light, false);
        let ring = |rig: &Rig| {
            let b = rig.node("switch").bounds.expect("switch laid out");
            let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
            let image = image::load_from_memory(&capture.png).expect("png").to_luma8();
            let scale = image.width() as f32 / SIZE.0;
            // FocusStrokeColorOuter, 3 px left of the track, halfway down.
            let (x, y) = ((b.origin.x - 3.) * scale, (b.origin.y + b.size.height / 2.) * scale);
            image.get_pixel(x as u32, y as u32).0[0] < 128
        };
        rig.click("switch");
        assert!(!ring(&rig), "ring after a click");
        rig.keys(&["space"]);
        assert!(ring(&rig), "no ring after a key");
        rig.take();

        for preset in [Preset::Adwaita, Preset::MacOs] {
            let mut rig = open_in(preset, WindowAppearance::Light, false);
            // The selected segment slides otherwise, and its shadow falls on that edge as it leaves.
            let mut theme = ThemeRegistry::new(preset);
            let mut os = OsTheme { scheme: Some(Scheme::Light), ..theme.os().clone() };
            os.metrics.reduce_motion = Some(true);
            theme.set_os(os);
            rig.host.backend().set_theme(theme);
            rig.settle();
            // The group's own border, halfway down its left edge.
            let edge = |rig: &Rig| {
                let b = rig.node("seg").bounds.expect("seg laid out");
                let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
                let image = image::load_from_memory(&capture.png).expect("png").to_rgb8();
                let scale = image.width() as f32 / SIZE.0;
                let (x, y) = ((b.origin.x + 1.) * scale, (b.origin.y + b.size.height / 2.) * scale);
                *image.get_pixel(x as u32, y as u32)
            };
            // Away from the first segment, so only a ring changes that edge from here.
            rig.click_at("seg", 0.83, 0.5);
            let clicked = edge(&rig);
            rig.keys(&["left"]);
            assert_ne!(edge(&rig), clicked, "{preset:?}: a key brings no ring, or a click did");
            rig.click_at("seg", 0.83, 0.5);
            assert_eq!(edge(&rig), clicked, "{preset:?}: the ring stays after a click");
            rig.take();
        }
    }

    pub fn typing_arrives_as_text_changed() {
        let mut rig = open();
        rig.click("text");
        rig.keys(&["shift-h", "i"]);
        assert_eq!(rig.take(), ["text:H", "text:Hi"]);
        assert_eq!(rig.read(|g| g.text.clone()), "Hi");
        quiet(&mut rig);
        rig.keys(&["left", "shift-a"]);
        assert_eq!(rig.take(), ["text:HAi"], "the caret stayed where the user left it");
        rig.keys(&["backspace", "end", "!"]);
        assert_eq!(rig.take(), ["text:Hi", "text:Hi!"]);
        rig.keys(&["enter"]);
        assert_eq!(rig.take(), ["submit:Hi!"]);
        quiet(&mut rig);
        let select_all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
        rig.keys(&[select_all, "x"]);
        assert_eq!(rig.take(), ["text:x"], "select all, then typing replaces it");
    }

    /// What the app makes of a text, the keys, and what they leave in the field and sent.
    type Burst<'a> = (fn(&str) -> String, &'a [&'a str], &'a str, &'a [&'a str]);

    pub fn a_burst_ends_as_single_keys_do() {
        let digits: fn(&str) -> String = |text| text.chars().filter(char::is_ascii_digit).collect();
        let cases: [Burst; 4] = [
            (str::to_owned, &["h", "i", "x", "left", "backspace", "o"], "hox", &[]),
            (str::to_owned, &["h", "i", "enter", "y", "o"], "yo", &["sent hi"]),
            (str::to_uppercase, &["a", "b", "left", "c"], "ACB", &[]),
            (digits, &["1", "a", "b", "2", "c"], "12", &[]),
        ];
        for (at, id) in FIELDS.into_iter().enumerate() {
            for ((answer, keys, text, sent), plain) in cases.into_iter().flat_map(|case| [(case, false), (case, true)])
            {
                let mut rig = FieldsRig::with(Some(answer), plain);
                rig.rig.click(id);
                rig.rig.keys(keys);
                let log = rig.rig.take();
                let heard: Vec<_> = log.iter().map(String::as_str).filter(|e| e.starts_with("sent")).collect();
                assert_eq!((rig.text(at).as_str(), heard), (text, sent.to_vec()), "{id} {keys:?}: {log:?}");
                rig.rig.keys(&["end", "7"]);
                assert_eq!(rig.text(at), format!("{text}7"), "{id} {keys:?}: what the field shows");
            }
            // The first edit is refused already.
            let mut rig = FieldsRig::open(Some(digits));
            rig.rig.click(id);
            rig.rig.keys(&["x", "1", "enter"]);
            assert_eq!(rig.rig.take(), ["x", "1", "sent 1"], "{id}");
        }
    }

    pub fn an_app_that_answers_late_loses_no_key() {
        for (at, id) in FIELDS.into_iter().enumerate() {
            let mut rig = FieldsRig::open(None);
            rig.rig.click(id);
            rig.rig.keys(&["h", "i"]);
            rig.answer(1);
            rig.rig.keys(&["x", "left", "y"]);
            assert_eq!(rig.rig.take(), ["h", "hi", "hix", "hiyx"], "{id}");
            rig.answer(2);
            assert_eq!(rig.shown(), "hiyx", "{id}: answered up to hix");
            rig.answer(usize::MAX);
            assert_eq!((rig.text(at).as_str(), rig.shown().as_str()), ("hiyx", "hiyx"), "{id}");
            rig.answer(usize::MAX);

            // It empties the field after more was typed.
            rig.rig.keys(&["enter", "y", "o"]);
            rig.app(|fields| fields.clear(at));
            assert_eq!(rig.rig.take().last().map(String::as_str), Some("yo"), "{id}");
            rig.answer(usize::MAX);
            assert_eq!((rig.text(at).as_str(), rig.shown().as_str()), ("yo", "yo"), "{id}");
            rig.answer(usize::MAX);
            rig.app(|fields| fields.texts[at] = "own".into());
            assert_eq!(rig.shown(), "own", "{id}");
        }
    }

    /// An app that gets to the first edits only once the field has gone on.
    pub fn a_late_app_and_the_field_end_with_the_same_text() {
        for (at, id) in FIELDS.into_iter().enumerate() {
            let open = |at_once| {
                let mut rig = FieldsRig::open(at_once);
                rig.rig.click(id);
                rig
            };
            // It clears what was sent, and text was typed on both sides of that.
            let mut rig = open(None);
            rig.rig.keys(&["a", "b", "c", "enter", "x", "home", "y"]);
            rig.answer(3);
            rig.app(|fields| fields.clear(at));
            assert_eq!(rig.ends(at), "yx", "{id}");

            let mut rig = open(None);
            rig.rig.keys(&["a", "b", "enter", "x", "y"]);
            rig.answer(2);
            rig.app(|fields| fields.clear(at));
            assert_eq!(rig.rig.take(), ["a", "ab", "sent ab", "abx", "abxy", "xy"], "{id}");
            assert_eq!(rig.ends(at), "xy", "{id}");

            // It formats each edit once the next one is there, and the last one in the end.
            let mut rig = open(None);
            let capitals = |fields: &mut Fields| {
                let (at, edit) = fields.owed.pop_front().expect("an edit");
                fields.answers(at, &edit, str::to_uppercase);
            };
            rig.rig.keys(&["a", "b"]);
            rig.app(capitals);
            rig.rig.keys(&["c"]);
            rig.app(capitals);
            assert_eq!(rig.rig.take(), ["a", "ab", "abc"], "{id}");
            rig.app(capitals);
            assert_eq!(rig.ends(at), "ABC", "{id}");

            // It answered at once so far.
            let mut rig = open(Some(str::to_owned));
            rig.rig.keys(&["h"]);
            rig.app(|fields| fields.at_once = None);
            rig.rig.keys(&["i", "j"]);
            assert_eq!(rig.rig.take(), ["h", "hi", "hij"], "{id}");
            assert_eq!(rig.ends(at), "hij", "{id}");

            // It takes digits only, from the first key on.
            let mut rig = open(Some(|text| text.chars().filter(char::is_ascii_digit).collect()));
            rig.rig.keys(&["x"]);
            rig.rig.keys(&["1"]);
            rig.rig.keys(&["y", "2"]);
            assert_eq!(rig.rig.take(), ["x", "1", "1y", "12"], "{id}");
            assert_eq!(rig.text(at), "12", "{id}");

            // It is as many edits behind as one likes.
            let mut rig = open(None);
            rig.rig.keys(&["b"; 257]);
            rig.answer(1);
            rig.rig.keys(&["x"]);
            assert_eq!(rig.ends(at), "b".repeat(257) + "x", "{id}");

            // An answer that changes nothing leaves the selection and the undo steps.
            let mut rig = open(None);
            rig.rig.keys(&["a", "b", "c", "d", "shift-left", "shift-left"]);
            rig.answer(2);
            rig.rig.keys(&["x", "ctrl-z", "y"]);
            if !cfg!(target_os = "macos") {
                assert_eq!(rig.rig.take(), ["a", "ab", "abc", "abcd", "abx", "abcd", "aby"], "{id}");
                assert_eq!(rig.ends(at), "aby", "{id}");
            }
        }
    }

    pub fn an_action_can_submit_a_field() {
        use nd_gpui::gpui;
        gpui::actions!(forms_test, [Send]);
        struct Form(Log);
        impl Render for Form {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let field =
                    text_field("name").text("Ada").on_submit(cx.listener(|this, event: &TextSubmitted, _, _| {
                        this.0.borrow_mut().push(event.text.to_string());
                    }));
                v_flex()
                    .on_action(cx.listener(|this, _: &Send, window, cx| {
                        let there = window.submit_id(cx, "name");
                        this.0.borrow_mut().push(format!("requested {there}, {}", window.submit_id(cx, "other")));
                    }))
                    .child(field)
            }
        }
        let mut cx = headless();
        let log = Log::default();
        let (heard, mut opened) = (log.clone(), None);
        let host = cx.update(|cx| {
            GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
                opened = Some(app.open_window(WindowOptions::main("form"), |_, cx| cx.new(|_| Form(heard))).id());
            })
        });
        let window = opened.expect("window");
        settle(&mut cx, &host);
        cx.update(|cx| host.update(cx, |app| assert!(app.focus_id(window, "name"))));
        settle(&mut cx, &host);
        cx.update(|cx| host.update(cx, |app| assert!(app.dispatch_action(window, &Send))));
        settle(&mut cx, &host);
        assert_eq!(log.take(), ["requested true, false", "Ada"]);
    }

    /// The app gets to the edits late, in order or not.
    pub fn an_answer_counts_only_for_the_edit_the_field_is_at() {
        type Answer = fn(&mut FieldText, &TextChanged);
        for (at, id) in FIELDS.into_iter().enumerate() {
            let ends = |typed: &[&'static str], answers: &[(usize, Answer)]| {
                let mut rig = FieldsRig::open(None);
                rig.rig.click(id);
                rig.rig.keys(typed);
                assert_eq!(rig.text(at), "", "{id}");
                for (edit, answer) in answers {
                    rig.app(|fields| {
                        let (at, edit) = fields.owed.remove(*edit).expect("an edit");
                        answer(&mut fields.texts[at], &edit);
                    });
                }
                rig.rig.keys(&["d"]);
                rig.rig.take().pop().expect("the edit")
            };
            let apply: Answer = FieldText::apply;
            let capitals: Answer = |text, edit| text.answer(edit, edit.text.to_uppercase());
            assert_eq!(ends(&["a", "b"], &[(1, apply), (0, apply)]), "abd", "{id}");
            assert_eq!(ends(&["a", "x", "c"], &[(0, capitals), (0, FieldText::refuse)]), "axcd", "{id}");
            assert_eq!(ends(&["a", "b", "c"], &[(0, capitals), (0, capitals)]), "abcd", "{id}");
            assert_eq!(ends(&["a", "b", "c"], &[(0, capitals), (0, capitals), (0, capitals)]), "ABCd", "{id}");
            assert_eq!(ends(&["a", "b", "c"], &[(2, capitals), (0, apply), (0, apply)]), "ABCd", "{id}");
            let refuses: Answer = FieldText::refuse;
            assert_eq!(ends(&["a", "b", "c"], &[(1, capitals), (1, capitals), (0, refuses)]), "ABCd", "{id}");
        }
    }

    pub fn what_is_typed_between_two_late_answers_stays_where_it_is() {
        for id in FIELDS {
            let mut rig = FieldsRig::open(None);
            let answer = |rig: &mut FieldsRig, text: &'static str| {
                rig.app(|fields| {
                    let (at, edit) = fields.owed.pop_front().expect("an edit");
                    fields.texts[at].answer(&edit, text);
                });
            };
            rig.rig.click(id);
            rig.rig.keys(&["a", "b", "c"]);
            answer(&mut rig, "A");
            rig.rig.keys(&["home", "x"]);
            answer(&mut rig, "AB");
            assert_eq!(rig.rig.take(), ["a", "ab", "abc", "xabc"], "{id}");
            // Now the app gets to abc, and then to xabc, of which it makes xABC.
            answer(&mut rig, "ABC");
            answer(&mut rig, "xABC");
            rig.rig.keys(&["end", "!", "enter"]);
            assert_eq!(rig.rig.take(), ["xABC!", "sent xABC!"], "{id}");

            let mut rig = FieldsRig::open(None);
            rig.rig.click(id);
            rig.rig.keys(&["a", "x", "c"]);
            answer(&mut rig, "A");
            rig.rig.keys(&["home", "y"]);
            rig.app(|fields| {
                let (at, edit) = fields.owed.pop_front().expect("an edit");
                fields.texts[at].refuse(&edit);
            });
            assert_eq!(rig.rig.take(), ["a", "ax", "axc", "yaxc"], "{id}");
            // It gets to axc and yaxc, and still takes no x.
            answer(&mut rig, "Ac");
            answer(&mut rig, "yAc");
            rig.rig.keys(&["enter"]);
            assert_eq!(rig.rig.take(), ["sent yAc"], "{id}");
        }
    }

    pub fn a_text_of_the_apps_own_replaces_what_it_has_not_heard_of() {
        for (at, id) in FIELDS.into_iter().enumerate() {
            let mut rig = FieldsRig::open(None);
            rig.rig.click(id);
            rig.rig.keys(&["a", "b"]);
            rig.answer(1);
            rig.app(|fields| fields.texts[at].set("own"));
            rig.rig.keys(&["end", "c"]);
            assert_eq!(rig.rig.take(), ["a", "ab", "ownc"], "{id}");
            assert_eq!(rig.ends(at), "ownc", "{id}");
        }
    }

    /// However the app made the text it keeps, and whatever else it hears of and renders before it answers.
    pub fn a_late_answer_counts_for_every_way_to_make_the_text() {
        let made: [fn(&str) -> FieldText; 5] = [
            |text| FieldText::new(text.to_owned()),
            |text| text.to_owned().into(),
            |text| (&SharedString::from(text.to_owned())).into(),
            |text| std::sync::Arc::<str>::from(text).into(),
            |text| {
                let mut kept = FieldText::default();
                kept.set(text.to_owned());
                kept
            },
        ];
        for (at, id) in FIELDS.into_iter().enumerate() {
            let other = if at == 0 { 1 } else { 0 };
            for (make, refuses) in made.into_iter().flat_map(|make| [(make, true), (make, false)]) {
                let mut rig = FieldsRig::open(None);
                rig.app(|fields| fields.texts[at] = make(""));
                rig.rig.click(id);
                rig.rig.keys(&["a"]);
                rig.focus(FIELDS[other]);
                rig.rig.keys(&["b"]);
                rig.app(|fields| {
                    let (_, edit) = fields.owed.pop_back().expect("the other's edit");
                    fields.texts[other].apply(&edit);
                    fields.placeholder = "b";
                });
                rig.app(|fields| {
                    let (_, edit) = fields.owed.pop_front().expect("an edit");
                    match refuses {
                        true => fields.texts[at].refuse(&edit),
                        false => fields.texts[at].answer(&edit, "A"),
                    }
                });
                rig.focus(id);
                rig.rig.take();
                rig.rig.keys(&["enter"]);
                assert_eq!(rig.rig.take(), [["sent A", "sent "][usize::from(refuses)]], "{id}");

                // The app puts another text there that reads the same, and the field is that one's from then on.
                let mut rig = FieldsRig::open(None);
                rig.app(|fields| fields.texts[at] = make("same"));
                rig.app(|fields| fields.texts[at] = make("same"));
                rig.rig.click(id);
                rig.rig.keys(&["end", "x"]);
                assert_eq!(rig.ends(at), "samex", "{id}");
            }
        }
    }

    /// The app keeps a text for each conversation, and gets to what the user did in one when it shows another.
    pub fn an_edit_or_a_submit_is_of_the_text_it_was_made_on() {
        for (at, id) in FIELDS.into_iter().enumerate() {
            for submits in [true, false] {
                let mut rig = FieldsRig::open(None);
                let (saved, current) = (FieldText::from("saved"), FieldText::new("current"));
                rig.app(|fields| fields.texts[at] = current);
                rig.rig.click(id);
                rig.rig.keys(if submits { &["end", "x", "enter"] } else { &["end", "x"] });
                rig.app(|fields| fields.texts[at] = saved);
                rig.app(|fields| match submits {
                    true => {
                        let submitted = fields.submitted[at].take().expect("the submit");
                        assert_eq!(submitted.text, "currentx");
                        assert_eq!(fields.texts[at].submit(&submitted), Err(nd_components::forms::Unsent::Changed));
                    }
                    false => {
                        let (_, edit) = fields.owed.pop_front().expect("an edit");
                        fields.texts[at].apply(&edit);
                    }
                });
                assert_eq!(rig.text(at), "saved", "{id}");
                rig.rig.take();
                rig.rig.keys(&["enter"]);
                assert_eq!(rig.rig.take(), ["sent saved"], "{id}");
                assert_eq!(rig.ends(at), "saved", "{id}");
            }
        }
    }

    pub fn a_caret_at_the_end_of_a_replaced_text_goes_to_the_end_of_the_new_one() {
        for (at, id) in FIELDS.into_iter().enumerate() {
            for plain in [true, false] {
                let mut rig = FieldsRig::with(None, plain);
                rig.rig.click(id);
                rig.rig.keys(&["h", "i"]);
                rig.app(|fields| match plain {
                    true => fields.texts[at] = "other".into(),
                    false => fields.texts[at].set("other"),
                });
                rig.rig.take();
                rig.rig.keys(&["y"]);
                assert_eq!(rig.rig.take(), ["othery"], "{id}, a string: {plain}");
            }
        }
    }

    const UNDO: &str = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };
    const REDO: &str = if cfg!(target_os = "macos") { "cmd-shift-z" } else { "ctrl-shift-z" };

    pub fn undo_goes_on_across_an_answer_that_changes_the_text() {
        for (at, id) in FIELDS.into_iter().enumerate() {
            let mut rig = FieldsRig::open(None);
            rig.rig.click(id);
            rig.rig.keys(&["a", "b", "home", "x"]);
            rig.app(|fields| {
                let (at, last) = fields.owed.pop_back().expect("an edit");
                fields.owed.clear();
                fields.texts[at].answer(&last, "xAB");
            });
            rig.rig.take();
            rig.rig.keys(&["end", "y", UNDO, UNDO, REDO, REDO, UNDO, "end", "!"]);
            assert_eq!(rig.rig.take(), ["xABy", "xAB", "ab", "xAB", "xABy", "xAB", "xAB!"], "{id}");
            assert_eq!(rig.ends(at), "xAB!", "{id}");

            // A letter that is refused leaves no step.
            let mut rig = FieldsRig::open(Some(|text| text.replace('x', "")));
            rig.rig.click(id);
            rig.rig.keys(&["a"]);
            rig.rig.keys(&["x"]);
            rig.rig.take();
            rig.rig.keys(&[UNDO]);
            assert_eq!(rig.rig.take(), [""], "{id}");
        }
    }

    pub fn undo_stops_at_a_submit() {
        for (at, id) in FIELDS.into_iter().enumerate() {
            let mut rig = FieldsRig::open(None);
            rig.rig.click(id);
            rig.rig.keys(&["a", "b", "enter", "x"]);
            rig.answer(2);
            rig.app(|fields| fields.clear(at));
            assert_eq!(rig.rig.take().last().map(String::as_str), Some("x"), "{id}");
            rig.rig.keys(&[UNDO, "end", "!"]);
            assert_eq!(rig.rig.take(), ["", "!"], "{id}");

            // The user has emptied the field by the time the app clears it.
            let mut rig = FieldsRig::open(None);
            rig.rig.click(id);
            rig.rig.keys(&["a", "b", "enter", ALL, "backspace"]);
            rig.answer(2);
            rig.app(|fields| fields.clear(at));
            rig.answer(usize::MAX);
            rig.rig.take();
            rig.rig.keys(&[UNDO, "enter"]);
            assert_eq!(rig.rig.take(), ["sent "], "{id}");

            // The app leaves the text there, as a search does.
            let mut rig = FieldsRig::open(None);
            rig.rig.click(id);
            rig.rig.keys(&["a", "b", "enter", "x", UNDO]);
            assert_eq!(rig.rig.take().last().map(String::as_str), Some("ab"), "{id}");
        }
    }

    pub fn random_bursts_end_as_single_keys_do() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut roll = |sides: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % sides) as usize
        };
        for at_once in [Some(str::to_owned as fn(&str) -> String), Some(|text: &str| text.to_uppercase()), None] {
            let mut rig = FieldsRig::open(at_once);
            for _ in 0..60 {
                let at = roll(FIELDS.len() as u64);
                rig.rig.click_at(FIELDS[at], 0.1, 0.5);
                rig.app(|fields| fields.clear(at));
                let (mut keys, mut text) = (Vec::new(), String::new());
                for _ in 0..roll(12) {
                    let key = ["a", "b", "c", "d", "backspace", "enter"][roll(if at_once.is_some() { 6 } else { 5 })];
                    match key {
                        "enter" => text.clear(),
                        "backspace" => drop(text.pop()),
                        letter => text.push_str(letter),
                    }
                    keys.push(key);
                    if roll(4) == 0 {
                        rig.rig.keys(&std::mem::take(&mut keys));
                        rig.answer(roll(4));
                    }
                }
                rig.rig.keys(&keys);
                rig.answer(usize::MAX);
                let text = at_once.map_or(text.clone(), |answer| answer(&text));
                let log = rig.rig.take();
                assert_eq!((rig.text(at), rig.shown()), (text.clone(), text), "{} {keys:?} {log:?}", FIELDS[at]);
                rig.answer(usize::MAX);
            }
        }
    }

    pub fn an_app_write_replaces_the_text() {
        let mut rig = open();
        rig.click("text");
        rig.keys(&["a", "b", "c"]);
        rig.take();
        let entity = rig.view.borrow().clone().expect("view");
        rig.cx.update(|cx| {
            rig.host.update(cx, |app| {
                entity.update(app, |g, cx| {
                    g.text = "z".into();
                    cx.notify();
                })
            })
        });
        rig.settle();
        rig.keys(&["y"]);
        assert_eq!(rig.take(), ["text:zy"], "the caret was clamped to the new text's end");
    }

    /// Where a search field's clear button is across its width: at the trailing edge, before the
    /// query glyph on Fluent.
    fn clear_at(preset: Preset) -> f32 {
        if preset == Preset::Fluent { 0.7 } else { 0.9 }
    }

    /// Where a stepper's increment is across its width: minus then plus, up then down on Fluent.
    fn increment_at(preset: Preset) -> f32 {
        if preset == Preset::Fluent { 0.25 } else { 0.75 }
    }

    pub fn secure_and_search_fields() {
        let mut rig = open();
        rig.click("secure");
        rig.keys(&["p", "w"]);
        assert_eq!(rig.take(), ["secure:p", "secure:pw"]);
        assert_eq!(rig.node("secure").value, None, "a secure field never reads back");
        rig.click("search");
        rig.keys(&["q"]);
        assert_eq!(rig.take(), ["search:q"]);
        rig.click_at("search", clear_at(Preset::current()), 0.5);
        assert_eq!(rig.take(), ["search:"]);

        let mut fluent = open_in(Preset::Fluent, WindowAppearance::Light, false);
        fluent.click("search");
        fluent.keys(&["q"]);
        fluent.take();
        fluent.click_at("search", 0.9, 0.5);
        assert_eq!(fluent.take(), Vec::<String>::new(), "the query glyph takes no press");
        fluent.click_at("search", clear_at(Preset::Fluent), 0.5);
        assert_eq!(fluent.take(), ["search:"]);
    }

    const PASTE: &str = if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" };
    const ALL: &str = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };

    /// Input that comes in one go is handled before the clipboard's answer, as it is on a desktop
    /// while the owner takes its time.
    fn copied(rig: &mut Rig, text: &str) {
        let item = nd_gpui::gpui::ClipboardItem::new_string(text.into());
        rig.cx.update(|cx| cx.write_to_clipboard(item));
    }

    fn key(name: &'static str) -> SyntheticInput {
        SyntheticInput::Key(Keystroke::parse(name).expect("keystroke"))
    }

    fn press(rig: &Rig, id: &str, fx: f32, button: MouseButton) -> [SyntheticInput; 2] {
        let b = rig.node(id).bounds.unwrap_or_else(|| panic!("{id} laid out"));
        let at = Point { x: b.origin.x + b.size.width * fx, y: b.origin.y + b.size.height / 2. };
        [PointerPhase::Down, PointerPhase::Up].map(|phase| SyntheticInput::Pointer {
            phase,
            at,
            button,
            click_count: 1,
        })
    }

    fn change(rig: &mut Rig, f: impl FnOnce(&mut Gallery)) {
        let entity = rig.view.borrow().clone().expect("view");
        rig.cx.update(|cx| {
            rig.host.update(cx, |app| {
                entity.update(app, |g, cx| {
                    f(g);
                    cx.notify();
                })
            })
        });
        rig.settle();
    }

    pub fn typing_behind_a_paste_goes_behind_its_text() {
        let mut rig = open();
        copied(&mut rig, "from elsewhere");
        rig.click("text");
        rig.keys(&[PASTE, "space", "4"]);
        assert_eq!(rig.take(), ["text:from elsewhere", "text:from elsewhere ", "text:from elsewhere 4"]);
        quiet(&mut rig);
        rig.keys(&[ALL, PASTE, "left", "x", "backspace", "backspace", "enter"]);
        let log = rig.take();
        assert_eq!(log.last().map(String::as_str), Some("submit:from elsewhee"), "{log:?}");
        assert_eq!(log[0], "text:from elsewhere", "over the selection");
        rig.keys(&[ALL, PASTE, "-", PASTE]);
        assert_eq!(rig.take().last().map(String::as_str), Some("text:from elsewhere-from elsewhere"));
        quiet(&mut rig);
    }

    fn copied_kinds(rig: &mut Rig, files: Option<&[&str]>, text: Option<&str>, picture: bool) {
        use nd_gpui::gpui::{ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image, ImageFormat};
        let files =
            files.map(|files| ClipboardEntry::ExternalPaths(ExternalPaths(files.iter().map(Into::into).collect())));
        let text = text.map(|text| ClipboardEntry::String(ClipboardString::new(text.into())));
        let picture = picture.then(|| ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1])));
        let entries = [picture, text, files].into_iter().flatten().collect();
        rig.cx.update(|cx| cx.write_to_clipboard(ClipboardItem { entries }));
    }

    fn message() -> Rig {
        let mut rig = open();
        change(&mut rig, |g| (g.message, g.area) = (true, "".into()));
        rig.click("area");
        rig
    }

    pub fn a_paste_of_files_is_one_event_in_its_place() {
        let mut rig = message();
        copied_kinds(&mut rig, Some(&["/tmp/a", "/tmp/b c"]), Some("a b c"), true);
        rig.keys(&["x", PASTE, "y", "backspace", PASTE, "enter", "z"]);
        let files = r#"files:Ok(["/tmp/a", "/tmp/b c"])"#;
        assert_eq!(rig.take(), ["area:x", files, "area:xy", "area:x", files, "sent:x", "area:z"]);
        quiet(&mut rig);
        copied_kinds(&mut rig, None, None, true);
        rig.keys(&[PASTE]);
        assert_eq!(rig.take(), ["pictures:1"]);
        copied_kinds(&mut rig, None, Some("PP"), false);
        rig.keys(&[PASTE]);
        assert_eq!(rig.take(), ["area:zPP"]);
    }

    pub fn files_that_cannot_be_read_hold_the_message_back() {
        let mut rig = message();
        copied_kinds(&mut rig, Some(&[]), Some("a"), false);
        rig.keys(&["x", PASTE, "y", "enter", "z"]);
        assert_eq!(rig.take(), ["area:x", "files:Err(FilesUnread)", "area:xy", "area:xyz"]);
        rig.keys(&["enter"]);
        assert_eq!(rig.take(), ["sent:xyz"]);
    }

    /// The app's send button is pressed while the paste waits.
    pub fn a_requested_submit_waits_for_the_paste_in_front_of_it() {
        for (files, heard) in
            [(&["/tmp/a"][..], &[r#"files:Ok(["/tmp/a"])"#, "sent:x"][..]), (&[], &["files:Err(FilesUnread)"])]
        {
            let mut rig = message();
            rig.keys(&["x"]);
            rig.take();
            copied_kinds(&mut rig, Some(files), None, false);
            let window = rig.window;
            rig.cx.update(|cx| {
                rig.host.update(cx, |app| app.synthesize(window, &key(PASTE)).expect("posted"));
                rig.host.update(cx, |app| app.submit_id(window, "area"));
                rig.host.draw(cx);
            });
            rig.settle();
            assert_eq!(rig.take(), heard);
        }
        let mut rig = message();
        rig.keys(&["x"]);
        rig.cx.update(|cx| rig.host.update(cx, |app| app.submit_id(rig.window, "area")));
        rig.settle();
        assert_eq!(rig.take(), ["area:x", "sent:x"], "at once without a paste");
    }

    pub fn a_field_that_takes_no_files_gets_the_text_of_the_copy() {
        let mut rig = open();
        rig.click("text");
        copied_kinds(&mut rig, Some(&["/tmp/a"]), Some("a.txt"), false);
        rig.keys(&[PASTE]);
        assert_eq!(rig.take(), ["text:a.txt"]);
        if cfg!(target_os = "linux") {
            copied_kinds(&mut rig, Some(&["/tmp/a"]), None, false);
            rig.keys(&[PASTE, "x"]);
            assert_eq!(rig.take(), ["text:a.txtx"], "no path that nobody copied as text");
        }
    }

    /// The app's answer to a Return behind a paste comes before the next key.
    pub fn a_submit_behind_a_paste_empties_the_field_for_what_follows() {
        let mut rig = open();
        change(&mut rig, |g| g.chat = true);
        copied(&mut rig, "PP");
        rig.click("text");
        rig.keys(&[PASTE, "enter", "m", "o"]);
        assert_eq!(rig.take(), ["text:PP", "submit:PP", "text:m", "text:mo"]);
        assert_eq!(rig.read(|g| g.text.clone()), "mo");
        quiet(&mut rig);
    }

    /// The second paste pastes what the cut in front of it took, which had to wait as well.
    pub fn a_paste_behind_a_held_cut_pastes_the_cut() {
        let mut rig = open();
        copied(&mut rig, "OLD");
        rig.click("text");
        rig.keys(&["h", "i"]);
        rig.take();
        rig.keys(&[PASTE, ALL, if cfg!(target_os = "macos") { "cmd-x" } else { "ctrl-x" }, PASTE, "!"]);
        assert_eq!(rig.take(), ["text:hiOLD", "text:", "text:hiOLD", "text:hiOLD!"]);
        quiet(&mut rig);
    }

    /// What the app writes while a paste waits is written behind it and the keys before it.
    pub fn an_app_write_behind_a_paste_keeps_its_place() {
        let mut rig = open();
        copied(&mut rig, "PP");
        rig.click("text");
        rig.keys(&["a", "b"]);
        rig.take();
        let (entity, window) = (rig.view.borrow().clone().expect("view"), rig.window);
        rig.cx.update(|cx| {
            rig.host.update(cx, |app| {
                app.synthesize(window, &key(PASTE)).expect("posted");
                app.synthesize(window, &key("4")).expect("posted");
            });
            rig.host.update(cx, |app| {
                entity.update(app, |g, cx| {
                    g.text = "zzzz".into();
                    cx.notify();
                })
            });
            rig.host.draw(cx);
        });
        rig.settle();
        assert_eq!(rig.take(), ["text:abPP", "text:abPP4", "text:zzzz"]);
        assert_eq!(rig.read(|g| g.text.clone()), "zzzz");
        rig.keys(&["y"]);
        assert_eq!(rig.take(), ["text:zzzzy"]);
    }

    /// A click behind a paste puts the caret where it was made in the text as it was, and a key in
    /// another field goes there.
    pub fn a_click_behind_a_paste_keeps_its_place() {
        let mut rig = open();
        copied(&mut rig, "PP");
        rig.click("text");
        rig.keys(&["a", "b", PASTE]);
        assert_eq!(rig.take().last().map(String::as_str), Some("text:abPP"));
        let start = press(&rig, "text", 0.02, MouseButton::Left);
        rig.input([key(PASTE)].into_iter().chain(start).chain([key("x")]).collect());
        assert_eq!(rig.take(), ["text:abPPPP", "text:xabPPPP"]);
        let end = press(&rig, "text", 0.9, MouseButton::Left);
        rig.input([key("end"), key(PASTE)].into_iter().chain(end).chain([key("y")]).collect());
        assert_eq!(rig.take(), ["text:xabPPPPPP", "text:xabPPPPPPy"]);
        let other = press(&rig, "nd", 0.5, MouseButton::Left);
        rig.input([key(PASTE)].into_iter().chain(other).chain([key("z")]).collect());
        let mut log = rig.take();
        log.sort();
        assert_eq!(log, ["nd:z", "text:xabPPPPPPyPP"]);
        rig.keys(&["z"]);
        assert_eq!(rig.take(), ["nd:zz"], "the paste took no focus");
    }

    /// An owner that never answers leaves the field, and its selection, as they were.
    pub fn a_paste_without_an_answer_changes_nothing() {
        let mut rig = open();
        rig.click("text");
        rig.keys(&["a", "b"]);
        rig.take();
        rig.keys(&[ALL, PASTE]);
        assert_eq!(rig.take(), Vec::<String>::new());
        rig.keys(&["c"]);
        assert_eq!(rig.take(), ["text:c"], "the selection is still there");
        rig.keys(&[PASTE, "d"]);
        assert_eq!(rig.take(), ["text:cd"], "what was typed behind it goes in");
    }

    pub fn a_paste_into_a_field_that_is_gone_goes_nowhere() {
        let mut rig = open();
        copied(&mut rig, "late");
        rig.click("text");
        let (entity, window) = (rig.view.borrow().clone().expect("view"), rig.window);
        rig.cx.update(|cx| {
            rig.host.update(cx, |app| {
                app.synthesize(window, &key(PASTE)).expect("posted");
                app.synthesize(window, &key("x")).expect("posted");
            });
            rig.host.update(cx, |app| {
                entity.update(app, |g, cx| {
                    g.gone = true;
                    cx.notify();
                })
            });
            rig.host.draw(cx);
        });
        rig.settle();
        assert_eq!(rig.take(), Vec::<String>::new());
    }

    /// The clear button and a pick from the list replace the text, so also one that is on its way.
    pub fn a_button_behind_a_paste_replaces_its_text() {
        let mut rig = open_in(Preset::Adwaita, WindowAppearance::Light, false);
        copied(&mut rig, "PP");
        rig.click("search");
        rig.keys(&["a"]);
        rig.take();
        let clear = press(&rig, "search", clear_at(Preset::Adwaita), MouseButton::Left);
        rig.input([key(PASTE)].into_iter().chain(clear).chain([key("b")]).collect());
        assert_eq!(rig.take(), ["search:aPP", "search:", "search:b"]);
        quiet(&mut rig);
        rig.click_at("combo", 0.3, 0.5);
        rig.keys(&[PASTE, "down", "down", "enter"]);
        assert_eq!(rig.take(), ["combo:PP", "combo:Banana", "pick:1"]);
        quiet(&mut rig);
        assert_eq!(rig.read(|g| (g.search.to_string(), g.combo.to_string())), ("b".into(), "Banana".into()));
    }

    #[cfg(target_os = "linux")]
    pub fn typing_behind_a_middle_click_goes_behind_its_text() {
        let mut rig = open();
        rig.click("text");
        rig.keys(&["a", "b"]);
        rig.take();
        let item = nd_gpui::gpui::ClipboardItem::new_string("PP".into());
        rig.cx.update(|cx| cx.write_to_primary(item));
        let middle = press(&rig, "text", 0.02, MouseButton::Middle);
        rig.input(middle.into_iter().chain([key("x")]).collect());
        assert_eq!(rig.take(), ["text:PPab", "text:PPxab"]);
        // The word a double click selects behind a paste is what the middle click after it pastes.
        copied(&mut rig, "OLD");
        rig.keys(&["end"]);
        let mut word = press(&rig, "text", 0.02, MouseButton::Left);
        for part in &mut word {
            if let SyntheticInput::Pointer { click_count, .. } = part {
                *click_count = 2;
            }
        }
        let middle = press(&rig, "text", 0.02, MouseButton::Middle);
        rig.input([key(PASTE)].into_iter().chain(word).chain(middle).collect());
        assert_eq!(rig.take(), ["text:PPxabOLD", "text:PPxabOLDPPxabOLD"]);
    }

    pub fn text_area_takes_newlines() {
        let mut rig = open();
        rig.perform("area", SemanticAction::Focus).expect("focus");
        let end = if cfg!(target_os = "macos") { "cmd-down" } else { "ctrl-end" };
        rig.keys(&[end, "enter", "x"]);
        assert_eq!(rig.take(), ["area:First line\nSecond line\n", "area:First line\nSecond line\nx"]);
        quiet(&mut rig);
    }

    pub fn combo_box_completes_and_picks() {
        let mut rig = open();
        rig.click_at("combo", 0.3, 0.5);
        rig.keys(&["b"]);
        assert_eq!(rig.take(), ["combo:Banana"], "typed text completes from the options");
        rig.keys(&["down", "down", "enter"]);
        assert_eq!(rig.take(), ["combo:Banana", "pick:1"]);
        quiet(&mut rig);
    }

    pub fn nd_focus_gives_the_field_gpui_focus() {
        let mut rig = open();
        let node = rig.id("nd");
        let window = rig.window;
        let moved = rig.cx.update(|cx| rig.host.update(cx, |app| app.focus(window, node)));
        assert!(moved, "the field is focusable in nd");
        rig.settle();
        rig.keys(&["k"]);
        assert_eq!(rig.take(), ["nd:k"]);
        // A click into another field moves nd focus off this one.
        rig.click("text");
        assert_ne!(rig.host.read(|app| app.focused(window)), Some(node));
    }

    pub fn slider_drag_reports_normalised_values() {
        let mut rig = open();
        let b = rig.node("slider").bounds.expect("slider");
        let y = b.origin.y + b.size.height / 4.;
        let drag = SyntheticInput::Drag {
            from: Point { x: b.origin.x + 4., y },
            to: Point { x: b.origin.x + b.size.width * 0.5, y },
            steps: 8,
        };
        rig.input(vec![drag]);
        let log = rig.take();
        assert!(!log.is_empty(), "the drag reported");
        assert_eq!(log.last().map(String::as_str), Some("slider:0.5"), "{log:?}");
        for entry in &log {
            let v: f32 = entry.trim_start_matches("slider:").parse().expect("number");
            assert_eq!((v * 4.).fract(), 0., "{v} is on the step");
        }
        let mut dedup = log.clone();
        dedup.dedup();
        assert_eq!(dedup, log, "no value reported twice in a row");
        quiet(&mut rig);
        rig.keys(&["right"]);
        assert_eq!(rig.take(), ["slider:0.75"], "an arrow key steps the focused slider");
        rig.keys(&["end"]);
        assert_eq!(rig.take(), ["slider:1"]);
        rig.keys(&["right"]);
        assert_eq!(rig.take(), Vec::<String>::new(), "no report past the end");
    }

    pub fn select_mappings() {
        for preset in [Preset::native(), Preset::Fluent] {
            select_maps_in(preset);
        }
    }

    fn select_maps_in(preset: Preset) {
        let mut rig = open_in(preset, WindowAppearance::Light, false);
        rig.click("select");
        assert_eq!(rig.take(), Vec::<String>::new(), "a click opens the menu and picks nothing");
        rig.keys(&["down", "enter"]);
        assert_eq!(rig.take(), ["select:2"], "the open menu picks with the keyboard");
        assert_ne!(rig.node("select").expanded, Some(true), "picking with Return closes the menu");
        rig.click_at("seg", 0.83, 0.5);
        assert_eq!(rig.take(), ["seg:2"]);
        rig.keys(&["right"]);
        assert_eq!(rig.take(), ["seg:0"], "arrows wrap");
        rig.click_at("radio", 0.75, 0.5);
        assert_eq!(rig.take(), ["radio:1"]);
        rig.keys(&["left"]);
        assert_eq!(rig.take(), ["radio:0"]);
        quiet(&mut rig);
    }

    /// Icon segments: the glyph in place of the title, which still names the option, and a
    /// click on the third picks it.
    pub fn segmented_icons_pick_by_click_and_title() {
        let mut rig = open_icons();
        rig.click_at("seg", 0.83, 0.5);
        assert_eq!(rig.take(), ["seg:2"]);
        rig.perform("seg", SemanticAction::SetValue("Week".into())).expect("set by title");
        assert_eq!(rig.take(), ["seg:1"]);
        let width = rig.node("seg").bounds.expect("seg laid out").size.width;
        let titled = open().node("seg").bounds.expect("seg laid out").size.width;
        assert!(width < titled, "icons are narrower than the titles: {width} against {titled}");
    }

    fn set_adwaita_body_line(rig: &mut Rig, line: f32) {
        let mut registry = ThemeRegistry::new(Preset::Adwaita);
        let mut styles = registry.app_theme().text_styles;
        let body = &mut styles[nd_theme::TextStyle::Body];
        body.size = px(22.);
        body.line_height = px(line);
        let mut os = registry.os().clone();
        os.fonts.text_styles = Some(styles);
        registry.set_os(os);
        rig.host.backend().set_theme(registry);
        rig.settle();
    }

    pub fn adwaita_stepper_buttons_match_the_entry_at_large_text_sizes() {
        let mut rig = open_in(Preset::Adwaita, WindowAppearance::Light, false);
        for line in [27., 29.] {
            set_adwaita_body_line(&mut rig, line);
            let height = |id| rig.node(id).bounds.unwrap().size.height;
            let focus_padding = 3.;
            assert_eq!(height("stepper"), height("select") + 2. * focus_padding);
            assert_eq!(height("stepper-field"), height("text"));
        }
    }

    pub fn adwaita_emoji_controls_match_the_entry_at_large_text_sizes() {
        if !cfg!(target_os = "linux") {
            println!("skipped: the platform's own picker opens here");
            return;
        }
        let mut rig = open_in(Preset::Adwaita, WindowAppearance::Light, false);
        set_adwaita_body_line(&mut rig, 29.);
        rig.perform("area", SemanticAction::Focus).expect("focus");
        rig.keys(&["ctrl-home"]);
        let entity = rig.view.borrow().clone().expect("view");
        rig.cx.update(|cx| {
            rig.host.update(cx, |app| {
                entity.update(app, |g, cx| {
                    g.emoji_requests += 1;
                    cx.notify();
                })
            })
        });
        rig.settle();

        // The picker opens at the caret (9 px into the area) and snaps to the 8 px top margin.
        // Hover the tone button at the right of the grid so its fill is visible.
        let inset = 1. + 12.; // Popover border and padding.
        let left = rig.node("area").bounds.expect("area laid out").origin.x + 9. + inset;
        let top = 8. + inset;
        let grid_width = 8. * 36.;
        let tone = Point { x: left + grid_width - 17., y: top + 17. };
        rig.input(vec![SyntheticInput::Pointer {
            phase: PointerPhase::Move,
            at: tone,
            button: MouseButton::Left,
            click_count: 0,
        }]);

        // These are GPUI children, outside the app's semantic tree. Measure the painted
        // header between the blank strips above the controls and below them.
        let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
        let image = image::load_from_memory(&capture.png).expect("png").to_rgb8();
        let scale = image.width() as f32 / SIZE.0;
        let height = |x: f32| {
            let x = (x * scale) as u32;
            let start = ((top - 4.) * scale) as u32;
            let end = ((top + 44.) * scale) as u32;
            let background = image.get_pixel(x, start);
            let mut painted = (start..end).filter(|&y| image.get_pixel(x, y) != background);
            let first = painted.next().expect("control drawn");
            (painted.next_back().expect("control bottom") + 1 - first) as f32 / scale
        };
        assert_eq!(height(left + grid_width / 2.), 34., "nd-emoji-search");
        assert_eq!(height(tone.x), 34., "nd-emoji-tone");
    }

    pub fn stepper_and_pickers() {
        let mut fluent = open_in(Preset::Fluent, WindowAppearance::Light, false);
        fluent.click_at("stepper", increment_at(Preset::Fluent), 0.5);
        assert_eq!(fluent.take(), ["stepper:4"]);
        let mut rig = open();
        rig.click_at("stepper", increment_at(Preset::current()), 0.5);
        assert_eq!(rig.take(), ["stepper:4"]);
        rig.keys(&["up"]);
        assert_eq!(rig.take(), ["stepper:5"]);
        rig.keys(&["up"]);
        assert_eq!(rig.take(), Vec::<String>::new(), "no report past the maximum");
        rig.perform("date", SemanticAction::Focus).expect("focus");
        rig.keys(&["up"]);
        assert_eq!(rig.take(), ["date:2026-10-14T00:00:00"]);
        let select_all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
        let mut typed = vec![select_all];
        typed.extend(["2", "0", "2", "7", "-", "0", "1", "-", "0", "2", "enter"]);
        rig.keys(&typed);
        assert_eq!(rig.take(), ["date:2027-01-02T00:00:00"], "typed ISO text commits on Return");
        quiet(&mut rig);
        rig.perform("day", SemanticAction::Focus).expect("focus");
        rig.keys(&["right"]);
        rig.keys(&["down"]);
        assert_eq!(rig.take(), ["day:2026-10-14T00:00:00", "day:2026-10-21T00:00:00"]);
        rig.perform("color", SemanticAction::SetValue("#ff7800".into())).expect("set");
        assert_eq!(rig.take().len(), 1);
        assert_eq!(rig.node("color").value.as_deref(), Some("#ff7800"));
    }

    pub fn link_reports_activation() {
        let mut rig = open();
        rig.click("link");
        assert_eq!(rig.take(), ["link:https://example.com"]);
    }

    pub fn automation_set_value_reaches_the_app() {
        let mut rig = open();
        for (id, value, expected) in [
            ("text", "typed", "text:typed"),
            ("slider", "0.8", "slider:0.75"),
            ("select", "Size", "select:2"),
            ("stepper", "2", "stepper:2"),
            ("switch", "on", "switch:true"),
            ("date", "2026-12-24", "date:2026-12-24T00:00:00"),
        ] {
            rig.perform(id, SemanticAction::SetValue(value.into())).expect("set");
            assert_eq!(rig.take(), [expected]);
        }
        quiet(&mut rig);
        assert_eq!(rig.node("slider").value.as_deref(), Some("0.75"));
        assert_eq!(rig.node("text").value.as_deref(), Some("typed"));
    }

    pub fn disabled_controls_refuse() {
        let mut rig = open();
        rig.click("off");
        assert_eq!(rig.take(), Vec::<String>::new(), "a disabled checkbox ignores clicks");
        assert!(rig.perform("off", SemanticAction::Click).is_err(), "and automation");
        assert!(!rig.node("off").enabled);
        assert!(rig.perform("off", SemanticAction::Focus).is_err());
    }

    pub fn animated_progress_keeps_drawing() {
        let mut rig = open_with(WindowAppearance::Light, true);
        let spinner = rig.node("spinner").bounds.expect("spinner laid out");
        assert!(spinner.size.width > 0.);
        let busy = rig.node("busy");
        assert_eq!(busy.value, None, "indeterminate progress has no value");
        rig.settle();
    }

    /// Help under a row wraps to the room the control leaves, so the control stays inside the
    /// window however long the help runs.
    pub fn form_help_wraps_and_the_control_stays_inside() {
        let rig = open_narrow();
        let zoom = rig.node("zoom").bounds.expect("stepper laid out");
        let right = zoom.origin.x + zoom.size.width;
        assert!(right <= NARROW, "the stepper ends at {right}, past the {NARROW} wide window");
        assert!(zoom.size.width > 0. && zoom.origin.x > NARROW / 2., "the stepper sits on the row's trailing side");
    }

    /// Focused, a borderless area still draws nothing of its own on its edge or inside it: no
    /// fill, outline or focus ring. Focused, the bordered one beside it draws its ring.
    pub fn borderless_area_draws_no_chrome() {
        if crate::common::no_captures() {
            return;
        }
        let mut rig = open_pages();
        // The window's own background, and the pixels on an area's left edge and inside it.
        let probe = |rig: &Rig, id: &str| {
            let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
            let image = image::load_from_memory(&capture.png).expect("png").to_rgba8();
            let scale = image.width() as f32 / PAGES.0;
            let b = rig.node(id).bounds.unwrap_or_else(|| panic!("{id} laid out"));
            let at = |x: f32, y: f32| image.get_pixel((x * scale) as u32, (y * scale) as u32).0;
            let mid = b.origin.y + b.size.height / 2.;
            (at(4., 4.), at(b.origin.x + 1., mid), at(b.origin.x + b.size.width - 6., b.origin.y + b.size.height - 6.))
        };
        let near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| (i16::from(*x) - i16::from(y)).abs() <= 8);
        rig.perform("bare", SemanticAction::Focus).expect("focus");
        let (window, edge, inside) = probe(&rig, "bare");
        assert!(near(window, edge), "the borderless area's edge is the window's {window:?}, not {edge:?}");
        assert!(near(window, inside), "the borderless area has no fill: {inside:?} over {window:?}");
        rig.perform("boxed", SemanticAction::Focus).expect("focus");
        let (window, edge, _) = probe(&rig, "boxed");
        assert!(!near(window, edge), "the bordered area draws its focus ring ({edge:?})");
    }

    pub fn goldens() {
        // GPUI renders headless only on macOS (Metal) and Linux (wgpu); Windows captures arrive
        // with the Fluent goldens (M3).
        if crate::common::no_captures() {
            return;
        }
        for (scheme, appearance) in [("light", WindowAppearance::Light), ("dark", WindowAppearance::Dark)] {
            let rig = open_with(appearance, false);
            let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
            compare(scheme, &capture.png);
        }
        // The open menu with the keyboard on its second row, and the focus ring on its button:
        // libadwaita's popover edge, shadows, 32 px rows and 10% highlight.
        if cfg!(target_os = "linux") {
            for (scheme, appearance) in [("menu-light", WindowAppearance::Light), ("menu-dark", WindowAppearance::Dark)]
            {
                let mut rig = open_with(appearance, false);
                rig.click("select");
                rig.keys(&["down"]);
                let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
                compare(scheme, &capture.png);
            }
        }
        // The Windows skin drawn off Windows (what `ND_PRESET=fluent` shows), so it is checked
        // without a Windows machine.
        {
            for (scheme, appearance) in
                [("fluent-light", WindowAppearance::Light), ("fluent-dark", WindowAppearance::Dark)]
            {
                let rig = open_in(Preset::Fluent, appearance, false);
                let capture = rig.host.job(|app| app.capture(rig.window)).expect("capture");
                compare(scheme, &capture.png);
            }
        }
    }

    /// Per channel, out of 255: antialiasing drifts by a few levels.
    const CHANNEL_TOLERANCE: i16 = 24;
    /// Share of pixels allowed past the channel tolerance.
    const PIXEL_TOLERANCE: f64 = 0.004;

    fn golden(scheme: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("tests/goldens/{}/forms-{scheme}.png", std::env::consts::OS))
    }

    fn compare(scheme: &str, png: &[u8]) {
        let path = golden(scheme);
        if std::env::var_os("ND_UPDATE_GOLDENS").is_some_and(|v| v == "1") {
            std::fs::create_dir_all(path.parent().expect("dir")).expect("goldens dir");
            std::fs::write(&path, png).expect("write golden");
            println!("recorded {}", path.display());
            return;
        }
        let expected = match image::open(&path) {
            Ok(image) => image.to_rgba8(),
            Err(e) => {
                let _ = std::fs::write(path.with_extension("actual.png"), png);
                panic!("{}: {e} (record with ND_UPDATE_GOLDENS=1)", path.display())
            }
        };
        let actual = image::load_from_memory(png).expect("png").to_rgba8();
        let fail = |why: String| {
            let out = path.with_extension("actual.png");
            std::fs::write(&out, png).expect("write actual");
            panic!("{scheme}: {why}; wrote {}", out.display());
        };
        if expected.dimensions() != actual.dimensions() {
            fail(format!("size {:?} != golden {:?}", actual.dimensions(), expected.dimensions()));
        }
        let off = expected
            .pixels()
            .zip(actual.pixels())
            .filter(|(a, b)| a.0.iter().zip(b.0.iter()).any(|(x, y)| (*x as i16 - *y as i16).abs() > CHANNEL_TOLERANCE))
            .count();
        let share = off as f64 / f64::from(expected.width() * expected.height());
        if share > PIXEL_TOLERANCE {
            fail(format!("{:.2}% of pixels differ", share * 100.));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tests: Vec<(&str, fn())> = vec![
        ("forms::checkbox_click_and_space_toggle", forms::checkbox_click_and_space_toggle),
        (
            "forms::access_keys_toggle_and_focus_the_first_control",
            forms::access_keys_toggle_and_focus_the_first_control,
        ),
        ("forms::switch_click_and_space_toggle", forms::switch_click_and_space_toggle),
        ("forms::fluent_switch_knob_is_centred", forms::fluent_switch_knob_is_centred),
        ("forms::a_click_draws_no_focus_ring", forms::a_click_draws_no_focus_ring),
        ("forms::typing_arrives_as_text_changed", forms::typing_arrives_as_text_changed),
        ("forms::a_burst_ends_as_single_keys_do", forms::a_burst_ends_as_single_keys_do),
        ("forms::an_app_that_answers_late_loses_no_key", forms::an_app_that_answers_late_loses_no_key),
        (
            "forms::a_late_app_and_the_field_end_with_the_same_text",
            forms::a_late_app_and_the_field_end_with_the_same_text,
        ),
        (
            "forms::an_answer_counts_only_for_the_edit_the_field_is_at",
            forms::an_answer_counts_only_for_the_edit_the_field_is_at,
        ),
        (
            "forms::what_is_typed_between_two_late_answers_stays_where_it_is",
            forms::what_is_typed_between_two_late_answers_stays_where_it_is,
        ),
        (
            "forms::a_text_of_the_apps_own_replaces_what_it_has_not_heard_of",
            forms::a_text_of_the_apps_own_replaces_what_it_has_not_heard_of,
        ),
        ("forms::undo_stops_at_a_submit", forms::undo_stops_at_a_submit),
        (
            "forms::a_late_answer_counts_for_every_way_to_make_the_text",
            forms::a_late_answer_counts_for_every_way_to_make_the_text,
        ),
        (
            "forms::an_edit_or_a_submit_is_of_the_text_it_was_made_on",
            forms::an_edit_or_a_submit_is_of_the_text_it_was_made_on,
        ),
        (
            "forms::a_caret_at_the_end_of_a_replaced_text_goes_to_the_end_of_the_new_one",
            forms::a_caret_at_the_end_of_a_replaced_text_goes_to_the_end_of_the_new_one,
        ),
        (
            "forms::undo_goes_on_across_an_answer_that_changes_the_text",
            forms::undo_goes_on_across_an_answer_that_changes_the_text,
        ),
        ("forms::random_bursts_end_as_single_keys_do", forms::random_bursts_end_as_single_keys_do),
        ("forms::an_action_can_submit_a_field", forms::an_action_can_submit_a_field),
        ("forms::an_app_write_replaces_the_text", forms::an_app_write_replaces_the_text),
        ("forms::secure_and_search_fields", forms::secure_and_search_fields),
        (
            "forms::a_submit_behind_a_paste_empties_the_field_for_what_follows",
            forms::a_submit_behind_a_paste_empties_the_field_for_what_follows,
        ),
        ("forms::a_paste_behind_a_held_cut_pastes_the_cut", forms::a_paste_behind_a_held_cut_pastes_the_cut),
        ("forms::a_paste_of_files_is_one_event_in_its_place", forms::a_paste_of_files_is_one_event_in_its_place),
        (
            "forms::files_that_cannot_be_read_hold_the_message_back",
            forms::files_that_cannot_be_read_hold_the_message_back,
        ),
        (
            "forms::a_requested_submit_waits_for_the_paste_in_front_of_it",
            forms::a_requested_submit_waits_for_the_paste_in_front_of_it,
        ),
        (
            "forms::a_field_that_takes_no_files_gets_the_text_of_the_copy",
            forms::a_field_that_takes_no_files_gets_the_text_of_the_copy,
        ),
        ("forms::an_app_write_behind_a_paste_keeps_its_place", forms::an_app_write_behind_a_paste_keeps_its_place),
        ("forms::typing_behind_a_paste_goes_behind_its_text", forms::typing_behind_a_paste_goes_behind_its_text),
        ("forms::a_click_behind_a_paste_keeps_its_place", forms::a_click_behind_a_paste_keeps_its_place),
        ("forms::a_paste_without_an_answer_changes_nothing", forms::a_paste_without_an_answer_changes_nothing),
        (
            "forms::a_paste_into_a_field_that_is_gone_goes_nowhere",
            forms::a_paste_into_a_field_that_is_gone_goes_nowhere,
        ),
        ("forms::a_button_behind_a_paste_replaces_its_text", forms::a_button_behind_a_paste_replaces_its_text),
        #[cfg(target_os = "linux")]
        (
            "forms::typing_behind_a_middle_click_goes_behind_its_text",
            forms::typing_behind_a_middle_click_goes_behind_its_text,
        ),
        ("forms::text_area_takes_newlines", forms::text_area_takes_newlines),
        ("forms::combo_box_completes_and_picks", forms::combo_box_completes_and_picks),
        ("forms::nd_focus_gives_the_field_gpui_focus", forms::nd_focus_gives_the_field_gpui_focus),
        ("forms::slider_drag_reports_normalised_values", forms::slider_drag_reports_normalised_values),
        ("forms::select_mappings", forms::select_mappings),
        ("forms::segmented_icons_pick_by_click_and_title", forms::segmented_icons_pick_by_click_and_title),
        (
            "forms::adwaita_stepper_buttons_match_the_entry_at_large_text_sizes",
            forms::adwaita_stepper_buttons_match_the_entry_at_large_text_sizes,
        ),
        (
            "forms::adwaita_emoji_controls_match_the_entry_at_large_text_sizes",
            forms::adwaita_emoji_controls_match_the_entry_at_large_text_sizes,
        ),
        ("forms::stepper_and_pickers", forms::stepper_and_pickers),
        ("forms::link_reports_activation", forms::link_reports_activation),
        ("forms::automation_set_value_reaches_the_app", forms::automation_set_value_reaches_the_app),
        ("forms::disabled_controls_refuse", forms::disabled_controls_refuse),
        ("forms::animated_progress_keeps_drawing", forms::animated_progress_keeps_drawing),
        ("forms::form_help_wraps_and_the_control_stays_inside", forms::form_help_wraps_and_the_control_stays_inside),
        ("forms::borderless_area_draws_no_chrome", forms::borderless_area_draws_no_chrome),
        ("forms::goldens", forms::goldens),
    ];
    harness(&args, &tests);
}

/// The libtest command line, enough for `cargo test` and nextest (as `headless.rs`).
fn harness(args: &[String], tests: &[(&str, fn())]) {
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--list") {
        if !has("--ignored") {
            for (name, _) in tests {
                println!("{name}: test");
            }
        }
        return;
    }
    if has("--ignored") {
        return;
    }
    let exact = has("--exact");
    let mut skip = false;
    let filters: Vec<&String> = args
        .iter()
        .filter(|a| {
            if std::mem::take(&mut skip) {
                return false;
            }
            if matches!(a.as_str(), "--format" | "--test-threads" | "--color" | "--skip" | "-Z") {
                skip = true;
            }
            !a.starts_with('-')
        })
        .collect();
    let mut failed = 0;
    for (name, test) in tests {
        let selected =
            filters.is_empty() || filters.iter().any(|f| if exact { *f == name } else { name.contains(f.as_str()) });
        if !selected {
            continue;
        }
        match std::panic::catch_unwind(*test) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    if failed > 0 {
        std::process::exit(101);
    }
}
