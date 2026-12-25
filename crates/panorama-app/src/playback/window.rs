use crate::app_state::AppState;
use gpui::{App, Entity};

/// Close both producers before waiting. The party can send its goodbye while mpv exits.
pub fn begin_shutdown(state: &mut AppState) -> impl Future<Output = ()> + use<> {
    let first = !std::mem::replace(&mut state.closing, true);
    let party = state.party.live.take().and_then(|party| party.shutdown());
    let player = state
        .playback
        .host
        .as_ref()
        .filter(|_| first)
        .map(|host| host.shutdown());
    let test = state.diagnostics.test_host.take();
    let services = state.services.clone();
    async move {
        futures::join!(
            async {
                if let Some(task) = party {
                    let _ = task.await;
                }
            },
            async {
                if let Some(done) = player {
                    let _ = done.await;
                }
            },
            async {
                if let Some(test) = test {
                    test.close().await;
                }
            }
        );
        // Last, when nothing is left to save: the next launch then skips checking the database.
        if let Some(services) = services
            && let Some(store) = services.store.clone()
        {
            let _ = services.runtime.spawn_blocking(move || store.close()).await;
        }
    }
}

pub fn quit(state: Entity<AppState>, cx: &mut App) {
    if state.read(cx).closing {
        return;
    }
    let done = state.update(cx, |state, cx| {
        cx.notify();
        begin_shutdown(state)
    });
    cx.spawn(async move |cx| {
        wait_for_shutdown(done, |duration| cx.background_executor().timer(duration)).await;
        #[cfg(target_os = "macos")]
        crate::window_controls::native_quit::allow();
        cx.update(|cx| cx.quit());
    })
    .detach();
}

pub async fn wait_for_shutdown<F: std::future::Future<Output = ()>>(
    done: impl Future,
    timer: impl FnOnce(std::time::Duration) -> F,
) {
    let deadline = timer(std::time::Duration::from_secs(3));
    futures::pin_mut!(done, deadline);
    let _ = futures::future::select(done, deadline).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use std::time::Duration;

    #[tokio::test]
    async fn stuck_shutdown_releases_window_at_three_seconds() {
        let (_host, done) = tokio::sync::oneshot::channel::<()>();
        let (deadline, elapsed) = tokio::sync::oneshot::channel();
        let wait = wait_for_shutdown(done, |duration| {
            assert_eq!(duration, Duration::from_secs(3));
            elapsed.map(|_| ())
        });
        futures::pin_mut!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        deadline.send(()).unwrap();
        assert!(futures::poll!(&mut wait).is_ready());
    }

    #[tokio::test]
    async fn finished_shutdown_releases_window_before_deadline() {
        let (host, done) = tokio::sync::oneshot::channel();
        let wait = wait_for_shutdown(done, |_| futures::future::pending());
        futures::pin_mut!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        host.send(()).unwrap();
        assert!(futures::poll!(&mut wait).is_ready());
    }
}
