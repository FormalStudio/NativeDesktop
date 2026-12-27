//! File dialogs on a bus where a stranger answers every call first, and says what the user chose. One
//! test, since the bus address and the path to programs are the process's.

#![cfg(target_os = "linux")]

#[path = "../../nd-dbus/tests/forging_bus/mod.rs"]
mod forging_bus;

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::mpsc;

use forging_bus::{APP, ForgingBus, STRANGER, bus_answers, member, refuses, returns, signal};
use futures_executor::block_on;
use nd_system::{FileFilter, OpenOptions, SaveOptions, System};
use zbus::message::Message;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const PORTAL: (&str, &str) = ("org.freedesktop.portal.Desktop", ":1.50");

/// The method, parent, title and options of a call to the portal.
type Asked = (String, String, String, HashMap<String, OwnedValue>);

/// A portal whose user answers with that code and these files, after the stranger did.
fn portal(asked: mpsc::Sender<Asked>, code: u32, uris: &'static [&'static str]) -> impl Fn(&Message) -> Vec<Message> {
    move |call| match member(call).as_str() {
        "GetNameOwner" => vec![returns(call, STRANGER, &STRANGER), bus_answers(call, &[PORTAL]).unwrap()],
        method @ ("OpenFile" | "SaveFile") => {
            assert_eq!(call.header().interface().unwrap().as_str(), "org.freedesktop.portal.FileChooser");
            let (parent, title, options): (String, String, HashMap<String, OwnedValue>) =
                call.body().deserialize().unwrap();
            let token = String::try_from(options["handle_token"].try_clone().unwrap()).unwrap();
            let me = APP.trim_start_matches(':').replace('.', "_");
            let path = format!("/org/freedesktop/portal/desktop/request/{me}/{token}");
            let response = |from: &str, code: u32, uris: &[&str]| {
                let results = HashMap::from([("uris", Value::from(uris.to_vec()))]);
                signal(from, &path, "org.freedesktop.portal.Request", "Response", &(code, results))
            };
            let handle = ObjectPath::try_from(path.as_str()).unwrap();
            let _ = asked.send((method.into(), parent, title, options));
            vec![
                refuses(call, STRANGER, "org.example.Forged"),
                response(STRANGER, 0, &["file:///tmp/forged"]),
                returns(call, PORTAL.1, &handle),
                response(STRANGER, 0, &["file:///tmp/forged"]),
                response(PORTAL.1, code, uris),
            ]
        }
        _ => bus_answers(call, &[PORTAL]).into_iter().collect(),
    }
}

fn flag(options: &HashMap<String, OwnedValue>, name: &str) -> bool {
    bool::try_from(&options[name]).unwrap()
}

fn bytes(options: &HashMap<String, OwnedValue>, name: &str) -> Vec<u8> {
    options[name].try_clone().unwrap().try_into().unwrap()
}

type Filters = Vec<(String, Vec<(u32, String)>)>;

