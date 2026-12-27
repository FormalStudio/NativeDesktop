//! The only crate that names GPUI (ARCHITECTURE.md 2, 2.1). Everything else reaches it as
//! `nd_gpui::gpui`, and lays out with the taffy GPUI converts its styles into as `nd_gpui::taffy`.
//! The `fast` feature swaps GPUI for gpui-fast, which pins the same taffy. The pinned snapshot,
//! the fork branch and the patch queue are described in `fork.toml`; `scripts/gpui-fork` applies,
//! vendors, bumps and gates them.

#[cfg(not(feature = "fast"))]
pub use gpui;
#[cfg(feature = "fast")]
pub use gpui_fast as gpui;

#[cfg(feature = "fast")]
pub use gpui_fast_platform as gpui_platform;
#[cfg(all(feature = "platform", not(feature = "fast")))]
pub use gpui_platform;

/// The Linux host, for what only it has: `gpui_linux::surface_role` opens a window whose Wayland
/// surface role is the app's own protocol object.
#[cfg(all(target_os = "linux", feature = "platform", not(feature = "fast")))]
pub use gpui_linux;

pub use taffy;

/// Whether `gpui` is gpui-fast.
pub const FAST: bool = cfg!(feature = "fast");

/// Reads the text of the clipboard, or its picture. The platform's own reader, where that asks for files too.
pub struct PlainClipboard(pub fn() -> Option<gpui::ClipboardItem>);

impl gpui::Global for PlainClipboard {}

/// Reads the clipboard for a paste that takes no files. Its owner is not asked for them: one that never answers
/// that would keep its text from the paste.
pub fn read_plain_clipboard(cx: &gpui::App) -> impl Future<Output = Option<gpui::ClipboardItem>> + 'static + use<> {
    let native = cx.try_global::<PlainClipboard>().map(|PlainClipboard(read)| read());
    let read = native.is_none().then(|| cx.read_from_clipboard_async());
    async move {
        match read {
            Some(read) => read.await.ok().flatten(),
            None => native.flatten(),
        }
    }
}

/// The text of a copy. For files without one, [`gpui::ClipboardItem::text`] makes it of their paths,
/// which on Linux would be a text that no application copied.
pub fn clipboard_text(item: &gpui::ClipboardItem) -> Option<String> {
    if !cfg!(any(target_os = "linux", target_os = "freebsd")) {
        return item.text();
    }
    let texts = item.entries().iter().filter_map(|entry| match entry {
        gpui::ClipboardEntry::String(text) => Some(text.text().as_str()),
        _ => None,
    });
    let text: String = texts.collect();
    (!text.is_empty()).then_some(text)
}

/// The taffy surface `nd-ui`'s layout of retained backends uses. gpui-pre and gpui-fast both pin
/// taffy 0.15; when their versions part again, this is where the difference goes.
pub mod layout {
    use crate::taffy::{self, AvailableSpace, NodeId, Size, TaffyResult, TaffyTree};

    /// Taffy's type for `min_size` and `max_size`.
    pub type MinMax = taffy::LengthPercentageAuto;

    /// `compute_layout_with_measure` with a plain measure signature: known dimensions and
    /// available space in, the leaf's content size out. Taffy's measure function lays the whole
    /// leaf out, so the content size goes through `compute_leaf_layout` for padding, border and
    /// min and max sizes, as GPUI's own layout does.
    pub fn compute_with_measure<C>(
        tree: &mut TaffyTree<C>,
        root: NodeId,
        available: Size<AvailableSpace>,
        mut measure: impl FnMut(Size<Option<f32>>, Size<AvailableSpace>, Option<&mut C>) -> Size<f32>,
    ) -> TaffyResult<()> {
        tree.compute_layout_with_measure(root, available, |input, _, mut context, style| {
            taffy::compute_leaf_layout(
                input,
                style,
                |_, _| 0.0,
                |known, space| measure(known, space, context.as_deref_mut()),
            )
        })
    }
}

/// Backdrop filters: a blur of what an element covers, saturated, tinted and lit at its rim.
/// gpui-fast has none, so there an element paints its fallback instead.
pub mod backdrop {
    use crate::gpui::{Hsla, Pixels, Styled};

    /// Whether this GPUI blurs at all; without it every backdrop is its fallback.
    pub const BLURS: bool = cfg!(not(feature = "fast"));

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Backdrop {
        pub blur: Pixels,
        pub saturation: f32,
        /// Laid over the blur.
        pub tint: Hsla,
        /// The rim's brightest alpha, and how wide it is.
        pub highlight: (f32, Pixels),
        /// Blurs the desktop behind the window instead of the window's own content.
        pub desktop: bool,
        /// Painted where nothing can be blurred: a desktop backdrop without a compositor
        /// that blurs, or an opaque window.
        pub fallback: Hsla,
    }

    #[cfg(not(feature = "fast"))]
    pub fn apply<E: Styled>(element: E, b: Backdrop) -> E {
        let filter = crate::gpui::BackdropFilter::blur(b.blur)
            .saturation(b.saturation)
            .tint(b.tint)
            .highlight(b.highlight.0, b.highlight.1)
            .fallback(b.fallback);
        element.backdrop(if b.desktop { filter.desktop() } else { filter })
    }

    #[cfg(feature = "fast")]
    pub fn apply<E: Styled>(element: E, b: Backdrop) -> E {
        element.bg(b.fallback)
    }
}
