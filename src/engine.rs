//! Engine playback satu untuk lokal + stream: rodio (symphonia) di thread sendiri.
use crate::range_reader::HttpRangeReader;
use std::io::BufReader;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub enum Cmd {
    PlayLocal(String),
    PlayStream {
        url: String,
        content_length: Option<u64>,
        video_id: String,
        visitor: Option<String>,
        duration_sec: f64,
    },
    Toggle,
    Pause,
    Resume,
    Stop,
    Seek(f64),
    Volume(f32),
    /// Pindah output audio (None = default sistem). Lagu yang
    /// lagi jalan tidak restart: player nempel di mixer
    /// sendiri, yang diganti cuma sink device di ujungnya.
    SetOutput(Option<String>),
    /// Crossfade APK: fade-in lagu baru (bukan overlap).
    SetCrossfade(bool),
    /// Durasi fade-in crossfade detik (v0.1.47: slider
    /// Settings 0-12; 0 = tanpa fade). Default 1.2.
    SetCrossfadeSecs(f32),
}

/// Satu perangkat output Windows nyata buat picker Settings.
#[derive(Clone)]
pub struct OutputDevice {
    /// DeviceId cpal "host:id", yang disimpan ke settings.
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Daftar output nyata dari WASAPI lewat cpal (speaker, TWS,
/// headset, monitor HDMI, dst). Kosong kalau enumerasi gagal,
/// UI menampilkan jujur, tidak mengarang device.
pub fn list_outputs() -> Vec<OutputDevice> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let host = rodio::cpal::default_host();
    let default_id = host
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|i| i.to_string());
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|d| {
            let id = d.id().ok()?.to_string();
            let name = d
                .description()
                .map(|desc| desc.name().to_string())
                .unwrap_or_else(|_| "Perangkat audio".into());
            Some(OutputDevice {
                is_default: default_id.as_deref() == Some(id.as_str()),
                id,
                name,
            })
        })
        .collect()
}

#[derive(Clone, Default)]
pub struct EngineState {
    pub playing: bool,
    pub loaded: bool,
    pub pos_sec: f64,
    pub ended_seq: u64,
    pub error: Option<String>,
    /// Kabar pindah output terakhir (sukses/fallback), dibaca
    /// UI sekali lalu ditampilkan di status. seq naik tiap
    /// ada kabar baru biar tidak keulang tiap tick.
    pub output_seq: u64,
    pub output_msg: Option<String>,
}

pub struct Engine {
    tx: Sender<Cmd>,
    pub state: Arc<Mutex<EngineState>>,
}

