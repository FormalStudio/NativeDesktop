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

/// Every control in a form that says something about it.
struct Noted {
    error: bool,
}

/// The controls of [`Noted`], by accessible name.
const NOTED: [&str; 16] = [
    "Name",
    "Password",
    "Find",
    "Notes",
    "City",
    "Agree",
    "Wi-Fi",
    "Kind",
    "Size",
    "Side",
    "Level",
    "Count",
    "Born",
    "Tint",
    "Read more",
    "Go",
];

impl Render for Noted {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let controls: [AnyElement; NOTED.len()] = [
            v_flex()
                .child(div().hidden().child(text_field("absent").label("Absent")))
                .child(div().invisible().child(text_field("blank").label("Blank")))
                .child(nd_components::form_row("Row").hidden().child(text_field("gone").label("Gone")))
                .child(nd_components::form_row("Row").invisible().child(text_field("clear").label("Clear")))
                .child(text_field("name").label("Name"))
                .into_any_element(),
            secure_field("password").label("Password").into_any_element(),
            text_field("find").search().label("Find").into_any_element(),
            text_area("notes").label("Notes").into_any_element(),
            combo_box("city", ["Las Palmas"]).label("City").into_any_element(),
            checkbox("agree", "Agree").into_any_element(),
            switch("wifi").label("Wi-Fi").into_any_element(),
            select("kind", ["Kind A", "Kind B"]).label("Kind").into_any_element(),
            segmented("size", ["Small", "Large"]).label("Size").into_any_element(),
            radio_group("side", ["Left", "Right"]).label("Side").into_any_element(),
            slider("level", 0.5).label("Level").into_any_element(),
            stepper("count", 1.).label("Count").into_any_element(),
            date_picker("born", CivilDateTime::date(2026, 10, 13)).label("Born").into_any_element(),
            color_well("tint", rgb(0x3584e4).into()).label("Tint").into_any_element(),
            link("more", "Read more").into_any_element(),
            button("go", "Go").into_any_element(),
        ];
        let error = |name: &str| self.error.then(|| format!("Wrong {name}"));
        let fields = NOTED.iter().zip(controls).map(|(name, control)| {
            form_field(format!("{name} field")).help(format!("About {name}")).error(error(name)).control(control)
        });
        v_flex()
            .children(fields)
            .child(nd_components::form_row("Row").help("About the row").child(switch("row").label("In a row")))
            .child(
                form_field("Off field")
                    .help("About Off")
                    .error(error("Off"))
                    .control(button("off", "Off").disabled(true)),
            )
            .child(switch("bare").label("Bare"))
    }
}

/// What a screen reader reads of [`Noted`]: each named node's description, and whether it is invalid.
fn noted(preset: Preset, error: bool) -> std::collections::HashMap<String, (Option<String>, bool)> {
    let mut cx = headless();
    let mut window = None;
    let host = cx.update(|cx| {
        GpuiHost::builder().quit_when_empty(false).start(cx, |app| {
            let options = WindowOptions::main("noted").size(size(px(680.), px(1600.)));
            window = Some(app.open_window(options, |_, cx| cx.new(|_| Noted { error })).id());
        })
    });
    host.backend().set_theme(ThemeRegistry::new(preset));
    settle(&mut cx, &host);
    let handle = host.window_handle(window.expect("window")).expect("handle");
    cx.update(|cx| handle.update(cx, |_, window, _| window.activate_a11y())).expect("window");
    settle(&mut cx, &host);
    let json = cx.update(|cx| handle.update(cx, |_, window, _| window.debug_a11y_tree_json()));
    let tree: serde_json::Value = serde_json::from_str(&json.expect("window").expect("a tree")).expect("JSON");
    let nodes = tree["nodes"].as_object().expect("nodes").values().map(|n| &n["aria"]);
    nodes
        .filter_map(|aria| {
            let said = aria["description"].as_str().map(str::to_owned);
            Some((aria["label"].as_str()?.to_owned(), (said, aria["invalid"] == "True")))
        })
        .collect()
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

    pub fn a_form_describes_its_controls_to_a_screen_reader() {
        for preset in [Preset::Adwaita, Preset::Fluent, Preset::MacOs] {
            let (help, wrong) = (noted(preset, false), noted(preset, true));
            for name in NOTED.into_iter().chain(["Off"]) {
                assert_eq!(help[name], (Some(format!("About {name}")), false), "{name} in {preset:?}");
                assert_eq!(wrong[name], (Some(format!("Wrong {name}")), true), "{name} in {preset:?}");
            }
            for said in [help, wrong] {
                assert_eq!(said["In a row"], (Some("About the row".into()), false), "{preset:?}");
                assert_eq!(said["Bare"], (None, false), "{preset:?}");
                // The options of a group and the buttons of a stepper leave it to the control.
                assert_eq!(said["Small"], (None, false), "{preset:?}");
                assert_eq!(said["Left"], (None, false), "{preset:?}");
                for hidden in ["Absent", "Blank", "Gone", "Clear"] {
                    assert_eq!(said.get(hidden), None, "{hidden} in {preset:?}");
                }
            }
        }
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
        (
            "forms::a_form_describes_its_controls_to_a_screen_reader",
            forms::a_form_describes_its_controls_to_a_screen_reader,
        ),
        ("forms::switch_click_and_space_toggle", forms::switch_click_and_space_toggle),
        ("forms::fluent_switch_knob_is_centred", forms::fluent_switch_knob_is_centred),
        ("forms::a_click_draws_no_focus_ring", forms::a_click_draws_no_focus_ring),
        ("forms::typing_arrives_as_text_changed", forms::typing_arrives_as_text_changed),
        ("forms::an_app_write_replaces_the_text", forms::an_app_write_replaces_the_text),
        ("forms::secure_and_search_fields", forms::secure_and_search_fields),
        (
            "forms::a_submit_behind_a_paste_empties_the_field_for_what_follows",
            forms::a_submit_behind_a_paste_empties_the_field_for_what_follows,
        ),
        ("forms::a_paste_behind_a_held_cut_pastes_the_cut", forms::a_paste_behind_a_held_cut_pastes_the_cut),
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
