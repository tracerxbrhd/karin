// SPDX-License-Identifier: GPL-3.0-or-later
//! Transport credentials with the optional platform Device Flow adapter.

pub use kore::session::AccessToken;

#[cfg(feature = "experimental-device-auth")]
mod device;
#[cfg(feature = "experimental-device-auth")]
pub use device::{DeviceAuthClient, DeviceChallenge, DevicePoll, SessionError};
