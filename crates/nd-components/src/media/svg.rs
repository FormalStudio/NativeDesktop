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

/// Whether drawing it over `pixels` is little enough work, with every reference followed. What this
/// can't put a bound on counts as too much: the helper draws that.
pub(super) fn light(bytes: &[u8], pixels: f32) -> bool {
    if bytes.len() > LIGHT_BYTES {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else { return false };
    let options = ParsingOptions { nodes_limit: NODES, ..ParsingOptions::default() };
    // A document type definition, which can make text out of text, is an error by default.
    let Ok(doc) = Document::parse_with_options(text, options) else { return false };
    let mut by_id = HashMap::new();
    for node in doc.descendants() {
        // Of two parts with one id, which is drawn is up to the renderer.
        if node.attribute("id").is_some_and(|id| by_id.insert(id, node).is_some()) {
            return false;
        }
    }
    let mut work = Work { by_id, known: HashMap::new() };
    let parts = work.of(doc.root_element(), 0);
    parts <= LIGHT_PARTS && parts * f64::from(pixels) <= LIGHT
}

struct Work<'a, 'input> {
    by_id: HashMap<&'a str, Node<'a, 'input>>,
    /// `None` while its parts are being counted.
    known: HashMap<Node<'a, 'input>, Option<f64>>,
}

impl<'a, 'input> Work<'a, 'input> {
    /// The parts drawn for `node`: itself, what it holds and what it refers to.
    fn of(&mut self, node: Node<'a, 'input>, depth: usize) -> f64 {
        if let Some(known) = self.known.get(&node) {
            return known.unwrap_or(f64::INFINITY);
        }
        if depth > 128 {
            return f64::INFINITY;
        }
        self.known.insert(node, None);
        let parts = self.count(node, depth).unwrap_or(f64::INFINITY);
        self.known.insert(node, Some(parts));
        parts
    }

    /// `None` for what has no bound here.
    fn count(&mut self, node: Node<'a, 'input>, depth: usize) -> Option<f64> {
        let name = node.tag_name().name();
        // The work of a filter goes by its numbers, a picture is drawn in full each time, and a
        // marker is drawn at every point of a line.
        if name.starts_with("fe") || matches!(name, "filter" | "image" | "marker") {
            return None;
        }
        if is_gradient(node) {
            return Some(1.);
        }
        let mut parts = 1.;
        if name == "style" {
            for id in references(node.text().unwrap_or_default())? {
                // A rule may apply anywhere, inside what it names as well.
                self.by_id.get(id).filter(|n| is_gradient(**n))?;
            }
        }
        for attribute in node.attributes() {
            let value = attribute.value();
            let ids = match attribute.name() {
                "href" if value.contains('#') => vec![first_word(value.trim().strip_prefix('#')?)],
                "href" => Vec::new(),
                "filter" if value.trim() != "none" => return None,
                "stroke-dasharray" if value.trim() != "none" => return None,
                "d" | "points" => {
                    parts += value.len() as f64 / 256.;
                    Vec::new()
                }
                _ => references(value)?,
            };
            for id in ids {
                let target = *self.by_id.get(id)?;
                parts += self.of(target, depth + 1);
            }
        }
        for child in node.children().filter(Node::is_element) {
            parts += self.of(child, depth + 1);
        }
        Some(parts)
    }
}

fn is_gradient(node: Node) -> bool {
    matches!(node.tag_name().name(), "linearGradient" | "radialGradient")
}

fn first_word(text: &str) -> &str {
    text.split(char::is_whitespace).next().unwrap_or_default()
}

/// The ids that an attribute or a style names, `None` for a style whose work has no bound here or
/// that another reader may understand in another way.
fn references(text: &str) -> Option<Vec<&str>> {
    let plain = text.to_ascii_lowercase();
    let mut dashes = plain.split("dasharray").skip(1).map(|rest| rest.trim_start_matches([' ', ':']));
    if plain.contains("filter") || text.contains('\\') || !dashes.all(|dash| dash.starts_with("none")) {
        return None;
    }
    let mut named = text.split("url(");
    named.next();
    let ids: Option<Vec<&str>> = named
        .map(|rest| {
            let inner = rest.split(')').next()?;
            let inner = inner.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\''));
            inner.strip_prefix('#').map(first_word)
        })
        .collect();
    ids.filter(|ids| ids.len() == plain.matches("url").count())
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
        let rect = r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="9" height="9"/></svg>"#;
        assert!(light(rect.as_bytes(), 1e6) && !light(rect.as_bytes(), 1.5e9));
    }

    #[test]
    fn what_has_no_bound_is_not_light() {
        let svg = |inner: &str| format!(r#"<svg xmlns="http://www.w3.org/2000/svg">{inner}</svg>"#);
        for (what, inner) in [
            ("a circle", r##"<g id="a"><use href="#b"/></g><g id="b"><use href="#a"/></g>"##),
            ("two of an id", r#"<g id="a"/><g id="a"/>"#),
            ("no such part", r##"<use href="#a"/>"##),
            ("a filter", r#"<filter id="f"><feTurbulence numOctaves="100000"/></filter>"#),
            ("a filter function", r#"<rect filter="blur(900)"/>"#),
            ("a filter in a style", r#"<rect style="filter:blur(900px)"/>"#),
            ("a picture", r#"<image href="data:image/png;base64,AAAA"/>"#),
            ("a marker", r#"<marker id="m"><rect/></marker>"#),
            ("dashes", r#"<path stroke-dasharray="0.001" d="M0 0h9"/>"#),
            ("dashes in a style", r#"<path style="stroke-dasharray: .001" d="M0 0h9"/>"#),
            ("an escape", r#"<style>rect{mask:u\72l(#a)}</style>"#),
            ("another case", r##"<g id="a"/><rect mask="URL(#a)"/>"##),
            ("a mask for all", r##"<mask id="a"/><style>rect{mask:url(#a)}</style>"##),
        ] {
            assert!(!light(svg(inner).as_bytes(), 1.), "{what}");
        }
        let usual = r##"<style>.a{fill:url(#g)}</style><linearGradient id="g"/><rect id="r" class="a"
            style="stroke-dasharray:none"/><use href="#r"/><path fill="#fff" stroke="url('#g')" d="M0 0h9"/>"##;
        assert!(light(svg(usual).as_bytes(), 4096.));
    }

    /// As the renderer reads them, or one written another way would count as nothing.
    #[test]
    fn a_reference_counts_however_it_is_spaced() {
        for href in ["#a8", " #a8", "#a8 ", "#a8 x"] {
            let svg = nested(9).replace("\"#a8\"", &format!("\"{href}\""));
            assert!(!light(svg.as_bytes(), 4096.), "{href:?}");
        }
        for url in ["url(#a8)", "url( #a8 )", "url('#a8')", "url(#a8 )"] {
            let svg = nested(9).replace("<use href=\"#a9\"/>", &format!("<rect mask=\"{url}\"/>"));
            assert!(!light(svg.as_bytes(), 4096.), "{url:?}");
        }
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
