//! The list of nd's own texts against the sources that show them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use nd_core::texts::{self, ALL};
use nd_core::tr;

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Every source file of nd's crates, without its test modules and comments.
fn sources() -> Vec<(PathBuf, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let src = entry.unwrap().path().join("src");
        if src.is_dir() {
            walk(&src, &mut files);
        }
    }
    // The list itself, and the developer's overlay of frame times.
    files.retain(|f| !f.ends_with("nd-core/src/texts.rs") && !f.ends_with("nd/src/hud.rs"));
    files
        .into_iter()
        .map(|f| {
            let code = shown_code(&std::fs::read_to_string(&f).unwrap());
            (f, code)
        })
        .collect()
}

fn shown_code(source: &str) -> String {
    let mut out = String::new();
    let mut lines = source.lines().peekable();
    while let Some(line) = lines.next() {
        if line == "#[cfg(test)]" && lines.peek().is_some_and(|l| l.starts_with("mod ") && l.ends_with('{')) {
            lines.by_ref().find(|l| *l == "}");
        } else if !line.trim_start().starts_with("//") {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// The string literals that follow `before` in `code`, across line breaks.
fn literals_after<'a>(code: &'a str, before: &str) -> Vec<&'a str> {
    code.match_indices(before)
        .filter_map(|(at, _)| {
            let rest = code[at + before.len()..].trim_start().strip_prefix('"')?;
            Some(&rest[..rest.find('"')?])
        })
        .collect()
}

#[test]
fn every_listed_text_is_shown_somewhere() {
    let sources = sources();
    let used: BTreeSet<&str> = sources.iter().flat_map(|(_, code)| literals_after(code, "tr!(")).collect();
    let unused: Vec<_> = ALL.iter().filter(|text| !used.contains(**text)).collect();
    assert!(unused.is_empty(), "not shown by nd: {unused:?}");
    assert_eq!(ALL.iter().collect::<BTreeSet<_>>().len(), ALL.len(), "a text is listed twice");
}

#[test]
fn no_control_is_named_past_the_translation() {
    let mut missed = Vec::new();
    for (file, code) in sources() {
        for before in [
            ".aria_label(",
            ".tooltip(",
            ".label(",
            ".placeholder(",
            "setToolTip(Some(&NSString::from_str(",
            "setAccessibilityLabel(Some(&NSString::from_str(",
            "Menu::new(",
            "Alert::new(",
            ".cancel(",
        ] {
            for text in literals_after(&code, before) {
                if text.contains(char::is_alphabetic) {
                    missed.push(format!("{}: {before}\"{text}\"", file.display()));
                }
            }
        }
    }
    assert!(missed.is_empty(), "put these in `tr!`:\n{}", missed.join("\n"));
}

/// The only test here that sets the translation: there is one per process.
#[test]
fn a_text_is_translated_and_filled() {
    assert_eq!(tr!("Undo"), "Undo");
    texts::translate_with(|text| match text {
        "Copy" => "Kopieer",
        "{month} {day}" => "{day} {month}",
        "Remove {name}" => "{naam} verwijderen: {name}",
        _ => text,
    });
    texts::translate_with(|_| "again");
    assert_eq!(tr!("Copy"), "Kopieer");
    assert_eq!(tr!("Paste"), "Paste");
    assert_eq!(tr!("{month} {day}", month = "januari", day = 5), "5 januari");
    assert_eq!(tr!("Remove {name}", name = "{name}.png"), "{naam} verwijderen: {name}.png");
}
