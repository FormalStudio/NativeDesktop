//! The desktop's file preview, `org.dwerg.FilePreview1`: a program that D-Bus starts to show one
//! app's files at a time. One thread holds the connection, which the viewer watches: a caller
//! that leaves the bus has its preview closed.
//!
//! Everything the bus delivers is read in one stream, in the order it was sent. So what the viewer
//! said before it answered a call was about the files before that call. Anyone on the bus can send
//! this connection a message that looks like an answer, so only the owner of the viewer's name
//! counts, and the bus itself.

use std::collections::HashMap;
use std::future::{Future as _, poll_fn};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, mpsc as std_mpsc};
use std::task::Poll;
use std::time::Duration;

use async_io::Timer;
use futures_channel::mpsc;
use futures_core::Stream;
use zbus::message::{Flags, Message, Type};
use zbus::zvariant::Value;
use zbus::{Connection, MatchRule, MessageStream};

use crate::xbel::file_uri;

const NAME: &str = "org.dwerg.FilePreview";
const PATH: &str = "/org/dwerg/FilePreview";
const INTERFACE: &str = "org.dwerg.FilePreview1";
const BUS: &str = "org.freedesktop.DBus";

/// The most files the viewer takes in one call.
const MOST: usize = 10_000;
/// How long [`available`] waits for the bus.
const ASKING: Duration = Duration::from_secs(1);
/// How long the bus has to answer the thread.
const BUS_ANSWERS: Duration = Duration::from_secs(5);
/// How long the viewer has to take the files, from its start on.
const TAKING: Duration = Duration::from_secs(5);

/// Files to show, from `index` on.
#[derive(Clone, Default)]
pub struct Request {
    /// Whole paths.
    pub files: Vec<PathBuf>,
    pub index: usize,
    /// The window it opens over, as xdg-desktop-portal's `parent_window` has it.
    pub parent: Option<String>,
    pub activation_token: Option<String>,
}

impl std::fmt::Debug for Request {
    /// Leaves out the token: who has it can take the focus.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("files", &self.files)
            .field("index", &self.index)
            .field("parent", &self.parent)
            .field("activation_token", &self.activation_token.as_ref().map(|_| ".."))
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The file at this index is the one shown now.
    Moved(usize),
    Closed,
    /// No viewer took the files, or none in time.
    NoViewer,
}

type Hear = Box<dyn Fn(Event) + Send>;

enum Command {
    Show(Request, Hear),
    Close,
    Available(std_mpsc::Sender<bool>),
}

static WORKER: Mutex<Option<mpsc::UnboundedSender<Command>>> = Mutex::new(None);

fn send(command: Command) {
    let mut worker = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    let tx = worker.get_or_insert_with(|| {
        let (tx, rx) = mpsc::unbounded();
        std::thread::Builder::new()
            .name("nd-file-preview".into())
            .spawn(move || futures_executor::block_on(Worker::default().serve(rx)))
            .expect("the file preview's thread");
        tx
    });
    let _ = tx.unbounded_send(command);
}

/// Shows the files in the desktop's viewer, in place of what this app shows there. `hear` is told
/// what becomes of them, on a thread of its own. After [`Event::Closed`] and [`Event::NoViewer`]
/// it hears nothing more, and neither does the one before it once this is called.
pub fn show(request: Request, hear: impl Fn(Event) + Send + 'static) {
    send(Command::Show(request, Box::new(hear)));
}

/// Closes what this app shows. Its listener hears nothing of that.
pub fn close() {
    send(Command::Close);
}

/// Whether the session has a viewer, running or not. Waits for the bus.
pub fn available() -> bool {
    let (tx, rx) = std_mpsc::channel();
    send(Command::Available(tx));
    rx.recv_timeout(ASKING).unwrap_or(false)
}

/// What the app shows, or has asked for.
struct Showing {
    /// The number of the call. Until its answer nothing the viewer says is about these files.
    call: NonZeroU32,
    /// Who answered: the only sender that counts.
    viewer: Option<String>,
    /// The place of the first file handed over among the app's.
    first: usize,
    count: usize,
    /// `None` once the app closed it before it was there, or the viewer took too long: it is closed
    /// when it comes.
    hear: Option<Hear>,
    /// When the viewer has taken too long.
    late: Timer,
}

struct Bus {
    conn: Connection,
    messages: mpsc::UnboundedReceiver<Message>,
    /// Stops with the connection.
    _reader: zbus::Task<()>,
}

