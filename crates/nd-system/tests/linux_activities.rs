//! Tier 2 on Linux: live activities over a session bus of the test's own, with scripted servers
//! that come and go: one that takes notifications only, Plasma's jobs, and one with Dwerg's live
//! activities. One test, since the native backend and the bus address are the process's.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_executor::block_on;
use nd_system::{
    Activity, ActivityEnd, ActivityId, ActivityKind, ActivityPhase, ActivityProgress, ActivityReach, AppIdentity,
    Events, Notification, NotificationId, System, SystemEvent,
};
use ndshell::hyprland::PrivateBus;
use zbus::blocking::{Connection, MessageIterator, connection};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const APP_ID: &str = "dev.nd.activitytest";

type Hints = HashMap<String, OwnedValue>;
type Log<T> = Arc<Mutex<Vec<T>>>;

fn eventually<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn next_event(events: &mut Events) -> SystemEvent {
    eventually("an event", || events.try_next())
}

#[derive(Clone, Debug)]
struct Notified {
    id: u32,
    replaces: u32,
    title: String,
    body: String,
    actions: Vec<String>,
    hints: Hints,
    expires: i32,
}

impl Notified {
    fn hint(&self, name: &str) -> Option<Value<'_>> {
        self.hints.get(name).map(|v| Value::from(v.try_clone().unwrap()))
    }

    fn text(&self, name: &str) -> Option<String> {
        self.hints.get(name).map(|v| String::try_from(v.try_clone().unwrap()).unwrap())
    }
}

struct Notifications {
    live: bool,
    shown: Log<Notified>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app: String,
        replaces: u32,
        _icon: String,
        title: String,
        body: String,
        actions: Vec<String>,
        hints: Hints,
        expires: i32,
    ) -> u32 {
        let mut shown = self.shown.lock().unwrap();
        // Two servers with one id between them would send one click to two notifications.
        let first = if self.live { 80 } else { 40 };
        let id = if replaces == 0 { first + shown.len() as u32 } else { replaces };
        shown.push(Notified { id, replaces, title, body, actions, hints, expires });
        id
    }

    fn get_capabilities(&self) -> Vec<String> {
        let live = self.live.then(|| "x-dwerg-live-1".to_owned());
        ["actions".to_owned(), "body".to_owned()].into_iter().chain(live).collect()
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        ("nd-fake".into(), "nd".into(), "1".into(), "1.2".into())
    }

    fn close_notification(&self, _id: u32) {}
}

fn notifications(live: bool, shown: &Log<Notified>) -> Connection {
    let server = Notifications { live, shown: shown.clone() };
    connection::Builder::session()
        .and_then(|b| b.serve_at("/org/freedesktop/Notifications", server))
        .and_then(|b| b.name("org.freedesktop.Notifications"))
        .and_then(|b| b.build())
        .unwrap()
}

#[derive(Clone, Debug)]
enum JobCall {
    Request { sender: String, app: String, capabilities: i32, hints: Hints },
    Update(Hints),
    Terminate(u32),
}

struct Jobs(Log<JobCall>);
struct Job(Log<JobCall>);

#[zbus::interface(name = "org.kde.JobViewServerV2")]
impl Jobs {
    #[zbus(name = "requestView")]
    async fn request_view(
        &self,
        app: String,
        capabilities: i32,
        hints: Hints,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(object_server)] objects: &zbus::ObjectServer,
    ) -> OwnedObjectPath {
        let path = {
            let mut calls = self.0.lock().unwrap();
            let sender = header.sender().unwrap().to_string();
            calls.push(JobCall::Request { sender, app, capabilities, hints });
            OwnedObjectPath::try_from(format!("/jobs/JobView_{}", calls.len())).unwrap()
        };
        objects.at(&path, Job(self.0.clone())).await.unwrap();
        path
    }
}

#[zbus::interface(name = "org.kde.JobViewV3")]
impl Job {
    #[zbus(name = "update")]
    fn update(&self, properties: Hints) {
        self.0.lock().unwrap().push(JobCall::Update(properties));
    }

