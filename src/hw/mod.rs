//! Hardware access. Everything here talks to the devices directly and needs no root: the
//! liquidctl udev rules give the logged-in user access to NZXT's HID and USB nodes, and
//! `motherboard-fans.sh` and `motherboard-lights.sh` do the same for the motherboard.

pub mod board;
pub mod hid;
pub mod kraken;
pub mod lights;
pub mod mystic;
pub mod sensors;

#[cfg(test)]
mod live_tests;
