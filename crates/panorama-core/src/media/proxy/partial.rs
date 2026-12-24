//! The answer to one range request, checked before and while its bytes are used.

use crate::media::{
    MediaError,
    fetch::{FetchResponse, MediaBody},
    range::validate_media_range,
};
use bytes::Bytes;
use futures::StreamExt;
use std::time::Duration;

/// A body that must hold exactly the bytes asked for, and keep arriving.
pub(super) struct Partial {
    body: MediaBody,
    left: u64,
    stall_timeout: Duration,
}

impl Partial {
    /// Takes only a 206 for `start..=end` of a file of `total` bytes, if that is known.
    pub(super) fn accept(
        response: FetchResponse,
        start: u64,
        end: u64,
        total: Option<u64>,
        stall_timeout: Duration,
    ) -> Result<Self, MediaError> {
        if response.status != 206 {
            return Err(if response.status == 200 {
                MediaError::Representation("Media representation changed")
            } else {
                MediaError::Status(response.status)
            });
        }
        let range = validate_media_range(&response.headers, start, end, total)?;
        Ok(Self {
            body: response.body,
            left: range.end - range.start + 1,
            stall_timeout,
        })
    }

    /// The next bytes, or `None` once every one has arrived and the response ended.
    pub(super) async fn next(&mut self) -> Result<Option<Bytes>, MediaError> {
        let next = tokio::time::timeout(self.stall_timeout, self.body.next())
            .await
            .map_err(|_| MediaError::Timeout)?;
        let Some(part) = next.transpose()? else {
            return if self.left == 0 {
                Ok(None)
            } else {
                Err(MediaError::Transport)
            };
        };
        self.left = self
            .left
            .checked_sub(part.len() as u64)
            .ok_or(MediaError::Representation("Overlong media range"))?;
        Ok(Some(part))
    }
}
