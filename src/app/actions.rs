use super::*;
use std::io::Read;

/// Unduh semua file update desktop ke %APPDATA%\Oasis\updates
/// + verifikasi SHA-256 tiap file (v0.1.45). Dijalankan di
/// worker thread (bukan UI). Hash/ukuran salah = Err, file
/// rusak dihapus `download_verified`, update batal.
/// - Oasis.exe: selalu.
/// - WebView2Loader.dll: HANYA kalau hash-nya berubah dari
///   yang di samping exe sekarang (atau belum ada).
/// - oasis-updater.exe: ikut diunduh kalau manifest menyebut;
///   dipasang app pas start berikutnya (helper tidak bisa
///   menimpa dirinya sendiri selagi jalan).
fn download_update_files(
    manifest: &oasis::updater::DesktopManifest,
) -> Result<oasis::updater::PendingUpdate, String> {
    use oasis::updater;
    let dir = updater::updates_dir();
    let new_exe = dir.join("Oasis.exe");
    updater::download_verified(&manifest.exe_url, &new_exe, &manifest.sha256, manifest.size)?;
    let mut loader_new = None;
    let mut loader_target = None;
    if let (Some(url), Some(sha)) = (&manifest.loader_url, &manifest.loader_sha256) {
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        {
            let target = exe_dir.join("WebView2Loader.dll");
            let cur = updater::sha256_file(&target).unwrap_or_default();
            if cur != sha.trim().to_lowercase() {
                let dest = dir.join("WebView2Loader.dll");
                updater::download_verified(url, &dest, sha, manifest.loader_size.unwrap_or(0))?;
                loader_new = Some(dest.to_string_lossy().into_owned());
                loader_target = Some(target.to_string_lossy().into_owned());
            }
        }
    }
    if let (Some(url), Some(sha)) = (&manifest.helper_url, &manifest.helper_sha256) {
        let dest = dir.join("oasis-updater.exe");
        updater::download_verified(url, &dest, sha, manifest.helper_size.unwrap_or(0))?;
    }
    let exe_path =
        std::env::current_exe().map_err(|e| format!("exe sendiri tidak ketemu: {e}"))?;
    Ok(oasis::updater::PendingUpdate {
        pid: std::process::id(),
        exe_path: exe_path.to_string_lossy().into_owned(),
        new_exe: new_exe.to_string_lossy().into_owned(),
        sha256: manifest.sha256.clone(),
        version_name: manifest.version_name.clone(),
        loader_new,
        loader_target,
    })
}

impl App {
    pub fn current_track(&self) -> Option<Track> {
        self.queue.current().cloned()
    }
    /// Lagu ini ada di playlist lokal "Lagu Disukai"?
    pub fn is_liked(&self, t: &Track) -> bool {
        self.playlists.iter().any(|p| p.name == "Lagu Disukai"
            && p.tracks.iter().any(|x| x.key() == t.key()))
    }
    /// Kolam lagu buat Library Album/Artis: playlist lokal +
    /// file lokal + lagu disukai akun (data asli saja).
    pub fn library_pool(&self) -> Vec<Track> {
        let mut out: Vec<Track> = Vec::new();
        let push = |t: &Track, out: &mut Vec<Track>| {
            if !out.iter().any(|x: &Track| x.key() == t.key()) {
                out.push(t.clone());
            }
        };
        for p in &self.playlists {
            for t in &p.tracks { push(t, &mut out); }
        }
        for t in &self.local_tracks { push(t, &mut out); }
        if let Some(sec) = self.home_sections.iter().find(|s| s.title.to_lowercase().contains("disukai")) {
            for t in &sec.songs { push(t, &mut out); }
        }
        out
    }
    /// Album unik (album, artis, jumlah lagu) dari kolam Library.
    pub fn library_albums(&self) -> Vec<(String, String, usize)> {
        let mut out: Vec<(String, String, usize)> = Vec::new();
        for t in self.library_pool() {
            if t.album.trim().is_empty() { continue; }
            if let Some(e) = out.iter_mut().find(|e| e.0 == t.album && e.1 == t.artist) {
                e.2 += 1;
            } else {
                out.push((t.album.clone(), t.artist.clone(), 1));
            }
        }
        out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        out
    }
    /// Artis unik (nama, jumlah lagu) dari kolam Library.
    pub fn library_artists(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        for t in self.library_pool() {
            if t.artist.trim().is_empty() { continue; }
            if let Some(e) = out.iter_mut().find(|e| e.0 == t.artist) {
                e.1 += 1;
            } else {
                out.push((t.artist.clone(), 1));
            }
        }
        out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        out
    }
    pub fn duration(&self) -> f64 {
        self.queue.current().map(|t| t.duration_sec).unwrap_or(0.0)
    }

    /// Satu pintu semua seek (timeline, lirik, SMTC, prev):
    /// dijepit clamp_seek, pas stream masih diambil ditunda jadi
    /// pending (bukan nyasar ke lagu lama), posisi UI langsung
    /// target dan tick tidak menimpanya balik selama engine
    /// belum sempat menerapkan (thumb lompat balik = ngebug).
    pub fn seek_to(&mut self, sec: f64) {
        let target = oasis::playback::clamp_seek(sec, self.duration());
        self.pos_sec = target;
        self.seek_committed = target;
        self.seek_at = std::time::Instant::now();
        if self.loading {
            self.pending_seek = Some(target);
        } else {
            self.engine.send(Cmd::Seek(target));
        }
        self.smtc_state();
    }

    /// Mouse dilepas sesudah drag timeline: kirim seek final
    /// sekali saja kalau gesernya beda dari klik awal.
    pub fn seek_commit(&mut self) {
        if (self.pos_sec - self.seek_committed).abs() > 0.5 {
            let target = self.pos_sec;
            self.seek_to(target);
        }
    }

    pub fn save_settings(&self) {
        oasis::settings::save(&oasis::settings::Settings {
            volume: self.volume,
            last_folder: self.local_folder.clone(),
            shuffle: self.queue.shuffle,
            repeat: self.queue.repeat,
            queue: self.queue.tracks.clone(),
            queue_index: self.queue.current_index().unwrap_or(0),
            playlists: self.playlists.clone(),
            layout_rail: self.layout_rail,
            layout_now: self.layout_now,
            layout_card: 1.0,
            layout_collapsed: self.layout_collapsed,
            layout_hidden: self.layout_hidden,
            radius_factor: self.radius_factor,
            close_to_tray: self.close_to_tray,
            hero_auto: self.hero_auto,
            lyrics_auto: self.lyrics_auto,
            lyrics_highlight: self.lyrics_highlight,
            audio_output: self.audio_output.clone(),
            np_mode: self.np_mode,
            detail_view: self.detail_view,
            lyric_translate: self.lyric_translate,
            lyric_translate_lang: self.lyric_translate_lang.clone(),
            theme: self.theme,
            keep_screen: self.keep_screen,
            timeline_style: self.timeline_style,
            romanization: self.romanization,
            crossfade: self.crossfade,
            crossfade_secs: self.crossfade_secs,
            hide_explicit: self.hide_explicit,
            hide_video: self.hide_video,
            quality_stream: self.quality_stream,
            video_quality: self.video_quality,
            update_last_check: self.update_last_check.clone(),
            update_last_result: self.update_last_result.clone(),
            hidden_tracks: self.hidden_tracks.clone(),
            hidden_artists: self.hidden_artists.clone(),
            hidden_track_names: self.hidden_track_names.clone(),
            lyric_mappings: self.lyric_mappings.clone(),
            autoplay: self.autoplay,
            downloads: self.downloads.clone(),
            window: self.win_normal.map(|mut p| {
                p.maximized = self.maximized;
                p
            }),
        });
    }

    pub fn fetch_account_photo(&mut self) {
        if self.account_bmp.is_some() { return; }
        if let Some(s) = &self.auth {
            if !s.account_photo.is_empty() {
                let url = s.account_photo.clone();
                self.fetch_thumb_urls(vec![("account-photo".into(), url)], false);
            }
        }
    }

    pub fn do_search(&mut self) {
        let q = self.search_text.trim().to_string();
        if q.is_empty() {
            self.status = "Ketik dulu judul atau artisnya.".into();
            return;
        }
        // v0.1.46: cari dari kotak Home = pindah ke Jelajah
        // sesudah Enter (hasil tampil di sana, kotak yang sama
        // isinya ikut), bukan diam di Home tanpa hasil.
        if self.tab == Tab::Home {
            self.tab = Tab::YouTube;
            self.detail = None;
            self.artist_page = None;
        }
        self.nav.push(oasis::nav::Route::Search { query: q.clone() });
        self.search_query(q);
    }

    /// Jalankan pencarian tanpa push history (dipakai
    /// apply_route / Mood / kategori — pemanggil yang push).
    pub fn search_query(&mut self, q: String) {
        self.loading = true;
        self.status = format!("Mencari \"{q}\" di YouTube Music…");
        let tx = self.tx.clone();
        self.spawn(move || {
            let _ = tx.send(Msg::SearchDone(oasis::innertube::search(&q)));
        });
    }

    /// Terapkan satu rute history (back/forward) TANPA push
    /// baru — ini yang mengembalikan halaman, bukan push.
    pub fn apply_route(&mut self, route: oasis::nav::Route) {
        self.close_floating();
        self.detail = None;
        self.artist_page = None;
        self.builder_open = false;
        self.list_scroll = 0.0;
        match route {
            oasis::nav::Route::Home => {
                self.tab = Tab::Home;
                self.load_home();
            }
            oasis::nav::Route::Explore => {
                self.tab = Tab::YouTube;
                self.yt_results.clear();
                self.search_text.clear();
                self.load_categories();
            }
            oasis::nav::Route::Library => {
                self.tab = Tab::Playlist;
            }
            oasis::nav::Route::Local => {
                self.tab = Tab::Local;
            }
            oasis::nav::Route::History => {
                self.tab = Tab::History;
            }
            oasis::nav::Route::Settings => {
                self.tab = Tab::Settings;
            }
            oasis::nav::Route::Detail { title, browse_id } => {
                self.tab = Tab::Home;
                self.open_detail_by_browse(title, browse_id);
            }
            oasis::nav::Route::LocalDetail { title } => {
                self.tab = Tab::Home;
                self.open_local_detail(&title);
            }
            oasis::nav::Route::Search { query } => {
                self.tab = Tab::YouTube;
                self.search_text = query.clone();
                self.search_query(query);
            }
            oasis::nav::Route::Artist { browse_id, name } => {
                self.tab = Tab::Home;
                self.open_artist_by_id(browse_id, name);
            }
            oasis::nav::Route::Radio { title } => {
                self.tab = Tab::YouTube;
                self.search_text = title.clone();
                self.status = format!("Radio {title} sudah habis diputar ulang? Buka lagi dari menu lagu.");
            }
        }
    }

    pub fn go_back(&mut self) {
        if let Some(route) = self.nav.back().cloned() {
            self.apply_route(route);
        }
    }

    pub fn go_forward(&mut self) {
        if let Some(route) = self.nav.forward().cloned() {
            self.apply_route(route);
        }
    }

    /// Buka detail playlist/album dari browse_id (dipakai
    /// HomeCard + history). Push history di pemanggil.
    pub fn open_detail_by_browse(&mut self, title: String, browse_id: String) {
        self.loading = true;
        self.status = format!("Membuka playlist {title}…");
        let tx = self.tx.clone();
        let session = self.auth.clone();
        self.spawn(move || {
            let result = match &session {
                Some(s) => oasis::innertube::playlist_tracks_auth(&browse_id, &s.cookie)
                    .or_else(|_| oasis::innertube::playlist_tracks(&browse_id)),
                None => oasis::innertube::playlist_tracks(&browse_id),
            };
            let _ = tx.send(Msg::PlaylistTracksDone { title, result });
        });
    }

    /// Buka detail lokal dari judul (Lagu Disukai / Downloaded /
    /// nama playlist lokal). Dipakai history + rail Downloads.
    pub fn open_local_detail(&mut self, title: &str) {
        if title == "Downloaded" {
            self.open_downloads_detail();
            return;
        }
        if let Some(p) = self.playlists.iter().find(|p| p.name == title) {
            let tracks = p.tracks.clone();
            self.detail = Some(Detail { title: title.to_string(), tracks });
            self.tab = Tab::Home;
            self.list_scroll = 0.0;
            return;
        }
        if title.to_lowercase().contains("disukai") {
            if let Some(sec) = self.home_sections.iter().find(|s| s.title.to_lowercase().contains("disukai")) {
                self.detail = Some(Detail { title: sec.title.clone(), tracks: sec.songs.clone() });
                self.tab = Tab::Home;
                self.list_scroll = 0.0;
                return;
            }
            if self.auth.is_some() {
                self.status = "Lagu disukai belum kebaca. Buka Home buat muat ulang.".into();
                self.load_home();
            } else {
                self.status = "Lagu disukai butuh login Google dulu.".into();
            }
            return;
        }
        self.status = format!("\"{title}\" tidak ketemu lagi.");
    }

    /// Detail Downloaded: hanya file yang masih utuh di disk.
    /// File hilang/rusak tidak ditampilkan (jujur, bukan baris mati).
    pub fn open_downloads_detail(&mut self) {
        let ok: Vec<Track> = self
            .downloads
            .iter()
            .filter(|d| oasis::downloads::verify_on_disk(d))
            .map(|d| d.as_track())
            .collect();
        let n = self.downloads.len();
        if ok.len() < n {
            self.status = format!(
                "Downloaded: {} dari {n} file masih ada ({} hilang/rusak, tidak ditampilkan).",
                ok.len(),
                n - ok.len()
            );
        } else {
            self.status = format!("Downloaded: {} lagu offline.", ok.len());
        }
        self.detail = Some(Detail { title: "Downloaded".into(), tracks: ok });
        self.tab = Tab::Home;
        self.list_scroll = 0.0;
    }

    /// Muat kategori Jelajah dari server sekali per sesi
    /// (v0.1.46, port APK v31). Gagal = status jujur + kartu
    /// kosong (bukan kategori karangan).
    pub fn load_categories(&mut self) {
        if self.explore_cats_requested {
            return;
        }
        self.explore_cats_requested = true;
        let tx = self.tx.clone();
        self.spawn(move || {
            let _ = tx.send(Msg::CategoriesDone(oasis::innertube::categories()));
        });
    }

    /// Cover asli satu kategori (lazy, satu thread per kategori
    /// yang belum dicoba — pola APK: sekuensial + cache).
    pub fn load_category_cover(&mut self, params: String) {
        if self.explore_covers.contains_key(&params) {
            return;
        }
        self.explore_covers.insert(params.clone(), None);
        let tx = self.tx.clone();
        self.spawn(move || {
            let cover = oasis::innertube::category_cover(&params);
            let _ = tx.send(Msg::CatCoverDone { params, cover });
        });
    }

    /// Radio dari satu lagu benih (v0.1.46, port APK v29).
    /// `auto` = autoplay habis antrean (ditambah ke antrean,
    /// bukan ganti); manual = ganti antrean + putar.
    pub fn start_radio(&mut self, video_id: String, title: String, auto: bool) {
        if self.radio_pending {
            return;
        }
        self.radio_pending = true;
        self.radio_auto = auto;
        self.status = format!("Memuat radio {title}…");
        let tx = self.tx.clone();
        self.spawn(move || {
            let _ = tx.send(Msg::RadioDone(oasis::innertube::radio(&video_id)));
        });
    }

    /// Halaman artis dari nama (v0.1.46, port APK v8): cari
    /// dulu browseId channel-nya, lalu muat halamannya. Dua
    /// langkah di satu worker supaya UI tidak ngeblok.
    pub fn open_artist_by_name(&mut self, name: String) {
        if self.artist_loading {
            return;
        }
        self.artist_loading = true;
        self.status = format!("Membuka halaman {name}…");
        let tx = self.tx.clone();
        self.spawn(move || {
            let res = oasis::innertube::artist_search(&name)
                .and_then(|id| oasis::innertube::artist_page(&id));
            let _ = tx.send(Msg::ArtistDone(res));
        });
    }

