//! What core 1 runs of the city: a tile a call, for a decoder that would
//! sleep. `neo_plate::hand` has the arrangement with core 0.

#![no_std]
#![no_main]

use core::arch::naked_asm;
use core::mem::offset_of;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

use neo_plate::hand::{ASK_AT, Ask, HAND_AT, Sheet, TOLD_AT, Told};
use neo_plate::{Lot, Plate, Tile};

const _: () = assert!(HAND_AT == 0x0001_D000);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

/// The entry: C's call, on a stack of its own. The decoder runs with its
/// interrupts masked, so nothing else needs the old one meanwhile.
///
/// # Safety
///
/// For a core-1 program's wait alone.
#[unsafe(naked)]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.entry")]
pub unsafe extern "C" fn hand() -> u32 {
    naked_asm!(
        "push {{r4, lr}}",
        "mov r4, sp",
        "ldr r0, ={ask}",
        "ldr r0, [r0, #{stack}]",
        "mov sp, r0",
        "bl {work}",
        "mov sp, r4",
        "pop {{r4, pc}}",
        ".ltorg",
        ask = const ASK_AT,
        stack = const offset_of!(Ask, stack),
        work = sym work,
    )
}

/// Draws the next tile, if there is one and a buffer for it: 1 if it did.
extern "C" fn work() -> u32 {
    let (ask, told) = (ASK_AT as *const Ask, TOLD_AT as *mut Told);
    // SAFETY: both blocks are there while a program runs, each word is
    // written by one core, and core 0 changes the frame only while `busy`
    // is 0 and `limit` keeps this from setting out on it again.
    unsafe {
        write_volatile(addr_of_mut!((*told).busy), 1);
        fence(Ordering::SeqCst);
        let did = one(ask, told);
        fence(Ordering::SeqCst);
        write_volatile(addr_of_mut!((*told).busy), 0);
        u32::from(did)
    }
}

#[inline(always)]
unsafe fn one(ask: *const Ask, told: *mut Told) -> bool {
    // SAFETY: as in `work`.
    unsafe {
        let limit = read_volatile(addr_of!((*ask).limit));
        if limit == 0 {
            return false;
        }
        fence(Ordering::SeqCst);
        let frame = read_volatile(addr_of!((*ask).frame));
        if read_volatile(addr_of!((*told).frame)) != frame {
            write_volatile(addr_of_mut!((*told).taken), 0);
            write_volatile(addr_of_mut!((*told).done), 0);
            fence(Ordering::SeqCst);
            write_volatile(addr_of_mut!((*told).frame), frame);
        }
        let n = read_volatile(addr_of!((*told).taken));
        let rooms = read_volatile(addr_of!((*ask).rooms));
        let freed = read_volatile(addr_of!((*ask).freed));
        if n >= limit || n - freed >= rooms {
            return false;
        }
        write_volatile(addr_of_mut!((*told).taken), n + 1);
        let sheet = &*((*ask).sheet as *const Sheet);
        let plate = &*((*ask).plate as *const Plate);
        let lots = core::array::from_fn(|i| {
            core::slice::from_raw_parts((*ask).lots[i] as *const Lot, sheet.lots(i))
        });
        let room = ((*ask).room as *mut Tile).add((n % rooms) as usize);
        sheet.draw(plate, lots, n, &mut *room);
        fence(Ordering::SeqCst);
        write_volatile(addr_of_mut!((*told).done), n + 1);
        true
    }
}
