//! MediaControls Linux: server MPRIS (`org.mpris.MediaPlayer2.oasis`)
//! lewat `mpris-server` (zbus, murni Rust). Pengganti SMTC Windows.
//!
//! Arsitektur: `MprisControls` hidup di thread UI; ia hanya mengirim
//! update `NowPlaying` ke thread MPRIS lewat kanal. Thread MPRIS
//! menjalankan `Player` (mpris-server) di `LocalPool` (Player butuh
//! runtime lokal) dan menerjemahkan tombol media OS -> `MediaCommand`
//! yang diteruskan ke engine lewat `Sender<MediaCommand>`.
//!
//! Batasan MVP (jujur): MPRIS `Seek` (offset relatif) belum dipetakan
//! karena kita tidak menyimpan posisi absolut di sisi server; yang
//! dipetakan adalah `SetPosition` (absolut) -> `MediaCommand::Seek`.
//! Properti di-emit saat `set_now_playing`/`clear` (bukan ticker).

use crate::platform::{MediaCommand, MediaControls, NowPlaying};
use crate::playback::PlaybackState;
use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use futures::task::LocalSpawnExt;
use futures::StreamExt;
use mpris_server::{Metadata, PlaybackStatus, Player, Time};
use std::rc::Rc;
use std::sync::mpsc::Sender;

enum Update {
    Set(NowPlaying),
    Clear,
    Position(f64),
}

pub struct MprisControls {
    updates: UnboundedSender<Update>,
}

impl MediaControls for MprisControls {
    fn set_now_playing(&self, np: &NowPlaying) {
        let _ = self.updates.unbounded_send(Update::Set(np.clone()));
    }
    fn clear(&self) {
        let _ = self.updates.unbounded_send(Update::Clear);
    }
    fn set_position(&self, sec: f64) {
        let _ = self.updates.unbounded_send(Update::Position(sec));
    }
}

impl MprisControls {
    /// Spawn thread MPRIS. `cmd_tx` menerima perintah tombol media OS.
    /// Gagal spawn thread = Err jujur (frontend pakai fallback no-op).
    pub fn spawn(cmd_tx: Sender<MediaCommand>) -> Result<Self, String> {
        let (updates, update_rx) = unbounded();
        std::thread::Builder::new()
            .name("mpris".into())
            .spawn(move || {
                let mut pool = futures::executor::LocalPool::new();
                pool.spawner()
                    .spawn_local(async move {
                        if let Err(e) = run(cmd_tx, update_rx).await {
                            eprintln!("MPRIS berhenti: {e}");
                        }
                    })
                    .ok();
                pool.run();
            })
            .map_err(|e| format!("thread MPRIS gagal: {e}"))?;
        Ok(Self { updates })
    }
}

async fn run(
    cmd_tx: Sender<MediaCommand>,
    mut update_rx: UnboundedReceiver<Update>,
) -> Result<(), String> {
    let player = Player::builder("oasis")
        .identity("Oasis")
        .can_play(true)
        .can_pause(true)
        .can_go_next(true)
        .can_go_previous(true)
        .can_seek(true)
        .build()
        .await
        .map_err(|e| format!("MPRIS gagal daftar: {e}"))?;

    {
        let tx = cmd_tx.clone();
        player.connect_play(move |_| {
            let _ = tx.send(MediaCommand::Play);
        });
        let tx = cmd_tx.clone();
        player.connect_pause(move |_| {
            let _ = tx.send(MediaCommand::Pause);
        });
        let tx = cmd_tx.clone();
        player.connect_play_pause(move |_| {
            let _ = tx.send(MediaCommand::Toggle);
        });
        let tx = cmd_tx.clone();
        player.connect_next(move |_| {
            let _ = tx.send(MediaCommand::Next);
        });
        let tx = cmd_tx.clone();
        player.connect_previous(move |_| {
            let _ = tx.send(MediaCommand::Previous);
        });
        let tx = cmd_tx.clone();
        player.connect_stop(move |_| {
            let _ = tx.send(MediaCommand::Stop);
        });
        // SetPosition = absolut (detik) -> engine Seek.
        player.connect_set_position(move |_p, _id, pos| {
            let secs = pos.as_micros() as f64 / 1_000_000.0;
            let _ = cmd_tx.send(MediaCommand::Seek(secs));
        });
    }

    let player = Rc::new(player);
    let p_run = player.clone();
    let p_upd = player.clone();
    let runner = async move { p_run.run().await };
    let updater = async move {
        while let Some(u) = update_rx.next().await {
            apply(&p_upd, u).await;
        }
    };
    futures::future::join(runner, updater).await;
    Ok(())
}

