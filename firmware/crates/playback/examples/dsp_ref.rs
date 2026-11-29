//! Prints the EQ bands and the gain stage the player runs for a settings
//! file, a rate and a track's ReplayGain tags, as JSON, for
//! tests/test_play.py's own model of the filters.
//!
//! Usage: dsp_ref SETTINGS RATE [TRACK_GAIN_MDB TRACK_PEAK_MILLIONTHS]

use neo_playback::dsp::{Design, ReplayGain, replay_gain, times, to_q28};
use neo_playback::settings::Settings;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text = std::fs::read(&args[1]).expect("settings file");
    let rate: u32 = args[2].parse().expect("rate");
    let tags = match (args.get(3), args.get(4)) {
        (Some(g), Some(p)) => ReplayGain {
            track_gain: g.parse().ok(),
            track_peak: p.parse().ok(),
            ..ReplayGain::default()
        },
        _ => ReplayGain::default(),
    };
    let settings = Settings::parse(&text);
    let design = Design::new(&settings.eq, rate);
    let gain = to_q28(times(design.preamp, replay_gain(settings.rg, tags)));
    let bands: Vec<String> = design.bands[..design.active]
        .iter()
        .map(|b| format!("[{},{},{},{},{}]", b.b0, b.b1, b.b2, b.a1, b.a2))
        .collect();
    println!("{{\"gain\":{gain},\"bands\":[{}]}}", bands.join(","));
}
