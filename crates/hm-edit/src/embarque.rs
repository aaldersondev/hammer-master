//! Ce qu'il faut embarquer dans le `.bsp` : les fichiers que la map emploie (matériaux des faces, des overlays,
//! décals, sprites, cordes et du ciel, y compris les `.vmt` inclus par `include` récursivement ; modèles, leurs
//! fichiers voisins et leurs matériaux ; textures nommées dans ces `.vmt` ; sons directs, soundscripts et soundscapes ;
//! particules `.pcf` et leurs matériaux ; scripts `detailvbsp`, `vscripts`, tables `color_correction`) et que les
//! joueurs n'ont pas, c'est-à-dire qui ne viennent pas du jeu de base (provenance de `hm-regles`).
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hm_assets::Vfs;
use hm_doc::Document;
use hm_regles::assets::{provenance, Provenance};

fn normaliser_chemin(s: &str) -> String {
    let mut t = s.trim().to_ascii_lowercase().replace('\\', "/");
    while t.contains("//") {
        t = t.replace("//", "/");
    }
    t.trim_start_matches('/').to_string()
}

fn nettoyer_son(s: &str) -> String {
    let s = s.trim().trim_start_matches(|c: char| ")^*#@<>!?$&~`+%".contains(c));
    let t = normaliser_chemin(s);
    t.strip_prefix("sound/").unwrap_or(&t).to_string()
}

fn est_fichier_son(s: &str) -> bool {
    let b = s.to_ascii_lowercase();
    b.ends_with(".wav") || b.ends_with(".mp3") || b.ends_with(".ogg")
}

