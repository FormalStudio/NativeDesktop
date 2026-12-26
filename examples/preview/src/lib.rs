//! A folder beside its preview: the pane shows the selected file, and Space opens it in a
//! preview window that steps through the folder. `PREVIEW_DIR` names a folder to show in place
//! of the files that come with the example.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use nd::prelude::*;
use nd::preview::{Content, Data, Event, Form, Item, ItemAction, Kind, OPEN, PosterTask, Preview, kind_of};

actions!(preview, [Look]);

const FILES: &str = "Files";

fn bundled() -> Vec<Item> {
    macro_rules! files {
        ($($name:literal: $kind:literal),+) => {
            vec![$((
                $name,
                $kind,
                &include_bytes!(concat!("../files/", $name))[..],
            )),+]
        };
    }
    files!["route.svg": "SVG image", "notes.md": "Markdown", "heights.csv": "Table", "pace.rs": "Rust source"]
        .into_iter()
        .map(|(name, kind, bytes)| {
            let data = Data::Bytes { key: format!("bundled/{name}"), bytes: Arc::from(bytes) };
            Item::new(name, name, Content::Ready(data)).facts([kind.to_owned(), format!("{} bytes", bytes.len())])
        })
        .collect()
}

fn folder(path: PathBuf) -> Vec<Item> {
    let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
    let mut paths: Vec<PathBuf> = entries.map(|e| e.path()).filter(|p| p.is_file()).collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let size = path.metadata().map_or(0, |m| m.len());
            Item::file(path).facts([format!("{size} bytes")])
        })
        .collect()
}

pub struct Files {
    items: Vec<Item>,
    selected: SharedString,
    // docs:begin state
    pane: Entity<Preview>,
    window: Entity<Preview>,
    // docs:end state
    poster: Option<PosterTask>,
}

impl Files {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let items = std::env::var_os("PREVIEW_DIR").map_or_else(bundled, |dir| folder(dir.into()));
        // docs:begin new
        let pane = cx.new(|cx| Preview::new(Form::Pane, cx));
        let window = cx.new(|cx| Preview::new(Form::Window, cx));
        let me = cx.weak_entity();
        window.update(cx, |p, cx| {
            p.set_actions([ItemAction::copy(), ItemAction::open(None)], cx);
            p.on_event(move |event, cx| {
                let _ = me.update(cx, |files, cx| files.heard(event, cx));
            });
        });
        // docs:end new
        let selected = items.first().map(|i| i.id.clone()).unwrap_or_default();
        let mut this = Self { items, selected: SharedString::default(), pane, window, poster: None };
        this.select(selected, cx);
        this
    }

    // docs:begin select
    fn select(&mut self, id: SharedString, cx: &mut Context<Self>) {
        if self.selected == id {
            return;
        }
        let item = self.items.iter().find(|i| i.id == id).cloned();
        self.poster = item.as_ref().and_then(|item| Self::poster(item, cx));
        self.pane.update(cx, |p, cx| p.set_items(item, cx));
        self.selected = id;
        cx.notify();
    }
    // docs:end select

    // docs:begin poster
    /// A video's own picture stands in for it where it does not play: beside the current item.
    fn poster(item: &Item, cx: &mut Context<Self>) -> Option<PosterTask> {
        let Content::Ready(data) = &item.content else { return None };
        if kind_of(&item.name, &item.mime, &[]) != Kind::Video || item.stand_in.is_some() {
            return None;
        }
        let (me, id) = (cx.weak_entity(), item.id.clone());
        Some(nd::preview::poster(data.clone(), Duration::ZERO, 1024, move |poster, cx| {
            let Ok(poster) = poster else { return };
            let _ = me.update(cx, |files, cx| {
                if let Some(item) = files.items.iter_mut().find(|i| i.id == id) {
                    item.stand_in = Some(poster.image(format!("poster/{id}")));
                    item.pixels = Some(poster.film);
                    item.duration = poster.duration;
                    let items = files.items.clone();
                    files.window.update(cx, |p, cx| {
                        if p.window_id().is_some() {
                            p.set_items(items, cx);
                        }
                    });
                }
            });
        }))
    }
    // docs:end poster

    // docs:begin events
    fn heard(&mut self, event: &Event, cx: &mut Context<Self>) {
        match event {
            Event::Current(id) => self.select(id.clone(), cx),
            Event::Action { item, action } if action == OPEN => {
                if let Some(Data::Path(path)) = self.data(item) {
                    let _ = nd::system::open_path(path);
                }
            }
            Event::Action { item, action } => {
                if let Some(Data::Path(path)) = self.data(item) {
                    nd::clipboard::write_text(cx, path.display().to_string());
                    self.window.update(cx, |p, cx| p.confirm(action, "Copied", cx));
                }
            }
            Event::Retry(_) | Event::Arrow(_) | Event::Changed(_) | Event::CannotPlay(_) | Event::Close => {}
        }
    }
    // docs:end events

    fn data(&self, id: &SharedString) -> Option<&Data> {
        match &self.items.iter().find(|i| i.id == *id)?.content {
            Content::Ready(data) => Some(data),
            _ => None,
        }
    }

    // docs:begin open
    fn look(&mut self, _: &Look, window: &mut Window, cx: &mut Context<Self>) {
        let (items, selected) = (self.items.clone(), self.selected.clone());
        self.window.update(cx, |p, cx| {
            p.set_items(items, cx);
            p.show(&selected, cx);
        });
        nd::preview::open(&self.window, window.id(), cx);
    }
    // docs:end open
}

impl Render for Files {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = source_list("files")
            .nodes(self.items.iter().map(|i| source_node(i.id.clone(), i.name.clone()).icon(Icon::File)))
            .selected(self.selected.clone())
            .on_select(cx.listener(|this, e: &SourceSelected, _, cx| this.select(e.id.clone(), cx)));
        scaffold()
            .key_context(FILES)
            .on_action(cx.listener(Self::look))
            .toolbar(toolbar().title("Files").flexible_space().item(button("look", "Preview").dispatch(Look)))
            .sidebar(sidebar().child(list))
            // docs:begin pane
            .content(div().size_full().child(self.pane.clone()))
        // docs:end pane
    }
}

pub fn app() -> Application {
    Application::new(nd::manifest!())
}

pub fn open(cx: &mut App) -> WindowHandle<Files> {
    cx.bind_keys([KeyBinding::new("space", Look, Some(FILES))]);
    let options = WindowOptions::main("files").title("Files").size(size(px(1100.), px(720.)));
    cx.open_window(options, |_, cx| cx.new(Files::new))
}
