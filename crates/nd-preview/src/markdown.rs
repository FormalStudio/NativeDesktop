use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use nd_components::ImageSource;
use nd_components::media::ImagePipeline;
use nd_core::time::{Duration, Instant};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use serde::{Deserialize, Serialize};

use crate::highlight::{self, Line, highlight};
use crate::input::Cancel;

/// A Markdown document as rows to lay out one by one, for a long list or table to cost what is
/// on screen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Markdown {
    /// The metadata a file opens with between `---` lines, as keys and values.
    pub front: Vec<(String, String)>,
    pub rows: Vec<Row>,
    /// The document goes on past the rows.
    pub cut: bool,
}

/// One row: a paragraph, a line of a table, a part of some code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// The quotes and list items around it, the outermost first.
    pub inside: Vec<Within>,
    pub leaf: Leaf,
    #[serde(skip)]
    pub after: After,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Within {
    /// `marker` is on the item's first row.
    Item {
        id: u32,
        list: u32,
        marker: Option<Marker>,
    },
    Quote {
        id: u32,
        first: bool,
        last: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Marker {
    Bullet,
    Number(u64),
    /// A task list's box, ticked or not.
    Task(bool),
}

/// The room under a row, inside its `depth` outermost containers: the ones the next row is in
/// as well.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct After {
    pub depth: usize,
    pub space: Space,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Space {
    /// The next row goes on with this one.
    None,
    /// Between items.
    Item,
    /// Between the parts of a quote.
    Quote,
    #[default]
    Block,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Leaf {
    Heading {
        level: u8,
        words: Vec<Words>,
    },
    Paragraph(Vec<Words>),
    /// Long code comes in parts.
    Code {
        lines: Vec<Line>,
        first: bool,
        last: bool,
    },
    Cells {
        cells: Vec<Vec<Words>>,
        align: Arc<[Align]>,
        /// The row of titles, which is the first.
        head: bool,
        last: bool,
    },
    Image(Picture),
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// As written: a path beside the file, a `data:` URL, or a remote one.
    pub target: String,
    pub alt: String,
    /// The picture, when it is in the document or in its folder.
    #[serde(skip)]
    pub source: Option<ImageSource>,
    #[serde(skip)]
    pub size: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
}

/// A run of words in one style.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Words {
    pub text: String,
    #[serde(default, skip_serializing_if = "Style::is_plain")]
    pub style: Style,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl Style {
    fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

/// Lists and quotes nested past this are dropped, before their layout runs out of stack.
const MAX_DEPTH: usize = 24;
const MAX_ROWS: usize = 20_000;
const MAX_EVENTS: usize = 400_000;
const MAX_COLUMNS: usize = 64;
/// Shaping one row holds up a frame, so text and code longer than this go on in a row of their
/// own.
const ROW_LETTERS: usize = 4000;
const ROW_RUNS: usize = 300;
const ROW_LINES: usize = 60;
const LINE_LETTERS: usize = 2000;
const CELL_LETTERS: usize = 500;
const MAX_FRONT: usize = 100;
/// How long measuring a document's pictures may take; the rest get their size once they show.
const MEASURING: Duration = Duration::from_millis(500);

impl Markdown {
    pub(crate) fn parse(source: &str) -> Self {
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_GFM
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
            | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
        let mut reader = Reader {
            events: Parser::new_ext(source, options),
            front: Vec::new(),
            rows: Vec::new(),
            around: Vec::new(),
            ids: 0,
            seen: 0,
            cut: false,
        };
        reader.blocks(0);
        Self { front: reader.front, rows: reader.rows, cut: reader.cut }
    }

    /// As it came from a helper: `None` for more than [`parse`](Self::parse) makes.
    pub(crate) fn checked(self) -> Option<Self> {
        let words = |words: &[Words], letters: usize| {
            words.len() <= ROW_RUNS && words.iter().map(|w| w.text.chars().count()).sum::<usize>() <= letters
        };
        let row = |row: &Row| {
            // An item past the deepest list has its marker and nothing else.
            row.inside.len() <= MAX_DEPTH + 1
                && match &row.leaf {
                    Leaf::Heading { level, words: w } => (1..=6).contains(level) && words(w, ROW_LETTERS),
                    Leaf::Paragraph(w) => words(w, ROW_LETTERS),
                    Leaf::Code { lines, .. } => lines.len() <= ROW_LINES && highlight::fits(lines, LINE_LETTERS),
                    Leaf::Cells { cells, align, .. } => {
                        cells.len() <= MAX_COLUMNS
                            && align.len() <= MAX_COLUMNS
                            && cells.iter().all(|cell| words(cell, CELL_LETTERS + 1))
                    }
                    Leaf::Image(_) | Leaf::Rule => true,
                }
        };
        let front = |(key, value): &(String, String)| key.len().max(value.len()) <= LINE_LETTERS * 12;
        (self.rows.len() <= MAX_ROWS
            && self.front.len() <= MAX_FRONT
            && self.front.iter().all(front)
            && self.rows.iter().all(row))
        .then_some(self)
    }

    /// With its pictures found and the room under each row. `folder` is the one the document is
    /// in: its pictures are looked for there and in the folders below, and nowhere else.
    pub(crate) fn resolved(mut self, folder: Option<&Path>, cancel: &Cancel) -> Self {
        let folder = folder.and_then(Folder::open);
        let started = Instant::now();
        for i in 0..self.rows.len() {
            self.rows[i].after = self.rows.get(i + 1).map_or(After::default(), |next| after(&self.rows[i], next));
            let Leaf::Image(picture) = &mut self.rows[i].leaf else { continue };
            if cancel.is_cancelled() {
                break;
            }
            let target = picture.target.as_str();
            picture.source = match beside(target, folder.as_ref().map(|f| f.named.as_path())) {
                Some(path) => folder.as_ref().and_then(|f| f.find(&path)).map(ImageSource::file),
                None => target.starts_with("data:").then(|| ImageSource::from(target)),
            };
            if started.elapsed() < MEASURING {
                picture.size = picture.source.as_ref().and_then(|s| ImagePipeline::global().intrinsic_size(s));
            }
        }
        self
    }
}

/// The folder a document may take pictures from.
struct Folder {
    named: PathBuf,
    /// The same with its links followed.
    real: PathBuf,
}

/// Links followed on the way to a file.
const MAX_LINKS: usize = 16;

impl Folder {
    fn open(folder: &Path) -> Option<Self> {
        let folder = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };
        Some(Self { named: plain(&std::path::absolute(folder).ok()?)?, real: folder.canonicalize().ok()? })
    }

    /// `path` below the folder, by its name alone.
    fn below(&self, path: &Path) -> Option<PathBuf> {
        let path = plain(path)?;
        path.strip_prefix(&self.real).or_else(|_| path.strip_prefix(&self.named)).ok().map(Path::to_path_buf)
    }

    /// The file `path` leads to when that is in the folder. Each link is read and looked at
    /// before it is followed: even asking for a file outside may mount a disk or call a server.
    fn find(&self, path: &Path) -> Option<PathBuf> {
        let mut below = self.below(path)?;
        for _ in 0..MAX_LINKS {
            let mut at = self.real.clone();
            let mut parts = below.components();
            let link = loop {
                let Some(part) = parts.next() else { return Some(at) };
                let folder = at.clone();
                at.push(part);
                if at.symlink_metadata().ok()?.is_symlink() {
                    break folder.join(std::fs::read_link(&at).ok()?).join(parts.as_path());
                }
            };
            below = self.below(&link)?;
        }
        None
    }
}

/// `path` with its `.` and `..` worked out from its name.
fn plain(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            part => out.push(part),
        }
    }
    Some(out)
}

fn after(row: &Row, next: &Row) -> After {
    let same = |(a, b): &(&Within, &Within)| match (a, b) {
        (Within::Item { id: a, .. }, Within::Item { id: b, .. }) => a == b,
        (Within::Quote { id: a, .. }, Within::Quote { id: b, .. }) => a == b,
        _ => false,
    };
    let depth = row.inside.iter().zip(&next.inside).take_while(same).count();
    let goes_on = match (&row.leaf, &next.leaf) {
        (Leaf::Code { last, .. }, _) | (Leaf::Cells { last, .. }, _) => !last,
        _ => false,
    };
    let list = |row: &Row| match row.inside.get(depth) {
        Some(Within::Item { list, .. }) => Some(*list),
        _ => None,
    };
    let space = match row.inside[..depth].last() {
        _ if goes_on => Space::None,
        _ if list(row).is_some() && list(row) == list(next) => Space::Item,
        Some(Within::Item { .. }) => Space::Item,
        Some(Within::Quote { .. }) => Space::Quote,
        None => Space::Block,
    };
    After { depth, space }
}

struct Reader<'a> {
    events: Parser<'a>,
    front: Vec<(String, String)>,
    rows: Vec<Row>,
    around: Vec<Within>,
    ids: u32,
    seen: usize,
    cut: bool,
}

