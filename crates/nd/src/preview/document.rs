//! Text, Markdown, tables, archive listings and PDF pages: rows of a virtual list, zoomed about
//! the pointer.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use nd_core::Point;
use nd_preview::{Block, Line, Listing, Markdown, Pages, Style, Table, Task, TextFile, Token, Words};

use super::zoom::{Zoom, anchored};
use crate::components::media::ZoomTo;
use crate::prelude::*;
use crate::virtual_list::{Align, Column, ListState, column, list, table};
use nd_ui::Resized;

const TEXT: (f32, f32) = (0.5, 4.);
const PAGES: (f32, f32) = (0.1, 8.);
/// What two fingers' double tap zooms text to and back from.
const LARGER: f32 = 1.5;

pub(super) enum Body {
    /// Source, its lines numbered.
    Text(TextFile),
    Markdown(Markdown),
    Names(Listing),
    Table(Table),
    Pages(Pages),
}

pub(super) struct Document {
    key: SharedString,
    body: Rc<Body>,
    rows: ListState<u32>,
    zoom: Zoom,
    /// Pages stay as wide as the view while it changes size.
    fitted: bool,
    view: (f32, f32),
    /// How far the view has moved along a page wider than it.
    left: f32,
    /// Where relative links and pictures in Markdown start from.
    folder: Option<PathBuf>,
}

impl Document {
    pub fn new(body: Body, folder: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let (min, max) = if matches!(body, Body::Pages(_)) { PAGES } else { TEXT };
        let mut rows = ListState::new(cx);
        rows.set_items(0..count(&body) as u32, cx);
        Self {
            key: format!("nd-preview-doc-{:?}", cx.entity_id()).into(),
            body: Rc::new(body),
            rows,
            zoom: Zoom::new(min, max),
            fitted: true,
            view: (0., 0.),
            left: 0.,
            folder,
        }
    }

    fn margin(theme: &Theme) -> f32 {
        theme.spacing.content_margin.as_f32()
    }

    /// The zoom at which a page is as wide as the view.
    fn fit(&self, theme: &Theme) -> f32 {
        match &*self.body {
            Body::Pages(pages) if self.view.0 > 0. => {
                let widest = widest(pages);
                ((self.view.0 - 2. * Self::margin(theme)) / widest).clamp(PAGES.0, 2.)
            }
            _ => 1.,
        }
    }

    /// How wide the content is, `None` for content that wraps to the view.
    fn width(&self, theme: &Theme) -> Option<f32> {
        match &*self.body {
            Body::Pages(pages) => Some(widest(pages) * self.zoom.value() + 2. * Self::margin(theme)),
            Body::Table(t) => Some(columns(t, self.zoom.value(), theme).iter().map(|c| c.width).sum()),
            _ => None,
        }
    }

    pub fn resized(&mut self, to: &Resized, cx: &mut Context<Self>) {
        if self.view == (to.width, to.height) {
            return;
        }
        self.view = (to.width, to.height);
        if self.fitted && matches!(&*self.body, Body::Pages(_)) {
            let fit = self.fit(cx.theme());
            if self.zoom.set(fit) != 1. {
                self.rows.invalidate_all(cx);
            }
        }
        cx.notify();
    }

    pub fn pinch(&mut self, e: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        let by = self.zoom.pinch(e.scale);
        if matches!(e.phase, GesturePhase::Ended | GesturePhase::Cancelled) {
            self.zoom.release();
        }
        self.scaled(by, Some(e.position), window, cx);
    }

    pub fn step(&mut self, steps: f32, at: Option<Point>, window: &mut Window, cx: &mut Context<Self>) {
        let by = self.zoom.step(steps);
        self.scaled(by, at, window, cx);
    }

    pub fn set(&mut self, to: ZoomTo, at: Option<Point>, window: &mut Window, cx: &mut Context<Self>) {
        let to = match to {
            ZoomTo::Fit => self.fit(cx.theme()),
            ZoomTo::Actual => 1.,
            ZoomTo::In => return self.step(1., at, window, cx),
            ZoomTo::Out => return self.step(-1., at, window, cx),
        };
        let by = self.zoom.set(to);
        self.scaled(by, at, window, cx);
    }

