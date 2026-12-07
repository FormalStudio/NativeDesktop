//! No second process to catch a crash in. On the web a wasm trap ends the tab's app and the
//! browser console keeps the panic message; iOS and Android do not let an app start a helper,
//! and the OS keeps its own crash report.

use std::path::Path;

pub(crate) struct CrashClient;

impl CrashClient {
    pub fn dump_into(&self, _dir: &Path) -> bool {
        false
    }
}
