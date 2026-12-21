//! Explicit read-only check. Never prints IDs, URLs, titles, or credentials.
use noir_domain::{MusicProvider, SearchCategory};
use noir_windows::TokenStore;
use noir_yandex::YandexProvider;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    if !std::env::args().any(|arg| arg == "--live") {
        return Err("Network disabled; pass --live for a read-only cover check.".into());
    }
    let token = TokenStore::yandex()
        .map_err(|_| "Credential store unavailable")?
        .load()
        .map_err(|_| "Credential store unavailable")?
        .ok_or("No saved account")?;
    let mut provider = YandexProvider::connect(&token).await.map_err(|e| e.0)?;
    let playlists = provider.playlists().await.map_err(|e| e.0)?;
    let mut loaded = 0;
    let mut min_edge = u32::MAX;
    for playlist in playlists.iter().take(12) {
        if let Some(bytes) = provider
            .artwork(&playlist.id, SearchCategory::Playlists)
            .await
            .map_err(|e| e.0)?
        {
            let image = image::load_from_memory(&bytes).map_err(|_| "Invalid cover image")?;
            if image.width() == 0
                || image.height() == 0
                || image.width() > 512
                || image.height() > 512
            {
                return Err("Invalid image dimensions".into());
            }
            min_edge = min_edge.min(image.width().min(image.height()));
            loaded += 1;
        }
    }
    println!("READ_ONLY_PLAYLIST_COVERS_OK loaded={loaded} min_edge={min_edge}");
    if loaded == 0 {
        return Err("No playlist covers available".into());
    }
    Ok(())
}