    pub fn toggle(&mut self, at: Option<Point>, window: &mut Window, cx: &mut Context<Self>) {
        let fit = self.fit(cx.theme());
        let pages = matches!(&*self.body, Body::Pages(_));
        let to = match (self.fitted, pages) {
            (false, _) => fit,
            (true, true) if (fit - 1.).abs() > 0.05 => 1.,
            (true, true) => 2.,
            (true, false) => LARGER,
        };
        let by = self.zoom.set(to);
        self.scaled(by, at, window, cx);
    }

    /// Lays the rows out `by` times as large, with what was at `at` in the window still there.
    fn scaled(&mut self, by: f32, at: Option<Point>, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        self.fitted = (self.zoom.value() - self.fit(cx.theme())).abs() < 0.005;
        if by == 1. {
            return;
        }
        let id = window.id();
        let view = cx.bounds_of(id, &self.key);
        let at = match (at, view) {
            (Some(at), Some(v)) => Point { x: at.x - v.origin.x, y: at.y - v.origin.y },
            _ => Point { x: self.view.0 / 2., y: self.view.1 / 2. },
        };
        let placed = self.rows.handle().0.borrow().visible();
        let (y, scale) = (f64::from(at.y), f64::from(by));
        let under = placed.iter().find(|p| y < p.y + p.height).or(placed.last()).copied();
        self.rows.invalidate_all(cx);
        if let Some(row) = under.filter(|p| p.height > 0.) {
            let into = ((y - row.y) / row.height).clamp(0., 1.);
            let top = anchored(y, into, row.height, scale);
            self.rows.jump_to(row.index as u32, Align::Start, px(-top as f32), cx);
        }
        let margin = Self::margin(cx.theme());
        if let (Some(v), Some(c), Some(width)) = (view, cx.bounds_of(id, &self.wide_id()), self.width(cx.theme())) {
            let shown = v.origin.x - c.origin.x + at.x - margin;
            self.left = (shown * by + margin - at.x).clamp(0., (width - self.view.0).max(0.));
            if width > self.view.0 {
                cx.scroll_into_view(id, &self.spot_id());
            }
        }
    }

    fn wide_id(&self) -> SharedString {
        format!("{}-wide", self.key).into()
    }

    fn spot_id(&self) -> SharedString {
        format!("{}-spot", self.key).into()
    }

    /// Scrolls by `lines` lines, or with `page` by that many views.
    pub fn scroll(&mut self, by: f32, page: bool, cx: &mut Context<Self>) {
        let step = if page { self.view.1 * 0.9 } else { cx.theme().control.regular.as_f32() * 1.5 };
        self.rows.scroll_by(f64::from(by * step), cx);
    }

    pub fn scroll_to_end(&mut self, end: bool, cx: &mut Context<Self>) {
        if end { self.rows.scroll_to_end(cx) } else { self.rows.scroll_to_top(cx) }
    }

    fn row(&mut self, i: u32, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (theme, zoom, body) = (cx.theme(), self.zoom.value(), self.body.clone());
        let i = i as usize;
        match &*body {
            Body::Text(file) => source_line(file, i, zoom, theme),
            Body::Names(listing) => {
                let name = listing.names.get(i).cloned();
                let more = listing.total.saturating_sub(listing.names.len());
                let line = label(name.clone().unwrap_or_else(|| format!("and {more} more")))
                    .id(format!("name-{i}"))
                    .text_size(theme.type_scale.body * zoom)
                    .wraps();
                div()
                    .w_full()
                    .px(theme.spacing.content_margin)
                    .py(theme.spacing.xs / 2.)
                    .child(if name.is_some() { line.selectable() } else { line.secondary() })
                    .into_any_element()
            }
            Body::Pages(pages) => {
                let (w, h) = pages.size(i).unwrap_or((1., 1.));
                h_flex()
                    .w_full()
                    .justify_center()
                    .py(theme.spacing.sm)
                    .children(pages.page(i).map(|page| {
                        image(page)
                            .id(format!("page-{i}"))
                            .alt(format!("Page {}", i + 1))
                            .w(px(w * zoom))
                            .h(px(h * zoom))
                            .flex_none()
                    }))
                    .into_any_element()
            }
            Body::Markdown(md) => {
                let front = usize::from(!md.front.is_empty());
                let look = Look { theme, zoom, folder: self.folder.as_deref() };
                let inner = match md.blocks.get(i.wrapping_sub(front)) {
                    _ if i < front => look.front(&md.front),
                    Some(block) => look.block(block, &format!("b{i}"), i == front),
                    None => div().into_any_element(),
                };
                let last = i + 1 == front + md.blocks.len();
                h_flex()
                    .w_full()
                    .justify_center()
                    .px(theme.spacing.content_margin)
                    .when(i == 0, |d| d.pt(theme.spacing.lg))
                    .pb(if last { theme.spacing.xl } else { theme.spacing.md })
                    .child(div().w_full().max_w(theme.spacing.content_width * zoom).child(inner))
                    .into_any_element()
            }
            Body::Table(_) => div().into_any_element(),
        }
    }
}

