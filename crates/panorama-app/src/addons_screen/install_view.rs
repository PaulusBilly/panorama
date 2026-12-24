//! "Install from a link": the input, its error line and the confirmation preview.
use super::{
    Addons, Slot,
    model::{InstallFlow, PreviewCard, error_copy},
    widgets::{View, logo, tnum},
};
use crate::theme::space;

use crate::{
    a11y,
    button::Button,
    image_cache::CachedImage,
    theme::{Typography, motion::*},
    ui,
};
use gpui::{Context, Div, Window, canvas, div, prelude::*, px, svg};
use gpui_component::input::Input;
use std::time::Instant;
use url::Url;

impl Addons {
    pub(super) fn logo_image(
        &mut self,
        url: Option<&Url>,
        size: f32,
        view: View,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<CachedImage> {
        let url = url.filter(|_| view.active)?;
        let services = self.state.read(cx).services.clone()?;
        let scale = window.scale_factor();
        if self.images.update(cx, |images, _| {
            images.failed(url.as_str(), (size, size), scale)
        }) {
            return None;
        }
        self.images.update(cx, |images, cx| {
            images.request(url.as_str(), (size, size), &services, window, cx)
        })
    }

    pub(super) fn install_section(
        &mut self,
        view: View,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let now = Instant::now();
        let previewing = matches!(self.flow, InstallFlow::Previewing { .. });
        let preview_focus = self.handle(Slot::Preview, cx);
        let input_focus = gpui::Focusable::focus_handle(&self.input, cx);
        let focused = input_focus.is_focused(window);
        let empty = self.input.read(cx).value().trim().is_empty();
        let disabled = empty
            || matches!(
                self.flow,
                InstallFlow::Preview { .. } | InstallFlow::Installing { .. }
            );
        let trigger = if disabled {
            Button::glass("addon-preview", "Preview")
        } else {
            Button::primary(
                "addon-preview",
                if previewing { "Checking" } else { "Preview" },
            )
        }
        .compact()
        .disabled(disabled)
        .busy(previewing)
        .reduced_motion(view.reduced)
        .focus(&preview_focus, view.keyboard)
        .tab_stop(view.active)
        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)));
        let failed = matches!(self.flow, InstallFlow::Failed(_));
        let input = ui::field::frame(focused, failed)
            .child(
                svg()
                    .path("link.svg")
                    .size(px(20.))
                    .flex_none()
                    .text_color(theme.ink_muted),
            )
            .child(div().flex_1().min_w_0().child(ui::field::input(
                Input::new(&self.input).aria_label("Addon link"),
            )))
            .child(trigger);
        let mut section = div().mt(space::XL).child(input);
        if let InstallFlow::Failed(error) = &self.flow {
            section = section.child(ui::field::error("addon-error", error_copy(error)));
        }
        if let Some(text) = self.notice.clone() {
            section = section
                .child(
                    div()
                        .mt(space::SM)
                        .label()
                        .text_color(theme.ink)
                        .child(text.clone()),
                )
                .child(a11y::status("addon-status", text));
        }
        let card = match &self.flow {
            InstallFlow::Preview { card, .. } | InstallFlow::Installing { card } => {
                Some(card.clone())
            }
            _ => None,
        };
        if let Some(card) = &card {
            self.shown = Some(card.clone());
        }
        self.reveal.retarget(
            if card.is_some() { 1.0 } else { 0.0 },
            DURATION_STANDARD,
            Some(EASE_EDITORIAL),
            now,
        );
        let progress = self.reveal.value(now, view.reduced);
        if card.is_none() && progress <= 0.0 {
            self.shown = None;
        }
        match self.shown.clone() {
            Some(card) => section.child(self.preview_block(card, progress, view, window, cx)),
            None => section,
        }
    }

    fn preview_block(
        &mut self,
        card: PreviewCard,
        progress: f32,
        view: View,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let installing = matches!(self.flow, InstallFlow::Installing { .. });
        let image = self.logo_image(card.logo.as_ref(), 64.0, view, window, cx);
        let labels: Vec<String> = card
            .capabilities
            .iter()
            .map(|capability| capability.label().to_owned())
            .collect();
        let types = card.types.clone();
        let details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .title()
                    .text_color(theme.ink)
                    .truncate()
                    .child(card.name.clone()),
            )
            .child(
                div()
                    .label()
                    .font_features(tnum())
                    .text_color(theme.ink_muted)
                    .child(format!("Version {}", card.version)),
            )
            .when_some(card.description.clone(), |column, text| {
                column.child(
                    div()
                        .mt(space::MD)
                        .body()
                        .text_color(theme.ink)
                        .max_w(px(590.0))
                        .line_clamp(4)
                        .child(text),
                )
            })
            .child(
                div()
                    .mt(space::MD)
                    .flex()
                    .flex_wrap()
                    .gap_x(space::LG)
                    .label()
                    .text_color(theme.ink_muted)
                    .children(labels)
                    .children(types),
            );
        let block = div()
            .p(space::LG)
            .bg(theme.surface)
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .gap(space::LG)
                    .child(logo(64.0, &card.name, image, true, theme))
                    .child(details),
            )
            .children(consequence(&card).map(|text| {
                div()
                    .mt(space::LG)
                    .body()
                    .text_color(theme.ink)
                    .max_w(px(590.0))
                    .child(text)
            }))
            .child(
                div()
                    .mt(space::XL)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(space::MD)
                    .children(self.install_buttons(&card, installing, view, cx))
                    .when(!installing, |row| {
                        let focus = self.handle(Slot::Cancel, cx);
                        row.child(
                            Button::glass("addon-cancel", "Cancel")
                                .compact()
                                .focus(&focus, view.keyboard)
                                .tab_stop(view.active)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_preview(cx))),
                        )
                    }),
            );
        let measured = self.measured.clone();
        let natural = measured.get();
        div()
            // design-system: the room opens as the row fades in
            .mt(px(10.0 * progress))
            .overflow_hidden()
            .opacity(progress)
            .when(progress < 1.0 && natural > 0.0, |wrapper| {
                wrapper.h(px(natural * progress))
            })
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        canvas(
                            move |bounds, _, _| measured.set(f32::from(bounds.size.height)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(block),
            )
    }

    /// What the preview offers: Install, with Keep both beside it when it would replace an
    /// addon, or the setup page while the addon can't work without one.
    fn install_buttons(
        &mut self,
        card: &PreviewCard,
        installing: bool,
        view: View,
        cx: &mut Context<Self>,
    ) -> Vec<Button> {
        if card.needs_setup {
            let focus = self.handle(Slot::Setup, cx);
            return (card.setup.is_some())
                .then(|| {
                    Button::primary("addon-setup", "Open setup page")
                        .compact()
                        .focus(&focus, view.keyboard)
                        .tab_stop(view.active)
                        .on_click(cx.listener(|this, _, window, cx| this.open_setup(window, cx)))
                })
                .into_iter()
                .collect();
        }
        let focus = self.handle(Slot::Install, cx);
        let label = match (installing, &card.replaces) {
            (true, _) => "Installing",
            (false, Some(_)) => "Replace addon",
            (false, None) => "Install addon",
        };
        let install = Button::primary("addon-install", label)
            .compact()
            .busy(installing)
            .reduced_motion(view.reduced)
            .focus(&focus, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(|this, _, _, cx| this.confirm_install(false, cx)));
        let mut buttons = vec![install];
        if card.replaces.is_some() && !installing {
            let focus = self.handle(Slot::KeepBoth, cx);
            buttons.push(
                Button::glass("addon-keep-both", "Keep both")
                    .compact()
                    .focus(&focus, view.keyboard)
                    .tab_stop(view.active)
                    .on_click(cx.listener(|this, _, window, cx| {
                        // This button goes while installing; the one that says so stays.
                        this.handle(Slot::Install, cx).focus(window, cx);
                        this.confirm_install(true, cx);
                    })),
            );
        }
        buttons
    }
}

/// What installing would do that the preview doesn't show, or what has to happen first.
fn consequence(card: &PreviewCard) -> Option<String> {
    if card.needs_setup {
        return Some(if card.setup.is_some() {
            "This addon needs setting up first. Finish on its setup page, then paste the link it gives you here.".into()
        } else {
            "This addon needs setting up first. Finish on the addon’s own website, then paste the link it gives you here.".into()
        });
    }
    card.replaces
        .as_ref()
        .map(|name| format!("Replaces your installed {name}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_says_what_it_replaces_and_what_comes_first() {
        let mut card = super::super::fixture::preview_card();
        assert_eq!(consequence(&card), None);
        card.replaces = Some("AIOStreams".into());
        assert_eq!(
            consequence(&card).as_deref(),
            Some("Replaces your installed AIOStreams.")
        );
        card.needs_setup = true;
        let without_page = consequence(&card).unwrap();
        assert!(without_page.contains("paste the link"));
        card.setup = Url::parse("https://aio.example/configure").ok();
        let with_page = consequence(&card).unwrap();
        assert!(with_page.contains("setup page") && with_page != without_page);
    }
}
