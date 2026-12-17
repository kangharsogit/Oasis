//! GUI native Oasis untuk Linux (Fase 4): GTK4 + libadwaita.
//!
//! Layer tipis di atas `oasis::linux::Frontend` (controller GTK-agnostic):
//! kotak cari + Home di header, daftar hasil/antrean di kiri, panel lirik
//! di kanan, player bar bawah (judul + status + prev/putar/next + volume).
//!
//! Build: `cargo run --features linux-gtk --bin oasis-gui`

#[cfg(windows)]
fn main() {
    eprintln!("oasis-gui hanya untuk Linux/Debian.");
}

#[cfg(not(windows))]
fn main() -> gtk4::glib::ExitCode {
    gui::run()
}

#[cfg(not(windows))]
mod gui {
    use gtk4 as gtk;
    use gtk::prelude::*;
    use libadwaita as adw;
    use adw::prelude::*;

    use oasis::linux::Frontend;
    use oasis::lrc::{self, LyricLine};
    use oasis::model::{HomeSection, Track};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    pub fn run() -> gtk::glib::ExitCode {
        let app = adw::Application::builder()
            .application_id("id.bywan.oasis")
            .build();
        app.connect_activate(build_ui);
        app.run()
    }

    fn clear_list(list: &gtk::ListBox) {
        while let Some(c) = list.first_child() {
            list.remove(&c);
        }
    }

