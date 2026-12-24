use std::sync::{Arc, Mutex};

use crate::{Limits, Message, Serve, answer, services};

/// A service, run where it is asked.
#[derive(Clone)]
pub struct Helper(Arc<Mutex<Serve>>);

impl Helper {
    pub fn start(service: &str, _: Limits) -> Result<Self, String> {
        let service = services().get(service).copied().ok_or_else(|| format!("no service {service}"))?;
        Ok(Self(Arc::new(Mutex::new(service()))))
    }

    pub fn ask(&self, question: Message) -> Result<Message, String> {
        answer(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()), question)
    }

    pub fn ask_while(&self, question: Message, _: impl Fn() -> bool) -> Option<Result<Message, String>> {
        Some(self.ask(question))
    }

    pub fn is_limited(&self) -> bool {
        false
    }

    pub fn stop(&self) {}

    pub fn is_stopped(&self) -> bool {
        false
    }

    pub fn is_alive(&self) -> bool {
        true
    }

    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    #[doc(hidden)]
    pub fn pid(&self) -> Option<u32> {
        None
    }
}