/// The inline content of one block, with the pictures found in it.
#[derive(Default)]
struct Inline {
    words: Vec<Words>,
    style: Style,
    link: Option<String>,
    images: Vec<(String, String)>,
}

impl Inline {
    fn push(&mut self, text: &str) {
        match self.words.last_mut() {
            Some(last) if last.style == self.style && last.link == self.link => last.text.push_str(text),
            _ => self.words.push(Words { text: text.to_owned(), style: self.style, link: self.link.clone() }),
        }
    }

    fn has_words(&self) -> bool {
        self.words.iter().any(|w| !w.text.trim().is_empty())
    }
}

fn trimmed(mut words: Vec<Words>) -> Vec<Words> {
    if let Some(last) = words.last_mut() {
        last.text.truncate(last.text.trim_end().len());
    }
    words
}

/// `words` in parts of at most [`ROW_LETTERS`] letters and [`ROW_RUNS`] runs.
fn parts(words: Vec<Words>) -> Vec<Vec<Words>> {
    let (mut out, mut part, mut letters) = (Vec::new(), Vec::new(), 0);
    for run in words {
        let mut rest = run.text.as_str();
        loop {
            let left = ROW_LETTERS - letters;
            let end = rest.char_indices().nth(left).map_or(rest.len(), |(i, _)| i);
            // At a space, where there is one.
            let end = if end < rest.len() { rest[..end].rfind(' ').map_or(end, |i| i + 1) } else { end };
            let (now, later) = rest.split_at(end);
            letters += now.chars().count();
            part.push(Words { text: now.to_owned(), style: run.style, link: run.link.clone() });
            if !later.is_empty() || part.len() >= ROW_RUNS {
                out.push(std::mem::take(&mut part));
                letters = 0;
            }
            rest = later;
            if rest.is_empty() {
                break;
            }
        }
    }
    if !part.is_empty() {
        out.push(part);
    }
    out
}

