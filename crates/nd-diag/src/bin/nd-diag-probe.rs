//! An app that does nothing but keep a crash helper, for the tests: `nd-diag-probe <data dir>`.
//! It does what each line of its input says and ends with it.

use std::io::BufRead;
use std::time::Duration;

fn main() {
    // An app may print before it gets to its diagnostics, and does so in its helper as well.
    println!("starting");
    let mut config = nd_diag::Config::new("probe", "1.2.3", "test");
    config.data_dir = std::env::args_os().nth(1).expect("a data dir").into();
    let diag = nd_diag::init(config).expect("diagnostics");
    // The helper starts in the background. Once a report comes with a minidump it is there.
    while !diag.report_issue("is it up").expect("a report").join("minidump.dmp").exists() {
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("ready");
    for line in std::io::stdin().lock().lines() {
        match line.expect("a line").as_str() {
            // SAFETY: it is not, which is the point.
            "crash" => unsafe { std::ptr::null_mut::<u32>().write_volatile(1) },
            // A copy of this process that runs no other program keeps every descriptor open.
            #[cfg(unix)]
            "fork" => match unsafe { libc::fork() } {
                0 => loop {
                    unsafe { libc::pause() };
                },
                copy => println!("{copy}"),
            },
            other => panic!("{other}?"),
        }
    }
}
