use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::highlight::{Line, highlight};

/// A Markdown document as blocks to lay out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Markdown {
    /// The metadata a file opens with between `---` lines, as keys and values.
    pub front: Vec<(String, String)>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        words: Vec<Words>,
    },
    Paragraph(Vec<Words>),
    /// `start` is the first number of an ordered list.
    List {
        start: Option<u64>,
        items: Vec<(Option<Task>, Vec<Block>)>,
    },
    Quote(Vec<Block>),
    Code {
        lines: Vec<Line>,
    },
    Table {
        align: Vec<Align>,
        head: Vec<Vec<Words>>,
        rows: Vec<Vec<Vec<Words>>>,
    },
    /// `target` is as written: a path beside the file, a `data:` URL, or a remote one.
    Image {
        target: String,
        alt: String,
    },
    Rule,
}

/// A task list's box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Open,
    Done,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
}

/// A run of words in one style.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Words {
    pub text: String,
    pub style: Style,
    pub link: Option<String>,
}

/// Lists and quotes nested past this are dropped, before their layout runs out of stack.
const MAX_DEPTH: usize = 24;
const MAX_BLOCKS: usize = 20_000;

impl Markdown {
    pub fn parse(source: &str) -> Self {
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_GFM
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
            | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
        let mut reader = Reader { events: Parser::new_ext(source, options), front: Vec::new(), made: 0 };
        let blocks = reader.blocks(0);
        Self { front: reader.front, blocks }
    }
}

struct Reader<'a> {
    events: Parser<'a>,
    front: Vec<(String, String)>,
    made: usize,
}

/// The inline content of one block, with the pictures found in it.
#[derive(Default)]
struct Inline {
    words: Vec<Words>,
    style: Style,
    link: Option<String>,
    images: Vec<Block>,
}

impl Inline {
    fn push(&mut self, text: &str) {
        match self.words.last_mut() {
            Some(last) if last.style == self.style && last.link == self.link => last.text.push_str(text),
            _ => self.words.push(Words { text: text.to_owned(), style: self.style, link: self.link.clone() }),
        }
    }

    /// The paragraph, or the blocks it and its pictures make.
    fn finish(self, out: &mut Vec<Block>) {
        if self.words.iter().any(|w| !w.text.trim().is_empty()) {
            out.push(Block::Paragraph(trimmed(self.words)));
        }
        out.extend(self.images);
    }
}

fn trimmed(mut words: Vec<Words>) -> Vec<Words> {
    if let Some(last) = words.last_mut() {
        last.text.truncate(last.text.trim_end().len());
    }
    words
}