    pub fn open_artist_by_id(&mut self, browse_id: String, name: String) {
        if self.artist_loading {
            return;
        }
        self.artist_loading = true;
        self.status = format!("Membuka halaman {name}…");
        let tx = self.tx.clone();
        self.spawn(move || {
            let _ = tx.send(Msg::ArtistDone(oasis::innertube::artist_page(&browse_id)));
        });
    }

    /// About the artist panel kanan (revisi Resona 0.1.47):
    /// muat halaman artis lagu yang sedang diputar (sekali
    /// per lagu, cuma pas panel kanan kelihatan w>=1080).
    /// Gagal = panel pakai fallback jujur, jangan karang bio.
    pub fn maybe_load_np_artist(&mut self) {
        if self.w < 1080.0 || self.np_artist_loading {
            return;
        }
        let Some(t) = self.current_track() else { return };
        if !matches!(t.source, Source::YouTube { .. }) || t.artist.trim().is_empty() {
            return;
        }
        let key = t.key();
        if key == self.np_artist_key {
            return;
        }
        self.np_artist_key = key.clone();
        self.np_artist = None;
        self.np_artist_loading = true;
        let name = t.artist.split(',').next().unwrap_or(&t.artist).trim().to_string();
        let tx = self.tx.clone();
        self.spawn(move || {
            let res = oasis::innertube::artist_search(&name)
                .and_then(|id| oasis::innertube::artist_page(&id));
            let _ = tx.send(Msg::NpArtistDone { key, result: res });
        });
    }

    /// "Tidak tertarik" (v0.1.46, port APK v21): sembunyikan
    /// lagu ini dari Home (key), simpan persisten.
    pub fn hide_track(&mut self, t: &Track) {
        let key = t.key();
        if !self.hidden_tracks.contains(&key) {
            self.hidden_tracks.push(key.clone());
            self.hidden_track_names.insert(key, format!("{} — {}", t.title, t.artist));
            self.save_settings();
        }
        self.status = format!("\u{201c}{}\u{201d} disembunyikan dari Home. Batalkan di Pengaturan > Rekomendasi.", t.title);
    }

    pub fn hide_artist(&mut self, t: &Track) {
        let first = t.artist.split(',').next().unwrap_or(&t.artist).trim().to_string();
        if !first.is_empty() && !self.hidden_artists.iter().any(|a| a.eq_ignore_ascii_case(&first)) {
            self.hidden_artists.push(first.clone());
            self.save_settings();
        }
        self.status = format!("Artis {first} disembunyikan dari Home. Batalkan di Pengaturan > Rekomendasi.");
    }

    /// Kartu Featured Home (revisi Resona 0.1.47): playlist
    /// pertama dari server di semua seksi Home — data asli
    /// (judul/cover dari server). Kalau server tidak
    /// mengirim playlist itu, kartu tidak digambar; jangan
    /// karang judul "Indo Indie On Repeat".
    pub fn featured_playlist(&self) -> Option<oasis::model::PlaylistCard> {
        self.home_sections
            .iter()
            .flat_map(|s| s.playlists.iter())
            .next()
            .cloned()
    }

    /// Lagu hero yang sedang tampil (buat eye-off + nama artis).
    /// Dari daftar TAMPIL (filter "tidak tertarik" ikut).
    pub fn hero_track(&self) -> Option<Track> {
        let songs = self.first_visible_songs();
        songs.get(self.hero_idx.min(songs.len().saturating_sub(1))).cloned()
    }

    /// Unduh lagu offline (v0.1.46, port APK v26): ambil URL
    /// stream dulu (kualitas download = kualitas stream),
    /// lalu unduh + verifikasi di worker.
    pub fn start_download(&mut self, track: Track) {
        if self.download_busy {
            self.status = "Masih ada unduhan yang jalan, tunggu selesai dulu.".into();
            return;
        }
        let video_id = match &track.source {
            Source::YouTube { video_id } => video_id.clone(),
            Source::Local { .. } => {
                self.status = "Lagu lokal sudah ada di perangkat.".into();
                return;
            }
        };
        if self.downloads.iter().any(|d| d.video_id == video_id) {
            self.status = format!("\u{201c}{}\u{201d} sudah diunduh.", track.title);
            return;
        }
        self.download_busy = true;
        self.status = format!("Mengunduh \u{201c}{}\u{201d}…", track.title);
        let tx = self.tx.clone();
        let visitor = self.visitor.clone();
        self.spawn(move || {
            let res = oasis::innertube::stream_url(&video_id, visitor.as_deref())
                .and_then(|info| oasis::downloads::download_track(&track, &info.url));
            let _ = tx.send(Msg::DownloadDone(res));
        });
    }

    /// Buka dialog cari lirik manual (v0.1.46, port APK v28).
    pub fn open_lyric_candidates(&mut self) {
        let Some(t) = self.current_track() else { return };
        if self.lyric_cand_busy {
            return;
        }
        self.lyric_cand_busy = true;
        self.lyric_cand_open = true;
        self.lyric_candidates.clear();
        self.lyric_cand_key = t.key();
        let (title, artist, dur) = (t.title.clone(), t.artist.clone(), t.duration_sec);
        let tx = self.tx.clone();
        let key = t.key();
        self.spawn(move || {
            let cands = oasis::lrclib::search_candidates(&title, &artist, dur);
            let _ = tx.send(Msg::LyricCandidatesDone { key, cands });
        });
    }

    /// Terapkan pilihan lirik manual: simpan mapping + ambil
    /// lirik id itu (bukan fetch otomatis lagi).
    pub fn apply_lyric_pick(&mut self, idx: usize) {
        let Some(cand) = self.lyric_candidates.get(idx).cloned() else { return };
        let key = self.lyric_cand_key.clone();
        self.lyric_mappings.insert(key.clone(), cand.id);
        self.save_settings();
        self.lyric_cand_open = false;
        self.status = format!("Lirik dipilih: {} — {}.", cand.title, cand.artist);
        self.refetch_lyrics();
    }

    /// Ambil ulang lirik lagu sekarang (sesudah pilih/hapus
    /// mapping manual).
    pub fn refetch_lyrics(&mut self) {
        let Some(t) = self.current_track() else { return };
        let key = t.key();
        let mapping = self.lyric_mappings.get(&key).copied();
        let (title, artist, album, dur) = (
            t.title.clone(), t.artist.clone(), t.album.clone(), t.duration_sec,
        );
        let tx = self.tx.clone();
        self.spawn(move || {
            let lyrics = oasis::lrclib::fetch_lyrics_mapped(&title, &artist, &album, dur, mapping);
            let _ = tx.send(Msg::Lyrics { key, lyrics });
        });
    }

    /// Commit drag reorder 6-titik (v0.1.46, port APK v27):
    /// pindah SEKALI pas lepas + simpan persisten.
    pub fn commit_drag(&mut self) {
        if let Some((from, to)) = self.queue_drag.take() {
            if self.queue.move_to(from, to) {
                self.status = format!("Antrean diurut ulang: lagu nomor {} pindah ke {}.", from + 1, to + 1);
                self.save_settings();
            }
        }
        if let Some((from, to)) = self.pl_drag.take() {
            if let Some(open) = self.pl_open {
                if let Some(p) = self.playlists.get_mut(open) {
                    if p.move_track(from, to) {
                        self.status = format!("Playlist {} diurut ulang.", p.name);
                        self.save_settings();
                    }
                }
            }
        }
    }

    /// Hitung tujuan drag dari posisi mouse (dipanggil tiap
    /// mousemove pas drag aktif). `y` = koordinat konten
    /// (sudah termasuk TITLEBAR_H, sama kayak geometri draw).
    pub fn update_drag_target(&mut self, y: f32) {
        if let Some((from, _)) = self.queue_drag {
            if let Some((top, row_h, start)) = self.drag_geom_queue {
                let rel = ((y - top) / row_h).floor() as i32;
                let n = self.queue.tracks.len();
                let to = (start as i32 + rel).clamp(0, n.saturating_sub(1) as i32) as usize;
                self.queue_drag = Some((from, to));
            }
        }
        if let Some((from, _)) = self.pl_drag {
            if let Some((top, row_h)) = self.drag_geom_pl {
                if let Some(open) = self.pl_open {
                    let n = self.playlists.get(open).map(|p| p.tracks.len()).unwrap_or(0);
                    let rel = ((y - top) / row_h).floor() as i32;
                    let to = rel.clamp(0, n.saturating_sub(1) as i32) as usize;
                    self.pl_drag = Some((from, to));
                }
            }
        }
    }

    /// Home dimuat lazy sesudah window tampil (tick pertama), bukan
    /// saat launch: baseline idle tidak naik gara-gara rekomendasi.
    pub fn load_home(&mut self) {
        if self.home_requested {
            return;
        }
        self.home_requested = true;
        self.loading = true;
        let tx = self.tx.clone();
        let session = self.auth.clone();
        self.spawn(move || {
            // Login ada: Home personal dulu. Sesi ditolak/
            // kedaluwarsa BUKAN akhir dunia — jatuh ke Home umum,
            // status jujur.
            if let Some(s) = session {
                match oasis::innertube::home_personal(&s.cookie) {
                    Ok(sections) => {
                        let _ = tx.send(Msg::HomeDone(Ok(sections), None));
                        return;
                    }
                    Err(e) => {
                        let note = format!(
                            "Data personal ditolak ({e}). Ini Home umum; coba logout lalu login lagi."
                        );
                        let _ = tx.send(Msg::HomeDone(oasis::innertube::home(), Some(note)));
                        return;
                    }
                }
            }
            let _ = tx.send(Msg::HomeDone(oasis::innertube::home(), None));
        });
    }

