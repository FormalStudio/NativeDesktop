//! Work on files nobody vouches for, in a process of its own: a PDF, a font, a camera's raw file
//! or a picture only a system library reads. The helper is the app's own executable started with
//! [`ARG`], as the crash handler is. It has a memory limit from the system, each question to it
//! has a deadline, and one that crashes, runs out of either or is no longer wanted is killed with
//! everything it started. The app hears an error and nothing else.
//!
//! A service is registered by name ([`register`]) before [`enter`], which `nd::Application::run`
//! calls first: in a helper it serves until its input ends and exits, in the app it notes that
//! this executable can be started as one.
//!
//! An executable that never calls [`enter`] (a test, a tool) runs its services on a thread, with
//! the deadline and without the memory limit; a thread past its deadline is let go of and runs
//! on until its work ends. A page on the web has neither processes nor threads: the service runs
//! where it is asked, and only the service's own bounds hold.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(not(target_arch = "wasm32"))]
mod link;
#[cfg(not(target_arch = "wasm32"))]
mod process;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(not(target_arch = "wasm32"))]
pub use link::Helper;
#[doc(hidden)]
#[cfg(not(target_arch = "wasm32"))]
pub use process::set_program;
#[cfg(target_arch = "wasm32")]
pub use web::Helper;

/// The first argument of a helper: `<exe> --nd-helper <service> <memory limit in bytes>`.
pub const ARG: &str = "--nd-helper";

const LARGEST_HEAD: u64 = 16 << 20;
const LARGEST_BODY: u64 = 2 << 30;

/// A question to a service or its answer: a small serialized head and raw bytes after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    head: Vec<u8>,
    pub body: Vec<u8>,
}

impl Message {
    pub fn new(head: &impl Serialize, body: Vec<u8>) -> Self {
        Self { head: serde_json::to_vec(head).unwrap_or_default(), body }
    }

    pub fn head<T: DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_slice(&self.head).map_err(|e| format!("the helper's message: {e}"))
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    fn write(&self, failed: bool, to: &mut impl Write) -> io::Result<()> {
        to.write_all(&[u8::from(failed)])?;
        to.write_all(&(self.head.len() as u64).to_le_bytes())?;
        to.write_all(&(self.body.len() as u64).to_le_bytes())?;
        to.write_all(&self.head)?;
        to.write_all(&self.body)?;
        to.flush()
    }

    /// The next message, and whether it says that the service failed. `None` at the end.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    fn read(from: &mut impl Read) -> io::Result<Option<(bool, Self)>> {
        let mut failed = [0];
        if from.read(&mut failed)? == 0 {
            return Ok(None);
        }
        let mut length = || -> io::Result<u64> {
            let mut bytes = [0; 8];
            from.read_exact(&mut bytes)?;
            Ok(u64::from_le_bytes(bytes))
        };
        let (head, body) = (length()?, length()?);
        if head > LARGEST_HEAD || body > LARGEST_BODY {
            return Err(io::Error::other("a message past every bound"));
        }
        // Grown as it comes: the lengths are the other side's word.
        let mut take = |n: u64| -> io::Result<Vec<u8>> {
            let mut out = Vec::new();
            if from.by_ref().take(n).read_to_end(&mut out)? as u64 != n {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            Ok(out)
        };
        Ok(Some((failed[0] != 0, Self { head: take(head)?, body: take(body)? })))
    }
}

/// Answers one question after another for as long as its helper lives, with what it keeps
/// between them.
pub type Serve = Box<dyn FnMut(Message) -> Result<Message, String> + Send>;
/// Makes the [`Serve`] of a new helper.
pub type Service = fn() -> Serve;

static SERVICES: Mutex<BTreeMap<&'static str, Service>> = Mutex::new(BTreeMap::new());

fn services() -> MutexGuard<'static, BTreeMap<&'static str, Service>> {
    SERVICES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Names a service [`Helper::start`] can start. Before [`enter`].
pub fn register(name: &'static str, service: Service) {
    services().insert(name, service);
}

/// Serves and exits in a process started as a helper; elsewhere notes that this executable can
/// be started as one. Before anything else in the app's process.
pub fn enter() {
    #[cfg(not(target_arch = "wasm32"))]
    process::enter();
}

/// What one helper may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Bytes of memory, the ones of a process it starts counted on their own.
    pub memory: u64,
    /// How long it may take over one question, its start included.
    pub deadline: Duration,
}

fn answer(serve: &mut Serve, question: Message) -> Result<Message, String> {
    catch_unwind(AssertUnwindSafe(|| serve(question))).unwrap_or_else(|_| Err("the reader failed on this file".into()))
}
