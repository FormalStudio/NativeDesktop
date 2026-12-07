//! `nd run --ios`: the app built for the iOS Simulator, wrapped in a `.app`, installed on a
//! simulator and launched there with its output on this terminal. The UIKit backend, and GPUI's
//! iOS platform under `--gpui`, each start `UIApplicationMain` with an app delegate of their own,
//! so the bundle holds only the binary, the Info.plist and the app's `assets/`, and one bundle
//! serves both.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};

use crate::package::mac::{PLIST_HEAD, key, string, strings};
use crate::project::{Project, fresh_dir, write};
use crate::web::WebProject;

pub const SIM_TARGET: &str = "aarch64-apple-ios-sim";
/// The oldest iOS GPUI's iOS platform supports.
const MINIMUM_IOS: &str = "15.0";

pub fn run(args: &crate::RunArgs) -> Result<ExitCode> {
    let root = WebProject::load(args.package.as_deref())?.root;
    let project = Project::load(&root)?;
    let exe = build(&project, args.release, args.gpui)?;
    let app = bundle(&project, &exe)?;
    let device = device(args.device.as_deref())?;
    println!("nd run: {} on {} ({})", app.display(), device.name, device.udid);
    if device.state != "Booted" {
        simctl(&["boot", &device.udid])?;
    }
    let status = Command::new("/usr/bin/open").args(["-g", "-a", "Simulator"]).status();
    if !status.is_ok_and(|s| s.success()) {
        eprintln!("nd run: could not open Simulator.app; the app still runs on {}", device.udid);
    }
    simctl(&["install", &device.udid, &app.to_string_lossy()])?;
    // Waits for the app to exit, printing what it writes to stdout and stderr. simctl hands the
    // app every `SIMCTL_CHILD_` variable without the prefix.
    let mut launch = Command::new("/usr/bin/xcrun");
    if args.gpui {
        launch.env("SIMCTL_CHILD_ND_BACKEND", "gpui");
    }
    let status = launch
        .args(["simctl", "launch", "--console-pty", "--terminate-running-process", &device.udid, project.id()])
        .status()
        .context("running simctl launch")?;
    Ok(if status.success() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

fn build(project: &Project, release: bool, gpui: bool) -> Result<PathBuf> {
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo.args(["build", "--bin", &project.bin, "--target", SIM_TARGET]).current_dir(&project.root);
    if release {
        cargo.arg("--release");
    }
    if gpui {
        cargo.args(["--features", "nd/gpui"]);
    }
    cargo.env("IPHONEOS_DEPLOYMENT_TARGET", MINIMUM_IOS);
    let status = cargo.status().context("running cargo build")?;
    if !status.success() {
        bail!("cargo build --target {SIM_TARGET} failed ({status})");
    }
    let exe = project.target_dir.join(SIM_TARGET).join(if release { "release" } else { "debug" }).join(&project.bin);
    if !exe.is_file() {
        bail!("cargo build produced no {}", exe.display());
    }
    Ok(exe)
}

/// `target/nd/ios/<package>/<bin>.app`, ad-hoc signed, which is all the simulator asks.
fn bundle(project: &Project, exe: &Path) -> Result<PathBuf> {
    let app = project.nd_dir().join("ios").join(&project.name).join(format!("{}.app", project.bin));
    fresh_dir(&app)?;
    std::fs::copy(exe, app.join(&project.bin)).with_context(|| format!("copying {}", exe.display()))?;
    write(&app.join("Info.plist"), info_plist(project))?;
    let assets = project.root.join("assets");
    if assets.is_dir() {
        crate::project::copy_dir(&assets, &app.join("assets"))?;
    }
    let status = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(&app)
        .status()
        .context("running codesign")?;
    if !status.success() {
        bail!("codesign failed ({status})");
    }
    Ok(app)
}

pub fn info_plist(project: &Project) -> String {
    let mut out = String::from(PLIST_HEAD);
    string(&mut out, 4, "CFBundleDevelopmentRegion", "en");
    string(&mut out, 4, "CFBundleExecutable", &project.bin);
    string(&mut out, 4, "CFBundleIdentifier", project.id());
    string(&mut out, 4, "CFBundleInfoDictionaryVersion", "6.0");
    string(&mut out, 4, "CFBundleName", project.display_name());
    string(&mut out, 4, "CFBundleDisplayName", project.display_name());
    string(&mut out, 4, "CFBundlePackageType", "APPL");
    string(&mut out, 4, "CFBundleShortVersionString", &project.version);
    string(&mut out, 4, "CFBundleVersion", &project.version);
    string(&mut out, 4, "MinimumOSVersion", MINIMUM_IOS);
    strings(&mut out, 4, "CFBundleSupportedPlatforms", &["iPhoneSimulator".into()]);
    key(&mut out, 4, "UIDeviceFamily");
    out.push_str("    <array>\n        <integer>1</integer>\n        <integer>2</integer>\n    </array>\n");
    // One scene and no configurations: each backend's app delegate names its scene delegate
    // when UIKit asks (`application:configurationForConnectingSceneSession:options:`), so the
    // plist names neither backend's class and needs no storyboard.
    key(&mut out, 4, "UIApplicationSceneManifest");
    out.push_str("    <dict>\n");
    key(&mut out, 8, "UIApplicationSupportsMultipleScenes");
    out.push_str("        <false/>\n");
    out.push_str("    </dict>\n");
    // Without a launch screen UIKit runs the app letterboxed at a legacy screen size.
    key(&mut out, 4, "UILaunchScreen");
    out.push_str("    <dict/>\n");
    key(&mut out, 4, "UIRequiresFullScreen");
    out.push_str("    <true/>\n");
    strings(
        &mut out,
        4,
        "UISupportedInterfaceOrientations",
        &[
            "UIInterfaceOrientationPortrait".into(),
            "UIInterfaceOrientationLandscapeLeft".into(),
            "UIInterfaceOrientationLandscapeRight".into(),
        ],
    );
    out.push_str("</dict>\n</plist>\n");
    out
}

struct Device {
    udid: String,
    name: String,
    state: String,
}

/// The simulator `wanted` names (a UDID or a device name), else the booted one, else the first
/// available iPhone on the newest runtime.
fn device(wanted: Option<&str>) -> Result<Device> {
    let output = Command::new("/usr/bin/xcrun")
        .args(["simctl", "list", "devices", "available", "--json"])
        .output()
        .context("running simctl list")?;
    if !output.status.success() {
        bail!("simctl list: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let list: serde_json::Value = serde_json::from_slice(&output.stdout).context("simctl list output")?;
    let mut runtimes: Vec<(&String, &serde_json::Value)> =
        list["devices"].as_object().context("simctl list devices")?.iter().filter(|(r, _)| r.contains("iOS")).collect();
    runtimes.sort_by(|a, b| b.0.cmp(a.0));
    let devices: Vec<Device> = runtimes
        .into_iter()
        .flat_map(|(_, ds)| ds.as_array().into_iter().flatten())
        .filter_map(|d| {
            Some(Device {
                udid: d["udid"].as_str()?.to_owned(),
                name: d["name"].as_str()?.to_owned(),
                state: d["state"].as_str()?.to_owned(),
            })
        })
        .collect();
    let found = match wanted {
        Some(w) => devices.into_iter().find(|d| d.udid == w || d.name == w),
        None => {
            let booted = devices.iter().position(|d| d.state == "Booted");
            let iphone = devices.iter().position(|d| d.name.starts_with("iPhone"));
            booted.or(iphone).map(|i| devices.into_iter().nth(i).expect("index from the list"))
        }
    };
    found.with_context(|| match wanted {
        Some(w) => format!("no available iOS simulator named `{w}` (xcrun simctl list devices)"),
        None => "no iOS simulator available; create one in Xcode".into(),
    })
}

fn simctl(args: &[&str]) -> Result<()> {
    let status = Command::new("/usr/bin/xcrun").arg("simctl").args(args).status().context("running simctl")?;
    if !status.success() {
        bail!("simctl {} failed ({status})", args[0]);
    }
    Ok(())
}
