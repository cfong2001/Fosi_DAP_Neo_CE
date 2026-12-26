//! USB device support for the Fosi DAP Neo.
//!
//! The controller is a Synopsys DesignWare HS OTG core at 0x60080000, used
//! as a device (ref/analysis/usb_msc.md, "The controller"). Stock powers it up
//! and down in module 0 and drives it from module 10, its USB device core;
//! module 12 is its mass storage class and module 11 its audio class.
//!
//! - [`power`]: clocks, resets and the PHY, and VBUS detect.
//! - [`otg`]: the core's registers: init, endpoints, packets through the
//!   shared transmit FIFO and the receive FIFO, without DMA.
//! - [`device`]: enumeration and control transfers on endpoint 0, and the
//!   [`device::Function`] trait a class implements: its descriptors, its
//!   requests and its endpoints' transfers.
//! - [`msc`]: the mass storage class, a Bulk-Only Transport SCSI target
//!   over a [`msc::Disk`].
//! - [`uac`]: the USB audio class 1 sound card, with asynchronous feedback.
//!
//! The driver is polled. Nothing enables the controller's interrupt line
//! (IRQ 5); a caller runs [`device::Device::poll`] in a loop, and a later
//! interrupt handler could call the same function. Endpoints take any of
//! the four transfer types and the device core knows nothing of mass
//! storage, so an isochronous audio function can sit beside it later.

#![no_std]

pub mod device;
pub mod msc;
pub mod otg;
pub mod power;
pub mod uac;

pub use device::{Device, Function, Setup};
pub use otg::{Kind, Speed, Usb};
