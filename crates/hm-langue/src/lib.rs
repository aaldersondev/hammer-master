//! Langue des textes montrés à l'utilisateur : le français écrit dans le source, l'anglais de `en.rs`,
//! ou le chinois simplifié de `zh_cn_1.rs` / `zh_cn_2.rs` / `zh_cn_3.rs` (avec repli sur l'anglais puis le français).
//!
//! Chargement dynamique : si un fichier `locales/<code>.json` (ex. `locales/zh-cn.json`) existe à côté de
//! l'exécutable ou dans `%LOCALAPPDATA%\HammerMaster\locales\`, ses paires `"français": "traduction"` surchargent
//! la table intégrée sans recompiler. L'éditeur choisit la langue (Outils → Options) ; le CLI et le MCP ne la
//! changent pas et restent en français.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

include!("en.rs");
include!("zh_cn_1.rs");
include!("zh_cn_2.rs");
include!("zh_cn_3.rs");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Langue {
    Fr = 0,
    En = 1,
    ZhCn = 2,
}

impl Langue {
    pub fn code(self) -> &'static str {
        match self {
            Langue::Fr => "fr",
            Langue::En => "en",
            Langue::ZhCn => "zh-cn",
        }
    }

    pub fn from_code(s: &str) -> Langue {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" => Langue::En,
            "zh" | "zh-cn" | "zh_cn" | "zh-hans" => Langue::ZhCn,
            _ => Langue::Fr,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Langue::Fr => "Français",
            Langue::En => "English",
            Langue::ZhCn => "简体中文",
        }
    }

    fn from_u8(v: u8) -> Langue {
        match v {
            1 => Langue::En,
            2 => Langue::ZhCn,
            _ => Langue::Fr,
        }
    }
}

static LANGUE: AtomicU8 = AtomicU8::new(0);

pub fn choisir_langue(l: Langue) {
    LANGUE.store(l as u8, Ordering::Relaxed)
}

pub fn langue() -> Langue {
    Langue::from_u8(LANGUE.load(Ordering::Relaxed))
}

/// Rétrocompatibilité : `true` = anglais, `false` = français.
pub fn choisir(anglais: bool) {
    choisir_langue(if anglais { Langue::En } else { Langue::Fr })
}

/// Rétrocompatibilité : `true` pour les langues non françaises (l'anglais et le chinois simplifié utilisent la
/// branche anglaise des appels `tr!` tant qu'ils ne sont pas tous traduits).
pub fn anglais() -> bool {
    !matches!(langue(), Langue::Fr)
}

/// Le texte `fr` dans la langue choisie (surcharge externe `locales/<code>.json`, puis table intégrée, puis repli
/// anglais puis français).
pub fn t(fr: &'static str) -> &'static str {
    traduire(fr, langue())
}

fn table_en() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    TABLE.get_or_init(|| PAIRES.iter().copied().collect())
}

fn paires_zh() -> impl Iterator<Item = (&'static str, &'static str)> {
    PAIRES_ZH_1.iter().chain(PAIRES_ZH_2).chain(PAIRES_ZH_3).copied()
}

fn table_zh_cn() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    TABLE.get_or_init(|| paires_zh().collect())
}

fn chemins_externe(code: &str) -> Vec<PathBuf> {
    let nom = format!("{code}.json");
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("locales").join(&nom));
        }
    }
    if let Some(lad) = std::env::var_os("LOCALAPPDATA") {
        out.push(PathBuf::from(lad).join("HammerMaster").join("locales").join(&nom));
    }
    out
}

fn charger_externe(code: &str) -> HashMap<&'static str, &'static str> {
    for p in chemins_externe(code) {
        if let Ok(texte) = std::fs::read_to_string(&p) {
            let mut map = HashMap::new();
            for (k, v) in parse_json_object(&texte) {
                if !k.trim().is_empty() && !v.trim().is_empty() {
                    let k: &'static str = Box::leak(k.into_boxed_str());
                    let v: &'static str = Box::leak(v.into_boxed_str());
                    map.insert(k, v);
                }
            }
            if !map.is_empty() {
                return map;
            }
        }
    }
    HashMap::new()
}

fn table_externe_en() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| charger_externe("en"))
}

fn table_externe_zh_cn() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| charger_externe("zh-cn"))
}