impl Render for Document {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let zoom = self.zoom.value();
        let rows = match &*self.body {
            Body::Table(t) => {
                let body = self.body.clone();
                let (size, pad) = (theme.type_scale.body * zoom, theme.spacing.xs * zoom);
                table(format!("{}-rows", self.key), &self.rows, columns(t, zoom, theme), move |row, col, _, _| {
                    let cell = match &*body {
                        Body::Table(t) => t.rows.get(row as usize + 1).and_then(|r| r.get(col)).cloned(),
                        _ => None,
                    };
                    div().py(pad).child(label(cell.unwrap_or_default()).id(format!("c{row}-{col}")).text_size(size))
                })
                .inset()
                .into_any_element()
            }
            body => {
                let line = match body {
                    Body::Pages(pages) => pages.size(0).map_or(800., |s| s.1) * zoom,
                    Body::Markdown(_) => 60. * zoom,
                    _ => theme.type_scale.footnote.as_f32() * 1.4 * zoom,
                };
                list(format!("{}-rows", self.key), &self.rows, cx.processor(Self::row))
                    .estimated_row_height(px(line))
                    .into_any_element()
            }
        };
        // Content wider than the view moves in a scroller of its own around the rows.
        let rows = match self.width(theme) {
            Some(width) => {
                let (view, width) = (self.view.0, width.max(self.view.0));
                div()
                    .id(format!("{}-across", self.key))
                    .size_full()
                    .overflow_x_scroll()
                    .child(
                        div()
                            .id(self.wide_id())
                            .relative()
                            .flex_none()
                            .h_full()
                            .w(px(width))
                            .child(rows)
                            // The part to scroll to: exactly as wide as the view.
                            .child(
                                div().id(self.spot_id()).absolute().top_0().left(px(self.left)).w(px(view)).h(px(1.)),
                            ),
                    )
                    .into_any_element()
            }
            None => rows,
        };
        let still = self.zoom.stretch() == 1. && !cx.reduce_motion();
        div()
            .id(self.key.clone())
            .size_full()
            .overflow_hidden()
            .on_resize(cx.listener(|this, e: &Resized, _, cx| this.resized(e, cx)))
            .on_pinch(cx.listener(|this, e: &PinchEvent, window, cx| this.pinch(e, window, cx)))
            .on_scroll_zoom(cx.listener(|this, e: &ScrollZoomEvent, window, cx| {
                this.step(e.steps, Some(e.position), window, cx);
            }))
            .on_smart_magnify(cx.listener(|this, e: &SmartMagnifyEvent, window, cx| {
                this.toggle(Some(e.position), window, cx);
            }))
            .when(matches!(&*self.body, Body::Pages(_)), |d| {
                d.on_double_tap(cx.listener(|this, e: &DoubleTapEvent, window, cx| {
                    this.toggle(Some(e.position), window, cx);
                }))
            })
            .child(
                div()
                    .size_full()
                    .scale(self.zoom.stretch())
                    .when(still, |d| d.animate(Animation::natural()))
                    .child(rows),
            )
    }
}

fn widest(pages: &Pages) -> f32 {
    (0..pages.len()).filter_map(|i| pages.size(i)).map(|s| s.0).fold(1., f32::max)
}

