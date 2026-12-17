//! Frontend Linux — controller GTK-agnostic (Fase 4).
//!
//! `Frontend` menyatukan otak aplikasi: engine playback, integrasi
//! platform Linux (cover, secret, login, MPRIS), dan state pemutaran.
//! Lapisan widget (GTK) kelak cukup memanggil controller ini dan
//! membaca `engine.snapshot()`; tidak ada logika audio/networking di UI.
//!
//! Bagian ini sengaja bebas GTK supaya bisa dibangun & dites di Debian
//! tanpa `libgtk-4-dev`. Runner headless `oasis-linux` memakainya
//! langsung (vertical slice: cari -> stream -> putar -> MPRIS).

use crate::engine::{Cmd, Engine};
use crate::model::{HomeSection, Source, Track};
use crate::queue::Queue;
use crate::platform::linux::cover::ImageCoverDecoder;
use crate::platform::linux::login::CookiePasteLogin;
use crate::platform::linux::media::MprisControls;
use crate::platform::linux::secret::KeyringSecretStore;
use crate::platform::{
    fallback::NoMediaControls, CoverDecoder, LoginProvider, MediaCommand, MediaControls,
    NowPlaying, SecretStore,
};
use crate::playback::PlaybackState;
use std::sync::mpsc::{channel, Receiver};

/// Terjemahkan satu `Track` menjadi perintah engine. Untuk YouTube
/// ini mengakses jaringan (`stream_url`) — panggil dari worker thread
/// bila dipakai GUI agar UI tidak beku. Lokal tidak menyentuh jaringan.
pub fn resolve_play(track: &Track, visitor: Option<&str>) -> Result<Cmd, String> {
    match &track.source {
        Source::YouTube { video_id } => {
            let info = crate::innertube::stream_url(video_id, visitor)?;
            let duration = if info.duration_sec > 0.0 {
                info.duration_sec
            } else {
                track.duration_sec
            };
            Ok(Cmd::PlayStream {
                url: info.url,
                content_length: info.content_length,
                video_id: video_id.clone(),
                visitor: visitor.map(str::to_string),
                duration_sec: duration,
            })
        }
        Source::Local { path } => Ok(Cmd::PlayLocal(path.clone())),
    }
}

/// Terjemahan perintah kontrol media OS -> perintah engine.
/// Next/Previous tidak ditangani engine (itu urusan antrean), jadi
/// dikembalikan None; frontend/queue menanganinya sendiri.
pub fn media_command_to_cmd(cmd: MediaCommand) -> Option<Cmd> {
    match cmd {
        MediaCommand::Play => Some(Cmd::Resume),
        MediaCommand::Pause => Some(Cmd::Pause),
        MediaCommand::Toggle => Some(Cmd::Toggle),
        MediaCommand::Stop => Some(Cmd::Stop),
        MediaCommand::Seek(sec) => Some(Cmd::Seek(sec)),
        MediaCommand::Next | MediaCommand::Previous => None,
    }
}

pub struct Frontend {
    pub engine: Engine,
    cover: Box<dyn CoverDecoder>,
    secret: Box<dyn SecretStore>,
    login: Box<dyn LoginProvider>,
    media: Box<dyn MediaControls>,
    /// Err bila MPRIS gagal didaftarkan; UI menampilkan status jujur.
    pub media_error: Option<String>,
    media_cmd_rx: Option<Receiver<MediaCommand>>,
    visitor: Option<String>,
    current: Option<Track>,
    queue: Queue,
    /// `ended_seq` terakhir yang sudah ditangani (auto-advance).
    last_ended: u64,
}

impl Frontend {
    pub fn new() -> Self {
        let engine = Engine::spawn();
        let (tx, rx) = channel::<MediaCommand>();
        let (media, media_error, media_cmd_rx): (
            Box<dyn MediaControls>,
            Option<String>,
            Option<Receiver<MediaCommand>>,
        ) = match MprisControls::spawn(tx) {
            Ok(m) => (Box::new(m), None, Some(rx)),
            Err(e) => (Box::new(NoMediaControls), Some(e), None),
        };
        Self {
            engine,
            cover: Box::new(ImageCoverDecoder),
            secret: Box::new(KeyringSecretStore),
            login: Box::new(CookiePasteLogin),
            media,
            media_error,
            media_cmd_rx,
            visitor: None,
            current: None,
            queue: Queue::new(),
            last_ended: 0,
        }
    }

    /// Cari lagu (innertube). Menyimpan visitorData untuk stream berikut.
    pub fn search(&mut self, query: &str) -> Result<Vec<Track>, String> {
        let (tracks, visitor) = crate::innertube::search(query)?;
        self.visitor = visitor;
        Ok(tracks)
    }

    /// Set visitorData hasil pencarian yang dijalankan di worker thread
    /// (GUI menembak `innertube::search` di thread lalu meneruskan di sini).
    pub fn set_visitor(&mut self, visitor: Option<String>) {
        self.visitor = visitor;
    }

