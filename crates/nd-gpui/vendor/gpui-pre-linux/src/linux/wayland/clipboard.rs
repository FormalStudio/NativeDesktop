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

use crate::linux::platform::{FILE_LISTS, PIPE_READ_TIMEOUT, copied_files, read_fd_with_timeout};
use gpui::{
    BackgroundExecutor, ClipboardEntry, ClipboardItem, ClipboardReadError, Image, ImageFormat,
    Task, hash,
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
    /// The last read of the clipboard's offer in the kinds it has, and whether of all of them.
    reading_offer: Option<(Shared<Task<Offered>>, bool)>,
    /// The clipboard is ours, whatever offer stands.
    claimed: bool,
}

type Reading = Shared<Task<Option<ClipboardItem>>>;
type Offered = Result<Option<ClipboardItem>, ClipboardReadError>;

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

    /// Asks the owner for its text, or for its picture when it has no text.
    fn request(&self, connection: &Connection) -> Option<Request> {
        let text = self
            .mime_types
            .iter()
            .find(|mime_type| ALLOWED_TEXT_MIME_TYPES.contains(&mime_type.as_str()));
        let (mime_type, image) = match text {
            Some(mime_type) => (mime_type.clone(), None),
            None => {
                let format =
                    ImageFormat::iter().find(|format| self.has_mime_type(format.mime_type()))?;
                (format.mime_type().to_string(), Some(format))
            }
        };
        let fd = self.receive(mime_type);
        connection.flush().unwrap();
        Some(Request { fd, image })
    }

    /// Asks the owner for its files, and for its text and its picture. The answers are of this one
    /// offer, whatever is copied until they are read.
    fn request_all(&self, connection: &Connection) -> OfferRequest {
        let list = FILE_LISTS.into_iter().find(|list| self.has_mime_type(list));
        let text = self
            .mime_types
            .iter()
            .find(|mime_type| ALLOWED_TEXT_MIME_TYPES.contains(&mime_type.as_str()));
        let image = ImageFormat::iter().find(|format| self.has_mime_type(format.mime_type()));
        let request = OfferRequest {
            files: list.map(|list| (self.receive(list.to_owned()), list == FILE_LISTS[0])),
            text: text.map(|mime_type| Request {
                fd: self.receive(mime_type.clone()),
                image: None,
            }),
            image: image.map(|format| Request {
                fd: self.receive(format.mime_type().to_owned()),
                image: Some(format),
            }),
        };
        connection.flush().unwrap();
        request
    }

    fn receive(&self, mime_type: String) -> FileDescriptor {
        let pipe = Pipe::new().unwrap();
        self.inner.receive_data(mime_type, unsafe {
            BorrowedFd::borrow_raw(pipe.write.as_raw_fd())
        });
        pipe.read
    }
}

/// What the owner of the clipboard was asked to write, each kind to a pipe of its own.
struct OfferRequest {
    /// The list of files, and whether it is of GNOME's format.
    files: Option<(FileDescriptor, bool)>,
    text: Option<Request>,
    image: Option<Request>,
}

impl OfferRequest {
    /// Blocks until the owner is done, or has taken too long for one of them. The time for each
    /// begins once the one before is there, as an owner can write one at a time.
    fn read(self, all: bool) -> Offered {
        let mut entries = Vec::new();
        if let Some((fd, gnome)) = self.files {
            let list = read_fd_with_timeout(fd, PIPE_READ_TIMEOUT).map_err(|err| {
                log::error!("error reading the files of the clipboard: {err:?}");
                ClipboardReadError::Incomplete
            })?;
            entries.extend(copied_files(&list, gnome)?.map(ClipboardEntry::ExternalPaths));
        }
        for request in [self.text, self.image].into_iter().flatten() {
            // A paste takes the first kind there is.
            if !entries.is_empty() && !all {
                break;
            }
            let item = request.read().ok_or(ClipboardReadError::Incomplete)?;
            entries.extend(item.entries);
        }
        Ok((!entries.is_empty()).then_some(ClipboardItem { entries }))
    }
}

/// What the owner of a selection was asked to write to a pipe.
struct Request {
    fd: FileDescriptor,
    /// The format of the picture that was asked for, or `None` for text.
    image: Option<ImageFormat>,
}

