//! What every control reads: libadwaita's metrics, and the theme's colours in the shares
//! libadwaita gives them. No control names a colour of its own, so a palette made from a wallpaper
//! reaches all of them.

use nd_gpui::gpui::{Hsla, Pixels, px};
use nd_theme::color::{legible, over, with_alpha};
use nd_theme::{TextStyles, Theme};

use crate::pixel::Grid;
use crate::tone;

/// Plain values: a caller with a look of its own starts from [`Look::of`] and sets what differs.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// The device pixels the lengths below are whole on ([`Look::on_grid`]).
    pub grid: Grid,
    /// Height of buttons, pop-up buttons, segmented controls and steppers.
    pub control_height: Pixels,
    /// Corner radius of fields, buttons, segments and popover items.
    pub radius: Pixels,
    /// Corner radius of popover surfaces: `radius` plus `popover_inset`, so corners nest.
    pub popover_radius: Pixels,
    /// Space between a popover's edge and its items.
    pub popover_inset: Pixels,
    /// Horizontal padding inside pop-up buttons.
    pub padding_x: Pixels,
    /// Horizontal padding inside text fields, inside the 2 px focus ring border.
    pub field_padding_x: Pixels,
    /// Vertical padding inside multi-line fields.
    pub padding_y: Pixels,
    /// Space between a control's parts (indicator and title, icon and text).
    pub gap: Pixels,
    /// Body text size of every control.
    pub text_size: Pixels,
    /// Line height of body text.
    pub line_height: Pixels,
    /// Size of field edge icons and stepper arrows.
    pub icon_size: Pixels,
    /// Stroke of drawn glyphs (check marks, arrows, the magnifier).
    pub glyph_stroke: Pixels,
    /// Window text.
    pub text: Hsla,
    /// Supporting text: placeholders, secondary labels, tick marks.
    pub secondary_text: Hsla,
    /// Fill of buttons and fields at rest: a tint of the text colour, so it reads on the window
    /// and on a grouped list alike. Then under the pointer, and while pressed.
    pub fill: Hsla,
    pub fill_hover: Hsla,
    pub fill_active: Hsla,
    /// Hairline around calendars and swatches.
    pub border: Hsla,
    /// Popover and calendar surface.
    pub popover: Hsla,
    /// The line around it.
    pub popover_stroke: Hsla,
    /// The selected toggle of a segmented control, raised off its group's fill.
    pub raised: Hsla,
    /// Selected and on-state fill: checked boxes, switches on, slider fill, progress. Then under
    /// the pointer and pressed ([`tone`]).
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_active: Hsla,
    /// Content drawn on `accent` (check marks, the selected day).
    pub on_accent: Hsla,
    /// Accent as text on the window background (links).
    pub accent_text: Hsla,
    /// Text selection behind the selected run.
    pub selection: Hsla,
    /// Keyboard focus ring, drawn 2 px wide.
    pub focus_ring: Hsla,
    /// Errors and destructive consequences (danger labels).
    pub danger: Hsla,
    /// Unfilled track of switches, sliders and progress bars, under the pointer and pressed.
    pub track: Hsla,
    pub track_hover: Hsla,
    pub track_active: Hsla,
    /// Slider and switch knobs at rest, under the pointer, and on a switch that is on.
    pub knob: Hsla,
    pub knob_hover: Hsla,
    pub knob_on: Hsla,
    /// A line around the knob, for a look without `knob_shadow`.
    pub knob_edge: Option<Hsla>,
    /// What the knob's drop shadow is made of.
    pub knob_shadow: Option<Hsla>,
    /// What popovers, cards and raised toggles throw their shadows in.
    pub shadow: Hsla,
    /// Side of checkboxes and radio buttons.
    pub check_size: Pixels,
    /// Corner radius of the checkbox.
    pub check_radius: Pixels,
    /// The ring of an unchecked box.
    pub check_stroke: Hsla,
    pub check_stroke_width: Pixels,
    /// Side of the check mark in a checked box, and the diameter of a radio button's dot.
    pub check_glyph: Pixels,
    pub radio_dot: Pixels,
    /// The bar of a mixed checkbox, along and across. `None` draws the minus icon.
    pub mixed_bar: Option<(Pixels, Pixels)>,
    /// Switch track width and height, and the space between it and its knob.
    pub switch_width: Pixels,
    pub switch_height: Pixels,
    pub switch_inset: Pixels,
    /// Thickness of slider tracks, and of progress bars.
    pub track_thickness: Pixels,
    pub progress_thickness: Pixels,
    /// Diameter of the slider knob.
    pub slider_knob: Pixels,
    /// Length of slider tick marks.
    pub tick_length: Pixels,
    /// Shortest slider, along its axis.
    pub slider_min_length: Pixels,
    /// Diameter and stroke of the spinner and of circular progress.
    pub spinner_size: Pixels,
    pub spinner_stroke: Pixels,
    /// Seconds for one turn of the spinner.
    pub spinner_seconds: f64,
    /// Width of the field part of a date picker, colour well hex field and stepper.
    pub field_min_width: Pixels,
    /// Side of a colour well swatch and a palette swatch.
    pub swatch_size: Pixels,
    /// Side of a day cell in the graphical date picker.
    pub day_size: Pixels,
    /// Opacity of a disabled control.
    pub disabled_opacity: f32,
    /// Duration of the switch knob's slide, in seconds, and its easing.
    pub toggle_seconds: f64,
    pub toggle_ease: [f32; 4],
    /// Seconds for one pass of the indeterminate bar, and its moving segment as a share of the
    /// track.
    pub indeterminate_seconds: f64,
    pub indeterminate_segment: f32,
    /// Size, weight and line height per text style: the theme's.
    pub type_scale: TextStyles,
    /// Height of a menu row, and its fill under the pointer and under the keyboard.
    pub menu_row_height: Pixels,
    pub menu_hover: Hsla,
    pub menu_highlight: Hsla,
    /// Whether checks, switches and sliders answer the pointer.
    pub states: bool,
    /// Whether a focus ring settles onto its control (libadwaita's 200 ms outline transition)
    /// rather than appearing at once.
    pub ring_settles: bool,
}

