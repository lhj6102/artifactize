use super::{Current, Currents, Read, Request, ScanStatus, Selection, Stage, view};
use crate::{Failure, browse::BranchKey};
use artifactize_core::monitor::live::Place;
use std::path::PathBuf;

fn empty() -> Current {
    Current::from_shape(vec![], vec![], Default::default())
}

fn request(currents: &Currents, place: &Place, read: Read) -> super::Fresh {
    let opening = currents.shown(place).ok().map(|shown| shown.opening);
    let Request::Run(fresh) = currents
        .request(place, PathBuf::from("fixture"), read, opening)
        .unwrap()
    else {
        panic!("expected a new request");
    };
    fresh
}

fn open(currents: &Currents, place: &Place) {
    let read = request(currents, place, Read::Shape);
    assert!(currents.publish(place, read.scan, empty()));
    assert!(currents.end(place, read.scan, None));
}

#[test]
fn opening_only_declares_and_progress_does_not_invalidate_the_graph() {
    let currents = Currents::default();
    let place = Place::Folder("repo".into());
    let branch = BranchKey::new(&place);
    open(&currents, &place);
    let opened = view(&currents, branch.clone()).unwrap();
    assert_eq!(opened.scan, ScanStatus::Scanned);
    assert!(opened.scanned_at.is_none());

    let checking = request(&currents, &place, Read::Status(Selection::All));
    let Request::Join(stage) = currents
        .request(
            &place,
            PathBuf::from("fixture"),
            Read::Status(Selection::All),
            Some(currents.shown(&place).unwrap().opening),
        )
        .unwrap()
    else {
        panic!("duplicate checks should share work");
    };
    assert_eq!(*stage.borrow(), Stage::Started);
    currents.progress(&place, checking.scan, 20);
    let working = view(&currents, branch.clone()).unwrap();
    assert_eq!(working.scan, ScanStatus::Scanning);
    assert_eq!(working.checking, Some(20));
    assert_eq!(working.revision, opened.revision);
    assert_eq!(working.declarations, opened.declarations);

    assert!(currents.end(&place, checking.scan, Some("fixture failure".into())));
    assert_eq!(
        view(&currents, branch).unwrap().scan,
        ScanStatus::Failed {
            reason: "fixture failure".into()
        }
    );
}

#[test]
fn a_cancelled_or_replaced_check_cannot_publish_and_only_one_outline_stays() {
    let currents = Currents::default();
    let first = Place::Folder("first".into());
    let second = Place::Folder("second".into());
    open(&currents, &first);
    let active = request(&currents, &first, Read::Status(Selection::All));
    currents.cancel(&first);
    assert!(active.token.is_cancelled());
    assert!(!currents.publish(&first, active.scan, empty()));
    assert!(currents.end(&first, active.scan, Some("cancelled".into())));
    assert_eq!(
        view(&currents, BranchKey::new(&first)).unwrap().scan,
        ScanStatus::Scanned
    );

    let active = request(&currents, &first, Read::Status(Selection::All));
    open(&currents, &second);
    assert!(active.token.is_cancelled());
    assert!(!currents.publish(&first, active.scan, empty()));
    assert!(currents.shown(&first).is_err());
    assert!(currents.shown(&second).is_ok());
}

#[test]
fn closing_current_releases_the_snapshot_and_rejects_an_in_flight_check() {
    let currents = Currents::default();
    let place = Place::Folder("repo".into());
    open(&currents, &place);
    let scan = request(&currents, &place, Read::Status(Selection::All));
    currents.close(&place);
    assert!(scan.token.is_cancelled());
    assert!(!currents.publish(&place, scan.scan, empty()));
    assert!(currents.shown(&place).is_err());
}

#[test]
fn closing_current_refuses_a_status_that_resolves_late() {
    let currents = Currents::default();
    let place = Place::Folder("repo".into());
    open(&currents, &place);
    // Capture the opening before workspace resolution; admit the request after it resolves.
    let opening = currents.shown(&place).unwrap().opening;
    let resolved = || {
        currents.request(
            &place,
            PathBuf::from("fixture"),
            Read::Status(Selection::All),
            Some(opening),
        )
    };

    currents.close(&place);
    assert!(matches!(resolved(), Err(Failure::Missing(_))));
    assert!(currents.shown(&place).is_err());

    open(&currents, &place);
    let active = request(&currents, &place, Read::Status(Selection::All));
    assert!(matches!(resolved(), Err(Failure::Missing(_))));
    assert!(!active.token.is_cancelled());
}

#[test]
fn refresh_and_full_status_keep_the_opening_ticket() {
    let currents = Currents::default();
    let place = Place::Folder("repo".into());
    open(&currents, &place);
    let opening = currents.shown(&place).unwrap().opening;
    let resolved = || {
        currents.request(
            &place,
            PathBuf::from("fixture"),
            Read::Status(Selection::All),
            Some(opening),
        )
    };

    open(&currents, &place);
    let Ok(Request::Run(scan)) = resolved() else {
        panic!("a refresh should not invalidate the request");
    };
    assert!(currents.publish(&place, scan.scan, empty()));
    assert!(currents.end(&place, scan.scan, None));
    assert!(matches!(resolved(), Ok(Request::Run(_))));
}

#[tokio::test]
async fn resetting_stops_the_old_graph_and_joins_its_owned_work() {
    let currents = Currents::default();
    let place = Place::Folder("repo".into());
    open(&currents, &place);
    let active = request(&currents, &place, Read::Status(Selection::All));
    let stopped = currents.stop();
    assert!(matches!(
        view(&currents, BranchKey::new(&place)),
        Err(Failure::Missing(_))
    ));
    assert!(active.token.is_cancelled());
    assert!(!currents.end(&place, active.scan, None));
    drop(active);
    stopped.await;
    assert!(currents.shown(&place).is_err());
}
