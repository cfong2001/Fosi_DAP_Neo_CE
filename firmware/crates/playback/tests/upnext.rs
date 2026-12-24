//! The queue in the play order: "Play next" and "Add to queue", tracks
//! leaving it as the cursor passes them, the queue following the cursor
//! back, a new order getting it again, and the settings keeping it.

use neo_playback::settings::{MAX_BYTES, Path, QUEUE, Queued, Settings};
use neo_playback::upnext::{Order, UpNext};

/// A play order of library positions, at most `room` places.
struct Places {
    v: Vec<usize>,
    room: usize,
    tracks: usize,
}

impl Order for Places {
    fn insert(&mut self, at: usize, position: usize) -> bool {
        if self.v.len() == self.room || at > self.v.len() || position >= self.tracks {
            return false;
        }
        self.v.insert(at, position);
        true
    }
    fn remove(&mut self, at: usize) -> Option<usize> {
        (at < self.v.len()).then(|| self.v.remove(at))
    }
    fn rotate(&mut self, from: usize, to: usize, by: usize) {
        self.v[from..to].rotate_right(by);
    }
}

fn order(n: usize) -> Places {
    Places {
        v: (0..n).collect(),
        room: 100,
        tracks: 100,
    }
}

fn queued(q: &Queued) -> Vec<u16> {
    q.tracks().to_vec()
}

#[test]
fn play_next_and_add_to_queue_go_after_the_cursor_in_order() {
    let (mut o, mut q, mut u) = (order(6), Queued::EMPTY, UpNext::new());
    // The cursor at place 2 (position 2).
    assert!(!u.follow(&mut o, &mut q, 2));
    assert!(u.put(&mut o, &mut q, 50, false));
    assert!(u.put(&mut o, &mut q, 51, false));
    assert!(u.put(&mut o, &mut q, 60, true));
    assert_eq!(o.v, [0, 1, 2, 60, 50, 51, 3, 4, 5]);
    assert_eq!(queued(&q), [60, 50, 51]);
    assert_eq!(u.places(), 3..6);
    // The player moves on to place 3: 60 has played.
    assert!(!u.follow(&mut o, &mut q, 3));
    assert_eq!(queued(&q), [50, 51]);
    assert_eq!(u.places(), 4..6);
    // A skip of two: 50 and 51 are passed; the queue is empty.
    assert!(!u.follow(&mut o, &mut q, 6));
    assert!(q.is_empty());
    assert_eq!(u.places(), 7..7);
    // A track removed from the middle of the queue.
    assert!(u.put(&mut o, &mut q, 70, false));
    assert!(u.put(&mut o, &mut q, 71, false));
    assert!(u.put(&mut o, &mut q, 72, false));
    assert!(u.remove(&mut o, &mut q, 1));
    assert!(!u.remove(&mut o, &mut q, 2));
    assert_eq!(queued(&q), [70, 72]);
    assert_eq!(o.v, [0, 1, 2, 60, 50, 51, 3, 70, 72, 4, 5]);
}

#[test]
fn a_track_reached_leaves_the_queue_with_the_order_untouched() {
    let (mut o, mut q, mut u) = (order(4), Queued::EMPTY, UpNext::new());
    u.follow(&mut o, &mut q, 1);
    u.put(&mut o, &mut q, 40, false);
    u.put(&mut o, &mut q, 41, false);
    // A skip the player has not settled from yet: the cursor is on 40.
    u.passed(&mut q, 2);
    assert_eq!(queued(&q), [41]);
    assert_eq!(u.places(), 3..4);
    // Back before the queue: nothing leaves, nothing moves.
    u.passed(&mut q, 0);
    assert_eq!(queued(&q), [41]);
    assert_eq!(o.v, [0, 1, 40, 41, 2, 3]);
}

#[test]
fn the_queue_follows_the_cursor_back() {
    let (mut o, mut q, mut u) = (order(5), Queued::EMPTY, UpNext::new());
    u.follow(&mut o, &mut q, 3);
    u.put(&mut o, &mut q, 40, false);
    u.put(&mut o, &mut q, 41, false);
    assert_eq!(o.v, [0, 1, 2, 3, 40, 41, 4]);
    // Previous: the cursor at place 2; the queue moves before track 3.
    assert!(u.follow(&mut o, &mut q, 2));
    assert_eq!(o.v, [0, 1, 2, 40, 41, 3, 4]);
    assert_eq!(u.places(), 3..5);
    // Repeat all starts over at place 0.
    assert!(u.follow(&mut o, &mut q, 0));
    assert_eq!(o.v, [0, 40, 41, 1, 2, 3, 4]);
    assert!(!u.follow(&mut o, &mut q, 0));
    assert_eq!(queued(&q), [40, 41]);
}