impl Request {
    /// Blocks until the owner is done, or has taken too long.
    fn read(self) -> Option<ClipboardItem> {
        let bytes = match read_fd_with_timeout(self.fd, PIPE_READ_TIMEOUT) {
            Ok(bytes) => bytes,
            Err(err) => {
                log::error!("error reading clipboard pipe: {err:?}");
                return None;
            }
        };
        if let Some(format) = self.image {
            if bytes.is_empty() {
                log::error!("the clipboard's picture has no bytes");
                return None;
            }
            let id = hash(&bytes);
            return Some(ClipboardItem {
                entries: vec![ClipboardEntry::Image(Image { format, bytes, id })],
            });
        }
        let text_content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(e) => {
                log::error!("Failed to convert clipboard content to UTF-8: {}", e);
                return None;
            }
        };

        // Normalize the text to unix line endings, otherwise
        // copying from eg: firefox inserts a lot of blank
        // lines, and that is super annoying.
        let result = text_content.replace("\r\n", "\n");
        Some(ClipboardItem::new_string(result))
    }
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
            reading_offer: None,
            claimed: false,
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
        self.claimed = true;
    }

    pub fn claimed_primary(&mut self) {
        self.cached_primary_read = self.primary_contents.clone();
    }

    pub fn set_offer(&mut self, data_offer: Option<DataOffer<WlDataOffer>>) {
        self.cached_read = None;
        self.reading = None;
        self.reading_offer = None;
        self.claimed = false;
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
        match self.selection(false) {
            Selection::Known(item) => item,
            Selection::Asked(request) => {
                let item = request.read()?;
                self.cached_read = Some(item.clone());
                Some(item)
            }
        }
    }

    pub fn read_primary(&mut self) -> Option<ClipboardItem> {
        match self.selection(true) {
            Selection::Known(item) => item,
            Selection::Asked(request) => {
                let item = request.read()?;
                self.cached_primary_read = Some(item.clone());
                Some(item)
            }
        }
    }

    /// Asks the owner now and waits for its answer on `executor`'s threads. An owner can answer one
    /// request at a time, so its time for this one begins once it is done with the one before.
    pub fn read_async(
        &mut self,
        primary: bool,
        executor: &BackgroundExecutor,
    ) -> Task<Option<ClipboardItem>> {
        match self.selection(primary) {
            Selection::Known(item) => Task::ready(item),
            Selection::Asked(request) => {
                let of_offer = self.reading_offer.clone().filter(|_| !primary);
                let reading = if primary {
                    &mut self.reading_primary
                } else {
                    &mut self.reading
                };
                let before = reading.take().filter(|before| before.peek().is_none());
                let read = executor.spawn(async move {
                    if let Some((of_offer, _)) = of_offer {
                        of_offer.await.ok();
                    }
                    if let Some(before) = before {
                        // Without an answer to that one it has had its time.
                        before.await?;
                    }
                    request.read()
                });
                let read = read.shared();
                *reading = Some(read.clone());
                executor.spawn(read)
            }
        }
    }

    /// [`Clipboard::read_async`] of the files, or with `all` of everything the offer has.
    pub fn read_offer_async(&mut self, all: bool, executor: &BackgroundExecutor) -> Task<Offered> {
        let Some(offer) = &self.current_offer else {
            return Task::ready(Ok(self.contents.clone().filter(|_| self.claimed)));
        };
        if self.claimed || offer.has_mime_type(&self.self_mime) {
            return Task::ready(Ok(self.contents.clone()));
        }
        let request = offer.request_all(&self.connection);
        let (text, before) = (self.reading.clone(), self.reading_offer.take());
        let read = executor.spawn(async move {
            if let Some(text) = text {
                text.await;
            }
            if let Some((before, of_all)) = before {
                let answer = before.await;
                // What that one missed is missing here too, and it has had its time.
                if answer.is_err() && (all || !of_all) {
                    return answer;
                }
            }
            request.read(all)
        });
        let read = read.shared();
        self.reading_offer = Some((read.clone(), all));
        executor.spawn(read)
    }

    fn selection(&self, primary: bool) -> Selection {
        if primary {
            self.selection_of(
                self.current_primary_offer.as_ref(),
                &self.cached_primary_read,
                &self.primary_contents,
            )
        } else {
            self.selection_of(
                self.current_offer.as_ref(),
                &self.cached_read,
                &self.contents,
            )
        }
    }

    fn selection_of<T: ReceiveData>(
        &self,
        offer: Option<&DataOffer<T>>,
        cached: &Option<ClipboardItem>,
        own: &Option<ClipboardItem>,
    ) -> Selection {
        if cached.is_some() {
            return Selection::Known(cached.clone());
        }
        let Some(offer) = offer else {
            return Selection::Known(None);
        };
        if offer.has_mime_type(&self.self_mime) {
            return Selection::Known(own.clone());
        }
        match offer.request(&self.connection) {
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
