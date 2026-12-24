//! A key belongs to what was on top when it went down. Return, Space and Escape answer a menu, an
//! emoji picker, a palette or a dialog only with a press that starts while it is open, and one that
//! closed it reaches nothing under it until it is let go.

use nd_core::WindowId;

use crate::backend::GpuiBackend;

impl GpuiBackend {
    /// Whether `key`, just pressed or repeating while it is `held`, goes no further.
    pub(crate) fn holds_key(&self, window: WindowId, key: &str, held: bool) -> bool {
        let answers = self.answers(window, key);
        if answers {
            self.take_key(key);
        }
        let mut taken = self.taken_key.borrow_mut();
        if !held && !answers {
            // Another key, or a modifier tapped meanwhile, does not let go of the one taken.
            taken.take_if(|taken| taken == key);
        }
        held && taken.as_deref() == Some(key)
    }

    /// `key` answered a surface that takes its keys itself, or repeated into it.
    pub(crate) fn take_key(&self, key: &str) {
        *self.taken_key.borrow_mut() = Some(key.to_owned());
    }

    /// Whether what is on top in `window` takes `key` as an answer, not as text.
    fn answers(&self, window: WindowId, key: &str) -> bool {
        if !matches!(key, "enter" | "escape" | "space") {
            return false;
        }
        if let Some(menu) = self.state.borrow().menus.get(&window) {
            return key != "space" || !menu.typing();
        }
        if let Some(answers) = self.picker_answers(window, key) {
            return answers;
        }
        self.dialog_covers(window) || (key != "space" && self.palette_covers(window))
    }
}
