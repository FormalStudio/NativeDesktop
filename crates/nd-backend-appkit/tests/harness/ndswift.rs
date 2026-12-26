//! `NDSwift` for a test binary, which no app's build script links it into.

use std::ffi::{CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::process::Command;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

/// Builds `NDSwift` into a dylib under the target dir (again only when a source is newer)
/// and loads it, so the backend finds its `@_cdecl` functions the way it does in an app.
pub fn load() -> Result<(), String> {
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("swift/NDSwift/Sources/NDSwift");
    let sources: Vec<PathBuf> = std::fs::read_dir(&package)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "swift"))
        .collect();
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("libNDSwiftTest.dylib");
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let stale = match modified(&out) {
        Some(built) => sources.iter().any(|s| modified(s).is_some_and(|m| m > built)),
        None => true,
    };
    if stale {
        let system = |program: &str| {
            let mut c = Command::new(program);
            c.env_remove("SDKROOT").env_remove("DEVELOPER_DIR").env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
            c
        };
        let sdk = system("/usr/bin/xcrun").args(["--sdk", "macosx", "--show-sdk-path"]).output();
        let sdk = String::from_utf8_lossy(&sdk.map_err(|e| e.to_string())?.stdout).trim().to_owned();
        let status = system("/usr/bin/swiftc")
            .args(["-emit-library", "-module-name", "NDSwift", "-target", "arm64-apple-macos14", "-sdk", &sdk])
            .args(&sources)
            .arg("-o")
            .arg(&out)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("swiftc failed ({status})"));
        }
    }
    let path = CString::new(out.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
    // RTLD_NOW | RTLD_GLOBAL from <dlfcn.h>.
    let handle = unsafe { dlopen(path.as_ptr(), 0x2 | 0x8) };
    if handle.is_null() {
        let err = unsafe { std::ffi::CStr::from_ptr(dlerror()) };
        return Err(err.to_string_lossy().into_owned());
    }
    Ok(())
}