fn traduire(fr: &'static str, l: Langue) -> &'static str {
    match l {
        Langue::Fr => fr,
        Langue::En => table_externe_en()
            .get(fr)
            .copied()
            .or_else(|| table_en().get(fr).copied())
            .unwrap_or(fr),
        Langue::ZhCn => table_externe_zh_cn()
            .get(fr)
            .copied()
            .or_else(|| table_zh_cn().get(fr).copied())
            .or_else(|| table_en().get(fr).copied())
            .unwrap_or(fr),
    }
}

/// Analyseur JSON minimal sans dépendance pour un objet plat `{ "clé": "valeur", ... }`.
fn parse_json_object(src: &str) -> Vec<(String, String)> {
    let bytes = src.trim_start_matches('\u{feff}').as_bytes();
    let mut i = 0;
    let skip_ws = |idx: &mut usize| {
        while *idx < bytes.len() && bytes[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
    };
    let read_str = |idx: &mut usize| -> Option<String> {
        skip_ws(idx);
        if bytes.get(*idx) != Some(&b'"') {
            return None;
        }
        *idx += 1;
        let mut s = String::new();
        while *idx < bytes.len() {
            let b = bytes[*idx];
            *idx += 1;
            match b {
                b'"' => return Some(s),
                b'\\' => {
                    let esc = *bytes.get(*idx)?;
                    *idx += 1;
                    match esc {
                        b'"' => s.push('"'),
                        b'\\' => s.push('\\'),
                        b'/' => s.push('/'),
                        b'b' => s.push('\x08'),
                        b'f' => s.push('\x0c'),
                        b'n' => s.push('\n'),
                        b'r' => s.push('\r'),
                        b't' => s.push('\t'),
                        b'u' => {
                            let hex = std::str::from_utf8(bytes.get(*idx..*idx + 4)?).ok()?;
                            let code = u32::from_str_radix(hex, 16).ok()?;
                            *idx += 4;
                            if let Some(c) = char::from_u32(code) {
                                s.push(c);
                            }
                        }
                        _ => s.push(esc as char),
                    }
                }
                _ => {
                    // Copie sûre d'un caractère UTF-8 multi-octets
                    let start = *idx - 1;
                    let ch = std::str::from_utf8(&bytes[start..]).ok()?.chars().next()?;
                    *idx = start + ch.len_utf8();
                    s.push(ch);
                }
            }
        }
        None
    };

    let mut out = Vec::new();
    skip_ws(&mut i);
    if bytes.get(i) != Some(&b'{') {
        return out;
    }
    i += 1;
    loop {
        skip_ws(&mut i);
        if i >= bytes.len() || bytes[i] == b'}' {
            break;
        }
        let Some(k) = read_str(&mut i) else { break };
        skip_ws(&mut i);
        if bytes.get(i) != Some(&b':') {
            break;
        }
        i += 1;
        let Some(v) = read_str(&mut i) else { break };
        out.push((k, v));
        skip_ws(&mut i);
        if bytes.get(i) == Some(&b',') {
            i += 1;
        }
    }
    out
}

/// `format!` en deux langues : `tr!("français {x}", "english {x}", args…)` ; les deux gabarits sont vérifiés à la
/// compilation.
#[macro_export]
macro_rules! tr {
    ($fr:literal, $en:literal $(, $($a:tt)*)?) => {
        if $crate::anglais() { format!($en $(, $($a)*)?) } else { format!($fr $(, $($a)*)?) }
    };
}

/// Au premier lancement de l'éditeur : français, chinois simplifié ou anglais selon la langue du système.
#[cfg(windows)]
pub fn systeme_langue() -> Langue {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    match unsafe { GetUserDefaultUILanguage() } & 0x3ff {
        0x0c => Langue::Fr,
        0x04 => Langue::ZhCn,
        _ => Langue::En,
    }
}

#[cfg(not(windows))]
pub fn systeme_langue() -> Langue {
    match std::env::var("LANG") {
        Ok(l) if l.starts_with("fr") => Langue::Fr,
        Ok(l) if l.starts_with("zh") => Langue::ZhCn,
        _ => Langue::En,
    }
}

pub fn systeme_anglais() -> bool {
    !matches!(systeme_langue(), Langue::Fr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traduit_ou_garde_le_francais() {
        assert_eq!(traduire("Fichier", Langue::En), "File");
        assert_eq!(traduire("Fichier", Langue::Fr), "Fichier");
        assert_eq!(traduire("Fichier", Langue::ZhCn), "文件");
        assert_eq!(traduire("Matériau introuvable", Langue::En), "Material not found");
        assert_eq!(traduire("Matériau introuvable", Langue::ZhCn), "未找到材质");
        assert_eq!(traduire("pas dans la table", Langue::En), "pas dans la table");
        assert_eq!(traduire("pas dans la table", Langue::ZhCn), "pas dans la table");
        assert!(PAIRES.iter().all(|(fr, en)| !fr.trim().is_empty() && !en.trim().is_empty()));
        let zh_all: Vec<(&str, &str)> = paires_zh().collect();
        assert!(zh_all.iter().all(|(fr, zh)| !fr.trim().is_empty() && !zh.trim().is_empty()));
        // une seule traduction par texte français
        let mut fr: Vec<&str> = PAIRES.iter().map(|(f, _)| *f).collect();
        fr.sort_unstable();
        fr.dedup();
        assert_eq!(fr.len(), PAIRES.len());
        let mut fr_zh: Vec<&str> = zh_all.iter().map(|(f, _)| *f).collect();
        fr_zh.sort_unstable();
        fr_zh.dedup();
        assert_eq!(fr_zh.len(), zh_all.len());
        assert_eq!(zh_all.len(), PAIRES.len());
    }

    #[test]
    fn parse_json_externe() {
        let j = "\u{feff}{\n  \"Fichier\": \"文件（外置）\",\n  \"Ligne\\n2\": \"第\\\"2\\\"行\\t✓\"\n}";
        let p = parse_json_object(j);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0], ("Fichier".into(), "文件（外置）".into()));
        assert_eq!(p[1], ("Ligne\n2".into(), "第\"2\"行\t✓".into()));
        assert!(parse_json_object("invalid").is_empty());
    }
}