    #[zbus(name = "terminate")]
    fn terminate(&self, error: u32, _message: String, _hints: Hints) {
        self.0.lock().unwrap().push(JobCall::Terminate(error));
    }
}

fn jobs(calls: &Log<JobCall>) -> Connection {
    connection::Builder::session()
        .and_then(|b| b.serve_at("/JobViewServer", Jobs(calls.clone())))
        .and_then(|b| b.name("org.kde.JobViewServer"))
        .and_then(|b| b.build())
        .unwrap()
}

/// What a dock hears: the app, the progress, and whether it shows.
fn dock() -> Log<(String, f64, bool)> {
    let heard = Log::default();
    let bus = Connection::session().unwrap();
    let rule = zbus::MatchRule::builder().interface("com.canonical.Unity.LauncherEntry").unwrap().build();
    let updates = MessageIterator::for_match_rule(rule, &bus, None).unwrap();
    let log = heard.clone();
    std::thread::spawn(move || {
        for update in updates.flatten() {
            let (app, properties) = update.body().deserialize::<(String, Hints)>().unwrap();
            let progress = f64::try_from(properties["progress"].try_clone().unwrap()).unwrap();
            let visible = bool::try_from(properties["progress-visible"].try_clone().unwrap()).unwrap();
            log.lock().unwrap().push((app, progress, visible));
        }
    });
    heard
}

fn copy(done: u64) -> Activity {
    Activity::new(ActivityKind::Task, "Copying")
        .detail(format!("{done} of 100"))
        .progress(ActivityProgress::Bytes { done, total: 100 })
        .action("pause", "Pause")
        .action("cancel", "Cancel")
}

