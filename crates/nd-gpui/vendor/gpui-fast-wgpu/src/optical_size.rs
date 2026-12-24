//! Shapes text at the optical size it is drawn at. cosmic-text passes its shaper the weight axis
//! and no other, while kerning and advances follow the optical size too.

use crate::cosmic_text_system::{CosmicTextSystemState, coords_at};
use collections::HashMap;
use cosmic_text::{
    ShapeGlyph, ShapeLine, fontdb,
    skrifa::{FontRef, instance::NormalizedCoord},
};
use gpui::Pixels;
use harfrust::{
    Direction, Feature, ShapePlan, ShapePlanKey, ShaperData, ShaperInstance, Tag, UnicodeBuffer,
};
use std::{collections::VecDeque, sync::Arc};

/// A plan is per face, script, direction and features, not per size or weight.
const MAX_PLANS: usize = 16;

#[derive(Default)]
pub(crate) struct Shapers {
    data: HashMap<fontdb::ID, ShaperData>,
    /// Compiling one takes several times as long as shaping a line with it.
    plans: VecDeque<(fontdb::ID, ShapePlan)>,
}

impl CosmicTextSystemState {
    /// Shapes the words of `line` again where a face has an optical size other than its default,
    /// and rounds advances where the desktop asks for it.
    pub(crate) fn fit_line_to_size(&mut self, text: &str, line: &mut ShapeLine, size: Pixels) {
        let line_rtl = line.rtl;
        for span in &mut line.spans {
            let rtl = span.level.is_rtl();
            for word in &mut span.words {
                let mut start = 0;
                while start < word.glyphs.len() {
                    let run = same_face(&word.glyphs[start..]);
                    let count = run.len();
                    let Some(mut shaped) = self.shape_run(text, run, rtl, size) else {
                        start += count;
                        continue;
                    };
                    // cosmic-text keeps the glyphs of a right-to-left line in reading order.
                    if line_rtl {
                        shaped.reverse();
                    }
                    let end = start + count;
                    start += shaped.len();
                    word.glyphs.splice(end - count..end, shaped);
                }
                if self.font_rendering.hint_metrics {
                    let size = f32::from(size);
                    for glyph in &mut word.glyphs {
                        glyph.x_advance = (glyph.x_advance * size + 0.5).floor() / size;
                    }
                }
            }
        }
    }

    /// `run` shaped at `size`, in the order the shaper gives, or `None` where cosmic-text's own
    /// glyphs are right.
    fn shape_run(
        &mut self,
        text: &str,
        run: &[ShapeGlyph],
        rtl: bool,
        size: Pixels,
    ) -> Option<Vec<ShapeGlyph>> {
        let first = run.first()?;
        let id = self
            .drawn_font_id(first.metadata, first.font_id, first.font_weight)
            .ok()?;
        let loaded = self.loaded_font(id);
        let coords = coords_at(loaded, Some(size));
        if coords == coords_at(loaded, None) {
            return None;
        }
        let index = self.font_system.db().face(first.font_id)?.index;
        let face = Arc::clone(&loaded.font);
        let font = FontRef::from_index(face.data(), index).ok()?;
        let features: Vec<_> = self
            .loaded_fonts
            .get(first.metadata)?
            .features
            .features
            .iter()
            .map(|feature| Feature::new(Tag::new(feature.tag.as_bytes()), feature.value, ..))
            .collect();

        let start = run.iter().map(|glyph| glyph.start).min()?;
        let end = run.iter().map(|glyph| glyph.end).max()?;
        let mut buffer = UnicodeBuffer::new();
        buffer.set_direction(if rtl {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        });
        buffer.push_str(&text[start..end].replace('\t', " "));
        buffer.guess_segment_properties();

        let instance = ShaperInstance::from_coords(
            &font,
            coords
                .iter()
                .map(|&coord| NormalizedCoord::from_bits(coord)),
        );
        let shaper = self
            .shapers
            .data
            .entry(first.font_id)
            .or_insert_with(|| ShaperData::new(&font))
            .shaper(&font)
            .instance(Some(&instance))
            .build();
        let scale = shaper.units_per_em() as f32;
        let language = buffer.language();
        let (script, direction) = (Some(buffer.script()), buffer.direction());
        let key = ShapePlanKey::new(script, direction)
            .features(&features)
            .instance(Some(&instance))
            .language(language.as_ref());
        let plans = &mut self.shapers.plans;
        let cached = plans
            .iter()
            .position(|(id, plan)| *id == first.font_id && key.matches(plan));
        let ix = cached.unwrap_or_else(|| {
            plans.truncate(MAX_PLANS - 1);
            let plan = ShapePlan::new(&shaper, direction, script, language.as_ref(), &features);
            plans.push_front((first.font_id, plan));
            0
        });
        let shaped = shaper.shape_with_plan(&plans[ix].1, buffer, &features);

        // A cluster ends where the next one in the text starts, and that one is to its left when
        // the text runs right to left.
        let infos = shaped.glyph_infos();
        let mut ends = vec![end; infos.len()];
        let mut next = (end, end);
        let mut set_end = |ix: usize| {
            let start = start + infos[ix].cluster as usize;
            if start != next.0 {
                next = (start, next.0);
            }
            ends[ix] = next.1;
        };
        if rtl {
            (0..infos.len()).for_each(&mut set_end);
        } else {
            (0..infos.len()).rev().for_each(&mut set_end);
        }

        let glyphs = infos.iter().zip(shaped.glyph_positions()).zip(ends);
        let glyphs = glyphs.map(|((info, position), end)| ShapeGlyph {
            start: start + info.cluster as usize,
            end,
            x_advance: position.x_advance as f32 / scale,
            y_advance: position.y_advance as f32 / scale,
            x_offset: position.x_offset as f32 / scale,
            y_offset: position.y_offset as f32 / scale,
            glyph_id: info.glyph_id as u16,
            ..first.clone()
        });
        Some(glyphs.collect())
    }
}

/// The glyphs at the start of `glyphs` that share the first one's face and attributes.
fn same_face(glyphs: &[ShapeGlyph]) -> &[ShapeGlyph] {
    let face = |glyph: &ShapeGlyph| (glyph.font_id, glyph.font_weight, glyph.metadata);
    let count = glyphs
        .iter()
        .take_while(|glyph| face(glyph) == face(&glyphs[0]))
        .count();
    &glyphs[..count]
}
