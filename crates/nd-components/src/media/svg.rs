//! SVG for the pipeline. An SVG is a program as much as a picture: it can name other files, hold
//! compressed pictures and draw one part in another over and over.

use std::sync::Arc;

use resvg::usvg::roxmltree::{Document, Node, ParsingOptions};
use resvg::usvg::{ImageHrefResolver, ImageKind, Options, Size, Tree};

/// Pixels one embedded picture may have.
const EMBEDDED: u64 = 16 << 20;
/// Pixels touched by an SVG that is drawn in the app's own process: a second's work at the most.
const LIGHT: f64 = 2e9;
const LIGHT_PARTS: f64 = 50_000.;
const LIGHT_BYTES: usize = 64 << 10;
const NODES: u32 = 20_000;
/// Pixels of the layers a drawing may have open at once.
const LIGHT_LAYERS: f64 = (64 << 20) as f64;
/// A layer for a group of its own reaches two sizes of the picture past each edge.
const LAYER: f64 = 25.;
const SVG: &str = "http://www.w3.org/2000/svg";
const DRAWN_ONCE: [&str; 16] = [
    "g",
    "defs",
    "title",
    "desc",
    "metadata",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "linearGradient",
    "radialGradient",
    "stop",
    "a",
];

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
        let v: Result<Vec<f32>, _> = v.split([' ', ',']).filter(|p| !p.is_empty()).map(str::parse).collect();
        let v = v.ok()?;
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