#[test]
fn activities_reach_each_kind_of_desktop_and_come_back_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = PrivateBus::start(dir.path()).unwrap();
    // SAFETY: no other thread runs yet, and this is the only test of the binary.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", daemon.address()) };
    nd_system::set_app_identity(AppIdentity {
        id: APP_ID.into(),
        name: "activitytest".into(),
        display_name: "Activity Test".into(),
    });
    let sys = System::native();
    let mut events = sys.events();
    let activities = sys.activities();
    let id = |name: &str| ActivityId(name.into());
    let reach = || block_on(activities.reach()).unwrap();
    let dock = dock();
    let docked = || dock.lock().unwrap().last().cloned();
    let app_uri = format!("application://{APP_ID}.desktop");

    // A desktop with notifications alone: its docks hear the progress, and only the end is a
    // notification.
    let plain_log = Log::default();
    let plain = notifications(false, &plain_log);
    assert_eq!(reach(), ActivityReach::Notification);
    block_on(activities.set(id("a"), copy(75))).unwrap();
    eventually("the dock's bar", || (docked()? == (app_uri.clone(), 0.75, true)).then_some(()));
    block_on(activities.set(id("b"), copy(25))).unwrap();
    eventually("the mean of two", || (docked()?.1 == 0.5).then_some(()));
    block_on(activities.end(id("b"), ActivityEnd::Cancelled)).unwrap();
    assert!(plain_log.lock().unwrap().is_empty(), "no notification while it runs or when it is cancelled");
    block_on(activities.end(id("a"), ActivityEnd::Done(Notification::new("Copied").body("all of it")))).unwrap();
    eventually("the bar goes", || (!docked()?.2).then_some(()));
    {
        let shown = plain_log.lock().unwrap();
        assert_eq!((shown.len(), shown[0].title.as_str(), shown[0].body.as_str()), (1, "Copied", "all of it"));
        assert!(shown[0].hints.keys().all(|h| !h.starts_with("x-dwerg")), "{shown:?}");
    }
    assert!(block_on(activities.end(id("a"), ActivityEnd::Cancelled)).is_err(), "it has ended");

    // Plasma starts under a running activity, which moves from the dock into a job.
    block_on(activities.set(id("a"), copy(40))).unwrap();
    eventually("the dock's bar", || docked()?.2.then_some(()));
    let job_log = Log::default();
    let plasma = jobs(&job_log);
    let calls = eventually("a job", || {
        let calls = job_log.lock().unwrap();
        (calls.len() >= 2).then(|| calls.clone())
    });
    let [JobCall::Request { app, capabilities, hints, .. }, JobCall::Update(update)] = &calls[..] else {
        panic!("{calls:?}")
    };
    assert_eq!((app.as_str(), *capabilities), (APP_ID, 3));
    assert!(bool::try_from(&hints["transient"]).unwrap());
    assert_eq!(*update["title"], Value::from("Copying"));
    assert_eq!(*update["infoMessage"], Value::from("40 of 100"));
    assert_eq!(*update["percent"], Value::from(40u32));
    assert_eq!(*update["totalBytes"], Value::from(100u64));
    eventually("the bar goes", || (!docked()?.2).then_some(()));
    assert_eq!(reach(), ActivityReach::Progress);
    // Only Plasma's signals count, whether another sends to everyone or to the app alone.
    let stranger = Connection::session().unwrap();
    let app = job_log.lock().unwrap().iter().find_map(|c| match c {
        JobCall::Request { sender, .. } => Some(sender.clone()),
        _ => None,
    });
    for to in [None, app.as_deref()] {
        stranger.emit_signal(to, "/jobs/JobView_1", "org.kde.JobViewV3", "cancelRequested", &()).unwrap();
    }
    assert_eq!(reach(), ActivityReach::Progress);
    for (signal, action) in
        [("suspendRequested", "pause"), ("resumeRequested", "resume"), ("cancelRequested", "cancel")]
    {
        plasma.emit_signal(None::<()>, "/jobs/JobView_1", "org.kde.JobViewV3", signal, &()).unwrap();
        assert_eq!(next_event(&mut events), SystemEvent::Activity { id: id("a"), action: Some(action.into()) });
    }

    // Plasma restarts: the job comes back by itself, with what it showed last.
    drop(plasma);
    std::thread::sleep(Duration::from_millis(300));
    block_on(activities.set(id("a"), copy(60))).expect("an update while it is gone is no error");
    job_log.lock().unwrap().clear();
    let plasma = jobs(&job_log);
    eventually("the job again", || match &job_log.lock().unwrap()[..] {
        [JobCall::Request { .. }, JobCall::Update(u)] => (*u["percent"] == Value::from(60u32)).then_some(()),
        _ => None,
    });

    // The desktop changes to one with live activities: the job goes, the hints come.
    drop(plain);
    let live_log: Log<Notified> = Log::default();
    let live = notifications(true, &live_log);
    let first = eventually("the hints", || live_log.lock().unwrap().first().cloned());
    eventually("the job goes", || matches!(job_log.lock().unwrap().last(), Some(JobCall::Terminate(1))).then_some(()));
    assert_eq!((first.title.as_str(), first.body.as_str(), first.replaces), ("Copying", "60 of 100", 0));
    assert_eq!(first.actions, ["default", "", "pause", "Pause", "cancel", "Cancel"]);
    assert_eq!(first.text("desktop-entry").as_deref(), Some(APP_ID));
    assert_eq!(first.text("x-dwerg-live").as_deref(), Some("task"));
    assert_eq!(first.text("x-dwerg-live-state").as_deref(), Some("running"));
    assert_eq!(first.hint("x-dwerg-live-amount"), Some(Value::from((60u64, 100u64))));
    assert_eq!(first.expires, 0);
    assert_eq!(reach(), ActivityReach::Live);
    for (key, action) in [("default", None), ("cancel", Some("cancel".to_owned()))] {
        live.emit_signal(
            None::<()>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            &(first.id, key),
        )
        .unwrap();
        assert_eq!(next_event(&mut events), SystemEvent::Activity { id: id("a"), action });
    }

    // Every kind and every measure, with the types the hints have.
    let at = UNIX_EPOCH + Duration::from_millis(1_800_000_000_123);
    let kinds = [
        (ActivityKind::Task, "task", ActivityProgress::Fraction(0.434), "value", Value::from(43i32)),
        (ActivityKind::Timer, "timer", ActivityProgress::Until(at), "x-dwerg-live-until", ms(at)),
        (ActivityKind::Recording, "recording", ActivityProgress::Since(at), "x-dwerg-live-since", ms(at)),
        (ActivityKind::Call, "call", ActivityProgress::Since(at), "x-dwerg-live-since", ms(at)),
        (
            ActivityKind::Delivery,
            "delivery",
            ActivityProgress::Step { at: 3, of: 7 },
            "x-dwerg-live-step",
            Value::from((3u32, 7u32)),
        ),
    ];
    for (kind, name, progress, hint, value) in kinds {
        let mut activity = Activity::new(kind, name).progress(progress).short("3 of 7").private();
        activity.phase = ActivityPhase::NeedsUser;
        block_on(activities.set(id(name), activity)).unwrap();
        let shown = live_log.lock().unwrap().last().cloned().unwrap();
        assert_eq!(shown.text("x-dwerg-live").as_deref(), Some(name));
        assert_eq!(shown.hint(hint), Some(value), "{name}");
        assert_eq!(shown.text("x-dwerg-live-state").as_deref(), Some("waiting"));
        assert_eq!(shown.text("x-dwerg-live-short").as_deref(), Some("3 of 7"));
        assert_eq!(shown.hint("x-dwerg-live-private"), Some(Value::from(true)));
        block_on(activities.end(id(name), ActivityEnd::Cancelled)).unwrap();
        let ended = live_log.lock().unwrap().last().cloned().unwrap();
        assert_eq!((ended.replaces, ended.text("x-dwerg-live-state").as_deref()), (shown.id, Some("cancelled")));
    }

    // The shell restarts, its jobs' name first: the activity is back under its id, once.
    drop(live);
    drop(plasma);
    std::thread::sleep(Duration::from_millis(300));
    live_log.lock().unwrap().clear();
    job_log.lock().unwrap().clear();
    let _plasma = jobs(&job_log);
    std::thread::sleep(Duration::from_millis(200));
    let live = notifications(true, &live_log);
    let back = eventually("the activity again", || live_log.lock().unwrap().first().cloned());
    assert_eq!((back.replaces, back.body.as_str()), (first.id, "60 of 100"));
    assert!(job_log.lock().unwrap().is_empty(), "it does not show as a job too");

    // A burst: four a second, and the last one.
    let before = live_log.lock().unwrap().len();
    let burst = Instant::now();
    let pending: Vec<_> = (0..1000).map(|i| activities.set(id("a"), copy(i % 60))).collect();
    drop(pending);
    block_on(activities.set(id("a"), copy(99))).unwrap();
    let sent = live_log.lock().unwrap().len() - before;
    let most = 2 + burst.elapsed().as_millis() as usize / 250;
    assert!(sent <= most, "{sent} updates in {:?}", burst.elapsed());
    assert_eq!(live_log.lock().unwrap().last().unwrap().body, "99 of 100");

    // The end stays as a notification, whose click is the notification's.
    let failed = Notification::new("Copy failed").subtitle("Disk full").action("retry", "Retry").data(7.into());
    block_on(activities.end(id("a"), ActivityEnd::Failed(failed))).unwrap();
    let ended = live_log.lock().unwrap().last().cloned().unwrap();
    assert_eq!((ended.title.as_str(), ended.body.as_str(), ended.expires), ("Copy failed", "Disk full", -1));
    assert_eq!((ended.replaces, ended.text("x-dwerg-live-state").as_deref()), (first.id, Some("failed")));
    live.emit_signal(
        None::<()>,
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "ActionInvoked",
        &(ended.id, "retry"),
    )
    .unwrap();
    assert_eq!(
        next_event(&mut events),
        SystemEvent::NotificationClicked {
            id: NotificationId("a".into()),
            action: Some("retry".into()),
            data: Some(7.into())
        }
    );
}

fn ms(at: SystemTime) -> Value<'static> {
    Value::from(at.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64)
}
