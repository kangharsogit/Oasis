//! Trait abstraksi integrasi OS (Fase 2 port Linux).
//!
//! Batas platform dipisah dari logika supaya core + engine tetap portable:
//! kontrol media (SMTC/MPRIS), secret store (DPAPI/libsecret), decoder
//! cover (WIC/`image`), jendela login (WebView2/webkit atau cookie-paste),
//! dan tray (Win32 flyout/StatusNotifierItem).
//!
//! Trait di sini murni tipe + perilaku, TANPA Win32/GTK/D-Bus, jadi bisa
//! dites unit di Linux maupun Windows.
//!
//! Implementasi:
//! - Windows: adapter tipis membungkus `src/app/{smtc,cover,login,flyout}.rs`
//!   (kode lama tidak diubah; adapter ditambahkan di sisi bin `src/app/`).
//! - Linux: implementasi nyata per item ditulis di Fase 3 di atas trait ini.
//! - `fallback`: stub aman (no-op/Err) supaya build & UI tetap hijau sebelum
//!   Fase 3 selesai. Stub TIDAK boleh mengarang sukses.

#[cfg(not(windows))]
pub mod linux;

use crate::model::Track;
use crate::playback::PlaybackState;
use std::sync::mpsc::Sender;

/// Apa yang sedang diputar, dalam bentuk netral-platform untuk
/// dikirim ke kontrol media OS (SMTC Windows / MPRIS Linux).
#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: f64,
    pub position_sec: f64,
    pub state: PlaybackState,
    /// Bytes gambar cover mentah (JPEG/PNG). None = tanpa cover.
    pub cover: Option<Vec<u8>>,
}

impl NowPlaying {
    pub fn from_track(track: &Track, position_sec: f64, state: PlaybackState) -> Self {
        Self {
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            duration_sec: track.duration_sec,
            position_sec,
            state,
            cover: None,
        }
    }
}

/// Perintah dari kontrol media OS (tombol media, panel GNOME, dsb)
/// yang harus diterjemahkan frontend menjadi `engine::Cmd`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    Seek(f64),
}

/// Kontrol media OS. Frontend memanggil `set_now_playing` tiap event
/// play/pause/ganti lagu + update berkala; perintah masuk dikirim
/// impl lewat kanal `Sender<MediaCommand>` saat konstruksi.
pub trait MediaControls: Send + Sync {
    fn set_now_playing(&self, np: &NowPlaying);
    fn clear(&self);
    /// Perbarui posisi putar (detik) untuk properti Position OS.
    /// Default no-op (mis. stub). MPRIS memakai ini diam-diam tanpa
    /// memancarkan sinyal (tidak spam).
    fn set_position(&self, _sec: f64) {}
}

/// Enkripsi sesi login (cookie). Windows DPAPI; Linux libsecret.
/// `protect` = plaintext -> blob tersimpan; `unprotect` kebalikannya.
pub trait SecretStore: Send + Sync {
    fn protect(&self, plain: &[u8]) -> Result<Vec<u8>, String>;
    fn unprotect(&self, blob: &[u8]) -> Result<Vec<u8>, String>;
}

/// Cover hasil decode, netral-platform (RGBA, bukan BGRA Direct2D).
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedCover {
    pub width: u32,
    pub height: u32,
    /// Piksel RGBA baris-demi-baris, panjang = width*height*4.
    pub rgba: Vec<u8>,
    /// Warna dominan (0..1) untuk panel/hero yang menyatu dengan cover.
    pub dominant: (f32, f32, f32),
}

/// Decode bytes gambar jadi RGBA berukuran tampil. Windows WIC;
/// Linux crate `image`. None = bytes bukan gambar yang bisa dibaca.
pub trait CoverDecoder: Send + Sync {
    fn decode(&self, bytes: &[u8], max_w: u32, max_h: u32) -> Option<DecodedCover>;
}

/// Hasil alur login untuk frontend.
#[derive(Clone, Debug)]
pub enum LoginEvent {
    Session(crate::auth::Session),
    Failed(String),
    Cancelled,
}

/// Jendela/alur login. Windows WebView2 sesaat; Linux webkit2gtk ATAU
/// jalur "browser biasa + tempel cookie" (lebih murah, dipakai MVP).
/// Event dikirim asinkron lewat `Sender<LoginEvent>`.
pub trait LoginProvider: Send + Sync {
    fn start(&self, tx: Sender<LoginEvent>);
}

/// Mini player tray. Windows flyout Win32; Linux StatusNotifierItem.
/// Opsional di MVP (GNOME sudah membuang tray legacy).
pub trait Tray: Send + Sync {
    fn set_now_playing(&self, np: Option<&NowPlaying>);
    fn show(&self);
    fn hide(&self);
}

