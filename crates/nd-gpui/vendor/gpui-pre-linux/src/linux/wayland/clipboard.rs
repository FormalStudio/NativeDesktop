use std::{
    fs::File,
    io::{ErrorKind, Write},
    os::fd::{AsRawFd, BorrowedFd, OwnedFd},
};

use calloop::{LoopHandle, PostAction};
use filedescriptor::{FileDescriptor, Pipe};
use futures::{FutureExt as _, future::Shared};
use strum::IntoEnumIterator;
use wayland_client::{
    Connection,
    protocol::{wl_data_device_manager::DndAction, wl_data_offer::WlDataOffer},
};
use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1;

use crate::linux::platform::{
    FILE_LISTS, PIPE_READ_TIMEOUT, SelectionRead, copied_files, read_fd_with_timeout,
};
use gpui::{
    BackgroundExecutor, ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image,
    ImageFormat, Task, hash,
};

/// Text mime types that we'll offer to other programs.
pub(crate) const TEXT_MIME_TYPES: [&str; 3] =
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub(crate) const FILE_LIST_MIME_TYPE: &str = "text/uri-list";

/// Text mime types that we'll accept from other programs.
pub(crate) const ALLOWED_TEXT_MIME_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "UTF8_STRING"];

pub(crate) struct Clipboard {
    connection: Connection,
    loop_handle: LoopHandle<'static, ()>,
    self_mime: String,

    // Internal clipboard
    contents: Option<ClipboardItem>,
    primary_contents: Option<ClipboardItem>,

    // External clipboard
    cached_read: Option<ClipboardItem>,
    current_offer: Option<DataOffer<WlDataOffer>>,
    cached_primary_read: Option<ClipboardItem>,
    current_primary_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>,

    /// The last read of each offer that went to its owner.
    reading: Option<Reading>,
    reading_primary: Option<Reading>,
}

type Reading = Shared<Task<Option<ClipboardItem>>>;

pub(crate) trait ReceiveData {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>);
}

impl ReceiveData for WlDataOffer {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
        self.receive(mime_type, fd);
    }
}

impl ReceiveData for ZwpPrimarySelectionOfferV1 {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
        self.receive(mime_type, fd);
    }
}

#[derive(Clone, Debug)]
/// Wrapper for `WlDataOffer` and `ZwpPrimarySelectionOfferV1`, used to help track mime types.
pub(crate) struct DataOffer<T: ReceiveData> {
    pub inner: T,
    mime_types: Vec<String>,
    /// What the source of a drag lets be done with it.
    pub source_actions: DndAction,
}

impl<T: ReceiveData> DataOffer<T> {
    pub fn new(offer: T) -> Self {
        Self {
            inner: offer,
            mime_types: Vec::new(),
            source_actions: DndAction::empty(),
        }
    }

    pub fn add_mime_type(&mut self, mime_type: String) {
        self.mime_types.push(mime_type)
    }

    pub(crate) fn has_mime_type(&self, mime_type: &str) -> bool {
        self.mime_types.iter().any(|t| t == mime_type)
    }

    /// Asks the owner for its files, its text, and its picture when it has no text or `all` is
    /// wanted. The answers are of this one offer, whatever is copied until they are read.
    fn request(&self, connection: &Connection, all: bool) -> Option<Request> {
        let files = FILE_LISTS.into_iter().find(|list| self.has_mime_type(list));
        let text = self
            .mime_types
            .iter()
            .find(|mime_type| ALLOWED_TEXT_MIME_TYPES.contains(&mime_type.as_str()));
        let image = ImageFormat::iter()
            .find(|format| self.has_mime_type(format.mime_type()))
            .filter(|_| all || text.is_none());
        let files = files.map(|list| (list, Part::Files(list)));
        let text = text.map(|mime_type| (mime_type.as_str(), Part::Text));
        let image = image.map(|format| (format.mime_type(), Part::Image(format)));
        let parts: Vec<_> = [files, text, image]
            .into_iter()
            .flatten()
            .map(|(mime_type, part)| {
                let pipe = Pipe::new().unwrap();
                self.inner.receive_data(mime_type.to_string(), unsafe {
                    BorrowedFd::borrow_raw(pipe.write.as_raw_fd())
                });
                (part, pipe.read)
            })
            .collect();
        connection.flush().unwrap();
        (!parts.is_empty()).then_some(Request { parts })
    }
}

