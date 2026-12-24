//! SVG for the helper that draws it. An SVG is a program as much as a picture: it can name other
//! files, hold compressed pictures and draw one part in another over and over.

use std::sync::Arc;

use resvg::usvg::{ImageHrefResolver, ImageKind, Options, Tree};

/// Pixels one embedded picture may have.
const EMBEDDED: u64 = 16 << 20;

/// An SVG in gzip, or anything else in it: nothing here reads one, and the system's decoder would
/// expand it without a bound.
pub(super) fn is_compressed(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b])
}

/// Only pictures embedded as data are drawn, of bounded size. usvg would read any file an SVG
/// names, a network share on Windows included, and expand a compressed SVG inside without end.
pub(super) fn tree(bytes: &[u8]) -> Result<Tree, String> {
    let options = Options {
        image_href_resolver: ImageHrefResolver {
            resolve_data: Box::new(|_, data: Arc<Vec<u8>>, _| embedded(data)),
            resolve_string: Box::new(|_, _| None),
        },
        ..Options::default()
    };
    Tree::from_data(bytes, &options).map_err(|e| e.to_string())
}

fn embedded(data: Arc<Vec<u8>>) -> Option<ImageKind> {
    use image::ImageFormat::{Gif, Jpeg, Png, WebP};
    let format = image::guess_format(&data).ok()?;
    let reader = image::ImageReader::with_format(std::io::Cursor::new(data.as_slice()), format);
    let (w, h) = reader.into_dimensions().ok()?;
    if u64::from(w) * u64::from(h) > EMBEDDED {
        return None;
    }
    match format {
        Png => Some(ImageKind::PNG(data)),
        Jpeg => Some(ImageKind::JPEG(data)),
        Gif => Some(ImageKind::GIF(data)),
        WebP => Some(ImageKind::WEBP(data)),
        _ => None,
    }
}