impl Look {
    /// libadwaita's stylesheet: 34 px controls at the 9 px button radius, fills of the text colour
    /// at 10% (15% hovered, 30% pressed), troughs at 15% (20% hovered, 25% pressed), a 46x26 switch
    /// and 20 px checks, a 4 px slider trough and an 8 px progress trough, knobs with a soft drop
    /// shadow, 15 px popovers with a 6 px item inset, half opacity when insensitive, 200 ms
    /// ease-out-quad state transitions.
    pub fn of(theme: &Theme) -> Self {
        let ink = theme.text.primary;
        let tint = |share: f32| with_alpha(ink, ink.a * share);
        let body = theme.text_styles[nd_theme::TextStyle::Body];
        let w = &theme.widget;
        // The mark on it, the knob on it, and it on the ground.
        let on_reads = |on: Hsla| [w.on_ink, w.knob_on, theme.surface.base].iter().all(|c| tone::reads(*c, on, 3.));
        Self {
            grid: Grid::default(),
            control_height: theme.control.regular,
            radius: theme.radius.md,
            popover_radius: theme.radius.xl,
            popover_inset: px(6.),
            padding_x: px(10.),
            // libadwaita's 9 px entry padding less the ring border.
            field_padding_x: px(7.),
            padding_y: px(7.),
            gap: px(8.),
            text_size: body.size,
            line_height: body.line_height,
            icon_size: px(16.),
            glyph_stroke: px(1.75),
            text: ink,
            // Placeholders lie on the fill of an entry.
            secondary_text: legible(
                theme.text.secondary,
                &[theme.surface.base, over(tint(0.1), theme.surface.base)],
                4.5,
            ),
            fill: tint(0.1),
            fill_hover: tint(0.15),
            fill_active: tint(0.3),
            border: theme.border.subtle,
            popover: theme.surface.overlay,
            popover_stroke: w.outline,
            raised: w.raised,
            accent: w.on,
            accent_hover: tone::hovered(w.on, w.on_ink, on_reads),
            accent_active: tone::pressed(w.on, on_reads),
            on_accent: w.on_ink,
            accent_text: theme.text.accent,
            selection: theme.selection,
            focus_ring: theme.focus_ring,
            danger: theme.text.danger,
            track: tint(0.15),
            track_hover: tint(0.2),
            track_active: tint(0.25),
            knob: w.knob,
            knob_hover: w.knob_lit,
            knob_on: w.knob_on,
            knob_edge: None,
            knob_shadow: Some(w.shadow),
            shadow: w.shadow,
            check_size: px(20.),
            check_radius: theme.radius.sm,
            check_stroke: tint(0.15),
            check_stroke_width: px(2.),
            check_glyph: px(14.),
            radio_dot: px(8.),
            mixed_bar: Some((px(12.), px(4.))),
            switch_width: px(46.),
            switch_height: px(26.),
            switch_inset: px(3.),
            track_thickness: px(4.),
            progress_thickness: px(8.),
            slider_knob: px(20.),
            tick_length: px(5.),
            // GtkProgressBar's 150 px trough.
            slider_min_length: px(150.),
            // AdwSpinner at its 16 px.
            spinner_size: px(16.),
            spinner_stroke: px(2.),
            spinner_seconds: 1.2,
            field_min_width: px(120.),
            swatch_size: px(22.),
            day_size: px(30.),
            disabled_opacity: 0.5,
            toggle_seconds: 0.15,
            toggle_ease: [0.23, 1., 0.32, 1.],
            indeterminate_seconds: 1.2,
            indeterminate_segment: 0.3,
            type_scale: theme.text_styles,
            // `modelbutton`: 32 px rows at the button radius, 10% of the text colour hovered or
            // selected.
            menu_row_height: theme.control.menu_row,
            menu_hover: tint(0.1),
            menu_highlight: tint(0.1),
            states: true,
            ring_settles: true,
        }
    }

