//! The pictures of a drawn menu's items. An icon theme lookup reads the disk, so it runs on a
//! worker, and what it found is kept for the next menu to show in its first frame.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use futures::channel::oneshot;
use nd_components::{DecodeRequest, ImageFit, ImagePipeline, ImageSource, MenuImage, MenuItem};
use nd_gpui::gpui::{self, RenderImage, Task};

use crate::media::image::Picture;
use crate::overlay::MenuOverlay;
use crate::render::Build;

/// What each icon was found to be at a size in device pixels.
pub(crate) type Found = Rc<RefCell<HashMap<(MenuImage, u32), DecodeRequest>>>;

/// The pictures of an open menu.
pub(crate) type Pictures = RefCell<HashMap<MenuImage, Slot>>;

#[derive(Default)]
pub(crate) struct Slot {
    picture: Rc<RefCell<Picture>>,
    /// The lookup made for this menu, and the size it was for.
    lookup: Option<(u32, Task<()>)>,
}

impl Build<'_> {
    /// The pictures of the items on show, asking for the ones still to come.
    pub(crate) fn menu_pictures(
        &self,
        menu: &MenuOverlay,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> HashMap<MenuImage, Arc<RenderImage>> {
        let scale = window.scale_factor();
        // The exact size in device pixels: a coarser decode scaled down by the GPU blurs an icon.
        let side = (MenuImage::SIZE * scale).ceil() as u32;
        let request = move |source: ImageSource| DecodeRequest {
            width: side,
            height: side,
            ..DecodeRequest::at(source, MenuImage::SIZE, MenuImage::SIZE, scale, ImageFit::Contain)
        };
        let app = self.backend.state.borrow().app.clone();
        let mut pictures = menu.pictures.borrow_mut();
        let mut shown = HashMap::new();
        for item in menu.on_show() {
            let MenuItem::Action { image: Some(image), .. } = item else { continue };
            if shown.contains_key(image) {
                continue;
            }
            let slot = pictures.entry(image.clone()).or_default();
            let wanted = match image {
                MenuImage::Source(source) => Some(request(source.clone())),
                _ => {
                    if slot.lookup.as_ref().is_none_or(|(at, _)| *at != side) {
                        slot.lookup = Some((side, self.look_up(image.clone(), side, scale, request, window, cx)));
                    }
                    self.backend.menu_icons.borrow().get(&(image.clone(), side)).cloned()
                }
            };
            slot.picture.borrow_mut().attach(None, app.clone());
            Picture::want(&slot.picture, wanted, window, cx);
            if let Some(art) = Picture::current(&slot.picture, false, None, window, cx) {
                shown.insert(image.clone(), art);
            }
        }
        shown
    }

    /// Finds the first of an icon's files that decodes.
    fn look_up(
        &self,
        image: MenuImage,
        side: u32,
        scale: f32,
        request: impl Fn(ImageSource) -> DecodeRequest + 'static,
        window: &gpui::Window,
        cx: &mut gpui::App,
    ) -> Task<()> {
        let found = self.backend.menu_icons.clone();
        let handle = window.window_handle();
        cx.spawn(async move |cx| {
            let of = image.clone();
            let sources = cx.background_executor().spawn(async move { of.sources(scale) }).await;
            let mut art = None;
            for request in sources.into_iter().map(request) {
                let (tx, rx) = oneshot::channel();
                ImagePipeline::global().load(request.clone(), move |result| {
                    let _ = tx.send(result.is_ok());
                });
                if rx.await == Ok(true) {
                    art = Some(request);
                    break;
                }
            }
            let key = (image, side);
            let changed = found.borrow().get(&key) != art.as_ref();
            match art {
                Some(art) => found.borrow_mut().insert(key, art),
                None => found.borrow_mut().remove(&key),
            };
            if changed {
                let _ = handle.update(cx, |_, window, _| window.refresh());
            }
        })
    }
}