    /// Putar satu lagu secara sinkron (blocking untuk YouTube karena
    /// `stream_url` menyentuh jaringan). GUI memakai `resolve_play` di
    /// worker + `engine_sender()` agar tidak beku.
    pub fn play_track(&mut self, track: &Track) -> Result<(), String> {
        let cmd = resolve_play(track, self.visitor.as_deref())?;
        self.engine.send(cmd);
        self.current = Some(track.clone());
        self.publish(PlaybackState::Playing);
        Ok(())
    }

    /// Pilih lagu ke-`idx` dari `tracks` sebagai antrean putar dan
    /// jadikan lagu aktif (tanpa resolve jaringan; worker GUI yang
    /// meresolve). Mengembalikan lagu aktif untuk diresolusi.
    pub fn select(&mut self, tracks: Vec<Track>, idx: usize) -> Option<Track> {
        self.queue.set(tracks, idx);
        let track = self.queue.current().cloned();
        if let Some(t) = &track {
            self.current = Some(t.clone());
            self.publish(PlaybackState::Playing);
        }
        track
    }

    /// Putar lagu aktif antrean secara sinkron (dipakai runner headless
    /// dan jalur next/prev/auto). GUI memakai `select` + worker.
    fn play_current(&mut self) -> Result<Option<Track>, String> {
        let Some(track) = self.queue.current().cloned() else {
            return Ok(None);
        };
        self.play_track(&track)?;
        Ok(Some(track))
    }

    /// Set antrean tanpa memutar (untuk uji dan preload).
    pub fn set_queue(&mut self, tracks: Vec<Track>, start: usize) {
        self.queue.set(tracks, start);
    }

    /// Maju ke lagu berikutnya di antrean (manual next).
    pub fn advance(&mut self) -> Option<Track> {
        self.queue.advance(false).cloned()
    }
    /// Mundur ke lagu sebelumnya.
    pub fn rewind(&mut self) -> Option<Track> {
        self.queue.back().cloned()
    }
    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }
    pub fn current_track(&self) -> Option<&Track> {
        self.current.as_ref()
    }

    /// Next sinkron (blocking resolve). MPRIS Next/Previous memakai ini
    /// lewat `pump_media_commands`; GUI memakai tombol yang memanggil
    /// `select`+worker.
    pub fn next(&mut self) -> Result<Option<Track>, String> {
        self.queue.advance(false);
        self.play_current()
    }
    pub fn prev(&mut self) -> Result<Option<Track>, String> {
        self.queue.back();
        self.play_current()
    }

    /// Home rekomendasi (YouTube Music). Blocking; GUI memanggil di worker.
    pub fn home(&mut self) -> Result<Vec<HomeSection>, String> {
        crate::innertube::home()
    }

    /// Ambil lirik untuk satu lagu (LRCLIB). Blocking; GUI memanggil di worker.
    pub fn fetch_lyrics_for(&self, track: &Track) -> Option<crate::lrclib::Lyrics> {
        crate::lrclib::fetch_lyrics(
            &track.title,
            &track.artist,
            &track.album,
            track.duration_sec,
        )
    }

    /// VisitorData terakhir (untuk worker yang meresolve stream sendiri).
    pub fn visitor(&self) -> Option<String> {
        self.visitor.clone()
    }

    /// Kanal command engine yang bisa dikloning ke worker thread.
    pub fn engine_sender(&self) -> std::sync::mpsc::Sender<Cmd> {
        self.engine.sender()
    }

    /// Tetapkan lagu aktif (dipakai GUI saat mulai memutar di worker,
    /// supaya MPRIS/tick punya metadata tanpa menunggu stream siap).
    pub fn set_current(&mut self, track: Track) {
        self.current = Some(track);
        self.publish(PlaybackState::Playing);
    }

    pub fn toggle(&self) {
        self.engine.send(Cmd::Toggle);
    }
    pub fn seek(&self, sec: f64) {
        self.engine.send(Cmd::Seek(sec));
    }
    pub fn set_volume(&self, v: f32) {
        self.engine.send(Cmd::Volume(v));
    }
    pub fn stop(&self) {
        self.engine.send(Cmd::Stop);
    }

    /// Decode cover memakai implementasi platform (image). None = gagal
    /// baca, bukan sampul karangan.
    pub fn decode_cover(&self, bytes: &[u8], max: u32) -> Option<crate::platform::DecodedCover> {
        self.cover.decode(bytes, max, max)
    }

    pub fn secret_store(&self) -> &dyn SecretStore {
        self.secret.as_ref()
    }
    pub fn login(&self) -> &dyn LoginProvider {
        self.login.as_ref()
    }

    /// Serap perintah media OS. Next/Previous menggerakkan antrean dan
    /// mengembalikan lagu yang harus diputar (TANPA resolve jaringan);
    /// pemanggil yang meresolve (worker GUI / play sinkron headless).
    fn drain_media(&mut self) -> Option<Track> {
        let mut to_play = None;
        loop {
            let cmd = self.media_cmd_rx.as_ref().and_then(|rx| rx.try_recv().ok());
            let Some(cmd) = cmd else { break };
            match cmd {
                MediaCommand::Next => {
                    self.queue.advance(false);
                    if let Some(t) = self.queue.current().cloned() {
                        to_play = Some(t);
                    }
                }
                MediaCommand::Previous => {
                    self.queue.back();
                    if let Some(t) = self.queue.current().cloned() {
                        to_play = Some(t);
                    }
                }
                other => {
                    if let Some(c) = media_command_to_cmd(other) {
                        self.engine.send(c);
                    }
                }
            }
        }
        to_play
    }

    /// Satu langkah UI TANPA jaringan: serap perintah media, maju otomatis
    /// saat lagu habis, dorong status+posisi ke MPRIS. Kembalian = lagu yang
    /// perlu diputar; caller meresolve di worker (GUI) agar tak beku.
    pub fn tick_async(&mut self) -> Option<Track> {
        let mut to_play = self.drain_media();
        let s = self.engine.snapshot();
        if s.ended_seq != self.last_ended {
            self.last_ended = s.ended_seq;
            // Lagu habis: maju otomatis (Repeat::One menahan lagu sama).
            self.queue.advance(true);
            if let Some(t) = self.queue.current().cloned() {
                to_play = Some(t);
            }
        }
        let s = self.engine.snapshot();
        self.media.set_position(s.pos_sec);
        let started = self.current.is_some();
        let state =
            PlaybackState::from_engine(started, s.loaded, s.playing, s.error.is_some());
        self.publish(state);
        to_play
    }

    /// Versi sinkron (runner headless/tes): resolve + putar langsung.
    pub fn tick(&mut self) {
        if let Some(t) = self.tick_async() {
            let _ = self.play_track(&t);
        }
    }

    fn publish(&self, state: PlaybackState) {
        if let Some(track) = &self.current {
            let np = NowPlaying::from_track(track, self.engine.snapshot().pos_sec, state);
            self.media.set_now_playing(&np);
        }
    }

    pub fn clear(&self) {
        self.media.clear();
    }
}

