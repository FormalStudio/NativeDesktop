//! Live activities, by the best of three ways the session has:
//!
//! - a notification server with the capability `x-dwerg-live-1` takes them as notifications with
//!   the `x-dwerg-live` hints;
//! - Plasma takes them as jobs (`org.kde.JobViewServerV2`);
//! - elsewhere the progress goes to the docks that draw it (`com.canonical.Unity.LauncherEntry`)
//!   and the end is an ordinary notification.
//!
//! Without a session bus or anything that shows notifications there is no way, and activities are
//! unsupported.
//!
//! One thread holds the connection and every running activity. When one of the two servers takes
//! its name again, after a crash or an update of the shell, the thread sends them all anew, so the
//! app does nothing.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_channel::mpsc;
use futures_core::Stream;
use nd_dbus::{Heard, Listener, Service};
use zbus::message::{Flags, Message, Type};
use zbus::names::BusName;
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, MatchRule};

use super::notifications::{self, Hints, NAME as NOTIFICATIONS, Text, escaped, notify};
use crate::backend::{Emitter, Reply};
use crate::{
    Activity, ActivityEnd, ActivityId, ActivityKind, ActivityPhase, ActivityProgress, ActivityReach, AppIdentity,
    Error, Feature, NotificationId, SystemEvent,
};

const LIVE: &str = "x-dwerg-live-1";
const JOBS: &str = "org.kde.JobViewServer";
const JOB_SERVER: Service = Service { name: JOBS, path: "/JobViewServer", interface: "org.kde.JobViewServerV2" };
const JOB: &str = "org.kde.JobViewV3";

/// `KJob::Killable` and `KJob::Suspendable`.
const CAN_CANCEL: i32 = 1;
const CAN_PAUSE: i32 = 2;
/// `KJob::KilledJobError`: Plasma takes the job away and reports no error.
const KILLED: u32 = 1;

pub enum Command {
    Set(Activity, Reply<()>),
    /// With the update that waited when the app ended the activity, which is not sent any more.
    End(ActivityId, Option<Box<Activity>>, ActivityEnd, Reply<()>),
    Reach(Reply<ActivityReach>),
}

/// What waits while a server takes its time to answer.
#[derive(Default)]
struct Queue(VecDeque<Command>);

impl Queue {
    /// Holds one update of an activity at most, the newest, and none once its end is here.
    fn push(&mut self, command: Command) {
        let id = match &command {
            Command::Set(activity, _) => &activity.id,
            Command::End(id, ..) => id,
            Command::Reach(_) => return self.0.push_back(command),
        };
        let last = self.0.iter_mut().rev().find(|c| match c {
            Command::Set(activity, _) => activity.id == *id,
            Command::End(ended, ..) => ended == id,
            Command::Reach(_) => false,
        });
        let Some(last @ Command::Set(..)) = last else { return self.0.push_back(command) };
        if let Command::Set(activity, reply) = std::mem::replace(last, command) {
            if let Command::End(_, waited, ..) = last {
                *waited = Some(Box::new(activity));
            }
            reply.ok(());
        }
    }
}

pub struct Activities {
    app: AppIdentity,
    events: OnceLock<Emitter>,
    queue: Arc<Mutex<Queue>>,
    /// Wakes the thread, once for however many commands came.
    wake: Mutex<Option<mpsc::Sender<()>>>,
}

impl Activities {
    pub fn new(app: &AppIdentity) -> Self {
        Self { app: app.clone(), events: OnceLock::new(), queue: Arc::default(), wake: Mutex::new(None) }
    }

    pub fn set_emitter(&self, events: Emitter) {
        let _ = self.events.set(events);
    }

    /// Hands `command` to the thread, which the first one starts. A command that finds the thread
    /// gone answers [`Error::Dropped`].
    pub fn send(&self, command: Command) {
        let mut wake = self.wake.lock().expect("activities");
        let wake = wake.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel(0);
            let commands = Commands { queue: self.queue.clone(), wake: rx };
            let worker = Worker {
                app: self.app.clone(),
                events: self.events.get().cloned().unwrap_or_else(Emitter::detached),
                running: BTreeMap::new(),
                ended: HashMap::new(),
                launcher: None,
            };
            std::thread::Builder::new()
                .name("nd-activities".into())
                .spawn(move || futures_executor::block_on(worker.serve(commands)))
                .expect("activities thread");
            tx
        });
        self.queue.lock().expect("activity queue").push(command);
        // A full channel has woken it already.
        if wake.try_send(()).is_err_and(|e| e.is_disconnected()) {
            self.queue.lock().expect("activity queue").0.clear();
        }
    }
}

struct Commands {
    queue: Arc<Mutex<Queue>>,
    wake: mpsc::Receiver<()>,
}