#[test]
fn only_the_user_says_which_files_an_app_gets() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, asked) = mpsc::channel();
    let bus = ForgingBus::start(dir.path(), portal(tx.clone(), 0, &["file:///tmp/a%20%C3%BC.png", "file:///tmp/b"]));
    let args = dir.path().join("args");
    let zenity = dir.path().join("zenity");
    let zenity_says = |script: &str| {
        let script = format!("#!/bin/sh\nprintf '%s\\0' \"$@\" > {}\n{script}\n", args.display());
        std::fs::write(&zenity, script).unwrap();
        std::fs::set_permissions(&zenity, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    zenity_says("echo /tmp/zenity");
    let path = format!("{}:{}", dir.path().display(), std::env::var("PATH").unwrap());
    // What the system knows of types, which zenity does not.
    let names = dir.path().join("mime");
    std::fs::create_dir(&names).unwrap();
    std::fs::write(names.join("globs2"), "50:image/vnd.microsoft.icon:*.ico\n50:application/pdf:*.pdf\n").unwrap();
    std::fs::write(names.join("aliases"), "image/x-icon image/vnd.microsoft.icon\n").unwrap();
    // SAFETY: the bus's thread reads no environment, and no other runs yet.
    unsafe {
        std::env::set_var("XDG_DATA_HOME", dir.path());
        std::env::set_var("XDG_DATA_DIRS", dir.path());
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address);
        std::env::set_var("PATH", path);
    }
    let sys = System::native();
    let open = |options: OpenOptions| block_on(sys.dialogs().open(options));
    let save = |options: SaveOptions| block_on(sys.dialogs().save(options));
    let paths = |all: &[&str]| Some(all.iter().map(PathBuf::from).collect::<Vec<_>>());

    // The portal gets all that the app asks for, and its answer alone counts.
    let mut options = OpenOptions::file().multiple().title("Pick").starting_in("/tmp/x y");
    options.filters.push(FileFilter::new("Pictures", &["png", "JPG"]).types(["image/*"]));
    options.filters.push(FileFilter::new("PDF", &[]).types(["application/pdf"]));
    options = options.filter("All", &["*"]);
    options.parent = Some("wayland:abc".into());
    assert_eq!(open(options.clone()).unwrap(), paths(&["/tmp/a \u{fc}.png", "/tmp/b"]));
    let (method, parent, title, sent) = asked.recv().unwrap();
    assert_eq!((method.as_str(), parent.as_str(), title.as_str()), ("OpenFile", "wayland:abc", "Pick"));
    assert!(flag(&sent, "multiple") && !flag(&sent, "directory"));
    assert_eq!(bytes(&sent, "current_folder"), b"/tmp/x y\0");
    let filters: Filters = sent["filters"].try_clone().unwrap().try_into().unwrap();
    let globs = |all: &[&str]| all.iter().map(|glob| (0, glob.to_string())).collect::<Vec<_>>();
    let mut pictures = globs(&["*.[pP][nN][gG]", "*.[jJ][pP][gG]"]);
    pictures.push((1, "image/*".into()));
    let pdf = vec![(1, "application/pdf".into())];
    assert_eq!(filters, [("Pictures".into(), pictures), ("PDF".into(), pdf), ("All".into(), globs(&["*"]))]);

    assert!(open(OpenOptions::folder()).unwrap().is_some());
    let (_, parent, _, sent) = asked.recv().unwrap();
    assert!(parent.is_empty() && flag(&sent, "directory") && !flag(&sent, "multiple"));
    assert!(!sent.contains_key("current_folder") && !sent.contains_key("filters"));

    let saves = SaveOptions::new().file_name("n.txt").starting_in("/tmp").title("Keep").filter("Text", &["txt"]);
    assert_eq!(save(saves.clone()).unwrap(), Some("/tmp/a \u{fc}.png".into()));
    let (method, _, title, sent) = asked.recv().unwrap();
    assert_eq!((method.as_str(), title.as_str()), ("SaveFile", "Keep"));
    assert_eq!(String::try_from(sent["current_name"].try_clone().unwrap()).unwrap(), "n.txt");
    assert_eq!(bytes(&sent, "current_folder"), b"/tmp\0");
    assert!(sent.contains_key("filters"));

    // A user who cancels has chosen nothing, and is not asked again.
    bus.restart(portal(tx, 1, &[]));
    assert_eq!(open(OpenOptions::file()).unwrap(), None);
    assert_eq!(save(SaveOptions::new()).unwrap(), None);
    assert!(!args.exists(), "zenity ran beside the portal");

    // Without a portal zenity asks, whatever the stranger says.
    bus.restart(|call| {
        let forged = (member(call) != "Hello").then(|| returns(call, STRANGER, &STRANGER));
        forged.into_iter().chain(bus_answers(call, &[])).collect()
    });
    let ran_with = || {
        let args = std::fs::read_to_string(&args).unwrap();
        args.trim_end_matches('\0').split('\0').map(str::to_owned).collect::<Vec<_>>()
    };
    // A name with a line break in it is one file, also right below the root.
    zenity_says("printf '/tmp/a\\n/etc/b\\n//\\n//\\nc\\n\\n//\\n/tmp/d\\n\\n'");
    assert_eq!(open(options).unwrap(), paths(&["/tmp/a\n/etc/b", "//\nc\n", "/tmp/d\n"]));
    let expected = [
        "--file-selection",
        "--separator=\n//\n",
        "--multiple",
        "--title=Pick",
        "--filename=/tmp/x y/",
        "--file-filter=Pictures | *.[pP][nN][gG] *.[jJ][pP][gG] *.[iI][cC][oO]",
        "--file-filter=PDF | *.[pP][dD][fF]",
        "--file-filter=All | *",
    ];
    assert_eq!(ran_with(), expected);
    // It would hide the files of a type that nobody knows a name of.
    let mut unknown = OpenOptions::file();
    unknown.filters.push(FileFilter::new("Some", &["txt"]).types(["application/x-of-nobody", "image/x-icon"]));
    open(unknown.clone().filter("All", &["*"])).unwrap();
    assert!(!ran_with().iter().any(|arg| arg.starts_with("--file-filter")), "{:?}", ran_with());
    unknown.filters[0].types.remove(0);
    open(unknown).unwrap();
    assert_eq!(ran_with().last().unwrap(), "--file-filter=Some | *.[tT][xX][tT] *.[iI][cC][oO]");
    zenity_says("echo /tmp/n.txt");
    assert_eq!(save(saves).unwrap(), Some("/tmp/n.txt".into()));
    let saved = ran_with();
    assert!(saved.contains(&"--save".into()) && saved.contains(&"--filename=/tmp/n.txt".into()), "{saved:?}");
    zenity_says("printf '/tmp/n\\n/etc/b\\n'");
    assert_eq!(save(SaveOptions::new()).unwrap(), Some("/tmp/n\n/etc/b".into()));
    zenity_says("exit 1");
    assert_eq!(open(OpenOptions::folder()).unwrap(), None);
    assert!(ran_with().contains(&"--directory".into()));
    for fails in ["echo no such option >&2; exit 255", "echo 'Gtk-WARNING **: Failed to open display' >&2; exit 1"] {
        zenity_says(fails);
        let error = open(OpenOptions::file()).unwrap_err().to_string();
        assert!(error.contains("no such option") || error.contains("open display"), "{error}");
    }
    zenity_says("echo 'Gtk-WARNING **: Unknown key gtk-modules' >&2; exit 1");
    assert_eq!(open(OpenOptions::file()).unwrap(), None);
}