/// The start of a table's cell.
fn clipped(words: Vec<Words>) -> Vec<Words> {
    let mut left = CELL_LETTERS;
    let mut out = Vec::new();
    for mut run in trimmed(words) {
        if left == 0 || out.len() == ROW_RUNS {
            break;
        }
        if let Some((end, _)) = run.text.char_indices().nth(left) {
            run.text.truncate(end);
            run.text.push('\u{2026}');
            left = 0;
        } else {
            left -= run.text.chars().count();
        }
        out.push(run);
    }
    out
}

impl<'a> Reader<'a> {
    /// The next event, `None` at the end and once the document has all it may.
    fn next(&mut self) -> Option<Event<'a>> {
        self.seen += 1;
        if self.rows.len() >= MAX_ROWS || self.seen > MAX_EVENTS {
            self.cut = true;
            return None;
        }
        self.events.next()
    }

    fn id(&mut self) -> u32 {
        self.ids += 1;
        self.ids
    }

    fn push(&mut self, leaf: Leaf) {
        if self.rows.len() >= MAX_ROWS {
            self.cut = true;
            return;
        }
        self.rows.push(Row { inside: self.around.clone(), leaf, after: After::default() });
        // The next row is not the first of anything around this one.
        for within in &mut self.around {
            match within {
                Within::Item { marker, .. } => *marker = None,
                Within::Quote { first, .. } => *first = false,
            }
        }
    }

    /// The paragraph and the pictures in it, each a row or more.
    fn finish(&mut self, inline: Inline) {
        if inline.has_words() {
            for part in parts(trimmed(inline.words)) {
                self.push(Leaf::Paragraph(part));
            }
        }
        self.pictures(inline.images);
    }

    fn pictures(&mut self, images: Vec<(String, String)>) {
        for (target, alt) in images {
            self.push(Leaf::Image(Picture { target, alt, source: None, size: None }));
        }
    }

    /// Reads the blocks up to the end of the container the last event opened.
    fn blocks(&mut self, depth: usize) {
        let mut inline = Inline::default();
        while let Some(event) = self.next() {
            // The text of a tight list's item comes with no paragraph around it.
            match event {
                Event::Start(tag) if is_block(&tag) => {
                    self.finish(std::mem::take(&mut inline));
                    self.block(tag, depth);
                }
                Event::Rule => {
                    self.finish(std::mem::take(&mut inline));
                    self.push(Leaf::Rule);
                }
                Event::End(end) if !is_inline(end) => break,
                other => self.inline(other, &mut inline),
            }
        }
        self.finish(inline);
    }

    fn block(&mut self, tag: Tag<'_>, depth: usize) {
        match tag {
            Tag::Paragraph => {
                let inline = self.words(TagEnd::Paragraph);
                self.finish(inline);
            }
            Tag::Heading { level, .. } => {
                let inline = self.words(TagEnd::Heading(level));
                if inline.has_words() {
                    for words in parts(trimmed(inline.words)) {
                        self.push(Leaf::Heading { level: level as u8, words });
                    }
                }
                self.pictures(inline.images);
            }
            Tag::CodeBlock(kind) => {
                let language = match &kind {
                    CodeBlockKind::Fenced(info) => info.split([' ', ',', '{']).next().unwrap_or_default().to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                let code = self.text(TagEnd::CodeBlock);
                self.code(&code, &language);
            }
            Tag::MetadataBlock(kind) => {
                let text = self.text(TagEnd::MetadataBlock(kind));
                self.front = front(&text);
            }
            Tag::HtmlBlock => {
                let text = self.text(TagEnd::HtmlBlock);
                let mut inline = Inline::default();
                let words = html(&text, &mut inline.images);
                self.pictures(std::mem::take(&mut inline.images));
                inline.push(&words);
                self.finish(inline);
            }
            Tag::BlockQuote(_) => {
                let (id, from) = (self.id(), self.rows.len());
                self.around.push(Within::Quote { id, first: true, last: false });
                self.nested(depth);
                let at = self.around.len() - 1;
                self.around.pop();
                if let Some(Within::Quote { last, .. }) =
                    self.rows[from..].last_mut().and_then(|row| row.inside.get_mut(at))
                {
                    *last = true;
                }
            }
            Tag::List(start) => self.list(start, depth),
            Tag::Table(align) => self.table(&align),
            // A footnote's text, where the document has it.
            _ => self.nested(depth),
        }
    }

    fn code(&mut self, code: &str, language: &str) {
        let mut short = String::with_capacity(code.len());
        for line in code.trim_end_matches('\n').lines() {
            let end = line.char_indices().nth(LINE_LETTERS).map_or(line.len(), |(i, _)| i);
            short.push_str(&line[..end]);
            short.push('\n');
        }
        let lines = highlight(&short, language);
        let count = lines.len().div_ceil(ROW_LINES).max(1);
        let mut lines = lines.into_iter();
        for i in 0..count {
            let part = lines.by_ref().take(ROW_LINES).collect();
            self.push(Leaf::Code { lines: part, first: i == 0, last: i + 1 == count });
        }
    }

    fn nested(&mut self, depth: usize) {
        if depth < MAX_DEPTH {
            return self.blocks(depth + 1);
        }
        // The events are still read, or the containers around lose count.
        let mut open = 1;
        while open > 0 {
            match self.next() {
                Some(Event::Start(_)) => open += 1,
                Some(Event::End(_)) => open -= 1,
                Some(_) => {}
                None => break,
            }
        }
    }

    fn list(&mut self, start: Option<u64>, depth: usize) {
        let list = self.id();
        let mut number = start;
        while let Some(event) = self.next() {
            match event {
                Event::Start(Tag::Item) => {
                    let id = self.id();
                    let marker = Some(number.map_or(Marker::Bullet, Marker::Number));
                    number = number.map(|n| n.saturating_add(1));
                    self.around.push(Within::Item { id, list, marker });
                    let from = self.rows.len();
                    self.nested(depth);
                    if self.rows.len() == from {
                        // Its marker stands alone.
                        self.push(Leaf::Paragraph(Vec::new()));
                    }
                    self.around.pop();
                }
                Event::End(TagEnd::List(_)) => break,
                _ => {}
            }
        }
    }

    fn table(&mut self, align: &[Alignment]) {
        let align: Arc<[Align]> = align
            .iter()
            .take(MAX_COLUMNS)
            .map(|a| match a {
                Alignment::Center => Align::Center,
                Alignment::Right => Align::End,
                _ => Align::Start,
            })
            .collect();
        let from = self.rows.len();
        let mut cells = Vec::new();
        while let Some(event) = self.next() {
            let head = match event {
                Event::Start(Tag::TableCell) => {
                    let words = self.words(TagEnd::TableCell).words;
                    if cells.len() < MAX_COLUMNS {
                        cells.push(clipped(words));
                    }
                    continue;
                }
                Event::End(TagEnd::TableHead) => true,
                Event::End(TagEnd::TableRow) => false,
                Event::End(TagEnd::Table) => break,
                _ => continue,
            };
            self.push(Leaf::Cells { cells: std::mem::take(&mut cells), align: align.clone(), head, last: false });
        }
        if let Some(Row { leaf: Leaf::Cells { last, .. }, .. }) = self.rows[from..].last_mut() {
            *last = true;
        }
    }

    /// The inline content up to `end`.
    fn words(&mut self, end: TagEnd) -> Inline {
        let mut inline = Inline::default();
        while let Some(event) = self.next() {
            if event == Event::End(end) {
                break;
            }
            self.inline(event, &mut inline);
        }
        inline
    }

    fn inline(&mut self, event: Event<'_>, to: &mut Inline) {
        match event {
            Event::Text(text) => to.push(&text),
            Event::Code(text) => {
                to.style.code = true;
                to.push(&text);
                to.style.code = false;
            }
            Event::SoftBreak => to.push(" "),
            Event::HardBreak => to.push("\n"),
            Event::TaskListMarker(done) => {
                if let Some(Within::Item { marker: Some(marker), .. }) = self.around.last_mut() {
                    *marker = Marker::Task(done);
                }
            }
            Event::FootnoteReference(name) => to.push(&format!("[{name}]")),
            Event::InlineHtml(tag) | Event::Html(tag) => {
                if tag.get(..3).is_some_and(|t| t.eq_ignore_ascii_case("<br")) {
                    to.push("\n");
                }
                html(&tag, &mut to.images);
            }
            Event::Start(Tag::Strong) => to.style.bold = true,
            Event::End(TagEnd::Strong) => to.style.bold = false,
            Event::Start(Tag::Emphasis) => to.style.italic = true,
            Event::End(TagEnd::Emphasis) => to.style.italic = false,
            Event::Start(Tag::Strikethrough) => to.style.strike = true,
            Event::End(TagEnd::Strikethrough) => to.style.strike = false,
            Event::Start(Tag::Link { dest_url, .. }) => to.link = Some(dest_url.into_string()),
            Event::End(TagEnd::Link) => to.link = None,
            Event::Start(Tag::Image { dest_url, .. }) => {
                let alt = self.text(TagEnd::Image);
                to.images.push((dest_url.into_string(), alt));
            }
            _ => {}
        }
    }

    fn text(&mut self, end: TagEnd) -> String {
        let mut out = String::new();
        while let Some(event) = self.next() {
            match event {
                Event::End(e) if e == end => break,
                Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) => out.push_str(&t),
                Event::SoftBreak | Event::HardBreak => out.push(' '),
                _ => {}
            }
        }
        out
    }
}

