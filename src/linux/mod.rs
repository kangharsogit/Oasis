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
use crate::model::{Source, Track};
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

    /// Teruskan perintah tombol media OS yang masuk ke engine.
    pub fn pump_media_commands(&mut self) {
        loop {
            let cmd = self.media_cmd_rx.as_ref().and_then(|rx| rx.try_recv().ok());
            let Some(cmd) = cmd else { break };
            if let Some(c) = media_command_to_cmd(cmd) {
                self.engine.send(c);
            }
        }
    }

    /// Satu langkah UI: serap perintah media + dorong status ke MPRIS.
    /// Dipanggil dari tick UI (GTK) atau loop runner headless.
    pub fn tick(&mut self) {
        self.pump_media_commands();
        let s = self.engine.snapshot();
        let started = self.current.is_some();
        let state =
            PlaybackState::from_engine(started, s.loaded, s.playing, s.error.is_some());
        self.publish(state);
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
