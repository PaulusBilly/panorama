//! Which control of the panels has the keyboard.
use super::{prefs_ui::SelectId, subtitles::Tab};
use crate::playback::subtitle_prefs::{Field, FontWeight};
use gpui::{App, FocusHandle, Window};
use panorama_core::party::ConnId;
use std::{cell::RefCell, collections::HashMap};

/// A control of the subtitle, settings, sources and party panels. One that acts on a person names
/// that person, so a focused button can never pass to whoever takes their place.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ControlId {
    StepDown(Field),
    StepUp(Field),
    /// A text colour preset, by its place in the row.
    Swatch(usize),
    CustomColor,
    Weight(FontWeight),
    SubtitleTab(Tab),
    Timing,
    Select(SelectId),
    /// Earlier, reset, later.
    AudioDelay(usize),
    Night,
    Boost,
    Passthrough,
    /// A codec the receiver may take.
    Receiver(&'static str),
    MonitorProfile,
    DisplaySync,
    Deinterlace,
    Clock,
    Stats,
    Discord,
    CopyPlay,
    CopyCancel,
    /// Start, rejoin or invite: whichever leads the party page, so the keyboard stays on it.
    PartyPrimary,
    PartyExit,
    /// The way out of a stall.
    PartyStall,
    PartyLetIn(ConnId),
    PartyTurnAway(ConnId),
    /// Four steps, then Reset.
    PartyOffset(usize),
    PartySound,
    PartySoundAgain,
    PartyFollowSubtitles,
    PartyFollowAudio,
    PartyNoWait,
    PartyPassOn,
    PartyNewCode,
    /// Host: the switch of the friend with this member id.
    PartyStream(u32),
    PartyWait,
    PartyThroughOne,
    PartyAnyoneControls,
    PartyLend,
    PartyFigures,
}

/// A handle for each control, made the first time the control is drawn.
#[derive(Default)]
pub struct ControlFocus(RefCell<HashMap<ControlId, FocusHandle>>);

impl ControlFocus {
    pub fn focus_handle(&self, id: ControlId, cx: &App) -> FocusHandle {
        let mut handles = self.0.borrow_mut();
        let handle = handles.entry(id).or_insert_with(|| cx.focus_handle());
        handle.clone()
    }

    pub fn focused(&self, window: &Window) -> Option<ControlId> {
        let handles = self.0.borrow();
        let mut handles = handles.iter();
        handles
            .find(|(_, handle)| handle.is_focused(window))
            .map(|(id, _)| *id)
    }

    /// Lets go of the controls that are gone for good.
    pub fn retain(&mut self, mut keep: impl FnMut(ControlId) -> bool) {
        self.0.get_mut().retain(|id, _| keep(*id));
    }
}