/// The path `target` names, from `folder` where it is relative. `None` for anything but a path.
pub fn beside(target: &str, folder: Option<&Path>) -> Option<PathBuf> {
    let target = target.strip_prefix("file://").unwrap_or(target);
    let target = target.split(['#', '?']).next().filter(|t| !t.is_empty())?;
    let scheme = target.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.chars().all(|c| c.is_ascii_alphabetic()));
    if scheme {
        return None;
    }
    let decoded = String::from_utf8(nd_components::media::data_url_bytes(&format!("data:,{target}"))?).ok()?;
    // `//host/a.png`, and the share `\\host\a.png` that Windows would sign in to.
    if decoded.bytes().take(2).filter(|b| matches!(b, b'/' | b'\\')).count() == 2 {
        return None;
    }
    let path = Path::new(&decoded);
    if path.is_absolute() { Some(path.to_path_buf()) } else { Some(folder?.join(path)) }
}

fn is_block(tag: &Tag<'_>) -> bool {
    !matches!(
        tag,
        Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Link { .. }
            | Tag::Image { .. }
            | Tag::Superscript
            | Tag::Subscript
    )
}

fn is_inline(end: TagEnd) -> bool {
    matches!(
        end,
        TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image
            | TagEnd::Superscript
            | TagEnd::Subscript
    )
}

