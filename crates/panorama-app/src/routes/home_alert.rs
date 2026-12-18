use super::*;
use crate::ui::empty_state::EmptyState;
use gpui::Div;

impl Home {
    pub(super) fn alert(&self, message: String, label: &'static str, view: ViewSettings) -> Div {
        let state = self.state.clone();
        EmptyState {
            message,
            label,
            theme: view.theme,
            focus: if label == "Reload Panorama" {
                &self.reload
            } else {
                &self.retry
            },
            active: view.active,
            keyboard: view.keyboard,
        }
        .render(move |_, _, cx| {
            state.update(cx, |state, cx| {
                if label == "Reload Panorama" {
                    state.reload(cx)
                } else {
                    state.load(false, cx)
                }
            });
        })
    }
}
