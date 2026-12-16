//! Login Linux MVP: jalur "browser biasa + tempel cookie" (tanpa
//! webview tertanam). Jalur ini SUDAH dibangun penulis di `auth.rs`
//! (`normalize_cookie`), jadi dipakai apa adanya — lebih murah dan
//! tidak menambah dependensi webkit2gtk.
//!
//! WebView tertanam (webkit2gtk) sengaja TIDAK diimplementasi di MVP;
//! bisa menyusul tanpa mengubah trait, cukup impl `LoginProvider` lain.

use crate::auth::{normalize_cookie, Session};
use crate::platform::{LoginEvent, LoginProvider};
use std::sync::mpsc::Sender;

/// Bangun `Session` dari cookie yang ditempel user. Menormalkan header
/// (buang CR/LF, pasangan rusak) dan WAJIB ada SAPISID/__Secure-3PAPISID.
pub fn session_from_pasted_cookie(raw: &str) -> Result<Session, String> {
    let cookie = normalize_cookie(raw)
        .ok_or("cookie tidak valid: butuh SAPISID atau __Secure-3PAPISID")?;
    Ok(Session {
        cookie,
        account_name: String::new(),
        account_photo: String::new(),
    })
}

/// Provider login tanpa webview: UI mengumpulkan cookie, lalu memanggil
/// `session_from_pasted_cookie`. `start` hanya memberi instruksi jujur
/// (tidak mengarang sesi).
pub struct CookiePasteLogin;

impl LoginProvider for CookiePasteLogin {
    fn start(&self, tx: Sender<LoginEvent>) {
        let _ = tx.send(LoginEvent::Failed(
            "Login di browser biasa, lalu tempel cookie di Oasis \
             (Linux MVP tanpa webview tertanam)."
                .into(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_valid_jadi_session_tanpa_injeksi() {
        let raw = "Cookie: VISITOR_INFO1_LIVE=x; SAPISID=abc123; __Secure-3PAPISID=def456\r\nJahat: 1";
        let s = session_from_pasted_cookie(raw).unwrap();
        assert!(s.cookie.contains("SAPISID=abc123"));
        assert!(!s.cookie.contains("Jahat"));
        assert!(!s.cookie.contains('\n') && !s.cookie.contains('\r'));
    }

    #[test]
    fn cookie_tanpa_sapisid_ditolak() {
        assert!(session_from_pasted_cookie("PREF=y; VISITOR_INFO1_LIVE=x").is_err());
        assert!(session_from_pasted_cookie("").is_err());
    }

    #[test]
    fn start_memberi_instruksi_bukan_mengarang_sesi() {
        let (tx, rx) = std::sync::mpsc::channel();
        CookiePasteLogin.start(tx);
        match rx.recv().unwrap() {
            LoginEvent::Failed(m) => assert!(m.to_lowercase().contains("cookie")),
            other => panic!("harus Failed, dapat {other:?}"),
        }
    }
}