/// Who has the viewer's name, `Some(None)` for nobody, and `None` until the bus has said.
type Owner = Arc<Mutex<Option<Option<String>>>>;

/// Hands on the messages that count. It runs beside the calls: a stream that fills up holds back
/// everything the bus sends, so the answer that a call waits for would not come either.
async fn read(mut stream: MessageStream, owner: Owner, messages: mpsc::UnboundedSender<Message>) {
    while let Some(message) = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await {
        let Ok(message) = message else { continue };
        if counts(&owner, &message) && messages.unbounded_send(message).is_err() {
            return;
        }
    }
}

/// Whether the message is from the viewer, or the bus says something of the viewer.
fn counts(owner: &Owner, message: &Message) -> bool {
    let header = message.header();
    let Some(sender) = header.sender() else { return false };
    let mut owner = owner.lock().unwrap_or_else(PoisonError::into_inner);
    if *sender != BUS {
        return matches!(&*owner, Some(Some(owner)) if owner == sender.as_str());
    }
    match message.message_type() {
        Type::Error => true,
        Type::Signal => {
            let Some((_, new)) = owner_change(message) else { return false };
            *owner = Some(Some(new).filter(|new| !new.is_empty()));
            true
        }
        _ => false,
    }
}

/// Who had the viewer's name and who has it now, empty for nobody.
fn owner_change(signal: &Message) -> Option<(String, String)> {
    signal.header().member().filter(|m| m.as_str() == "NameOwnerChanged")?;
    let (name, old, new) = signal.body().deserialize::<(String, String, String)>().ok()?;
    (name == NAME).then_some((old, new))
}

#[derive(Default)]
struct Worker {
    bus: Option<Bus>,
    showing: Option<Showing>,
}

enum Next {
    Command(Option<Command>),
    Message(Message),
    /// The viewer has not taken the files in time.
    Late,
    /// The bus closed the connection.
    Disconnected,
}

impl Bus {
    async fn connect() -> zbus::Result<Self> {
        let conn = zbus::connection::Builder::session()?.method_timeout(BUS_ANSWERS).build().await?;
        let (tx, messages) = mpsc::unbounded();
        let owner = Owner::default();
        let reader = read(MessageStream::from(&conn), owner.clone(), tx);
        let reader = conn.executor().spawn(reader, "nd file preview messages");
        let changes = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(BUS)?
            .interface(BUS)?
            .member("NameOwnerChanged")?
            .add_arg(NAME)?
            .build();
        let bus = zbus::fdo::DBusProxy::new(&conn).await?;
        bus.add_match_rule(changes).await?;
        let now = match bus.get_name_owner(NAME.try_into()?).await {
            Ok(owner) => Some(owner.to_string()),
            Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
            Err(e) => return Err(e.into()),
        };
        // A change that the reader has seen by now is as new or newer.
        owner.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(now);
        Ok(Self { conn, messages, _reader: reader })
    }

    /// Whether the viewer runs, or can be started.
    async fn has_viewer(&self) -> zbus::Result<bool> {
        let bus = zbus::fdo::DBusProxy::new(&self.conn).await?;
        Ok(bus.name_has_owner(NAME.try_into()?).await?
            || bus.list_activatable_names().await?.iter().any(|name| name.as_str() == NAME))
    }

    /// Sends the call and leaves its answer to the stream.
    async fn show(&self, request: &Request, first: usize) -> zbus::Result<NonZeroU32> {
        let files = &request.files[first..(first + MOST).min(request.files.len())];
        let uris: Vec<String> = files.iter().map(|path| file_uri(path)).collect();
        let index = (request.index - first) as u32;
        // Without it the same file a second time closes the preview, for callers that do not know
        // whether it is open.
        let mut options: HashMap<&str, Value<'_>> = HashMap::from([("keep-open", true.into())]);
        if let Some(token) = &request.activation_token {
            options.insert("activation-token", token.as_str().into());
        }
        let call = Message::method_call(PATH, "Show")?.destination(NAME)?.interface(INTERFACE)?.build(&(
            uris,
            index,
            request.parent.as_deref().unwrap_or_default(),
            options,
        ))?;
        self.conn.send(&call).await?;
        Ok(call.primary_header().serial_num())
    }

    /// Asks a viewer that runs to close this app's files, and starts none.
    async fn close(&self) -> zbus::Result<()> {
        let call = Message::method_call(PATH, "Close")?
            .destination(NAME)?
            .interface(INTERFACE)?
            .with_flags(Flags::NoReplyExpected)?
            .with_flags(Flags::NoAutoStart)?
            .build(&())?;
        self.conn.send(&call).await
    }
}

