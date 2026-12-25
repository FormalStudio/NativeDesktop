//! Live activities, by the best of three ways the session has:
//!
//! - a notification server with the capability `x-dwerg-live-1` takes them as notifications with
//!   the `x-dwerg-live` hints;
//! - Plasma takes them as jobs (`org.kde.JobViewServerV2`);
//! - elsewhere the progress goes to the docks that draw it (`com.canonical.Unity.LauncherEntry`)
//!   and the end is an ordinary notification.
//!
//! One thread holds the connection and every running activity. When one of the two servers takes
//! its name again, after a crash or an update of the shell, the thread sends them all anew, so the
//! app does nothing.

use std::collections::{BTreeMap, HashMap};
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};
use std::task::Poll;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_channel::mpsc;
use futures_core::Stream;
use zbus::message::{Flags, Message};
use zbus::names::BusName;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{Connection, MatchRule, MessageStream};

use crate::backend::{Emitter, Reply};
use crate::native::notify_rust;
use crate::{
    Activity, ActivityEnd, ActivityId, ActivityKind, ActivityPhase, ActivityProgress, ActivityReach, AppIdentity,
    Error, NotificationAction, NotificationId, SystemEvent,
};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const LIVE: &str = "x-dwerg-live-1";
const JOBS: &str = "org.kde.JobViewServer";
const JOBS_PATH: &str = "/JobViewServer";
const JOB: &str = "org.kde.JobViewV3";

/// `KJob::Killable` and `KJob::Suspendable`.
const CAN_CANCEL: i32 = 1;
const CAN_PAUSE: i32 = 2;
/// `KJob::KilledJobError`: Plasma takes the job away and reports no error.
const KILLED: u32 = 1;

type Hints<'a> = HashMap<&'a str, Value<'a>>;

pub enum Command {
    Set(ActivityId, Activity, Reply<()>),
    End(ActivityId, ActivityEnd, Reply<()>),
    Reach(Reply<ActivityReach>),
}

pub struct Activities {
    app: AppIdentity,
    events: OnceLock<Emitter>,
    tx: Mutex<Option<mpsc::UnboundedSender<Command>>>,
}

impl Activities {
    pub fn new(app: &AppIdentity) -> Self {
        Self { app: app.clone(), events: OnceLock::new(), tx: Mutex::new(None) }
    }

    pub fn set_emitter(&self, events: Emitter) {
        let _ = self.events.set(events);
    }

    /// Hands `command` to the thread, which the first one starts. A command that finds the thread
    /// gone answers [`Error::Dropped`].
    pub fn send(&self, command: Command) {
        let mut tx = self.tx.lock().expect("activities");
        let sender = tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded();
            let worker = Worker {
                app: self.app.clone(),
                events: self.events.get().cloned().unwrap_or_else(Emitter::detached),
                running: BTreeMap::new(),
                ended: HashMap::new(),
                launcher: None,
            };
            std::thread::Builder::new()
                .name("nd-activities".into())
                .spawn(move || futures_executor::block_on(worker.serve(rx)))
                .expect("activities thread");
            tx
        });
        let _ = sender.unbounded_send(command);
    }
}

/// How the session takes activities.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    Live,
    Job,
    Launcher,
}

/// Where an activity shows.
#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Nowhere,
    /// The notification's id.
    Live(u32),
    Job(OwnedObjectPath),
    Launcher,
}

struct Running {
    activity: Activity,
    shown: Shown,
}

struct Bus {
    conn: Connection,
    signals: Vec<MessageStream>,
    /// Who has each server's name now: the only sender whose signals count.
    owners: HashMap<&'static str, String>,
    route: Route,
    /// Whether the server of `route` has its name. While it does not, updates are kept for its
    /// return.
    up: bool,
}

enum Event {
    Command(Option<Box<Command>>),
    Signal(Message),
    /// The bus closed the connection.
    Disconnected,
}

struct Worker {
    app: AppIdentity,
    events: Emitter,
    running: BTreeMap<ActivityId, Running>,
    /// The ends the live server still shows, for a click on one.
    ended: HashMap<u32, NotificationId>,
    /// The progress the docks were told last.
    launcher: Option<f64>,
}