/// Stub aman sebelum implementasi Fase 3 selesai. Sengaja TIDAK
/// mengarang sukses: secret store menolak, cover None, login Failed.
pub mod fallback {
    use super::*;
    use crate::playback::PlaybackState;

    #[derive(Default)]
    pub struct NoMediaControls;
    impl MediaControls for NoMediaControls {
        fn set_now_playing(&self, _np: &NowPlaying) {}
        fn clear(&self) {}
    }

    #[derive(Default)]
    pub struct RejectingSecretStore;
    impl SecretStore for RejectingSecretStore {
        fn protect(&self, _plain: &[u8]) -> Result<Vec<u8>, String> {
            Err("secret store Linux belum diimplementasi (Fase 3)".into())
        }
        fn unprotect(&self, _blob: &[u8]) -> Result<Vec<u8>, String> {
            Err("secret store Linux belum diimplementasi (Fase 3)".into())
        }
    }

    #[derive(Default)]
    pub struct NoCoverDecoder;
    impl CoverDecoder for NoCoverDecoder {
        fn decode(&self, _bytes: &[u8], _max_w: u32, _max_h: u32) -> Option<DecodedCover> {
            None
        }
    }

    #[derive(Default)]
    pub struct UnavailableLogin;
    impl LoginProvider for UnavailableLogin {
        fn start(&self, tx: Sender<LoginEvent>) {
            let _ = tx.send(LoginEvent::Failed(
                "login belum diimplementasi (Fase 3); pakai tempel cookie".into(),
            ));
        }
    }

    #[derive(Default)]
    pub struct NoTray;
    impl Tray for NoTray {
        fn set_now_playing(&self, _np: Option<&NowPlaying>) {}
        fn show(&self) {}
        fn hide(&self) {}
    }

    /// `NowPlaying` contoh untuk uji stub/frontend tanpa lagu nyata.
    pub fn sample_now_playing() -> NowPlaying {
        NowPlaying {
            title: "Judul".into(),
            artist: "Artis".into(),
            album: "Album".into(),
            duration_sec: 200.0,
            position_sec: 0.0,
            state: PlaybackState::Paused,
            cover: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Source, Track};

    fn track() -> Track {
        Track {
            title: "Lagu".into(),
            artist: "Artis".into(),
            album: "Album".into(),
            duration_sec: 180.0,
            cover_url: None,
            source: Source::YouTube { video_id: "abc".into() },
        }
    }

    #[test]
    fn now_playing_dari_track_membawa_metadata() {
        let np = NowPlaying::from_track(&track(), 12.5, PlaybackState::Playing);
        assert_eq!(np.title, "Lagu");
        assert_eq!(np.artist, "Artis");
        assert_eq!(np.album, "Album");
        assert_eq!(np.duration_sec, 180.0);
        assert_eq!(np.position_sec, 12.5);
        assert_eq!(np.state, PlaybackState::Playing);
        assert!(np.cover.is_none());
    }

    #[test]
    fn trait_object_safe_bisa_dibungkus_box_dyn() {
        // Membuktikan trait object-safe: frontend Linux menyimpan
        // Box<dyn Trait>/Arc<dyn Trait>, bukan tipe konkret.
        let _mc: Box<dyn MediaControls> = Box::new(fallback::NoMediaControls);
        let _ss: Box<dyn SecretStore> = Box::new(fallback::RejectingSecretStore);
        let _cd: Box<dyn CoverDecoder> = Box::new(fallback::NoCoverDecoder);
        let _lp: Box<dyn LoginProvider> = Box::new(fallback::UnavailableLogin);
        let _tr: Box<dyn Tray> = Box::new(fallback::NoTray);
    }

    #[test]
    fn stub_secret_store_menolak_bukan_mengarang_sukses() {
        let s = fallback::RejectingSecretStore;
        assert!(s.protect(b"rahasia").is_err());
        assert!(s.unprotect(b"blob").is_err());
    }

    #[test]
    fn stub_cover_none_dan_login_failed_jujur() {
        assert!(fallback::NoCoverDecoder.decode(b"\x89PNG", 384, 384).is_none());
        let (tx, rx) = std::sync::mpsc::channel();
        fallback::UnavailableLogin.start(tx);
        match rx.recv().unwrap() {
            LoginEvent::Failed(m) => assert!(m.contains("Fase 3")),
            other => panic!("harus Failed, dapat {other:?}"),
        }
    }

    #[test]
    fn stub_media_dan_tray_tidak_panic() {
        let mc = fallback::NoMediaControls;
        mc.set_now_playing(&fallback::sample_now_playing());
        mc.clear();
        let tr = fallback::NoTray;
        tr.set_now_playing(Some(&fallback::sample_now_playing()));
        tr.show();
        tr.hide();
    }
}
