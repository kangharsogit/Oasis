pub mod auth;
pub mod builder;
pub mod cache;
pub mod downloads;
pub mod engine;
pub mod hidden;
pub mod innertube;
#[cfg(not(windows))]
pub mod linux;
pub mod local;
pub mod lrclib;
pub mod lrc;
pub mod model;
pub mod nav;
pub mod platform;
pub mod playback;
pub mod queue;
pub mod romanize;
pub mod range_reader;
pub mod settings;
pub mod translate;
pub mod updater;

pub fn http_agent() -> ureq::Agent {
    // Satu agent bersama (clone murah, pool koneksi + sesi TLS dipakai
    // ulang). Sebelum ini tiap fetch bikin Agent baru: 24 thumbnail =
    // 24 pool/TLS config, RAM dan handshake boros (audit 2026-12-10).
    // Windows: TLS Schannel bawaan OS + cert store Windows (native-tls),
    // bukan rustls+aws-lc yang ikut baseline heap/kode. RootCerts
    // PlatformVerifier di native-tls = built-in roots OS.
    // Non-Windows (probe VM): rustls + platform verifier.
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT
        .get_or_init(|| {
            let mut tls = ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier);
            #[cfg(windows)]
            {
                tls = tls.provider(ureq::tls::TlsProvider::NativeTls);
            }
            ureq::Agent::config_builder()
                .timeout_connect(Some(std::time::Duration::from_secs(8)))
                .timeout_per_read(Some(std::time::Duration::from_secs(20)))
                .user_agent("Oasis/0.1")
                // Pool kecil: koneksi idle menahan buffer TLS/socket.
                // 4 total / 2 per host cukup buat search+stream+thumb.
                .max_idle_connections(4)
                .max_idle_connections_per_host(2)
                .max_idle_age(std::time::Duration::from_secs(30))
                .tls_config(tls.build())
                .build()
                .into()
        })
        .clone()
}

