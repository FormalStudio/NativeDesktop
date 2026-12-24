//! The helper of this crate's tests: services that misbehave in the ways a file can make one.

use std::time::Duration;

use nd_helper::{Message, Serve};

fn main() {
    nd_helper::register("echo", || {
        let mut asked = 0u32;
        Box::new(move |m: Message| {
            asked += 1;
            println!("a library that prints");
            Ok(Message::new(&asked, m.body))
        })
    });
    nd_helper::register("sleep", || never(|| std::thread::sleep(Duration::from_secs(600))));
    nd_helper::register("abort", || never(|| std::process::abort()));
    nd_helper::register("panic", || never(|| panic!("a bad file")));
    nd_helper::register("eat", || {
        never(|| {
            let mut kept = Vec::new();
            loop {
                kept.push(vec![1u8; 16 << 20]);
            }
        })
    });
    // Says who it started, then waits for good.
    nd_helper::register("parent", || {
        let mut child = None;
        Box::new(move |_| match &child {
            None => {
                let started = std::process::Command::new("sleep").arg("600").spawn().map_err(|e| e.to_string())?;
                let id = started.id();
                child = Some(started);
                Ok(Message::new(&id, Vec::new()))
            }
            Some(_) => loop {
                std::thread::sleep(Duration::from_secs(600));
            },
        })
    });
    nd_helper::enter();
}

fn never(work: fn()) -> Serve {
    Box::new(move |_| {
        work();
        Ok(Message::default())
    })
}
