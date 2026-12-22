//! Pure logic for the Fosi DAP Neo firmware. Nothing here touches hardware,
//! so every module builds and tests on the host.

#![no_std]

pub mod calendar;
pub mod sort;
pub mod spectrum;
pub mod tile;
