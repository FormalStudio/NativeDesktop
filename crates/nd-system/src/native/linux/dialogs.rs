//! File dialogs: the desktop portal's, or zenity's where no portal has one.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use futures_executor::block_on;
use nd_dbus::RequestToken;
use percent_encoding::percent_decode_str;
use zbus::zvariant::Value;

use crate::backend::Reply;
use crate::{Error, FileFilter, OpenOptions, PickKind, Result, SaveOptions};

const CHOOSER: &str = "org.freedesktop.portal.FileChooser";
/// How long the bus and the portal may take for a call. What the user takes is not in it.
const PORTAL_ANSWERS: Duration = Duration::from_secs(25);
/// What zenity writes between paths. A name can hold a line break, but a path that a file chooser
/// gives has two slashes in a row only at its start.
const SEPARATOR: &str = "\n//\n";

/// What both kinds of dialog have.
#[derive(Default)]
struct Dialog {
    title: String,
    parent: String,
    directory: Option<PathBuf>,
    filters: Vec<FileFilter>,
}

pub fn open(options: OpenOptions, reply: Reply<Option<Vec<PathBuf>>>) {
    std::thread::spawn(move || {
        let OpenOptions { title, directory, filters, multiple, pick, parent } = options;
        let dialog = Dialog::new(title, parent, directory, filters);
        let folders = pick == PickKind::Folders;
        let portal = HashMap::from([("multiple", multiple.into()), ("directory", folders.into())]);
        let zenity: Vec<&str> = [(multiple, "--multiple"), (folders, "--directory")]
            .iter()
            .filter(|(on, _)| *on)
            .map(|(_, a)| *a)
            .collect();
        reply.send(dialog.ask("OpenFile", portal, &zenity, None));
    });
}

pub fn save(options: SaveOptions, reply: Reply<Option<PathBuf>>) {
    std::thread::spawn(move || {
        let SaveOptions { title, directory, file_name, filters, parent } = options;
        let dialog = Dialog::new(title, parent, directory, filters);
        let portal = file_name.iter().map(|name| ("current_name", name.clone().into())).collect();
        let zenity = ["--save", "--confirm-overwrite"];
        let picked = dialog.ask("SaveFile", portal, &zenity, file_name.as_deref());
        reply.send(picked.map(|paths| paths.and_then(|paths| paths.into_iter().next())));
    });
}

impl Dialog {
    fn new(
        title: Option<String>,
        parent: Option<String>,
        directory: Option<PathBuf>,
        filters: Vec<FileFilter>,
    ) -> Self {
        // Another program reads a relative path from its own folder.
        let directory = directory.map(|dir| std::path::absolute(&dir).unwrap_or(dir));
        Self { title: title.unwrap_or_default(), parent: parent.unwrap_or_default(), directory, filters }
    }

    fn ask(
        &self,
        method: &str,
        options: HashMap<&str, Value<'_>>,
        zenity: &[&str],
        name: Option<&str>,
    ) -> Result<Option<Vec<PathBuf>>> {
        let picked = block_on(self.portal(method, options)).or_else(|portal| {
            self.zenity(zenity, name)
                .map_err(|zenity| Error::Platform(format!("the portal: {portal}; zenity: {zenity}")))
        });
        Ok(picked?.filter(|paths| !paths.is_empty()))
    }

    async fn portal(&self, method: &str, mut options: HashMap<&str, Value<'_>>) -> zbus::Result<Option<Vec<PathBuf>>> {
        let token = RequestToken::new();
        options.insert("handle_token", token.as_str().into());
        if let Some(dir) = &self.directory {
            options.insert("current_folder", [dir.as_os_str().as_bytes(), b"\0"].concat().into());
        }
        // Each pattern has its kind before it: 0 is a glob, 1 a MIME type.
        let filters: Vec<(&str, Vec<(u32, String)>)> = self
            .filters
            .iter()
            .filter(|f| !f.extensions.is_empty() || !f.types.is_empty())
            .map(|f| {
                let types = f.types.iter().map(|kind| (1, kind.clone()));
                (f.name.as_str(), globs(f).map(|glob| (0, glob)).chain(types).collect())
            })
            .collect();
        if !filters.is_empty() {
            options.insert("filters", filters.into());
        }
        let bus = zbus::connection::Builder::session()?.method_timeout(PORTAL_ANSWERS).build().await?;
        let body = (self.parent.as_str(), self.title.as_str(), options);
        let Some(mut results) = nd_dbus::portal_request(&bus, CHOOSER, method, &token, &body).await? else {
            return Ok(None);
        };
        let uris = results.remove("uris").ok_or(zbus::Error::Failure("no files in the answer".into()))?;
        Ok(Some(Vec::<String>::try_from(uris)?.iter().filter_map(|uri| file_path(uri)).collect()))
    }

    fn zenity(&self, args: &[&str], name: Option<&str>) -> std::result::Result<Option<Vec<PathBuf>>, String> {
        let mut command = Command::new("zenity");
        command.args(["--file-selection", &format!("--separator={SEPARATOR}")]).args(args);
        if !self.title.is_empty() {
            command.arg(format!("--title={}", self.title));
        }
        // It takes the folder to start in with a slash at its end, and the name after that.
        let mut start = self.directory.clone().map(|dir| dir.join("").into_os_string()).unwrap_or_default();
        start.push(name.unwrap_or_default());
        if !start.is_empty() {
            command.arg([OsStr::new("--filename="), &start].into_iter().collect::<OsString>());
        }
        for filter in self.filters.iter().filter(|f| !f.extensions.is_empty()) {
            let globs: Vec<String> = globs(filter).collect();
            command.arg(format!("--file-filter={} | {}", filter.name, globs.join(" ")));
        }
        let done = command.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
        let said = String::from_utf8_lossy(&done.stderr);
        match done.status.code() {
            Some(0) => Ok(Some(zenity_paths(&done.stdout))),
            // GTK leaves with the code of a cancel when there is no display to show the dialog on.
            Some(1) if !said.contains("open display") => Ok(None),
            _ => Err(format!("{}: {}", done.status, said.trim())),
        }
    }
}

fn zenity_paths(mut printed: &[u8]) -> Vec<PathBuf> {
    printed = printed.strip_suffix(b"\n").unwrap_or(printed);
    let mut paths = Vec::new();
    while !printed.is_empty() {
        let end = printed.windows(SEPARATOR.len()).position(|w| w == SEPARATOR.as_bytes());
        let (path, rest) = match end {
            Some(end) => (&printed[..end], &printed[end + SEPARATOR.len()..]),
            None => (printed, &[][..]),
        };
        paths.push(PathBuf::from(OsString::from_vec(path.to_vec())));
        printed = rest;
    }
    paths.retain(|path| path.has_root());
    paths
}

/// GTK compares the case too, and a camera writes `.JPG`.
fn globs(filter: &FileFilter) -> impl Iterator<Item = String> {
    filter.extensions.iter().flat_map(|extension| {
        if matches!(extension.as_str(), "" | "*") {
            return vec!["*".into()];
        }
        let mut all = vec![extension.to_ascii_lowercase(), extension.clone(), extension.to_ascii_uppercase()];
        all.dedup();
        all.iter().map(|e| format!("*.{e}")).collect()
    })
}

/// The path of a `file:` URI on this machine.
fn file_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    let path: Vec<u8> = percent_decode_str(path).collect();
    Some(PathBuf::from(OsString::from_vec(path))).filter(|path| path.has_root())
}