    /// Login simpel kayak Resona: klik -> jendela login Google
    /// kebuka -> dia login -> beres. Tanpa Client ID.
    pub fn start_login(&mut self) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.auth_panel = false;
        self.auth_focus = false;
        self.status = "Jendela login Google kebuka, login kayak biasa di sana…".into();
        login::open_login_window(self.tx.clone(), self.hwnd.0 as isize);
    }

    /// Cadangan kalau Google nolak jendela tertanam: tempel cookie
    /// sesi dari browser biasa. Tetap tanpa Client ID.
    pub fn save_cookie_login(&mut self) {
        match oasis::auth::normalize_cookie(&self.auth_cookie_text) {
            Some(cookie) => {
                let session = oasis::auth::Session {
                    cookie,
                    account_name: String::new(),
                    account_photo: String::new(),
                };
                match oasis::auth::save_session(&session) {
                    Ok(()) => {
                        self.auth_cookie_text.clear();
                        self.auth_panel = false;
                        self.auth_focus = false;
                        self.finish_login(session);
                    }
                    Err(e) => self.status = format!("Sesi gagal disimpan: {e}"),
                }
            }
            None => {
                self.status =
                    "Cookie itu tidak ada SAPISID-nya, bukan sesi login Google. Cek lagi tempelannya."
                        .into();
            }
        }
    }

    /// Sesudah sesi didapat (jendela login / tempel cookie): ambil
    /// nama akun di background, muat Home personal.
    pub fn finish_login(&mut self, session: oasis::auth::Session) {
        self.auth_busy = false;
        let tx = self.tx.clone();
        let cookie = session.cookie.clone();
        self.spawn(move || {
            let mut s = session;
            let (name, photo) = oasis::innertube::account_info(&cookie);
            if let Some(name) = name { s.account_name = name; }
            if let Some(photo) = photo { s.account_photo = photo; }
            let _ = oasis::auth::save_session(&s);
            let _ = tx.send(Msg::AuthDone(Ok(s)));
        });
        self.status = "Login kebaca. Memuat Home personal…".into();
    }

    pub fn create_playlist(&mut self) {
        let name = self.pl_name_text.trim().to_string();
        let name = if name.is_empty() {
            format!("Playlist {}", self.playlists.len() + 1)
        } else {
            name
        };
        self.playlists.push(oasis::model::Playlist::new(name.clone()));
        self.pl_name_text.clear();
        self.status = format!("Playlist \"{name}\" dibuat.");
        self.save_settings();
    }

    fn add_track_to_playlist(&mut self, idx: usize) {
        let Some(track) = self.add_menu.take() else { return };
        if idx >= self.playlists.len() {
            return;
        }
        let title = track.title.clone();
        let pl_name = self.playlists[idx].name.clone();
        if self.playlists[idx].add(track) {
            self.status = format!("\"{title}\" masuk ke {pl_name}.");
        } else {
            self.status = format!("\"{title}\" sudah ada di {pl_name}.");
        }
        self.save_settings();
    }

    pub fn spawn_scan(&mut self, folder: String) {
        self.loading = true;
        self.status = format!("Memindai {folder}…");
        let tx = self.tx.clone();
        self.spawn(move || {
            let tracks = oasis::local::scan_folder(std::path::Path::new(&folder));
            let _ = tx.send(Msg::LocalScan { folder, tracks });
        });
    }

    /// Cek manifest update desktop di worker (v0.1.45): tidak
    /// blokir UI thread, hasil balik lewat Msg::UpdateChecked.
    /// `manual` = tombol Settings (gagal = status jujur);
    /// cek otomatis gagal = diam, Settings yang bicara.
    pub fn check_update(&mut self, manual: bool) {
        if self.update_checking {
            if manual {
                self.status = "Masih mengecek update…".into();
            }
            return;
        }
        self.update_checking = true;
        self.status = "Mengecek update…".into();
        let tx = self.tx.clone();
        self.spawn(move || {
            let result = oasis::updater::fetch_manifest();
            let _ = tx.send(Msg::UpdateChecked(result, manual));
        });
    }

    /// Unduh file update di worker (exe + loader kalau hash
    /// berubah + helper), verifikasi SHA-256 di sana. Hasil
    /// balik lewat Msg::UpdateDownloaded; kalau Ok, apply
    /// otomatis (user sudah setuju di popup "Update sekarang").
    pub fn start_update_download(&mut self, manifest: oasis::updater::DesktopManifest) {
        if self.update_downloading {
            self.status = "Update masih diunduh…".into();
            return;
        }
        self.update_downloading = true;
        self.status = format!("Mengunduh Oasis {}…", manifest.version_name);
        let tx = self.tx.clone();
        self.spawn(move || {
            let result = download_update_files(&manifest);
            let _ = tx.send(Msg::UpdateDownloaded(result));
        });
    }

    /// Pasang update yang sudah diunduh + terverifikasi: tulis
    /// pending.json, luncurkan helper detached, lalu keluar.
    /// Musik BERHENTI di sini (app keluar, helper ganti exe,
    /// app jalan lagi) — by design, jangan diklaim update
    /// jalan sambil lagu tetap muter.
    pub fn apply_update(&mut self) {
        let Some(pending) = self.update_pending.clone() else {
            self.status = "Tidak ada update yang siap dipasang.".into();
            return;
        };
        if let Err(e) = oasis::updater::write_pending(&pending) {
            self.status = format!("Update batal: {e}");
            return;
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        let Some(helper) = exe_dir.map(|d| d.join("oasis-updater.exe")) else {
            self.status = "Update batal: folder exe tidak ketemu.".into();
            return;
        };
        if !helper.exists() {
            self.status = "Update batal: oasis-updater.exe tidak ada di samping Oasis.exe.".into();
            return;
        }
        let pending_path = oasis::updater::pending_path();
        match std::process::Command::new(&helper).arg(&pending_path).spawn() {
            Ok(_) => {
                self.save_settings();
                self.quit = true;
                unsafe {
                    let _ = PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            Err(e) => {
                self.status = format!("Update batal: helper gagal diluncurkan: {e}");
            }
        }
    }

    pub fn on_drop(&mut self, paths: Vec<String>) {
        for p in &paths {
            let path = std::path::Path::new(p);
            if path.is_dir() {
                self.tab = Tab::Local;
                self.local_folder = Some(p.clone());
                self.spawn_scan(p.clone());
                return;
            }
        }
        let tracks: Vec<Track> = paths
            .iter()
            .filter(|p| oasis::local::is_audio(std::path::Path::new(p)))
            .map(|p| oasis::local::track_from_file(std::path::Path::new(p)))
            .collect();
        if !tracks.is_empty() {
            self.tab = Tab::Local;
            self.local_tracks = tracks;
            self.status = format!("{} file dari drag-drop.", self.local_tracks.len());
            self.list_scroll = 0.0;
        }
    }

    /// Hasil search lirik saat ini (indeks baris).
    pub fn lyrics_matches(&self) -> Vec<usize> {
        match &self.lyrics {
            Some(l) => oasis::lrc::find_matches(&l.lines, &self.lyrics_query),
            None => Vec::new(),
        }
    }

    /// Query berubah: tuju hasil pertama, scroll baris itu ke
    /// tengah vertikal panel (ruang atas-bawah seimbang).
    pub fn lyrics_query_changed(&mut self) {
        self.lyrics_match = 0;
        if let Some(&line) = self.lyrics_matches().first() {
            self.lyrics_scroll_to(line);
        }
    }

    /// Lompat antar hasil search (wrap), baris tujuan ke tengah.
    pub fn lyrics_jump_match(&mut self, dir: i32) {
        let m = self.lyrics_matches();
        if m.is_empty() {
            return;
        }
        let n = m.len() as i32;
        self.lyrics_match = ((self.lyrics_match as i32 + dir).rem_euclid(n)) as usize;
        self.lyrics_scroll_to(m[self.lyrics_match]);
    }

    /// Scroll supaya baris `line` tepat di tengah tinggi area
    /// lirik. Area lirik: top 104 (judul+search) s.d. atas
    /// nowbar; geometri sama dengan draw_lyrics. Scroll boleh
    /// negatif: baris pertama/terakhir tetap bisa middle
    /// vertikal dengan ruang kosong atas/bawah secukupnya
    /// (Mr Wan 18:00 WIB).
    /// Tinggi tiap baris lirik: baris panjang yang wrap 2
    /// baris dapat tinggi dobel (dulu pill 34px motong teks
    /// wrap, kelihatan di screenshot 20:29 WIB). Estimasi
    /// lebar karakter f14/f16, bukan layout per baris.
    pub fn lyric_heights(&self, panel_w: f32) -> Vec<f32> {
        let Some(l) = &self.lyrics else { return Vec::new() };
        let text_w = (panel_w - PAD * 2.0 - 16.0).max(80.0);
        l.lines.iter().enumerate().map(|(i, line)| {
            let est = line.text.chars().count() as f32 * 7.6;
            let rows = (est / text_w).ceil().clamp(1.0, 3.0);
            // Baris terjemahan di bawah asli (APK v28 tinggi
            // baris 56->80): slot desktop +24 cuma buat baris
            // yang terjemahannya beneran tampil, biar center+
            // middle dan pill tidak motong teks.
            let trans = self.translation_line(i);
            let extra = if oasis::translate::show_line(&line.text, trans) {
                let test = trans.unwrap_or("").chars().count() as f32 * 6.4;
                let trows = (test / text_w).ceil().clamp(1.0, 2.0);
                24.0 * trows
            } else {
                0.0
            };
            34.0 * rows + extra
        }).collect()
    }

    /// Baris terjemahan indeks i (None kalau mati/belum ada).
    pub fn translation_line(&self, i: usize) -> Option<&str> {
        if !self.lyric_translate {
            return None;
        }
        self.translation.as_ref()?.get(i).map(|s| s.as_str())
    }

    /// Muat terjemahan lirik sekarang kalau toggle nyala
    /// (port maybeLoadTranslation APK v28): cache persisten
    /// dulu, baru jaringan di worker; status loading/error
    /// jujur, hasil basi dibuang lewat key lagu|bahasa|hash.
    pub fn maybe_load_translation(&mut self) {
        let Some(l) = &self.lyrics else { return };
        if l.lines.is_empty() || self.lyrics_key.is_empty() {
            return;
        }
        if !self.lyric_translate {
            self.translation = None;
            self.translation_key.clear();
            self.translation_loading = false;
            self.translation_status.clear();
            return;
        }
        let texts: Vec<String> = l.lines.iter().map(|x| x.text.clone()).collect();
        let lang_label = self.lyric_translate_lang.clone();
        let lang = oasis::translate::code_for(&lang_label);
        let hash = oasis::translate::lyrics_hash(&texts);
        let key = oasis::translate::cache_key(&self.lyrics_key, lang, &hash);
        if key == self.translation_key && self.translation.is_some() {
            self.translation_status = "Terjemahan aktif".into();
            return;
        }
        if let Some(cached) = oasis::translate::cached(&key) {
            if cached.len() == texts.len() {
                self.translation = Some(cached);
                self.translation_key = key;
                self.translation_loading = false;
                self.translation_status = "Terjemahan aktif".into();
                return;
            }
        }
        if self.translation_loading && key == self.translation_key {
            return;
        }
        self.translation_key = key.clone();
        self.translation_loading = true;
        self.translation_status = "Menerjemahkan…".into();
        let tx = self.tx.clone();
        self.spawn(move || {
            let result = oasis::translate::translate(&texts, lang);
            if let Ok(r) = &result {
                oasis::translate::cache_put(&key, r.lines.clone());
            }
            let _ = tx.send(Msg::Translation { key, lang_label, result });
        });
    }
    pub fn lyrics_scroll_to(&mut self, line: usize) {
        let top = 104.0;
        let bottom = self.h - NOWBAR_H - 16.0;
        let heights = self.lyric_heights(self.layout_now);
        let offset: f32 = heights.iter().take(line).sum();
        let lh = heights.get(line).copied().unwrap_or(34.0);
        self.lyrics_scroll = offset - (bottom - top) / 2.0 + lh / 2.0;
    }

    /// Auto-hide panel melayang (Mr Wan 23:03 WIB): menu
    /// titik-tiga, sleep, queue, tambah playlist, panel login
    /// wajib nutup klik luar + Esc, jangan stay kebuka.
    pub fn close_floating(&mut self) {
        self.queue_open = false;
        self.sleep_menu = false;
        self.more_menu = false;
        self.output_menu = false;
        self.add_menu = None;
        self.auth_panel = false;
        self.auth_focus = false;
        self.translate_menu = false;
        self.np_menu = false;
        self.detail_menu = false;
        self.timeline_menu = false;
        self.theme_menu = false;
        self.quality_menu = false;
        self.update_popup = false;
        self.lyric_cand_open = false;
    }

    /// Hide explicit/video APK: heuristik judul sama persis
    /// (server tidak kirim flag ke daftar desktop). Logika di
    /// builder.rs biar generate builder + tes pakai yang sama.
    pub fn filtered_out(&self, t: &Track) -> bool {
        oasis::builder::is_filtered(&t.title, &t.artist, self.hide_explicit, self.hide_video)
    }

    /// Lagu Home yang TAMPIL di seksi ke-`sec` (sesudah filter
    /// "tidak tertarik", v0.1.46). SEMUA indeks Home
    /// (HomeSong / AddMenu kind 2 / hero) memakai daftar ini,
    /// bukan home_sections mentah — display (draw_home) +
    /// handler satu aturan, klik tidak pernah salah lagu.
    pub fn visible_home_songs(&self, sec: usize) -> Vec<Track> {
        self.home_sections
            .get(sec)
            .map(|s| {
                s.songs
                    .iter()
                    .filter(|t| {
                        !oasis::hidden::is_hidden(t, &self.hidden_tracks, &self.hidden_artists)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Lagu tampil seksi pertama yang ada lagunya (hero /
    /// grid / quick picks).
    pub fn first_visible_songs(&self) -> Vec<Track> {
        let Some(sec) = self.home_sections.iter().position(|s| !s.songs.is_empty()) else {
            return Vec::new();
        };
        self.visible_home_songs(sec)
    }

    pub fn builder_choices(&self) -> oasis::builder::Choices {
        oasis::builder::Choices {
            mood: self.builder_mood,
            seed: self.builder_seed.trim().to_string(),
            genre: self.builder_genre,
            energy: self.builder_energy,
            lang: self.builder_lang,
            era: self.builder_era,
            count_idx: self.builder_count,
        }
    }

    /// Playlist Builder: generate di background (prep doc):
    /// 1) kueri utama search, 2) seed -> radio dari 1-2 lagu
    /// benih, 3) lagu dari halaman kategori mood server,
    /// 4) kueri cadangan kalau masih kurang. Gabung/dedupe/
    /// filter/potong di builder.rs. Hasil kurang = jujur,
    /// jangan diisi lagu asal biar angka pas.
    pub fn generate_builder(&mut self, regen: bool) {
        if self.builder_busy {
            return;
        }
        let choices = self.builder_choices();
        let mut queries = oasis::builder::build_queries(&choices);
        if regen {
            // "Cari lagi": kueri cadangan duluan, hasil bisa
            // beda tanpa mengarang lagu.
            queries.rotate_left(1);
        }
        let count = choices.count();
        let hide_explicit = self.hide_explicit;
        let hide_video = self.hide_video;
        // v0.1.36: buang lagu yang sudah dikenal — antrean tersimpan,
        // semua playlist lokal (disukai + Builder sebelumnya), dan
        // seksi Riwayat server di Home. Bukan lagu baru = dibuang.
        let mut exclude: std::collections::HashSet<String> = std::collections::HashSet::new();
        for t in &self.queue.tracks {
            exclude.insert(t.key());
        }
        for pl in &self.playlists {
            for t in &pl.tracks {
                exclude.insert(t.key());
            }
        }
        if let Some(sec) = self.home_sections.iter().find(|s| s.title.contains("Riwayat")) {
            for t in &sec.songs {
                exclude.insert(t.key());
            }
        }
        let allow_long = oasis::builder::wants_longform(&choices);
        self.builder_busy = true;
        self.builder_note.clear();
        self.builder_requested = count;
        self.builder_saved = None;
        self.status = format!(
            "Membuat playlist {}…",
            choices.summary()
        );
        let tx = self.tx.clone();
        self.spawn(move || {
            let mut notes: Vec<String> = Vec::new();
            let mut sources: Vec<Vec<Track>> = Vec::new();
            let mut fetched = 0usize; // kueri build_queries yang sudah dicoba
            let mut seed_tracks: Vec<Track> = Vec::new();
            match oasis::innertube::search(&queries[0]) {
                Ok((tracks, _)) => sources.push(tracks),
                Err(e) => notes.push(format!("pencarian utama gagal: {e}")),
            }
            fetched = 1;
            if !choices.seed.is_empty() {
                match oasis::innertube::search(&choices.seed) {
                    Ok((seeds, _)) => {
                        seed_tracks = seeds.clone();
                        let mut used = 0;
                        for seed in seeds.iter().take(3) {
                            if used >= 2 {
                                break;
                            }
                            let Source::YouTube { video_id } = &seed.source else {
                                continue;
                            };
                            match oasis::innertube::radio(video_id) {
                                Ok(tracks) => {
                                    sources.push(tracks);
                                    used += 1;
                                }
                                Err(e) => notes.push(format!("radio {} gagal: {e}", seed.title)),
                            }
                        }
                        if used == 0 {
                            notes.push("seed tidak ketemu lagunya di YouTube Music".into());
                        }
                    }
                    Err(e) => notes.push(format!("cari seed gagal: {e}")),
                }
            }
            match oasis::innertube::categories() {
                Ok(cats) => {
                    if let Some(params) =
                        oasis::builder::category_params_for_mood(&cats, choices.mood())
                    {
                        match oasis::innertube::category_tracks(&params) {
                            Ok(tracks) => sources.push(tracks),
                            Err(e) => notes.push(format!("kategori mood gagal: {e}")),
                        }
                    }
                }
                Err(e) => notes.push(format!("daftar kategori gagal: {e}")),
            }
            let have: usize = sources.iter().map(|s| s.len()).sum();
            if have < count {
                for q in queries.iter().skip(1) {
                    match oasis::innertube::search(q) {
                        Ok((tracks, _)) => sources.push(tracks),
                        Err(e) => notes.push(format!("pencarian cadangan gagal: {e}")),
                    }
                    fetched += 1;
                    let have2: usize = sources.iter().map(|s| s.len()).sum();
                    if have2 >= count {
                        break;
                    }
                }
            }
            let (mut tracks, mut skipped) =
                oasis::builder::merge(sources, count, hide_explicit, hide_video, &exclude, allow_long);
            // (5) Hasil masih kurang SESUDAH filter (banyak yang
            // dibuang karena panjang/sudah dikenal): cari lagi dari
            // sumber lain — kueri yang belum dicoba + radio benih
            // ke-4/5 — lalu gabung ulang. Jangan isi lagu lama.
            if tracks.len() < count {
                let mut extra: Vec<Vec<Track>> = vec![tracks.clone()];
                for q in queries.iter().skip(fetched) {
                    match oasis::innertube::search(q) {
                        Ok((t, _)) => extra.push(t),
                        Err(e) => notes.push(format!("pencarian cadangan gagal: {e}")),
                    }
                }
                for seed in seed_tracks.iter().skip(3).take(2) {
                    let Source::YouTube { video_id } = &seed.source else {
                        continue;
                    };
                    match oasis::innertube::radio(video_id) {
                        Ok(t) => extra.push(t),
                        Err(e) => notes.push(format!("radio {} gagal: {e}", seed.title)),
                    }
                }
                let (t2, s2) = oasis::builder::merge(
                    extra, count, hide_explicit, hide_video, &exclude, allow_long,
                );
                tracks = t2;
                skipped += s2;
            }
            let _ = tx.send(Msg::BuilderDone { tracks, requested: count, skipped, notes });
        });
    }

    /// Putar hasil builder langsung (tanpa simpan dulu).
    pub fn play_builder(&mut self) {
        if self.builder_results.is_empty() {
            self.status = "Belum ada hasil buat diputar. Klik Buat playlist dulu.".into();
            return;
        }
        let list = self.builder_results.clone();
        self.queue.set(list, 0);
        self.play_current();
    }

    /// Simpan hasil builder jadi playlist lokal (nama default
    /// "Builder — <Mood> <Genre>", tambah (2) kalau tabrakan),
    /// lalu buka detailnya. Simpan kedua kali = buka yang sudah
    /// disimpan, jangan mendobel playlist.
    pub fn save_builder(&mut self) {
        if self.builder_results.is_empty() {
            self.status = "Belum ada hasil buat disimpan. Klik Buat playlist dulu.".into();
            return;
        }
        if let Some(idx) = self.builder_saved {
            if idx < self.playlists.len() {
                self.pl_open = Some(idx);
                self.builder_open = false;
                self.builder_seed_focus = false;
                self.list_scroll = 0.0;
                self.status = format!(
                    "Playlist \"{}\" sudah disimpan sebelumnya.",
                    self.playlists[idx].name
                );
                return;
            }
        }
        let base = self.builder_choices().default_name();
        let existing: Vec<String> = self.playlists.iter().map(|p| p.name.clone()).collect();
        let name = oasis::builder::unique_name(&existing, &base);
        let mut pl = oasis::model::Playlist::new(name.clone());
        for t in &self.builder_results {
            pl.add(t.clone());
        }
        let n = pl.tracks.len();
        self.playlists.push(pl);
        let idx = self.playlists.len() - 1;
        self.builder_saved = Some(idx);
        self.save_settings();
        self.status = format!("Playlist \"{name}\" disimpan: {n} lagu.");
        self.pl_open = Some(idx);
        self.builder_open = false;
        self.builder_seed_focus = false;
        self.list_scroll = 0.0;
    }

    pub fn on_action(&mut self, action: Action, r: D2D_RECT_F, x: f32) {
        if !matches!(action, Action::LyricsSearchBox | Action::LyricsSearchPrev
            | Action::LyricsSearchNext | Action::LyricsSearchClear | Action::LyricsLine(_)) {
            self.lyrics_search_focus = false;
        }
        if !matches!(action, Action::BuilderSeedBox) {
            self.builder_seed_focus = false;
        }
        // Flyout tray (v0.1.44): SATU floating saja — buka
        // panel melayang lain / mini / fullscreen / login =
        // flyout tutup. Aksi player (PlayPause/Next/Prev/
        // Repeat/Like/Seek) TIDAK menutup: flyout tetap
        // terbuka dan ikut segar lewat flyout_dirty.
        match action {
            Action::QueueToggle
            | Action::SleepMenu
            | Action::MoreMenu
            | Action::OutputMenu
            | Action::NpMenu
            | Action::DetailViewMenu
            | Action::TranslateMenu
            | Action::TimelineMenu
            | Action::AddCurrent
            | Action::MiniToggle
            | Action::FullscreenToggle
            | Action::CheckUpdate
            | Action::UpdateNow
            | Action::UpdateLater
            | Action::UpdatePopupClose
            | Action::AuthOpen => super::flyout::close(self),
            _ => {}
        }
        match action {
            Action::Noop => {}
            Action::TabHome => {
                self.tab = Tab::Home;
                self.detail = None;
                self.artist_page = None;
                self.builder_open = false;
                self.list_scroll = 0.0;
                self.nav.push(oasis::nav::Route::Home);
                self.load_home();
            }
            Action::TabYt => {
                self.tab = Tab::YouTube;
                self.builder_open = false;
                self.list_scroll = 0.0;
                self.nav.push(oasis::nav::Route::Explore);
                self.load_categories();
            }
            Action::TabPlaylist => {
                self.tab = Tab::Playlist;
                self.builder_open = false;
                self.list_scroll = 0.0;
                self.nav.push(oasis::nav::Route::Library);
            }
            Action::TabPlaylistCreate => {
                self.tab = Tab::Playlist;
                self.pl_open = None;
                self.builder_open = false;
                self.list_scroll = 0.0;
                self.pl_focus = true;
                self.search_focus = false;
                self.nav.push(oasis::nav::Route::Library);
            }
            Action::HomeSong(sec, idx) => {
                // Indeks = posisi di daftar TAMPIL (sesudah
                // filter "tidak tertarik"), bukan home mentah.
                let list = self.visible_home_songs(sec);
                if idx < list.len() {
                    self.queue.set(list, idx);
                    self.play_current();
                }
            }
            Action::HomeCard(sec, idx) => {
                if let Some(card) = self
                    .home_sections
                    .get(sec)
                    .and_then(|s| s.playlists.get(idx))
                    .cloned()
                {
                    // v0.1.46: rute history dicatat (back balik
                    // ke Home), muat ulang lewat helper bersama.
                    self.nav.push(oasis::nav::Route::Detail {
                        title: card.title.clone(),
                        browse_id: card.browse_id.clone(),
                    });
                    self.open_detail_by_browse(card.title, card.browse_id);
                }
            }
            Action::DetailRow(idx) => {
                if let Some(d) = &self.detail {
                    let list = d.tracks.clone();
                    if idx < list.len() {
                        self.queue.set(list, idx);
                        self.play_current();
                    }
                }
            }
            Action::DetailPlayAll => {
                if let Some(d) = &self.detail {
                    if !d.tracks.is_empty() {
                        let list = d.tracks.clone();
                        self.queue.set(list, 0);
                        self.play_current();
                    }
                }
            }
            Action::DetailBack => {
                // v0.1.46: tombol kembali = history back (kalau
                // ada); kalau tidak ada, tutup detail saja.
                if self.nav.can_back() {
                    self.go_back();
                } else {
                    self.detail = None;
                    self.artist_page = None;
                    self.list_scroll = 0.0;
                }
            }
            Action::AddMenu(kind, a, b) => {
                let track = match kind {
                    0 => self.yt_results.get(a).cloned(),
                    1 => self.local_tracks.get(a).cloned(),
                    2 => self.visible_home_songs(a).get(b).cloned(),
                    4 => self.artist_page.as_ref().and_then(|p| p.top_songs.get(a)).cloned(),
                    _ => self.detail.as_ref().and_then(|d| d.tracks.get(a)).cloned(),
                };
                self.add_menu = track;
            }
            Action::AddTo(idx) => self.add_track_to_playlist(idx),
            Action::AddToNew => {
                let name = format!("Playlist {}", self.playlists.len() + 1);
                self.playlists.push(oasis::model::Playlist::new(name));
                let idx = self.playlists.len() - 1;
                self.add_track_to_playlist(idx);
            }
            Action::AddMenuClose => self.add_menu = None,
            Action::PlNameBox => {
                self.pl_focus = true;
                self.search_focus = false;
            }
            Action::PlCreate => self.create_playlist(),
            Action::PlOpen(idx) => {
                if idx < self.playlists.len() {
                    self.pl_open = Some(idx);
                    self.list_scroll = 0.0;
                }
            }
            Action::PlPlay(idx) => {
                if let Some(p) = self.playlists.get(idx) {
                    if p.tracks.is_empty() {
                        self.status = format!("Playlist {} masih kosong.", p.name);
                    } else {
                        let list = p.tracks.clone();
                        self.queue.set(list, 0);
                        self.play_current();
                    }
                }
            }
            Action::PlDelete(idx) => {
                if idx < self.playlists.len() {
                    let name = self.playlists[idx].name.clone();
                    self.playlists.remove(idx);
                    if self.pl_open == Some(idx) {
                        self.pl_open = None;
                    }
                    self.status = format!("Playlist {name} dihapus.");
                    self.save_settings();
                }
            }
            Action::PlRow(idx) => {
                if let Some(open) = self.pl_open {
                    if let Some(p) = self.playlists.get(open) {
                        let list = p.tracks.clone();
                        if idx < list.len() {
                            self.queue.set(list, idx);
                            self.play_current();
                        }
                    }
                }
            }
            Action::PlRowRemove(idx) => {
                if let Some(open) = self.pl_open {
                    if let Some(p) = self.playlists.get_mut(open) {
                        if p.remove(idx) {
                            self.status = "Lagu dikeluarkan dari playlist.".into();
                            self.save_settings();
                        }
                    }
                }
            }
            Action::PlPlayAll => {
                if let Some(open) = self.pl_open {
                    self.on_action(Action::PlPlay(open), r, x);
                }
            }
            Action::PlBack => {
                self.pl_open = None;
                self.list_scroll = 0.0;
            }
            Action::BuilderOpen => {
                self.builder_open = true;
                self.list_scroll = 0.0;
            }
            Action::BuilderBack => {
                self.builder_open = false;
                self.list_scroll = 0.0;
            }
            Action::BuilderMood(i) => self.builder_mood = i.min(7),
            Action::BuilderSeedBox => {
                self.builder_seed_focus = true;
                self.search_focus = false;
                self.pl_focus = false;
            }
            Action::BuilderGenre(i) => {
                // Klik genre yang sudah aktif = batalkan (skip).
                self.builder_genre = if self.builder_genre == Some(i.min(3)) {
                    None
                } else {
                    Some(i.min(3))
                };
            }
            Action::BuilderSkipSeed => {
                self.builder_seed.clear();
                self.builder_genre = None;
            }
            Action::BuilderEnergy(i) => self.builder_energy = i.min(2),
            Action::BuilderLang(i) => self.builder_lang = i.min(2),
            Action::BuilderEra(i) => self.builder_era = i.min(2),
            Action::BuilderCount(i) => self.builder_count = i.min(2),
            Action::BuilderGenerate => self.generate_builder(false),
            Action::BuilderRegen => self.generate_builder(true),
            Action::BuilderPlay => self.play_builder(),
            Action::BuilderSave => self.save_builder(),
            Action::BuilderRow(idx) => {
                if idx < self.builder_results.len() {
                    let list = self.builder_results.clone();
                    self.queue.set(list, idx);
                    self.play_current();
                }
            }
            Action::TabLocal => {
                self.tab = Tab::Local;
                self.list_scroll = 0.0;
                self.nav.push(oasis::nav::Route::Local);
                if self.local_tracks.is_empty() && self.local_folder.is_none() {
                    self.status = "Buka folder musikmu, atau drag-drop file ke sini.".into();
                }
            }
            Action::SearchBox => self.search_focus = true,
            Action::SearchGo => self.do_search(),
            Action::PickFolder => self.pick_folder(),
            Action::PickFiles => self.pick_files(),
            Action::Row(idx) => {
                let list = match self.tab {
                    Tab::YouTube => self.yt_results.clone(),
                    Tab::Local => self.local_tracks.clone(),
                    _ => Vec::new(),
                };
                if idx < list.len() {
                    self.queue.set(list, idx);
                    self.play_current();
                }
            }
            Action::PlayPause => self.toggle_play(),
            Action::Next => self.next_track(false),
            Action::Prev => self.prev_track(),
            Action::Shuffle => {
                let on = !self.queue.shuffle;
                self.queue.set_shuffle(on);
                self.status = if on { "Shuffle nyala.".into() } else { "Shuffle mati.".into() };
                self.save_settings();
            }
            Action::Repeat => {
                self.queue.repeat = self.queue.repeat.cycle();
                self.status = match self.queue.repeat {
                    Repeat::Off => "Repeat mati.".into(),
                    Repeat::All => "Repeat semua.".into(),
                    Repeat::One => "Repeat lagu ini.".into(),
                };
                self.save_settings();
            }
            Action::Seek => {
                let ratio = ((x - r.left) / (r.right - r.left).max(1.0)).clamp(0.0, 1.0);
                let dur = self.duration();
                if dur > 0.0 {
                    let target = ratio as f64 * dur;
                    if self.drag == Some(Action::Seek) {
                        // Lagi drag: preview posisi saja, seek
                        // beneran pas mouse dilepas (seek_commit).
                        self.pos_sec = oasis::playback::clamp_seek(target, dur);
                    } else {
                        self.seek_to(target);
                    }
                }
            }
            Action::Volume => {
                let ratio = ((x - r.left) / (r.right - r.left).max(1.0)).clamp(0.0, 1.0);
                self.volume = ratio;
                self.muted_vol = None;
                self.engine.send(Cmd::Volume(ratio));
            }
            Action::Mute => {
                if let Some(v) = self.muted_vol.take() {
                    self.volume = v;
                } else {
                    self.muted_vol = Some(self.volume);
                    self.volume = 0.0;
                }
                self.engine.send(Cmd::Volume(self.volume));
                self.save_settings();
            }
            Action::AuthOpen => self.start_login(),
            Action::AuthClose => {
                self.auth_panel = false;
                self.auth_focus = false;
            }
            Action::AuthCookieBox => self.auth_focus = true,
            Action::AuthCookieSave => self.save_cookie_login(),
            Action::AuthBrowser => {
                open_browser("https://music.youtube.com/");
                self.status =
                    "Login di browser itu, lalu tempel cookie sesinya di panel ini.".into();
            }
            Action::AuthLogout => {
                oasis::auth::delete_session();
                self.auth = None;
                self.auth_panel = false;
                self.auth_focus = false;
                self.status = "Logout. Mode tamu tetap full: Home umum, cari, playlist lokal.".into();
                self.home_requested = false;
                self.home_sections.clear();
                self.load_home();
            }
            Action::TabHistory => {
                self.tab = Tab::History;
                self.detail = None;
                self.artist_page = None;
                self.builder_open = false;
                self.nav.push(oasis::nav::Route::History);
                if self.home_sections.is_empty() {
                    self.load_home();
                }
            }
            Action::Mood(m) => {
                self.tab = Tab::YouTube;
                self.search_text = m.to_string();
                self.search_focus = false;
                self.do_search();
            }
            Action::SearchPill => {
                // v0.1.46: pill titlebar dibuang — pintasan ini
                // (kalau masih terpanggil) fokus ke kotak cari
                // konten Home, bukan pindah Jelajah.
                self.tab = Tab::Home;
                self.detail = None;
                self.list_scroll = 0.0;
                self.search_focus = true;
            }
            Action::LikedSongs => {
                self.nav.push(oasis::nav::Route::LocalDetail { title: "Lagu Disukai".into() });
                self.open_local_detail("Lagu Disukai");
            }
            Action::Downloads => {
                // v0.1.46: Downloads akhirnya punya halaman
                // (detail lagu offline), bukan cuma status 0.
                self.nav.push(oasis::nav::Route::LocalDetail { title: "Downloaded".into() });
                self.open_downloads_detail();
            }
            Action::FeaturedPlay => {
                // Play ikut item carousel aktif (daftar tampil).
                let songs = self.first_visible_songs();
                if !songs.is_empty() {
                    let i = self.hero_idx.min(songs.len() - 1);
                    self.queue.set(songs, i); self.play_current();
                }
            }
            Action::FeaturedShuffle => {
                self.queue.set_shuffle(true);
                let songs = self.first_visible_songs();
                if !songs.is_empty() {
                    let i = self.hero_idx.min(songs.len() - 1);
                    self.queue.set(songs, i); self.play_current();
                }
            }
            Action::HeroDot(i) => self.hero_go(i),
            Action::HeroSwipe => {
                if self.hero_drag_x.is_none() {
                    self.hero_drag_x = Some(x);
                }
            }
            Action::QuickPlayAll => {
                let songs = self.first_visible_songs();
                if songs.len() > 8 {
                    self.queue.set(songs[8..].to_vec(), 0); self.play_current();
                }
            }
            Action::LikeCurrent => {
                if let Some(t) = self.current_track() {
                    if self.is_liked(&t) {
                        if let Some(p) = self.playlists.iter_mut().find(|p| p.name == "Lagu Disukai") {
                            p.tracks.retain(|x| x.key() != t.key());
                        }
                        self.status = format!("\u{201c}{}\u{201d} dikeluarkan dari Lagu Disukai.", t.title);
                    } else {
                        if !self.playlists.iter().any(|p| p.name == "Lagu Disukai") {
                            self.playlists.insert(0, Playlist::new("Lagu Disukai".into()));
                        }
                        if let Some(p) = self.playlists.iter_mut().find(|p| p.name == "Lagu Disukai") {
                            p.tracks.push(t.clone());
                        }
                        self.status = format!("\u{201c}{}\u{201d} masuk Lagu Disukai.", t.title);
                    }
                    self.save_settings();
                }
            }
            Action::AddCurrent => {
                self.more_menu = false;
                if let Some(t) = self.current_track() {
                    self.add_menu = Some(t);
                }
            }
            Action::QueueToggle => {
                self.queue_open = !self.queue_open;
                self.sleep_menu = false;
                self.more_menu = false;
            }
            Action::QueueJump(i) => {
                if self.queue.jump_to(i).is_some() {
                    self.play_current();
                }
            }
            Action::SleepMenu => {
                self.sleep_menu = !self.sleep_menu;
                self.queue_open = false;
                self.more_menu = false;
            }
            Action::MoreMenu => {
                self.more_menu = !self.more_menu;
                self.sleep_menu = false;
                self.queue_open = false;
            }
            Action::SleepSet(min) => {
                self.sleep_menu = false;
                if min == 0 {
                    self.sleep_until = None;
                    self.status = "Sleep timer mati.".into();
                } else {
                    self.sleep_until = Some(std::time::Instant::now()
                        + std::time::Duration::from_secs(min as u64 * 60));
                    self.status = format!("Sleep timer {min} menit: musik pause sendiri sesudah itu.");
                }
            }
            Action::FullscreenToggle => {
                self.fullscreen = !self.fullscreen;
                if self.fullscreen {
                    self.maybe_load_translation();
                }
                self.sleep_menu = false;
                self.more_menu = false;
                self.queue_open = false;
                self.np_menu = false;
                self.translate_menu = false;
            }
            Action::NpMenu => { self.np_menu = !self.np_menu; self.translate_menu = false; }
            Action::NpMode(m) => {
                self.np_mode = m.min(3);
                self.np_menu = false;
                if self.np_mode == 3 {
                    self.mv_status = "Nyari MV resmi…".into();
                    if let Some(t) = self.current_track() {
                        let tx = self.tx.clone();
                        self.spawn(move || {
                            let _ = tx.send(Msg::MvDone(oasis::innertube::find_music_video(&t)));
                        });
                    } else {
                        self.mv_status = "Belum ada lagu buat dicari MV-nya.".into();
                    }
                }
                self.save_settings();
            }
            Action::DetailViewMenu => { self.detail_menu = !self.detail_menu; self.translate_menu = false; }
            Action::DetailView(v) => {
                self.detail_view = v.min(1);
                self.detail_menu = false;
                self.list_scroll = 0.0;
                self.save_settings();
            }
            Action::TranslateMenu => {
                // Anchor menu = bawah pill bahasa yang diklik
                // (rect hit koordinat window, konten -titlebar).
                self.translate_menu = !self.translate_menu;
                self.translate_menu_xy = (r.left, r.bottom - TITLEBAR_H);
                if self.translate_menu {
                    self.queue_open = false;
                    self.sleep_menu = false;
                    self.more_menu = false;
                    self.output_menu = false;
                    self.np_menu = false;
                    self.detail_menu = false;
                }
            }
            Action::TranslatePick(i) => {
                self.translate_menu = false;
                if i == 0 {
                    self.lyric_translate = false;
                } else if let Some((label, _)) = oasis::translate::LANGS.get((i - 1) as usize) {
                    self.lyric_translate = true;
                    self.lyric_translate_lang = label.to_string();
                }
                self.translation = None;
                self.translation_key.clear();
                self.translation_error_key.clear();
                self.save_settings();
                self.maybe_load_translation();
            }
            Action::TranslateClearCache => {
                oasis::translate::clear_cache();
                self.translation = None;
                self.translation_key.clear();
                self.translation_status.clear();
                self.status = "Cache terjemahan dihapus.".into();
                self.maybe_load_translation();
            }
            Action::MiniToggle => {
                self.more_menu = false;
                self.toggle_mini();
            }
            Action::LibFilter(i) => {
                self.lib_filter = i.min(3);
                self.list_scroll = 0.0;
            }
            Action::LibAlbum(i) => {
                if let Some((album, artist, _)) = self.library_albums().get(i).cloned() {
                    let tracks: Vec<Track> = self.library_pool().into_iter()
                        .filter(|t| t.album == album && t.artist == artist).collect();
                    self.detail = Some(Detail { title: album, tracks });
                    self.tab = Tab::Home;
                    self.list_scroll = 0.0;
                }
            }
            Action::LibArtist(i) => {
                if let Some((artist, _)) = self.library_artists().get(i).cloned() {
                    let tracks: Vec<Track> = self.library_pool().into_iter()
                        .filter(|t| t.artist == artist).collect();
                    self.detail = Some(Detail { title: artist, tracks });
                    self.tab = Tab::Home;
                    self.list_scroll = 0.0;
                }
            }
            Action::ShareCurrent => {
                if let Some(t) = self.current_track() {
                    self.status = match &t.source {
                        Source::YouTube { video_id } => {
                            format!("Link lagu: https://music.youtube.com/watch?v={video_id}")
                        }
                        Source::Local { path } => format!("File lokal: {path}"),
                    };
                }
            }
            Action::Scrollbar => {
                if let Some((_x, _w, top, bottom, total_h)) = self.sb_geom {
                    let track_h = bottom - top;
                    let max_scroll = (total_h - track_h).max(0.0);
                    if max_scroll > 0.0 {
                        let thumb_h = (track_h * track_h / total_h).max(32.0);
                        let thumb_y = top + (track_h - thumb_h) * (self.list_scroll / max_scroll);
                        let y = self.mouse.1 - TITLEBAR_H;
                        if self.drag == Some(Action::Scrollbar) {
                            // Drag thumb mengikuti mouse.
                            let ratio = ((y - self.sb_drag_offset - top) / (track_h - thumb_h)).clamp(0.0, 1.0);
                            self.list_scroll = ratio * max_scroll;
                        } else if y >= thumb_y && y <= thumb_y + thumb_h {
                            self.sb_drag_offset = y - thumb_y;
                        } else {
                            // Klik track: lompat, thumb tengah di klik.
                            let ratio = ((y - thumb_h / 2.0 - top) / (track_h - thumb_h)).clamp(0.0, 1.0);
                            self.list_scroll = ratio * max_scroll;
                            self.sb_drag_offset = thumb_h / 2.0;
                        }
                    }
                }
            }
            Action::TabSettings => {
                self.tab = Tab::Settings;
                self.builder_open = false;
                self.list_scroll = 0.0;
                self.nav.push(oasis::nav::Route::Settings);
                // Daftar output nyata dienumerasi pas Settings
                // dibuka (TWS baru nyambung langsung kelihatan),
                // bukan di-cache dari launch.
                self.output_devices = oasis::engine::list_outputs();
            }
            Action::OutputMenu => {
                self.output_menu = !self.output_menu;
                if self.output_menu {
                    self.output_devices = oasis::engine::list_outputs();
                    self.queue_open = false;
                    self.sleep_menu = false;
                    self.more_menu = false;
                }
            }
            Action::OutputPick(i) => {
                self.output_menu = false;
                self.audio_output = if i < 0 {
                    None
                } else {
                    self.output_devices.get(i as usize).map(|d| d.id.clone())
                };
                self.engine.send(Cmd::SetOutput(self.audio_output.clone()));
                self.save_settings();
                // Kabar sukses/fallback datang dari engine
                // (output_seq di tick), bukan diklaim di sini.
                self.status = "Pindah output audio…".into();
            }
            Action::SetRadius(i) => {
                self.radius_factor = [0.7, 1.0, 1.3][(i as usize).min(2)];
                crate::app::apply_window_region(self.hwnd, (self.w * self.scale) as i32,
                    (self.h * self.scale) as i32, self.scale, self.radius_factor, self.maximized);
                self.save_settings();
            }
            Action::SetToggle(i) => {
                match i {
                    0 => self.close_to_tray = !self.close_to_tray,
                    1 => self.hero_auto = !self.hero_auto,
                    2 => self.lyrics_auto = !self.lyrics_auto,
                    4 => {
                        self.lyric_translate = !self.lyric_translate;
                        self.translation = None;
                        self.translation_key.clear();
                        self.translation_error_key.clear();
                    }
                    3 => {
                        // Toggle "Sidebar menyempit" di Settings:
                        // dari sembunyi = muncul dulu, baru balik
                        // ciut/lebar (v0.1.39).
                        if self.layout_hidden {
                            self.layout_hidden = false;
                        }
                        self.layout_collapsed = !self.layout_collapsed;
                    }
                    5 => { self.keep_screen = !self.keep_screen; apply_keep_screen(self.keep_screen); }
                    6 => self.romanization = !self.romanization,
                    7 => { self.crossfade = !self.crossfade; self.engine.send(Cmd::SetCrossfade(self.crossfade)); }
                    8 => self.hide_explicit = !self.hide_explicit,
                    9 => self.hide_video = !self.hide_video,
                    10 => self.autoplay = !self.autoplay,
                    _ => {}
                }
                self.save_settings();
                if i == 4 {
                    self.maybe_load_translation();
                }
            }
            Action::SetTheme(i) => {
                self.theme = i.min(2);
                set_theme(self.theme);
                // Logo ikut theme (v0.1.37): bitmap cache dilepas biar
                // varian gelap/terang ke-load ulang pas ganti theme.
                self.logo_bmp = None;
                self.empty_bmp = None;
                self.save_settings();
            }
            Action::TimelineMenu => {
                self.timeline_menu = !self.timeline_menu;
                self.timeline_menu_xy = (r.left, r.bottom - TITLEBAR_H);
                if self.timeline_menu {
                    self.queue_open = false; self.sleep_menu = false;
                    self.more_menu = false; self.output_menu = false;
                    self.np_menu = false; self.detail_menu = false;
                    self.translate_menu = false;
                }
            }
            Action::TimelinePick(i) => {
                self.timeline_style = i.min(3);
                self.timeline_menu = false;
                self.save_settings();
            }
            Action::ThemeMenu => {
                self.theme_menu = !self.theme_menu;
                self.theme_menu_xy = (r.left, r.bottom - TITLEBAR_H);
                if self.theme_menu {
                    self.queue_open = false; self.sleep_menu = false;
                    self.more_menu = false; self.output_menu = false;
                    self.np_menu = false; self.detail_menu = false;
                    self.translate_menu = false; self.timeline_menu = false;
                    self.quality_menu = false;
                }
            }
            Action::QualityMenu => {
                self.quality_menu = !self.quality_menu;
                self.quality_menu_xy = (r.left, r.bottom - TITLEBAR_H);
                if self.quality_menu {
                    self.queue_open = false; self.sleep_menu = false;
                    self.more_menu = false; self.output_menu = false;
                    self.np_menu = false; self.detail_menu = false;
                    self.translate_menu = false; self.timeline_menu = false;
                    self.theme_menu = false;
                }
            }
            Action::Crossfade => {
                // Slider drag (pola Volume): 0-12 dtk, langkah
                // 0,5; simpan cuma pas nilai berubah.
                let ratio = ((x - r.left) / (r.right - r.left).max(1.0)).clamp(0.0, 1.0);
                let secs = (ratio * 12.0 * 2.0).round() / 2.0;
                if (secs - self.crossfade_secs).abs() >= 0.25 {
                    self.crossfade_secs = secs;
                    self.engine.send(Cmd::SetCrossfadeSecs(secs));
                    self.save_settings();
                }
            }
            Action::BrowseCatLeft => {
                let step = (self.browse_cat_view - 40.0).max(192.0);
                self.browse_cat_scroll = (self.browse_cat_scroll - step).max(0.0);
            }
            Action::BrowseCatRight => {
                let step = (self.browse_cat_view - 40.0).max(192.0);
                let max = (self.browse_cat_total - self.browse_cat_view).max(0.0);
                self.browse_cat_scroll = (self.browse_cat_scroll + step).min(max);
            }
            Action::BrowseShowAll => {
                self.browse_show_all = !self.browse_show_all;
                self.list_scroll = 0.0;
            }
            Action::ArtistAlbumsLeft => {
                let step = (self.artist_albums_view - 40.0).max(132.0);
                self.artist_albums_scroll = (self.artist_albums_scroll - step).max(0.0);
            }
            Action::ArtistAlbumsRight => {
                let step = (self.artist_albums_view - 40.0).max(132.0);
                let max = (self.artist_albums_total - self.artist_albums_view).max(0.0);
                self.artist_albums_scroll = (self.artist_albums_scroll + step).min(max);
            }
            Action::FeatCardPlay => {
                if let Some(card) = self.featured_playlist() {
                    self.featured_play = 1;
                    self.nav.push(oasis::nav::Route::Detail {
                        title: card.title.clone(),
                        browse_id: card.browse_id.clone(),
                    });
                    self.open_detail_by_browse(card.title, card.browse_id);
                }
            }
            Action::FeatCardShuffle => {
                if let Some(card) = self.featured_playlist() {
                    self.featured_play = 2;
                    self.nav.push(oasis::nav::Route::Detail {
                        title: card.title.clone(),
                        browse_id: card.browse_id.clone(),
                    });
                    self.open_detail_by_browse(card.title, card.browse_id);
                }
            }
            Action::SidebarSearch => {
                self.tab = Tab::Home;
                self.detail = None;
                self.artist_page = None;
                self.list_scroll = 0.0;
                self.search_focus = true;
            }
            Action::SetQuality(i) => {
                self.quality_stream = i.min(2);
                oasis::innertube::set_quality(self.quality_stream);
                self.save_settings();
                self.status = "Kualitas streaming berlaku lagu berikutnya.".into();
            }
            Action::SetVideoQuality(i) => {
                self.video_quality = i.min(1);
                self.save_settings();
                self.status = "Kualitas video MV tersimpan; decode MV desktop belum ada.".into();
            }
            Action::ClearCache => {
                let n = self.thumbs.len() + self.thumbs_big.len() + self.cover_colors.len();
                self.thumbs = oasis::cache::LruCache::new(36);
                self.thumbs_big = oasis::cache::LruCache::new(15);
                self.cover_colors.clear();
                self.icon_cache.clear();
                self.cache_status = format!("Cache dibersihkan ({n} entri cover/warna).");
                self.status = self.cache_status.clone();
            }
            Action::CheckUpdate => {
                self.check_update(true);
            }
            Action::UpdatePopupClose | Action::UpdateLater => {
                self.update_popup = false;
            }
            Action::UpdateNow => {
                if let Some(manifest) = self.update_manifest.clone() {
                    self.update_popup = false;
                    self.start_update_download(manifest);
                } else {
                    self.update_popup = false;
                    self.status = "Tidak ada update yang bisa diunduh.".into();
                }
            }
            // ---- Batch 0.1.46: history, radio, artis, unduh,
            // tidak tertarik, lirik manual, drag reorder ----
            Action::NavBack => self.go_back(),
            Action::NavFwd => self.go_forward(),
            Action::HideHero => {
                if let Some(t) = self.hero_track() {
                    self.hide_track(&t);
                }
            }
            Action::OpenArtistHero => {
                if let Some(t) = self.hero_track() {
                    let name = t.artist.split(',').next().unwrap_or(&t.artist).trim().to_string();
                    if !name.is_empty() {
                        self.open_artist_by_name(name);
                    }
                }
            }
            Action::TrackRadio => {
                if let Some(t) = self.add_menu.take() {
                    match t.source {
                        Source::YouTube { video_id } => {
                            self.start_radio(video_id, format!("{} Radio", t.title), false)
                        }
                        Source::Local { .. } => {
                            self.status = "Radio butuh lagu streaming, bukan file lokal.".into()
                        }
                    }
                }
            }
            Action::TrackDownload => {
                if let Some(t) = self.add_menu.take() {
                    self.start_download(t);
                }
            }
            Action::TrackArtist => {
                if let Some(t) = self.add_menu.take() {
                    let name = t.artist.split(',').next().unwrap_or(&t.artist).trim().to_string();
                    if !name.is_empty() {
                        self.open_artist_by_name(name);
                    }
                }
            }
            Action::TrackHide => {
                if let Some(t) = self.add_menu.take() {
                    self.hide_track(&t);
                }
            }
            Action::TrackHideArtist => {
                if let Some(t) = self.add_menu.take() {
                    self.hide_artist(&t);
                }
            }
            Action::UnhideTrack(i) => {
                if i < self.hidden_tracks.len() {
                    let k = self.hidden_tracks.remove(i);
                    let name = self.hidden_track_names.remove(&k).unwrap_or_else(|| k.clone());
                    self.save_settings();
                    self.status = format!("\"{name}\" ditampilkan lagi di Home.");
                }
            }
            Action::UnhideArtist(i) => {
                if i < self.hidden_artists.len() {
                    let a = self.hidden_artists.remove(i);
                    self.save_settings();
                    self.status = format!("Artis {a} ditampilkan lagi di Home.");
                }
            }
            Action::QueueDrag(i) => {
                self.queue_drag = Some((i, i));
            }
            Action::PlDrag(i) => {
                self.pl_drag = Some((i, i));
            }
            Action::LyricSearchManual => self.open_lyric_candidates(),
            Action::LyricPick(i) => self.apply_lyric_pick(i),
            Action::LyricPickClear => {
                self.lyric_cand_open = false;
                if let Some(t) = self.current_track() {
                    let key = t.key();
                    if self.lyric_mappings.remove(&key).is_some() {
                        self.save_settings();
                        self.status = "Pilihan lirik manual dihapus, balik ke lirik otomatis.".into();
                        self.refetch_lyrics();
                    }
                }
            }
            Action::LyricCandClose => {
                self.lyric_cand_open = false;
            }
            Action::DownloadsClear => {
                let n = oasis::downloads::clear_downloads(&self.downloads);
                let total = self.downloads.len();
                self.downloads.clear();
                self.save_settings();
                self.status = format!("{n} dari {total} file unduhan dihapus.");
                if self.detail.as_ref().map(|d| d.title.as_str()) == Some("Downloaded") {
                    self.open_downloads_detail();
                }
            }
            Action::CatOpen(i) => {
                if let Some(cat) = self.explore_categories.get(i).cloned() {
                    self.tab = Tab::YouTube;
                    self.search_text = cat.title.clone();
                    self.search_focus = false;
                    self.loading = true;
                    self.status = format!("Membuka kategori {}…", cat.title);
                    let tx = self.tx.clone();
                    let params = cat.params.clone();
                    self.spawn(move || {
                        let res = oasis::innertube::category_tracks(&params)
                            .map(|t| (t, None));
                        let _ = tx.send(Msg::SearchDone(res));
                    });
                }
            }
            Action::ArtistRadio => {
                let first = self
                    .artist_page
                    .as_ref()
                    .and_then(|p| p.top_songs.first().cloned());
                let name = self.artist_page.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                if let Some(t) = first {
                    if let Source::YouTube { video_id } = t.source {
                        self.start_radio(video_id, format!("{name} Radio"), false);
                    }
                }
            }
            Action::ArtistSong(i) => {
                if let Some(page) = self.artist_page.clone() {
                    if i < page.top_songs.len() {
                        self.queue.set(page.top_songs, i);
                        self.play_current();
                    }
                }
            }
            Action::ArtistPlay => {
                if let Some(page) = self.artist_page.clone() {
                    if !page.top_songs.is_empty() {
                        self.queue.set(page.top_songs, 0);
                        self.play_current();
                    }
                }
            }
            Action::ArtistShuffle => {
                self.queue.set_shuffle(true);
                if let Some(page) = self.artist_page.clone() {
                    if !page.top_songs.is_empty() {
                        self.queue.set(page.top_songs, 0);
                        self.play_current();
                    }
                }
            }
            Action::ArtistAlbum(i) => {
                if let Some(a) = self.artist_page.as_ref().and_then(|p| p.albums.get(i)).cloned() {
                    self.open_detail_by_browse(a.title, a.browse_id);
                }
            }
            Action::LibTabs => {
                self.tab = Tab::Playlist;
                self.list_scroll = 0.0;
            }
            Action::SetLyricsHighlight(i) => {
                self.lyrics_highlight = i.min(2);
                self.save_settings();
            }
            Action::LayoutReset => {
                self.layout_rail = 176.0;
                self.layout_now = 272.0;
                self.layout_collapsed = false;
                self.layout_hidden = false;
                self.save_settings();
            }
            Action::LayoutToggleRail => {
                // v0.1.39: dari sembunyi = muncul lagi ke keadaan
                // semula (lebar/ciut dipertahankan); selebihnya
                // balik lebar <-> ciut seperti dulu.
                if self.layout_hidden {
                    self.layout_hidden = false;
                } else {
                    self.layout_collapsed = !self.layout_collapsed;
                }
                self.save_settings();
            }
            // Drag pembatas panel (Mr Wan 16:52 WIB): lebar
            // mengikuti posisi mouse, batas min/max + konten
            // tengah tidak boleh kejepit di bawah 340px.
            // Tersimpan pas mouse dilepas (WM_LBUTTONUP).
            Action::DividerRail => {
                let right_w = if self.w >= 1080.0 { self.layout_now + 8.0 } else { 0.0 };
                let max_rail = (self.w - right_w - 340.0 - 24.0).clamp(144.0, 280.0);
                let want = x - 12.0;
                // v0.1.39: drag jauh kiri = sembunyi total (want <
                // 44, keadaan ciut dipertahankan), lalu ciut, lalu
                // lebar. Ambang + pemetaan di oasis::rail_drag_state.
                let (hidden, collapsed) = oasis::rail_drag_state(want, self.layout_collapsed);
                self.layout_hidden = hidden;
                self.layout_collapsed = collapsed;
                if !hidden && !collapsed {
                    self.layout_rail = want.clamp(144.0, max_rail);
                }
            }
            Action::DividerNow => {
                let rail_w = self.rail_w();
                let max_now = (self.w - rail_w - 340.0 - 24.0).clamp(220.0, 420.0);
                self.layout_now = (self.w - 12.0 - x).clamp(220.0, max_now);
            }
            Action::WinMin => unsafe {
                let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
            },
            Action::WinMax => unsafe {
                if self.maximized {
                    let _ = ShowWindow(self.hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(self.hwnd, SW_MAXIMIZE);
                }
            },
            Action::WinClose => unsafe {
                let _ = PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            Action::LyricsToggle => {
                self.lyrics_open = !self.lyrics_open;
                if self.lyrics_open {
                    // Coba lagi sesudah error jaringan kemarin.
                    self.maybe_load_translation();
                    // Baris aktif langsung middle vertikal.
                    if let Some(l) = &self.lyrics {
                        if let Some(a) = oasis::lrc::active_line(&l.lines, self.pos_sec) {
                            self.lyrics_scroll_to(a);
                        }
                    }
                } else {
                    self.lyrics_search_focus = false;
                }
            }
            Action::LyricsSearchBox => {
                self.lyrics_search_focus = true;
                self.search_focus = false;
                self.pl_focus = false;
            }
            Action::LyricsSearchPrev => self.lyrics_jump_match(-1),
            Action::LyricsSearchNext => self.lyrics_jump_match(1),
            Action::LyricsSearchClear => {
                self.lyrics_query.clear();
                self.lyrics_match = 0;
                self.lyrics_search_focus = true;
            }
            Action::LyricsLine(idx) => {
                // Klik baris = seek ke waktu baris itu (sinkron saja).
                if let Some(l) = &self.lyrics {
                    if l.synced {
                        if let Some(line) = l.lines.get(idx) {
                            let at = line.at;
                            self.seek_to(at);
                        }
                    }
                }
            }
        }
        // Flyout tray (v0.1.44): aksi apa pun yang mengubah
        // state = flyout ikut digambar ulang di tick berikut
        // (tick cuma invalidate kalau playing atau dirty).
        if self.flyout.is_some() {
            self.flyout_dirty = true;
        }
    }

    pub fn drag_to(&mut self, action: Action, x: f32, y: f32) {
        // Drag reorder 6-titik: hitung tujuan dari posisi
        // mouse, jangan re-dispatch aksi (bukan klik).
        if matches!(action, Action::QueueDrag(_) | Action::PlDrag(_)) {
            self.update_drag_target(y);
            return;
        }
        // Rect hit terakhir untuk aksi ini dipakai ulang.
        if let Some(hit) = self.hits.iter().rev().find(|h| h.action == action) {
            let r = hit.r;
            self.on_action(action, r, x);
        }
    }

    pub fn toggle_play(&mut self) {
        if self.loading {
            // Stream lagi diambil: pause/play dicatat, diterapkan
            // pas lagu siap. Dulu ini memanggil play_current lagi
            // (fetch ulang, lagu restart dari nol).
            self.pending_pause = !self.pending_pause;
            self.playing = !self.pending_pause;
            self.smtc_push(if self.playing {
                oasis::playback::PlaybackState::Playing
            } else {
                oasis::playback::PlaybackState::Paused
            });
            return;
        }
        let snap = self.engine.snapshot();
        if !snap.loaded {
            if self.queue.current().is_some() {
                self.play_current();
            } else {
                self.status = "Pilih lagu dulu.".into();
            }
            return;
        }
        self.engine.send(Cmd::Toggle);
        self.playing = !snap.playing;
        // Dorong status eksplisit sekarang juga, jangan tunggu snapshot
        // engine (race itu yang bikin status SMTC bohong).
        self.smtc_push(if self.playing {
            oasis::playback::PlaybackState::Playing
        } else {
            oasis::playback::PlaybackState::Paused
        });
    }

    pub fn next_track(&mut self, auto: bool) {
        // Lagu terakhir sebelum maju — benih radio autoplay.
        let last = self.current_track();
        // Hide explicit/video: lewati lagu terfilter di antrean.
        let mut advanced = self.queue.advance(auto).is_some();
        while advanced {
            match self.current_track() {
                Some(t) if self.filtered_out(&t) => { advanced = self.queue.advance(true).is_some(); }
                _ => break,
            }
        }
        if advanced {
            self.play_current();
        } else if auto && self.autoplay {
            // Autoplay radio (v0.1.46, port APK v29): antrean
            // habis = radio dari lagu terakhir, ditambah ke
            // antrean. Lagu lokal tanpa videoId tidak bisa
            // radio — berhenti jujur.
            match last.and_then(|t| match t.source {
                Source::YouTube { video_id } => Some((video_id, t.title)),
                _ => None,
            }) {
                Some((vid, title)) => self.start_radio(vid, title, true),
                None => {
                    self.playing = false;
                    self.started = false;
                    self.status = "Antrean habis.".into();
                    self.smtc_state();
                }
            }
        } else {
            self.playing = false;
            self.started = false;
            self.status = "Antrean habis.".into();
            self.smtc_state();
        }
    }

    pub fn prev_track(&mut self) {
        if self.pos_sec > 3.0 {
            self.seek_to(0.0);
            return;
        }
        if self.queue.back().is_some() {
            self.play_current();
        }
    }

    pub fn play_current(&mut self) {
        let Some(track) = self.current_track() else { return };
        // Generasi baru: hasil stream generasi lama (termasuk lagu
        // yang sama, replay klik beruntun) dibuang. Lagu lama
        // distop sekarang juga, bukan nunggu stream baru siap
        // (dulu lagu lama tetap bunyi + posisi UI ditimpa tick,
        // seek pas loading nyasar ke lagu lama).
        self.play_gen += 1;
        let gen = self.play_gen;
        self.pending_seek = None;
        self.pending_pause = false;
        self.last_ended_seq = self.engine.snapshot().ended_seq;
        self.engine.send(Cmd::Stop);
        self.pos_sec = 0.0;
        self.playing = true;
        self.started = true;
        self.lyrics = None;
        self.lyrics_key = track.key();
        self.lyrics_query.clear();
        self.lyrics_match = 0;
        self.translation = None;
        self.translation_key.clear();
        self.translation_loading = false;
        self.translation_status.clear();
        // Baris pertama nanti middle vertikal: scroll negatif
        // setengah area (ruang kosong atas secukupnya).
        self.lyrics_scroll_to(0);
        self.peaks.clear();
        self.peaks_key = track.key();
        if let Source::Local { path } = &track.source {
            let tx = self.tx.clone();
            let (key, p) = (track.key(), path.clone());
            self.spawn(move || {
                let peaks = compute_peaks(&p);
                let _ = tx.send(Msg::Peaks { key, peaks });
            });
        }
        self.cover_key = track.key();
        self.cover_bmp = None;
        self.cover_bytes = None;
        self.status = format!("Memutar {} — {}", track.title, track.artist);
        if let Some(smtc) = &self.smtc {
            smtc.update_track(&track.title, &track.artist, &track.album, None);
            smtc.update_state(oasis::playback::PlaybackState::Playing, 0.0, track.duration_sec);
        }
        // Lirik + cover di background. Lirik: mapping manual
        // (cari lirik manual v0.1.46) dipakai dulu, gagal =
        // jatuh ke fetch otomatis.
        {
            let tx = self.tx.clone();
            let (key, title, artist, album, dur) = (
                track.key(),
                track.title.clone(),
                track.artist.clone(),
                track.album.clone(),
                track.duration_sec,
            );
            let mapping = self.lyric_mappings.get(&key).copied();
            self.spawn(move || {
                let lyrics = oasis::lrclib::fetch_lyrics_mapped(&title, &artist, &album, dur, mapping);
                let _ = tx.send(Msg::Lyrics { key, lyrics });
            });
        }
        {
            let tx = self.tx.clone();
            let key = track.key();
            let cover_url = track.cover_url.clone();
            let local_path = match &track.source {
                Source::Local { path } => Some(path.clone()),
                _ => None,
            };
            self.spawn(move || {
                let bytes = if let Some(p) = local_path {
                    oasis::local::embedded_cover(std::path::Path::new(&p))
                } else if let Some(url) = cover_url {
                    fetch_bytes(&url, 768 * 1024)
                } else {
                    None
                };
                let _ = tx.send(Msg::Cover { key, bytes });
            });
        }
        match &track.source {
            Source::Local { path } => {
                self.engine.send(Cmd::PlayLocal(path.clone()));
            }
            Source::YouTube { video_id } => {
                self.loading = true;
                self.status = format!("Mengambil stream {}…", track.title);
                let tx = self.tx.clone();
                let key = track.key();
                let vid = video_id.clone();
                let visitor = self.visitor.clone();
                self.spawn(move || {
                    let result = oasis::innertube::stream_url(&vid, visitor.as_deref());
                    let _ = tx.send(Msg::StreamReady { key, gen, result });
                });
            }
        }
        self.save_settings();
    }

    /// Status SMTC dari snapshot engine (sumber kebenaran).
    pub fn smtc_state(&self) {
        let snap = self.engine.snapshot();
        let state = oasis::playback::PlaybackState::from_engine(
            self.started,
            snap.loaded,
            snap.playing,
            snap.error.is_some(),
        );
        self.smtc_push(state);
    }

    pub fn smtc_push(&self, state: oasis::playback::PlaybackState) {
        if let Some(smtc) = &self.smtc {
            smtc.update_state(state, self.pos_sec, self.duration());
        }
    }

    pub fn hero_len(&self) -> usize {
        self.first_visible_songs().len().min(5)
    }
    pub fn hero_go(&mut self, i: usize) {
        let n = self.hero_len();
        if n == 0 { return; }
        let i = i % n;
        if i != self.hero_idx {
            self.hero_prev = Some(self.hero_idx);
            self.hero_idx = i;
            self.hero_anim = std::time::Instant::now();
        }
        self.hero_next_at = std::time::Instant::now() + std::time::Duration::from_secs(5);
    }
    pub fn hero_swipe_end(&mut self, x: f32) {
        if let Some(start) = self.hero_drag_x.take() {
            let dx = x - start;
            let n = self.hero_len();
            if n > 1 && dx.abs() > 40.0 {
                let next = if dx < 0.0 { self.hero_idx + 1 } else { self.hero_idx + n - 1 };
                self.hero_go(next);
            }
        }
    }

    /// Mini player: window menyusut 460x168, rect normal
    /// disimpan dan dipulihkan persis pas keluar mini.
    /// Rect mini tidak pernah masuk settings (capture_window
    /// melewati mode mini).
    pub fn toggle_mini(&mut self) {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOZORDER};
        if self.mini {
            self.mini = false;
            if let Some(p) = self.pre_mini.take() {
                unsafe {
                    let _ = SetWindowPos(self.hwnd, None, p.x, p.y, p.w, p.h, SWP_NOZORDER);
                }
            }
        } else {
            self.capture_window();
            self.pre_mini = self.win_normal;
            self.mini = true;
            self.fullscreen = false;
            if let Some(p) = self.pre_mini {
                unsafe {
                    let _ = SetWindowPos(self.hwnd, None, p.x, p.y, 460, 168, SWP_NOZORDER);
                }
            }
        }
    }

    pub fn tick(&mut self) {
        self.tick_count += 1;
        // Sleep timer habis: pause beneran + status jujur.
        if self.sleep_until.map_or(false, |t| std::time::Instant::now() >= t) {
            self.sleep_until = None;
            if self.playing {
                self.engine.send(Cmd::Pause);
                self.playing = false;
                self.smtc_push(oasis::playback::PlaybackState::Paused);
            }
            self.status = "Sleep timer habis, musik di-pause.".into();
        }
        // Posisi window berubah (move/resize/maximize): simpan
        // sesudah diam 600ms, bukan tiap event WM_MOVE (tulis
        // settings.json beruntun pas drag). Reboot mendadak
        // sesudah geser tetap kebawa.
        if self.win_dirty_at.map_or(false, |t| t.elapsed() >= std::time::Duration::from_millis(600)) {
            self.win_dirty_at = None;
            self.capture_window();
            self.save_settings();
        }
        if self.tick_count == 2 {
            self.load_home();
        }
        // About the artist panel kanan: muat sekali per lagu.
        self.maybe_load_np_artist();
        // Cek update otomatis SEKALI per sesi (v0.1.45): sesudah
        // Home dimuat, di worker; gagal = diam (status di
        // Settings yang bicara, bukan popup tiap buka).
        if self.tick_count == 3 && !self.update_checked_once {
            self.update_checked_once = true;
            self.check_update(false);
        }
        if self.tick_count % 2 == 0 {
            self.caret_on = !self.caret_on;
        }
        // Event SMTC (overlay Windows / media keys). AKAR BUG 2026-12-10:
        // event Pause dulu cuma mengubah self.playing tanpa pernah
        // memanggil SetPlaybackStatus, dan update berkala cuma jalan saat
        // playing, jadi status tidak pernah jadi Paused. Sekarang setiap
        // event langsung didorong eksplisit.
        let mut smtc_event = false;
        while let Ok(ev) = self.smtc_rx.try_recv() {
            smtc_event = true;
            match ev {
                SmtcEvent::Play => {
                    if self.engine.snapshot().loaded {
                        self.engine.send(Cmd::Resume);
                        self.playing = true;
                        self.smtc_push(oasis::playback::PlaybackState::Playing);
                    } else if self.queue.current().is_some() {
                        self.play_current();
                    }
                }
                SmtcEvent::Pause => {
                    self.engine.send(Cmd::Pause);
                    self.playing = false;
                    self.smtc_push(oasis::playback::PlaybackState::Paused);
                }
                SmtcEvent::Next => self.next_track(false),
                SmtcEvent::Previous => self.prev_track(),
                SmtcEvent::Seek(sec) => {
                    self.seek_to(sec);
                }
            }
        }
        let snap = self.engine.snapshot();
        if snap.output_seq != self.last_output_seq {
            self.last_output_seq = snap.output_seq;
            if let Some(msg) = &snap.output_msg {
                self.status = msg.clone();
            }
        }
        if snap.ended_seq != self.last_ended_seq {
            self.last_ended_seq = snap.ended_seq;
            // Lagu lama habis pas user sudah replay/ganti lagu
            // (stream lagi diambil): jangan auto-next menimpa
            // pilihan user.
            if !self.loading {
                self.next_track(true);
            }
        } else if snap.loaded && !self.loading {
            // Sesudah seek, snapshot engine bisa masih posisi lama
            // ~1 tick: jangan timpa posisi target (thumb lompat
            // balik lalu maju lagi).
            let seek_fresh = self.seek_at.elapsed() < std::time::Duration::from_millis(700)
                && (snap.pos_sec - self.seek_committed).abs() > 1.5;
            if !seek_fresh {
                self.pos_sec = snap.pos_sec;
            }
            self.playing = snap.playing;
        }
        if let Some(err) = snap.error {
            if self.status != err {
                oasis::settings::log_error(&err);
                self.status = err;
                self.playing = false;
                self.smtc_state();
            }
        }
        // Update SMTC berkala juga saat pause (posisi/status jujur),
        // bukan cuma saat playing.
        if self.tick_count % 4 == 0 && self.started {
            self.smtc_state();
        }
        // Redraw cuma kalau ada yang berubah: tick 250ms yang selalu
        // invalidate bikin clone/brush/text-layout churn 4x/detik walau
        // idle, heap Private naik dan tidak turun (audit RAM).
        // Splash lewat waktunya: lepas bitmap, gambar ulang sekali.
        let mut splash_flip = false;
        if !self.splash_done && std::time::Instant::now() >= self.splash_until {
            self.splash_done = true;
            self.splash_bmp = None;
            splash_flip = true;
        }
        let caret_blink = (self.search_focus || self.lyrics_search_focus) && self.tick_count % 2 == 0;
        // Carousel hero auto-slide 5 dtk. HOVER TIDAK menjeda
        // lagi (Mr Wan 21:45 WIB: "mana penerapannya slide-
        // slide ini, belum lihat gw"): akar slide tidak
        // pernah kelihatan = mouse parkir di atas hero pas
        // beliau nonton, hover-pause menahan selamanya.
        // Jeda hanya selama drag swipe.
        let mut hero_flip = false;
        if self.hero_auto && self.tab == Tab::Home && self.hero_len() > 1
            && self.drag != Some(Action::HeroSwipe)
            && std::time::Instant::now() >= self.hero_next_at {
            let next = self.hero_idx + 1;
            self.hero_go(next);
            hero_flip = true;
        }
        if self.hero_prev.is_some()
            && self.hero_anim.elapsed() > std::time::Duration::from_millis(300) {
            self.hero_prev = None;
        }
        let hero_animating = self.hero_prev.is_some();
        // Animasi vinyl + riak fullscreen (Mr Wan 21:04 WIB):
        // cover muter halus pas playing, melambat sendiri pas
        // pause (bukan berhenti mendadak), cincin riak
        // mengembang memudar berurutan. Reduced motion Windows
        // (SPI_GETCLIENTAREAANIMATION mati) = diam total.
        // Timer cepat HANYA fullscreen + playing/melambat,
        // di luar itu balik 250ms biar CPU/RAM tidak naik liar.
        let vinyl_now = std::time::Instant::now();
        let vinyl_dt = vinyl_now.duration_since(self.vinyl_last).as_secs_f32().clamp(0.0, 0.05);
        self.vinyl_last = vinyl_now;
        if self.fullscreen {
            let mut anim_on: i32 = 1;
            unsafe {
                let _ = SystemParametersInfoW(
                    SPI_GETCLIENTAREAANIMATION, 0,
                    Some(&mut anim_on as *mut i32 as *mut core::ffi::c_void),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            }
            self.reduced_motion = anim_on == 0;
        }
        // Mr Wan 21:22 WIB: rotasi KONTINU 360 derajat pas
        // playing (60 deg/dtk = 1 putaran / 6 dtk, titik pasir
        // orbit kebaca), pause = berhenti PERSIS di sudut itu,
        // tidak spin-down, tidak balik ke 0.
        self.vinyl_speed = if self.fullscreen && self.playing && !self.reduced_motion {
            60.0
        } else {
            0.0
        };
        if self.fullscreen && !self.reduced_motion && self.playing {
            self.vinyl_angle = (self.vinyl_angle + self.vinyl_speed * vinyl_dt) % 360.0;
            self.vinyl_ripple = (self.vinyl_ripple + vinyl_dt * 0.30) % 1.0;
        } else if self.reduced_motion {
            self.vinyl_speed = 0.0;
        }
        let vinyl_animating = self.fullscreen && !self.reduced_motion
            && (self.playing || self.vinyl_speed > 0.0);
        // Slide carousel halus (Mr Wan 19:29 WIB): timer tick
        // 250ms bikin animasi patah 4fps. Pas animasi jalan
        // timer dipercepat 16ms (~60fps), selesai balik 250ms
        // biar idle tetap hemat. Vinyl cukup 33ms (~30fps,
        // 1,5 deg/frame) biar CPU tetap ringan.
        unsafe {
            let _ = SetTimer(self.hwnd, TIMER_TICK,
                if hero_animating || vinyl_animating { 16 } else { 250 }, None);
        }
        if self.playing || self.loading || smtc_event || caret_blink || self.drag.is_some() || splash_flip || hero_flip || hero_animating || vinyl_animating {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
        // Flyout tray (v0.1.44): redraw 250ms HANYA saat
        // flyout terbuka + playing (posisi timeline jalan),
        // atau dirty sesudah aksi/pesan (play/pause, ganti
        // lagu, seek, like, repeat). Pause + tidak ada aksi
        // = tidak ada invalidate — isi statis, jangan churn.
        if self.flyout.is_some() && (self.playing || self.flyout_dirty) {
            self.flyout_dirty = false;
            super::flyout::invalidate(self);
        }
    }

    pub fn drain_msgs(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::HomeDone(Ok(sections), note) => {
                    self.loading = false;
                    let songs: usize = sections.iter().map(|s| s.songs.len()).sum();
                    let pls: usize = sections.iter().map(|s| s.playlists.len()).sum();
                    self.status = note.unwrap_or_else(|| {
                        if self.auth.is_some() {
                            format!("Home personal: {songs} lagu + {pls} playlist dari akunmu.")
                        } else {
                            format!("Home: {songs} lagu + {pls} playlist rekomendasi umum. Personal butuh login Google.")
                        }
                    });
                    self.home_sections = sections;
                    // Slide pertama 5 dtk sesudah data datang,
                    // bukan langsung lompat (timer dari buka app
                    // bisa sudah lewat pas Home baru kebuka).
                    self.hero_next_at = std::time::Instant::now()
                        + std::time::Duration::from_secs(5);
                    self.fetch_home_thumbs();
                }
                Msg::HomeDone(Err(e), _) => {
                    self.loading = false;
                    self.status = format!("Home gagal dimuat: {e}");
                }
                Msg::PlaylistTracksDone { title, result } => {
                    self.loading = false;
                    match result {
                        Ok(tracks) => {
                            self.status = format!("Playlist {title}: {} lagu.", tracks.len());
                            self.fetch_thumbs_for(&tracks);
                            self.detail = Some(Detail { title, tracks: tracks.clone() });
                            self.list_scroll = 0.0;
                            // Kartu Featured Home: putar/acak
                            // sesudah track playlist dimuat.
                            match self.featured_play {
                                1 => {
                                    self.queue.set(tracks, 0);
                                    self.play_current();
                                }
                                2 => {
                                    self.queue.set_shuffle(true);
                                    self.queue.set(tracks, 0);
                                    self.play_current();
                                }
                                _ => {}
                            }
                            self.featured_play = 0;
                        }
                        Err(e) => {
                            self.status = format!("Playlist gagal dibuka: {e}");
                            self.featured_play = 0;
                        }
                    }
                }
                Msg::NpArtistDone { key, result } => {
                    self.np_artist_loading = false;
                    if key != self.current_track().map(|t| t.key()).unwrap_or_default() {
                        return; // lagu sudah ganti, hasil basi dibuang
                    }
                    match result {
                        Ok(page) => { self.np_artist = Some(page); }
                        Err(_) => { self.np_artist = None; }
                    }
                }
                Msg::SearchDone(Ok((tracks, visitor))) => {
                    self.loading = false;
                    if visitor.is_some() {
                        self.visitor = visitor;
                    }
                    self.status = format!("{} lagu ketemu.", tracks.len());
                    self.yt_results = tracks;
                    self.list_scroll = 0.0;
                    self.fetch_thumbs_for(&self.yt_results.clone());
                }
                Msg::SearchDone(Err(e)) => {
                    self.loading = false;
                    self.status = format!("Pencarian gagal: {e}");
                }
                Msg::CategoriesDone(Ok(cats)) => {
                    self.explore_categories = cats;
                    self.status = format!("Jelajah: {} kategori dari YouTube Music.", self.explore_categories.len());
                }
                Msg::CategoriesDone(Err(e)) => {
                    self.status = format!("Kategori Jelajah gagal dimuat: {e}");
                }
                Msg::CatCoverDone { params, cover } => {
                    self.explore_covers.insert(params, cover);
                }
                Msg::RadioDone(result) => {
                    self.radio_pending = false;
                    match result {
                        Ok(tracks) => {
                            if self.radio_auto {
                                // Autoplay: tambah ke antrean + lanjut
                                // putar lagu berikutnya (bukan ganti
                                // antrean yang sedang jalan).
                                let n = tracks.len();
                                self.queue.append(tracks);
                                self.status = format!("Autoplay: radio menambah {n} lagu sejenis ke antrean.");
                                self.save_settings();
                                self.next_track(true);
                            } else {
                                self.queue.set(tracks.clone(), 0);
                                self.status = format!("Radio: {} lagu sejenis.", tracks.len());
                                self.fetch_thumbs_for(&tracks);
                                self.play_current();
                            }
                        }
                        Err(e) => {
                            self.status = format!("Radio gagal: {e}");
                        }
                    }
                }
                Msg::ArtistDone(result) => {
                    self.artist_loading = false;
                    match result {
                        Ok(page) => {
                            self.nav.push(oasis::nav::Route::Artist {
                                browse_id: page.browse_id.clone(),
                                name: page.name.clone(),
                            });
                            self.status = format!("Artis {}: {} lagu teratas.", page.name, page.top_songs.len());
                            self.fetch_thumbs_for(&page.top_songs.clone());
                            self.artist_page = Some(page);
                            self.detail = None;
                            self.tab = Tab::Home;
                            self.list_scroll = 0.0;
                        }
                        Err(e) => {
                            self.status = format!("Halaman artis gagal: {e}");
                        }
                    }
                }
                Msg::LyricCandidatesDone { key, cands } => {
                    self.lyric_cand_busy = false;
                    if key != self.lyric_cand_key {
                        return; // lagu sudah ganti, hasil basi dibuang
                    }
                    self.lyric_candidates = cands;
                    if self.lyric_candidates.is_empty() {
                        self.status = "LRCLIB tidak menemukan kandidat lirik buat lagu ini.".into();
                    }
                }
                Msg::DownloadDone(result) => {
                    self.download_busy = false;
                    match result {
                        Ok(rec) => {
                            self.downloads.retain(|d| d.video_id != rec.video_id);
                            self.downloads.push(rec.clone());
                            self.save_settings();
                            self.status = format!(
                                "Download selesai: {} ({}), bisa diputar offline.",
                                rec.title,
                                oasis::downloads::fmt_bytes(rec.bytes)
                            );
                            if self.detail.as_ref().map(|d| d.title.as_str()) == Some("Downloaded") {
                                self.open_downloads_detail();
                            }
                        }
                        Err(e) => {
                            self.status = format!("Download gagal: {e}");
                        }
                    }
                }
                Msg::BuilderDone { tracks, requested, skipped, notes } => {
                    self.builder_busy = false;
                    self.builder_saved = None;
                    self.builder_results = tracks.clone();
                    self.builder_skipped = skipped;
                    self.builder_requested = requested;
                    let got = tracks.len();
                    let mut note = if got >= requested {
                        format!("Dapat {got} lagu sesuai permintaan.")
                    } else if got == 0 {
                        "Tidak ada lagu yang ketemu. Coba ubah mood/genre, atau Cari lagi."
                            .to_string()
                    } else {
                        format!(
                            "Dapat {got} dari {requested} yang diminta, {skipped} dilewati (duplikat/filter)."
                        )
                    };
                    if !notes.is_empty() {
                        note.push_str(&format!(" Catatan: {}.", notes.join("; ")));
                    }
                    self.builder_note = note.clone();
                    self.status = note;
                    self.fetch_thumbs_for(&tracks);
                }
                Msg::UpdateChecked(result, manual) => {
                    self.update_checking = false;
                    self.update_last_check = oasis::updater::now_wib();
                    match result {
                        Ok(manifest) => {
                            if oasis::updater::is_newer(
                                oasis::updater::current_version_code(),
                                &manifest,
                            ) {
                                self.update_manifest = Some(manifest.clone());
                                self.update_popup = true;
                                self.update_last_result =
                                    format!("Update {} tersedia", manifest.version_name);
                                self.status =
                                    format!("Update Oasis {} tersedia.", manifest.version_name);
                            } else {
                                self.update_manifest = Some(manifest.clone());
                                self.update_last_result = format!(
                                    "Sudah terbaru ({} / {}, live {} / {})",
                                    oasis::updater::current_version_name(),
                                    oasis::updater::current_version_code(),
                                    manifest.version_name,
                                    manifest.version_code
                                );
                                self.status = format!(
                                    "Oasis sudah versi terbaru ({}).",
                                    oasis::updater::current_version_name()
                                );
                            }
                        }
                        Err(e) => {
                            self.update_last_result = format!("Cek gagal: {e}");
                            if manual {
                                self.status = format!("Cek update gagal: {e}");
                            }
                        }
                    }
                    self.save_settings();
                }
                Msg::UpdateDownloaded(result) => {
                    self.update_downloading = false;
                    match result {
                        Ok(pending) => {
                            self.update_pending = Some(pending);
                            self.update_popup = false;
                            self.status =
                                "Update sudah diunduh, Oasis restart buat pasang.".into();
                            // User sudah setuju di popup "Update
                            // sekarang": pasang langsung (app keluar,
                            // musik berhenti, helper ganti exe).
                            self.apply_update();
                        }
                        Err(e) => {
                            self.update_popup = false;
                            self.update_last_result = format!("Unduh gagal: {e}");
                            self.status = format!("Update gagal: {e}");
                            self.save_settings();
                        }
                    }
                }
                Msg::StreamReady { key, gen, result } => {
                    if gen != self.play_gen {
                        continue; // replay/ganti lagu: hasil basi dibuang
                    }
                    self.loading = false;
                    if self.current_track().map(|t| t.key()) != Some(key.clone()) {
                        continue; // lagu sudah ganti, hasil basi dibuang
                    }
                    match result {
                        Ok(info) => {
                            if info.duration_sec > 0.0 {
                                if let Some(idx) = self.queue.current_index() {
                                    self.queue.tracks[idx].duration_sec = info.duration_sec;
                                }
                                // Durasi Home awalnya tidak diketahui;
                                // sesudah stream diambil, sebarkan ke
                                // daftar asal biar barisnya ikut terisi.
                                for sec in self.home_sections.iter_mut() {
                                    for t in sec.songs.iter_mut() {
                                        if t.key() == key {
                                            t.duration_sec = info.duration_sec;
                                        }
                                    }
                                }
                                for t in self.yt_results.iter_mut() {
                                    if t.key() == key {
                                        t.duration_sec = info.duration_sec;
                                    }
                                }
                                if let Some(d) = self.detail.as_mut() {
                                    for t in d.tracks.iter_mut() {
                                        if t.key() == key {
                                            t.duration_sec = info.duration_sec;
                                        }
                                    }
                                }
                            }
                            let video_id = match self.current_track().map(|t| t.source) {
                                Some(Source::YouTube { video_id }) => video_id,
                                _ => String::new(),
                            };
                            self.engine.send(Cmd::PlayStream {
                                url: info.url,
                                content_length: info.content_length,
                                video_id,
                                visitor: self.visitor.clone(),
                                duration_sec: info.duration_sec,
                            });
                            self.playing = true;
                            if let Some(t) = self.current_track() {
                                self.status = format!("Memutar {} — {}", t.title, t.artist);
                            }
                            // Seek yang diminta pas loading baru
                            // diterapkan ke lagu ini sekarang.
                            if let Some(sec) = self.pending_seek.take() {
                                if sec > 0.5 {
                                    self.seek_to(sec);
                                }
                            }
                            if self.pending_pause {
                                self.pending_pause = false;
                                self.engine.send(Cmd::Pause);
                                self.playing = false;
                            }
                            self.smtc_state();
                        }
                        Err(e) => {
                            self.playing = false;
                            self.started = false;
                            self.smtc_push(oasis::playback::PlaybackState::Stopped);
                            oasis::settings::log_error(&format!("stream gagal diambil: {e}"));
                            self.status = format!(
                                "Stream YouTube Music gagal diambil ({e}). Coba lagu lain atau cari ulang."
                            );
                        }
                    }
                }
                Msg::LocalScan { folder, tracks } => {
                    self.loading = false;
                    self.local_folder = Some(folder.clone());
                    self.status = if tracks.is_empty() {
                        format!("Tidak ada file audio di {folder}.")
                    } else {
                        format!("{} lagu lokal dari {folder}.", tracks.len())
                    };
                    self.local_tracks = tracks;
                    self.list_scroll = 0.0;
                    self.save_settings();
                }
                Msg::Peaks { key, peaks } => {
                    if key == self.peaks_key { self.peaks = peaks; }
                }
                Msg::Lyrics { key, lyrics } => {
                    if key == self.lyrics_key {
                        self.lyrics = lyrics;
                        self.maybe_load_translation();
                    }
                }
                Msg::Translation { key, lang_label, result } => {
                    // Hasil basi (ganti lagu/bahasa di tengah
                    // jalan) dibuang, jangan menimpa yang baru.
                    if key == self.translation_key {
                        self.translation_loading = false;
                        match result {
                            Ok(r) => {
                                let n = self.lyrics.as_ref().map(|l| l.lines.len()).unwrap_or(0);
                                if r.lines.len() == n {
                                    self.translation = Some(r.lines);
                                    self.translation_status = if r.same_language {
                                        format!("Lirik sudah berbahasa {lang_label}")
                                    } else {
                                        "Terjemahan aktif".into()
                                    };
                                } else {
                                    self.translation_status =
                                        "Terjemahan gagal: jumlah baris tidak sama".into();
                                }
                            }
                            Err(e) => {
                                oasis::settings::log_error(&format!("terjemahan gagal: {e}"));
                                self.translation_status =
                                    "Terjemahan gagal: layanan tidak terjangkau, coba lagi nanti".into();
                                if self.translation_error_key != key {
                                    self.translation_error_key = key;
                                    self.status = self.translation_status.clone();
                                }
                            }
                        }
                    }
                }
                Msg::Cover { key, bytes } => {
                    if key == self.cover_key {
                        self.cover_bytes = bytes;
                        self.cover_bmp = self
                            .cover_bytes
                            .as_deref()
                            .and_then(|b| cover::decode_to(b, 384))
                            .and_then(|c| self.bitmap_from_cover(&c));
                        if let (Some(smtc), Some(t)) = (&self.smtc, self.current_track()) {
                            smtc.update_track(
                                &t.title,
                                &t.artist,
                                &t.album,
                                self.cover_bytes.as_deref(),
                            );
                        }
                        // cover_bytes ditahan (cap fetch 256 KB) buat
                        // bangun ulang bitmap sesudah minimize/restore.
                    }
                }
                Msg::Thumb { key, bytes, big } => {
                    // Fetch selesai (sukses/gagal): boleh dicoba
                    // lagi lain kali, jangan kunci di fetching.
                    self.thumb_fetching.remove(&key);
                    // Kegagalan fetch/decode JANGAN di-cache None
                    // permanen (cover kosong selamanya, Mr Wan
                    // 16:54 WIB): cuma sukses yang masuk cache,
                    // gagal bisa dicoba lagi pemicu fetch berikut.
                    let decoded = bytes.as_deref()
                        .and_then(|b| cover::decode_to(b, if big { 384 } else { 96 }));
                    if let Some(c) = &decoded {
                        let col = c.dominant();
                        self.cover_colors.retain(|(k, _)| k != &key);
                        self.cover_colors.push((key.clone(), col));
                        if self.cover_colors.len() > 64 { self.cover_colors.remove(0); }
                        if key == "account-photo" {
                            self.account_bmp = self.bitmap_from_cover(c);
                        }
                    }
                    let bmp = decoded.as_ref().and_then(|c| self.bitmap_from_cover(c));
                    if bmp.is_some() {
                        if big {
                            self.thumbs_big.insert(key, bmp);
                        } else {
                            self.thumbs.insert(key, bmp);
                        }
                    }
                }
                Msg::AuthDone(Ok(session)) => {
                    if session.account_name.is_empty() && self.auth.is_none() {
                        // Baru dari jendela login: ambil nama akun
                        // dulu, Home personal sesudahnya.
                        self.finish_login(session);
                    } else {
                        self.auth_busy = false;
                        self.auth_panel = false;
                        self.auth_focus = false;
                        let name = if session.account_name.is_empty() {
                            "akun YouTube".to_string()
                        } else {
                            session.account_name.clone()
                        };
                        self.auth = Some(session);
                        self.fetch_account_photo();
                        self.status = format!("Login sebagai {name}. Memuat Home personal…");
                        self.home_requested = false;
                        self.home_sections.clear();
                        self.load_home();
                    }
                }
                Msg::AuthDone(Err(e)) => {
                    self.auth_busy = false;
                    self.auth_panel = true;
                    self.status = format!("Login simpel gagal: {e} Cara cadangan di panel ini, mode tamu tetap jalan.");
                }
                Msg::AuthWindowClosed => {
                    if self.auth.is_none() && self.auth_busy {
                        self.auth_busy = false;
                        self.auth_panel = true;
                        self.status =
                            "Jendela login ditutup sebelum login. Coba lagi, atau pakai cara cadangan di panel ini."
                                .into();
                    }
                }
                Msg::PickedFolder(Some(folder)) => {
                    self.local_folder = Some(folder.clone());
                    self.spawn_scan(folder);
                }
                Msg::PickedFolder(None) => {}
                Msg::MvDone(res) => {
                    self.mv_status = match res {
                        Ok(Some(mv)) => format!("MV resmi ketemu: {} — decode samar desktop belum, latar cover samar dulu.", mv.title),
                        Ok(None) => "MV resmi nggak ketemu buat lagu ini.".into(),
                        Err(e) => format!("Cari MV gagal: {e}"),
                    };
                    self.status = self.mv_status.clone();
                }
                Msg::PickedFiles(paths) => {
                    if !paths.is_empty() {
                        self.on_drop(paths);
                    }
                }
            }
        }
    }

    /// Sesudah minimize/restore bitmap thumb dibuang buat RAM;
    /// fetch ulang yang tampil (dulu tidak pernah, cover kosong
    /// permanen sesudah restore). Contains-check di fetch_*
    /// bikin ini aman dipanggil tiap restore.
    pub fn refetch_covers(&mut self) {
        if !self.home_sections.is_empty() {
            self.fetch_home_thumbs();
        }
        if !self.yt_results.is_empty() {
            let tracks = self.yt_results.clone();
            self.fetch_thumbs_for(&tracks);
        }
        if self.cover_bmp.is_none() && self.cover_bytes.is_none() {
            if let Some(t) = self.current_track() {
                if let Some(url) = t.cover_url.clone() {
                    let tx = self.tx.clone();
                    let key = t.key();
                    self.cover_key = key.clone();
                    self.spawn(move || {
                        let bytes = fetch_bytes(&url, 768 * 1024)
                            .or_else(|| fetch_bytes(&url, 768 * 1024));
                        let _ = tx.send(Msg::Cover { key, bytes });
                    });
                }
            }
        }
    }

    fn fetch_home_thumbs(&mut self) {
        let mut tracks: Vec<Track> = Vec::new();
        let mut cards: Vec<(String, String)> = Vec::new();
        for s in &self.home_sections {
            tracks.extend(s.songs.iter().cloned());
            for c in &s.playlists {
                if let Some(u) = &c.cover_url {
                    cards.push((c.key(), oasis::cover_url_sized(u, 544)));
                }
            }
        }
        self.fetch_thumbs_for(&tracks);
        // Carousel hero (5 item pertama) ikut tier besar.
        for t in tracks.iter().take(5) {
            if let Some(u) = &t.cover_url {
                cards.push((t.key(), oasis::cover_url_sized(u, 544)));
            }
        }
        self.fetch_thumb_urls(cards, true);
    }

    fn fetch_thumbs_for(&mut self, tracks: &[Track]) {
        let wanted: Vec<(String, String)> = tracks
            .iter()
            .filter_map(|t| {
                t.cover_url
                    .clone()
                    .map(|u| (t.key(), oasis::cover_url_sized(&u, 160)))
            })
            .filter(|(k, _)| !self.thumbs.contains(k))
            .take(24)
            .collect();
        self.fetch_thumb_urls(wanted, false);
    }

    pub fn fetch_thumb_urls(&mut self, wanted: Vec<(String, String)>, big: bool) {
        let wanted: Vec<(String, String)> = wanted
            .into_iter()
            .filter(|(k, _)| {
                if big { !self.thumbs_big.contains(k) } else { !self.thumbs.contains(k) }
            })
            .take(24)
            .collect();
        if wanted.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        self.spawn(move || {
            for (key, url) in wanted {
                let cap = if big { 768 * 1024 } else { 256 * 1024 };
                let bytes = fetch_bytes(&url, cap).or_else(|| fetch_bytes(&url, cap));
                if tx.send(Msg::Thumb { key, bytes, big }).is_err() {
                    break;
                }
            }
        });
    }

    pub fn bitmap_from_pixels(&self, w: u32, h: u32, bgra: &[u8]) -> Option<ID2D1Bitmap> {
        unsafe {
            self.target
                .CreateBitmap(
                    D2D_SIZE_U { width: w, height: h },
                    Some(bgra.as_ptr() as *const std::ffi::c_void),
                    w * 4,
                    &windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES {
                        pixelFormat:
                            windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode:
                                    windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    },
                )
                .ok()
        }
    }

    pub fn bitmap_from_cover(&self, c: &cover::Cover) -> Option<ID2D1Bitmap> {
        unsafe {
            self.target
                .CreateBitmap(
                    D2D_SIZE_U { width: c.side, height: c.side },
                    Some(c.bgra.as_ptr() as *const std::ffi::c_void),
                    c.side * 4,
                    &windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES {
                        pixelFormat:
                            windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    },
                )
                .ok()
        }
    }

    fn pick_folder(&mut self) {
        let tx = self.tx.clone();
        self.spawn(move || {
            let out = powershell_dialog(
                "Add-Type -AssemblyName System.Windows.Forms; \
                 $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
                 $d.Description = 'Pilih folder musik'; \
                 if ($d.ShowDialog() -eq 'OK') { $d.SelectedPath }",
            );
            let _ = tx.send(Msg::PickedFolder(out.into_iter().next()));
        });
    }

    fn pick_files(&mut self) {
        let tx = self.tx.clone();
        self.spawn(move || {
            let out = powershell_dialog(
                "Add-Type -AssemblyName System.Windows.Forms; \
                 $d = New-Object System.Windows.Forms.OpenFileDialog; \
                 $d.Multiselect = $true; $d.Title = 'Pilih file musik'; \
                 $d.Filter = 'Audio|*.mp3;*.flac;*.ogg;*.wav;*.m4a;*.aac'; \
                 if ($d.ShowDialog() -eq 'OK') { $d.FileNames | ForEach-Object { $_ } }",
            );
            let _ = tx.send(Msg::PickedFiles(out));
        });
    }
}

pub fn fetch_bytes(url: &str, cap: u64) -> Option<Vec<u8>> {
    let resp = oasis::http_agent().get(url).call().ok()?;
    let mut buf = Vec::new();
    resp.into_body()
        .into_reader()
        .take(cap + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() || buf.len() as u64 > cap {
        // Lewat cap = kepotong, decode pasti gagal: anggap
        // gagal fetch (bisa retry), jangan kirim bytes rusak.
        return None;
    }
    if buf.is_empty() {
        None
    } else {
        Some(buf)
    }
}

fn powershell_dialog(script: &str) -> Vec<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Peaks waveform NYATA file lokal (timeline APK): decode
/// rodio/symphonia, RMS 160 bucket. Streaming tidak dihitung
/// di sini (tidak ada file utuh) = timeline datar jujur.
pub fn compute_peaks(path: &str) -> Vec<f32> {
    use rodio::Source as _;
    let Ok(file) = std::fs::File::open(path) else { return Vec::new() };
    let Ok(dec) = rodio::Decoder::try_from(std::io::BufReader::with_capacity(64 * 1024, file)) else {
        return Vec::new();
    };
    let ch = dec.channels().get() as usize;
    let rate = dec.sample_rate().get() as usize;
    let dur = dec.total_duration().map(|d| d.as_secs_f64()).unwrap_or(0.0);
    if dur <= 0.0 { return Vec::new(); }
    let per = ((dur * rate as f64) / 160.0).max(1.0) as usize;
    let mut peaks = vec![0f32; 160];
    let mut counts = vec![0usize; 160];
    for (i, s) in dec.enumerate() {
        let frame = i / ch;
        let b = (frame / per).min(159);
        peaks[b] += s * s;
        counts[b] += 1;
    }
    let mut max = 0.001f32;
    for i in 0..160 {
        if counts[i] > 0 { peaks[i] = (peaks[i] / counts[i] as f32).sqrt(); }
        max = max.max(peaks[i]);
    }
    for p in &mut peaks { *p = (*p / max).clamp(0.0, 1.0); }
    peaks
}