/// Enlève les commentaires `// …` ligne par ligne d'un texte VMT avant d'en extraire les jetons.
fn sans_commentaires(texte: &str) -> String {
    let mut out = String::with_capacity(texte.len());
    for ligne in texte.lines() {
        let l = match ligne.find("//") {
            Some(i) => &ligne[..i],
            None => ligne,
        };
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// Les chemins dans le jeu (`materials/…`, `models/…`, `sound/…`, `particles/…`, `scripts/…`) à embarquer, avec leur
/// contenu.
pub fn fichiers(doc: &Document, vfs: &Vfs, config: &hm_regles::Config) -> Vec<(String, Vec<u8>)> {
    let montages: Vec<Provenance> = vfs.mounts().iter().map(|m| provenance(&m.label, config)).collect();
    // le fichier existe et ne vient pas du jeu de base
    let est_perso = |mount: usize| montages.get(mount).map_or(false, |p| *p != Provenance::Jeu);
    let a_prendre = |rel: &str| vfs.read(rel).filter(|f| est_perso(f.mount));

    let mut materiaux: BTreeSet<String> = BTreeSet::new();
    let mut modeles: BTreeSet<String> = BTreeSet::new();
    let mut sons_directs: BTreeSet<String> = BTreeSet::new();
    let mut noms_sons: BTreeSet<String> = BTreeSet::new();
    let mut soundscapes: BTreeSet<String> = BTreeSet::new();
    let mut effets_particules: BTreeSet<String> = BTreeSet::new();
    let mut fichiers_directs: BTreeSet<String> = BTreeSet::new();

    for (_, s) in doc.tous_les_solides() {
        for f in &s.faces {
            materiaux.insert(normaliser_chemin(&f.materiau));
        }
    }

    const CLES_MAT: &[&str] = &[
        "material",
        "texture",
        "ropematerial",
        "overlaymaterial",
        "sprite",
        "detailmaterial",
        "overlayname1",
        "overlayname2",
        "overlayname3",
        "overlayname4",
        "overlayname5",
        "overlayname6",
        "overlayname7",
        "overlayname8",
        "overlayname9",
        "overlayname10",
    ];
    const CLES_SON: &[&str] = &[
        "message",
        "noise1",
        "noise2",
        "startsound",
        "stopsound",
        "movesound",
        "locked_sound",
        "unlocked_sound",
        "soundopenoverride",
        "soundcloseoverride",
        "soundmoveoverride",
        "soundlockedoverride",
        "soundunlockedoverride",
        "soundname",
        "launchsound",
        "firesound",
        "sound",
    ];

    for e in doc.entites().chain(std::iter::once(doc.monde())) {
        let classe = e.classe().to_ascii_lowercase();
        for (k, v) in &e.cles {
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            let kl = k.to_ascii_lowercase();
            if CLES_MAT.contains(&kl.as_str()) {
                let m = normaliser_chemin(val);
                let m = m.strip_prefix("materials/").unwrap_or(&m).trim_end_matches(".vmt");
                if !m.is_empty() && !(kl == "detailmaterial" && m == "detail/detailsprites") {
                    materiaux.insert(m.to_string());
                }
            }
            if matches!(kl.as_str(), "model" | "gibmodel") {
                let p = normaliser_chemin(val);
                if p.ends_with(".mdl") {
                    modeles.insert(p);
                } else if p.ends_with(".vmt") {
                    let m = p.strip_prefix("materials/").unwrap_or(&p).trim_end_matches(".vmt");
                    if !m.is_empty() {
                        materiaux.insert(m.to_string());
                    }
                } else if p.ends_with(".spr") {
                    fichiers_directs.insert(if p.starts_with("sprites/") || p.starts_with("materials/") { p } else { format!("materials/{p}") });
                }
            }
            if kl == "effect_name" {
                effets_particules.insert(val.to_ascii_lowercase());
            }
            if kl == "soundscape" {
                soundscapes.insert(val.to_ascii_lowercase());
            }
            if kl == "detailvbsp" {
                let p = normaliser_chemin(val);
                if p != "detail.vbsp" {
                    fichiers_directs.insert(p);
                }
            }
            if kl == "filename" && classe == "color_correction" {
                fichiers_directs.insert(normaliser_chemin(val));
            }
            if kl == "vscripts" {
                for mot in val.split_whitespace() {
                    let mut p = normaliser_chemin(mot);
                    if !p.ends_with(".nut") {
                        p.push_str(".nut");
                    }
                    let p = if p.starts_with("scripts/vscripts/") { p } else { format!("scripts/vscripts/{p}") };
                    fichiers_directs.insert(p);
                }
            }
            if est_fichier_son(val) {
                sons_directs.insert(nettoyer_son(val));
            } else if CLES_SON.contains(&kl.as_str()) && (kl != "message" || classe == "ambient_generic") {
                noms_sons.insert(val.to_ascii_lowercase());
            }
        }
    }

    if let Some(ciel) = doc.monde().get("skyname").filter(|c| !c.trim().is_empty()) {
        for s in ["rt", "bk", "lf", "ft", "up", "dn"] {
            materiaux.insert(format!("skybox/{}{s}", ciel.trim().to_ascii_lowercase()));
        }
    }

    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    let mut pris: BTreeSet<String> = BTreeSet::new();
    let mut prendre = |rel: String, out: &mut Vec<(String, Vec<u8>)>| -> bool {
        if pris.contains(&rel) {
            return true;
        }
        match a_prendre(&rel) {
            Some(f) => {
                pris.insert(rel.clone());
                out.push((rel, f.bytes));
                true
            }
            None => false,
        }
    };

    // 1. fichiers directs (detailvbsp, color_correction, vscripts, sprites .spr)
    for rel in &fichiers_directs {
        prendre(rel.clone(), &mut out);
    }

    // 2. modèles et leurs matériaux
    for m in &modeles {
        if !prendre(m.clone(), &mut out) {
            continue;
        }
        let base = m.trim_end_matches(".mdl");
        for ext in ["vvd", "phy", "ani", "vtx", "dx90.vtx", "dx80.vtx", "sw.vtx"] {
            prendre(format!("{base}.{ext}"), &mut out);
        }
        // ses matériaux : le premier chemin qui existe, pour chaque maillage de chaque skin
        if let Ok(md) = hm_assets::load_model(vfs, m) {
            for skin in &md.skins {
                for essais in skin {
                    if let Some(c) = essais.iter().find(|c| vfs.read(&format!("materials/{c}.vmt")).is_some()) {
                        materiaux.insert(normaliser_chemin(c));
                    }
                }
            }
        }
    }

    // 3. particules (.pcf) : seulement si la map nomme des systèmes (info_particle_system)
    if !effets_particules.is_empty() {
        let mut pcf_embarques: Vec<String> = Vec::new();
        for (rel, mount) in vfs.list_dans("particles", ".pcf") {
            if !est_perso(mount) {
                continue;
            }
            let Some(f) = vfs.read(&rel) else { continue };
            let Ok(noms) = hm_assets::particules::systemes(&f.bytes) else { continue };
            if noms.iter().any(|n| effets_particules.contains(&n.to_ascii_lowercase())) {
                let mats = hm_assets::particules::materiaux(&f.bytes);
                for m in mats {
                    materiaux.insert(m);
                }
                prendre(rel.clone(), &mut out);
                pcf_embarques.push(rel);
            }
        }
        // manifeste de particules personnalisé s'il déclare l'un des .pcf embarqués
        if !pcf_embarques.is_empty() {
            if let Some(mf) = a_prendre("particles/particles_manifest.txt") {
                let txt = String::from_utf8_lossy(&mf.bytes).to_ascii_lowercase().replace('\\', "/");
                if pcf_embarques.iter().any(|p| txt.contains(p.as_str())) {
                    prendre("particles/particles_manifest.txt".into(), &mut out);
                }
            }
        }
    }

    // 4. sons directs, soundscripts et soundscapes personnalisés
    if !noms_sons.is_empty() {
        let mut scripts_sons: BTreeSet<String> = BTreeSet::new();
        for (rel, mount) in vfs.list_dans("scripts", ".txt") {
            if est_perso(mount) && rel.contains("sound") && !rel.contains("soundscape") {
                scripts_sons.insert(rel);
            }
        }
        if let Some(mf) = vfs.read("scripts/game_sounds_manifest.txt") {
            for f in hm_assets::sons::fichiers_du_manifeste(&String::from_utf8_lossy(&mf.bytes)) {
                let p = normaliser_chemin(&f);
                if vfs.locate(&p).map_or(false, est_perso) {
                    scripts_sons.insert(p);
                }
            }
        }
        for rel in scripts_sons {
            let Some(f) = a_prendre(&rel) else { continue };
            let texte = String::from_utf8_lossy(&f.bytes);
            let mut utilise = false;
            for (nom, waves) in hm_assets::sons::waves_soundscript(&texte) {
                if noms_sons.contains(&nom.to_ascii_lowercase()) {
                    utilise = true;
                    for w in waves {
                        sons_directs.insert(nettoyer_son(&w));
                    }
                }
            }
            if utilise {
                prendre(rel, &mut out);
            }
        }
    }

    if !soundscapes.is_empty() {
        let mut scripts_sc: BTreeSet<String> = BTreeSet::new();
        for (rel, mount) in vfs.list_dans("scripts", ".txt") {
            if est_perso(mount) && rel.contains("soundscape") {
                scripts_sc.insert(rel);
            }
        }
        if let Some(mf) = vfs.read("scripts/soundscapes_manifest.txt") {
            for f in hm_assets::sons::fichiers_du_manifeste(&String::from_utf8_lossy(&mf.bytes)) {
                let p = normaliser_chemin(&f);
                if vfs.locate(&p).map_or(false, est_perso) {
                    scripts_sc.insert(p);
                }
            }
        }
        // indexe les soundscapes personnalisés pour suivre les `playsoundscape` récursivement
        let mut table: BTreeMap<String, (String, Vec<String>, Vec<String>)> = BTreeMap::new();
        for rel in &scripts_sc {
            let Some(f) = a_prendre(rel) else { continue };
            let texte = String::from_utf8_lossy(&f.bytes);
            for (nom, waves, enfants) in hm_assets::sons::entrees_soundscape(&texte) {
                table.insert(nom.to_ascii_lowercase(), (rel.clone(), waves, enfants));
            }
        }
        let mut file_sc: VecDeque<String> = soundscapes.into_iter().collect();
        let mut vus_sc: BTreeSet<String> = BTreeSet::new();
        while let Some(nom) = file_sc.pop_front() {
            if !vus_sc.insert(nom.clone()) {
                continue;
            }
            if let Some((rel, waves, enfants)) = table.get(&nom) {
                prendre(rel.clone(), &mut out);
                for w in waves {
                    sons_directs.insert(nettoyer_son(w));
                }
                for e in enfants {
                    file_sc.push_back(e.to_ascii_lowercase());
                }
            }
        }
    }

    for s in &sons_directs {
        prendre(format!("sound/{s}"), &mut out);
    }

    // 5. matériaux (.vmt), incluant récursivement tout `.vmt` nommé (`include` / Patch) et toutes leurs textures `.vtf`
    let mut file_vmt: VecDeque<String> = materiaux.into_iter().map(|m| format!("materials/{m}.vmt")).collect();
    let mut vus_vmt: BTreeSet<String> = BTreeSet::new();
    while let Some(vmt) = file_vmt.pop_front() {
        if !vus_vmt.insert(vmt.clone()) {
            continue;
        }
        if !prendre(vmt.clone(), &mut out) {
            continue;
        }
        let texte = sans_commentaires(&String::from_utf8_lossy(&out.iter().find(|(r, _)| *r == vmt).unwrap().1));
        for mot in texte.split(|c: char| c.is_whitespace() || c == '"' || c == '{' || c == '}') {
            let t = normaliser_chemin(mot);
            if t.is_empty() || t.starts_with('$') || t.starts_with('%') {
                continue;
            }
            if t.ends_with(".vmt") {
                let inc = if t.starts_with("materials/") { t } else { format!("materials/{t}") };
                file_vmt.push_back(inc);
            } else {
                let t = t.strip_prefix("materials/").unwrap_or(&t).trim_end_matches(".vtf");
                prendre(format!("materials/{t}.vtf"), &mut out);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hm_doc::{Commande, Session};

    /// Construit un petit fichier `.pcf` DMX binaire v2 contenant un système de particules et un matériau.
    fn faux_pcf(nom_systeme: &str, materiau_vmt: &str) -> Vec<u8> {
        let mut b = b"<!-- dmx encoding binary 2 format pcf 1 -->\n\0".to_vec();
        // dictionnaire de 2 chaînes (i16) : 0 = DmeParticleSystemDefinition, 1 = nom
        b.extend_from_slice(&2i16.to_le_bytes());
        b.extend_from_slice(b"DmeParticleSystemDefinition\0");
        b.extend_from_slice(nom_systeme.as_bytes());
        b.push(0);
        // 1 élément : genre = 0 (i16), nom en clair (v2 lit le nom en chaîne), 16 octets GUID
        b.extend_from_slice(&1i32.to_le_bytes());
        b.extend_from_slice(&0i16.to_le_bytes());
        b.extend_from_slice(nom_systeme.as_bytes());
        b.push(0);
        b.extend_from_slice(&[0u8; 16]);
        // attributs contenant le chemin du matériau
        b.extend_from_slice(materiau_vmt.as_bytes());
        b.push(0);
        b
    }

    #[test]
    fn seul_ce_que_les_joueurs_n_ont_pas() {
        // un dossier local avec un matériau et ses deux textures, monté devant le jeu
        let d = std::env::temp_dir().join(format!("hm_embarque_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("materials/hm_local")).unwrap();
        std::fs::write(d.join("materials/hm_local/brique.vmt"), "\"LightmappedGeneric\"\n{\n\t\"$basetexture\" \"hm_local/brique\"\n\t\"$bumpmap\" \"hm_local\\\\brique_normal\"\n\t\"$surfaceprop\" \"brick\"\n}\n").unwrap();
        std::fs::write(d.join("materials/hm_local/brique.vtf"), b"vtf1").unwrap();
        std::fs::write(d.join("materials/hm_local/brique_normal.vtf"), b"vtf2").unwrap();
        let mut vfs = Vfs::new();
        vfs.add_dir(&d);
        if let Some(gi) = hm_assets::jeu::gameinfo_gmod() {
            vfs.add_gameinfo(gi).unwrap();
        }
        let mut s = Session::nouvelle();
        s.executer(Commande::CreerBloc { min: [0.0; 3], max: [64.0; 3], materiau: "HM_LOCAL/BRIQUE".into(), classe: None }).unwrap();
        s.executer(Commande::CreerBloc { min: [100.0, 0.0, 0.0], max: [164.0, 64.0, 64.0], materiau: "DEV/DEV_MEASUREGENERIC01".into(), classe: None }).unwrap();
        let f = fichiers(s.doc(), &vfs, &hm_regles::Config::default());
        let noms: Vec<&str> = f.iter().map(|(r, _)| r.as_str()).collect();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(noms, ["materials/hm_local/brique.vmt", "materials/hm_local/brique.vtf", "materials/hm_local/brique_normal.vtf"], "le matériau du jeu (dev) et le ciel du jeu restent dehors");
        assert_eq!(f[1].1, b"vtf1");
    }

    #[test]
    fn vmt_inclus_sons_particules_et_scripts() {
        let d = std::env::temp_dir().join(format!("hm_embarque_complet_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["materials/hm_test", "sound/hm_test", "particles", "scripts/vscripts"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        // Patch VMT qui inclut un autre VMT, lequel possède sa propre texture
        std::fs::write(d.join("materials/hm_test/patch.vmt"), "\"Patch\"\n{\n\tinclude \"materials/hm_test/base.vmt\"\n\t// \"$basetexture\" \"hm_test/commente\"\n}\n").unwrap();
        std::fs::write(d.join("materials/hm_test/base.vmt"), "\"LightmappedGeneric\"\n{\n\t\"$basetexture\" \"hm_test/base_tex\"\n}\n").unwrap();
        std::fs::write(d.join("materials/hm_test/base_tex.vtf"), b"base").unwrap();
        std::fs::write(d.join("materials/hm_test/commente.vtf"), b"ignore").unwrap();
        // Particule .pcf + son matériau + sa texture
        std::fs::write(d.join("particles/hm_fx.pcf"), faux_pcf("hm_etincelle", "hm_test/spark.vmt")).unwrap();
        std::fs::write(d.join("materials/hm_test/spark.vmt"), "\"SpriteCard\" { \"$basetexture\" \"hm_test/spark\" }").unwrap();
        std::fs::write(d.join("materials/hm_test/spark.vtf"), b"spark").unwrap();
        // Sons direct, soundscript et soundscape (chaîné)
        std::fs::write(d.join("sound/hm_test/direct.wav"), b"w0").unwrap();
        std::fs::write(d.join("sound/hm_test/alarme1.wav"), b"w1").unwrap();
        std::fs::write(d.join("sound/hm_test/alarme2.wav"), b"w2").unwrap();
        std::fs::write(d.join("sound/hm_test/vent.wav"), b"w3").unwrap();
        std::fs::write(d.join("scripts/game_sounds_hm.txt"), "\"HM.Alarme\"\n{\n\t\"rndwave\"\n\t{\n\t\t\"wave\" \")hm_test/alarme1.wav\"\n\t\t\"wave\" \"hm_test/alarme2.wav\"\n\t}\n}\n").unwrap();
        std::fs::write(d.join("scripts/soundscapes_hm.txt"), "\"HM.Dehors\"\n{\n\t\"playsoundscape\" { \"name\" \"HM.Vent\" }\n}\n\"HM.Vent\"\n{\n\t\"playlooping\" { \"wave\" \"hm_test/vent.wav\" }\n}\n").unwrap();
        // Script VScript
        std::fs::write(d.join("scripts/vscripts/hm_logique.nut"), b"print(1)").unwrap();

        let mut vfs = Vfs::new();
        vfs.add_dir(&d);
        let mut s = Session::nouvelle();
        s.executer(Commande::CreerBloc { min: [0.0; 3], max: [64.0; 3], materiau: "hm_test/patch".into(), classe: None }).unwrap();
        s.executer(Commande::CreerEntite { classe: "ambient_generic".into(), origine: [0.0; 3], cles: vec![("message".into(), "hm_test/direct.wav".into())] }).unwrap();
        s.executer(Commande::CreerEntite { classe: "ambient_generic".into(), origine: [0.0; 3], cles: vec![("message".into(), "HM.Alarme".into())] }).unwrap();
        s.executer(Commande::CreerEntite { classe: "env_soundscape".into(), origine: [0.0; 3], cles: vec![("soundscape".into(), "HM.Dehors".into())] }).unwrap();
        s.executer(Commande::CreerEntite { classe: "info_particle_system".into(), origine: [0.0; 3], cles: vec![("effect_name".into(), "hm_etincelle".into()), ("vscripts".into(), "hm_logique".into())] }).unwrap();

        let f = fichiers(s.doc(), &vfs, &hm_regles::Config::default());
        let noms: BTreeSet<&str> = f.iter().map(|(r, _)| r.as_str()).collect();
        let _ = std::fs::remove_dir_all(&d);

        for attendu in [
            "materials/hm_test/patch.vmt",
            "materials/hm_test/base.vmt",
            "materials/hm_test/base_tex.vtf",
            "particles/hm_fx.pcf",
            "materials/hm_test/spark.vmt",
            "materials/hm_test/spark.vtf",
            "sound/hm_test/direct.wav",
            "sound/hm_test/alarme1.wav",
            "sound/hm_test/alarme2.wav",
            "sound/hm_test/vent.wav",
            "scripts/game_sounds_hm.txt",
            "scripts/soundscapes_hm.txt",
            "scripts/vscripts/hm_logique.nut",
        ] {
            assert!(noms.contains(attendu), "manque {attendu} dans {noms:?}");
        }
        assert!(!noms.contains("materials/hm_test/commente.vtf"), "une ligne commentée ne doit pas être embarquée");
    }
}