/// Kecilkan URL cover googleusercontent ke ukuran tampil.
/// URL thumbnail YTM bentuknya "...=w544-h544-l90-rj" atau "...=s544";
/// Ukuran diminta sesuai permukaan: baris lagu 160, kartu
/// playlist/Featured/Now Playing 544. URL tanpa pola ukuran
/// dikembalikan apa adanya.
pub fn cover_url_sized(url: &str, size: u32) -> String {
    if let Some(eq) = url.rfind('=') {
        let tail = &url[eq + 1..];
        // Pola =w<angka>-h<angka>... atau =s<angka>...
        let sized = (tail.starts_with('w')
            && tail[1..].chars().next().is_some_and(|c| c.is_ascii_digit()))
            || (tail.starts_with('s')
                && tail[1..].chars().next().is_some_and(|c| c.is_ascii_digit()));
        if sized {
            return format!("{}=w{size}-h{size}-l90-rj", &url[..eq]);
        }
    }
    url.to_string()
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn fmt_dur(sec: f64) -> String {
    if !sec.is_finite() || sec < 0.0 {
        return "--:--".into();
    }
    let s = sec.round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn parse_dur_text(t: &str) -> Option<f64> {
    let parts: Vec<&str> = t.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let mut total = 0f64;
    for p in &parts {
        total = total * 60.0 + p.parse::<f64>().ok()?;
    }
    Some(total)
}

/// Luminansi gamma (0..1) buat putusan kontras teks di atas fill
/// (hero ikut cover, pill pasir, chip aktif). Pure, dites unit.
pub fn lum(c: (f32, f32, f32)) -> f32 {
    0.2126 * c.0 + 0.7152 * c.1 + 0.0722 * c.2
}
/// Warna teks/ikon di atas sebuah fill: fill gelap (lum<0.20) =
/// teks terang, fill terang = teks gelap pekat. Satu aturan buat
/// semua permukaan biar kontras terjaga di ketiga theme.
/// Terukur: teks gelap (0.10,0.07,0.02) di pasir terang ~4.7:1,
/// di pasir gelap ~12:1; teks terang di panel gelap >7:1.
pub fn on_fill(fill: (f32, f32, f32)) -> (f32, f32, f32) {
    if lum(fill) < 0.20 { (0.96, 0.95, 0.92) } else { (0.10, 0.07, 0.02) }
}

/// Ikon toggle sidebar setengah persegi (v0.1.39, ganti chevron
/// `<` `>`): ◧ = separuh KIRI terisi, ◨ = separuh KANAN terisi.
/// Bukan emoji/teks: digambar geometri Direct2D di draw.rs
/// (outline persegi + FillRectangle separuh, warna TURQ). Di sini
/// cuma pemetaan state -> sisi terisi, pure biar dites unit host.
/// - sidebar terbuka (lebar): ◧ — separuh kiri = rail yang ada,
///   klik = ciutkan;
/// - sidebar ciut (64px) atau sembunyi total: ◨ — klik = buka lagi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarHalf {
    Left,
    Right,
}
pub fn sidebar_half_square(hidden: bool, collapsed: bool) -> SidebarHalf {
    if hidden || collapsed {
        SidebarHalf::Right
    } else {
        SidebarHalf::Left
    }
}

/// Drag pembatas rail|konten -> keadaan sidebar.
/// `want` = x mouse - 12 (lebar rail yang dimau), `was_collapsed` =
/// keadaan ciut sebelum drag (dipertahankan pas sembunyi, supaya
/// buka-lagi balik ke keadaan semula).
/// - want < 44: sembunyi total (edge handle di tepi kiri tetap ada
///   buat buka lagi, pola APK v9);
/// - 44 <= want < 100: ciut 64px (ambang 100 = aturan lama, drag
///   jauh kiri = ciut);
/// - want >= 100: lebar (lebar dijepit pemanggil 144..max_rail).
/// Kembalian: (hidden, collapsed).
pub fn rail_drag_state(want: f32, was_collapsed: bool) -> (bool, bool) {
    if want < 44.0 {
        (true, was_collapsed)
    } else if want < 100.0 {
        (false, true)
    } else {
        (false, false)
    }
}

/// Y awal baris nav sidebar (v0.1.43).
/// - lebar DAN ciut: 16.0 — Home rapat ke atas panel: panel mulai y=8,
///   jadi pad 8 di dalam panel, SAMA seperti inset horizontal
///   baris (kiri=kanan 8, RP-111); ruang kosong di atas Home
///   40 -> 8. Toggle half-square PINDAH ke baris titlebar
///   sebaris logo Oasis (v0.1.43, Mr Wan 2026-12-13: toggle di
///   baris sendiri di bawah logo makan tempat), jadi ciut tidak
///   butuh lagi baris sendiri y=48 di atas nav.
pub fn sidebar_nav_top(collapsed: bool) -> f32 {
    let _ = collapsed;
    16.0
}

/// Rect klik toggle sidebar di BARIS TITLEBAR (v0.1.43, Mr Wan
/// 2026-12-13: toggle di baris sendiri di bawah logo Oasis
/// makan tempat — pindah sebaris logo: logo kiri, toggle kanan
/// menempel tepi kanan rail, satu baris rapat).
/// Kembalian: (left, top, right, bottom) koordinat window, atau
/// None pas sidebar sembunyi total (edge handle di tepi kiri
/// satu-satunya cara buka, bukan duplikat).
/// - cx = tepi kanan rail - 20, cy = 20 (tengah titlebar 40),
///   hit 28x28 (lingkaran r=13 + 1).
/// - cx dijepit ke kiri search pill tengah (pill mulai di
///   (w - search_pill_w)/2, rumus lebar pill sama kayak
///   search_pill_w di app/mod.rs) supaya toggle tidak ketimpa
///   search pill di window sempit.
pub fn sidebar_toggle_rect(rail_w: f32, w: f32) -> Option<(f32, f32, f32, f32)> {
    if rail_w <= 0.0 {
        return None;
    }
    let pill_w = 640.0f32.min(w - 380.0).max(240.0);
    let pill_left = (w - pill_w) / 2.0;
    let cx = (8.0 + rail_w - 20.0).min(pill_left - 26.0);
    let cy = 20.0;
    Some((cx - 14.0, cy - 14.0, cx + 14.0, cy + 14.0))
}

/// Rect klik chevron back/forward di BARIS TITLEBAR
/// (v0.1.46, port APK v30): dua lingkaran 28x28 di ujung
/// kiri area konten (tepat sesudah rail, main_x = 8+rail+8),
/// cy = 20 tengah titlebar. Kembalian (back, fwd), koordinat
/// window. Dipakai gambar (draw_titlebar) + WM_NCHITTEST
/// (HTCLIENT, supaya klik bukan drag window) — satu rumus.
pub fn nav_btn_rects(rail_w: f32) -> ((f32, f32, f32, f32), (f32, f32, f32, f32)) {
    let x0 = 8.0 + rail_w + 8.0;
    let cy = 20.0;
    (
        (x0, cy - 14.0, x0 + 28.0, cy + 14.0),
        (x0 + 32.0, cy - 14.0, x0 + 60.0, cy + 14.0),
    )
}

/// Ikon auth di tombol rail bawah (v0.1.41): pintu + panah Phosphor
/// asli, BUKAN headset. Headset hanya buat audio/musik.
/// - login: "sign-in" (panah masuk ke pintu kanan);
/// - logout: "sign-out" (panah keluar dari pintu kiri).
pub fn auth_icon(logged_in: bool) -> &'static str {
    if logged_in { "sign-out" } else { "sign-in" }
}

