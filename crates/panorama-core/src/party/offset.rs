use super::protocol::MAX_POSITION;

/// How far a member's copy runs from the host's: `local = host + offset`. It lives on the
/// member's machine only. Whole milliseconds keep it finite and repeated steps exact.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct TimelineOffset(i32);

impl TimelineOffset {
    /// The furthest two copies may be set apart.
    pub const LIMIT_MS: i32 = 600_000;

    pub fn from_millis(millis: i32) -> Self {
        Self(millis.clamp(-Self::LIMIT_MS, Self::LIMIT_MS))
    }

    #[must_use]
    pub fn stepped(self, millis: i32) -> Self {
        Self::from_millis(self.0.saturating_add(millis))
    }

    pub fn millis(self) -> i32 {
        self.0
    }

    pub fn seconds(self) -> f64 {
        f64::from(self.0) / 1000.0
    }

    /// Where the host's `position` falls in this copy. It may lie before the copy starts or
    /// past its end.
    pub fn to_local(self, position: f64) -> f64 {
        position + self.seconds()
    }

    /// The host position of this copy's `position`, always one the protocol accepts.
    pub fn to_host(self, position: f64) -> f64 {
        (position - self.seconds()).clamp(0.0, MAX_POSITION)
    }
}