fn count(body: &Body) -> usize {
    match body {
        Body::Text(file) => file.lines.len() + usize::from(file.cut),
        Body::Markdown(md) => md.blocks.len() + usize::from(!md.front.is_empty()),
        Body::Names(l) => l.names.len() + usize::from(l.total > l.names.len()),
        // The first row is the columns' titles.
        Body::Table(t) => t.rows.len().saturating_sub(1),
        Body::Pages(pages) => pages.len(),
    }
}

fn columns(t: &Table, zoom: f32, theme: &Theme) -> Vec<Column> {
    let titles = t.rows.first();
    let letter = theme.type_scale.body.as_f32() * 0.55 * zoom;
    t.widths
        .iter()
        .enumerate()
        .map(|(i, letters)| {
            let title = titles.and_then(|r| r.get(i)).cloned().unwrap_or_default();
            column(format!("c{i}"), title).width((*letters as f32 + 3.).max(6.) * letter)
        })
        .collect()
}

fn ink(token: Token, theme: &Theme) -> Option<TextColor> {
    let ansi = |i: usize| Some(TextColor::Custom(theme.terminal.ansi[i]));
    match token {
        Token::Text => None,
        Token::Comment => Some(TextColor::Secondary),
        Token::String | Token::Inserted => ansi(2),
        Token::Number => ansi(3),
        Token::Keyword => ansi(5),
        Token::Function => ansi(4),
        Token::Type => ansi(6),
        Token::Tag | Token::Deleted => ansi(1),
    }
}

fn coloured(line: &Line, theme: &Theme) -> Vec<Span> {
    line.iter()
        .map(|run| {
            let run_span = span(run.text.clone()).mono();
            match ink(run.token, theme) {
                Some(color) => run_span.color(color),
                None => run_span,
            }
        })
        .collect()
}

fn source_line(file: &TextFile, i: usize, zoom: f32, theme: &Theme) -> AnyElement {
    let size = theme.type_scale.footnote * zoom;
    let digits = file.lines.len().max(1).ilog10() + 1;
    let (number, runs) = match file.lines.get(i) {
        Some(line) => ((i + 1).to_string(), coloured(line, theme)),
        None => ("\u{2026}".to_owned(), Vec::new()),
    };
    h_flex()
        .w_full()
        .items_start()
        .gap(theme.spacing.md)
        .px(theme.spacing.md)
        .when(i == 0, |d| d.pt(theme.spacing.sm))
        .child(
            text(number)
                .w(size * (digits as f32 * 0.65))
                .flex_none()
                .text_right()
                .font(theme.fonts.mono.clone())
                .text_size(size)
                .text_color(theme.text.tertiary),
        )
        .child(
            div().flex_1().min_w_0().child(
                label("")
                    .rich(RichText::new(runs))
                    .id(format!("line-{i}"))
                    .font(theme.fonts.mono.clone())
                    .text_size(size)
                    .wraps()
                    .selectable(),
            ),
        )
        .into_any_element()
}

/// How Markdown is drawn: the platform's document type, larger or smaller by `zoom`.
struct Look<'a> {
    theme: &'a Theme,
    zoom: f32,
    folder: Option<&'a Path>,
}

