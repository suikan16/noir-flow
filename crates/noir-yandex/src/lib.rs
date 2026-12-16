//! Yandex-specific integration. External library types stay inside this crate.
mod artwork;
mod device_auth;
mod playback;
mod probe;
mod provider;
mod stream_probe;
pub use playback::open_track;

pub use device_auth::{probe_with_device_auth, verified_login};
pub use provider::{WaveBatch, WaveEvent, WaveSession, YandexProvider};

pub use probe::{Check, CheckStatus, ProbeError, ProbeOptions, ProbeReport, probe};
