//! Local metadata checkpoint before replacing a UI/Core build; no network or credentials.
fn main() {
    let demo = std::env::args().skip(1).any(|arg| arg == "--demo");
    if demo {
        noir_ipc::use_demo_pipe();
    }
    let result = noir_ipc::request(&noir_domain::Request::PlaybackSnapshot)
        .ok()
        .filter(|snapshot| snapshot.failed == Some(false))
        .and_then(|snapshot| snapshot.playback)
        .filter(|playback| {
            !demo || (!playback.wave_supported && playback.playback_events_supported)
        })
        .and_then(|playback| serde_json::to_string_pretty(&playback).ok());
    match result {
        Some(json) => println!("{json}"),
        None => {
            eprintln!("Не удалось получить снимок воспроизведения Core.");
            std::process::exit(1);
        }
    }
}