/// Whether drawing it is little enough work, with `pixels` for how many its size comes to. Only for
/// shapes, gradients, clips and masks, where a part is drawn once, or once for each reference. What can multiply itself (`use`,
/// patterns, style sheets) or costs what its numbers say (filters) is not followed but goes to
/// the helper: a reader that follows it in another way than the renderer has a hole there.
pub(super) fn light(bytes: &[u8], pixels: impl Fn(Size) -> f32) -> bool {
    if bytes.len() > LIGHT_BYTES {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else { return false };
    let options = ParsingOptions { nodes_limit: NODES, ..ParsingOptions::default() };
    // A document type definition, which can make text out of text, is an error by default.
    let Ok(doc) = Document::parse_with_options(text, options) else { return false };
    let mut found = Found::default();
    if !found.add(doc.root_element(), 1, 0., false) {
        return false;
    }
    // Each pixel of a gradient goes through its stops, and any part may have any gradient.
    let parts = (found.parts + found.references * found.held) * (1. + found.stops / 8.);
    if parts > LIGHT_PARTS {
        return false;
    }
    // The size the renderer has for it: another reading of the attributes could be another size.
    let Ok(tree) = tree(bytes) else { return false };
    let pixels = f64::from(pixels(tree.size()));
    parts * pixels <= LIGHT && (found.layers + found.held_layers) * LAYER * pixels <= LIGHT_LAYERS
}

#[derive(Default)]
struct Found {
    parts: f64,
    /// Those of them in a clip or a mask, which are drawn for each reference to it.
    held: f64,
    references: f64,
    stops: f64,
    /// The most that are open at once, outside of clips and masks and within one.
    layers: f64,
    held_layers: f64,
}

impl Found {
    /// Counts `node` and what it holds. False once there is something that has no bound here.
    fn add(&mut self, node: Node, depth: usize, layers: f64, held: bool) -> bool {
        let tag = node.tag_name();
        let holds = matches!(tag.name(), "clipPath" | "mask");
        // Of another namespace's elements only style sheets are read.
        let known = match tag.namespace() {
            Some(other) if other != SVG => tag.name() != "style",
            _ => holds || DRAWN_ONCE.contains(&tag.name()) || depth == 1 && tag.name() == "svg",
        };
        if depth > 128 || !known {
            return false;
        }
        let held = held || holds;
        self.stops += f64::from(u8::from(tag.name() == "stop"));
        let mut parts = 1.;
        // A clip or a mask takes two more to draw it in.
        let mut own: f64 = if holds { 3. } else { 0. };
        for attribute in node.attributes() {
            let value = attribute.value();
            let plain = value.to_ascii_lowercase();
            let named = matches!(attribute.name(), "filter" | "stroke-dasharray");
            let mut dashes = plain.split("dasharray").skip(1).map(|rest| rest.trim_start_matches([' ', ':']));
            if named && plain.trim() != "none"
                || attribute.name() == "style" && (plain.contains("filter") || plain.contains('\\'))
                || !dashes.all(|dash| dash.starts_with("none"))
            {
                return false;
            }
            if matches!(attribute.name(), "d" | "points") {
                parts += value.len() as f64 / 256.;
            }
            own = own.max(match attribute.name() {
                "clip-path" | "mask" => 3.,
                "opacity" | "mix-blend-mode" | "isolation" => 1.,
                "style" if ["clip", "mask"].iter().any(|p| plain.contains(p)) => 3.,
                "style" if ["opacity", "blend", "isolat"].iter().any(|p| plain.contains(p)) => 1.,
                _ => 0.,
            });
            let references = plain.matches("url").count() + plain.matches("inherit").count();
            // A reference within what is itself referred to could go round or multiply.
            if held && references > 0 {
                return false;
            }
            self.references += references as f64;
        }
        parts += own * LAYER;
        let layers = layers + own;
        let most = if held { &mut self.held_layers } else { &mut self.layers };
        *most = most.max(layers);
        self.parts += parts;
        self.held += if held { parts } else { 0. };
        node.children().filter(Node::is_element).all(|child| self.add(child, depth + 1, layers, held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_light(inner: &str, pixels: f32) -> bool {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">{inner}</svg>"#);
        light(svg.as_bytes(), |_| pixels)
    }

    #[test]
    fn a_usual_drawing_is_light() {
        let drawing = r##"<title>A</title><defs><linearGradient id="g"><stop stop-color="#fff"/></linearGradient>
            <clipPath id="c"><rect width="9" height="9"/></clipPath></defs>
            <g clip-path="url(#c)" style="stroke-dasharray:none;fill:url('#g')"><path fill="#fff" d="M0 0h9"/></g>"##;
        assert!(is_light(drawing, 2.5e5) && !is_light(drawing, 1e9));
    }

    #[test]
    fn work_goes_by_what_is_drawn() {
        let clip = format!(r#"<clipPath id="c">{}</clipPath>"#, "<rect/>".repeat(1000));
        assert!(is_light(&format!(r#"{clip}{}"#, r##"<g clip-path="url(#c)"/>"##.repeat(10)), 4096.));
        assert!(!is_light(&format!(r#"{clip}{}"#, r##"<g clip-path="url( '#c' )"/>"##.repeat(100)), 4096.));
        assert!(!is_light(&format!(r#"<path d="{}"/>"#, "h1v1".repeat(200_000)), 1e6));
        let stops = format!("<linearGradient>{}</linearGradient>{}", "<stop/>".repeat(500), "<rect/>".repeat(1000));
        assert!(is_light(&"<rect/>".repeat(1500), 4096.) && !is_light(&stops, 4096.));
    }

    #[test]
    fn layers_within_layers_are_counted_at_their_full_size() {
        let nested = |group: &str| {
            let groups = |n: usize| format!("<g {group}>").repeat(n) + &"</g>".repeat(n);
            (is_light(&groups(2), 2e5), is_light(&groups(20), 2e5))
        };
        for group in [r#"opacity=".5""#, r#"style="mix-blend-mode:multiply""#, r##"mask="url(#a)""##] {
            assert_eq!(nested(group), (true, false), "{group}");
        }
        assert_eq!(nested(r#"fill="red""#), (true, true), "no layer of its own");
        // A mask's own are open together with those of what it is on.
        let within = |n: usize| "<g opacity=\".5\">".repeat(n) + &"</g>".repeat(n);
        let masked = format!(r##"<mask id="a">{}</mask>{}"##, within(4), within(6));
        assert!(is_light(&within(8), 3e5) && !is_light(&masked, 3e5));
    }

    #[test]
    fn the_size_is_the_one_it_is_drawn_at() {
        let ask = |svg: &str| {
            let seen = std::cell::Cell::new((0., 0.));
            let light = light(svg.as_bytes(), |size| {
                seen.set((size.width(), size.height()));
                1.
            });
            light.then(|| seen.get())
        };
        let root = r#"<!--<svg width="1" height="1">--><svg xmlns="http://www.w3.org/2000/svg" xmlns:x="x" "#;
        for (attributes, size) in [
            (r#"width="900" height="800""#, (900., 800.)),
            (r#"x:width="1" x:height="1" width="900" height="800""#, (900., 800.)),
            (r#"width="9in" height="8in""#, (864., 768.)),
            (r#"width=".001" height="2""#, (0.001, 2.)),
        ] {
            assert_eq!(ask(&format!("{root}{attributes}/>")), Some(size), "{attributes}");
        }
    }

    #[test]
    fn what_has_no_bound_is_not_light() {
        for (what, inner) in [
            ("a part drawn again", r##"<g id="a"/><use href="#a"/>"##),
            ("a pattern", r#"<pattern id="p" width="60000" height="60000"/>"#),
            ("a pattern in a gradient", r#"<linearGradient><pattern/></linearGradient>"#),
            ("a filter", r#"<filter id="f"><feTurbulence numOctaves="100000"/></filter>"#),
            ("a filter function", r#"<rect filter="blur(900)"/>"#),
            ("a filter in a style", r#"<rect style="FILTER:blur(900px)"/>"#),
            ("a picture", r#"<image href="data:image/png;base64,AAAA"/>"#),
            ("a marker", r#"<marker id="m"><rect/></marker>"#),
            ("a style sheet", r#"<style>rect{fill:red}</style>"#),
            ("a style sheet in a gradient", r#"<linearGradient><style>rect{fill:red}</style></linearGradient>"#),
            ("a style sheet of another namespace", r#"<x:style xmlns:x="x">rect{filter:blur(9px)}</x:style>"#),
            ("a drawing in a drawing", "<svg/>"),
            ("a drawing in something unknown", r#"<x:a xmlns:x="x"><use/></x:a>"#),
            ("dashes", r#"<path stroke-dasharray="0.001" d="M0 0h9"/>"#),
            ("dashes in a style", r#"<path style="stroke-dasharray: .001" d="M0 0h9"/>"#),
            ("an escape", r#"<rect style="f\69lter:blur(9px)"/>"#),
            ("a mask in a mask", r##"<mask id="a"/><mask id="b"><rect mask="url(#a)"/></mask>"##),
            ("a mask of a mask", r##"<mask id="a"/><mask id="b" mask="URL(#a)"/>"##),
            ("a mask from above", r##"<mask id="b"><rect mask="inherit"/></mask>"##),
        ] {
            assert!(!is_light(inner, 1.), "{what}");
        }
        let entity =
            r#"<!DOCTYPE svg [<!ENTITY a "aa">]><svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#;
        assert!(!light(entity.as_bytes(), |_| 1.));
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
