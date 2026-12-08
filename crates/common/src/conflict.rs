//! Pembuatan nama file salinan konflik sesuai keputusan D7:
//! `Nama (konflik NamaUser 2026-12-07).ext`

use chrono::NaiveDate;

/// Menghasilkan nama file konflik yang aman untuk Windows berdasarkan nama asli,
/// nama pengguna, dan tanggal konflik.
pub fn build_conflict_filename(original_name: &str, user_display: &str, date: NaiveDate) -> String {
    // Bersihkan karakter ilegal dari nama user agar tidak merusak nama file Windows
    let safe_user: String = user_display
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32 {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_string();

    let safe_user = if safe_user.is_empty() {
        "Pengguna".to_string()
    } else {
        safe_user
    };

    let date_str = date.format("%Y-%m-%d");

    // Pisahkan nama dasar dan ekstensi (jika ada titik dan bukan file tersembunyi seperti ".env")
    if let Some(dot_idx) = original_name.rfind('.') {
        if dot_idx > 0 {
            let stem = &original_name[..dot_idx];
            let ext = &original_name[dot_idx..];
            return format!("{stem} (konflik {safe_user} {date_str}){ext}");
        }
    }

    format!("{original_name} (konflik {safe_user} {date_str})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_conflict_name_with_extension() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        let res = build_conflict_filename("Laporan.pptx", "Budi", date);
        assert_eq!(res, "Laporan (konflik Budi 2026-12-07).pptx");
    }

    #[test]
    fn formats_conflict_name_without_extension() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        let res = build_conflict_filename("README", "Siti", date);
        assert_eq!(res, "README (konflik Siti 2026-12-07)");
    }
}
