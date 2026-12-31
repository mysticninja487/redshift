//! Redshift core: everything except the window.
//!
//! The Tauri shell in `src-tauri` is a thin layer over this crate, so all of the audio, library and
//! lyrics logic can be built and tested without a GUI.

pub mod app;
pub mod decode;
pub mod dsp;
pub mod engine;
pub mod error;
pub mod exclude;
pub mod fonts;
pub mod genres;
pub mod history;
pub mod insights;
pub mod library;
pub mod lyrics;
pub mod meta;
pub mod net;
pub mod open;
pub mod playlist_import;
pub mod playlists;
pub mod presence;
pub mod queue;
pub mod radio;
pub mod resolve;
pub mod stats;
pub mod tags;
pub mod thumb;
pub mod util;
pub mod waveform;

pub use error::{Error, Result};
