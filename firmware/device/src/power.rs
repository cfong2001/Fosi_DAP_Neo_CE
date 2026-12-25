//! Clock profiles chosen from what the player does, and the thread's doze
//! while the screen is off (DESIGN.md, "Power").
//!
//! Each pass the thread picks the slowest of stock's profiles
//! (`clock::PROFILES`) that gives core 1 its stream's worst case with
//! headroom (`clock::calc_need_hz`) and, while the screen is in use, a
//! cover decodes or the library comes up, the system core at stock's top
//! clock. A change waits for core 1 to sleep at a hold (`Link::hold`),
//! then runs in the `power` overlay inside the engine lock, so no card,
//! I2C or panel transfer is under way: every divider is first set for the
//! faster of the two profiles, the PLL changes just after a refill and a
//! tick with interrupts masked, then every divider is set for the new
//! clocks. The I2S clock comes from the codec PLL, which no profile
//! touches, so the sound goes on through it.

use core::sync::atomic::{AtomicBool, Ordering};

use neo_hal::backlight::Backlight;
use neo_hal::clock::{self, PROFILES};
use neo_hal::panel::Panel;
use neo_hal::{i2c, mmc};
use neo_hal_regs::{Bus, mmio, syst};

use crate::board::{self, Board};
use crate::output::{LIVE, REFILLS};
use crate::with_player;

/// Input within this long keeps the system core fast while the screen
/// is lit.
pub const FAST_MS: u32 = 2000;
/// The longest wait for a refill: the longest half of the ring is 2.9 ms.
const REFILL_WAIT_MS: u32 = 4;
/// While the thread dozes it runs a pass this often, and SysTick pends
/// the keys and the engine every `DOZE_KEYS_MS` instead of every tick:
/// OK and power then count after 12 ms, Vol+ and Vol- after 8, and the
/// engine tops up 20 ms of staged sound every 4.
pub const DOZE_PASS_MS: u32 = 16;
pub const DOZE_KEYS_MS: u32 = 4;
/// Set while the thread dozes (`doze` in main.rs).
pub static DOZING: AtomicBool = AtomicBool::new(false);

crate::overlay! {
    /// The change itself: run only when the profile changes.
    static OVERLAY: Table = "power", Table { change };
}

struct Table {
    change: fn(&mut Board, &Panel, &mut Backlight, usize, usize),
}

/// The thread's: the index in `PROFILES` of the clocks the cores run at.
pub struct Power(pub usize);

impl Power {
    /// Moves to the profile for now, once core 1 holds for it; until
    /// then it asks again each pass. `least`: the lowest profile allowed.
    /// `bands`: what core 1's filters cost, in EQ bands. True when the cores run at the
    /// profile wanted.
    #[inline(never)]
    pub fn step(
        &mut self,
        bus: &mut Board,
        panel: &Panel,
        light: &mut Backlight,
        least: usize,
        playing: bool,
        bands: usize,
    ) -> bool {
        let from = self.0;
        let (want, held) = with_player(|p| {
            let link = &mut p.core1_mut().link;
            let (calc_hz, least) = match link.decoding() {
                // A resume from the crystal reads a track above 48 kHz too
                // slowly for the light and the keys.
                Some((_, format)) if !playing && format.rate > 48_000 => (0, least.max(1)),
                _ if !playing => (0, least),
                Some((codecs, format)) => {
                    (clock::calc_need_hz(codecs, format, bands as u32), least)
                }
                // Between streams: no slower.
                None => (0, least.max(from)),
            };
            let want = clock::pick(least, calc_hz);
            if want == from {
                link.release();
                return (want, false);
            }
            (want, link.hold())
        });
        if want == from {
            return true;
        }
        if held {
            if OVERLAY
                .call(|t| (t.change)(bus, panel, light, from, want))
                .is_some()
            {
                self.0 = want;
            }
            with_player(|p| p.core1_mut().link.release());
        }
        false
    }
}

/// Changes from `PROFILES[from]` to `PROFILES[to]` with core 1 held.
fn change(bus: &mut Board, panel: &Panel, light: &mut Backlight, from: usize, to: usize) {
    let profile = PROFILES[to];
    let (from, next) = (PROFILES[from].clocks(), profile.clocks());
    neo_rt::engine(|| {
        // Every divider safe at both clocks: set for the faster.
        retime(
            bus,
            panel,
            from.system_hz.max(next.system_hz),
            from.pclk_hz.max(next.pclk_hz),
            // The crystal runs at both ends of a change to or from it.
            if from.pll_hz.min(next.pll_hz) == clock::CRYSTAL_HZ {
                clock::CRYSTAL_HZ
            } else {
                from.pll_hz.max(next.pll_hz)
            },
        );
        let refills = REFILLS.load(Ordering::Acquire);
        let at = board::now_ms();
        while LIVE.load(Ordering::Acquire)
            && REFILLS.load(Ordering::Acquire) == refills
            && board::now_ms().wrapping_sub(at) < REFILL_WAIT_MS
        {
            mmio::wait_for_interrupt();
        }
        // Just after a tick, so SysTick starts again losing only the
        // change itself.
        let at = board::now_ms();
        while board::now_ms() == at {
            mmio::wait_for_interrupt();
        }
        neo_rt::critical(|| {
            clock::apply(bus, profile);
            bus.write(syst::RVR, next.system_hz / 1000 - 1);
            bus.write(syst::CVR, 0);
        });
        retime(bus, panel, next.system_hz, next.pclk_hz, next.pll_hz);
        light.retime(bus, next.pclk_hz, board::now_ms());
    });
}

fn retime(bus: &mut Board, panel: &Panel, system_hz: u32, pclk_hz: u32, pll_hz: u32) {
    panel.retime(bus, system_hz);
    i2c::retime(bus, pclk_hz);
    mmc::retime(bus, pll_hz);
}
