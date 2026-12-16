//! Diagnostik audio Linux (Fase 5): buktikan decode stream AAC jadi
//! PCM non-nol, enumerasi device output, dan jalur `SetOutput` engine.
//!
//! Pakai: `cargo run --bin oasis-audio-check -- "judul lagu"`
//! (default: Raissa Anggiani Losing Us). Butuh jaringan + perangkat audio.

#[cfg(windows)]
fn main() {
    eprintln!("oasis-audio-check hanya untuk Linux/Debian.");
}

#[cfg(not(windows))]
fn main() {
    run();
}

#[cfg(not(windows))]
fn run() {
    use oasis::engine::{list_outputs, Cmd, Engine};
    use oasis::range_reader::HttpRangeReader;
    use rodio::Source;
    use std::io::BufReader;
    use std::time::Duration;

    let query = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Raissa Anggiani Losing Us".into());
    println!("== DECODE (cari: {query}) ==");
    let (tracks, visitor) = match oasis::innertube::search(&query) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("cari gagal: {e}");
            std::process::exit(1);
        }
    };
    let Some(first) = tracks.first() else {
        eprintln!("tidak ada hasil");
        std::process::exit(1);
    };
    let oasis::model::Source::YouTube { video_id } = &first.source else {
        eprintln!("bukan YouTube");
        std::process::exit(1);
    };
    let info = match oasis::innertube::stream_url(video_id, visitor.as_deref()) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("stream gagal: {e}");
            std::process::exit(2);
        }
    };
    println!(
        "lagu: {} — {} | client={} itag={} mime={}",
        first.title, first.artist, info.client, info.itag, info.mime
    );

    let reader = match HttpRangeReader::new(info.url.clone(), info.content_length) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("reader gagal: {e}");
            std::process::exit(2);
        }
    };
    let mut decoder = match rodio::Decoder::try_from(BufReader::with_capacity(32 * 1024, reader)) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("decode gagal: {e}");
            std::process::exit(2);
        }
    };
    let sr = decoder.sample_rate().get() as u64;
    let ch = decoder.channels().get() as u64;
    let target = sr * ch * 2; // ~2 detik audio
    let (mut n, mut peak, mut nonzero) = (0u64, 0f32, 0u64);
    while n < target {
        match decoder.next() {
            Some(s) => {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
                if a > 1e-6 {
                    nonzero += 1;
                }
                n += 1;
            }
            None => break,
        }
    }
    let secs = if sr * ch > 0 {
        n as f64 / (sr * ch) as f64
    } else {
        0.0
    };
    println!(
        "decode: sr={sr} ch={ch} sampel={n} (~{secs:.2}s) peak={peak:.3} nonzero={nonzero}"
    );
    let decode_ok = n > 0 && nonzero > 0 && peak > 0.0;
    println!(
        "DECODE: {}",
        if decode_ok { "LULUS (PCM non-nol)" } else { "GAGAL (PCM kosong/diam)" }
    );

    println!("== OUTPUT DEVICES ==");
    let outs = list_outputs();
    if outs.is_empty() {
        println!("(tidak ada device terdeteksi — UI wajib jujur)");
    }
    for d in &outs {
        println!(
            "  - {} [{}]{}",
            d.name,
            d.id,
            if d.is_default { " (default)" } else { "" }
        );
    }

    println!("== SETOUTPUT (engine live) ==");
    let engine = Engine::spawn();
    engine.send(Cmd::PlayStream {
        url: info.url.clone(),
        content_length: info.content_length,
        video_id: video_id.clone(),
        visitor: visitor.clone(),
        duration_sec: if info.duration_sec > 0.0 {
            info.duration_sec
        } else {
            first.duration_sec
        },
    });
    std::thread::sleep(Duration::from_millis(1800));
    let before = engine.snapshot();
    println!(
        "sebelum SetOutput: loaded={} playing={} pos={:.1}s err={:?}",
        before.loaded, before.playing, before.pos_sec, before.error
    );
    engine.send(Cmd::SetOutput(None)); // pindah ke default sistem
    std::thread::sleep(Duration::from_millis(700));
    let after = engine.snapshot();
    println!(
        "sesudah SetOutput: output_seq {} -> {} msg={:?}",
        before.output_seq, after.output_seq, after.output_msg
    );
    engine.send(Cmd::Stop);

    let setoutput_ok = after.output_seq > before.output_seq;
    println!(
        "SETOUTPUT: {}",
        if setoutput_ok { "LULUS (engine melaporkan pindah output)" } else { "TIDAK ADA LAPORAN (cek engine/device)" }
    );

    if decode_ok && setoutput_ok {
        println!("HASIL: LULUS (decode + SetOutput)");
    } else {
        println!("HASIL: SEBAGIAN (lihat baris di atas)");
    }
}
