//! Read-only catalogue check using Noir Flow's own saved credential; prints counts only.
use noir_domain::SearchCategory;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if std::env::args().nth(1).as_deref() != Some("--live") {
        eprintln!("Use --live for a read-only catalogue check.");
        std::process::exit(2);
    }
    if let Err(error) = check().await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
async fn check() -> Result<(), Box<dyn std::error::Error>> {
    let token = noir_windows::TokenStore::yandex()?
        .load()?
        .ok_or("Saved Noir Flow login is absent.")?;
    let mut provider = noir_yandex::YandexProvider::connect(&token).await?;
    if std::env::args().nth(2).as_deref() == Some("--entity-artwork") {
        let page = provider
            .search_catalog("Кино", SearchCategory::All, 0)
            .await?;
        let entities = [
            (
                "album",
                SearchCategory::Albums,
                page.albums.first().map(|album| album.id.clone()),
            ),
            (
                "artist",
                SearchCategory::Artists,
                page.artists.first().map(|artist| artist.id.clone()),
            ),
            (
                "playlist",
                SearchCategory::Playlists,
                page.playlists.first().map(|playlist| playlist.id.clone()),
            ),
        ];
        for (label, category, id) in entities {
            if let Some(id) = id {
                let bytes = provider.artwork(&id, category).await?;
                println!(
                    "{label} artwork: present={}, bytes={}",
                    bytes.is_some(),
                    bytes.as_ref().map_or(0, Vec::len)
                );
            }
        }
        return Ok(());
    }
    if std::env::args().nth(2).as_deref() == Some("--saved-catalog") {
        let albums = provider.saved_catalog(SearchCategory::Albums, 0).await?;
        println!(
            "saved albums: {}, more={}",
            albums.albums.len(),
            albums.next_page.is_some()
        );
        let artists = provider.saved_catalog(SearchCategory::Artists, 0).await?;
        println!(
            "saved artists: {}, more={}",
            artists.artists.len(),
            artists.next_page.is_some()
        );
        return Ok(());
    }
    if std::env::args().nth(2).as_deref() == Some("--artist-schema") {
        let page = provider
            .search_catalog("Big Baby Tape", SearchCategory::Artists, 0)
            .await?;
        let artist = page.artists.first().ok_or("No artist search result.")?;
        let page = provider.artist_page(&artist.id).await?;
        println!(
            "artist: tracks={}, albums={}, related={}",
            page.tracks.len(),
            page.albums.len(),
            page.artists.len().saturating_sub(1)
        );
        return Ok(());
    }
    let page = provider
        .search_catalog("Кино", SearchCategory::All, 0)
        .await?;
    println!(
        "search: tracks={}, albums={}, artists={}, playlists={}",
        page.tracks.len(),
        page.albums.len(),
        page.artists.len(),
        page.playlists.len()
    );
    if let Some(album) = page.albums.first() {
        let (_, tracks) = provider.album_page(&album.id, 0).await?;
        println!(
            "album: tracks={}, more={}",
            tracks.items.len(),
            tracks.next_offset.is_some()
        );
    }
    if let Some(artist) = page.artists.first() {
        let page = provider.artist_page(&artist.id).await?;
        println!(
            "artist: tracks={}, albums={}, related={}",
            page.tracks.len(),
            page.albums.len(),
            page.artists.len().saturating_sub(1)
        );
    }
    Ok(())
}
