//! One screen per family a phone app leans on, under a tab bar: controls and overlays, a long
//! list, a mailbox with a sidebar and an inspector, and a settings form. The same tree runs on a
//! desktop.

use nd::prelude::*;

actions!(mobile, [Archive, Flag, OpenPalette]);

/// A small picture for the image view, bundled so the app needs no network.
const COVER: &[u8] = include_bytes!("../assets/cover.png");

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
    sheet: bool,
    popover: bool,
    palette: bool,
    query: SharedString,
    due: CivilDateTime,
    tint: Hsla,
    notes: SharedString,
    search: Entity<TextFieldState>,
    folder: SharedString,
    inspector: bool,
    last: SharedString,
}

impl Mobile {
    fn controls(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .overflow_y_scroll()
            .gap_3()
            .p(px(16.))
            .child(
                toolbar()
                    .title("Controls")
                    .item(button("alert", "Alert").on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                        let alert = Alert::new("Delete this draft?")
                            .message("It cannot be recovered.")
                            .destructive("Delete")
                            .cancel("Cancel");
                        window.alert(cx, alert, |_, _| {});
                    })))
                    .item(menu_button("more", Icon::Ellipsis, |menu, _, _| {
                        menu.item("Archive", Archive).item("Flag", Flag).separator().item("Commands", OpenPalette)
                    })),
            )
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
            .child(progress(Some(self.volume)).label("Volume"))
            .child(date_picker("due", self.due).label("Due").on_change(cx.listener(|this, e: &DateChanged, _, cx| {
                this.due = e.value;
                cx.notify();
            })))
            .child(color_well("tint", self.tint).label("Tint").on_change(cx.listener(
                |this, e: &ColorChanged, _, cx| {
                    this.tint = e.color;
                    cx.notify();
                },
            )))
            .child(
                h_flex()
                    .gap_3()
                    .child(button("sheet", "Sheet").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.sheet = true;
                        cx.notify();
                    })))
                    .child(
                        div()
                            .child(button("popover", "Popover").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.popover = true;
                                cx.notify();
                            })))
                            .children(self.popover.then(|| {
                                popover("details")
                                    .on_dismiss(cx.listener(|this, _: &Dismissed, _, cx| {
                                        this.popover = false;
                                        cx.notify();
                                    }))
                                    .child(v_flex().p(px(16.)).child("Shared with 3 people"))
                            })),
                    )
                    .child(button("palette", "Commands").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.palette = true;
                        cx.notify();
                    }))),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        image(ImageSource::bytes("cover", COVER)).id("cover").alt("Cover").size(px(64.)).rounded_lg(),
                    )
                    .child(
                        canvas(|bounds, painter, _| {
                            let center = bounds.center();
                            painter.fill_circle(center, px(24.), hsla(0.6, 0.7, 0.5, 1.));
                            painter.stroke_rect(bounds, px(12.), px(1.), hsla(0., 0., 0.5, 0.5));
                        })
                        .id("canvas")
                        .size(px(64.)),
                    )
                    .child(text(self.last.clone()).text_color(cx.theme().text.secondary)),
            )
            .child(secure_field("password").placeholder("Password").label("Password"))
            .child(search_field("search", &self.search).label("Search"))
            .child(
                text_area("notes").text(self.notes.clone()).placeholder("Notes").label("Notes").min_lines(3).on_change(
                    cx.listener(|this, e: &TextChanged, _, cx| {
                        this.notes = e.text.clone();
                        cx.notify();
                    }),
                ),
            )
            .child(text_field("name").placeholder("Name"))
            .child(
                command_palette("palette")
                    .open(self.palette)
                    .placeholder("Search commands")
                    .query(self.query.clone())
                    .items(["Archive", "Flag", "New list"].map(|t| palette_item(t, t)))
                    .on_query_change(cx.listener(|this, e: &PaletteQueryChanged, _, cx| {
                        this.query = e.text.clone();
                        cx.notify();
                    }))
                    .on_activate(cx.listener(|this, e: &PaletteActivated, _, cx| {
                        this.palette = false;
                        this.last = e.id.clone();
                        cx.notify();
                    }))
                    .on_cancel(cx.listener(|this, _: &PaletteCancelled, _, cx| {
                        this.palette = false;
                        cx.notify();
                    })),
            )
            .children(self.sheet.then(|| {
                panel("sheet-panel")
                    .on_dismiss(cx.listener(|this, _: &Dismissed, _, cx| {
                        this.sheet = false;
                        cx.notify();
                    }))
                    .child(v_flex().p(px(20.)).gap_3().child(text("New list").text_size(px(20.))).child(
                        button("sheet-done", "Done").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.sheet = false;
                            cx.notify();
                        })),
                    ))
            }))
            .child(toast_overlay("toasts").toasts(self.toasts.clone()).on_dismiss(cx.listener(
                |this, e: &ToastDismissed, _, cx| {
                    this.toasts.retain(|t| t.id != e.id);
                    cx.notify();
                },
            )))
    }

    fn inbox(&self) -> impl IntoElement {
        v_flex().size_full().child(toolbar().title("Inbox").item(search_field("inbox-search", &self.search))).child(
            list("rows", &self.rows, |row: u32, _, _| {
                div()
                    .w_full()
                    .h(px(44.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .child(format!("Message {row}"))
                    .context_menu(|menu, _, _| menu.item("Archive", Archive).item_destructive("Flag", Flag))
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

    fn mail(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let folders = ["Inbox", "Drafts", "Sent", "Archive"];
        let mut nodes = vec![source_section("mailboxes", "Mailboxes")];
        for f in folders {
            nodes.push(source_node(f, f).parent("mailboxes").icon(Icon::Inbox));
        }
        scaffold()
            .toolbar(toolbar().title(self.folder.clone()).item(button("info", "Info").on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.inspector = !this.inspector;
                    cx.notify();
                },
            ))))
            .sidebar(sidebar().child(source_tree("folders").nodes(nodes).selected(self.folder.clone()).on_select(
                cx.listener(|this, e: &SourceSelected, _, cx| {
                    this.folder = e.id.clone();
                    cx.notify();
                }),
            )))
            .content(
                v_flex()
                    .size_full()
                    .p(px(16.))
                    .gap_2()
                    .child(text(format!("{} is empty", self.folder)).text_size(px(22.)))
                    .child(text("Messages you file here show up in this list.")),
            )
            .inspector(
                inspector()
                    .collapsed(!self.inspector)
                    .on_collapse_change(cx.listener(|this, e: &PaneCollapsed, _, cx| {
                        this.inspector = !e.collapsed;
                        cx.notify();
                    }))
                    .child(v_flex().p(px(16.)).gap_2().child(text("Details")).child(text("4 mailboxes"))),
            )
    }

    // docs:begin settings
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
    // docs:end settings
}

// docs:begin tabs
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
            .tab(tab_page("mail", "Mail").icon(Icon::Mail).child(self.mail(cx)))
            .tab(tab_page("settings", "Settings").icon(Icon::Settings).child(self.settings(cx)))
            .on_action(cx.listener(|this, _: &Archive, _, cx| {
                this.last = "Archived".into();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Flag, _, cx| {
                this.last = "Flagged".into();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenPalette, _, cx| {
                this.palette = true;
                cx.notify();
            }))
    }
}
// docs:end tabs

pub fn app() -> Application {
    Application::new(nd::manifest!())
}

pub fn open(cx: &mut App) -> WindowHandle<Mobile> {
    cx.open_window(WindowOptions::main("main").title("Mobile"), |_window, cx| {
        cx.new(|cx| {
            let mut rows = ListState::new(cx);
            rows.set_items(0..2_000u32, cx);
            let search = cx.new(|_| TextFieldState::default().placeholder("Search"));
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
                sheet: false,
                popover: false,
                palette: false,
                query: SharedString::default(),
                due: CivilDateTime::date(2026, 12, 7),
                tint: hsla(0.6, 0.7, 0.5, 1.),
                notes: SharedString::default(),
                search,
                folder: "Inbox".into(),
                inspector: false,
                last: SharedString::default(),
            }
        })
    })
}

// docs:begin android
#[cfg(target_os = "android")]
nd::android_main!(|| app().run(|cx| {
    open(cx);
}));
// docs:end android
