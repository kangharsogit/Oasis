#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(not(windows))]
fn main() {
    eprintln!(
        "GUI Oasis untuk Windows. Di Linux pakai runner headless: \
         cargo run --bin oasis-linux -- \"judul lagu\" \
         (layer GTK menyusul, butuh libgtk-4-dev/libadwaita-1-dev)"
    );
}
#[cfg(windows)]
mod app;
#[cfg(windows)]
fn main() {
    app::run();
}
