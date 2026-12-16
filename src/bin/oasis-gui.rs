//! GUI native Oasis untuk Linux (Fase 4): GTK4 + libadwaita.
//!
//! Layer tipis di atas `oasis::linux::Frontend` (controller GTK-agnostic):
//! kotak cari di header, daftar hasil, player bar bawah (judul + status +
//! putar/jeda). Semua audio/networking ada di Frontend/engine.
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
    use oasis::model::Track;
    use std::cell::RefCell;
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

    fn build_ui(app: &adw::Application) {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Oasis")
            .default_width(920)
            .default_height(620)
            .build();

        let header = adw::HeaderBar::new();
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Cari lagu di YouTube Music…"));
        search.set_hexpand(true);
        header.set_title_widget(Some(&search));

        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.add_css_class("boxed-list");

        let scrolled = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .build();

        let now = gtk::Label::new(Some("Belum ada lagu"));
        now.set_xalign(0.0);
        now.set_ellipsize(gtk::pango::EllipsizeMode::End);
        now.set_hexpand(true);
        let status = gtk::Label::new(Some(""));
        status.add_css_class("dim-label");
        status.set_xalign(0.0);

        let play_btn = gtk::Button::from_icon_name("media-playback-start-symbolic");
        play_btn.set_tooltip_text(Some("Putar/Jeda"));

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
        bar.append(&volume);
        bar.append(&play_btn);

        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&header);
        tv.add_bottom_bar(&bar);
        tv.set_content(Some(&scrolled));
        window.set_content(Some(&tv));

        let fe = Rc::new(RefCell::new(Frontend::new()));
        if let Some(e) = fe.borrow().media_error.clone() {
            status.set_text(&format!("Kontrol media OS nonaktif: {e}"));
        }

        let tracks: Rc<RefCell<Vec<Track>>> = Rc::new(RefCell::new(Vec::new()));
        let now_base: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

        {
            let fe_btn = fe.clone();
            play_btn.connect_clicked(move |_| fe_btn.borrow().toggle());
            let fe_vol = fe.clone();
            volume.connect_value_changed(move |s| {
                fe_vol.borrow().set_volume(s.value() as f32);
            });
        }

        // Klik baris = putar lagu. Resolve stream di worker thread supaya
        // UI tidak beku; error dikirim balik lewat kanal.
        let (play_err_tx, play_err_rx) = channel::<String>();
        {
            let fe = fe.clone();
            let tracks = tracks.clone();
            let now_base = now_base.clone();
            let now_lbl = now.clone();
            let status = status.clone();
            let play_err_tx = play_err_tx.clone();
            list.connect_row_activated(move |_, row| {
                let idx = row.index();
                if idx < 0 {
                    return;
                }
                let Some(t) = tracks.borrow().get(idx as usize).cloned() else {
                    return;
                };
                let base = format!("{} — {}", t.title, t.artist);
                *now_base.borrow_mut() = base.clone();
                now_lbl.set_text(&base);
                status.set_text("memuat…");

                let visitor = fe.borrow().visitor();
                let sender = fe.borrow().engine_sender();
                fe.borrow_mut().set_current(t.clone());
                let err_tx = play_err_tx.clone();
                std::thread::spawn(move || match oasis::linux::resolve_play(&t, visitor.as_deref())
                {
                    Ok(cmd) => {
                        let _ = sender.send(cmd);
                    }
                    Err(e) => {
                        let _ = err_tx.send(e);
                    }
                });
            });
        }

        // Pencarian dijalankan di worker thread (UI tidak beku).
        let (tx, rx) = channel::<Result<(Vec<Track>, Option<String>), String>>();
        {
            let tx = tx.clone();
            search.connect_activate(move |e| {
                let q = e.text().to_string();
                if q.trim().is_empty() {
                    return;
                }
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(oasis::innertube::search(&q));
                });
            });
        }

        // Poll hasil pencarian di main loop.
        {
            let list = list.clone();
            let tracks = tracks.clone();
            let fe = fe.clone();
            let status = status.clone();
            gtk::glib::timeout_add_local(Duration::from_millis(120), move || {
                while let Ok(res) = rx.try_recv() {
                    match res {
                        Ok((found, visitor)) => {
                            fe.borrow_mut().set_visitor(visitor);
                            while let Some(child) = list.first_child() {
                                list.remove(&child);
                            }
                            tracks.borrow_mut().clear();
                            for t in &found {
                                let row = gtk::ListBoxRow::new();
                                let lbl = gtk::Label::new(Some(&format!(
                                    "{}  —  {}",
                                    t.title, t.artist
                                )));
                                lbl.set_xalign(0.0);
                                lbl.set_margin_top(8);
                                lbl.set_margin_bottom(8);
                                lbl.set_margin_start(12);
                                lbl.set_margin_end(12);
                                lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                                lbl.set_tooltip_text(Some(&format!(
                                    "{} — {} ({:.0}s)",
                                    t.title, t.artist, t.duration_sec
                                )));
                                row.set_child(Some(&lbl));
                                list.append(&row);
                                tracks.borrow_mut().push(t.clone());
                            }
                            status.set_text(&format!("{} hasil", found.len()));
                        }
                        Err(e) => status.set_text(&format!("Cari gagal: {e}")),
                    }
                }
                gtk::glib::ControlFlow::Continue
            });
        }

        // Tick engine + MPRIS + status posisi.
        {
            let fe = fe.clone();
            let status = status.clone();
            let now_base = now_base.clone();
            let now_lbl = now.clone();
            gtk::glib::timeout_add_local(Duration::from_millis(250), move || {
                while let Ok(e) = play_err_rx.try_recv() {
                    *now_base.borrow_mut() = String::new();
                    now_lbl.set_text(&format!("Gagal memutar: {e}"));
                }
                fe.borrow_mut().tick();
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
                    status.set_text(&format!("{:02}:{:02} · {}", m, sec, st));
                }
                gtk::glib::ControlFlow::Continue
            });
        }

        window.present();
    }
}
