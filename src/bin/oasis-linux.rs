//! Runner headless Oasis untuk Linux (Fase 4, tanpa GTK).
//!
//! Vertical slice: cari lagu -> ambil stream -> putar lewat engine ->
//! daftarkan MPRIS. Bukti "otak" aplikasi jalan di Debian sebelum
//! layer widget GTK ditambahkan.
//!
//! Pakai: `cargo run --bin oasis-linux -- "judul lagu"`

#[cfg(windows)]
fn main() {
    eprintln!("oasis-linux hanya untuk Linux/Debian.");
}

#[cfg(not(windows))]
fn main() {
    run();
}

#[cfg(not(windows))]
fn run() {
    use oasis::linux::Frontend;

    let query = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Raissa Anggiani Losing Us".into());
    let mut fe = Frontend::new();
    if let Some(e) = &fe.media_error {
        eprintln!("MPRIS: {e} (kontrol media OS nonaktif)");
    }

    println!("cari: {query}");
    let tracks = match fe.search(&query) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("cari gagal: {e}");
            std::process::exit(1);
        }
    };
    println!("{} hasil", tracks.len());
    for (i, t) in tracks.iter().take(5).enumerate() {
        println!("  {}. {} — {} ({:.0}s)", i + 1, t.title, t.artist, t.duration_sec);
    }
    let Some(first) = tracks.first() else {
        eprintln!("tidak ada hasil");
        return;
    };

    println!("putar: {} — {}", first.title, first.artist);
    if let Err(e) = fe.play_track(first) {
        eprintln!("putar gagal: {e}");
        std::process::exit(2);
    }

    // Dengarkan ~12 detik: buktikan engine memuat & memutar, MPRIS
    // ikut update. Error engine ditampilkan jujur (mis. tanpa device).
    for _ in 0..12 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        fe.tick();
        let s = fe.engine.snapshot();
        println!(
            "  [pos {:.1}s loaded={} playing={} err={:?}]",
            s.pos_sec, s.loaded, s.playing, s.error
        );
        if let Some(err) = &s.error {
            eprintln!("engine: {err}");
            break;
        }
    }
    fe.clear();
}