impl Reader<'_> {
    /// The blocks up to the end of the container the last event opened.
    fn blocks(&mut self, depth: usize) -> Vec<Block> {
        let mut out = Vec::new();
        let mut inline = Inline::default();
        while let Some(event) = self.events.next() {
            self.made += 1;
            if self.made > MAX_BLOCKS * 20 || out.len() > MAX_BLOCKS {
                break;
            }
            // The text of a tight list's item comes with no paragraph around it.
            match event {
                Event::Start(tag) if is_block(&tag) => {
                    std::mem::take(&mut inline).finish(&mut out);
                    self.block(tag, depth, &mut out);
                }
                Event::Rule => {
                    std::mem::take(&mut inline).finish(&mut out);
                    out.push(Block::Rule);
                }
                Event::End(end) if !is_inline(end) => break,
                other => self.inline(other, &mut inline),
            }
        }
        inline.finish(&mut out);
        out
    }

    fn block(&mut self, tag: Tag<'_>, depth: usize, out: &mut Vec<Block>) {
        match tag {
            Tag::Paragraph => self.words(TagEnd::Paragraph).finish(out),
            Tag::Heading { level, .. } => {
                let inline = self.words(TagEnd::Heading(level));
                if !inline.words.is_empty() {
                    out.push(Block::Heading { level: level as u8, words: trimmed(inline.words) });
                }
                out.extend(inline.images);
            }
            Tag::CodeBlock(kind) => {
                let language = match &kind {
                    CodeBlockKind::Fenced(info) => info.split([' ', ',', '{']).next().unwrap_or_default().to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                let code = self.text(TagEnd::CodeBlock);
                out.push(Block::Code { lines: highlight(code.trim_end_matches('\n'), &language) });
            }
            Tag::MetadataBlock(kind) => {
                let text = self.text(TagEnd::MetadataBlock(kind));
                self.front = front(&text);
            }
            Tag::HtmlBlock => html(&self.text(TagEnd::HtmlBlock), out),
            Tag::BlockQuote(_) => {
                let inner = self.nested(depth);
                out.push(Block::Quote(inner));
            }
            Tag::List(start) => out.push(self.list(start, depth)),
            Tag::Table(align) => out.push(self.table(align)),
            // A footnote's text, where the document has it.
            _ => out.extend(self.nested(depth)),
        }
    }

    fn nested(&mut self, depth: usize) -> Vec<Block> {
        if depth < MAX_DEPTH {
            return self.blocks(depth + 1);
        }
        // The events are still read, or the containers around lose count.
        let mut open = 1;
        while open > 0 {
            match self.events.next() {
                Some(Event::Start(_)) => open += 1,
                Some(Event::End(_)) => open -= 1,
                Some(_) => {}
                None => break,
            }
        }
        Vec::new()
    }

    fn list(&mut self, start: Option<u64>, depth: usize) -> Block {
        let mut items = Vec::new();
        while let Some(event) = self.events.next() {
            match event {
                Event::Start(Tag::Item) => {
                    let mut inner = self.nested(depth);
                    items.push((task(&mut inner), inner));
                }
                Event::End(TagEnd::List(_)) => break,
                _ => {}
            }
        }
        Block::List { start, items }
    }

    fn table(&mut self, align: Vec<Alignment>) -> Block {
        let align = align
            .into_iter()
            .map(|a| match a {
                Alignment::Center => Align::Center,
                Alignment::Right => Align::End,
                _ => Align::Start,
            })
            .collect();
        let (mut head, mut rows, mut row) = (Vec::new(), Vec::new(), Vec::new());
        while let Some(event) = self.events.next() {
            match event {
                Event::Start(Tag::TableCell) => row.push(trimmed(self.words(TagEnd::TableCell).words)),
                Event::End(TagEnd::TableHead) => head = std::mem::take(&mut row),
                Event::End(TagEnd::TableRow) => rows.push(std::mem::take(&mut row)),
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        Block::Table { align, head, rows }
    }

    /// The inline content up to `end`.
    fn words(&mut self, end: TagEnd) -> Inline {
        let mut inline = Inline::default();
        while let Some(event) = self.events.next() {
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
            Event::TaskListMarker(done) => to.push(if done { TASK_DONE } else { TASK_OPEN }),
            Event::FootnoteReference(name) => to.push(&format!("[{name}]")),
            Event::InlineHtml(tag) | Event::Html(tag) => {
                if tag.to_ascii_lowercase().starts_with("<br") {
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
                to.images.push(Block::Image { target: dest_url.into_string(), alt });
            }
            _ => {}
        }
    }

    fn text(&mut self, end: TagEnd) -> String {
        let mut out = String::new();
        for event in self.events.by_ref() {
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

// Private use, so no document's own text is taken for a marker.
const TASK_OPEN: &str = "\u{e000}";
const TASK_DONE: &str = "\u{e001}";

/// Takes the task marker off the front of an item.
fn task(blocks: &mut [Block]) -> Option<Task> {
    let Some(Block::Paragraph(words)) = blocks.first_mut() else { return None };
    let first = &mut words.first_mut()?.text;
    for (mark, task) in [(TASK_OPEN, Task::Open), (TASK_DONE, Task::Done)] {
        if let Some(rest) = first.strip_prefix(mark) {
            *first = rest.to_owned();
            return Some(task);
        }
    }
    None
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

/// What a scrap of HTML shows without a browser: its pictures and its words. Scripts and styles
/// are neither.
fn html(source: &str, out: &mut Vec<Block>) {
    let mut words = String::new();
    let mut rest = source;
    while let Some(open) = rest.find('<') {
        words.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            rest = "";
            break;
        };
        let tag = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        if tag.starts_with("!--") && !tag.ends_with("--") {
            rest = rest.split_once("-->").map_or("", |(_, after)| after);
            continue;
        }
        let name = tag.split([' ', '\n', '/']).next().unwrap_or_default().to_ascii_lowercase();
        match name.as_str() {
            "img" => {
                if let Some(target) = attribute(tag, "src") {
                    out.push(Block::Image { target, alt: attribute(tag, "alt").unwrap_or_default() });
                }
            }
            "script" | "style" => {
                let end = format!("</{name}");
                rest = rest.to_ascii_lowercase().find(&end).map_or("", |at| &rest[at..]);
            }
            _ => {}
        }
    }
    words.push_str(rest);
    let text = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if !text.is_empty() {
        out.push(Block::Paragraph(vec![Words { text, ..Words::default() }]));
    }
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
    for line in text.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')) {
        let own = !line.starts_with([' ', '\t', '-']);
        let pair = line.split_once(':').or_else(|| line.split_once('='));
        match (pair, out.last_mut()) {
            (Some((key, value)), _) if own => {
                let value = value.trim().trim_matches(['"', '\'']);
                let value = if matches!(value, "|" | ">" | "|-" | ">-") { "" } else { value };
                out.push((key.trim().to_owned(), value.to_owned()));
            }
            (_, Some((_, value))) => {
                let more = line.trim();
                let (join, more) = match more.strip_prefix("- ") {
                    Some(item) => (", ", item),
                    None => (" ", more),
                };
                if !value.is_empty() {
                    value.push_str(join);
                }
                value.push_str(more.trim_matches(['"', '\'']));
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(words: &[Words]) -> String {
        words.iter().map(|w| w.text.as_str()).collect()
    }

    #[test]
    fn front_matter_is_metadata_and_not_a_heading() {
        let doc = Markdown::parse(
            "---\nname: poke\ndescription: >\n  Use when a\n  prompt\ntags:\n  - a\n  - b\n---\n\n# Title\n\nBody",
        );
        let front: Vec<_> = doc.front.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(front, [("name", "poke"), ("description", "Use when a prompt"), ("tags", "a, b")]);
        assert!(matches!(&doc.blocks[0], Block::Heading { level: 1, words } if text(words) == "Title"));
        assert_eq!(doc.blocks.len(), 2);
    }

    #[test]
    fn words_carry_their_style_and_link() {
        let doc = Markdown::parse("a **b _c_** `d` ~~e~~ [f](https://x.example)");
        let Block::Paragraph(words) = &doc.blocks[0] else { panic!() };
        let of = |t: &str| words.iter().find(|w| w.text == t).unwrap_or_else(|| panic!("{t} in {words:?}"));
        assert!(of("b ").style.bold && !of("b ").style.italic);
        assert!(of("c").style.bold && of("c").style.italic);
        assert!(of("d").style.code && of("e").style.strike);
        assert_eq!(of("f").link.as_deref(), Some("https://x.example"));
    }

    #[test]
    fn lists_nest_and_tasks_have_a_box() {
        let doc = Markdown::parse("3. one\n4. two\n   - [x] done\n   - [ ] open\n\nafter");
        let Block::List { start: Some(3), items } = &doc.blocks[0] else { panic!("{doc:?}") };
        assert_eq!(items.len(), 2);
        let Block::List { start: None, items: inner } = &items[1].1[1] else { panic!("{items:?}") };
        assert_eq!((inner[0].0, inner[1].0), (Some(Task::Done), Some(Task::Open)));
        assert!(matches!(&inner[0].1[0], Block::Paragraph(w) if text(w).trim() == "done"));
        assert!(matches!(&doc.blocks[1], Block::Paragraph(w) if text(w) == "after"));
    }

    #[test]
    fn tables_code_quotes_and_pictures() {
        let doc = Markdown::parse(
            "| a | b |\n|:-:|--:|\n| 1 | **2** |\n\n```rust\nfn x() {}\n```\n\n> quoted\n\nsee ![alt](img/a.png)\n\n---",
        );
        let Block::Table { align, head, rows } = &doc.blocks[0] else { panic!() };
        assert_eq!((align.as_slice(), head.len(), rows.len()), ([Align::Center, Align::End].as_slice(), 2, 1));
        assert!(matches!(&doc.blocks[1], Block::Code { lines } if lines.len() == 1 && lines[0].len() > 1));
        assert!(matches!(&doc.blocks[2], Block::Quote(b) if b.len() == 1));
        assert!(matches!(&doc.blocks[3], Block::Paragraph(_)));
        assert_eq!(doc.blocks[4], Block::Image { target: "img/a.png".into(), alt: "alt".into() });
        assert_eq!(doc.blocks[5], Block::Rule);
    }

    #[test]
    fn html_gives_its_words_and_pictures_and_runs_nothing() {
        let doc = Markdown::parse(
            "<p align=\"center\">\n<img src=\"logo.png\" alt=\"Logo\"/>\n<b>Hi</b> there\n</p>\n<script>alert(1)</script>\n",
        );
        assert_eq!(doc.blocks[0], Block::Image { target: "logo.png".into(), alt: "Logo".into() });
        assert!(matches!(&doc.blocks[1], Block::Paragraph(w) if text(w) == "Hi there"), "{doc:?}");
        assert!(!format!("{doc:?}").contains("alert"));
    }

    #[test]
    fn deep_nesting_ends_and_keeps_what_follows() {
        let doc = Markdown::parse(&format!("{} deep\n\nafter", ">".repeat(500)));
        assert!(matches!(doc.blocks.last(), Some(Block::Paragraph(w)) if text(w) == "after"));
    }
}
