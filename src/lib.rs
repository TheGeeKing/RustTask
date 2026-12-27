//! Data collection and process-tree logic behind the RustTask window.
#[cfg(not(all(windows, target_pointer_width = "64")))]
compile_error!("RustTask supports 64-bit Windows only");

pub mod autostart;
pub mod control;
pub mod gpu;
pub mod hardware;
pub mod model;
mod pdh;
pub mod power;
pub mod settings;
pub mod startup;
pub mod sys;
pub mod update;
