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

use ashpd::zbus::message::{Message, Type};
use ashpd::zbus::zvariant::{DynamicType, Fd, Value};
use ashpd::zbus::{self, Connection, MessageStream};
use collections::HashMap;
use futures::StreamExt as _;

/// The second is the name GTK 3 and 4 gave the type at first.
pub(crate) const MIME_TYPES: [&str; 2] = [
    "application/vnd.portal.filetransfer",
    "application/vnd.portal.files",
];

const PORTAL: &str = "org.freedesktop.portal.Documents";
const PORTAL_PATH: &str = "/org/freedesktop/portal/documents";
const FILE_TRANSFER: &str = "org.freedesktop.portal.FileTransfer";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

/// D-Bus messages carry a limited number of file descriptors.
const FILES_PER_CALL: usize = 16;

static AVAILABLE: AtomicBool = AtomicBool::new(false);

/// Whether [`probe`] found the portal. A drag offers its types at once, so it cannot ask then.
pub(crate) fn available() -> bool {
    AVAILABLE.load(Ordering::Relaxed)
}

pub(crate) async fn probe() {
    let version = call(
        "org.freedesktop.DBus.Properties",
        "Get",
        &(FILE_TRANSFER, "version"),
    );
    let found = version.await;
    AVAILABLE.store(found.is_ok(), Ordering::Relaxed);
}

/// The portal drops a transfer as soon as the connection that started it closes.
async fn connection() -> zbus::Result<&'static Connection> {
    static CONNECTION: OnceLock<Connection> = OnceLock::new();
    if let Some(connection) = CONNECTION.get() {
        return Ok(connection);
    }
    let connection = Connection::session().await?;
    Ok(CONNECTION.get_or_init(|| connection))
}

/// Calls the portal. Anyone on the bus can answer a call by its number, which is easy to guess, and
/// zbus takes the first answer that comes. The sender is what the bus vouches for, so only the bus
/// says who the portal is, and only that one answers for it.
async fn call(
    interface: &str,
    method: &str,
    body: &(impl zbus::export::serde::Serialize + DynamicType),
) -> zbus::Result<Message> {
    let connection = connection().await?;
    let to_bus = |method| {
        Message::method_call(BUS_PATH, method)?
            .destination(BUS)?
            .interface(BUS)
    };
    let owner = to_bus("GetNameOwner")?.build(&PORTAL)?;
    let owner = match answer(connection, owner, BUS).await {
        // The portal starts with the first call. One that runs without a service file cannot be started.
        Err(zbus::Error::MethodError(..)) => {
            let start = to_bus("StartServiceByName")?.build(&(PORTAL, 0u32))?;
            answer(connection, start, BUS).await?;
            let again = to_bus("GetNameOwner")?.build(&PORTAL)?;
            answer(connection, again, BUS).await?
        }
        owner => owner?,
    };
    let owner: String = owner.body().deserialize()?;
    let call = Message::method_call(PORTAL_PATH, method)?
        .destination(owner.as_str())?
        .interface(interface)?
        .build(body)?;
    answer(connection, call, &owner).await
}

/// Sends `call` and waits for the answer of `from`, or for the bus to say that there is none.
async fn answer(connection: &Connection, call: Message, from: &str) -> zbus::Result<Message> {
    let number = call.primary_header().serial_num();
    let mut messages = MessageStream::from(connection);
    connection.send(&call).await?;
    while let Some(message) = messages.next().await {
        let message = message?;
        if message.header().reply_serial() != Some(number) {
            continue;
        }
        let sender = message.header().sender().map(|sender| sender.to_string());
        let sender = sender.unwrap_or_default();
        match message.message_type() {
            Type::MethodReturn if sender == from => return Ok(message),
            Type::Error if sender == from || sender == BUS => return Err(message.into()),
            _ => {}
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::NotConnected).into())
}

/// The portal turns the whole transfer down when it is asked to let the receiver write a file this
/// app cannot write itself.
fn writable(path: &Path) -> bool {
    CString::new(path.as_os_str().as_bytes())
        .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
}

/// Registers `paths` with the portal and returns the key for them.
pub(crate) async fn register(paths: Vec<PathBuf>) -> anyhow::Result<String> {
    let options = HashMap::from_iter([
        (
            "writable",
            Value::from(paths.iter().all(|path| writable(path))),
        ),
        ("autostop", Value::from(true)),
    ]);
    let key = call(FILE_TRANSFER, "StartTransfer", &(options,)).await?;
    let key: String = key.body().deserialize()?;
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
        call(FILE_TRANSFER, "AddFiles", &(&key, files, &none)).await?;
    }
    Ok(key)
}

/// The paths another app registered under `key`.
pub(crate) async fn retrieve(key: &str) -> anyhow::Result<Vec<PathBuf>> {
    let none = HashMap::<&str, Value>::default();
    let paths = call(FILE_TRANSFER, "RetrieveFiles", &(key, none)).await?;
    let paths: Vec<String> = paths.body().deserialize()?;
    Ok(paths.into_iter().map(PathBuf::from).collect())
}