impl Look<'_> {
    fn words(&self, words: &[Words], id: String, size: Pixels, weight: FontWeight) -> Label {
        let folder = self.folder.map(Path::to_path_buf);
        label("")
            .rich(RichText::new(words.iter().map(run)))
            .id(id)
            .text_size(size * self.zoom)
            .font_weight(weight)
            .wraps()
            .selectable()
            .on_link(move |e: &LinkClicked, _, _| follow(&e.link, folder.as_deref()))
    }

    fn body(&self, words: &[Words], id: String) -> Label {
        self.words(words, id, self.theme.type_scale.body, FontWeight::NORMAL)
    }

    /// The metadata a file opens with, quiet and apart from its text.
    fn front(&self, pairs: &[(String, String)]) -> AnyElement {
        let theme = self.theme;
        let size = theme.type_scale.footnote * self.zoom;
        let rows = pairs.iter().enumerate().map(|(i, (key, value))| {
            h_flex()
                .w_full()
                .items_start()
                .gap(theme.spacing.md)
                .child(
                    div().w(relative(0.25)).flex_none().child(label(key.clone()).secondary().text_size(size).wraps()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(label(value.clone()).id(format!("front-{i}")).text_size(size).wraps().selectable()),
                )
                .into_any_element()
        });
        self.well().gap(theme.spacing.xs).children(rows).into_any_element()
    }

    fn well(&self) -> Div {
        v_flex().w_full().p(self.theme.spacing.md).rounded(self.theme.radius.md).bg(self.theme.surface.raised)
    }

    fn block(&self, block: &Block, key: &str, first: bool) -> AnyElement {
        let theme = self.theme;
        match block {
            Block::Heading { level, words } => {
                let scale = &theme.type_scale;
                let (size, weight) = match level {
                    1 => (scale.large_title, FontWeight::BOLD),
                    2 => (scale.title, FontWeight::BOLD),
                    3 => (scale.headline * 1.15, FontWeight::BOLD),
                    4 => (scale.headline, FontWeight::BOLD),
                    _ => (scale.body, FontWeight::BOLD),
                };
                div()
                    .when(!first, |d| d.pt(theme.spacing.md))
                    .child(self.words(words, format!("{key}-text"), size, weight))
                    .into_any_element()
            }
            Block::Paragraph(words) => self.body(words, format!("{key}-text")).into_any_element(),
            Block::Code { lines } => {
                let mut runs = Vec::new();
                for (i, line) in lines.iter().enumerate() {
                    if i > 0 {
                        runs.push(span("\n"));
                    }
                    runs.extend(coloured(line, theme));
                }
                self.well()
                    .child(
                        label("")
                            .rich(RichText::new(runs))
                            .id(format!("{key}-code"))
                            .font(theme.fonts.mono.clone())
                            .text_size(theme.type_scale.footnote * self.zoom)
                            .wraps()
                            .selectable(),
                    )
                    .into_any_element()
            }
            Block::List { start, items } => {
                let rows = items.iter().enumerate().map(|(i, (task, blocks))| {
                    let size = theme.type_scale.body * self.zoom;
                    let marker = match (task, start) {
                        (Some(Task::Done), _) => {
                            icon(Icon::CircleCheck, size.as_f32()).label("Done").into_any_element()
                        }
                        (Some(Task::Open), _) => icon(Icon::Circle, size.as_f32())
                            .label("Not done")
                            .text_color(theme.text.secondary)
                            .into_any_element(),
                        (None, Some(first)) => {
                            label(format!("{}.", first + i as u64)).secondary().text_size(size).into_any_element()
                        }
                        (None, None) => label("\u{2022}").secondary().text_size(size).into_any_element(),
                    };
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(theme.spacing.sm)
                        .child(h_flex().min_w(size * 1.5).justify_end().flex_none().child(marker))
                        .child(self.blocks(blocks, &format!("{key}-{i}"), theme.spacing.xs))
                        .into_any_element()
                });
                v_flex().w_full().gap(theme.spacing.xs).children(rows).into_any_element()
            }
            Block::Quote(blocks) => self.well().child(self.blocks(blocks, key, theme.spacing.sm)).into_any_element(),
            Block::Table { align, head, rows } => {
                let row = |cells: &[Vec<Words>], at: usize| {
                    h_flex().w_full().items_start().children(cells.iter().enumerate().map(|(i, cell)| {
                        let text = if at == 0 {
                            self.words(cell, format!("{key}-{at}-{i}"), theme.type_scale.body, FontWeight::SEMIBOLD)
                        } else {
                            self.body(cell, format!("{key}-{at}-{i}"))
                        };
                        let text = match align.get(i) {
                            Some(nd_preview::Align::Center) => text.text_center(),
                            Some(nd_preview::Align::End) => text.text_right(),
                            _ => text,
                        };
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(theme.spacing.sm)
                            .py(theme.spacing.xs)
                            .child(text)
                            .into_any_element()
                    }))
                };
                let mut out = v_flex()
                    .w_full()
                    .rounded(theme.radius.md)
                    .border_1()
                    .border_color(theme.border.subtle)
                    .child(row(head, 0));
                for (i, cells) in rows.iter().enumerate() {
                    out = out.child(separator()).child(row(cells, i + 1));
                }
                out.into_any_element()
            }
            Block::Image { target, alt } => self.picture(target, alt, key),
            Block::Rule => separator().into_any_element(),
        }
    }

    fn blocks(&self, blocks: &[Block], key: &str, gap: Pixels) -> Div {
        v_flex()
            .flex_1()
            .min_w_0()
            .gap(gap)
            .children(blocks.iter().enumerate().map(|(i, b)| self.block(b, &format!("{key}-{i}"), i == 0)))
    }

    /// A picture beside the file. A remote one stays the link it is: opening a file reaches for
    /// nothing on the network.
    fn picture(&self, target: &str, alt: &str, key: &str) -> AnyElement {
        let source = match local(target, self.folder) {
            Some(path) => ImageSource::path(path),
            None if target.starts_with("data:") => ImageSource::from(target),
            None => {
                let text = if alt.is_empty() { target } else { alt };
                let words = Words { text: text.to_owned(), style: Style::default(), link: Some(target.to_owned()) };
                return self.body(&[words], format!("{key}-image")).into_any_element();
            }
        };
        let natural = crate::components::media::ImagePipeline::global().intrinsic_size(&source);
        let img = image(source).id(format!("{key}-image")).alt(alt.to_owned()).max_w_full();
        match natural {
            Some((w, _)) => img.w(px(w as f32 * self.zoom)).into_any_element(),
            None => img.into_any_element(),
        }
    }
}