impl Commands {
    /// The next command, or `None` once the [`Activities`] are gone.
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Command>> {
        loop {
            if let Some(command) = self.queue.lock().expect("activity queue").0.pop_front() {
                return Poll::Ready(Some(command));
            }
            match Pin::new(&mut self.wake).poll_next(cx) {
                Poll::Ready(Some(())) => {}
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// How the session takes activities.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    Live,
    Job,
    Launcher,
    /// Not at all: no server runs, and none starts when a notification is sent.
    Off,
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
    listener: Listener,
    /// The servers that run.
    servers: HashSet<&'static str>,
    route: Route,
    /// Whether the live server takes the text of a notification as markup.
    markup: bool,
    /// Whether the server of `route` has its name. While it does not, updates are kept for its
    /// return.
    up: bool,
}

enum Event {
    Command(Option<Box<Command>>),
    Heard(Heard),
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
        let jobs = MatchRule::builder().msg_type(Type::Signal).sender(JOBS)?.interface(JOB)?.build();
        let listener = nd_dbus::listen(&conn, &[NOTIFICATIONS, JOBS], &[notifications::signals()?, jobs]).await?;
        let servers = [NOTIFICATIONS, JOBS].into_iter().filter(|name| listener.runs(name)).collect();
        let mut bus = Self { conn, listener, servers, route: Route::Off, markup: false, up: true };
        bus.find_route().await;
        Ok(bus)
    }

    /// Asks no server that does not run, since the question would start it.
    async fn find_route(&mut self) {
        let notifications = self.servers.contains(NOTIFICATIONS);
        let capabilities =
            if notifications { notifications::capabilities(&self.conn).await.unwrap_or_default() } else { Vec::new() };
        let has = |name: &str| capabilities.iter().any(|c| c == name);
        self.markup = has("body-markup");
        self.route = if has(LIVE) {
            Route::Live
        } else if self.servers.contains(JOBS) {
            Route::Job
        } else if self.takes_notifications().await {
            Route::Launcher
        } else {
            Route::Off
        };
        self.up = true;
    }

    /// Whether a notification server runs, or starts when it is called.
    async fn takes_notifications(&self) -> bool {
        self.servers.contains(NOTIFICATIONS) || nd_dbus::is_there(&self.conn, NOTIFICATIONS).await.unwrap_or(false)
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
    async fn serve(mut self, mut commands: Commands) {
        let mut bus: Option<Bus> = None;
        loop {
            match next(&mut commands, bus.as_mut()).await {
                Event::Command(None) => return,
                Event::Command(Some(command)) => {
                    let is_new = bus.is_none();
                    if is_new {
                        bus = Bus::connect().await.ok();
                    }
                    let Some(bus) = &bus else {
                        self.refuse(*command);
                        continue;
                    };
                    self.command(bus, *command).await;
                    if is_new {
                        self.show_all(bus, |r| r.shown == Shown::Nowhere).await;
                    }
                }
                Event::Heard(Heard::Owner { name, new, .. }) => {
                    if let Some(bus) = &mut bus {
                        self.owner_changed(bus, name, new.is_some()).await;
                    }
                }
                Event::Heard(heard) => self.signal(&heard),
                Event::Disconnected => {
                    bus = None;
                    self.ended.clear();
                    self.launcher = None;
                    self.running.values_mut().for_each(|r| r.shown = Shown::Nowhere);
                }
            }
        }
    }

    /// Answers where nobody shows an activity. One that ran before comes back with the next
    /// server, as the app left it.
    fn refuse(&mut self, command: Command) {
        match command {
            Command::Set(activity, reply) => {
                if let Some(running) = self.running.get_mut(&activity.id) {
                    running.activity = activity;
                }
                reply.unsupported(Feature::LiveActivities);
            }
            Command::End(id, _, _, reply) => {
                self.running.remove(&id);
                reply.unsupported(Feature::LiveActivities);
            }
            Command::Reach(reply) => reply.ok(ActivityReach::Off),
        }
    }

    async fn command(&mut self, bus: &Bus, command: Command) {
        if bus.route == Route::Off {
            return self.refuse(command);
        }
        match command {
            Command::Set(activity, reply) => {
                let id = activity.id.clone();
                let shown = self.running.remove(&id).map_or(Shown::Nowhere, |r| r.shown);
                self.running.insert(id.clone(), Running { activity, shown });
                reply.send(self.show(bus, &id).await.map_err(Error::platform));
                self.tell_docks(bus).await;
            }
            Command::End(id, waited, end, reply) => {
                let running = match (self.running.remove(&id), waited) {
                    (Some(running), None) => running,
                    (running, Some(activity)) => {
                        Running { activity: *activity, shown: running.map_or(Shown::Nowhere, |r| r.shown) }
                    }
                    (None, None) => return reply.err(Error::NotFound),
                };
                self.end(bus, id, running, end, reply).await;
                self.tell_docks(bus).await;
            }
            Command::Reach(reply) => reply.ok(match bus.route {
                Route::Live => ActivityReach::Live,
                Route::Job => ActivityReach::Progress,
                Route::Launcher => ActivityReach::Notification,
                Route::Off => ActivityReach::Off,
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
                let detail = activity.detail.as_deref().unwrap_or_default();
                let text = Text {
                    title: &activity.title,
                    body: &if bus.markup { escaped(detail) } else { detail.to_owned() },
                    actions: &activity.actions,
                };
                let hints = live_hints(activity, phase(activity.phase));
                running.shown = Shown::Live(notify(&self.app, &bus.conn, replaces, text, hints, 0).await?);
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
            Route::Off => running.shown = Shown::Nowhere,
        }
        Ok(())
    }

    async fn show_all(&mut self, bus: &Bus, which: impl Fn(&Running) -> bool) {
        let ids: Vec<ActivityId> = self.running.iter().filter(|(_, r)| which(r)).map(|(id, _)| id.clone()).collect();
        for id in ids {
            let _ = self.show(bus, &id).await;
        }
        self.tell_docks(bus).await;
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
            let body = notification.as_ref().map(notifications::body).unwrap_or_default();
            let text = match &notification {
                Some(n) => Text { title: &n.title, body: &body, actions: &n.actions },
                None => Text { title: &running.activity.title, body: "", actions: &[] },
            };
            if notification.as_ref().is_some_and(|n| n.silent) {
                hints.insert("suppress-sound", true.into());
            }
            let ended = notify(&self.app, &bus.conn, *shown, text, hints, -1).await;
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
            Some(_) if !bus.takes_notifications().await => reply.unsupported(Feature::LiveActivities),
            Some(n) => notifications::show(&self.app, self.events.clone(), id, n, reply),
            None => reply.ok(()),
        }
    }

    fn signal(&mut self, heard: &Heard) {
        if let Some((signal, member)) = heard.signal(JOBS, JOB) {
            let header = signal.header();
            let job = |r: &Running| matches!((&r.shown, header.path()), (Shown::Job(job), Some(p)) if **job == *p);
            let action = match member.as_str() {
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
        let Some((signal, member)) = heard.signal(NOTIFICATIONS, NOTIFICATIONS) else { return };
        match member.as_str() {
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

    async fn owner_changed(&mut self, bus: &mut Bus, name: &'static str, runs: bool) {
        if runs {
            bus.servers.insert(name);
        } else {
            bus.servers.remove(name);
        }
        let server = match bus.route {
            Route::Live => Some(NOTIFICATIONS),
            Route::Job => Some(JOBS),
            Route::Launcher | Route::Off => None,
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
        if server == Some(name) && !runs {
            bus.up = false;
            return;
        }
        if !runs && !(bus.route == Route::Launcher && name == NOTIFICATIONS) {
            return;
        }
        // A live server that restarts can take the jobs' name first. The activities wait for its
        // other one, or they would show twice.
        if !bus.up && bus.route == Route::Live && name == JOBS {
            return;
        }
        bus.find_route().await;
        self.show_all(bus, |_| true).await;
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

async fn next(commands: &mut Commands, mut bus: Option<&mut Bus>) -> Event {
    poll_fn(|cx| {
        // Signals first: a server's return comes before the update that wants it.
        if let Some(bus) = &mut bus
            && let Poll::Ready(heard) = bus.listener.poll_next(cx)
        {
            return Poll::Ready(heard.map_or(Event::Disconnected, Event::Heard));
        }
        commands.poll_next(cx).map(|c| Event::Command(c.map(Box::new)))
    })
    .await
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
    JOB_SERVER.call(&bus.conn, "requestView", &body).await?.body().deserialize()
}

/// Every key each time: Plasma keeps the last value of one that is left out.
fn job_properties(activity: &Activity) -> Hints<'_> {
    let (done, total) = match activity.progress {
        ActivityProgress::Bytes { done, total } => (done, total),
        _ => (0, 0),
    };
    [
        ("title", activity.title.as_str().into()),
        // Plasma draws it as rich text.
        ("infoMessage", escaped(activity.detail.as_deref().unwrap_or_default()).into()),
        ("suspended", (activity.phase == ActivityPhase::Paused).into()),
        ("percent", percent(activity).unwrap_or_default().into()),
        ("processedBytes", done.into()),
        ("totalBytes", total.into()),
    ]
    .into()
}