/// What a scrap of HTML shows without a browser: its words, and in `images` its pictures. Scripts
/// and styles are neither.
fn html(source: &str, images: &mut Vec<(String, String)>) -> String {
    // The same bytes in the same places, once for the whole scrap.
    let lower = source.to_ascii_lowercase();
    let mut words = String::new();
    let mut at = 0;
    while let Some(open) = source[at..].find('<').map(|i| at + i) {
        words.push_str(&source[at..open]);
        let Some(close) = source[open..].find('>').map(|i| open + i) else {
            at = source.len();
            break;
        };
        let tag = &source[open + 1..close];
        at = close + 1;
        if tag.starts_with("!--") && !tag.ends_with("--") {
            at = source[at..].find("-->").map_or(source.len(), |i| at + i + 3);
            continue;
        }
        let name = lower[open + 1..close].split([' ', '\n', '/']).next().unwrap_or_default();
        match name {
            "img" => {
                if let Some(target) = attribute(tag, "src") {
                    images.push((target, attribute(tag, "alt").unwrap_or_default()));
                }
            }
            "script" | "style" => {
                let end = format!("</{name}");
                at = lower[at..].find(&end).map_or(source.len(), |i| at + i);
            }
            _ => {}
        }
    }
    words.push_str(&source[at..]);
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = tag.to_ascii_lowercase().find(&format!(" {name}="))?;
    let value = tag.get(at + name.len() + 2..)?;
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
    let value = match quote {
        Some(q) => value[1..].split(q).next()?,
        None => value.split_whitespace().next()?,
    };
    Some(value.trim_end_matches('/').to_owned()).filter(|v| !v.is_empty())
}

