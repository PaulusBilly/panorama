//! The cue GPUI draws over the video for text subtitle tracks.
use super::{Player, measure::probe, panel::PanelId, styled_cue, subtitles::Tab};

/// The stand-in cue: two lines, so line height and padding show too.
const PREVIEW: &str = "This is how your subtitles\nwill look in the film.";
use crate::playback::subtitle_render::{
    Appearance, Side, bottom_inset, draws_cue, placed, top_inset,
};
use gpui::{AnyElement, Pixels, Size, div, prelude::*, px};

/// The box the bottom inset is kept for: the tallest at the bottom this frame. The first one
/// measured starts over, so a shorter cue lets the inset back up.
fn tallest(so_far: Option<Size<Pixels>>, size: Size<Pixels>, first: bool) -> Size<Pixels> {
    so_far
        .filter(|so_far| !first && so_far.height > size.height)
        .unwrap_or(size)
}

impl Player {
    /// The current cue at the preferred height, or where its lines ask to be; `None` when mpv renders the track,
    /// nothing is showing or the preferences have not loaded. While the Appearance tab is open
    /// a stand-in line shows in its place, so every change previews on the film itself.
    pub(super) fn cue_overlay(&self) -> Option<AnyElement> {
        let selected = self
            .model
            .subtitles
            .iter()
            .find(|track| track.selected)
            .map(|track| track.codec.as_deref());
        if !self.ui.loaded {
            return None;
        }
        let previewing = self.panels.active() == Some(PanelId::Subtitles)
            && self.ui.subs.tab == Tab::Settings
            && self.renderer().limitation().is_none();
        let cue = self
            .model
            .cue
            .as_deref()
            .filter(|_| draws_cue(selected, self.ui.prefs.style_ass));
        let Some(text) = cue.or(previewing.then_some(PREVIEW)) else {
            self.measures.cue.set(None);
            return None;
        };
        let height = f32::from(self.measures.root.get().size.height);
        let box_height = self
            .measures
            .cue
            .get()
            .map_or(0.0, |size| f32::from(size.height));
        let bottom = bottom_inset(height, box_height, self.ui.prefs.vertical_position as f32);
        let look = Appearance::from(&self.ui.prefs);
        let mut measured = false;
        let parts = placed(text).into_iter().map(|(place, text)| {
            let cue = styled_cue(&text, &look);
            // Only the boxes at the bottom are kept off the top edge.
            let measure = place.down == Side::End;
            let first = measure && !measured;
            measured |= measure;
            div()
                .absolute()
                .left(px(16.0))
                .right(px(16.0))
                .map(|at| match place.down {
                    Side::Start => at.top(px(top_inset(height))),
                    Side::Middle => at.top_0().bottom_0().items_center(),
                    Side::End => at.bottom(px(bottom)),
                })
                .flex()
                .map(|at| match place.across {
                    Side::Start => at.justify_start(),
                    Side::Middle => at.justify_center(),
                    Side::End => at.justify_end(),
                })
                .child(cue.when(measure, |cue| {
                    cue.relative()
                        .child(probe(&self.measures, move |measures, bounds| {
                            let size = tallest(measures.cue.get(), bounds.size, first);
                            measures.cue.set(Some(size));
                        }))
                }))
        });
        Some(
            div()
                .absolute()
                .inset_0()
                .children(parts)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn the_tallest_box_at_the_bottom_counts_and_each_frame_starts_over() {
        let (short, tall) = (size(px(10.0), px(20.0)), size(px(10.0), px(90.0)));
        assert_eq!(tallest(None, short, true), short);
        assert_eq!(tallest(Some(short), tall, false), tall);
        assert_eq!(tallest(Some(tall), short, false), tall);
        assert_eq!(tallest(Some(tall), short, true), short);
    }
}