fn run(words: &Words) -> Span {
    let mut out = span(words.text.clone());
    if words.style.bold {
        out = out.bold();
    }
    if words.style.italic {
        out = out.italic();
    }
    if words.style.code {
        out = out.mono();
    }
    if words.style.strike {
        out = out.strikethrough();
    }
    match &words.link {
        Some(link) => out.link(link.clone()),
        None => out,
    }
}

/// The file `target` names beside a document in `folder`, `None` for anything but a path.
fn local(target: &str, folder: Option<&Path>) -> Option<PathBuf> {
    let target = target.strip_prefix("file://").unwrap_or(target);
    let target = target.split(['#', '?']).next().filter(|t| !t.is_empty())?;
    let scheme = target.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.chars().all(|c| c.is_ascii_alphabetic()));
    if scheme {
        return None;
    }
    let decoded = String::from_utf8(crate::components::media::data_url_bytes(&format!("data:,{target}"))?).ok()?;
    // `//host/a.png`, and the share `\\host\a.png` that Windows would sign in to.
    if decoded.bytes().take(2).filter(|b| matches!(b, b'/' | b'\\')).count() == 2 {
        return None;
    }
    let path = Path::new(&decoded);
    if path.is_absolute() { Some(path.to_path_buf()) } else { Some(folder?.join(path)) }
}

/// Opens a link of the web in the browser. A path beside the file is shown where it is and not
/// opened: a document from a stranger must not start a program with a click.
fn follow(target: &str, folder: Option<&Path>) {
    if ["https://", "http://", "mailto:"].iter().any(|s| target.starts_with(s)) {
        let _ = crate::system::open_url(target);
    } else if let Some(path) = local(target, folder) {
        let _ = crate::system::reveal_path(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_beside_the_file_resolve_and_others_do_not() {
        let folder = Some(Path::new("/notes"));
        assert_eq!(local("a%20b.png", folder), Some(PathBuf::from("/notes/a b.png")));
        assert_eq!(local("../x.md#part", folder), Some(PathBuf::from("/notes/../x.md")));
        assert_eq!(local("/etc/hosts", None), Some(PathBuf::from("/etc/hosts")));
        for other in [
            "https://example.com/a.png",
            "//example.com/a.png",
            r"\\host\a.png",
            "%5c%5chost/a.png",
            "javascript:alert(1)",
            "#part",
            "",
        ] {
            assert_eq!(local(other, folder), None, "{other}");
        }
        assert_eq!(local("a.png", None), None, "bytes have nothing beside them");
    }
}
