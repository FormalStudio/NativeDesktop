//! The executable that reads an app's files is the app's own, so `Application::new` has to take over
//! before the app starts anything there.

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            println!("nothing_of_the_app_runs_in_a_helper: test");
        }
        return;
    }
    let _app = nd::Application::new(nd::manifest!());
    if nd_helper::is_helper() {
        // What an app does between the two calls, gone wrong in the sandbox.
        std::process::abort();
    }
    nd::components::media::serve_pictures();
    nd_helper::set_program(std::env::current_exe().expect("this executable"));
    let helper = nd_helper::Helper::start("picture", 1 << 30);
    assert!(helper.as_ref().is_ok_and(|h| h.is_limited()), "{:?}", helper.err());
}

#[cfg(target_arch = "wasm32")]
fn main() {}
