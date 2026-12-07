//! Lucide names to images, so icons are the system's own on iOS: the first SF Symbol the OS
//! knows from the icon's candidates, else the icon's Lucide shape drawn as a template image,
//! which is how an app's own icons arrive.

use nd_icons::{Icon, Seg};
use objc2::rc::Retained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImageAlphaInfo, CGLineCap, CGLineJoin,
};
use objc2_foundation::NSString;
use objc2_ui_kit::{UIImage, UIImageOrientation, UIImageRenderingMode};

/// Side of the drawn fallback, in points; an image view scales it to fit.
const DRAWN: f64 = 24.;
/// Pixels per point of the drawn fallback: the densest screen an iPhone has.
const SCALE: f64 = 3.;

/// The image for a Lucide name; `None` when it names no icon nd or the app registered.
pub(crate) fn symbol(lucide: &str) -> Option<Retained<UIImage>> {
    let icon = Icon::from_name(lucide)?;
    symbol_name(lucide).and_then(|name| UIImage::systemImageNamed(&NSString::from_str(name))).or_else(|| drawn(icon))
}

/// The SF Symbol this OS has for a Lucide name.
pub(crate) fn symbol_name(lucide: &str) -> Option<&'static str> {
    Icon::from_name(lucide)?
        .sf_symbols()
        .iter()
        .copied()
        .find(|name| UIImage::systemImageNamed(&NSString::from_str(name)).is_some())
}

fn drawn(icon: Icon) -> Option<Retained<UIImage>> {
    let shape = icon.shape()?;
    let side = (DRAWN * SCALE) as usize;
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: a null data pointer has Core Graphics allocate the bitmap.
    let cx = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            side,
            side,
            8,
            0,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }?;
    let c = Some(&*cx);
    // Core Graphics' y axis points up; Lucide's points down.
    CGContext::translate_ctm(c, 0., side as f64);
    let scale = DRAWN * SCALE / f64::from(shape.size);
    CGContext::scale_ctm(c, scale, -scale);
    CGContext::set_gray_fill_color(c, 0., 1.);
    CGContext::set_gray_stroke_color(c, 0., 1.);
    CGContext::set_line_width(c, f64::from(nd_icons::STROKE));
    CGContext::set_line_cap(c, CGLineCap::Round);
    CGContext::set_line_join(c, CGLineJoin::Round);
    for piece in shape.paths {
        for seg in piece.segs {
            match *seg {
                Seg::Move(x, y) => CGContext::move_to_point(c, x.into(), y.into()),
                Seg::Line(x, y) => CGContext::add_line_to_point(c, x.into(), y.into()),
                Seg::Cubic(a, b, d, e, x, y) => {
                    CGContext::add_curve_to_point(c, a.into(), b.into(), d.into(), e.into(), x.into(), y.into())
                }
                Seg::Close => CGContext::close_path(c),
            }
        }
        if piece.filled {
            CGContext::fill_path(c);
        } else {
            CGContext::stroke_path(c);
        }
    }
    let image = CGBitmapContextCreateImage(c)?;
    let image = UIImage::imageWithCGImage_scale_orientation(&image, SCALE, UIImageOrientation::Up);
    Some(image.imageWithRenderingMode(UIImageRenderingMode::AlwaysTemplate))
}
