//! The screen, as far as the NDK describes it: the size of the activity's native window and the
//! density of its configuration. The NDK names no displays, so there is one with a fixed id.

use std::time::Duration;

use gpui::{Bounds, DevicePixels, DisplayId, Pixels, PlatformDisplay, Size, point, px, size};

/// Android's baseline density: one density-independent pixel per device pixel at 160 dpi.
const BASELINE_DPI: f32 = 160.;

#[derive(Clone, Copy, Debug)]
pub(crate) struct AndroidDisplay {
    pub(crate) size: Size<DevicePixels>,
    pub(crate) scale_factor: f32,
}

impl AndroidDisplay {
    pub(crate) fn new(size: Size<DevicePixels>, density_dpi: Option<u32>) -> Self {
        let scale_factor = density_dpi.filter(|dpi| *dpi > 0).map_or(1., |dpi| dpi as f32 / BASELINE_DPI);
        Self { size, scale_factor }
    }

    pub(crate) fn logical_size(&self) -> Size<Pixels> {
        size(px(self.size.width.0 as f32 / self.scale_factor), px(self.size.height.0 as f32 / self.scale_factor))
    }
}

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        DisplayId::new(0)
    }

    fn uuid(&self) -> anyhow::Result<uuid::Uuid> {
        Ok(uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, b"android-display-0"))
    }

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds { origin: point(px(0.), px(0.)), size: self.logical_size() }
    }

    fn refresh_interval(&self) -> Option<Duration> {
        None
    }
}
