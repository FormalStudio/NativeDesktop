//! Where Linux text puts its glyphs, next to Pango's numbers for the same text in the same font.

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::Arc;

    use nd_gpui::gpui::{
        self, AppContext as _, Font, FontFallbacks, FontRendering, FontWeight, HeadlessAppContext, IntoElement,
        LineLayout, ParentElement as _, Pixels, PlatformTextSystem, RenderGlyphParams, Styled as _, StyledText,
        TextLayout, TextRun, TextSystem, WindowTextSystem, div, px, relative, size,
    };

    const FONT: &str = "Adwaita Sans";
    const KERNED: &str = "AVATAR Type, We. To";
    const SETTINGS_18: f32 = 155.864;
    const SETTINGS_18_X: [f32; 13] =
        [0., 15.258, 29.004, 36.591, 44.36, 49.985, 63.931, 78.392, 90.778, 97.364, 111.743, 126.79, 141.169];
    /// harfrust rounds a varied advance to a font unit, HarfBuzz under Pango to a 1024th of a pixel.
    const TOLERANCE: f32 = 0.06;

    fn platform_text() -> Arc<dyn PlatformTextSystem> {
        nd_gpui::gpui_platform::current_platform(true).text_system()
    }

    fn text_system(rendering: FontRendering) -> Arc<TextSystem> {
        let text = Arc::new(TextSystem::new(platform_text()));
        text.set_font_rendering(rendering);
        text
    }

    fn layout(text: &Arc<TextSystem>, line: &str, size: f32) -> Arc<LineLayout> {
        layout_at(text, line, size, FontWeight::NORMAL)
    }

    fn layout_at(text: &Arc<TextSystem>, line: &str, size: f32, weight: FontWeight) -> Arc<LineLayout> {
        layout_in(text, line, size, Font { weight, ..gpui::font(FONT) })
    }

    fn layout_in(text: &Arc<TextSystem>, line: &str, size: f32, font: Font) -> Arc<LineLayout> {
        let run = TextRun {
            len: line.len(),
            font,
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        WindowTextSystem::new(text.clone()).layout_line(line, px(size), &[run], None)
    }

    #[track_caller]
    fn near(what: &str, got: Pixels, pango: f32) {
        let got = got.as_f32();
        assert!((got - pango).abs() < TOLERANCE, "{what}: {got}, Pango has {pango}");
    }

    /// The most any pixel of each row of a glyph is covered, from the top, at 1x.
    fn rows(glyph: char, font_size: f32) -> Vec<u8> {
        let text = platform_text();
        let font_id = text.font_id(&gpui::font(FONT)).unwrap();
        let params = RenderGlyphParams {
            font_id,
            glyph_id: text.glyph_for_char(font_id, glyph).unwrap(),
            font_size: px(font_size),
            subpixel_variant: Default::default(),
            scale_factor: 1.,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = text.glyph_raster_bounds(&params).unwrap();
        let (size, mask) = text.rasterize_glyph(&params, bounds).unwrap();
        mask.chunks_exact(size.width.0 as usize).map(|row| *row.iter().max().unwrap()).collect()
    }

    struct Label(StyledText, f32, f32);

    impl gpui::Render for Label {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let Label(text, size, leading) = self;
            let text = std::mem::replace(text, StyledText::new(""));
            div().font_family(FONT).text_size(px(*size)).line_height(relative(*leading)).child(text)
        }
    }

    /// The line height a label in Adwaita Sans gets at 2x, the scale of a headless window.
    fn line_height(text: &'static str, font_size: f32, leading: f32, rendering: FontRendering) -> f32 {
        let mut cx = HeadlessAppContext::with_platform(platform_text(), Arc::new(()), || Ok(None));
        let text = StyledText::new(text);
        let layout: TextLayout = text.layout().clone();
        cx.update(|cx| cx.text_system().set_font_rendering(rendering));
        cx.open_window(size(px(600.), px(200.)), |_, cx| cx.new(|_| Label(text, font_size, leading))).unwrap();
        cx.run_until_parked();
        layout.line_height().as_f32()
    }

    pub fn main() {
        // FreeType moves a dot that would touch its letter up a row. The system's own is opened for
        // this, so an old one fails here.
        let dotted = rows('i', 12.);
        let gap = dotted.iter().skip(1).position(|row| *row == 0);
        assert!(gap.is_some_and(|row| row + 2 < dotted.len()), "the dot of a 12 px i touches it: {dotted:?}");

        // Pango's line heights: the CJK face's own, and hinted ascents and descents rounded up.
        let (automatic, hinted) =
            (FontRendering::default(), FontRendering { hint_metrics: true, ..Default::default() });
        const BODY: f32 = 18. / 14.6667;
        assert_eq!(line_height("Settings", 14.6667, BODY, automatic), 18.);
        assert_eq!(line_height("\u{8a2d}\u{5b9a} Settings", 14.6667, BODY, automatic), 22.);
        assert_eq!(line_height("\u{8a2d}\u{5b9a} Settings", 14.6667, 1.6, automatic), 23.5);
        assert_eq!(line_height("\u{8a2d}\u{5b9a} Settings", 14.6667, 1., automatic), 14.5);
        assert_eq!(line_height("Settings", 14.6667, BODY, hinted), 19.);
        assert_eq!(line_height("Settings", 32., BODY, hinted), 39.5);

        let text = text_system(FontRendering::default());

        near("kerned width at 11 pt", layout(&text, KERNED, 14.6667).width, 149.412);
        near("kerned width at 24 pt", layout(&text, KERNED, 32.).width, 309.162);
        near("width at 18 pt", layout(&text, "Settings 2026", 24.).width, SETTINGS_18);
        near("width at 24 pt", layout(&text, "Settings 2026", 32.).width, 202.393);

        // The Latin words of a right-to-left line come first, from its left edge.
        let hebrew = layout(&text, "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ", 24.);
        let rtl = layout(&text, "\u{5e9}\u{5dc}\u{5d5}\u{5dd} Settings 2026", 24.);
        near("right-to-left width", rtl.width, SETTINGS_18 + hebrew.width.as_f32());
        let glyphs = || rtl.runs.iter().flat_map(|run| &run.glyphs);
        let latin = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ".len();
        for (ix, pango) in SETTINGS_18_X.into_iter().enumerate() {
            let glyph = glyphs().find(|glyph| glyph.index == latin + ix).unwrap();
            near("a Latin glyph in a right-to-left line", glyph.position.x, pango);
        }
        assert!(glyphs().all(|glyph| glyph.position.x >= px(0.) && glyph.position.x < rtl.width));

        for size in [14.6667, 24., 32.] {
            let font = text.resolve_font(&gpui::font(FONT));
            for ch in ["0", "m"] {
                let advance = text.advance(font, px(size), ch.chars().next().unwrap()).unwrap().width;
                near("a character's advance", advance, layout(&text, ch, size).width.as_f32());
            }
        }

        // A face found for a missing character is drawn at the weight of the text around it.
        let cjk = |weight| layout_at(&text, "\u{8a2d}", 14.6667, weight).runs[0].font_id;
        assert_ne!(cjk(FontWeight::NORMAL), cjk(FontWeight::BOLD));
        // So is one the app names.
        let named = |weight| {
            let fallbacks = Some(FontFallbacks::from_fonts(vec!["Noto Sans CJK SC".into()]));
            layout_in(&text, "\u{8a2d}", 14.6667, Font { weight, fallbacks, ..gpui::font(FONT) }).runs[0].font_id
        };
        assert_ne!(named(FontWeight::NORMAL), named(FontWeight::BOLD));
        let bold = Font { weight: FontWeight::BOLD, ..gpui::font(FONT) };
        assert_eq!(layout_in(&text, "A", 14.6667, bold.clone()).runs[0].font_id, text.resolve_font(&bold));

        let scaled = text_system(FontRendering { text_scale: 1.5, ..Default::default() });
        near("width at 16 pt scaled by 1.5", layout(&scaled, "Settings 2026", 32.).width, 209.566);

        // The settings change under a text system that has laid the line out already.
        text.set_font_rendering(FontRendering { hint_metrics: true, ..Default::default() });
        let hinted = layout(&text, "Settings 2026", 24.);
        near("hinted width at 18 pt", hinted.width, 156.);
        assert_eq!((hinted.ascent, hinted.descent), (px(24.), px(6.)));
        for glyph in hinted.runs.iter().flat_map(|run| &run.glyphs) {
            assert!((glyph.position.x - glyph.position.x.round()).abs() < px(0.01));
        }
        near("hinted width at 11 pt", layout(&text, "Settings 2026", 14.6667).width, 98.);
        let body = text.resolve_font(&gpui::font(FONT));
        assert_eq!((text.ascent(body, px(14.6667)), text.descent(body, px(14.6667))), (px(15.), px(-4.)));
        text.set_font_rendering(FontRendering::default());
        near("width at 18 pt again", layout(&text, "Settings 2026", 24.).width, SETTINGS_18);
        println!("gnome text: glyph positions match Pango");
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    linux::main();
}