#[test]
fn a_new_order_gets_the_queue_after_its_first_place() {
    let mut q = Queued::EMPTY;
    for p in [7, 99, 3, 120] {
        assert!(q.insert(q.len(), p));
    }
    let mut o = Places {
        v: vec![10, 11, 12],
        room: 5,
        tracks: 100,
    };
    let mut u = UpNext::new();
    // 120 is not a track of this index; the order has room for two.
    u.splice(&mut o, &mut q, 1, 100);
    assert_eq!(o.v, [10, 11, 7, 99, 12]);
    assert_eq!(queued(&q), [7, 99]);
    assert_eq!(u.places(), 2..4);
    assert!(!u.put(&mut o, &mut q, 5, true), "the order is full");
}

#[test]
fn the_queue_holds_at_most_its_limit() {
    let (mut o, mut q, mut u) = (order(1), Queued::EMPTY, UpNext::new());
    o.room = 1000;
    u.follow(&mut o, &mut q, 0);
    for p in 0..QUEUE {
        assert!(u.put(&mut o, &mut q, p, false));
    }
    assert!(!u.put(&mut o, &mut q, 0, true));
    assert_eq!(o.v.len(), 1 + QUEUE);
}

#[test]
fn the_settings_keep_the_queue_and_cut_it_to_fit() {
    let mut s = Settings::default();
    s.queue.index = 0xDEAD_BEEF;
    for p in [5, 0, 65534] {
        s.queue.insert(s.queue.len(), p);
    }
    let mut text = [0u8; MAX_BYTES];
    let n = s.write(&mut text).unwrap();
    let body = std::str::from_utf8(&text[..n]).unwrap();
    assert!(body.ends_with("queue 3735928559 5 0 65534\n"), "{body}");
    assert_eq!(Settings::parse(&text), s);
    // Three paths of 384 bytes leave room for part of a full queue: the
    // settings still fit, and the queue keeps its head.
    let long = "/".to_string() + &"x".repeat(383);
    s.last = Path::new(&long);
    s.playlist = Path::new(&long);
    s.order_first = Path::new(&long);
    s.eq.gains = [-120; 31];
    s.queue.clear();
    for p in 0..QUEUE as u16 {
        s.queue.insert(s.queue.len(), 60_000 + p);
    }
    let n = s.write(&mut text).unwrap();
    let back = Settings::parse(&text[..n]);
    assert_eq!(back.last, s.last);
    let kept = back.queue.tracks();
    assert!(!kept.is_empty() && kept.len() <= QUEUE);
    assert_eq!(kept, &s.queue.tracks()[..kept.len()]);
    // No queue line: an empty queue.
    assert!(Settings::parse(b"neo-settings 1\n").queue.is_empty());
}

#[test]
fn a_track_up_next_plays_now_and_the_queue_after_it() {
    let make = || {
        let (mut o, mut q, mut u) = (order(8), Queued::EMPTY, UpNext::new());
        u.follow(&mut o, &mut q, 1);
        for p in [50, 51, 52] {
            assert!(u.put(&mut o, &mut q, p, false));
        }
        (o, q, u)
    };
    // The order: 0 1 | 50 51 52 | 2 3 4 5 6 7. Place 4 after the cursor
    // is 3: 2 is skipped over, the queue stays next.
    let (mut o, mut q, mut u) = make();
    let place = u.ahead(&mut o, &mut q, 4);
    assert_eq!(o.v[place], 3);
    assert_eq!(o.v, [0, 1, 2, 3, 50, 51, 52, 4, 5, 6, 7]);
    assert!(!u.follow(&mut o, &mut q, place));
    assert_eq!(q.tracks(), [50, 51, 52]);
    // A queued one goes before the others.
    let (mut o, mut q, mut u) = make();
    let place = u.ahead(&mut o, &mut q, 2);
    assert_eq!(o.v, [0, 1, 52, 50, 51, 2, 3, 4, 5, 6, 7]);
    assert!(!u.follow(&mut o, &mut q, place));
    assert_eq!((o.v[place], q.tracks()), (52, &[50, 51][..]));
    assert_eq!(o.v[u.places()], [50, 51]);
}
