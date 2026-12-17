use super::*;
use std::{future::poll_fn, task::Poll};

#[tokio::test]
async fn a_refresh_after_invalidation_does_not_reuse_an_in_flight_page() {
    let searches = Searches::default();
    let finish = tokio::sync::Notify::new();
    let mut stale = std::pin::pin!(searches.read("waiting".into(), 0, async {
        finish.notified().await;
        Ok(ReviewPage {
            reviews: vec![],
            next: Some(1),
        })
    }));
    poll_fn(|cx| {
        assert!(stale.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    searches.invalidate();
    let mut fresh = std::pin::pin!(searches.read("waiting".into(), 0, async {
        Ok(ReviewPage {
            reviews: vec![],
            next: None,
        })
    }));
    // The reader serializes database reads, so the fresh read must queue while the
    // stale one is held. Admitting it here makes an incorrect shared result observable.
    poll_fn(|cx| {
        assert!(fresh.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    finish.notify_one();
    let (stale, fresh) = tokio::join!(stale, fresh);
    assert_eq!(stale.unwrap().next, Some(1));
    assert_eq!(fresh.unwrap().next, None);
}

#[tokio::test]
async fn overlapping_searches_share_one_read_but_a_later_search_reads_again() {
    let searches = Searches::default();
    let finish = tokio::sync::Notify::new();
    let mut first = std::pin::pin!(searches.read("waiting".into(), 0, async {
        finish.notified().await;
        Ok(ReviewPage {
            reviews: vec![],
            next: Some(1),
        })
    }));
    let mut second =
        std::pin::pin!(searches.read("waiting".into(), 0, async { panic!("overlapping read") }));
    poll_fn(|cx| {
        assert!(first.as_mut().poll(cx).is_pending());
        assert!(second.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    finish.notify_one();
    let (a, b) = tokio::join!(first, second);
    assert_eq!(a.unwrap().next, Some(1));
    assert_eq!(b.unwrap().next, Some(1));
    let later = searches
        .read("waiting".into(), 0, async {
            Ok(ReviewPage {
                reviews: vec![],
                next: None,
            })
        })
        .await
        .unwrap();
    assert_eq!(later.next, None);
}
