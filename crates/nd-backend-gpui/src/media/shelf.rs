//! `shelf`: a GPUI horizontal scroll area over the cards, taking only sideways wheels, with
//! paging arrows over its edges. The position lives in a GPUI `ScrollHandle` per node and is
//! reported to the app's [`ShelfHandle`] every frame; the handle's requests land through
//! [`scroll_target`], and a scroll that stopped settles on a card edge.

use nd_components::{ShelfArrows, ShelfProps, ShelfScroll, ShelfScrolled, scroll_target, snap_offset};
use nd_core::time::{Duration, Instant};
use nd_core::{NodeId, Rect};
use nd_gpui::gpui::{
    self, AnyElement, App, DispatchPhase, ElementId, InteractiveElement, IntoElement, KeyDownEvent, MouseMoveEvent,
    ParentElement, ScrollEvent, ScrollHandle, StatefulInteractiveElement, Styled, Window, canvas, div, point, px,
};

use crate::forms::glyph::{Glyph, glyph};
use crate::nav::Marks;
use crate::render::Build;

/// How long after the last sideways wheel a scroll counts as ended.
#[cfg(not(target_os = "linux"))]
const SETTLE: Duration = Duration::from_millis(150);
/// Paging and settling glide over this long.
const GLIDE: Duration = Duration::from_millis(300);
/// Part of a wheel's notch is forgotten after this long without another.
const NOTCH_PAUSE: Duration = Duration::from_secs(1);
const ARROW: f32 = 32.;
const ARROW_INSET: f32 = 8.;

fn lines_per_notch() -> f64 {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{SPI_GETWHEELSCROLLCHARS, SystemParametersInfoW};
        // GPUI scales both horizontal and Shift+vertical deltas by this setting.
        let mut chars = 0u32;
        let out = std::ptr::from_mut(&mut chars).cast();
        if unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLCHARS, 0, Some(out), Default::default()) }.is_ok() {
            return f64::from(chars.max(1));
        }
    }
    // GPUI's Linux SCROLL_LINES applies to both AxisDiscrete and AxisValue120.
    if cfg!(target_os = "linux") || cfg!(windows) { 3. } else { 1. }
}

struct Glide {
    from: f32,
    to: f32,
    start: Instant,
}

#[derive(Default)]
pub(crate) struct ShelfState {
    scroll: ScrollHandle,
    hovered: bool,
    flags: Option<(bool, bool)>,
    glide: Option<Glide>,
    wheeled: Option<Instant>,
    wheel_remainder: f64,
    notched: Option<Instant>,
    advance: Option<gpui::Task<()>>,
    geometry: Option<(f32, f32, usize)>,
}

impl ShelfState {
    fn wheel_pages(&mut self, lines: f32) -> i32 {
        let notches = -f64::from(lines) / lines_per_notch();
        let now = Instant::now();
        let paused = self.notched.replace(now).is_some_and(|t| now.saturating_duration_since(t) >= NOTCH_PAUSE);
        if paused || notches * self.wheel_remainder < 0. {
            self.wheel_remainder = 0.;
        }
        self.wheel_remainder += notches;
        // AxisValue120 fractions arrive rounded to f32.
        let nearest = self.wheel_remainder.round();
        if (self.wheel_remainder - nearest).abs() < 1e-6 {
            self.wheel_remainder = nearest;
        }
        let pages = self.wheel_remainder as i32;
        self.wheel_remainder -= f64::from(pages);
        pages
    }

    fn schedule(&mut self, props: &ShelfProps, paused: bool, window: &mut Window, cx: &mut App) {
        let delay = props.pages.and_then(|pages| {
            pages.interval.filter(|_| {
                !paused
                    && !self.hovered
                    && self.glide.is_none()
                    && self.wheeled.is_none()
                    && (pages.looping || props.handle.can_page_forward())
            })
        });
        let Some(delay) = delay else {
            self.advance = None;
            return;
        };
        if self.advance.is_none() {
            let win = window.window_handle();
            let handle = props.handle.clone();
            self.advance = Some(cx.spawn(async move |cx| {
                cx.background_executor().timer(delay).await;
                let _ = win.update(cx, |_, window, _| {
                    handle.page(1);
                    window.refresh();
                });
            }));
        }
    }
}

#[cfg(target_os = "linux")]
impl crate::backend::GpuiBackend {
    pub(crate) fn scroll_shelf(&self, node: NodeId, dx: f32) {
        let drawn = self.form_drawn.borrow();
        if let Some(state) = drawn.get(&node).and_then(|d| d.state.downcast_ref::<std::cell::RefCell<ShelfState>>()) {
            state.borrow_mut().scroll_by(dx);
        }
    }
}

