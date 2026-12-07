//! iOS and Android: no system services are wired up yet, so every request answers
//! `Unsupported`.

use crate::backend::Backend;

pub struct MobileBackend;

impl Backend for MobileBackend {}
