//! Tier 2: pictures on the real UIKit backend, inside the iOS simulator. `image()` is a
//! `UIImageView` in the fit's content mode, decoded off the main thread and reported once; a
//! canvas's picture op is an image view between its shape layers. Renders to
//! `target/mobile-shots/uikit/images-{light,dark}.png`. How to run: `tests/forms.rs`.

mod harness;

fn main() {
    harness::main("tier2::uikit_images", run);
}

#[cfg(not(target_os = "ios"))]
fn run() -> u32 {
    0
}

#[cfg(target_os = "ios")]
fn run() -> u32 {
    images::run()
}

#[cfg(target_os = "ios")]
mod images {
    use std::io::Cursor;
    use std::time::{Duration, Instant};

    use nd_backend_uikit::objc2_ui_kit::{UIImageView, UIViewContentMode};
    use nd_components::media::{ImageLoaded, ImageSource, image};
    use nd_ui::prelude::*;

    use crate::harness::rig::{Checks, Rig};

    fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, _| {
            if x < w / 2 { image::Rgba(rgba) } else { image::Rgba([240, 160, 40, 255]) }
        });
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).expect("png");
        out
    }

    /// Pumps until `done` holds or `limit` passes.
    fn until(rig: &Rig, limit: Duration, done: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            rig.pump();
            if done() {
                return true;
            }
        }
        false
    }

    struct Pics {
        loads: u32,
    }

    impl Render for Pics {
        fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .p(px(16.))
                .gap_3()
                .child(
                    image(ImageSource::bytes("uikit-cover", png(128, 64, [20, 120, 220, 255])))
                        .id("cover")
                        .alt("Blue and orange")
                        .size(px(96.))
                        .rounded_full()
                        .on_load(cx.listener(|this, _: &ImageLoaded, _, cx| {
                            this.loads += 1;
                            cx.notify();
                        })),
                )
                .child(
                    image(ImageSource::bytes("uikit-contain", png(128, 64, [40, 180, 90, 255])))
                        .id("contain")
                        .contain()
                        .w(px(200.))
                        .h(px(120.)),
                )
                .child(
                    canvas(|bounds, p, _| {
                        p.fill_rounded_rect(bounds, px(12.), hsla(0.75, 0.5, 0.6, 1.));
                        let inner = nd_gpui::gpui::Bounds::new(
                            point(bounds.origin.x + px(20.), bounds.origin.y + px(20.)),
                            size(px(80.), px(80.)),
                        );
                        p.image(ImageSource::bytes("uikit-canvas", png(64, 64, [220, 40, 80, 255])), inner);
                        p.fill_circle(point(px(140.), px(60.)), px(20.), hsla(0.15, 1., 0.5, 1.));
                    })
                    .id("cv")
                    .w(px(200.))
                    .h(px(120.)),
                )
        }
    }

    fn image_view(view: &nd_backend_uikit::objc2_ui_kit::UIView) -> Option<&UIImageView> {
        view.downcast_ref::<UIImageView>()
    }

    pub fn run() -> u32 {
        let rig = Rig::new();
        let mut c = Checks(0);
        let opened = rig.open("Images", |_| Pics { loads: 0 });
        let id = opened.id();

        let cover = rig.view(id, "cover");
        let contain = rig.view(id, "contain");
        let shows = |v: &nd_backend_uikit::objc2_ui_kit::UIView| image_view(v).is_some_and(|i| i.image().is_some());
        let loaded = until(&rig, Duration::from_secs(5), || shows(&cover) && shows(&contain));
        c.check(loaded, "both images decode off the main thread into their UIImageViews");
        c.check(rig.read(&opened, |p| p.loads) == 1, "ImageLoaded reaches the app once");
        c.check(
            image_view(&cover).is_some_and(|i| i.contentMode() == UIViewContentMode::ScaleAspectFill),
            "cover fills, aspect kept",
        );
        c.check(
            image_view(&contain).is_some_and(|i| i.contentMode() == UIViewContentMode::ScaleAspectFit),
            "contain fits, aspect kept",
        );
        let radius = cover.layer().cornerRadius();
        c.check((radius - 48.).abs() < 0.5, &format!("rounded_full clips to a circle ({radius})"));
        c.check(cover.clipsToBounds(), "the picture is clipped to its corners");

        let cv = rig.view(id, "cv");
        let picture = cv.subviews().iter().find_map(|v| v.downcast::<UIImageView>().ok());
        let drawn = until(&rig, Duration::from_secs(5), || {
            cv.subviews().iter().any(|v| image_view(&v).is_some_and(|i| i.image().is_some()))
        });
        c.check(picture.is_some() && drawn, "the canvas's picture op is an image view showing it");
        if let Some(picture) = picture {
            let f = picture.frame();
            c.check(
                f.origin.x == 20. && f.origin.y == 20. && f.size.width == 80.,
                &format!("at the op's rect ({f:?})"),
            );
            let layers = unsafe { cv.layer().sublayers() }.map(|s| s.to_vec()).unwrap_or_default();
            let at = layers.iter().position(|l| std::ptr::eq(&**l, &*picture.layer()));
            c.check(
                at == Some(1),
                &format!("between the fill under it and the circle over it ({at:?} of {})", layers.len()),
            );
        }

        rig.shot("images");
        rig.close(opened);
        c.0
    }
}
