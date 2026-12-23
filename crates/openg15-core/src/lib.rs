//! OpenG15 core: hardware-free logic shared by the service and the UI.

pub mod awcc;
pub mod backend;
pub mod backup;
pub mod controller;
pub mod curve;
#[cfg(not(windows))]
pub mod feature_linux;
#[cfg(any(windows, test))]
pub mod feature_windows;
pub mod features;
#[cfg(not(windows))]
mod frequency_linux;
pub mod ipc;
#[cfg(not(windows))]
pub mod linux;
#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod processes_windows;
pub mod profile;
pub mod rules;
pub mod storage;
#[cfg(windows)]
pub mod windows;

pub use controller::{Action, Controller, ControllerConfig, Event, Load, Mode};
pub use curve::{FanCurve, ModePolicy, noise_db};
pub use profile::ThermalProfile;
