//! The document portal's file transfer. A sandboxed app cannot open the paths of a `text/uri-list`,
//! so the source of a drag also offers a key, which the portal trades for paths the receiver can
//! open. GTK offers and takes the same two types.

use std::ffi::CString;
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use ashpd::zbus::zvariant::{Fd, Value};
use ashpd::zbus::{Connection, Proxy};
use collections::HashMap;

/// The second is the name GTK 3 and 4 gave the type at first.
pub(crate) const MIME_TYPES: [&str; 2] = [
    "application/vnd.portal.filetransfer",
    "application/vnd.portal.files",
];

/// D-Bus messages carry a limited number of file descriptors.
const FILES_PER_CALL: usize = 16;

static AVAILABLE: AtomicBool = AtomicBool::new(false);

/// Whether [`probe`] found the portal. A drag offers its types at once, so it cannot ask then.
pub(crate) fn available() -> bool {
    AVAILABLE.load(Ordering::Relaxed)
}

pub(crate) async fn probe() {
    let found = async { portal().await?.get_property::<u32>("version").await }.await;
    AVAILABLE.store(found.is_ok(), Ordering::Relaxed);
}

/// The portal drops a transfer as soon as the connection that started it closes.
async fn connection() -> ashpd::zbus::Result<&'static Connection> {
    static CONNECTION: OnceLock<Connection> = OnceLock::new();
    if let Some(connection) = CONNECTION.get() {
        return Ok(connection);
    }
    let connection = Connection::session().await?;
    Ok(CONNECTION.get_or_init(|| connection))
}

async fn portal() -> ashpd::zbus::Result<Proxy<'static>> {
    Proxy::new(
        connection().await?,
        "org.freedesktop.portal.Documents",
        "/org/freedesktop/portal/documents",
        "org.freedesktop.portal.FileTransfer",
    )
    .await
}

/// The portal turns the whole transfer down when it is asked to let the receiver write a file this
/// app cannot write itself.
fn writable(path: &Path) -> bool {
    CString::new(path.as_os_str().as_bytes())
        .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
}

/// Registers `paths` with the portal and returns the key for them.
pub(crate) async fn register(paths: Vec<PathBuf>) -> anyhow::Result<String> {
    let portal = portal().await?;
    let options = HashMap::from_iter([
        (
            "writable",
            Value::from(paths.iter().all(|path| writable(path))),
        ),
        ("autostop", Value::from(true)),
    ]);
    let key: String = portal.call("StartTransfer", &(options,)).await?;
    let none = HashMap::<&str, Value>::default();
    for paths in paths.chunks(FILES_PER_CALL) {
        let files = paths
            .iter()
            .map(|path| {
                let file = File::options()
                    .read(true)
                    .custom_flags(libc::O_PATH | libc::O_CLOEXEC)
                    .open(path)?;
                Ok(Fd::from(OwnedFd::from(file)))
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        portal
            .call::<_, _, ()>("AddFiles", &(&key, files, &none))
            .await?;
    }
    Ok(key)
}

/// The paths another app registered under `key`.
pub(crate) async fn retrieve(key: &str) -> anyhow::Result<Vec<PathBuf>> {
    let none = HashMap::<&str, Value>::default();
    let paths: Vec<String> = portal().await?.call("RetrieveFiles", &(key, none)).await?;
    Ok(paths.into_iter().map(PathBuf::from).collect())
}