    fn header_row(text: &str) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::new();
        let lbl = gtk::Label::new(Some(text));
        lbl.set_xalign(0.0);
        lbl.add_css_class("heading");
        lbl.set_margin_top(12);
        lbl.set_margin_bottom(4);
        lbl.set_margin_start(12);
        row.set_child(Some(&lbl));
        row.set_activatable(false);
        row.set_selectable(false);
        row
    }

    fn song_row(track: &Track) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::new();
        let lbl = gtk::Label::new(Some(&format!("{}  —  {}", track.title, track.artist)));
        lbl.set_xalign(0.0);
        lbl.set_margin_top(8);
        lbl.set_margin_bottom(8);
        lbl.set_margin_start(12);
        lbl.set_margin_end(12);
        lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        lbl.set_tooltip_text(Some(&format!(
            "{} — {} ({:.0}s)",
            track.title, track.artist, track.duration_sec
        )));
        row.set_child(Some(&lbl));
        row
    }

    /// Isi list + view + row_map. `entries` = (header_sebelum_baris, track).
    /// row_map memetakan indeks baris ListBox -> indeks lagu di `view`.
    fn populate(
        list: &gtk::ListBox,
        view: &Rc<RefCell<Vec<Track>>>,
        row_map: &Rc<RefCell<Vec<Option<usize>>>>,
        entries: Vec<(Option<String>, Track)>,
    ) {
        clear_list(list);
        view.borrow_mut().clear();
        row_map.borrow_mut().clear();
        for (header, track) in entries {
            if let Some(h) = header {
                list.append(&header_row(&h));
                row_map.borrow_mut().push(None);
            }
            let vi = {
                let mut v = view.borrow_mut();
                v.push(track.clone());
                v.len() - 1
            };
            list.append(&song_row(&track));
            row_map.borrow_mut().push(Some(vi));
        }
    }

    fn lyrics_markup(lines: &[LyricLine], active: Option<usize>) -> String {
        let mut out = String::new();
        for (i, line) in lines.iter().enumerate() {
            let esc = gtk::glib::markup_escape_text(&line.text);
            if active == Some(i) {
                out.push_str(&format!("<b>{esc}</b>\n"));
            } else {
                out.push_str(&format!("{esc}\n"));
            }
        }
        out
    }

    fn build_ui(app: &adw::Application) {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Oasis")
            .default_width(1040)
            .default_height(660)
            .build();

        let header = adw::HeaderBar::new();
        let home_btn = gtk::Button::from_icon_name("go-home-symbolic");
        home_btn.set_tooltip_text(Some("Home"));
        header.pack_start(&home_btn);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Cari lagu di YouTube Music…"));
        search.set_hexpand(true);
        header.set_title_widget(Some(&search));

        // Kiri: daftar. Kanan: lirik.
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.add_css_class("boxed-list");
        let list_scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .hexpand(true)
            .build();

        let lyrics_lbl = gtk::Label::new(Some("Lirik muncul di sini."));
        lyrics_lbl.set_xalign(0.0);
        lyrics_lbl.set_yalign(0.0);
        lyrics_lbl.set_wrap(true);
        lyrics_lbl.set_selectable(true);
        lyrics_lbl.set_margin_top(12);
        lyrics_lbl.set_margin_bottom(12);
        lyrics_lbl.set_margin_start(16);
        lyrics_lbl.set_margin_end(16);
        lyrics_lbl.add_css_class("dim-label");
        let lyrics_scroll = gtk::ScrolledWindow::builder()
            .child(&lyrics_lbl)
            .vexpand(true)
            .build();

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_start_child(Some(&list_scroll));
        paned.set_end_child(Some(&lyrics_scroll));
        paned.set_position(600);
        paned.set_resize_start_child(true);
        paned.set_shrink_start_child(false);

        // Player bar.
        let now = gtk::Label::new(Some("Belum ada lagu"));
        now.set_xalign(0.0);
        now.set_ellipsize(gtk::pango::EllipsizeMode::End);
        now.set_hexpand(true);
        let status = gtk::Label::new(Some(""));
        status.add_css_class("dim-label");
        status.set_xalign(0.0);

        let prev_btn = gtk::Button::from_icon_name("media-skip-backward-symbolic");
        prev_btn.set_tooltip_text(Some("Sebelumnya"));
        let play_btn = gtk::Button::from_icon_name("media-playback-start-symbolic");
        play_btn.set_tooltip_text(Some("Putar/Jeda"));
        let next_btn = gtk::Button::from_icon_name("media-skip-forward-symbolic");
        next_btn.set_tooltip_text(Some("Berikutnya"));
        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
        volume.set_value(0.8);
        volume.set_size_request(140, -1);
        volume.set_tooltip_text(Some("Volume"));
        volume.set_draw_value(false);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        bar.set_margin_top(8);
        bar.set_margin_bottom(8);
        bar.set_margin_start(12);
        bar.set_margin_end(12);
        let meta = gtk::Box::new(gtk::Orientation::Vertical, 2);
        meta.set_hexpand(true);
        meta.append(&now);
        meta.append(&status);
        bar.append(&meta);
        bar.append(&prev_btn);
        bar.append(&play_btn);
        bar.append(&next_btn);
        bar.append(&volume);

        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&header);
        tv.add_bottom_bar(&bar);
        tv.set_content(Some(&paned));
        window.set_content(Some(&tv));

        // State bersama.
        let fe = Rc::new(RefCell::new(Frontend::new()));
        if let Some(e) = fe.borrow().media_error.clone() {
            status.set_text(&format!("Kontrol media OS nonaktif: {e}"));
        }
        let view: Rc<RefCell<Vec<Track>>> = Rc::new(RefCell::new(Vec::new()));
        let row_map: Rc<RefCell<Vec<Option<usize>>>> = Rc::new(RefCell::new(Vec::new()));
        let now_base: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
        let lyr_lines: Rc<RefCell<Vec<LyricLine>>> = Rc::new(RefCell::new(Vec::new()));
        let lyr_synced: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let lyr_active: Rc<Cell<i32>> = Rc::new(Cell::new(-1));

        // Kanal pekerjaan worker (non-blocking UI).
        let (search_tx, search_rx) = channel::<Result<(Vec<Track>, Option<String>), String>>();
        let (home_tx, home_rx) = channel::<Result<Vec<HomeSection>, String>>();
        let (lyr_tx, lyr_rx) = channel::<Option<oasis::lrclib::Lyrics>>();
        let (play_err_tx, play_err_rx) = channel::<String>();

        // Helper: resolusi stream + lirik di worker, main loop tidak beku.
        let spawn_play = {
            let fe = fe.clone();
            let now_base = now_base.clone();
            let now_lbl = now.clone();
            let status = status.clone();
            let lyrics_lbl = lyrics_lbl.clone();
            let lyr_lines = lyr_lines.clone();
            let lyr_synced = lyr_synced.clone();
            let lyr_active = lyr_active.clone();
            let lyr_tx = lyr_tx.clone();
            let play_err_tx = play_err_tx.clone();
            move |track: Track| {
                let base = format!("{} — {}", track.title, track.artist);
                *now_base.borrow_mut() = base.clone();
                now_lbl.set_text(&base);
                status.set_text("memuat…");
                lyrics_lbl.set_markup("Memuat lirik…");
                lyr_lines.borrow_mut().clear();
                lyr_synced.set(false);
                lyr_active.set(-1);

                let visitor = fe.borrow().visitor();
                let sender = fe.borrow().engine_sender();
                let err_tx = play_err_tx.clone();
                let t_play = track.clone();
                std::thread::spawn(move || {
                    match oasis::linux::resolve_play(&t_play, visitor.as_deref()) {
                        Ok(cmd) => {
                            let _ = sender.send(cmd);
                        }
                        Err(e) => {
                            let _ = err_tx.send(e);
                        }
                    }
                });
                let t_lyr = track.clone();
                let lyr_tx2 = lyr_tx.clone();
                std::thread::spawn(move || {
                    let l = oasis::lrclib::fetch_lyrics(
                        &t_lyr.title,
                        &t_lyr.artist,
                        &t_lyr.album,
                        t_lyr.duration_sec,
                    );
                    let _ = lyr_tx2.send(l);
                });
            }
        };

        // Tombol putar/jeda.
        {
            let fe = fe.clone();
            play_btn.connect_clicked(move |_| fe.borrow().toggle());
        }
        // Volume.
        {
            let fe = fe.clone();
            volume.connect_value_changed(move |s| fe.borrow().set_volume(s.value() as f32));
        }
        // Prev / Next (queue).
        {
            let fe_n = fe.clone();
            let sp_n = spawn_play.clone();
            next_btn.connect_clicked(move |_| {
                let t = fe_n.borrow_mut().advance();
                if let Some(t) = t {
                    fe_n.borrow_mut().set_current(t.clone());
                    sp_n(t);
                }
            });
            let fe_p = fe.clone();
            let sp_p = spawn_play.clone();
            prev_btn.connect_clicked(move |_| {
                let t = fe_p.borrow_mut().rewind();
                if let Some(t) = t {
                    fe_p.borrow_mut().set_current(t.clone());
                    sp_p(t);
                }
            });
        }

        // Klik baris = pilih dalam antrean + putar (resolve di worker).
        {
            let fe = fe.clone();
            let view = view.clone();
            let row_map = row_map.clone();
            let spawn_play = spawn_play.clone();
            list.connect_row_activated(move |_, row| {
                let ri = row.index();
                if ri < 0 {
                    return;
                }
                let vi = {
                    let map = row_map.borrow();
                    map.get(ri as usize).cloned().flatten()
                };
                let Some(vi) = vi else {
                    return;
                };
                let all = view.borrow().clone();
                // Pisah dari if-let: RefMut harus lepas sebelum spawn_play
                // meminjam fe lagi (else "already mutably borrowed").
                let selected = fe.borrow_mut().select(all, vi);
                if let Some(track) = selected {
                    spawn_play(track);
                }
            });
        }

        // Pencarian (worker).
        {
            let search_tx = search_tx.clone();
            search.connect_activate(move |e| {
                let q = e.text().to_string();
                if q.trim().is_empty() {
                    return;
                }
                let tx = search_tx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(oasis::innertube::search(&q));
                });
            });
        }
        // Home (worker).
        {
            let home_tx = home_tx.clone();
            home_btn.connect_clicked(move |_| {
                let tx = home_tx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(oasis::innertube::home());
                });
            });
        }

        // Poll + tick (satu timer).
        {
            let list = list.clone();
            let view = view.clone();
            let row_map = row_map.clone();
            let fe = fe.clone();
            let status = status.clone();
            let now_base = now_base.clone();
            let now_lbl = now.clone();
            let lyrics_lbl = lyrics_lbl.clone();
            let lyr_lines = lyr_lines.clone();
            let lyr_synced = lyr_synced.clone();
            let lyr_active = lyr_active.clone();
            let spawn_play = spawn_play.clone();
            gtk::glib::timeout_add_local(Duration::from_millis(150), move || {
                // Hasil pencarian.
                while let Ok(res) = search_rx.try_recv() {
                    match res {
                        Ok((found, visitor)) => {
                            fe.borrow_mut().set_visitor(visitor);
                            let entries = found.iter().cloned().map(|t| (None, t)).collect();
                            populate(&list, &view, &row_map, entries);
                            status.set_text(&format!("{} hasil", found.len()));
                        }
                        Err(e) => status.set_text(&format!("Cari gagal: {e}")),
                    }
                }
                // Home.
                while let Ok(res) = home_rx.try_recv() {
                    match res {
                        Ok(sections) => {
                            let mut entries: Vec<(Option<String>, Track)> = Vec::new();
                            for sec in &sections {
                                for (i, t) in sec.songs.iter().enumerate() {
                                    let h = if i == 0 { Some(sec.title.clone()) } else { None };
                                    entries.push((h, t.clone()));
                                }
                            }
                            let n = entries.len();
                            populate(&list, &view, &row_map, entries);
                            status.set_text(&format!("Home: {} lagu", n));
                        }
                        Err(e) => status.set_text(&format!("Home gagal: {e}")),
                    }
                }
                // Lirik.
                while let Ok(res) = lyr_rx.try_recv() {
                    match res {
                        Some(l) => {
                            lyr_synced.set(l.synced);
                            lyr_active.set(-1);
                            *lyr_lines.borrow_mut() = l.lines;
                            let markup = lyrics_markup(&lyr_lines.borrow()[..], None);
                            if markup.trim().is_empty() {
                                lyrics_lbl.set_text("Lirik tidak tersedia.");
                            } else {
                                lyrics_lbl.set_markup(&markup);
                            }
                        }
                        None => {
                            lyr_lines.borrow_mut().clear();
                            lyr_synced.set(false);
                            lyrics_lbl.set_text("Lirik tidak ditemukan.");
                        }
                    }
                }
                // Error putar.
                while let Ok(e) = play_err_rx.try_recv() {
                    *now_base.borrow_mut() = String::new();
                    now_lbl.set_text(&format!("Gagal memutar: {e}"));
                }

                // Tick engine non-blocking; resolve lagu baru di worker.
                let next = fe.borrow_mut().tick_async();
                if let Some(t) = next {
                    let _ = fe.borrow_mut().set_current(t.clone());
                    spawn_play(t);
                }
                let s = fe.borrow().engine.snapshot();
                let base = now_base.borrow().clone();
                if !base.is_empty() {
                    let m = (s.pos_sec as u64) / 60;
                    let sec = (s.pos_sec as u64) % 60;
                    let st = if s.error.is_some() {
                        "error"
                    } else if s.playing {
                        "memutar"
                    } else if s.loaded {
                        "jeda"
                    } else {
                        "memuat"
                    };
                    status.set_text(&format!("{m:02}:{sec:02} · {st}"));
                }
                // Sorot baris lirik aktif (kalau sinkron).
                if lyr_synced.get() && !lyr_lines.borrow().is_empty() {
                    let active = lrc::active_line(&lyr_lines.borrow()[..], s.pos_sec)
                        .map(|i| i as i32)
                        .unwrap_or(-1);
                    if active != lyr_active.get() {
                        lyr_active.set(active);
                        let markup = lyrics_markup(
                            &lyr_lines.borrow()[..],
                            if active >= 0 { Some(active as usize) } else { None },
                        );
                        lyrics_lbl.set_markup(&markup);
                    }
                }
                gtk::glib::ControlFlow::Continue
            });
        }

        window.present();
    }
}
