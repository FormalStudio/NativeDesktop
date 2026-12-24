//! What a control shows of the pointer.

use nd_gpui::gpui::{Refineable, SharedString, StatefulInteractiveElement, StyleRefinement, Styled};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Rest,
    Hovered,
    Pressed,
}

/// Where a part's hover and press come from.
#[derive(Clone, Debug)]
pub enum Pointer {
    /// The element that carries this `.group()`: a checkbox's row, a slider.
    Over(SharedString),
    /// The element itself.
    Own,
    /// A state the caller keeps. A disabled control stays at [`State::Rest`].
    At(State),
}

impl Pointer {
    pub const REST: Pointer = Pointer::At(State::Rest);

    pub fn over(group: impl Into<SharedString>) -> Self {
        Pointer::Over(group.into())
    }

    /// `element` with `hover` over its style under the pointer and `press` over both while held.
    pub fn style<E: StatefulInteractiveElement + Styled>(
        &self,
        mut element: E,
        hover: impl FnOnce(StyleRefinement) -> StyleRefinement,
        press: impl FnOnce(StyleRefinement) -> StyleRefinement,
    ) -> E {
        match self {
            Pointer::Over(group) => element.group_hover(group.clone(), hover).group_active(group.clone(), press),
            Pointer::Own => element.hover(hover).active(press),
            Pointer::At(state) => {
                if *state != State::Rest {
                    element.style().refine(&hover(StyleRefinement::default()));
                }
                if *state == State::Pressed {
                    element.style().refine(&press(StyleRefinement::default()));
                }
                element
            }
        }
    }
}
