//! Text, Markdown, tables and source with its syntax marked: parsed in the helper from the bytes
//! the app read, and checked here before any of it is laid out.

use std::path::Path;

use nd_helper::{Bounds, Message};
use serde::{Deserialize, Serialize};

use crate::document::Content;
use crate::input::{Cancel, Held};
use crate::kind::Kind;
use crate::markdown::Markdown;
use crate::reader::{DEADLINE, WRITERS};
use crate::table::Table;
use crate::text::{self, TextFile};

#[derive(Serialize, Deserialize)]
struct Question {
    form: Form,
    name: String,
    cut: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Form {
    Text,
    Table,
    Markdown,
}

#[derive(Serialize, Deserialize)]
enum Answer {
    /// Bytes that are no text.
    Nothing,
    Text(TextFile),
    Table(Table, TextFile),
    Markdown(Markdown, TextFile),
}

/// The most of an answer there is: the text twice, with what it is marked as.
const LONGEST: u64 = 24 << 20;

/// The text in `held`, for a file called `name` in `folder`.
pub(crate) fn read(
    held: &Held,
    kind: Kind,
    name: &str,
    folder: Option<&Path>,
    cancel: &Cancel,
) -> Result<Content, String> {
    let (bytes, cut) = held.head(text::MAX_BYTES).map_err(|e| e.to_string())?;
    let form = match kind {
        Kind::Markdown => Form::Markdown,
        Kind::Table => Form::Table,
        _ => Form::Text,
    };
    let question = Message::new(&Question { form, name: name.to_owned(), cut }, bytes);
    let bounds = Bounds { deadline: DEADLINE, head: LONGEST, body: 0 };
    let answer = WRITERS.ask(|_| question, &bounds, || !cancel.is_cancelled()).ok_or("cancelled")??;
    checked(answer.head()?, folder, cancel).ok_or_else(|| "the helper sent no text".to_owned())
}

fn checked(answer: Answer, folder: Option<&Path>, cancel: &Cancel) -> Option<Content> {
    Some(match answer {
        Answer::Nothing => Content::Nothing,
        Answer::Text(file) => Content::Text(file.checked()?),
        Answer::Table(table, file) => Content::Table(table.checked()?, file.checked()?),
        Answer::Markdown(document, file) => {
            Content::Markdown(document.checked()?.resolved(folder, cancel), file.checked()?)
        }
    })
}

/// In the helper.
pub(crate) fn parse(message: Message) -> Result<Message, String> {
    let Question { form, name, cut } = message.head()?;
    let answer = match text::decode(&message.body, cut) {
        None => Answer::Nothing,
        Some(text) => {
            let file = |text: &str| TextFile::new(text, &name, cut);
            match form {
                Form::Markdown => {
                    let mut document = Markdown::parse(&text);
                    document.cut |= cut;
                    Answer::Markdown(document, file(&text))
                }
                Form::Table => match Table::read(&text, cut) {
                    Some(table) => Answer::Table(table, file(&text)),
                    None => Answer::Text(file(&text)),
                },
                Form::Text if text.trim_start().starts_with(['{', '[']) => {
                    Answer::Text(file(text::reindent_json(&text).as_deref().unwrap_or(&text)))
                }
                Form::Text => Answer::Text(file(&text)),
            }
        }
    };
    Ok(Message::new(&answer, Vec::new()))
}
