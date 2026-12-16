//! SecretStore Linux: simpan sesi login di Secret Service (keyring
//! daemon: gnome-keyring / KWallet) lewat crate `keyring` (backend
//! zbus, murni Rust). Ini MENUTUP celah `auth.rs` non-Windows yang
//! sebelumnya menulis plaintext + chmod 600.
//!
//! Model transformasi tetap sama seperti `auth.rs`:
//! `protect(plain) -> blob` dan `unprotect(blob) -> plain`. Di sini
//! blob = id entri (bytes); plaintext sesungguhnya disimpan oleh
//! keyring daemon (terenkripsi at-rest). Blob boleh ditulis ke
//! auth.bin seperti DPAPI; isinya cuma id, bukan cookie.
//!
//! Kalau Secret Service tidak tersedia (headless/tanpa daemon), kedua
//! arah mengembalikan Err jujur — TIDAK pernah fallback ke plaintext.

use crate::platform::SecretStore;
use keyring::Entry;
use std::sync::atomic::{AtomicU64, Ordering};

const SERVICE: &str = "oasis";

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Id entri unik per penyimpanan (waktu + pid + counter), aman
/// dijadikan username keyring. Tidak memuat cookie.
fn new_entry_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("auth-{nanos:x}-{}-{n}", std::process::id())
}

pub struct KeyringSecretStore;

impl SecretStore for KeyringSecretStore {
    fn protect(&self, plain: &[u8]) -> Result<Vec<u8>, String> {
        let id = new_entry_id();
        let entry = Entry::new(SERVICE, &id)
            .map_err(|e| format!("keyring tidak tersedia: {e}"))?;
        entry
            .set_secret(plain)
            .map_err(|e| format!("keyring gagal menyimpan sesi: {e}"))?;
        Ok(id.into_bytes())
    }

    fn unprotect(&self, blob: &[u8]) -> Result<Vec<u8>, String> {
        let id = std::str::from_utf8(blob)
            .map_err(|_| "blob sesi rusak: id bukan UTF-8".to_string())?;
        let entry = Entry::new(SERVICE, id)
            .map_err(|e| format!("keyring tidak tersedia: {e}"))?;
        entry
            .get_secret()
            .map_err(|e| format!("keyring gagal membuka sesi: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_entri_unik_dan_tanpa_isi_rahasia() {
        let a = new_entry_id();
        let b = new_entry_id();
        assert_ne!(a, b, "id harus unik per penyimpanan");
        assert!(a.starts_with("auth-"));
        // blob = id, bukan plaintext cookie.
        assert!(!a.contains('=')); // bukan pasangan cookie
    }

    #[test]
    fn unprotect_blob_non_utf8_ditolak_tanpa_panic() {
        let s = KeyringSecretStore;
        assert!(s.unprotect(&[0xff, 0xfe, 0x00]).is_err());
    }

    /// Probe live manual (butuh daemon keyring + session bus):
    /// cargo test --lib keyring_live -- --ignored
    #[test]
    #[ignore]
    fn keyring_live_roundtrip() {
        let s = KeyringSecretStore;
        let blob = s.protect(b"cookie-rahasia").expect("keyring harus ada");
        let back = s.unprotect(&blob).expect("buka lagi");
        assert_eq!(back, b"cookie-rahasia");
    }
}
