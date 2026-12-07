//! One screen per family a phone app leans on: controls, a long list, a settings form, under a
//! tab bar. The same tree runs on a desktop.

use nd::prelude::*;

pub struct Mobile {
    tab: SharedString,
    wifi: bool,
    remember: bool,
    volume: f32,
    copies: f64,
    range: usize,
    taps: u32,
    toasts: Vec<Toast>,
    rows: ListState<u32>,
}

impl Mobile {
    fn controls(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .gap_3()
            .p(px(16.))
            .child(toolbar().title("Controls").item(button("alert", "Alert").on_click(cx.listener(
                |_, _: &ClickEvent, window, cx| {
                    let alert = Alert::new("Delete this draft?")
                        .message("It cannot be recovered.")
                        .destructive("Delete")
                        .cancel("Cancel");
                    window.alert(cx, alert, |_, _| {});
                },
            ))))
            .child(button("tap", format!("Tapped {} times", self.taps)).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.taps += 1;
                    cx.notify();
                },
            )))
            .child(button("toast", "Show a toast").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.toasts.push(toast(format!("t{}", this.taps), "Saved to Drafts").action("Undo"));
                cx.notify();
            })))
            .child(switch("wifi").label("Wi-Fi").checked(self.wifi).on_toggle(cx.listener(
                |this, e: &Toggled, _, cx| {
                    this.wifi = e.checked;
                    cx.notify();
                },
            )))
            .child(checkbox("remember", "Remember me").checked(self.remember).on_toggle(cx.listener(
                |this, e: &Toggled, _, cx| {
                    this.remember = e.checked;
                    cx.notify();
                },
            )))
            .child(slider("volume", self.volume).label("Volume").on_change(cx.listener(
                |this, e: &SliderChanged, _, cx| {
                    this.volume = e.value;
                    cx.notify();
                },
            )))
            .child(stepper("copies", self.copies).range(0. ..=10.).label("Copies").on_change(cx.listener(
                |this, e: &StepperChanged, _, cx| {
                    this.copies = e.value;
                    cx.notify();
                },
            )))
            .child(segmented("range", ["Day", "Week", "Month"]).selected(self.range))
            .child(select("size", ["Small", "Medium", "Large"]).selected(1).label("Size"))
            .child(text_field("name").placeholder("Name"))
            .child(progress(Some(self.volume)).label("Volume"))
            .child(
                toast_overlay("toasts").toasts(self.toasts.clone()).on_dismiss(cx.listener(
                    |this, e: &ToastDismissed, _, cx| {
                        this.toasts.retain(|t| t.id != e.id);
                        cx.notify();
                    },
                )),
            )
    }

    fn inbox(&self) -> impl IntoElement {
        v_flex().size_full().child(toolbar().title("Inbox")).child(
            list("rows", &self.rows, |row: u32, _, _| {
                div().w_full().h(px(44.)).px(px(16.)).flex().items_center().child(format!("Message {row}"))
            })
            .selection(Selection::Single)
            .row_actions(|_: u32, _| {
                RowActions::new()
                    .trailing(row_action("Delete").icon("trash").destructive())
                    .leading(row_action("Pin").icon("pin"))
            })
            .size_full(),
        )
    }

    fn settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        form()
            .title("Settings")
            .child(
                form_section()
                    .title("Network")
                    .footer("Joins known networks automatically.")
                    .child(switch_row("wifi-row", "Wi-Fi").checked(self.wifi).on_toggle(cx.listener(
                        |this, e: &Toggled, _, cx| {
                            this.wifi = e.checked;
                            cx.notify();
                        },
                    )))
                    .child(form_row("Version").child(label(env!("CARGO_PKG_VERSION")))),
            )
            .child(form_section().title("General").child(navigation_row("about", "About", |_, _, _| {})))
    }
}

impl Render for Mobile {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        tab_view("tabs")
            .size_full()
            .selected(self.tab.clone())
            .on_select(cx.listener(|this, e: &TabChanged, _, cx| {
                this.tab = e.id.clone();
                cx.notify();
            }))
            .tab(tab_page("controls", "Controls").icon(Icon::House).child(self.controls(cx)))
            .tab(tab_page("inbox", "Inbox").icon(Icon::Inbox).child(self.inbox()))
            .tab(tab_page("settings", "Settings").icon(Icon::Settings).child(self.settings(cx)))
    }
}

pub fn app() -> Application {
    Application::new(nd::manifest!())
}

pub fn open(cx: &mut App) -> WindowHandle<Mobile> {
    cx.open_window(WindowOptions::main("main").title("Mobile"), |_window, cx| {
        cx.new(|cx| {
            let mut rows = ListState::new(cx);
            rows.set_items(0..2_000u32, cx);
            Mobile {
                tab: "controls".into(),
                wifi: true,
                remember: false,
                volume: 0.6,
                copies: 2.,
                range: 1,
                taps: 0,
                toasts: Vec::new(),
                rows,
            }
        })
    })
}

#[cfg(target_os = "android")]
nd::android_main!(|| app().run(|cx| {
    open(cx);
}));
