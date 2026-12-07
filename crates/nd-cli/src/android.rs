//! `nd run --android`: the app's library built for `aarch64-linux-android` with the NDK's clang,
//! dropped into a generated Gradle project around `NdActivity` (templates in `android/template`),
//! assembled into an APK, installed over adb and launched, with its log on this terminal.
//!
//! The toolchain is the developer's: an Android SDK (`ANDROID_HOME`) with platform 35 and
//! platform-tools, an NDK (`ANDROID_NDK_HOME`, else the newest under the SDK's `ndk/`), Gradle
//! and a JDK 17 on `PATH`. `nd doctor --android` lists what is missing.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};

use crate::project::{Project, copy_dir, fresh_dir, write, xml_escape};
use crate::web::WebProject;

pub const TARGET: &str = "aarch64-linux-android";
const ABI: &str = "arm64-v8a";
/// The template's `minSdk`; the NDK's clang for it links against that API level.
const MIN_SDK: u32 = 26;
/// The template's `compileSdk`, which the SDK needs installed.
const COMPILE_SDK: u32 = 35;
const ACTIVITY: &str = "dev.nd.android.NdActivity";

const ACTIVITY_JAVA: &str = include_str!("android/template/NdActivity.java");
const MANIFEST: &str = include_str!("android/template/AndroidManifest.xml");
const BUILD_GRADLE: &str = include_str!("android/template/build.gradle.kts");
const SETTINGS_GRADLE: &str = include_str!("android/template/settings.gradle.kts");
const THEME: &str = include_str!("android/template/themes.xml");
const THEME_NIGHT: &str = include_str!("android/template/themes-night.xml");

