//! Explicit live metadata probe; never plays audio or sends listening events.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if !std::env::args().any(|arg| arg == "--live") {
        return Err("Use --live to permit two wave metadata requests.".into());
    }
    let (_, token) = noir_windows::TokenStore::yandex()?
        .session()?
        .ok_or("Sign in first.")?;
    let mut session = noir_yandex::WaveSession::new([0; 3]);
    let mut seen = std::collections::HashSet::new();
    for batch in 1..=2 {
        let tracks = noir_yandex::YandexProvider::my_wave(&token, None, Some(&mut session))?.tracks;
        let count = tracks.len();
        for track in tracks {
            if !seen.insert(track.id) {
                return Err("Repeated track in the wave probe.".into());
            }
        }
        println!("Wave batch {batch}: {count} unique tracks; metadata only.");
    }
    Ok(())
}
