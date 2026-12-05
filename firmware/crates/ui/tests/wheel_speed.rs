//! The wheel's speed signal (`Gestures::wheel_speed`) and `list_steps`.

use neo_ui::input::{Button, FAST_MS, Gestures, Input, LONG_LIST, Raw, SLOW_MS, Speed, list_steps};

/// Feeds one detent `dir` at `at`; returns the input and the speed.
fn detent(g: &mut Gestures, dir: i8, at: u32) -> (Option<Input>, Speed) {
    let input = g.raw(Raw::Wheel(dir), at);
    (input, g.wheel_speed())
}

#[test]
fn speed_follows_the_time_between_detents() {
    let mut g = Gestures::default();
    assert_eq!(g.wheel_speed(), Speed::Slow);
    // 3 detents a second, then 6, then 20.
    let mut at = 10_000;
    let mut speeds = Vec::new();
    for gap in [333, 333, 166, 166, 50, 50, 50] {
        at += gap;
        speeds.push(detent(&mut g, 1, at).1);
    }
    use Speed::*;
    assert_eq!(speeds, [Slow, Slow, Medium, Medium, Fast, Fast, Fast]);
}

#[test]
fn the_first_detent_after_a_pause_or_a_turn_back_is_slow() {
    let mut g = Gestures::default();
    let mut at = 1_000;
    for _ in 0..5 {
        at += 40;
        detent(&mut g, 1, at);
    }
    assert_eq!(g.wheel_speed(), Speed::Fast);
    assert_eq!(detent(&mut g, -1, at + 40).1, Speed::Slow);
    assert_eq!(detent(&mut g, -1, at + 80).1, Speed::Fast);
    assert_eq!(detent(&mut g, -1, at + 80 + SLOW_MS).1, Speed::Slow);
}

#[test]
fn fast_holds_while_the_hand_wavers() {
    let mut g = Gestures::default();
    detent(&mut g, 1, 1_000);
    assert_eq!(detent(&mut g, 1, 1_000 + FAST_MS).1, Speed::Fast);
    // 10 a second keeps it fast; from slow it would be medium.
    assert_eq!(detent(&mut g, 1, 1_183).1, Speed::Fast);
    assert_eq!(detent(&mut g, 1, 1_400).1, Speed::Medium);
    assert_eq!(detent(&mut g, 1, 1_500).1, Speed::Medium);
}

#[test]
fn inputs_are_unchanged_by_speed() {
    let mut g = Gestures::default();
    assert_eq!(detent(&mut g, 1, 100).0, Some(Input::Wheel(1)));
    assert_eq!(detent(&mut g, 1, 110).0, Some(Input::Wheel(1)));
    assert_eq!(g.wheel_speed(), Speed::Fast);
    // Under OK's shift the speed is kept too.
    assert_eq!(g.raw(Raw::Down(Button::Ok), 120), None);
    assert_eq!(
        detent(&mut g, 1, 130),
        (Some(Input::Letter(1)), Speed::Fast)
    );
}

#[test]
fn many_detents_in_one_millisecond_say_nothing_about_speed() {
    // The simulator feeds `wheel 4` as one input, and a script may feed
    // several at one millisecond.
    let mut g = Gestures::default();
    detent(&mut g, 1, 0);
    assert_eq!(g.raw(Raw::Wheel(4), 0), Some(Input::Wheel(4)));
    assert_eq!(g.wheel_speed(), Speed::Slow);
    detent(&mut g, 1, 500);
    detent(&mut g, 1, 520);
    assert_eq!(detent(&mut g, 1, 520).1, Speed::Fast);
}

#[test]
fn only_long_lists_step_a_page() {
    assert_eq!(list_steps(1, Speed::Fast, LONG_LIST + 1, 7), 7);
    assert_eq!(list_steps(-2, Speed::Fast, 1_000, 7), -14);
    assert_eq!(list_steps(1, Speed::Fast, LONG_LIST, 7), 1);
    assert_eq!(list_steps(1, Speed::Medium, 1_000, 7), 1);
    assert_eq!(list_steps(-1, Speed::Slow, 1_000, 7), -1);
}