/// What the owner of a selection was asked to write, each part to a pipe of its own.
struct Request {
    parts: Vec<(Part, FileDescriptor)>,
}

enum Part {
    /// In this one of the [`FILE_LISTS`].
    Files(&'static str),
    Text,
    Image(ImageFormat),
}

impl Request {
    /// Blocks until the owner is done, or has taken too long.
    fn read(self) -> Option<ClipboardItem> {
        let parts = self.parts.into_iter();
        let entries: Vec<_> = parts.filter_map(|(part, fd)| part.read(fd)).collect();
        (!entries.is_empty()).then_some(ClipboardItem { entries })
    }
}

impl Part {
    /// Its time begins here, as an owner can write one part at a time.
    fn read(self, fd: FileDescriptor) -> Option<ClipboardEntry> {
        let bytes = match read_fd_with_timeout(fd, PIPE_READ_TIMEOUT) {
            Ok(bytes) => bytes,
            Err(err) => {
                log::error!("error reading clipboard pipe: {err:?}");
                let files = matches!(self, Part::Files(_));
                return files.then(|| ClipboardEntry::ExternalPaths(ExternalPaths::default()));
            }
        };
        match self {
            Part::Files(list) => copied_files(list, &bytes).map(ClipboardEntry::ExternalPaths),
            Part::Image(format) => {
                let id = hash(&bytes);
                Some(ClipboardEntry::Image(Image { format, bytes, id }))
            }
            Part::Text => match String::from_utf8(bytes) {
                // Normalize the text to unix line endings, otherwise
                // copying from eg: firefox inserts a lot of blank
                // lines, and that is super annoying.
                Ok(text) => Some(ClipboardEntry::String(ClipboardString::new(
                    text.replace("\r\n", "\n"),
                ))),
                Err(e) => {
                    log::error!("Failed to convert clipboard content to UTF-8: {}", e);
                    None
                }
            },
        }
    }
}

/// Whether the owner did not answer, or not with files that can be read.
fn unanswered(item: &Option<ClipboardItem>) -> bool {
    item.as_ref().is_none_or(|item| {
        let mut entries = item.entries.iter();
        entries.any(|entry| matches!(entry, ClipboardEntry::ExternalPaths(p) if p.0.is_empty()))
    })
}

/// A selection as far as this thread can tell without waiting for its owner.
enum Selection {
    Known(Option<ClipboardItem>),
    Asked(Request),
}

impl Clipboard {
    pub fn new(connection: Connection, loop_handle: LoopHandle<'static, ()>) -> Self {
        Self {
            connection,
            loop_handle,
            self_mime: format!("pid/{}", std::process::id()),

            contents: None,
            primary_contents: None,

            cached_read: None,
            current_offer: None,
            cached_primary_read: None,
            current_primary_offer: None,

            reading: None,
            reading_primary: None,
        }
    }

    pub fn set(&mut self, item: ClipboardItem) {
        self.contents = Some(item);
    }

    pub fn set_primary(&mut self, item: ClipboardItem) {
        self.primary_contents = Some(item);
    }

    /// The selection is ours. The offer from before stands until the compositor tells of the new
    /// one, and a paste must not ask that offer's owner.
    pub fn claimed(&mut self) {
        self.cached_read = self.contents.clone();
    }

    pub fn claimed_primary(&mut self) {
        self.cached_primary_read = self.primary_contents.clone();
    }

    pub fn set_offer(&mut self, data_offer: Option<DataOffer<WlDataOffer>>) {
        self.cached_read = None;
        self.reading = None;
        self.current_offer = data_offer;
    }

    pub fn set_primary_offer(&mut self, data_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>) {
        self.cached_primary_read = None;
        self.reading_primary = None;
        self.current_primary_offer = data_offer;
    }

    pub fn self_mime(&self) -> String {
        self.self_mime.clone()
    }

