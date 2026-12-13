//! Passing an answer on must not copy its rows. Alone in its file, since the counter is
//! process-wide.
use futures::{FutureExt, StreamExt};
use lookup_bench::{
    Task,
    addons::{Kind, StreamsEvent},
    cache::{Lookups, Shared},
    payload::{ROWS, groups},
    source_lookup::access::{Current, PAGE_TTL},
    stats::{Counting, allocations},
};
use std::{hint::black_box, sync::Arc};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Bytes `work` allocates.
fn allocated(work: impl FnOnce()) -> u64 {
    let before = allocations().1;
    work();
    allocations().1 - before
}

#[test]
fn live_and_cached_plays_share_one_copy_of_the_rows() {
    let answer = Arc::new(groups("tt1", &ROWS));
    let one_copy = allocated(|| drop(black_box(answer.to_vec())));
    assert!(one_copy > 300 * 1024, "{one_copy} B");

    let film = (Kind::Movie, "tt1".to_owned());
    let mut lookups = Current::default();
    let mut token = 0;
    lookups.ensure(&film, false, PAGE_TTL, true, |started| {
        token = started;
        Task::ready(())
    });
    let mut plays: Vec<_> = (0..10).map(|_| lookups.follow(&film).unwrap()).collect();
    let live = allocated(|| {
        lookups.apply(&film, token, StreamsEvent::Groups(Arc::clone(&answer)));
        for play in &mut plays {
            let event = play.next().now_or_never().flatten();
            assert!(matches!(event, Some(Shared::Groups(rows)) if Arc::ptr_eq(&rows, &answer)));
        }
    });
    lookups.finish(&film, token);
    let cached = allocated(|| {
        let event = lookups.follow(&film).unwrap().next().now_or_never();
        assert!(
            matches!(event.flatten(), Some(Shared::Groups(rows)) if Arc::ptr_eq(&rows, &answer))
        );
    });
    println!("one copy {one_copy} B, 10 live plays {live} B, 1 cached play {cached} B");
    // Queue nodes only: far below one addon's rows, let alone all of them.
    assert!(live < 16 * 1024, "{live} B");
    assert!(cached < 4 * 1024, "{cached} B");
}