    /// The same look with every part on `grid`'s device pixels, and what sits centred in another
    /// part able to.
    pub fn on_grid(self, grid: Grid) -> Self {
        let check_size = grid.snap(self.check_size);
        let slider_knob = grid.snap(self.slider_knob);
        Self {
            grid,
            // A translucent outline whose corners end half way through a pixel gets darker spots:
            // GPUI paints it in strips, and two of them paint the row they share.
            popover_radius: grid.snap(self.popover_radius),
            check_radius: grid.snap(self.check_radius),
            check_size,
            check_stroke_width: grid.snap(self.check_stroke_width),
            check_glyph: grid.centred(self.check_glyph, check_size),
            radio_dot: grid.centred(self.radio_dot, check_size),
            switch_width: grid.snap(self.switch_width),
            switch_height: grid.snap(self.switch_height),
            switch_inset: grid.snap(self.switch_inset),
            slider_knob,
            track_thickness: grid.centred(self.track_thickness, slider_knob),
            progress_thickness: grid.snap(self.progress_thickness),
            spinner_size: grid.snap(self.spinner_size),
            ..self
        }
    }

    /// The colours of a checkbox, radio button, switch or slider that cannot be used, on `ground`.
    /// `disabled_opacity` on the element instead would show the track through its knob.
    pub fn faint(self, ground: Hsla) -> Self {
        let less = |c: Hsla| with_alpha(c, c.a * self.disabled_opacity);
        let solid = |c: Hsla| over(less(c), ground);
        Self {
            accent: solid(self.accent),
            on_accent: solid(self.on_accent),
            knob: solid(self.knob),
            knob_on: solid(self.knob_on),
            knob_edge: self.knob_edge.map(less),
            knob_shadow: self.knob_shadow.map(less),
            track: less(self.track),
            check_stroke: less(self.check_stroke),
            secondary_text: less(self.secondary_text),
            states: false,
            ..self
        }
    }

    pub fn entry_height(&self) -> Pixels {
        px(34.).max(self.line_height.ceil())
    }

    /// `share` of the text colour.
    pub fn tint(&self, share: f32) -> Hsla {
        with_alpha(self.text, self.text.a * share)
    }
}
