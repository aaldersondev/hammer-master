//! Langue de l'interface (Outils → Options) : voir `hm-langue`, partagé avec les bibliothèques.
pub use hm_langue::{anglais, choisir_langue, systeme_langue, t, Langue};

/// Ajoute une police CJK système en repli afin que les caractères chinois s'affichent correctement dans egui.
pub fn charger_polices(ctx: &egui::Context) {
    #[cfg(windows)]
    let candidats = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
    ];
    #[cfg(not(windows))]
    let candidats = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    ];
    let Some(octets) = candidats.iter().find_map(|p| std::fs::read(p).ok()) else {
        return;
    };
    let mut defs = egui::FontDefinitions::default();
    defs.font_data.insert("cjk_fallback".to_owned(), egui::FontData::from_owned(octets).into());
    if let Some(f) = defs.families.get_mut(&egui::FontFamily::Proportional) {
        f.push("cjk_fallback".to_owned());
    }
    if let Some(f) = defs.families.get_mut(&egui::FontFamily::Monospace) {
        f.push("cjk_fallback".to_owned());
    }
    ctx.set_fonts(defs);
}