#[cfg(target_os = "linux")]
impl ShelfState {
    fn scroll_by(&mut self, dx: f32) {
        let x = (self.scroll.offset().x - px(dx)).clamp(-self.scroll.max_offset().x, px(0.));
        self.scroll.set_offset(point(x, px(0.)));
        self.wheeled = Some(Instant::now());
        self.glide = None;
    }
}

pub(super) fn shelf(
    b: &Build,
    id: NodeId,
    p: &ShelfProps,
    children: Vec<AnyElement>,
    marks: &Marks,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let paged = p.pages.is_some_and(|pages| pages.count > 1);
    let (ctl, state) = b.ctl(id, paged, window, cx, ShelfState::default);
    let focused = paged && ctl.focus().contains_focused(window, cx);
    let reduced = cx.reduce_motion() || b.backend.platform_reduce_motion() == Some(true);
    let now = Instant::now();
    let mut s = state.borrow_mut();
    let viewport = s.scroll.bounds();
    let width = p.content_width(viewport.size.width.as_f32());
    let max = s.scroll.max_offset().x.as_f32().abs();
    let mut offset = -s.scroll.offset().x.as_f32();
    let gutter = p.pages.filter(|_| paged).map_or(0., |pages| {
        let visible = children.len().saturating_sub(pages.last());
        (1. - pages.fraction * visible as f32).max(0.) / 2.
    });
    let edge = usize::from(gutter > 0.);
    let cards: Vec<Rect> = (edge..s.scroll.children_count().saturating_sub(edge))
        .filter_map(|i| s.scroll.bounds_for_item(i))
        .map(|c| {
            let x = (c.origin.x - viewport.origin.x).as_f32();
            Rect::new(x, 0., c.size.width.as_f32(), c.size.height.as_f32())
        })
        .collect();
    let inset = cards.first().map_or(0., |c| c.origin.x);
    let geometry = p.pages.map(|pages| (width, pages.fraction, pages.count));
    let changed = s.geometry != geometry;
    s.geometry = geometry;
    // ScrollHandle still has the preceding frame's slots when the view changes its page size.
    let stale = p.pages.is_some_and(|pages| {
        cards.len() != children.len()
            || cards.first().is_some_and(|c| (c.size.width - width * pages.fraction).abs() > 1.)
    });
    if width <= 0. || (changed && stale) {
        s.geometry = None;
        window.request_animation_frame();
    } else {
        if p.pages.is_some() && changed && !p.handle.dragging() && p.handle.pending().is_none() {
            let request = ShelfScroll::Item(p.handle.destination_page());
            offset = scroll_target(request, offset, width, max, &cards, inset);
            s.scroll.set_offset(point(px(-offset), px(0.)));
            s.glide = None;
        }
        if let Some((seq, request)) = p.handle.pending() {
            let from = match (p.pages, &s.glide) {
                (Some(pages), Some(glide)) => pages.nearest(glide.to, width, max),
                _ => p.handle.current_page(),
            };
            let request = p.request(request, from);
            let base = match (&s.glide, request) {
                (Some(g), ShelfScroll::Page(_)) => g.to,
                _ => offset,
            };
            let to = scroll_target(request, base, width, max, &cards, inset);
            s.advance = None;
            if p.pages.is_some() && matches!(request, ShelfScroll::Offset(_)) {
                s.glide = None;
                offset = to;
                s.scroll.set_offset(point(px(-offset), px(0.)));
            } else {
                s.glide = Some(Glide { from: offset, to, start: now });
            }
            s.wheeled = None;
            p.handle.applied(seq);
        }
        #[cfg(target_os = "linux")]
        let released = s.wheeled.is_some() && !b.backend.gestures.tracking_scroll(b.window_id, id);
        #[cfg(not(target_os = "linux"))]
        let released = s.wheeled.is_some_and(|t| now.saturating_duration_since(t) >= SETTLE);
        if p.snap && s.glide.is_none() && released {
            s.wheeled = None;
            #[cfg(target_os = "linux")]
            let velocity = b.backend.gestures.take_scroll_velocity(b.window_id, id);
            #[cfg(not(target_os = "linux"))]
            let velocity = 0.;
            let to = match p.pages {
                Some(pages) => {
                    let page = pages.release(offset, velocity, width, max);
                    scroll_target(ShelfScroll::Item(page), offset, width, max, &cards, inset)
                }
                None => snap_offset(offset, &cards, inset, max, 0),
            };
            if (to - offset).abs() > 0.5 {
                s.glide = Some(Glide { from: offset, to, start: now });
            }
        } else if !p.snap {
            s.wheeled = None;
        } else if s.wheeled.is_some() {
            window.request_animation_frame();
        }
        if let Some(g) = &s.glide {
            let duration = if paged { 0.2 } else { GLIDE.as_secs_f32() };
            let t =
                if reduced { 1. } else { (now.saturating_duration_since(g.start).as_secs_f32() / duration).min(1.) };
            let eased = 1. - (1. - t).powi(3);
            offset = (g.from + (g.to - g.from) * eased).clamp(0., max);
            s.scroll.set_offset(point(px(-offset), px(0.)));
            if t >= 1. {
                s.glide = None;
            } else {
                window.request_animation_frame();
            }
        }
        p.handle.set_destination(
            s.glide.as_ref().and_then(|glide| p.pages.map(|pages| pages.nearest(glide.to, width, max))),
        );
        p.handle.report(offset, max, width);
        let changed = p.report_page(offset, width, max);
        let wrap = p.pages.is_some_and(|pages| pages.looping);
        let flags = (wrap || p.handle.can_page_back(), wrap || p.handle.can_page_forward());
        if changed || s.flags != Some(flags) {
            if changed || s.flags.is_some() || flags != (false, false) {
                let event = ShelfScrolled { offset, can_page_back: flags.0, can_page_forward: flags.1 };
                ctl.sink.send(event, cx);
            }
            s.flags = Some(flags);
        }
    }
    s.schedule(
        p,
        focused || reduced || !window.is_window_active() || crate::gestures::in_hidden(b.nodes, id),
        window,
        cx,
    );
    let shows = match p.arrows {
        ShelfArrows::Always => true,
        ShelfArrows::Hover => s.hovered || focused,
        ShelfArrows::Never => false,
    };
    let (back, forward) = s.flags.unwrap_or_default();
    let arrow_direction = if forward { 1 } else { -1 };
    let scroll = s.scroll.clone();
    drop(s);

    let mut scroller = div().id(ElementId::Integer(id.0)).track_scroll(&scroll);
    gpui::Refineable::refine(scroller.style(), &p.style);
    if p.bleed > 0. {
        scroller = scroller.mx(px(0.)).w_full();
    }
    if p.pages.is_some() {
        scroller = scroller.role(gpui::Role::ScrollView).aria_label(p.label.clone());
    }
    if paged {
        let handle = p.handle.clone();
        let sink = ctl.sink.clone();
        let focus = ctl.focus().clone();
        scroller = scroller.track_focus(ctl.focus()).on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            match event.keystroke.key.as_str() {
                "space" | "enter" | "kp_enter" if focus.is_focused(window) => handle.page(arrow_direction),
                "left" => handle.page(-1),
                "right" => handle.page(1),
                "home" => handle.scroll_to_item(0),
                "end" => handle.scroll_to_item(usize::MAX),
                _ => return,
            }
            sink.take_focus(window, cx);
            cx.stop_propagation();
            window.refresh();
        });
    }
    #[cfg(target_os = "linux")]
    {
        // GPUI would move the shelf before the page's scroll handler can arbitrate the swipe.
        scroller.style().overflow.x = Some(gpui::Overflow::Hidden);
    }
    #[cfg(target_os = "linux")]
    let routed = b.theme().preset == nd_theme::Preset::Adwaita;
    #[cfg(not(target_os = "linux"))]
    {
        scroller.style().restrict_scroll_to_axis = Some(true);
    }
    let handle = p.handle.clone();
    let snap = p.snap;
    let wheel = {
        let state = state.clone();
        move |event: &ScrollEvent, window: &mut Window, cx: &mut App| {
            if let gpui::ScrollDelta::Lines(lines) = event.delta
                && (lines.x.abs() > lines.y.abs() || event.modifiers.shift && lines.y != 0.)
                && !(gpui::Modifiers { shift: false, ..event.modifiers }).modified()
            {
                let x = if event.modifiers.shift { lines.x + lines.y } else { lines.x };
                if snap {
                    let pages = state.borrow_mut().wheel_pages(x);
                    if pages != 0 {
                        let queued = match handle.pending() {
                            Some((_, ShelfScroll::Page(n))) => n,
                            _ => 0,
                        };
                        handle.scroll(ShelfScroll::Page(queued.saturating_add(pages)));
                        window.refresh();
                    }
                    cx.stop_propagation();
                    return;
                }
                #[cfg(target_os = "linux")]
                if !routed {
                    state.borrow_mut().scroll_by(-x * window.line_height().as_f32());
                    window.refresh();
                    cx.stop_propagation();
                }
            }
            #[cfg(not(target_os = "linux"))]
            if event.delta.pixel_delta(px(20.)).x != px(0.) {
                let mut s = state.borrow_mut();
                s.wheeled = Some(Instant::now());
                s.glide = None;
                window.refresh();
            }
        }
    };
    // GPUI measures the union of child boxes. Equal end spacers keep the full pitch at both ends.
    let spacer = || (gutter > 0.).then(|| div().flex_none().w(gpui::relative(gutter)));
    let scroller = scroller.on_scroll(wheel).children(spacer()).children(children).children(spacer());

    let theme = b.grounded(nd_theme::Ground::Overlay, || b.theme());
    let fill = theme.surface.overlay;
    let ink = theme.text.primary;
    let arrow = |key: &'static str, g: Glyph, direction: i32, name: &'static str| {
        marks.fill("shelf arrow", fill, &[]);
        marks.fill("shelf arrow glyph", ink, &[fill]);
        let handle = p.handle.clone();
        let hover = theme.hover(fill);
        let strip = div().absolute().top_0().bottom_0().flex().items_center();
        // In a bleeding shelf the arrows sit centred in the margins, clear of the cards at rest.
        let inset = if p.bleed >= ARROW + ARROW_INSET { ((p.bleed - ARROW) / 2.).round() } else { ARROW_INSET };
        let strip = if direction < 0 { strip.left(px(inset)) } else { strip.right(px(inset)) };
        strip.child(
            div()
                .id(key)
                .role(gpui::Role::Button)
                .aria_label(name)
                .size(px(ARROW))
                .rounded_full()
                .bg(fill)
                .border_1()
                .border_color(theme.border.strong)
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .children(
                    (ctl.ring() && direction == arrow_direction)
                        .then(|| crate::forms::toggle::focus_visual(ctl.look, px(ARROW / 2.))),
                )
                .child(glyph(g, px(16.), ink, ctl.look.glyph_stroke))
                .on_click(move |_, window, _| {
                    handle.page(direction);
                    window.refresh();
                }),
        )
    };
    // The pointer over the shelf, arrows included, from the window's moves: the arrows occlude
    // the shelf's own hitbox, so its hover state would drop under them.
    #[cfg(target_os = "linux")]
    let bound = (theme.preset == nd_theme::Preset::Adwaita).then(|| (b.backend.gestures.clone(), b.window_id));
    let tracker = {
        let state = state.clone();
        #[cfg(target_os = "linux")]
        let handle = p.handle.clone();
        #[cfg(target_os = "linux")]
        let props = p.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                #[cfg(target_os = "linux")]
                {
                    // GPUI clamps the offset during layout. A swipe can arrive before the arrows redraw.
                    let laid_out_max = scroll.max_offset().x.as_f32().abs();
                    if let Some((gestures, win)) = &bound {
                        let state = state.clone();
                        gestures.bind_scroll(*win, id, true, -scroll.offset().x.as_f32(), laid_out_max, move |x| {
                            let mut state = state.borrow_mut();
                            let dx = x + state.scroll.offset().x.as_f32();
                            if dx.abs() > f32::EPSILON {
                                state.scroll_by(dx);
                                if !snap {
                                    state.wheeled = None;
                                }
                            }
                        });
                    }
                    if laid_out_max != max {
                        handle.report(
                            -scroll.offset().x.as_f32(),
                            laid_out_max,
                            props.content_width(scroll.bounds().size.width.as_f32()),
                        );
                        window.request_animation_frame();
                    }
                }
                if !window.content_mask().bounds.intersects(&bounds) {
                    state.borrow_mut().advance = None;
                }
                let exit = state.clone();
                window.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && std::mem::take(&mut exit.borrow_mut().hovered) {
                        window.refresh();
                    }
                });
                let state = state.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let inside = bounds.contains(&event.position);
                    let mut s = state.borrow_mut();
                    if s.hovered != inside {
                        s.hovered = inside;
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    };
    let root = div().relative().w_full().min_w_0();
    let root = if p.bleed > 0. { root.w_auto().mx(px(-p.bleed)) } else { root };
    let root = root.child(scroller).child(tracker);
    #[cfg(target_os = "linux")]
    let root = root.children(b.overshoot(id, &p.style, window));
    root.children((shows && back).then(|| arrow("back", Glyph::ChevronLeft, -1, "Scroll back")))
        .children((shows && forward).then(|| arrow("forward", Glyph::ChevronRight, 1, "Scroll forward")))
        .into_any_element()
}
