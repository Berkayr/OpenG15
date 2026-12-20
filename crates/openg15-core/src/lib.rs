//! OpenG15 core: hardware-free logic shared by the service and the UI.

pub mod controller;
pub mod curve;
pub mod ipc;
pub mod linux;
pub mod profile;
pub mod rules;

pub use controller::{Action, Controller, ControllerConfig, Event, Load, Mode};
pub use curve::{FanCurve, ModePolicy, noise_db};
pub use profile::ThermalProfile;