async fn apply(player: &Player, update: Update) {
    match update {
        Update::Clear => {
            let _ = player.set_playback_status(PlaybackStatus::Stopped).await;
            let _ = player.set_metadata(Metadata::new()).await;
            player.set_position(Time::ZERO);
        }
        Update::Position(sec) => {
            player.set_position(Time::from_micros((sec.max(0.0) * 1_000_000.0) as i64));
        }
        Update::Set(np) => {
            let status = match np.state {
                PlaybackState::Playing => PlaybackStatus::Playing,
                PlaybackState::Paused => PlaybackStatus::Paused,
                PlaybackState::Stopped => PlaybackStatus::Stopped,
            };
            let _ = player.set_playback_status(status).await;
            let metadata = Metadata::builder()
                .title(np.title)
                .artist([np.artist])
                .album(np.album)
                .length(Time::from_millis((np.duration_sec.max(0.0) * 1000.0) as i64))
                .build();
            let _ = player.set_metadata(metadata).await;
            let _ = player
                .seeked(Time::from_micros((np.position_sec.max(0.0) * 1_000_000.0) as i64))
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Track;
    use crate::platform::NowPlaying;

    fn np(state: PlaybackState) -> NowPlaying {
        NowPlaying {
            title: "Lagu".into(),
            artist: "Artis".into(),
            album: "Album".into(),
            duration_sec: 180.0,
            position_sec: 1.0,
            state,
            cover: None,
        }
    }

    /// Spawn nyata ke session bus; verifikasi service muncul dan
    /// bisa diintrospeksi lewat proxy zbus (murni-Rust). Diabaikan
    /// default karena butuh D-Bus; jalankan manual bila perlu.
    #[test]
    #[ignore]
    fn mpris_live_muncul_di_bus() {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let c = MprisControls::spawn(cmd_tx).expect("spawn thread");
        c.set_now_playing(&np(PlaybackState::Playing));
        std::thread::sleep(std::time::Duration::from_millis(600));
        use futures::executor::block_on;
        use mpris_server::zbus;
        let conn = block_on(zbus::Connection::session()).expect("session bus");
        let proxy = block_on(zbus::Proxy::new(
            &conn,
            "org.mpris.MediaPlayer2.oasis",
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        ))
        .expect("proxy");
        let status: String = block_on(proxy.get_property("PlaybackStatus")).expect("status");
        assert_eq!(status, "Playing");
        c.clear();
        drop(cmd_rx);
    }

    /// Bukti Position ikut diperbarui (set_position -> properti MPRIS).
    #[test]
    #[ignore]
    fn mpris_position_diperbarui() {
        use futures::executor::block_on;
        use mpris_server::zbus;
        use std::time::Duration;
        let (tx, _rx) = std::sync::mpsc::channel();
        let c = MprisControls::spawn(tx).expect("spawn");
        c.set_now_playing(&np(PlaybackState::Playing));
        c.set_position(42.5);
        std::thread::sleep(Duration::from_millis(500));
        let conn = block_on(zbus::Connection::session()).expect("bus");
        let proxy = block_on(zbus::Proxy::new(
            &conn,
            "org.mpris.MediaPlayer2.oasis",
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        ))
        .expect("proxy");
        let pos: i64 = block_on(proxy.get_property("Position")).expect("pos");
        assert!((pos as f64 / 1_000_000.0 - 42.5).abs() < 1.0, "pos={pos}");
    }

    #[test]
    fn metadata_dari_track() {
        let _ = np(PlaybackState::Paused); // fixture valid
        let t = Track {
            title: "X".into(),
            artist: "Y".into(),
            album: "Z".into(),
            duration_sec: 60.0,
            cover_url: None,
            source: crate::model::Source::YouTube { video_id: "v".into() },
        };
        let n = NowPlaying::from_track(&t, 0.0, PlaybackState::Stopped);
        assert_eq!(n.title, "X");
    }
}
