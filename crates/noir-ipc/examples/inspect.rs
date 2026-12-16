use noir_domain::Request;
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let request = match args.get(1).map(String::as_str) {
        Some("collection") => Request::Collection { offset: 0 },
        Some("search") => Request::Search {
            query: "Noir Flow".into(),
            page: 0,
        },
        Some("playlists") => Request::Playlists,
        Some("ice") => Request::SetTheme {
            theme: "ice".into(),
        },
        Some("ruby") => Request::SetTheme {
            theme: "ruby".into(),
        },
        _ => Request::Snapshot,
    };
    match noir_ipc::request(&request) {
        Ok(snapshot) => println!(
            "tracks={} playlists={} next_page={} theme={} source={} status={}",
            snapshot.tracks.len(),
            snapshot.playlists.len(),
            snapshot.next_offset.is_some(),
            snapshot.theme,
            snapshot.source,
            snapshot.status
        ),
        Err(error) => {
            eprintln!(
                "Core недоступен или несовместим. kind={:?} os={:?}",
                error.kind(),
                error.raw_os_error()
            );
            std::process::exit(1);
        }
    }
}
