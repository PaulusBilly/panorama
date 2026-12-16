//! "Skip intro", "Skip recap" and "Skip credits", while the file's chapters say one plays.
use super::*;
use crate::{button::Button, playback::chapters};
use gpui::{Div, div, prelude::*, px};

impl Player {
    pub(super) fn skip_button(&self, cx: &mut Context<Self>) -> Option<Div> {
        // The Up Next card speaks for the closing stretch.
        if matches!(
            self.up_next,
            up_next::UpNext::Offered | up_next::UpNext::Counting(_) | up_next::UpNext::Asking(_)
        ) {
            return None;
        }
        let (part, end) =
            chapters::skippable(&self.model.chapters, self.model.time?, self.model.duration)?;
        Some(
            div()
                .absolute()
                .right(px(40.0))
                .bottom(px(120.0))
                .occlude()
                .child(
                    Button::glass("player-skip", part.label()).on_click(cx.listener(
                        move |player, _, _, cx| {
                            player.seek_target = Some(end);
                            player.send(Command::Seek(end), cx);
                            cx.notify();
                        },
                    )),
                ),
        )
    }
}