/// Klik (tekan+lepas tanpa geser < 4px) di pembatas rail =
/// toggle sidebar? (v0.1.40)
/// - sembunyi total: YA — edge handle ◨ di tepi kiri adalah
///   satu-satunya cara buka sidebar;
/// - kelihatan (lebar/ciut): TIDAK — toggle cuma satu, yang
///   di baris titlebar sebaris logo (v0.1.43); klik pembatas
///   bukan toggle lagi (perilaku 0.1.39 dibuang), cuma drag
///   resize / klik dua kali reset.
pub fn divider_click_toggles(hidden: bool) -> bool {
    hidden
}

/// Rasio kontras WCAG dua warna sRGB (0..1), linearisasi beneran.
/// Beda dari `lum()` di atas yang cuma heuristik terang/gelap buat
/// putusan on_fill. Ikon non-teks butuh >= 3:1.
pub fn contrast_ratio(a: (f32, f32, f32), b: (f32, f32, f32)) -> f32 {
    fn lin(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    fn lum(c: (f32, f32, f32)) -> f32 {
        0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
    }
    let (la, lb) = (lum(a), lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Radius kapsul Garis (v0.1.42): setengah sisi pendek, TIDAK
/// dikali radius_factor Settings. Garis 4px x radius 2.0 x
/// faktor 1,3 = 2,6 (melebihi setengah tebal) bikin ujung
/// tidak kapsul penuh; faktor 0,7 = 1,4 bikin ujung kotak.
/// Kapsul persis = ujung setengah lingkaran, garis utuh.
pub fn seek_capsule_radius(w: f32, h: f32) -> f32 {
    (w / 2.0).min(h / 2.0).max(0.0)
}

/// Jumlah kolom grid kartu 1:1 (v0.1.46, Home Card + detail
/// Card, port APK v26/v31): lebar isi = panel - PAD*2 (16
/// kiri+kanan), kartu minimal `min_card`, gap 12 satu token,
/// min 2 kolom, maks `max_cols`. Rumus SAMA dengan yang dulu
/// inline di draw_detail (180, maks 5) — sekarang satu sumber
/// biar Home dan detail tidak drift.
pub fn card_cols(panel_w: f32, min_card: f32, max_cols: usize) -> usize {
    let inner = panel_w - 32.0;
    (((inner + 12.0) / (min_card + 12.0)).floor() as usize).clamp(2, max_cols)
}

/// Lebar satu kartu 1:1 dari jumlah kolom (gap 12 satu token).
pub fn card_w(panel_w: f32, cols: usize) -> f32 {
    (panel_w - 32.0 - (cols.saturating_sub(1)) as f32 * 12.0) / cols.max(1) as f32
}

/// Tinggi grid kartu 1:1 buat `n` item (termasuk gap antar
/// baris; baris terakhir ikut dihitung +gap seperti hitungan
/// total_h lama di draw_home/draw_detail, jadi scroll tidak
/// pernah kepotong satu baris).
pub fn card_grid_h(n: usize, cols: usize, cw: f32) -> f32 {
    if n == 0 {
        0.0
    } else {
        ((n + cols.max(1) - 1) / cols.max(1)) as f32 * (cw + 12.0)
    }
}

/// Jumlah titik pita Gelombang mengalir yang terlewat
/// (v0.1.42): titik i (0..=steps) di t = i/steps, terlewat
/// kalau t <= ratio. Dipakai draw_seek_style buat motong
/// polyline terang dari polyline redup — satu garis utuh,
/// bukan titik-titik.
pub fn flowing_done_points(steps: usize, ratio: f32) -> usize {
    let ratio = ratio.clamp(0.0, 1.0);
    (0..=steps)
        .take_while(|&i| i as f32 / steps as f32 <= ratio)
        .count()
}

/// Flyout tray (v0.1.44, desain docs/tray-flyout-feasibility-
/// 2026-12-13.md): jendela mini frameless di atas taskbar,
/// dibuka klik kiri ikon tray. Geometri murni biar dites unit
/// host — piksel dihitung pemanggil dari scale DPI.
/// - Ukuran logis 400x232 (mock: cover 112 + teks + timeline
///   Garis + kontrol 5). Gap 8 ke ikon tray / tepi work area.
/// - Posisi: tepi kanan flyout sejajar tepi kanan ikon tray,
///   di ATAS ikon (taskbar bawah). Taskbar atas/kiri/kanan:
///   kalau di atas tidak muat, jatuh ke BAWAH ikon. Selalu
///   dijepit masuk work area monitor tray (multi-monitor).
/// - Tanpa ikon tray (GetRect gagal): kanan-bawah work area.
/// Kembalian piksel: (x, y, w, h).
pub const TRAY_FLYOUT_W: f32 = 400.0;
pub const TRAY_FLYOUT_H: f32 = 232.0;
pub const TRAY_FLYOUT_GAP: f32 = 8.0;
pub fn tray_flyout_rect(
    tray: Option<(i32, i32, i32, i32)>,
    work: (i32, i32, i32, i32),
    scale: f32,
) -> (i32, i32, i32, i32) {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let w = (TRAY_FLYOUT_W * scale).round() as i32;
    let h = (TRAY_FLYOUT_H * scale).round() as i32;
    let gap = (TRAY_FLYOUT_GAP * scale).round() as i32;
    let clamp_x = |x: i32| x.clamp(work.0, (work.2 - w).max(work.0));
    let clamp_y = |y: i32| y.clamp(work.1, (work.3 - h).max(work.1));
    match tray {
        Some((_l, t, r, b)) => {
            let x = clamp_x(r - w);
            let mut y = t - gap - h;
            if y < work.1 {
                y = b + gap;
            }
            (x, clamp_y(y), w, h)
        }
        None => (clamp_x(work.2 - w - gap), clamp_y(work.3 - h - gap), w, h),
    }
}

/// Layout isi flyout tray (v0.1.44), koordinat logis dalam
/// flyout 400x232, PAD 16 satu token. Cover 112 persegi kiri;
/// judul/artis/status di kanannya; timeline Garis selebar
/// isi + waktu kiri-kanan; kontrol 5 (repeat/prev/play/next/
/// heart) satu baris, play besar di tengah persis.
/// Semua rect (left, top, right, bottom); play = kotak hit
/// 48x48 (lingkaran r24 di tengahnya).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrayFlyoutLayout {
    pub cover: (f32, f32, f32, f32),
    pub title: (f32, f32, f32, f32),
    pub artist: (f32, f32, f32, f32),
    pub status: (f32, f32, f32, f32),
    pub seek: (f32, f32, f32, f32),
    pub time_left: (f32, f32, f32, f32),
    pub time_right: (f32, f32, f32, f32),
    pub repeat: (f32, f32, f32, f32),
    pub prev: (f32, f32, f32, f32),
    pub play: (f32, f32, f32, f32),
    pub next: (f32, f32, f32, f32),
    pub heart: (f32, f32, f32, f32),
}
pub fn tray_flyout_layout() -> TrayFlyoutLayout {
    let cx = |c: f32| (c - 22.0, 180.0, c + 22.0, 224.0);
    TrayFlyoutLayout {
        cover: (16.0, 16.0, 128.0, 128.0),
        title: (144.0, 18.0, 384.0, 46.0),
        artist: (144.0, 48.0, 384.0, 72.0),
        status: (144.0, 74.0, 384.0, 98.0),
        seek: (16.0, 142.0, 384.0, 158.0),
        time_left: (16.0, 162.0, 80.0, 180.0),
        time_right: (304.0, 162.0, 384.0, 180.0),
        repeat: cx(56.0),
        prev: cx(128.0),
        play: (176.0, 178.0, 224.0, 226.0),
        next: cx(272.0),
        heart: cx(344.0),
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::*;
    #[test]
    fn on_fill_terang_di_fill_gelap() {
        // Panel hero cokelat gelap "Yang Terdalam" (dominan dijepit
        // <=0.42) + panel gelap theme biru teal: teks terang.
        assert_eq!(on_fill((0.20, 0.10, 0.05)), (0.96, 0.95, 0.92));
        assert_eq!(on_fill((0.016, 0.078, 0.106)), (0.96, 0.95, 0.92));
        // Latar campuran hero theme Pasir: hero_col gelap + overlay
        // BG krem 0.72 = cokelat sedang, lum ~0.55: teks gelap.
        let hero_bg = (
            0.20 + (0.957 - 0.20) * 0.72,
            0.10 + (0.929 - 0.10) * 0.72,
            0.05 + (0.878 - 0.05) * 0.72,
        );
        assert!(lum(hero_bg) > 0.20);
        assert_eq!(on_fill(hero_bg), (0.10, 0.07, 0.02));
    }
    #[test]
    fn on_fill_gelap_di_pasir() {
        // Pasir terang (0.725,0.478,0.118) dan pasir gelap
        // (0.949,0.753,0.471): keduanya teks gelap.
        assert_eq!(on_fill((0.725, 0.478, 0.118)), (0.10, 0.07, 0.02));
        assert_eq!(on_fill((0.949, 0.753, 0.471)), (0.10, 0.07, 0.02));
        // Turquoise gelap theme (0.055,0.486,0.435): lum 0.39 ->
        // teks gelap (kontras ~7:1, lebih baik dari krem ~4:1).
        assert_eq!(on_fill((0.055, 0.486, 0.435)), (0.10, 0.07, 0.02));
    }

    #[test]
    fn sidebar_nav_top_lebar_dan_ciut_sama_16() {
        // v0.1.43: lebar DAN ciut Home mulai y=16 (pad 8 di dalam
        // panel, sama kayak inset horizontal; dulu ciut 48 karena
        // toggle butuh baris sendiri di atas — toggle sekarang di
        // baris titlebar sebaris logo, baris itu tidak ada lagi).
        assert_eq!(sidebar_nav_top(false), 16.0);
        assert_eq!(sidebar_nav_top(true), 16.0);
    }

    #[test]
    fn sidebar_toggle_rect_sebaris_logo() {
        // v0.1.43: lebar 176 -> cx 164; ciut 64 -> cx 52 (chip
        // logo 10-38, toggle 39-65, satu baris rapat); sembunyi
        // -> None; rail 280 di window sempit 640 -> dijepit ke
        // kiri search pill (cx 164, pill mulai 190).
        assert_eq!(sidebar_toggle_rect(176.0, 1280.0), Some((150.0, 6.0, 178.0, 34.0)));
        assert_eq!(sidebar_toggle_rect(64.0, 1280.0), Some((38.0, 6.0, 66.0, 34.0)));
        assert_eq!(sidebar_toggle_rect(0.0, 1280.0), None);
        assert_eq!(sidebar_toggle_rect(280.0, 640.0), Some((150.0, 6.0, 178.0, 34.0)));
    }

    #[test]
    fn ikon_auth_pintu_panah_bukan_headset() {
        // v0.1.41: login = sign-in, logout = sign-out; headset
        // tidak pernah dipakai buat auth di permukaan mana pun.
        assert_eq!(auth_icon(false), "sign-in");
        assert_eq!(auth_icon(true), "sign-out");
        assert_ne!(auth_icon(false), "headphones");
        assert_ne!(auth_icon(true), "headphones");
    }

    #[test]
    fn divider_klik_toggle_cuma_pas_sembunyi() {
        // v0.1.40: klik pembatas = toggle cuma buat edge
        // handle pas sembunyi; pas kelihatan bukan toggle.
        assert!(divider_click_toggles(true));
        assert!(!divider_click_toggles(false));
    }

    #[test]
    fn half_square_terbuka_kiri_ciut_sembunyi_kanan() {
        // v0.1.39: ◧ pas terbuka (klik ciut), ◨ pas ciut/sembunyi
        // (klik buka). Sembunyi + ciut bersamaan tetap ◨.
        assert_eq!(sidebar_half_square(false, false), SidebarHalf::Left);
        assert_eq!(sidebar_half_square(false, true), SidebarHalf::Right);
        assert_eq!(sidebar_half_square(true, false), SidebarHalf::Right);
        assert_eq!(sidebar_half_square(true, true), SidebarHalf::Right);
    }

    #[test]
    fn rail_drag_ambang_sembunyi_ciut_lebar() {
        assert_eq!(rail_drag_state(0.0, false), (true, false));
        assert_eq!(rail_drag_state(43.9, false), (true, false));
        // Sembunyi dari ciut: buka-lagi balik ciut, bukan lebar.
        assert_eq!(rail_drag_state(20.0, true), (true, true));
        assert_eq!(rail_drag_state(44.0, false), (false, true));
        assert_eq!(rail_drag_state(99.9, false), (false, true));
        assert_eq!(rail_drag_state(100.0, true), (false, false));
        assert_eq!(rail_drag_state(200.0, true), (false, false));
    }

    #[test]
    fn half_square_turq_kontras_tiga_theme() {
        // Palet TURQ/CARD/BG disalin dari pal() di app/mod.rs.
        // Ikon non-teks: ambang 3:1. Terukur: CARD 9.11 / 9.17 /
        // 3.96, BG (celah divider) 11.12 / 10.95 / 4.37.
        let themes: [((f32, f32, f32), (f32, f32, f32), (f32, f32, f32)); 3] = [
            ((0.243, 0.839, 0.773), (0.035, 0.133, 0.173), (0.004, 0.035, 0.047)),
            ((0.243, 0.839, 0.773), (0.118, 0.118, 0.141), (0.039, 0.039, 0.047)),
            ((0.055, 0.486, 0.435), (0.929, 0.886, 0.800), (0.957, 0.929, 0.878)),
        ];
        for (turq, card, bg) in themes {
            assert!(contrast_ratio(turq, card) >= 3.0, "TURQ vs CARD {turq:?} {card:?}");
            assert!(contrast_ratio(turq, bg) >= 3.0, "TURQ vs BG {turq:?} {bg:?}");
        }
        // Nilai pastinya dijaga biar regresi kontras ketahuan.
        assert!((contrast_ratio(themes[0].0, themes[0].1) - 9.11).abs() < 0.05);
        assert!((contrast_ratio(themes[1].0, themes[1].1) - 9.17).abs() < 0.05);
        assert!((contrast_ratio(themes[2].0, themes[2].1) - 3.96).abs() < 0.05);
    }

    #[test]
    fn garis_kapsul_radius_setengah_tebal_bukan_faktor() {
        // v0.1.42: Garis 4px -> radius 2.0 persis di semua
        // faktor rounded (0,7/1,0/1,3); progress pendek (lebar
        // < tebal) dijepit ke setengah lebar, bukan 0/negatif.
        assert_eq!(seek_capsule_radius(520.0, 4.0), 2.0);
        assert_eq!(seek_capsule_radius(28.0, 4.0), 2.0);
        assert_eq!(seek_capsule_radius(2.0, 4.0), 1.0);
        assert_eq!(seek_capsule_radius(0.0, 4.0), 0.0);
        assert_eq!(seek_capsule_radius(-5.0, 4.0), 0.0);
    }

    #[test]
    fn flowing_done_points_motong_di_ratio() {
        // v0.1.42: steps=90, titik 0..=90. ratio 0 -> cuma
        // titik awal (tidak cukup buat polyline terang);
        // 0.42 -> 38 titik (t<=0.42); 1.0 -> semua 91.
        assert_eq!(flowing_done_points(90, 0.0), 1);
        assert_eq!(flowing_done_points(90, 0.42), 38);
        assert_eq!(flowing_done_points(90, 1.0), 91);
        assert_eq!(flowing_done_points(90, 2.0), 91);
        assert_eq!(flowing_done_points(90, -1.0), 1);
    }

    #[test]
    fn tray_flyout_rect_di_atas_ikon_tray_taskbar_bawah() {
        // v0.1.44: work 1920x1040 (taskbar bawah 40px), ikon
        // tray di kanan bawah. Tepi kanan flyout = tepi kanan
        // ikon, 8px di atas ikon.
        let r = tray_flyout_rect(Some((1850, 1008, 1880, 1040)), (0, 0, 1920, 1040), 1.0);
        assert_eq!(r, (1480, 768, 400, 232));
        // Tanpa ikon tray: kanan-bawah work area, gap 8.
        let r = tray_flyout_rect(None, (0, 0, 1920, 1040), 1.0);
        assert_eq!(r, (1512, 800, 400, 232));
        // DPI 1.5: ukuran + gap ikut scale.
        let r = tray_flyout_rect(Some((1850, 1008, 1880, 1040)), (0, 0, 1920, 1040), 1.5);
        assert_eq!(r, (1280, 648, 600, 348));
    }

    #[test]
    fn tray_flyout_rect_taskbar_atas_jatuh_ke_bawah_dan_dijepit() {
        // v0.1.44: taskbar atas (work mulai y=40), ikon di
        // atas — di atas ikon tidak muat, jadi ke bawah ikon.
        let r = tray_flyout_rect(Some((1850, 0, 1880, 40)), (0, 40, 1920, 1080), 1.0);
        assert_eq!(r, (1480, 48, 400, 232));
        // Ikon di tepi kiri: tepi kanan ikon - lebar = negatif,
        // dijepit ke tepi kiri work area, bukan keluar layar.
        let r = tray_flyout_rect(Some((0, 1008, 30, 1040)), (0, 0, 1920, 1040), 1.0);
        assert_eq!(r, (0, 768, 400, 232));
        // Work area lebih kecil dari flyout: jepit ke (0,0),
        // jangan koordinat negatif.
        let r = tray_flyout_rect(None, (0, 0, 300, 200), 1.0);
        assert_eq!(r, (0, 0, 400, 232));
    }

    #[test]
    fn tray_flyout_layout_cover_persegi_play_tengah() {
        // v0.1.44: cover 112 persegi; judul di kanan cover
        // (gap 16); seek selebar isi (16..384); play 48x48
        // di tengah persis (cx 200); semua kontrol di dalam
        // flyout dan tidak tumpang-tindih dengan cover.
        let l = tray_flyout_layout();
        assert_eq!(l.cover, (16.0, 16.0, 128.0, 128.0));
        assert_eq!(l.title.0, 144.0);
        assert_eq!(l.seek, (16.0, 142.0, 384.0, 158.0));
        assert_eq!(l.play, (176.0, 178.0, 224.0, 226.0));
        let pcx = (l.play.0 + l.play.2) / 2.0;
        assert_eq!(pcx, 200.0);
        for r in [l.repeat, l.prev, l.play, l.next, l.heart] {
            assert!(r.0 >= 16.0 && r.2 <= 384.0 && r.1 >= 128.0 && r.3 <= 232.0);
        }
        // Urutan kiri-kanan: repeat < prev < play < next < heart.
        assert!(l.repeat.2 < l.prev.0 && l.prev.2 < l.play.0);
        assert!(l.play.2 < l.next.0 && l.next.2 < l.heart.0);
    }
}