impl Default for Frontend {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perintah_media_dipetakan_ke_engine() {
        assert!(matches!(media_command_to_cmd(MediaCommand::Play), Some(Cmd::Resume)));
        assert!(matches!(media_command_to_cmd(MediaCommand::Pause), Some(Cmd::Pause)));
        assert!(matches!(media_command_to_cmd(MediaCommand::Toggle), Some(Cmd::Toggle)));
        assert!(matches!(media_command_to_cmd(MediaCommand::Stop), Some(Cmd::Stop)));
        assert!(matches!(
            media_command_to_cmd(MediaCommand::Seek(12.0)),
            Some(Cmd::Seek(_))
        ));
        // Next/Previous bukan urusan engine.
        assert!(media_command_to_cmd(MediaCommand::Next).is_none());
        assert!(media_command_to_cmd(MediaCommand::Previous).is_none());
    }

    #[test]
    fn resolve_play_lokal_tanpa_jaringan() {
        let t = Track {
            title: "L".into(),
            artist: "A".into(),
            album: "B".into(),
            duration_sec: 10.0,
            cover_url: None,
            source: Source::Local { path: "/tmp/x.mp3".into() },
        };
        match resolve_play(&t, None).unwrap() {
            Cmd::PlayLocal(p) => assert_eq!(p, "/tmp/x.mp3"),
            _ => panic!("lokal harus PlayLocal"),
        }
    }

    fn local_track(name: &str) -> Track {
        Track {
            title: name.into(),
            artist: "A".into(),
            album: "B".into(),
            duration_sec: 10.0,
            cover_url: None,
            source: Source::Local { path: format!("/tmp/{name}.mp3") },
        }
    }

    #[test]
    fn antrean_maju_mundur_tanpa_jaringan() {
        let mut fe = Frontend::new();
        fe.set_queue(
            vec![local_track("a"), local_track("b"), local_track("c")],
            0,
        );
        assert_eq!(fe.queue_len(), 3);
        assert_eq!(fe.advance().unwrap().title, "b");
        assert_eq!(fe.advance().unwrap().title, "c");
        // ujung: manual next balik ke awal (repeat Off).
        assert_eq!(fe.advance().unwrap().title, "a");
        assert_eq!(fe.rewind().unwrap().title, "c");
    }

    #[test]
    fn select_menyetel_lagu_aktif_dan_indeks() {
        let mut fe = Frontend::new();
        let t = fe
            .select(vec![local_track("a"), local_track("b")], 1)
            .unwrap();
        assert_eq!(t.title, "b");
        assert_eq!(fe.current_track().unwrap().title, "b");
    }

    #[test]
    fn frontend_rakit_tanpa_panic() {
        let mut fe = Frontend::new();
        fe.tick(); // tanpa lagu: aman
        fe.set_volume(0.5);
        fe.stop();
        let s = fe.engine.snapshot();
        assert!(!s.playing);
    }
}
