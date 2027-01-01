use std::time::Duration;

use nd_ui::{gesture::Axis, prelude::*};

use super::{ShelfHandle, shelf};
use crate::{ButtonExt, Icon, icon_button};

/// The shelf's equally spaced stops. The final group aligns to the trailing edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pages {
    pub count: usize,
    pub fraction: f32,
    pub looping: bool,
    pub interval: Option<Duration>,
}

impl Pages {
    pub fn last(self) -> usize {
        self.count.saturating_sub(1)
    }

    pub fn step(self, current: usize, direction: i32) -> usize {
        let current = current.min(self.last());
        if self.looping && self.count > 0 {
            (current as i64 + i64::from(direction)).rem_euclid(self.count as i64) as usize
        } else {
            current.saturating_add_signed(direction as isize).min(self.last())
        }
    }

    /// Speed can carry a short flick past halfway, but never skip a full extra picture.
    pub fn release(self, offset: f32, velocity: f32, width: f32, max: f32) -> usize {
        let half = width * self.fraction * 0.5;
        self.nearest(offset + (velocity * 0.12).clamp(-half, half), width, max)
    }

    pub fn nearest(self, offset: f32, width: f32, max: f32) -> usize {
        let pitch = (width * self.fraction).max(1.);
        let before = self.last().saturating_sub(1);
        if offset > (before as f32 * pitch + max) / 2. {
            self.last()
        } else {
            ((offset / pitch).round() as usize).min(before)
        }
    }
}

/// A shelf with fixed page slots. The height is for the slides alone, excluding the dots.
pub struct Carousel {
    id: SharedString,
    handle: ShelfHandle,
    label: SharedString,
    height: f32,
    visible: usize,
    peek: f32,
    bleed: f32,
    looping: bool,
    interval: Option<Duration>,
    slides: Vec<AnyElement>,
}

pub fn carousel(id: impl Into<SharedString>, handle: &ShelfHandle) -> Carousel {
    Carousel {
        id: id.into(),
        handle: handle.clone(),
        label: "Carousel".into(),
        height: 240.,
        visible: 1,
        peek: 0.,
        bleed: 0.,
        looping: false,
        interval: None,
        slides: Vec::new(),
    }
}

impl Carousel {
    pub fn label(mut self, name: impl Into<SharedString>) -> Self {
        self.label = name.into();
        self
    }

    pub fn height(mut self, points: f32) -> Self {
        self.height = points.max(1.);
        self
    }

    pub fn per_view(mut self, count: usize) -> Self {
        self.visible = count.max(1);
        self
    }

    /// Fraction of the viewport reserved for neighbouring slides.
    pub fn peek(mut self, fraction: f32) -> Self {
        self.peek = fraction.clamp(0., 0.5);
        self
    }

    /// Extend the track into the page margins while keeping the first and last stops inset.
    pub fn bleed(mut self, points: f32) -> Self {
        self.bleed = points.max(0.);
        self
    }

    pub fn looping(mut self, looping: bool) -> Self {
        self.looping = looping;
        self
    }

    pub fn auto_advance(mut self, interval: Duration) -> Self {
        self.interval = Some(interval.max(Duration::from_secs(5)));
        self
    }

    fn build(self, app: &App) -> AnyElement {
        let mount = self.handle.mount();
        let visible = self.visible.min(self.slides.len()).max(1);
        let count = self.slides.len().saturating_sub(visible - 1);
        // At half a viewport the last two stops coincide for a single visible slide.
        let peek = if count > 1 { self.peek.min(0.45 / visible as f32) } else { 0. };
        if count <= 1 {
            self.handle.set_over_dots(false);
        }
        let pages = Pages {
            count,
            fraction: (1. - peek) / visible as f32,
            looping: count > 1 && self.looping,
            interval: self.interval.filter(|_| count > 1 && !app.reduce_motion() && !self.handle.paused()),
        };
        let handle = self.handle;
        let current = handle.current_page().min(pages.last());
        let name = |index: usize| format!("{}, page {} of {count}", self.label, index + 1);
        let view = app.rendering_view();
        let refresh = move |window: &Window, app: &mut App| {
            if let Some(view) = view {
                app.notify(view);
            } else {
                app.refresh_window(window.id());
            }
        };
        let track = shelf(self.id.clone(), &handle)
            .when(self.bleed > 0., |track| track.bleed(self.bleed))
            .pages(pages)
            .label(if count > 0 { name(current) } else { self.label.to_string() })
            .tab_stop(count > 1)
            .when(count > 1, |track| track.takes_return())
            .h(px(self.height))
            .flex_none()
            .on_scroll(move |_, window, app| refresh(window, app))
            .children(self.slides.into_iter().enumerate().map(|(index, slide)| {
                let handle = handle.clone();
                div()
                    .flex_none()
                    .w(relative(pages.fraction))
                    .h(px(self.height))
                    .overflow_hidden()
                    .on_focus_within(move |focused, window, app| {
                        let first = handle.destination_page().min(pages.last());
                        if focused && !(first..first + visible).contains(&index) {
                            handle.scroll_to_item(index.min(pages.last()));
                            refresh(window, app);
                        }
                    })
                    .child(slide)
            }));
        let focus = handle.clone();
        let mut group = v_flex()
            .w_full()
            .min_w_0()
            .flex_none()
            .on_focus_within(move |focused, window, app| {
                // The handle can outlive the group without a final focus or hover event.
                let _ = &mount;
                focus.set_focused(focused);
                refresh(window, app);
            })
            .child(track);
        if count > 1 {
            let dots = h_flex().w_full().justify_center().items_center().flex_wrap().children((0..count).map(|i| {
                let handle = handle.clone();
                let id = self.id.clone();
                icon_button(format!("{id}-page-{i}"), Icon::Circle)
                    .focusable()
                    .size(px(26.))
                    .text_size(px(if i == current { 12. } else { 9. }))
                    .rounded_full()
                    .tooltip(name(i))
                    .checked(i == current)
                    .opacity(if i == current { 1. } else { 0.48 })
                    .on_click(move |_: &ClickEvent, window, app| {
                        handle.scroll_to_item(i);
                        if !app.focus_visible(window.id()) {
                            window.focus_id(app, &id);
                        }
                        refresh(window, app);
                    })
            }));
            let over = handle.clone();
            let dots = dots.on_hover(move |hovered, window, app| {
                over.set_over_dots(*hovered);
                refresh(window, app);
            });
            group = group.child(dots).on_drag_axis(Axis::Horizontal, move |event, window, app| {
                handle.drag(pages, event);
                refresh(window, app);
            });
        }
        group.into_any_element()
    }
}

impl FluentBuilder for Carousel {}

impl ParentElement for Carousel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.slides.extend(elements);
    }
}

impl IntoElement for Carousel {
    fn into_any_element(self) -> AnyElement {
        deferred(move |_, app| self.build(app))
    }
}