impl Engine {
    pub fn spawn() -> Engine {
        let (tx, rx) = channel::<Cmd>();
        let state = Arc::new(Mutex::new(EngineState::default()));
        let st = state.clone();
        // Stack 1 MiB (default Rust 2 MiB): decoder symphonia butuh
        // ruang, tapi tidak sedalam itu. Commit stack ikut Private.
        let _ = std::thread::Builder::new()
            .name("engine".into())
            .stack_size(1024 * 1024)
            .spawn(move || run(rx, st));
        Engine { tx, state }
    }
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
    /// Clone kanal command, supaya worker thread (mis. resolve stream
    /// dari UI) bisa mengirim `Cmd` tanpa memegang `Engine` (not Sync
    /// untuk frontend Rc<RefCell>).
    pub fn sender(&self) -> Sender<Cmd> {
        self.tx.clone()
    }
    pub fn snapshot(&self) -> EngineState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

fn run(rx: Receiver<Cmd>, state: Arc<Mutex<EngineState>>) {
    // Sink audio dibuka LAZY saat lagu pertama diputar, bukan saat app
    // launch: WASAPI/COM audio tidak perlu hidup selama idle
    // (audit RAM 2026-12-10; ini nurunin idle, bukan angka streaming).
    // Player lagu nempel di mixer SENDIRI yang persisten, sink
    // device cuma ujungnya: pindah output speaker<->TWS pas lagu
    // jalan tidak restart lagu/decoder (Mr Wan 2026-12-11).
    let mut audio: Option<Audio> = None;
    let mut out_id: Option<String> = None;
    let mut volume = 0.8f32;
    let mut crossfade = false;
    let mut fade_secs = 1.2f32;
    let mut fade_from: Option<std::time::Instant> = None;
    let mut was_loaded = false;
    // Buat vonis akhir lagu: durasi + stats reader stream sekarang.
    let mut cur_duration = 0.0f64;
    let mut cur_stats: Option<crate::range_reader::SharedStats> = None;
    let mut last_pos = 0.0f64;
    loop {
        // Kuras antrean perintah sekaligus: drag timeline dulu
        // mengirim Cmd::Seek tiap mousemove, dan engine memproses
        // seek BASI satu-satu (tiap seek = fetch Range jaringan di
        // thread audio), jadi play freeze lalu posisi lompat-lompat
        // mengikuti drag lama (bug Mr Wan 18:06 WIB). Seek/Volume
        // yang sudah ditimpa perintah sejenis sebelum Play/Stop
        // berikutnya dibuang, yang jalan cuma yang terakhir.
        let mut cmds: Vec<Cmd> = Vec::new();
        match rx.recv_timeout(Duration::from_millis(if fade_from.is_some() { 50 } else { 200 })) {
            Ok(cmd) => {
                cmds.push(cmd);
                while let Ok(c) = rx.try_recv() {
                    cmds.push(c);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
        for cmd in coalesce(cmds) {
            match cmd {
                Cmd::PlayLocal(path) => {
                    cur_duration = 0.0;
                    cur_stats = None;
                    last_pos = 0.0;
                    let Some(player) = fresh_player(&mut audio, &out_id, &state, volume) else {
                        continue;
                    };
                    match std::fs::File::open(&path) {
                        Ok(f) => match rodio::Decoder::try_from(BufReader::with_capacity(32 * 1024, f)) {
                            Ok(src) => {
                                player.append(src);
                                if crossfade { player.set_volume(0.0); fade_from = Some(std::time::Instant::now()); }
                                else { player.set_volume(volume); }
                                player.play();
                                set(&state, true, true, None);
                            }
                            Err(e) => set(&state, false, false, Some(format!("File tidak bisa diputar: {e}"))),
                        },
                        Err(e) => set(&state, false, false, Some(format!("File tidak kebuka: {e}"))),
                    }
                }
                Cmd::PlayStream { url, content_length, video_id, visitor, duration_sec } => {
                    let Some(player) = fresh_player(&mut audio, &out_id, &state, volume) else {
                        continue;
                    };
                    cur_duration = duration_sec;
                    last_pos = 0.0;
                    match HttpRangeReader::new(url, content_length) {
                        Ok(mut reader) => {
                            // URL mati di tengah lagu (403/kedaluwarsa):
                            // ambil URL segar, lanjut byte yang sama,
                            // jangan kepotong lalu skip.
                            let vid = video_id.clone();
                            let vis = visitor.clone();
                            reader.set_refresh(Box::new(move || {
                                crate::innertube::stream_url(&vid, vis.as_deref())
                                    .ok()
                                    .map(|i| i.url)
                            }));
                            cur_stats = Some(reader.stats.clone());
                            match rodio::Decoder::try_from(BufReader::with_capacity(32 * 1024, reader)) {
                            Ok(src) => {
                                player.append(src);
                                if crossfade { player.set_volume(0.0); fade_from = Some(std::time::Instant::now()); }
                                else { player.set_volume(volume); }
                                player.play();
                                set(&state, true, true, None);
                            }
                            Err(e) => set(&state, false, false, Some(format!("Stream tidak bisa diputar: {e}"))),
                            }
                        }
                        Err(e) => set(&state, false, false, Some(format!("Stream tidak kebuka: {e}"))),
                    }
                }
                Cmd::Toggle => {
                    if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                        if player.is_paused() {
                            player.play();
                        } else {
                            player.pause();
                        }
                    }
                }
                Cmd::Pause => {
                    if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                        player.pause();
                    }
                }
                Cmd::Resume => {
                    if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                        player.play();
                    }
                }
                Cmd::Stop => {
                    if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                        player.stop();
                    }
                    // Stop disengaja (replay/ganti lagu/quit): bukan
                    // lagu habis, jangan sampai terdeteksi ended.
                    cur_stats = None;
                    cur_duration = 0.0;
                    last_pos = 0.0;
                    was_loaded = false;
                    set(&state, false, false, None);
                }
                Cmd::Seek(sec) => {
                    if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                        if !player.empty() {
                            // Jepit menyisakan ekor: seek persis di
                            // ujung bikin decoder error/player kosong
                            // dengan last_pos basi (vonis salah).
                            let target = crate::playback::clamp_seek(sec, cur_duration);
                            match player.try_seek(Duration::from_secs_f64(target)) {
                                Ok(()) => {
                                    // last_pos wajib ikut target: vonis
                                    // akhir lagu sesudah seek-ke-ujung
                                    // tidak boleh pakai posisi lama.
                                    last_pos = target;
                                    if let Ok(mut st) = state.lock() {
                                        st.pos_sec = target;
                                    }
                                }
                                Err(e) => {
                                    // Dulu error ditelan dan posisi UI
                                    // bohong. Sekarang dicatat dan
                                    // snapshot balik ke posisi asli.
                                    crate::settings::log_error(&format!(
                                        "seek ke {target:.1} dtk gagal: {e:?}"
                                    ));
                                    last_pos = player.get_pos().as_secs_f64();
                                    if let Ok(mut st) = state.lock() {
                                        st.pos_sec = last_pos;
                                    }
                                }
                            }
                        }
                    }
                }
                Cmd::Volume(v) => {
                    volume = v.clamp(0.0, 1.0);
                    if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                        player.set_volume(volume);
                    }
                }
                Cmd::SetCrossfade(on) => { crossfade = on; if !on { fade_from = None; } }
                Cmd::SetCrossfadeSecs(s) => { fade_secs = s.clamp(0.0, 12.0); }
                Cmd::SetOutput(id) => {
                    out_id = id;
                    // Sink belum kebuka (belum pernah play / lagu
                    // habis): cukup simpan pilihan, device dibuka
                    // lazy pas play berikutnya. Sink lagi hidup:
                    // ganti ujungnya sekarang, lagu lanjut.
                    if let Some(a) = audio.as_mut() {
                        if a.device.is_some() {
                            match open_device(&out_id, &a.shared) {
                                Ok(dev) => {
                                    let name = dev.2.clone();
                                    a.device = Some((dev.0, dev.1));
                                    output_news(&state, format!("Output audio: {name}"));
                                }
                                Err(e) => {
                                    // Device pilihan hilang/gagal:
                                    // fallback default sistem, jujur
                                    // di status, lagu tidak mati.
                                    match open_device(&None, &a.shared) {
                                        Ok(dev) => {
                                            let name = dev.2.clone();
                                            a.device = Some((dev.0, dev.1));
                                            output_news(&state, format!(
                                                "Output pilihan tidak tersedia ({e}), pakai default: {name}"));
                                        }
                                        Err(e2) => {
                                            a.device = None;
                                            output_news(&state, format!(
                                                "Output audio gagal dibuka: {e2}"));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(t0) = fade_from {
            let k = (t0.elapsed().as_secs_f32() / fade_secs.max(0.1)).clamp(0.0, 1.0);
            if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                player.set_volume(volume * k * k * (3.0 - 2.0 * k));
            }
            if k >= 1.0 { fade_from = None; }
        }
        // Deteksi lagu habis: tadinya loaded, sekarang antrean player kosong.
        let mut drop_sink = false;
        let loaded_now = audio
            .as_ref()
            .and_then(|a| a.player.as_ref())
            .map(|p| !p.empty())
            .unwrap_or(false);
        if loaded_now {
            if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                last_pos = player.get_pos().as_secs_f64();
            }
        }
        if let Ok(mut s) = state.lock() {
            if was_loaded && !loaded_now && s.loaded {
                // Player kosong belum tentu lagu habis: stream putus
                // di tengah juga mengosongkan player. Vonis dulu.
                let (eof, rerr) = cur_stats
                    .as_ref()
                    .and_then(|st| st.lock().ok().map(|g| (g.eof, g.error.clone())))
                    .unwrap_or((false, None));
                match crate::playback::track_end(last_pos, cur_duration, eof, rerr.as_deref()) {
                    crate::playback::TrackEnd::Ended => {
                        s.ended_seq += 1;
                    }
                    crate::playback::TrackEnd::Failed(e) => {
                        s.error = Some(e);
                    }
                }
                s.playing = false;
                s.loaded = false;
                s.pos_sec = 0.0;
                drop_sink = true;
            } else if loaded_now {
                if let Some(player) = audio.as_ref().and_then(|a| a.player.as_ref()) {
                    s.loaded = true;
                    s.playing = !player.is_paused();
                    s.pos_sec = player.get_pos().as_secs_f64();
                }
            }
        }
        was_loaded = loaded_now;
        if drop_sink {
            // Lagu habis/gagal: lepas device sink WASAPI/cpal sampai
            // play berikutnya (ensure_player membuka lagi). Buffer
            // audio tidak perlu ditahan selama tidak ada lagu.
            if let Some(a) = audio.as_mut() {
                a.device = None;
            }
            cur_stats = None;
        }
    }
}

/// Rantai audio persisten: player lagu -> mixer sendiri ->
/// SharedSource -> player device -> sink WASAPI device
/// pilihan. Ganti output = ganti dua mata rantai terakhir,
/// decoder/posisi lagu tidak disentuh.
struct Audio {
    mixer: rodio::mixer::Mixer,
    shared: Arc<Mutex<rodio::mixer::MixerSource>>,
    device: Option<(rodio::MixerDeviceSink, rodio::Player)>,
    player: Option<rodio::Player>,
}

/// MixerSource dibungkus Arc<Mutex> biar bisa dipindah ke
/// sink device baru; yang lama di-drop sesudah yang baru
/// nempel. Lock per sample tidak berebut kecuali pas pindah.
struct SharedSource(Arc<Mutex<rodio::mixer::MixerSource>>);

impl Iterator for SharedSource {
    type Item = rodio::Sample;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.lock().ok()?.next()
    }
}

impl rodio::Source for SharedSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        std::num::NonZero::new(2).unwrap()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        std::num::NonZero::new(48000).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
    fn try_seek(&mut self, _: Duration) -> Result<(), rodio::source::SeekError> {
        Err(rodio::source::SeekError::NotSupported {
            underlying_source: "SharedSource",
        })
    }
}

/// Buka sink ke device pilihan (None = default sistem).
/// Balik (sink, player device, nama device buat status).
/// Device pilihan yang sudah hilang = Err jujur, pemanggil
/// yang fallback ke default.
fn open_device(
    out_id: &Option<String>,
    shared: &Arc<Mutex<rodio::mixer::MixerSource>>,
) -> Result<(rodio::MixerDeviceSink, rodio::Player, String), String> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let host = rodio::cpal::default_host();
    let (device, name) = match out_id {
        Some(id) => {
            let parsed: rodio::cpal::DeviceId = id
                .parse()
                .map_err(|e| format!("id output tidak valid: {e}"))?;
            let dev = host
                .device_by_id(&parsed)
                .ok_or_else(|| "perangkat sudah tidak ada".to_string())?;
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| "perangkat pilihan".into());
            (dev, name)
        }
        None => {
            let dev = host
                .default_output_device()
                .ok_or_else(|| "tidak ada output default".to_string())?;
            let name = dev
                .description()
                .map(|d| format!("{} (default sistem)", d.name()))
                .unwrap_or_else(|_| "default sistem".into());
            (dev, name)
        }
    };
    let sink = rodio::DeviceSinkBuilder::from_device(device)
        .and_then(|b| b.open_sink_or_fallback())
        .map_err(|e| e.to_string())?;
    let player = rodio::Player::connect_new(&sink.mixer());
    player.append(SharedSource(shared.clone()));
    player.play();
    Ok((sink, player, name))
}

fn output_news(state: &Arc<Mutex<EngineState>>, msg: String) {
    if let Ok(mut s) = state.lock() {
        s.output_seq += 1;
        s.output_msg = Some(msg);
    }
}

/// Player BARU tiap lagu (replay/ganti lagu). Dulu stop()+append()
/// di Player yang sama: append rodio menunggu antrean lama flush
/// (sleep_until_end) di thread engine, jadi replay sesudah seek
/// beruntun / pas decoder lagi fetch jaringan bikin engine macet
/// dan perintah berikutnya (pause/seek/play) antre mati. Posisi dan
/// status pause Player lama juga kebawa. Player baru = bersih;
/// yang lama di-drop (stopped) dan dibuang mixer sendiri.
fn fresh_player<'a>(
    audio: &'a mut Option<Audio>,
    out_id: &Option<String>,
    state: &Arc<Mutex<EngineState>>,
    volume: f32,
) -> Option<&'a rodio::Player> {
    if audio.is_none() {
        let (mixer, source) = rodio::mixer::mixer(
            std::num::NonZero::new(2).unwrap(),
            std::num::NonZero::new(48000).unwrap(),
        );
        // Zero tak berujung: MixerSource tidak pernah None,
        // jadi tidak dicabut player device pas jeda antar lagu.
        mixer.add(rodio::source::Zero::new(
            std::num::NonZero::new(2).unwrap(),
            std::num::NonZero::new(48000).unwrap(),
        ));
        *audio = Some(Audio {
            mixer,
            shared: Arc::new(Mutex::new(source)),
            device: None,
            player: None,
        });
    }
    let a = audio.as_mut()?;
    if a.device.is_none() {
        match open_device(out_id, &a.shared) {
            Ok(dev) => a.device = Some((dev.0, dev.1)),
            Err(e) => {
                // Pilihan hilang pas mau play: fallback default
                // + kabar jujur, jangan lagu gagal total.
                match open_device(&None, &a.shared) {
                    Ok(dev) => {
                        output_news(state, format!(
                            "Output pilihan tidak tersedia ({e}), pakai default: {}", dev.2));
                        a.device = Some((dev.0, dev.1));
                    }
                    Err(e2) => {
                        set(state, false, false,
                            Some(format!("Perangkat audio tidak kebuka: {e2}")));
                        return None;
                    }
                }
            }
        }
    }
    a.player = Some(rodio::Player::connect_new(&a.mixer));
    let player = a.player.as_ref()?;
    player.set_volume(volume);
    Some(player)
}

