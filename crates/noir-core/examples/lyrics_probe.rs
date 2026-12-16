fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    assert_eq!(args.len(), 3, "title artist duration");
    match noir_core::lyrics::load(&args[0], &args[1], args[2].parse().unwrap()) {
        Ok(Some(lyrics)) => println!(
            "lyrics_found=true synced={} lines={}",
            lyrics.synced,
            lyrics.lines.len()
        ),
        Ok(None) => println!("lyrics_found=false"),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}
