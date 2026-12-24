//! Windows whose Wayland surface role comes from the application.

use std::{any::Any, fmt, rc::Rc};

use crate::SharedString;

/// A surface role GPUI has no protocol for, carried by [`WindowKind::SurfaceRole`]. The Wayland
/// platform makes these from a constructor for the role's protocol object, see
/// `gpui_linux::surface_role`.
///
/// [`WindowKind::SurfaceRole`]: crate::WindowKind::SurfaceRole
#[derive(Clone)]
pub struct SurfaceRole {
    name: SharedString,
    constructor: Rc<dyn Any>,
}

impl SurfaceRole {
    /// `constructor` is the platform's own type, which GPUI passes through.
    #[doc(hidden)]
    pub fn new(name: impl Into<SharedString>, constructor: Rc<dyn Any>) -> Self {
        Self {
            name: name.into(),
            constructor,
        }
    }

    /// What the application calls the role, for logs and errors.
    pub fn name(&self) -> &SharedString {
        &self.name
    }

    #[doc(hidden)]
    pub fn constructor(&self) -> &dyn Any {
        &*self.constructor
    }
}

impl fmt::Debug for SurfaceRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SurfaceRole").field(&self.name).finish()
    }
}

impl PartialEq for SurfaceRole {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.constructor, &other.constructor)
    }
}

impl Eq for SurfaceRole {}