impl Worker {
    async fn serve(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        loop {
            match next(&mut commands, self.bus.as_mut(), self.showing.as_mut()).await {
                Next::Command(None) => return,
                Next::Command(Some(command)) => self.command(command).await,
                Next::Message(message) => self.message(&message).await,
                Next::Late => {
                    if let Some(hear) = self.showing.as_mut().and_then(|s| s.hear.take()) {
                        hear(Event::NoViewer);
                    }
                }
                Next::Disconnected => {
                    self.bus = None;
                    self.over(Event::Closed);
                }
            }
        }
    }

    async fn command(&mut self, command: Command) {
        if self.bus.is_none() && !matches!(command, Command::Close) {
            self.bus = Bus::connect().await.ok();
        }
        match command {
            Command::Available(answer) => {
                let has = match &self.bus {
                    Some(bus) => bus.has_viewer().await.unwrap_or(false),
                    None => false,
                };
                let _ = answer.send(has);
            }
            Command::Show(mut request, hear) => {
                request.index = request.index.min(request.files.len().saturating_sub(1));
                let last = request.files.len().saturating_sub(MOST);
                let first = request.index.saturating_sub(MOST / 2).min(last);
                let call = match &self.bus {
                    Some(bus) if !request.files.is_empty() => bus.show(&request, first).await.ok(),
                    _ => None,
                };
                self.showing = None;
                match call {
                    Some(call) => {
                        let count = request.files.len().min(MOST);
                        let late = Timer::after(TAKING);
                        self.showing = Some(Showing { call, viewer: None, first, count, hear: Some(hear), late });
                    }
                    None => hear(Event::NoViewer),
                }
            }
            // A `Close` sent now would reach a viewer that is being started before the files do.
            Command::Close if self.showing.as_ref().is_some_and(|s| s.viewer.is_none()) => {
                self.showing.as_mut().expect("just seen").hear = None;
            }
            Command::Close => {
                if self.showing.take().is_some() {
                    self.close().await;
                }
            }
        }
    }

    async fn close(&self) {
        if let Some(bus) = &self.bus {
            let _ = bus.close().await;
        }
    }

    async fn message(&mut self, message: &Message) {
        let header = message.header();
        let Some(showing) = &mut self.showing else { return };
        let sender = header.sender().map(|s| s.as_str());
        match message.message_type() {
            Type::MethodReturn if header.reply_serial() == Some(showing.call) => {
                showing.viewer = sender.map(str::to_owned);
                if showing.hear.is_none() {
                    self.showing = None;
                    self.close().await;
                }
            }
            Type::Error if header.reply_serial() == Some(showing.call) => {
                self.over(Event::NoViewer);
                // One that refused these files still shows those before them.
                self.close().await;
            }
            Type::Signal if sender == Some(BUS) => {
                if owner_change(message).is_some_and(|(old, _)| showing.viewer == Some(old)) {
                    self.over(Event::Closed);
                }
            }
            Type::Signal
                if sender.is_some()
                    && sender == showing.viewer.as_deref()
                    && header.interface().is_some_and(|i| i.as_str() == INTERFACE) =>
            {
                match header.member().map(|m| m.as_str()) {
                    Some("Moved") => {
                        let index = message.body().deserialize::<u32>().map(|i| i as usize);
                        if let (Ok(index), Some(hear)) = (index, &showing.hear)
                            && index < showing.count
                        {
                            hear(Event::Moved(showing.first + index));
                        }
                    }
                    Some("Closed") => self.over(Event::Closed),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn over(&mut self, event: Event) {
        if let Some(hear) = self.showing.take().and_then(|s| s.hear) {
            hear(event);
        }
    }
}

async fn next(
    commands: &mut mpsc::UnboundedReceiver<Command>,
    mut bus: Option<&mut Bus>,
    mut showing: Option<&mut Showing>,
) -> Next {
    poll_fn(|cx| {
        if let Some(bus) = &mut bus
            && let Poll::Ready(message) = Pin::new(&mut bus.messages).poll_next(cx)
        {
            return Poll::Ready(message.map_or(Next::Disconnected, Next::Message));
        }
        if let Poll::Ready(command) = Pin::new(&mut *commands).poll_next(cx) {
            return Poll::Ready(Next::Command(command));
        }
        match &mut showing {
            Some(s) if s.viewer.is_none() && s.hear.is_some() => Pin::new(&mut s.late).poll(cx).map(|_| Next::Late),
            _ => Poll::Pending,
        }
    })
    .await
}
