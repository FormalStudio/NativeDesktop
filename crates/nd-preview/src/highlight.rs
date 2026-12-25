use std::sync::LazyLock;
use std::time::Duration;

use nd_core::time::Instant;
use serde::{Deserialize, Serialize};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

/// What a run of source text is. The theme decides its colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Token {
    #[default]
    Text,
    Comment,
    String,
    Number,
    Keyword,
    Function,
    Type,
    /// A tag's name in markup, a key in data.
    Tag,
    Inserted,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub text: String,
    pub token: Token,
}

pub type Line = Vec<Run>;

/// Whether every line is at most `letters` long, in as many runs or fewer.
pub(crate) fn fits(lines: &[Line], letters: usize) -> bool {
    lines
        .iter()
        .all(|line| line.len() <= letters && line.iter().map(|run| run.text.chars().count()).sum::<usize>() <= letters)
}

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// The scopes a token goes by, the more telling first.
static SCOPES: LazyLock<Vec<(Scope, Token)>> = LazyLock::new(|| {
    [
        ("markup.inserted", Token::Inserted),
        ("markup.deleted", Token::Deleted),
        ("comment", Token::Comment),
        ("constant.numeric", Token::Number),
        ("constant.language", Token::Number),
        ("constant.character", Token::Number),
        ("entity.name.tag", Token::Tag),
        ("support.type.property-name", Token::Tag),
        ("string", Token::String),
        ("storage.type", Token::Keyword),
        ("storage.modifier", Token::Keyword),
        ("keyword.operator", Token::Text),
        ("keyword", Token::Keyword),
        ("entity.name.function", Token::Function),
        ("support.function", Token::Function),
        ("variable.function", Token::Function),
        ("entity.name", Token::Type),
        ("support.type", Token::Type),
        ("support.class", Token::Type),
        ("markup.heading", Token::Keyword),
    ]
    .into_iter()
    .filter_map(|(scope, token)| Some((Scope::new(scope).ok()?, token)))
    .collect()
});

static KEY: LazyLock<Option<Scope>> = LazyLock::new(|| Scope::new("meta.mapping.key").ok());

/// How long marking one file's syntax may take; the lines after stay plain.
const BUDGET: Duration = Duration::from_millis(600);

fn syntax_for(name: &str, first: &str) -> Option<&'static SyntaxReference> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let extension = base.rsplit_once('.').map_or(base, |(_, e)| e).to_ascii_lowercase();
    let alias = match extension.as_str() {
        "jsonc" | "webmanifest" | "geojson" => "json",
        "mjs" | "cjs" => "js",
        "mts" | "cts" => "ts",
        "bashrc" | "zshrc" | "profile" | "pkgbuild" | "zsh" => "sh",
        "desktop" | "service" | "conf" => "ini",
        "star" => "py",
        "plist" => "xml",
        other => other,
    };
    let set = &*SYNTAXES;
    set.find_syntax_by_extension(base)
        .or_else(|| set.find_syntax_by_extension(alias))
        .or_else(|| set.find_syntax_by_token(alias))
        .or_else(|| set.find_syntax_by_first_line(first))
}

fn token_of(stack: &ScopeStack) -> Token {
    let scopes = stack.as_slice();
    let found = scopes.iter().rev().find_map(|scope| SCOPES.iter().find(|(prefix, _)| prefix.is_prefix_of(*scope)));
    match found {
        // A key of JSON or YAML is a string too, inside its mapping's key.
        Some((_, Token::String)) if scopes.iter().any(|s| KEY.is_some_and(|key| key.is_prefix_of(*s))) => Token::Tag,
        Some((_, token)) => *token,
        None => Token::Text,
    }
}

/// The lines of `text`, marked by the language `name` (a file's name or a language's) stands for.
pub(crate) fn highlight(text: &str, name: &str) -> Vec<Line> {
    highlight_within(BUDGET, text, name)
}

fn highlight_within(budget: Duration, text: &str, name: &str) -> Vec<Line> {
    let plain = |line: &str| vec![Run { text: line.to_owned(), token: Token::Text }];
    let first = text.lines().next().unwrap_or_default();
    let Some(syntax) = syntax_for(name, first).filter(|s| s.name != "Plain Text") else {
        return text.lines().map(plain).collect();
    };
    let started = Instant::now();
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut spent = false;
    let mut line_of = |line: &str| -> Option<Line> {
        let ops = state.parse_line(line, &SYNTAXES).ok()?;
        let mut runs: Line = Vec::new();
        let mut push = |text: &str, token: Token| {
            let text = text.trim_end_matches('\n');
            if text.is_empty() {
                return;
            }
            match runs.last_mut() {
                Some(last) if last.token == token => last.text.push_str(text),
                _ => runs.push(Run { text: text.to_owned(), token }),
            }
        };
        let mut from = 0;
        for (at, op) in &ops {
            if *at > from {
                push(&line[from..*at], token_of(&stack));
                from = *at;
            }
            stack.apply(op).ok()?;
        }
        push(&line[from..], token_of(&stack));
        Some(runs)
    };
    let mut lines = Vec::new();
    for line in text.split_inclusive('\n') {
        spent = spent || started.elapsed() > budget;
        let marked = if spent { None } else { line_of(line) };
        // A syntax that fails on one line has lost its place for the rest.
        spent |= marked.is_none();
        lines.push(marked.unwrap_or_else(|| plain(line.trim_end_matches('\n'))));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a deadline, which a busy machine would miss.
    fn highlight(text: &str, name: &str) -> Vec<Line> {
        highlight_within(Duration::MAX, text, name)
    }

    fn token(lines: &[Line], text: &str) -> Token {
        lines.iter().flatten().find(|r| r.text.contains(text)).unwrap_or_else(|| panic!("{text} in {lines:?}")).token
    }

    #[test]
    fn rust_is_marked_and_keeps_its_text() {
        let code = "// hi\nfn main() {\n    let s = \"x\";\n    7\n}\n";
        let lines = highlight(code, "main.rs");
        assert_eq!(token(&lines, "hi"), Token::Comment);
        assert_eq!(token(&lines, "fn"), Token::Keyword);
        assert_eq!(token(&lines, "main"), Token::Function);
        assert_eq!(token(&lines, "x"), Token::String);
        assert_eq!(token(&lines, "7"), Token::Number);
        let back: String = lines.iter().map(|l| l.iter().map(|r| r.text.as_str()).collect::<String>() + "\n").collect();
        assert_eq!(back, code);
    }

    #[test]
    fn a_language_by_name_and_json_keys() {
        assert_eq!(token(&highlight("def f(): pass", "python"), "def"), Token::Keyword);
        let json = highlight("{\"key\": \"value\"}", "a.json");
        assert_eq!(token(&json, "value"), Token::String);
        assert_eq!(token(&json, "key"), Token::Tag);
    }

    #[test]
    fn past_its_time_the_rest_is_plain_and_whole() {
        let lines = highlight_within(Duration::ZERO, "fn a() {}\nfn b() {}\n", "main.rs");
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[1][0].text.as_str(), lines[1][0].token), ("fn b() {}", Token::Text));
    }

    #[test]
    fn an_unknown_language_is_plain() {
        assert_eq!(highlight("a b\n\nc", "x.unknown").len(), 3);
        assert_eq!(token(&highlight("fn main", "notes.txt"), "fn main"), Token::Text);
    }
}
