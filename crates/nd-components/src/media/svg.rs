//! SVG for the pipeline. An SVG is a program as much as a picture: it can name other files, hold
//! compressed pictures and draw one part in another over and over.

use std::collections::HashMap;
use std::sync::Arc;

use resvg::usvg::roxmltree::{Document, Node, ParsingOptions};
use resvg::usvg::{ImageHrefResolver, ImageKind, Options, Tree};

/// Pixels one embedded picture may have.
const EMBEDDED: u64 = 16 << 20;
/// Pixels touched by an SVG that is drawn in the app's own process: a second's work at the most.
const LIGHT: f64 = 2e9;
const LIGHT_PARTS: f64 = 50_000.;
const LIGHT_BYTES: usize = 1 << 20;
const NODES: u32 = 100_000;

/// SVG text, possibly after a BOM, an XML declaration or comments.
pub(super) fn is_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    (text.starts_with("<svg") || text.starts_with("<?xml") || text.starts_with("<!--")) && text.contains("<svg")
        || text.starts_with("<svg")
}

/// An SVG in gzip, or anything else in it: nothing here reads one, and the system's decoder would
/// expand it without a bound.
pub(super) fn is_compressed(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b])
}

/// The size the root element gives, `None` when it takes more than plain numbers to know it.
pub(super) fn size(bytes: &[u8]) -> Option<(u32, u32)> {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(64 << 10)]);
    let root = &text[text.find("<svg")?..];
    let root = &root[..root.find('>')?];
    let value = |name: &str| -> Option<&str> {
        let mut rest = root;
        loop {
            let at = rest.find(name)?;
            let (before, after) = (&rest[..at], rest[at + name.len()..].trim_start());
            rest = &rest[at + name.len()..];
            if let Some(value) = after.strip_prefix('=').filter(|_| before.ends_with(char::is_whitespace)) {
                let value = value.trim_start();
                let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
                return value[1..].split(quote).next();
            }
        }
    };
    let number = |text: &str| text.trim().trim_end_matches("px").parse::<f32>().ok().filter(|n| *n > 0.);
    let side = |name: &str| value(name).filter(|v| *v != "100%" && *v != "auto").map(number);
    let view = value("viewBox").and_then(|v| {
        let v: Vec<f32> = v.split([' ', ',']).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect();
        (v.len() == 4 && v[2] > 0. && v[3] > 0.).then(|| (v[2], v[3]))
    });
    let (w, h) = match (side("width"), side("height"), view) {
        (Some(w), Some(h), _) => (w?, h?),
        (Some(w), None, Some((vw, vh))) => (w?, w? * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h? * vw / vh, h?),
        (None, None, Some(view)) => view,
        _ => return None,
    };
    Some((w.ceil() as u32, h.ceil() as u32))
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

/// Whether drawing it over `pixels` is little enough work, with every reference followed.
pub(super) fn light(bytes: &[u8], pixels: f32) -> bool {
    if bytes.len() > LIGHT_BYTES {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else { return false };
    let options = ParsingOptions { nodes_limit: NODES, ..ParsingOptions::default() };
    // A document type definition, which can make text out of text, is an error by default.
    let Ok(doc) = Document::parse_with_options(text, options) else { return false };
    let by_id = doc.descendants().filter_map(|n| Some((n.attribute("id")?, n))).collect();
    let mut work = Work { by_id, known: HashMap::new() };
    let parts = work.of(doc.root_element(), 0);
    parts <= LIGHT_PARTS && parts * f64::from(pixels) <= LIGHT
}

struct Work<'a, 'input> {
    by_id: HashMap<&'a str, Node<'a, 'input>>,
    known: HashMap<Node<'a, 'input>, f64>,
}

impl<'a, 'input> Work<'a, 'input> {
    /// The parts drawn for `node`: itself, what it holds and what it refers to.
    fn of(&mut self, node: Node<'a, 'input>, depth: usize) -> f64 {
        if let Some(known) = self.known.get(&node) {
            return *known;
        }
        if depth > 128 {
            return f64::INFINITY;
        }
        // A circle of references draws nothing.
        self.known.insert(node, 0.);
        let name = node.tag_name().name();
        let mut parts = if name.starts_with("fe") { 20. } else { 1. };
        if matches!(name, "linearGradient" | "radialGradient") {
            self.known.insert(node, parts);
            return parts;
        }
        let css = if name == "style" { node.text().unwrap_or_default() } else { "" };
        for text in node.attributes().map(|a| a.value()).chain([css]) {
            let direct = text.strip_prefix('#').into_iter();
            let mentioned = text.split("url(").skip(1).filter_map(|rest| {
                let id = rest.split(')').next()?.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\''));
                id.strip_prefix('#')
            });
            for id in direct.chain(mentioned) {
                let Some(target) = self.by_id.get(id).copied() else { continue };
                let gradient = matches!(target.tag_name().name(), "linearGradient" | "radialGradient");
                // A rule of a style sheet may apply anywhere, inside what it names as well.
                parts += if css.is_empty() || gradient { self.of(target, depth + 1) } else { f64::INFINITY };
            }
        }
        for child in node.children().filter(Node::is_element) {
            parts += self.of(child, depth + 1);
        }
        self.known.insert(node, parts);
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested(levels: usize) -> String {
        let mut out = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><defs>"#);
        out.push_str(r#"<rect id="a0" width="64" height="64"/>"#);
        for i in 1..=levels {
            let used = format!(r##"<use href="#a{}"/>"##, i - 1).repeat(10);
            out.push_str(&format!(r#"<g id="a{i}">{used}</g>"#));
        }
        out.push_str(&format!(r##"</defs><use href="#a{levels}"/></svg>"##));
        out
    }

    #[test]
    fn references_are_counted_as_often_as_they_are_drawn() {
        assert!(light(nested(1).as_bytes(), 4096.));
        assert!(!light(nested(9).as_bytes(), 4096.));
        let entity = r#"<!DOCTYPE svg [<!ENTITY a "aa">]><svg xmlns="http://www.w3.org/2000/svg"/>"#;
        assert!(!light(entity.as_bytes(), 4096.));
        let circle = r##"<svg xmlns="http://www.w3.org/2000/svg"><g id="a"><use href="#b"/></g><g id="b"><use href="#a"/></g></svg>"##;
        assert!(light(circle.as_bytes(), 4096.));
        let rect = r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="9" height="9"/></svg>"#;
        assert!(light(rect.as_bytes(), 1e6) && !light(rect.as_bytes(), 1.5e9));
    }

    #[test]
    fn the_root_gives_the_size_where_it_takes_no_layout() {
        let of = |attributes: &str| size(format!("<svg {attributes}><rect width=\"3\"/></svg>").as_bytes());
        assert_eq!(of(r#"width="10" height="20""#), Some((10, 20)));
        assert_eq!(of(r#"stroke-width="2" width='10.5px' height="20px""#), Some((11, 20)));
        assert_eq!(of(r#"viewBox="0 0 24 12""#), Some((24, 12)));
        assert_eq!(of(r#"width="100%" height="100%" viewBox="0,0,24,12""#), Some((24, 12)));
        assert_eq!(of(r#"width="48" viewBox="0 0 24 12""#), Some((48, 24)));
        assert_eq!(of(r#"width="1in" height="1in""#), None);
        assert_eq!(size(b"<svg"), None);
    }
}
