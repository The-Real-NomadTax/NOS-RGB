//! Hardware access. Everything here talks to the devices directly and needs no root: the
//! liquidctl udev rules give the logged-in user access to NZXT's HID and USB nodes, and
//! `motherboard-fans.sh` and `motherboard-lights.sh` do the same for the motherboard,
//! `headset-lights.sh`, `mouse.sh` and `keyboard.sh` for what is on the desk, and ddcutil's rules for the graphics card.

pub mod board;
pub mod gpu;
pub mod headset;
pub mod hid;
pub mod hidpp;
pub mod keyboard;
pub mod kraken;
pub mod lights;
pub mod mouse;
pub mod mystic;
pub mod sensors;

#[cfg(test)]
mod live_tests;