impl Bus {
    async fn connect() -> zbus::Result<Self> {
        // A server that hangs must not hold up the end of every other activity.
        let conn = zbus::connection::Builder::session()?.method_timeout(Duration::from_secs(10)).build().await?;
        let signal = || MatchRule::builder().msg_type(zbus::message::Type::Signal);
        let owner = |name| {
            zbus::Result::Ok(
                signal()
                    .sender("org.freedesktop.DBus")?
                    .interface("org.freedesktop.DBus")?
                    .member("NameOwnerChanged")?
                    .add_arg(name)?
                    .build(),
            )
        };
        let rules = [
            owner(NOTIFICATIONS)?,
            owner(JOBS)?,
            signal().sender(NOTIFICATIONS)?.interface(NOTIFICATIONS)?.path(NOTIFICATIONS_PATH)?.build(),
            signal().sender(JOBS)?.interface(JOB)?.build(),
        ];
        let mut signals = Vec::new();
        for rule in rules {
            signals.push(MessageStream::for_match_rule(rule, &conn, None).await?);
        }
        let mut bus = Self { conn, signals, owners: HashMap::new(), route: Route::Launcher, up: true };
        let names = zbus::fdo::DBusProxy::new(&bus.conn).await?;
        for server in [NOTIFICATIONS, JOBS] {
            match names.get_name_owner(BusName::try_from(server)?).await {
                Ok(owner) => _ = bus.owners.insert(server, owner.to_string()),
                Err(zbus::fdo::Error::NameHasNoOwner(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        bus.find_route().await;
        Ok(bus)
    }

    /// Whether the signal comes from who has the name `from`. A signal sent to this connection alone
    /// passes no match rule, so the rules above do not keep others' out.
    fn is_from(&self, from: &str, signal: &Message) -> bool {
        let header = signal.header();
        let sender = header.sender().map(|s| s.as_str());
        sender.is_some() && sender == self.owners.get(from).map(String::as_str)
    }

    /// Asks no server that does not run, since the question would start it.
    async fn find_route(&mut self) {
        self.route = if self.owners.contains_key(NOTIFICATIONS) && self.is_live().await {
            Route::Live
        } else if self.owners.contains_key(JOBS) {
            Route::Job
        } else {
            Route::Launcher
        };
        self.up = true;
    }

    async fn is_live(&self) -> bool {
        let reply = self
            .conn
            .call_method(Some(NOTIFICATIONS), NOTIFICATIONS_PATH, Some(NOTIFICATIONS), "GetCapabilities", &())
            .await;
        reply.is_ok_and(|r| r.body().deserialize::<Vec<String>>().is_ok_and(|c| c.iter().any(|c| c == LIVE)))
    }

    /// Calls a method of a job that is declared to answer nothing.
    async fn job(
        &self,
        path: &OwnedObjectPath,
        method: &str,
        body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) -> zbus::Result<()> {
        let call = Message::method_call(path, method)?
            .destination(JOBS)?
            .interface(JOB)?
            .with_flags(Flags::NoReplyExpected)?
            .build(body)?;
        self.conn.send(&call).await
    }

    async fn end_job(&self, path: &OwnedObjectPath, error: u32) -> zbus::Result<()> {
        self.job(path, "terminate", &(error, "", Hints::new())).await
    }
}

impl Worker {
    async fn serve(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut bus: Option<Bus> = None;
        loop {
            match next(&mut commands, bus.as_mut()).await {
                Event::Command(None) => return,
                Event::Command(Some(command)) => {
                    if bus.is_none() {
                        match Bus::connect().await {
                            Ok(b) => bus = Some(b),
                            Err(e) => {
                                command.fail(e);
                                continue;
                            }
                        }
                    }
                    self.command(bus.as_ref().expect("connected above"), *command).await;
                }
                Event::Signal(signal) => {
                    if let Some(bus) = &mut bus {
                        self.signal(bus, &signal).await;
                    }
                }
                Event::Disconnected => {
                    bus = None;
                    self.ended.clear();
                    self.launcher = None;
                    self.running.values_mut().for_each(|r| r.shown = Shown::Nowhere);
                }
            }
        }
    }

    async fn command(&mut self, bus: &Bus, command: Command) {
        match command {
            Command::Set(id, activity, reply) => {
                let shown = self.running.remove(&id).map_or(Shown::Nowhere, |r| r.shown);
                self.running.insert(id.clone(), Running { activity, shown });
                reply.send(self.show(bus, &id).await.map_err(Error::platform));
                self.tell_docks(bus).await;
            }
            Command::End(id, end, reply) => {
                let Some(running) = self.running.remove(&id) else { return reply.err(Error::NotFound) };
                self.end(bus, id, running, end, reply).await;
                self.tell_docks(bus).await;
            }
            Command::Reach(reply) => reply.ok(match bus.route {
                Route::Live => ActivityReach::Live,
                Route::Job => ActivityReach::Progress,
                Route::Launcher => ActivityReach::Notification,
            }),
        }
    }

    /// Shows the activity as the route has it. One that shows another way leaves that first.
    async fn show(&mut self, bus: &Bus, id: &ActivityId) -> zbus::Result<()> {
        let Some(running) = self.running.get_mut(id) else { return Ok(()) };
        if let Shown::Job(path) = &running.shown
            && bus.route != Route::Job
        {
            let _ = bus.end_job(path, KILLED).await;
        }
        if !bus.up {
            return Ok(());
        }
        let activity = &running.activity;
        match bus.route {
            Route::Live => {
                let replaces = if let Shown::Live(id) = running.shown { id } else { 0 };
                let text = Text {
                    title: &activity.title,
                    body: activity.detail.as_deref().unwrap_or_default(),
                    actions: &activity.actions,
                };
                let hints = live_hints(activity, phase(activity.phase));
                running.shown = Shown::Live(notify(&self.app, bus, replaces, text, hints, 0).await?);
            }
            Route::Job => {
                let path = match &running.shown {
                    Shown::Job(path) => path.clone(),
                    _ => request_job(&self.app, bus, activity).await?,
                };
                running.shown = Shown::Job(path.clone());
                bus.job(&path, "update", &(job_properties(activity),)).await?;
            }
            Route::Launcher => running.shown = Shown::Launcher,
        }
        Ok(())
    }

    async fn end(&mut self, bus: &Bus, id: ActivityId, running: Running, end: ActivityEnd, reply: Reply<()>) {
        let (state, notification) = match end {
            ActivityEnd::Done(n) => ("done", Some(n)),
            ActivityEnd::Failed(n) => ("failed", Some(n)),
            ActivityEnd::Cancelled => ("cancelled", None),
        };
        let id = NotificationId(id.0);
        if let (Shown::Live(shown), true) = (&running.shown, bus.up) {
            let mut hints = live_hints(&running.activity, state);
            let body = notification.as_ref().map(notify_rust::body).unwrap_or_default();
            let text = match &notification {
                Some(n) => Text { title: &n.title, body: &body, actions: &n.actions },
                None => Text { title: &running.activity.title, body: "", actions: &[] },
            };
            if notification.as_ref().is_some_and(|n| n.silent) {
                hints.insert("suppress-sound", true.into());
            }
            let ended = notify(&self.app, bus, *shown, text, hints, -1).await;
            if let (Ok(shown), Some(_)) = (&ended, &notification) {
                self.ended.insert(*shown, id);
            }
            return reply.send(ended.map(drop).map_err(Error::platform));
        }
        if let Shown::Job(path) = &running.shown {
            // The notification says what failed; an error here would say it a second time.
            let _ = bus.end_job(path, if state == "done" { 0 } else { KILLED }).await;
        }
        match notification {
            Some(n) => notify_rust::show(&self.app, self.events.clone(), id, n, reply),
            None => reply.ok(()),
        }
    }

    async fn signal(&mut self, bus: &mut Bus, signal: &Message) {
        let header = signal.header();
        let member = header.member().map(|m| m.as_str()).unwrap_or_default();
        if member == "NameOwnerChanged" {
            if header.sender().is_none_or(|s| s != "org.freedesktop.DBus") {
                return;
            }
            let Ok((name, _, owner)) = signal.body().deserialize::<(String, String, String)>() else { return };
            return self.owner_changed(bus, &name, &owner).await;
        }
        let is_job = header.interface().is_some_and(|i| i == JOB);
        if !bus.is_from(if is_job { JOBS } else { NOTIFICATIONS }, signal) {
            return;
        }
        if is_job {
            let job = |r: &Running| matches!((&r.shown, header.path()), (Shown::Job(job), Some(p)) if **job == *p);
            let action = match member {
                "cancelRequested" => "cancel",
                "suspendRequested" => "pause",
                "resumeRequested" => "resume",
                _ => return,
            };
            if let Some((id, _)) = self.running.iter().find(|(_, r)| job(r)) {
                self.events.emit(SystemEvent::Activity { id: id.clone(), action: Some(action.into()) });
            }
            return;
        }
        match member {
            "ActionInvoked" => {
                let Ok((shown, action)) = signal.body().deserialize::<(u32, String)>() else { return };
                let action = (action != "default").then_some(action);
                if let Some((id, _)) = self.running.iter().find(|(_, r)| r.shown == Shown::Live(shown)) {
                    self.events.emit(SystemEvent::Activity { id: id.clone(), action });
                } else if let Some(id) = self.ended.get(&shown) {
                    self.events.emit(SystemEvent::NotificationClicked { id: id.clone(), action, data: None });
                }
            }
            "NotificationClosed" => {
                if let Ok((shown, _)) = signal.body().deserialize::<(u32, u32)>() {
                    self.ended.remove(&shown);
                }
            }
            _ => {}
        }
    }

    async fn owner_changed(&mut self, bus: &mut Bus, name: &str, owner: &str) {
        let Some(name) = [NOTIFICATIONS, JOBS].into_iter().find(|n| *n == name) else { return };
        if owner.is_empty() {
            bus.owners.remove(name);
        } else {
            bus.owners.insert(name, owner.into());
        }
        let server = match bus.route {
            Route::Live => Some(NOTIFICATIONS),
            Route::Job => Some(JOBS),
            Route::Launcher => None,
        };
        // What the last owner showed went with it. A running notification keeps its id, which the
        // next one takes up.
        if name == JOBS {
            for running in self.running.values_mut().filter(|r| matches!(r.shown, Shown::Job(_))) {
                running.shown = Shown::Nowhere;
            }
        } else {
            self.ended.clear();
        }
        if owner.is_empty() {
            if server == Some(name) {
                bus.up = false;
            }
            return;
        }
        // A live server that restarts can take the jobs' name first. The activities wait for its
        // other one, or they would show twice.
        if !bus.up && bus.route == Route::Live && name == JOBS {
            return;
        }
        bus.find_route().await;
        let ids: Vec<ActivityId> = self.running.keys().cloned().collect();
        for id in ids {
            let _ = self.show(bus, &id).await;
        }
        self.tell_docks(bus).await;
    }

    /// A dock has one bar for the app: the mean of what has a measure.
    async fn tell_docks(&mut self, bus: &Bus) {
        let parts: Vec<f64> = self
            .running
            .values()
            .filter(|r| r.shown == Shown::Launcher)
            .filter_map(|r| r.activity.progress.fraction())
            .map(f64::from)
            .collect();
        let progress = (!parts.is_empty()).then(|| parts.iter().sum::<f64>() / parts.len() as f64);
        if progress == self.launcher {
            return;
        }
        let properties: Hints =
            [("progress", progress.unwrap_or(0.).into()), ("progress-visible", progress.is_some().into())].into();
        let body = (format!("application://{}.desktop", self.app.id), properties);
        let path = "/com/canonical/unity/launcherentry/nd";
        if bus
            .conn
            .emit_signal(None::<BusName>, path, "com.canonical.Unity.LauncherEntry", "Update", &body)
            .await
            .is_ok()
        {
            self.launcher = progress;
        }
    }
}

impl Command {
    fn fail(self, e: zbus::Error) {
        match self {
            Self::Set(_, _, reply) | Self::End(_, _, reply) => reply.err(Error::platform(e)),
            // Without a session bus nothing takes an activity.
            Self::Reach(reply) => reply.ok(ActivityReach::Off),
        }
    }
}

async fn next(commands: &mut mpsc::UnboundedReceiver<Command>, mut bus: Option<&mut Bus>) -> Event {
    poll_fn(|cx| {
        // Signals first: a server's return comes before the update that wants it.
        for signals in bus.iter_mut().flat_map(|b| &mut b.signals) {
            while let Poll::Ready(signal) = Pin::new(&mut *signals).poll_next(cx) {
                match signal {
                    Some(Ok(signal)) => return Poll::Ready(Event::Signal(signal)),
                    Some(Err(_)) => {}
                    None => return Poll::Ready(Event::Disconnected),
                }
            }
        }
        Pin::new(&mut *commands).poll_next(cx).map(|c| Event::Command(c.map(Box::new)))
    })
    .await
}

struct Text<'a> {
    title: &'a str,
    body: &'a str,
    actions: &'a [NotificationAction],
}

/// Shows or replaces a notification and returns its id.
async fn notify(
    app: &AppIdentity,
    bus: &Bus,
    replaces: u32,
    text: Text<'_>,
    mut hints: Hints<'_>,
    expires: i32,
) -> zbus::Result<u32> {
    hints.insert("desktop-entry", app.id.as_str().into());
    let mut actions = vec!["default", ""];
    actions.extend(text.actions.iter().flat_map(|a| [a.id.as_str(), a.title.as_str()]));
    let body = (app.display_name.as_str(), replaces, "", text.title, text.body, actions, hints, expires);
    let reply =
        bus.conn.call_method(Some(NOTIFICATIONS), NOTIFICATIONS_PATH, Some(NOTIFICATIONS), "Notify", &body).await?;
    reply.body().deserialize()
}

fn phase(phase: ActivityPhase) -> &'static str {
    match phase {
        ActivityPhase::Running => "running",
        ActivityPhase::Paused => "paused",
        ActivityPhase::NeedsUser => "waiting",
    }
}

fn live_hints<'a>(activity: &'a Activity, state: &'a str) -> Hints<'a> {
    let kind = match activity.kind {
        ActivityKind::Task => "task",
        ActivityKind::Timer => "timer",
        ActivityKind::Recording => "recording",
        ActivityKind::Call => "call",
        ActivityKind::Delivery => "delivery",
    };
    let ms = |at: SystemTime| at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let mut hints: Hints = [("x-dwerg-live", kind.into()), ("x-dwerg-live-state", state.into())].into();
    match activity.progress {
        ActivityProgress::Working => {}
        ActivityProgress::Fraction(_) => {
            hints.insert("value", (percent(activity).unwrap_or_default() as i32).into());
        }
        ActivityProgress::Bytes { done, total } => {
            hints.insert("x-dwerg-live-amount", (done, total).into());
        }
        ActivityProgress::Step { at, of } => {
            hints.insert("x-dwerg-live-step", (at, of).into());
        }
        ActivityProgress::Until(at) => {
            hints.insert("x-dwerg-live-until", ms(at).into());
        }
        ActivityProgress::Since(at) => {
            hints.insert("x-dwerg-live-since", ms(at).into());
        }
    }
    if let Some(short) = &activity.short {
        hints.insert("x-dwerg-live-short", short.as_str().into());
    }
    if activity.private {
        hints.insert("x-dwerg-live-private", true.into());
    }
    hints
}

fn percent(activity: &Activity) -> Option<u32> {
    activity.progress.fraction().map(|f| (f * 100.).round() as u32)
}

async fn request_job(app: &AppIdentity, bus: &Bus, activity: &Activity) -> zbus::Result<OwnedObjectPath> {
    let has = |ids: &[&str]| activity.actions.iter().any(|a| ids.contains(&a.id.as_str()));
    let mut capabilities = 0;
    if has(&["cancel"]) {
        capabilities |= CAN_CANCEL;
    }
    if has(&["pause", "resume"]) {
        capabilities |= CAN_PAUSE;
    }
    let hints: Hints = [
        ("application-display-name", app.display_name.as_str().into()),
        ("immediate", true.into()),
        // Leaves no "finished" behind: the app's notification is what stays.
        ("transient", true.into()),
    ]
    .into();
    let body = (app.id.as_str(), capabilities, hints);
    let reply =
        bus.conn.call_method(Some(JOBS), JOBS_PATH, Some("org.kde.JobViewServerV2"), "requestView", &body).await?;
    reply.body().deserialize()
}

fn job_properties(activity: &Activity) -> Hints<'_> {
    let mut properties: Hints = [
        ("title", activity.title.as_str().into()),
        ("infoMessage", activity.detail.as_deref().unwrap_or_default().into()),
        ("suspended", (activity.phase == ActivityPhase::Paused).into()),
    ]
    .into();
    if let Some(percent) = percent(activity) {
        properties.insert("percent", percent.into());
    }
    if let ActivityProgress::Bytes { done, total } = activity.progress {
        properties.insert("processedBytes", done.into());
        properties.insert("totalBytes", total.into());
    }
    properties
}
