+++
title = "Translation"
description = "Translate the texts nd writes into an app's interface with nd::texts::translate_with, test that none is missing, and declare the app's languages for macOS."
+++

Your app's own texts are yours to translate, with any library. nd adds some of its own: menu bar
items, dialog buttons, tooltips, and what a screen reader says for a control you gave no label. They
are English until you set a function that translates them. nd ships no translations and doesn't
detect the user's language.

## Translate nd's texts

Call `nd::texts::translate_with` in `main`, before the app starts, with a function from the English
text to your own:

```rust
fn dutch(text: &'static str) -> &'static str {
    match text {
        "Copy" => "Kopieer",
        "Toggle Sidebar" => "Navigatiekolom in- of uitklappen",
        "Quit {app}" => "Stop {app}",
        _ => text,
    }
}

fn main() -> nd::Result<()> {
    nd::texts::translate_with(dutch);
    notes::run()
}
```

- The first call counts. A later one does nothing.
- nd calls the function each time it draws or builds a text, so look the text up in a table or a
  `match`. nd takes no lock and allocates nothing for it.
- Return a text you don't know as it came.
- Words in braces, as in `{app}`, stand for a value that nd fills in. Keep the ones your translation
  needs, in any order.
- The names in the [semantic tree](../tooling/testing.md) are the translated ones, so set no
  translation in tests that find controls by nd's English names.

A menu titled with your translation of `File` or `Edit` is the standard File or Edit menu, as one
with the English title is.

macOS writes some texts itself, such as the items it adds to the Edit and Window menus, its file
dialogs, and its About panel. They follow the [languages you declare](#declare-your-languages).

## Declare your languages

`languages` in `nativedesktop.toml` names the languages your app comes in, as BCP 47 tags, with the
one it falls back to first:

```toml
[app]
id = "dev.example.notes"
languages = ["en", "nl", "pt-BR"]
```

`nd package mac` writes them to the bundle's `Info.plist` as
[`CFBundleLocalizations`](https://developer.apple.com/documentation/bundleresources/information-property-list/cfbundlelocalizations),
and the first as `CFBundleDevelopmentRegion`. macOS then offers them for the app in System Settings
under **Language & Region**, and shows its own texts in the app in the language that the user chose.
It needs no `.lproj` folders.

## Test that none is missing

`nd::texts::ALL` lists every text, so a test can tell you what a new version of nd added:

```rust
#[test]
fn every_nd_text_is_translated() {
    let missing: Vec<_> = nd::texts::ALL.iter().filter(|text| !CATALOG.contains_key(**text)).collect();
    assert!(missing.is_empty(), "{missing:?}");
}
```

The texts:

<!-- docs:snippet crates/nd-core/src/texts.rs#all -->
