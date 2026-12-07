//! The libtest command line, enough for `cargo test` and nextest's custom harness contract, for
//! test binaries that own UIKit's main thread (`harness = false`). Each binary holds exactly one
//! test, which runs inside `UIApplicationMain` once the app has launched and exits the process
//! with its result.

#[cfg(target_os = "ios")]
pub mod rig;

/// Lists or runs `name`. `run` returns the number of failed checks.
pub fn main(name: &'static str, run: fn() -> u32) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let ignored_only = has("--ignored");
    if has("--list") {
        if !ignored_only && cfg!(target_os = "ios") {
            println!("{name}: test");
        }
        return;
    }
    let exact = has("--exact");
    let mut skip_value = false;
    let filters: Vec<&String> = args
        .iter()
        .filter(|a| {
            if std::mem::take(&mut skip_value) {
                return false;
            }
            // Flags taking a value; the value is not a filter.
            if matches!(a.as_str(), "--format" | "--test-threads" | "--color" | "--skip" | "-Z") {
                skip_value = true;
            }
            !a.starts_with('-')
        })
        .collect();
    let selected =
        filters.is_empty() || filters.iter().any(|f| if exact { *f == name } else { name.contains(f.as_str()) });
    if ignored_only || !selected {
        return;
    }
    #[cfg(target_os = "ios")]
    nd_backend_uikit::launch(move || {
        let failed = run();
        if failed == 0 {
            println!("test {name} ... ok");
            std::process::exit(0);
        }
        println!("test {name} ... FAILED ({failed} check(s))");
        std::process::exit(1);
    });
    #[cfg(not(target_os = "ios"))]
    let _ = run;
}