    pub fn send(&self, _mime_type: String, fd: OwnedFd) {
        if let Some(text) = self.contents.as_ref().and_then(|contents| contents.text()) {
            self.send_bytes(fd, text.as_bytes().to_owned());
        }
    }

    pub fn send_primary(&self, _mime_type: String, fd: OwnedFd) {
        if let Some(text) = self
            .primary_contents
            .as_ref()
            .and_then(|contents| contents.text())
        {
            self.send_bytes(fd, text.as_bytes().to_owned());
        }
    }

    pub fn read(&mut self) -> Option<ClipboardItem> {
        match self.selection(SelectionRead::Paste) {
            Selection::Known(item) => item,
            Selection::Asked(request) => {
                let item = request.read();
                if !unanswered(&item) {
                    self.cached_read = item.clone();
                }
                item
            }
        }
    }

    pub fn read_primary(&mut self) -> Option<ClipboardItem> {
        match self.selection(SelectionRead::Primary) {
            Selection::Known(item) => item,
            Selection::Asked(request) => {
                let item = request.read();
                if !unanswered(&item) {
                    self.cached_primary_read = item.clone();
                }
                item
            }
        }
    }

    /// Asks the owner now and waits for its answer on `executor`'s threads. An owner can answer one
    /// request at a time, so its time for this one begins once it is done with the one before.
    pub fn read_async(
        &mut self,
        read: SelectionRead,
        executor: &BackgroundExecutor,
    ) -> Task<Option<ClipboardItem>> {
        match self.selection(read) {
            Selection::Known(item) => Task::ready(item),
            Selection::Asked(request) => {
                let reading = if read == SelectionRead::Primary {
                    &mut self.reading_primary
                } else {
                    &mut self.reading
                };
                let before = reading.take().filter(|before| before.peek().is_none());
                let read = executor.spawn(async move {
                    if let Some(before) = before {
                        let answer = before.await;
                        // Without an answer to that one it has had its time.
                        if unanswered(&answer) {
                            return answer;
                        }
                    }
                    request.read()
                });
                let read = read.shared();
                *reading = Some(read.clone());
                executor.spawn(read)
            }
        }
    }

    fn selection(&self, read: SelectionRead) -> Selection {
        let all = read == SelectionRead::All;
        if read == SelectionRead::Primary {
            self.selection_of(
                self.current_primary_offer.as_ref(),
                &self.cached_primary_read,
                &self.primary_contents,
                all,
            )
        } else {
            self.selection_of(
                self.current_offer.as_ref(),
                &self.cached_read,
                &self.contents,
                all,
            )
        }
    }

    fn selection_of<T: ReceiveData>(
        &self,
        offer: Option<&DataOffer<T>>,
        cached: &Option<ClipboardItem>,
        own: &Option<ClipboardItem>,
        all: bool,
    ) -> Selection {
        // What a paste read of another application's can lack the picture.
        if cached.is_some() && (!all || cached == own) {
            return Selection::Known(cached.clone());
        }
        let Some(offer) = offer else {
            return Selection::Known(None);
        };
        if offer.has_mime_type(&self.self_mime) {
            return Selection::Known(own.clone());
        }
        match offer.request(&self.connection, all) {
            Some(request) => Selection::Asked(request),
            None => Selection::Known(None),
        }
    }

    pub fn send_bytes(&self, fd: OwnedFd, bytes: Vec<u8>) {
        let mut written = 0;
        self.loop_handle
            .insert_source(
                calloop::generic::Generic::new(
                    File::from(fd),
                    calloop::Interest::WRITE,
                    calloop::Mode::Level,
                ),
                move |_, file, _| {
                    let file = unsafe { file.get_mut() };
                    loop {
                        match file.write(&bytes[written..]) {
                            Ok(n) if written + n == bytes.len() => {
                                written += n;
                                break Ok(PostAction::Remove);
                            }
                            Ok(n) => written += n,
                            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                                break Ok(PostAction::Continue);
                            }
                            Err(_) => break Ok(PostAction::Remove),
                        }
                    }
                },
            )
            .unwrap();
    }
}
