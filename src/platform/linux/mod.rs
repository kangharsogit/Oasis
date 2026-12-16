//! Implementasi integrasi OS untuk Linux (Fase 3 port).
//!
//! Setiap submodul mengimplementasikan trait di `crate::platform`
//! memakai pustaka murni-Rust bila memungkinkan (tanpa lib C sistem),
//! supaya bisa dibangun di Debian tanpa paket -dev tambahan:
//! - `cover`  : `image` (pengganti WIC) — selesai & dites
//! - `login`  : jalur "browser + tempel cookie" — selesai & dites
//! - `secret` : Secret Service lewat `keyring`/zbus (pengganti DPAPI)
//!              — selesai; round-trip live TERBUKTI
//!              (`cargo test --lib keyring_live -- --ignored`)
//! - `media`  : MPRIS lewat `mpris-server`/zbus (pengganti SMTC)
//!              — selesai; service terdaftar di bus TERBUKTI
//!              (`cargo test --lib mpris_live -- --ignored`)
//!
//! Tray (StatusNotifierItem) TIDAK dikerjakan: opsional di MVP dan
//! GNOME sudah membuang tray legacy. Frontend memakai
//! `crate::platform::fallback::NoTray` (no-op jujur).

pub mod cover;
pub mod login;
pub mod media;
pub mod secret;