pub fn run(args: &crate::RunArgs) -> Result<ExitCode> {
    let tools = Toolchain::find()?;
    let root = WebProject::load(args.package.as_deref())?.root;
    let project = Project::load(&root)?;
    let library = build(&project, &tools, args.release)?;
    let apk = assemble(&project, &tools, &library, args.release)?;
    println!("nd run: {}", apk.display());
    tools.adb(args.device.as_deref(), &["install", "-r", &apk.to_string_lossy()])?;
    let component = format!("{}/{ACTIVITY}", project.id());
    tools.adb(args.device.as_deref(), &["shell", "am", "start", "-W", "-n", &component])?;
    let pid = tools
        .adb_output(args.device.as_deref(), &["shell", "pidof", "-s", project.id()])
        .map(|pid| pid.trim().to_owned())
        .unwrap_or_default();
    if pid.is_empty() {
        bail!("{} is not running after launch; `adb logcat` says why", project.id());
    }
    // Follows the app's log until it exits or this is interrupted.
    let status = tools.adb_command(args.device.as_deref()).args(["logcat", "-v", "brief", "--pid", &pid]).status()?;
    Ok(if status.success() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// The Android SDK and NDK, and the tools around them.
pub struct Toolchain {
    sdk: PathBuf,
    /// The NDK's `toolchains/llvm/prebuilt/<host>/bin`.
    llvm: PathBuf,
    adb: PathBuf,
    gradle: PathBuf,
}

impl Toolchain {
    pub fn find() -> Result<Self> {
        let problems = problems();
        if !problems.is_empty() {
            bail!("the Android toolchain is incomplete:\n  {}", problems.join("\n  "));
        }
        let sdk = sdk().context("Android SDK")?;
        Ok(Self {
            llvm: ndk(&sdk).map(|ndk| llvm_bin(&ndk)).context("Android NDK")?,
            adb: adb(&sdk).context("adb")?,
            gradle: which("gradle").context("gradle")?,
            sdk,
        })
    }

    fn adb_command(&self, device: Option<&str>) -> Command {
        let mut adb = Command::new(&self.adb);
        if let Some(device) = device {
            adb.args(["-s", device]);
        }
        adb
    }

    fn adb(&self, device: Option<&str>, args: &[&str]) -> Result<()> {
        let status = self.adb_command(device).args(args).status().context("running adb")?;
        if !status.success() {
            bail!("adb {} failed ({status})", args.join(" "));
        }
        Ok(())
    }

    fn adb_output(&self, device: Option<&str>, args: &[&str]) -> Result<String> {
        let output = self.adb_command(device).args(args).output().context("running adb")?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// What `nd run --android` needs and this machine lacks, one line each.
pub fn problems() -> Vec<String> {
    let mut problems = Vec::new();
    match sdk() {
        None => problems.push("Android SDK: set ANDROID_HOME to an SDK".to_owned()),
        Some(sdk) => {
            if !sdk.join("platforms").join(format!("android-{COMPILE_SDK}")).is_dir() {
                problems.push(format!(
                    "Android SDK: platform {COMPILE_SDK} is not installed (sdkmanager \"platforms;android-{COMPILE_SDK}\")"
                ));
            }
            if adb(&sdk).is_none() {
                problems.push("adb: not in the SDK's platform-tools nor on PATH (sdkmanager platform-tools)".into());
            }
            match ndk(&sdk) {
                None => problems.push(
                    "Android NDK: set ANDROID_NDK_HOME, or install one under the SDK (sdkmanager \"ndk;<version>\")"
                        .into(),
                ),
                Some(ndk) if !llvm_bin(&ndk).join(clang()).is_file() => {
                    problems.push(format!("Android NDK: {} has no {} for this host", ndk.display(), clang()))
                }
                Some(_) => {}
            }
        }
    }
    if which("gradle").is_none() {
        problems.push("gradle: not on PATH".into());
    }
    if java().is_none() {
        problems.push("java: no JDK in JAVA_HOME nor on PATH (the Android Gradle plugin needs 17)".into());
    }
    if !rust_target_installed() {
        problems.push(format!("rust: the {TARGET} standard library is not installed (rustup target add {TARGET})"));
    }
    problems
}

fn sdk() -> Option<PathBuf> {
    ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|p| p.is_dir())
}

fn ndk(sdk: &Path) -> Option<PathBuf> {
    if let Some(ndk) = ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|p| p.is_dir())
    {
        return Some(ndk);
    }
    let mut installed: Vec<PathBuf> =
        std::fs::read_dir(sdk.join("ndk")).ok()?.filter_map(|e| Some(e.ok()?.path())).collect();
    installed.sort_by_key(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.split('.').map(|part| part.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>())
            .unwrap_or_default()
    });
    installed.pop()
}

fn llvm_bin(ndk: &Path) -> PathBuf {
    // The NDK ships one x86_64 build per OS; on Apple silicon it runs under Rosetta or is universal.
    let host = if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else if cfg!(windows) {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    ndk.join("toolchains").join("llvm").join("prebuilt").join(host).join("bin")
}

fn clang() -> String {
    format!("{TARGET}{MIN_SDK}-clang{}", if cfg!(windows) { ".cmd" } else { "" })
}

fn clang_cxx() -> String {
    format!("{TARGET}{MIN_SDK}-clang++{}", if cfg!(windows) { ".cmd" } else { "" })
}

fn adb(sdk: &Path) -> Option<PathBuf> {
    let bundled = sdk.join("platform-tools").join(if cfg!(windows) { "adb.exe" } else { "adb" });
    if bundled.is_file() { Some(bundled) } else { which("adb") }
}

fn java() -> Option<PathBuf> {
    let home = std::env::var_os("JAVA_HOME").map(|home| PathBuf::from(home).join("bin").join("java"));
    home.filter(|java| java.is_file()).or_else(|| which("java"))
}

fn which(name: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(&name)).find(|p| p.is_file())
}

fn rust_target_installed() -> bool {
    let Ok(output) = Command::new("rustc").args(["--print", "sysroot"]).output() else { return false };
    let sysroot = String::from_utf8_lossy(&output.stdout);
    Path::new(sysroot.trim()).join("lib").join("rustlib").join(TARGET).is_dir()
}

/// `lib<package>.so`, built with the NDK's clang as linker and C compiler.
fn build(project: &Project, tools: &Toolchain, release: bool) -> Result<PathBuf> {
    let env_target = TARGET.replace('-', "_");
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo.args(["build", "--lib", "--target", TARGET]).current_dir(&project.root);
    if release {
        cargo.arg("--release");
    }
    let clang = tools.llvm.join(clang());
    cargo
        .env(format!("CARGO_TARGET_{}_LINKER", env_target.to_uppercase()), &clang)
        .env(format!("CC_{env_target}"), &clang)
        .env(format!("CXX_{env_target}"), tools.llvm.join(clang_cxx()))
        .env(format!("AR_{env_target}"), tools.llvm.join(if cfg!(windows) { "llvm-ar.exe" } else { "llvm-ar" }));
    let status = cargo.status().context("running cargo build")?;
    if !status.success() {
        bail!("cargo build --target {TARGET} failed ({status})");
    }
    let library = project
        .target_dir
        .join(TARGET)
        .join(if release { "release" } else { "debug" })
        .join(format!("lib{}.so", lib_name(project)));
    if !library.is_file() {
        bail!(
            "cargo build produced no {}; the app's [lib] needs crate-type = [\"lib\", \"cdylib\"] and an \
             `nd::android_main!`",
            library.display()
        );
    }
    Ok(library)
}

fn lib_name(project: &Project) -> String {
    project.name.replace('-', "_")
}

/// `major.minor.patch` as Android's increasing integer version.
fn version_code(version: &str) -> u64 {
    let mut parts = version.split(['.', '-', '+']).map(|part| part.parse::<u64>().unwrap_or(0));
    let (major, minor, patch) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    (major * 1_000_000 + minor * 1_000 + patch).max(1)
}

/// The Gradle project at `target/nd/android/<package>/`, kept between runs for Gradle's caches,
/// and the APK it assembles.
fn assemble(project: &Project, tools: &Toolchain, library: &Path, release: bool) -> Result<PathBuf> {
    let dir = project.nd_dir().join("android").join(&project.name);
    let main = dir.join("src").join("main");
    write(&dir.join("settings.gradle.kts"), SETTINGS_GRADLE)?;
    write(
        &dir.join("build.gradle.kts"),
        BUILD_GRADLE
            .replace("{{id}}", project.id())
            .replace("{{version}}", &project.version)
            .replace("{{version_code}}", &version_code(&project.version).to_string()),
    )?;
    write(&dir.join("gradle.properties"), "org.gradle.jvmargs=-Xmx2g\n")?;
    // Gradle reads this as a properties file, where a backslash escapes.
    write(&dir.join("local.properties"), format!("sdk.dir={}\n", tools.sdk.display().to_string().replace('\\', "/")))?;
    write(
        &main.join("AndroidManifest.xml"),
        MANIFEST.replace("{{label}}", &xml_escape(project.display_name())).replace("{{lib}}", &lib_name(project)),
    )?;
    write(&main.join("java/dev/nd/android/NdActivity.java"), ACTIVITY_JAVA)?;
    write(&main.join("res/values/themes.xml"), THEME)?;
    write(&main.join("res/values-night/themes.xml"), THEME_NIGHT)?;
    let libs = main.join("jniLibs");
    fresh_dir(&libs.join(ABI))?;
    let file_name = library.file_name().context("library file name")?;
    std::fs::copy(library, libs.join(ABI).join(file_name)).with_context(|| format!("copying {}", library.display()))?;
    let assets = main.join("assets");
    fresh_dir(&assets)?;
    if project.root.join("assets").is_dir() {
        copy_dir(&project.root.join("assets"), &assets)?;
    }

    let variant = if release { "release" } else { "debug" };
    let task = if release { "assembleRelease" } else { "assembleDebug" };
    let status = Command::new(&tools.gradle)
        .args(["--project-dir"])
        .arg(&dir)
        .args([task, "--console=plain"])
        .status()
        .context("running gradle")?;
    if !status.success() {
        bail!("gradle {task} failed ({status})");
    }
    let apk = dir.join("build/outputs/apk").join(variant).join(format!("app-{variant}.apk"));
    if !apk.is_file() {
        bail!("gradle {task} produced no {}", apk.display());
    }
    Ok(apk)
}

#[cfg(test)]
mod tests {
    use super::version_code;

    #[test]
    fn version_codes_increase_with_the_version() {
        assert_eq!(version_code("0.6.1"), 6_001);
        assert!(version_code("1.0.0") > version_code("0.99.99"));
        assert_eq!(version_code("0.0.0"), 1);
    }
}
