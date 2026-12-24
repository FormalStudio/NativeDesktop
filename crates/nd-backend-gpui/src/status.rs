//! The drawn status page header on GPUI, in libadwaita's `AdwStatusPage` look: a large dimmed
//! icon, the title in the title-1 style, the description in body text, centred and wrapped to the
//! readable width. `compact` is AdwStatusPage's `.compact`: smaller icon, title-2, tighter margins.
//! The actions under it are ordinary buttons the component lays out.

use nd_adwaita::{Glyph, notice};
use nd_components::StatusPageProps;
use nd_components::forms::TextStyle;
use nd_core::NodeId;
use nd_gpui::gpui::{AnyElement, IntoElement, Refineable, Styled};
use nd_theme::Theme;

use crate::backend::Node;
use crate::forms::FormLook;
use crate::nav::Marks;
use crate::render::Build;

/// The header: icon, title and description, centred in a column no wider than the theme's
/// readable width.
pub fn status_page_view(props: &StatusPageProps, theme: &Theme, marks: &Marks) -> AnyElement {
    let look = FormLook::of(theme);
    let compact = props.compact;
    let (title_size, title_weight, _) = look.type_of(if compact { TextStyle::Title2 } else { TextStyle::Title1 });
    let (body_size, body_weight, _) = look.type_of(TextStyle::Body);
    let page = notice::Status {
        icon: props.icon.map(Glyph::of),
        title: props.title.clone(),
        description: props.description.clone(),
        compact,
    };
    if props.icon.is_some() {
        // Decorative: the title names the state, so the icon only needs to be seen, not read.
        marks.fill("status page icon", theme.text.tertiary, &[]);
    }
    marks.text(&props.title, theme.text.primary, &[], title_size, title_weight);
    if let Some(description) = &props.description {
        marks.text(description, theme.text.primary, &[], body_size, body_weight);
    }
    let mut column = notice::status(theme, page);
    column.style().refine(&props.style);
    column.into_any_element()
}

impl Build<'_> {
    pub(crate) fn status_page(&self, id: NodeId, node: &Node) -> Option<AnyElement> {
        let props = node.props.downcast_ref::<StatusPageProps>()?;
        let marks = Marks::default();
        let element = status_page_view(props, &self.theme(), &marks);
        self.record_marks(id, marks.take());
        Some(element)
    }
}