/// The top level keys of YAML or TOML. A value over several lines is one, its lines joined.
fn front(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines().take(MAX_FRONT * 10).filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')) {
        let own = !line.starts_with([' ', '\t', '-']);
        let pair = line.split_once(':').or_else(|| line.split_once('='));
        match (pair, out.last_mut()) {
            (Some((key, value)), _) if own => {
                let value = value.trim().trim_matches(['"', '\'']);
                let value = if matches!(value, "|" | ">" | "|-" | ">-") { "" } else { value };
                if out.len() == MAX_FRONT {
                    break;
                }
                out.push((key.trim().chars().take(LINE_LETTERS).collect(), value.chars().take(LINE_LETTERS).collect()));
            }
            (_, Some((_, value))) if value.len() < LINE_LETTERS => {
                let more = line.trim();
                let (join, more) = match more.strip_prefix("- ") {
                    Some(item) => (", ", item),
                    None => (" ", more),
                };
                if !value.is_empty() {
                    value.push_str(join);
                }
                value.extend(more.trim_matches(['"', '\'']).chars().take(LINE_LETTERS));
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn parse(source: &str) -> Markdown {
        finished(source, None)
    }

    /// By way of the helper's message, as an app gets it.
    fn finished(source: &str, folder: Option<&Path>) -> Markdown {
        let sent = nd_helper::Message::new(&Markdown::parse(source), Vec::new());
        let come: Markdown = sent.head().unwrap();
        come.checked().expect("within its own bounds").resolved(folder, &Cancel::default())
    }

    fn text(words: &[Words]) -> String {
        words.iter().map(|w| w.text.as_str()).collect()
    }

    fn paragraph(row: &Row) -> String {
        let Leaf::Paragraph(words) = &row.leaf else { panic!("{row:?}") };
        text(words)
    }

    fn markers(row: &Row) -> Vec<Option<Marker>> {
        let marker = |w: &Within| if let Within::Item { marker, .. } = w { Some(*marker) } else { None };
        row.inside.iter().filter_map(marker).collect()
    }

    fn image(target: &str, alt: &str) -> Leaf {
        Leaf::Image(Picture { target: target.into(), alt: alt.into(), source: None, size: None })
    }

    #[test]
    fn front_matter_is_metadata_and_not_a_heading() {
        let doc = parse(
            "---\nname: poke\ndescription: >\n  Use when a\n  prompt\ntags:\n  - a\n  - b\n---\n\n# Title\n\nBody",
        );
        let front: Vec<_> = doc.front.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(front, [("name", "poke"), ("description", "Use when a prompt"), ("tags", "a, b")]);
        assert!(matches!(&doc.rows[0].leaf, Leaf::Heading { level: 1, words } if text(words) == "Title"));
        assert_eq!(doc.rows.len(), 2);
    }

    #[test]
    fn words_carry_their_style_and_link() {
        let doc = parse("a **b _c_** `d` ~~e~~ [f](https://x.example)");
        let Leaf::Paragraph(words) = &doc.rows[0].leaf else { panic!() };
        let of = |t: &str| words.iter().find(|w| w.text == t).unwrap_or_else(|| panic!("{t} in {words:?}"));
        assert!(of("b ").style.bold && !of("b ").style.italic);
        assert!(of("c").style.bold && of("c").style.italic);
        assert!(of("d").style.code && of("e").style.strike);
        assert_eq!(of("f").link.as_deref(), Some("https://x.example"));
    }

    #[test]
    fn lists_nest_and_tasks_have_a_box() {
        let doc = parse("3. one\n4. two\n   - [x] done\n   - [ ] open\n5.\n\nafter");
        let rows: Vec<_> = doc.rows.iter().map(|r| (paragraph(r), markers(r))).collect();
        assert_eq!(rows[0], ("one".into(), vec![Some(Marker::Number(3))]));
        assert_eq!(rows[1], ("two".into(), vec![Some(Marker::Number(4))]));
        assert_eq!(rows[2], ("done".into(), vec![None, Some(Marker::Task(true))]));
        assert_eq!(rows[3], ("open".into(), vec![None, Some(Marker::Task(false))]));
        assert_eq!(rows[4], (String::new(), vec![Some(Marker::Number(5))]));
        assert_eq!(rows[5], ("after".into(), vec![]));
        let spaces: Vec<_> = doc.rows.iter().map(|r| (r.after.depth, r.after.space)).collect();
        assert_eq!(spaces[..2], [(0, Space::Item), (1, Space::Item)]);
        assert_eq!(spaces[4], (0, Space::Block));
    }

    #[test]
    fn tables_code_quotes_and_pictures() {
        let doc = parse(
            "| a | b |\n|:-:|--:|\n| 1 | **2** |\n\n```rust\nfn x() {}\n```\n\n> quoted\n>\n> more\n\nsee ![alt](img/a.png)\n\n---",
        );
        let rows: Vec<_> = doc.rows.iter().map(|r| &r.leaf).collect();
        let Leaf::Cells { align, cells, head: true, last: false } = rows[0] else { panic!("{:?}", rows[0]) };
        assert_eq!((&align[..], cells.len()), (&[Align::Center, Align::End][..], 2));
        assert!(matches!(rows[1], Leaf::Cells { head: false, last: true, .. }));
        assert_eq!((doc.rows[0].after.space, doc.rows[1].after.space), (Space::None, Space::Block));
        assert!(
            matches!(rows[2], Leaf::Code { lines, first: true, last: true } if lines.len() == 1 && lines[0].len() > 1)
        );
        assert!(matches!(doc.rows[3].inside[..], [Within::Quote { first: true, last: false, .. }]));
        assert!(matches!(doc.rows[4].inside[..], [Within::Quote { first: false, last: true, .. }]));
        assert_eq!(doc.rows[3].after, After { depth: 1, space: Space::Quote });
        assert!(matches!(rows[5], Leaf::Paragraph(_)));
        assert_eq!(rows[6], &image("img/a.png", "alt"));
        assert_eq!(rows[7], &Leaf::Rule);
    }

    #[test]
    fn html_gives_its_words_and_pictures_and_runs_nothing() {
        let doc = parse(
            "<p align=\"center\">\n<img src=\"logo.png\" alt=\"Logo\"/>\n<b>Hi</b> there\n</p>\n<SCRIPT>alert(1)</script>\n",
        );
        assert_eq!(doc.rows[0].leaf, image("logo.png", "Logo"));
        assert_eq!(paragraph(&doc.rows[1]), "Hi there");
        assert!(!format!("{doc:?}").contains("alert"));
    }

    #[test]
    fn many_scripts_take_no_longer_each_than_one() {
        let source = "<script></script>".repeat(30_000);
        let started = Instant::now();
        assert_eq!(html(&source, &mut Vec::new()), "");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn deep_nesting_ends_and_keeps_what_follows() {
        let doc = parse(&format!("{} deep\n\nafter", ">".repeat(500)));
        assert_eq!(paragraph(doc.rows.last().unwrap()), "after");
        assert!(doc.rows.iter().all(|r| r.inside.len() <= MAX_DEPTH));
        let doc = parse(&format!("{} deep\n\nafter", ">".repeat(20)));
        assert_eq!((doc.rows[0].inside.len(), paragraph(&doc.rows[0])), (20, "deep".into()));
    }

    #[test]
    fn items_and_table_rows_count_and_each_is_a_row() {
        let doc = parse(&"- item\n".repeat(16_000));
        assert_eq!((doc.rows.len(), doc.cut), (16_000, false));
        let doc = parse(&"- item\n".repeat(MAX_ROWS + 500));
        assert_eq!((doc.rows.len(), doc.cut), (MAX_ROWS, true));
        let doc = parse(&format!("|a|b|\n|-|-|\n{}", "|1|2|\n".repeat(MAX_ROWS + 500)));
        assert_eq!((doc.rows.len(), doc.cut), (MAX_ROWS, true));
        assert!(matches!(doc.rows.last().unwrap().leaf, Leaf::Cells { last: true, .. }));
    }

    #[test]
    fn pictures_in_a_paragraph_count_and_so_does_what_they_name() {
        let doc = parse(&"![](a.png)".repeat(MAX_ROWS + 500));
        assert_eq!((doc.rows.len(), doc.cut), (MAX_ROWS, true));
        let named = |doc: &Markdown| {
            let targets = doc.rows.iter().map(|r| if let Leaf::Image(p) = &r.leaf { p.target.len() } else { 0 });
            targets.sum::<usize>()
        };
        // The parser follows one definition only so often.
        let doc = parse(&format!("[a]: data:,{}\n\n{}", "x".repeat(300_000), "![][a]".repeat(1000)));
        assert!(named(&doc) < 2 << 20, "{} bytes", named(&doc));
    }

    #[test]
    fn a_document_past_its_bounds_is_not_taken() {
        let words = |n: usize| vec![Words { text: "a".repeat(n), ..Words::default() }];
        let row = |leaf| Row { inside: Vec::new(), leaf, after: After::default() };
        let doc = |rows| Markdown { rows, ..Markdown::default() };
        assert!(doc(vec![row(Leaf::Paragraph(words(ROW_LETTERS)))]).checked().is_some());
        for leaf in [
            Leaf::Paragraph(words(ROW_LETTERS + 1)),
            Leaf::Paragraph(vec![Words::default(); ROW_RUNS + 1]),
            Leaf::Heading { level: 0, words: words(1) },
            Leaf::Code { lines: vec![Vec::new(); ROW_LINES + 1], first: true, last: true },
            Leaf::Cells { cells: vec![Vec::new(); MAX_COLUMNS + 1], align: Arc::default(), head: true, last: true },
        ] {
            assert!(doc(vec![row(leaf)]).checked().is_none());
        }
        assert!(doc(vec![row(Leaf::Rule); MAX_ROWS + 1]).checked().is_none());
        let deep = Row { inside: vec![Within::Quote { id: 0, first: true, last: true }; 40], ..row(Leaf::Rule) };
        assert!(doc(vec![deep]).checked().is_none());
    }

    #[test]
    fn long_text_and_code_go_on_in_the_next_row() {
        let long = "word ".repeat(3000);
        let doc = parse(&long);
        assert_eq!(doc.rows.len(), 4);
        assert_eq!(doc.rows.iter().map(paragraph).collect::<String>(), long.trim_end());
        let doc = parse(&format!("```\n{}```\n", "line\n".repeat(150)));
        let ends: Vec<_> = doc
            .rows
            .iter()
            .map(|r| match &r.leaf {
                Leaf::Code { lines, first, last } => (lines.len(), *first, *last),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(ends, [(60, true, false), (60, false, false), (30, false, true)]);
        assert_eq!(doc.rows[0].after.space, Space::None);
    }

    #[test]
    fn links_beside_the_file_resolve_and_others_do_not() {
        let folder = Some(Path::new("/notes"));
        assert_eq!(beside("a%20b.png", folder), Some(PathBuf::from("/notes/a b.png")));
        assert_eq!(beside("../x.md#part", folder), Some(PathBuf::from("/notes/../x.md")));
        for other in [
            "https://example.com/a.png",
            "//example.com/a.png",
            r"\\host\a.png",
            "%5c%5chost/a.png",
            "javascript:alert(1)",
            "#part",
            "",
        ] {
            assert_eq!(beside(other, folder), None, "{other}");
        }
        assert_eq!(beside("a.png", None), None, "bytes have nothing beside them");
    }

    #[test]
    fn only_pictures_in_the_documents_folder_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("notes");
        std::fs::create_dir_all(folder.join("img")).unwrap();
        for name in ["secret.svg", "notes/a.svg", "notes/img/b.svg"] {
            std::fs::write(dir.path().join(name), r#"<svg xmlns="http://www.w3.org/2000/svg" width="7" height="5"/>"#)
                .unwrap();
        }
        #[cfg(unix)]
        for (to, link) in [("secret.svg", "notes/link.svg"), ("notes/img", "notes/in"), ("", "notes/up")] {
            std::os::unix::fs::symlink(dir.path().join(to), dir.path().join(link)).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("loop.svg", folder.join("loop.svg")).unwrap();
        let absolute = |name: &str| dir.path().join(name).display().to_string().replace('\\', "/");
        let size = |target: &str| {
            let doc = finished(&format!("![]({target})"), Some(&folder));
            let Leaf::Image(picture) = &doc.rows[0].leaf else { panic!("{doc:?}") };
            picture.source.as_ref().map(|_| picture.size)
        };
        assert_eq!(size("a.svg"), Some(Some((7, 5))));
        assert_eq!(size("img/b.svg"), Some(Some((7, 5))));
        assert_eq!(size("img/../a.svg"), Some(Some((7, 5))));
        assert_eq!(size(&absolute("notes/a.svg")), Some(Some((7, 5))));
        #[cfg(unix)]
        assert_eq!(size("in/b.svg"), Some(Some((7, 5))), "a link to a folder in it");
        for outside in ["../secret.svg", "link.svg", "up/secret.svg", "loop.svg", "gone.svg", &absolute("secret.svg")] {
            assert_eq!(size(outside), None, "{outside}");
        }
    }
}