/// Buang Seek/Volume basi: perintah sejenis yang ditimpa perintah
/// sejenis lain TANPA Play/Stop/Toggle di antaranya tidak perlu
/// dijalankan. Urutan perintah lain dipertahankan persis.
fn coalesce(cmds: Vec<Cmd>) -> Vec<Cmd> {
    let mut out: Vec<Cmd> = Vec::with_capacity(cmds.len());
    for cmd in cmds {
        match &cmd {
            Cmd::Seek(_) => {
                if matches!(out.last(), Some(Cmd::Seek(_))) {
                    out.pop();
                }
            }
            Cmd::Volume(_) => {
                if matches!(out.last(), Some(Cmd::Volume(_))) {
                    out.pop();
                }
            }
            _ => {}
        }
        out.push(cmd);
    }
    out
}

fn set(state: &Arc<Mutex<EngineState>>, playing: bool, loaded: bool, error: Option<String>) {
    if let Ok(mut s) = state.lock() {
        s.playing = playing;
        s.loaded = loaded;
        s.pos_sec = 0.0;
        s.error = error;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoke test Linux/Windows: engine berdiri sendiri di core,
    /// thread hidup, kirim Cmd tidak panic, snapshot terbaca.
    /// Tidak memutar audio (tidak butuh device/perangkat nyata).
    #[test]
    fn engine_spawn_kirim_cmd_dan_snapshot() {
        let engine = Engine::spawn();
        engine.send(Cmd::Volume(0.5));
        let s = engine.snapshot();
        assert!(!s.playing, "engine baru belum memutar apa pun");
        assert!(s.error.is_none(), "engine baru tidak boleh error");
    }

    /// Enumerasi device output tidak boleh panic meski headless
    /// (kernel tanpa audio). Boleh kosong — UI wajib jujur.
    #[test]
    fn list_outputs_tidak_panic() {
        let outs = list_outputs();
        for d in &outs {
            assert!(!d.id.is_empty(), "id device tidak boleh kosong");
        }
    }
}
