//! Ce que les vues dessinent, tiré du document du noyau : triangles du monde par matériau, modèles posés, arêtes
//! pour les vues 2D, et la table « identifiant de pixel → objet » pour désigner à la souris.
use glam::{DMat3, DVec3, Mat4, Vec3};
use hm_assets::{Tool, Vfs};
use hm_doc::{Document, Entite, Proprio, Ref};
use hm_render::lignes::Sommet;
use hm_render::vivant::{Bibliotheque, InfoMateriau, LotMonde, Pose, WVertex};
use hm_render::Renderer;

/// Ce qu'un pixel désigne.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Designe {
    /// Ce que le clic sélectionne : l'entité pour un solide d'entité à brosses.
    pub objet: Ref,
    /// Le solide touché, s'il y en a un.
    pub solide: Option<u64>,
}

/// Une forme en fil de fer pour les vues 2D et les contours de sélection.
#[derive(Clone, Debug)]
pub struct Forme {
    pub designe: Designe,
    /// Arêtes en coordonnées du monde (partagées sans copie entre reconstructions incrémentales).
    pub aretes: std::sync::Arc<Vec<[Vec3; 2]>>,
    pub min: Vec3,
    pub max: Vec3,
    pub couleur: [u8; 4],
}

pub struct Geometrie {
    pub sommets: Vec<WVertex>,
    pub lots: Vec<LotMonde>,
    pub poses: Vec<Pose>,
    /// `objets[i]` : ce que désigne l'identifiant i (0 = rien).
    pub objets: Vec<Option<Designe>>,
    pub formes: Vec<Forme>,
    pub min: Vec3,
    pub max: Vec3,
}

/// Classes d'entités à brosses que le joueur ne voit pas : dessinées en couleur d'outil.
fn classe_outil(c: &str) -> bool {
    c.starts_with("trigger_") || matches!(c, "func_areaportal" | "func_areaportalwindow" | "func_viscluster" | "func_occluder" | "func_clip_vphysics" | "func_ladder" | "func_nav_blocker" | "func_nav_avoid" | "func_precipitation" | "func_vehicleclip")
}

/// Une entité à brosses dont les solides font de l'ombre dans vrad : celles que vbsp fond dans le monde
/// (func_detail, func_group) et celles qui le demandent (`vrad_brush_cast_shadows`).
fn entite_ombre(e: &Entite) -> bool {
    let c = e.classe().to_ascii_lowercase();
    c.starts_with("func_detail") || c == "func_group" || e.get("vrad_brush_cast_shadows").map_or(false, |v| v.trim() == "1")
}

/// Une face de ce matériau fait de l'ombre dans vrad : opaque et solide (nodraw compris), pas le ciel, l'eau ni les
/// outils sans matière (clip, trigger, hint, skip, areaportal…), sauf `toolsblocklight`. Les translucides sont
/// écartés plus loin, d'après leur passe.
fn materiau_ombre(nom: &str, info: &InfoMateriau) -> bool {
    if info.eau {
        return false;
    }
    match info.outil {
        None | Some(Tool::Nodraw) | Some(Tool::Invisible) => true,
        Some(Tool::Other) => nom.to_ascii_lowercase().contains("blocklight"),
        _ => false,
    }
}

fn v3(v: DVec3) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}

/// Transformation d'une entité ponctuelle (origine, angles, échelle du modèle).
/// Les fichiers du projecteur de Hammer++ (`bin/win64/hammerplusplus`) : il montre `spot_color.mdl`, teinté de la
/// couleur `_light`, à la place du `models/editor/spot.mdl` du FGD (vu sur tes captures et dans son dossier).
pub const PROJECTEUR_HAMMERPP: [&str; 6] = [
    "models/editor/spot_color.mdl",
    "models/editor/spot_color.vvd",
    "models/editor/spot_color.dx90.vtx",
    "models/editor/spot_color.dx80.vtx",
    "materials/models/editor/spot_sheet_color.vmt",
    "materials/models/editor/spot_sheet_color.vtf",
];

pub fn transformation(e: &Entite) -> Mat4 {
    transformation_tangage(e, 1.0)
}

/// `signe` -1 : le tangage inversé, pour un modèle de `lightprop`.
fn transformation_tangage(e: &Entite, signe: f64) -> Mat4 {
    let o = e.origine().unwrap_or(DVec3::ZERO);
    let mut a = e.angles();
    a.x *= signe;
    let s = e.get("modelscale").and_then(|v| v.trim().parse::<f64>().ok()).filter(|s| *s > 0.0).unwrap_or(1.0);
    let r: DMat3 = hm_geom::angles_to_mat(a.x, a.y, a.z) * DMat3::from_diagonal(DVec3::splat(s));
    glam::DMat4::from_cols(r.x_axis.extend(0.0), r.y_axis.extend(0.0), r.z_axis.extend(0.0), o.extend(1.0)).as_mat4()
}


/// Géométrie élémentaire d'un solide ou d'une entité ponctuelle, gardée en cache entre deux modifications.
struct Morceau {
    designe: Designe,
    sommets: Vec<WVertex>,
    tris: Vec<((u32, bool, bool), Vec<u32>)>,
    poses: Vec<Pose>,
    forme: Option<Forme>,
    min: Vec3,
    max: Vec3,
}

impl Morceau {
    fn nouveau(designe: Designe) -> Morceau {
        Morceau { designe, sommets: Vec::new(), tris: Vec::new(), poses: Vec::new(), forme: None, min: Vec3::splat(f32::MAX), max: Vec3::splat(f32::MIN) }
    }

    fn ajouter_tri(&mut self, mat: u32, outil: bool, ombre: bool, idx: &[u32]) {
        let cle = (mat, outil, ombre);
        if let Some((_, v)) = self.tris.iter_mut().find(|(k, _)| *k == cle) {
            v.extend_from_slice(idx);
        } else {
            self.tris.push((cle, idx.to_vec()));
        }
    }
}

/// Cache par objet (solide du monde / entité) permettant de ne reconstruire que les objets touchés par une commande
/// (`Session::touches`), au lieu de recalculer toute la map à chaque modification.
pub struct CacheScene {
    solides: std::collections::HashMap<u64, Morceau>,
    entites: std::collections::HashMap<u64, Vec<Morceau>>,
    /// Boîte de chaque solide non caché (monde ou entité), pour la projection des `infodecal`.
    boites_solides: std::collections::HashMap<u64, (DVec3, DVec3)>,
    /// Solides appartenant à chaque entité dans `boites_solides`, pour les retirer proprement.
    boites_entite: std::collections::HashMap<u64, Vec<u64>>,
    /// Origine de chaque `infodecal` présent dans la map.
    decals: std::collections::HashMap<u64, DVec3>,
}

/// Contexte partagé pendant la construction d'un ou plusieurs morceaux.
struct Ctx<'a> {
    doc: &'a Document,
    r: &'a Renderer,
    bib: &'a mut Bibliotheque,
    vfs: &'a Vfs,
    classe: &'a dyn Fn(&str) -> ([u8; 3], [f32; 3], [f32; 3]),
    modele_classe: &'a dyn Fn(&str) -> Option<(String, bool)>,
    icone_classe: &'a dyn Fn(&str) -> Option<String>,
    visible: &'a dyn Fn(&Designe, DVec3, DVec3) -> bool,
    instance: &'a dyn Fn(&str, &str) -> Option<(String, std::sync::Arc<Document>)>,
    aretes_modele: &'a dyn Fn(&str, u32) -> Option<std::sync::Arc<Vec<[[f32; 3]; 2]>>>,
}

fn construire_solide(ctx: &mut Ctx, proprio: Proprio, s: &hm_doc::Solide) -> (Option<(DVec3, DVec3)>, Option<Morceau>) {
    let (designe, classe_nom, couleur, ombre_ent) = match proprio {
        Proprio::Monde => (Designe { objet: Ref::Solide(s.id), solide: Some(s.id) }, String::new(), s.couleur(), true),
        Proprio::Entite(e) => {
            let ent = ctx.doc.entite(e).unwrap();
            (Designe { objet: Ref::Entite(e), solide: Some(s.id) }, ent.classe().to_ascii_lowercase(), (ctx.classe)(ent.classe()).0, entite_ombre(ent))
        }
    };
    // d'une brosse à displacement, vbsp ne garde que le displacement, et Hammer ne dessine que lui (ses autres
    // faces restent dans les arêtes) : vu le 15/11 sur rp_rockford, le dessus d'un bloc d'arbres en carton
    let a_disp = s.faces.iter().any(|f| f.disp.is_some());
    let polys = s.polygones();
    let mut pts = polys.iter().flatten();
    let Some(p0) = pts.next().copied() else { return (None, None) };
    let (b0, b1) = pts.fold((p0, p0), |(a, b), p| (a.min(*p), b.max(*p)));
    let boite = if !s.cache { Some((b0, b1)) } else { None };
    if !(ctx.visible)(&designe, b0, b1) {
        return (boite, None);
    }
    let mut m = Morceau::nouveau(designe);
    let outil_ent = classe_outil(&classe_nom);
    let mut aretes = Vec::new();
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for (f, poly) in s.faces.iter().zip(&polys) {
        if poly.len() < 3 {
            continue;
        }
        for (i, p) in poly.iter().enumerate() {
            let q = poly[(i + 1) % poly.len()];
            aretes.push([p.as_vec3(), q.as_vec3()]);
            lo = lo.min(p.as_vec3());
            hi = hi.max(p.as_vec3());
        }
        let info = ctx.bib.materiau(ctx.r, ctx.vfs, &f.materiau);
        let outil = outil_ent || info.outil.is_some();
        let ombre = ombre_ent && !outil_ent && materiau_ombre(&f.materiau, &info) && (!a_disp || f.disp.is_some());
        let (tw, th) = (info.taille.0.max(1) as f64, info.taille.1.max(1) as f64);
        let n = f.normale();
        let uv = |p: DVec3| {
            let u = p.dot(f.u.dir) / f.u.echelle.max(1e-6) + f.u.decalage;
            let v = p.dot(f.v.dir) / f.v.echelle.max(1e-6) + f.v.decalage;
            [(u / tw) as f32, (v / th) as f32]
        };
        let base = m.sommets.len() as u32;
        match f.disp.as_ref().and_then(|d| deplacement(d, poly, n)) {
            Some(d) => {
                let k = d.k();
                let mut normales = vec![DVec3::ZERO; k * k];
                let mut tris = Vec::with_capacity((k - 1) * (k - 1) * 2);
                for i in 0..k - 1 {
                    for j in 0..k - 1 {
                        let (a, b, c, e) = (i * k + j, (i + 1) * k + j, (i + 1) * k + j + 1, i * k + j + 1);
                        tris.push([a, b, c]);
                        tris.push([a, c, e]);
                    }
                }
                for t in &tris {
                    let nn = (d.points[t[2]] - d.points[t[0]]).cross(d.points[t[1]] - d.points[t[0]]);
                    for &v in t {
                        normales[v] += nn;
                    }
                }
                for v in 0..k * k {
                    m.sommets.push(WVertex { pos: v3(d.points[v]), normal: v3(normales[v].normalize_or(n)), uv: uv(d.flat[v]), object: 0, alpha: d.alphas[v] / 255.0 });
                    lo = lo.min(d.points[v].as_vec3());
                    hi = hi.max(d.points[v].as_vec3());
                }
                let idx: Vec<u32> = tris.iter().flat_map(|t| t.iter().map(|&v| base + v as u32)).collect();
                m.ajouter_tri(info.indice, outil, ombre, &idx);
            }
            None if a_disp => {}
            None => {
                for p in poly {
                    m.sommets.push(WVertex { pos: v3(*p), normal: v3(n), uv: uv(*p), object: 0, alpha: 0.0 });
                }
                let idx: Vec<u32> = (1..poly.len() as u32 - 1).flat_map(|i| [base, base + i, base + i + 1]).collect();
                m.ajouter_tri(info.indice, outil, ombre, &idx);
            }
        }
    }
    if lo.x <= hi.x {
        m.min = lo;
        m.max = hi;
        m.forme = Some(Forme { designe, aretes: std::sync::Arc::new(aretes), min: lo, max: hi, couleur: [couleur[0], couleur[1], couleur[2], 255] });
    }
    (boite, Some(m))
}

fn construire_entite_ponctuelle(ctx: &mut Ctx, e: &Entite, boites_solides: &std::collections::HashMap<u64, (DVec3, DVec3)>) -> Option<Morceau> {
    let o = e.origine()?;
    let designe = Designe { objet: Ref::Entite(e.id), solide: None };
    if !(ctx.visible)(&designe, o, o) {
        return None;
    }
    let mut m = Morceau::nouveau(designe);
    let (c, taille_min, taille_max) = (ctx.classe)(e.classe());
    // overlays et décals : un quadrilatère texturé sur leur surface (un peu au-dessus, pour ne pas s'y mêler)
    let quad = match e.classe().to_ascii_lowercase().as_str() {
        "info_overlay" => e.get("material").map(String::from).zip(hm_doc::decals::coins_overlay(e, 0.4)),
        "infodecal" => e.get("texture").map(String::from).and_then(|mat| {
            let pres = boites_solides.iter().filter(|(_, (lo, hi))| (o - *lo).min_element() >= -16.0 && (*hi - o).min_element() >= -16.0).filter_map(|(id, _)| ctx.doc.solide(*id));
            let (p, n) = hm_doc::decals::surface_proche_parmi(pres, o, 16.0)?;
            let info = ctx.bib.materiau(ctx.r, ctx.vfs, &mat);
            let t = info.taille;
            // taille en unités : texture × $decalscale
            let k = info.decalscale as f64;
            let (u, v) = hm_doc::modele::axes_monde(n);
            let (w, h) = (t.0.max(1) as f64 * k / 2.0, t.1.max(1) as f64 * k / 2.0);
            let c = p + n * 0.4;
            Some((mat, [(c - u * w - v * h, [0.0, 0.0]), (c - u * w + v * h, [0.0, 1.0]), (c + u * w + v * h, [1.0, 1.0]), (c + u * w - v * h, [1.0, 0.0])]))
        }),
        _ => None,
    };
    // une instance : ses solides, displacements, entités ponctuelles et instances imbriquées, avec paramètres $variable
    if e.classe().eq_ignore_ascii_case("func_instance") {
        let mut pile = Vec::new();
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        let mut aretes = Vec::new();
        dessiner_instance(e, "", glam::DMat4::IDENTITY, &[], &mut pile, &mut m, &mut aretes, &mut lo, &mut hi, ctx);
        if lo.x <= hi.x {
            m.min = lo;
            m.max = hi;
            m.forme = Some(Forme { designe, aretes: std::sync::Arc::new(aretes), min: lo, max: hi, couleur: [c[0], c[1], c[2], 255] });
            return Some(m);
        }
    }
    if let Some((mat, coins)) = quad {
        let info = ctx.bib.materiau(ctx.r, ctx.vfs, &mat);
        let n = (coins[1].0 - coins[0].0).cross(coins[3].0 - coins[0].0).normalize_or(DVec3::Z);
        let base = m.sommets.len() as u32;
        for (p, uv) in &coins {
            m.sommets.push(WVertex { pos: v3(*p), normal: v3(-n), uv: [uv[0] as f32, uv[1] as f32], object: 0, alpha: 0.0 });
        }
        // les deux faces : un overlay se voit de son côté quel que soit le sens de ses coins
        m.ajouter_tri(info.indice, false, false, &[base, base + 1, base + 2, base, base + 2, base + 3, base, base + 2, base + 1, base, base + 3, base + 2]);
        let pts: Vec<Vec3> = coins.iter().map(|(p, _)| p.as_vec3()).collect();
        let (lo, hi) = pts.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), p| (a.min(*p), b.max(*p)));
        let aretes = (0..4).map(|k| [pts[k], pts[(k + 1) % 4]]).collect();
        m.min = lo;
        m.max = hi;
        m.forme = Some(Forme { designe, aretes: std::sync::Arc::new(aretes), min: lo, max: hi, couleur: [c[0], c[1], c[2], 255] });
        return Some(m);
    }
    // le modèle de l'entité, sinon celui que son FGD montre (`studio("…")`)
    let defaut = (ctx.modele_classe)(e.classe());
    let propre = e.get("model").filter(|m| m.to_ascii_lowercase().ends_with(".mdl"));
    let modele = propre.or(defaut.as_ref().map(|(m, _)| m.as_str()));
    let inverse = propre.is_none() && defaut.as_ref().map_or(false, |(_, i)| *i);
    let mut aretes_props = None;
    // le projecteur de Hammer++ s'il est monté, teinté de la couleur de la lumière
    let projecteur = inverse && modele.map_or(false, |m| m.eq_ignore_ascii_case("models/editor/spot.mdl")) && ctx.vfs.locate(PROJECTEUR_HAMMERPP[0]).is_some();
    let modele = if projecteur { Some(PROJECTEUR_HAMMERPP[0]) } else { modele };
    let (lo, hi) = match modele {
        Some(mdl) => {
            let t = transformation_tangage(e, if inverse { -1.0 } else { 1.0 });
            // `body` l'emporte sur `SetBodyGroup` quand les deux sont là (wiki Valve, « prop_dynamic »)
            let corps = e.get("body").or(e.get("SetBodyGroup")).and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(0.0).max(0.0) as u32;
            let bornes = ctx.bib.modele_corps(ctx.r, ctx.vfs, mdl, corps).unwrap_or(([-16.0; 3], [16.0; 3]));
            let skin = e.get("skin").and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(0.0).max(0.0) as u32;
            let teinte = e.get(if projecteur { "_light" } else { "rendercolor" }).map(hm_doc::kv::nombres).filter(|v| v.len() >= 3).map(|v| [v[0] as f32 / 255.0, v[1] as f32 / 255.0, v[2] as f32 / 255.0, 1.0]).unwrap_or([1.0; 4]);
            // vrad ombre les prop_static (sauf `disableshadows`), pas les modèles qui bougent
            let ombre = e.classe().eq_ignore_ascii_case("prop_static") && e.get("disableshadows").map_or(true, |v| v.trim() != "1");
            m.poses.push(Pose { modele: mdl.to_string(), skin, corps, transform: t, objet: 0, teinte, ombre });
            aretes_props = (ctx.aretes_modele)(mdl, corps).map(|a| a.iter().map(|[p, q]| [t.transform_point3(Vec3::from(*p)), t.transform_point3(Vec3::from(*q))]).collect::<Vec<_>>());
            let (b0, b1) = (Vec3::from(bornes.0), Vec3::from(bornes.1));
            let mut lo = Vec3::splat(f32::MAX);
            let mut hi = Vec3::splat(f32::MIN);
            for k in 0..8 {
                let p = t.transform_point3(Vec3::new(if k & 1 == 0 { b0.x } else { b1.x }, if k & 2 == 0 { b0.y } else { b1.y }, if k & 4 == 0 { b0.z } else { b1.z }));
                lo = lo.min(p);
                hi = hi.max(p);
            }
            (lo, hi)
        }
        None if (ctx.icone_classe)(e.classe()).is_some() => {
            // son icône, comme Hammer : 16 unités (64 pixels à l'échelle 0,25) face à la caméra, cachée par ce qui
            // est devant (le shader tourne le panneau : sommets marqués -2, coin dans la normale)
            let info = ctx.bib.materiau(ctx.r, ctx.vfs, &(ctx.icone_classe)(e.classe()).unwrap_or_default());
            let base = m.sommets.len() as u32;
            for (x, y, uv) in [(-8.0, -8.0, [0.0, 1.0]), (-8.0, 8.0, [0.0, 0.0]), (8.0, 8.0, [1.0, 0.0]), (8.0, -8.0, [1.0, 1.0])] {
                m.sommets.push(WVertex { pos: v3(o), normal: [x, y, 0.0], uv, object: 0, alpha: -2.0 });
            }
            // les deux sens : celui que garde l'élimination des faces arrière dépend du matériau
            m.ajouter_tri(info.indice, false, false, &[base, base + 1, base + 2, base, base + 2, base + 3, base, base + 2, base + 1, base, base + 3, base + 2]);
            let o = o.as_vec3();
            (o + Vec3::from(taille_min), o + Vec3::from(taille_max))
        }
        None => {
            let o = o.as_vec3();
            let (lo, hi) = (o + Vec3::from(taille_min), o + Vec3::from(taille_max));
            let (centre, demi) = ((lo + hi) * 0.5, (hi - lo) * 0.5);
            // une boîte pleine de la couleur de la classe
            let info = ctx.bib.couleur(ctx.r, [c[0], c[1], c[2], 255]);
            let mut idx = Vec::new();
            for (n, u, v) in [(Vec3::X, Vec3::Y, Vec3::Z), (-Vec3::X, Vec3::Z, Vec3::Y), (Vec3::Y, Vec3::Z, Vec3::X), (-Vec3::Y, Vec3::X, Vec3::Z), (Vec3::Z, Vec3::X, Vec3::Y), (-Vec3::Z, Vec3::Y, Vec3::X)] {
                let b = m.sommets.len() as u32;
                for (a, bb) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, 1.0), (1.0, -1.0)] {
                    let p = centre + (n + u * a + v * bb) * demi;
                    m.sommets.push(WVertex { pos: p.to_array(), normal: n.to_array(), uv: [0.0, 0.0], object: 0, alpha: 0.0 });
                }
                idx.extend([b, b + 1, b + 2, b, b + 2, b + 3]);
            }
            m.ajouter_tri(info, false, false, &idx);
            (lo, hi)
        }
    };
    m.min = lo;
    m.max = hi;
    // le fil de fer d'un modèle en cyan, comme Hammer++ dans ses vues 2D (sa boîte garde la couleur du FGD)
    let couleur = if aretes_props.is_some() { [0, 255, 255, 255] } else { [c[0], c[1], c[2], 255] };
    m.forme = Some(Forme { designe, aretes: std::sync::Arc::new(aretes_props.unwrap_or_else(|| aretes_boite(lo, hi))), min: lo, max: hi, couleur });
    Some(m)
}

impl CacheScene {
    /// Construit le cache complet et la géométrie pour un document.
    #[allow(clippy::too_many_arguments)]
    pub fn construire(doc: &Document, r: &Renderer, bib: &mut Bibliotheque, vfs: &Vfs, classe: &dyn Fn(&str) -> ([u8; 3], [f32; 3], [f32; 3]), modele_classe: &dyn Fn(&str) -> Option<(String, bool)>, icone_classe: &dyn Fn(&str) -> Option<String>, visible: &dyn Fn(&Designe, DVec3, DVec3) -> bool, instance: &dyn Fn(&str, &str) -> Option<(String, std::sync::Arc<Document>)>, aretes_modele: &dyn Fn(&str, u32) -> Option<std::sync::Arc<Vec<[[f32; 3]; 2]>>>) -> (CacheScene, Geometrie) {
        let mut ctx = Ctx { doc, r, bib, vfs, classe, modele_classe, icone_classe, visible, instance, aretes_modele };
        let mut cache = CacheScene {
            solides: std::collections::HashMap::new(),
            entites: std::collections::HashMap::new(),
            boites_solides: std::collections::HashMap::new(),
            boites_entite: std::collections::HashMap::new(),
            decals: std::collections::HashMap::new(),
        };
        // 1. solides (monde puis entités à brosses) afin que `boites_solides` soit complet avant les `infodecal`
        for (proprio, s) in doc.tous_les_solides() {
            let (boite, morceau) = construire_solide(&mut ctx, proprio, s);
            if let Some(b) = boite {
                cache.boites_solides.insert(s.id, b);
                if let Proprio::Entite(e) = proprio {
                    cache.boites_entite.entry(e).or_default().push(s.id);
                }
            }
            if let Some(m) = morceau {
                match proprio {
                    Proprio::Monde => {
                        cache.solides.insert(s.id, m);
                    }
                    Proprio::Entite(e) => {
                        cache.entites.entry(e).or_default().push(m);
                    }
                }
            }
        }
        // 2. entités ponctuelles
        for e in doc.entites() {
            if !e.ponctuelle() {
                continue;
            }
            if e.classe().eq_ignore_ascii_case("infodecal") {
                if let Some(o) = e.origine() {
                    cache.decals.insert(e.id, o);
                }
            }
            if let Some(m) = construire_entite_ponctuelle(&mut ctx, e, &cache.boites_solides) {
                cache.entites.insert(e.id, vec![m]);
            }
        }
        let geo = cache.assembler();
        (cache, geo)
    }

    /// Met à jour seulement les objets listés dans `touches` (`Session::touches`) et réassemble la géométrie.
    /// Rend `None` si un changement global (monde, groupes, blocs de tête, ou trop d'objets) impose une reconstruction
    /// complète.
    #[allow(clippy::too_many_arguments)]
    pub fn mettre_a_jour(&mut self, doc: &Document, touches: &[hm_doc::Cle], r: &Renderer, bib: &mut Bibliotheque, vfs: &Vfs, classe: &dyn Fn(&str) -> ([u8; 3], [f32; 3], [f32; 3]), modele_classe: &dyn Fn(&str) -> Option<(String, bool)>, icone_classe: &dyn Fn(&str) -> Option<String>, visible: &dyn Fn(&Designe, DVec3, DVec3) -> bool, instance: &dyn Fn(&str, &str) -> Option<(String, std::sync::Arc<Document>)>, aretes_modele: &dyn Fn(&str, u32) -> Option<std::sync::Arc<Vec<[[f32; 3]; 2]>>>) -> Option<Geometrie> {
        if touches.is_empty() || touches.len() > 256 {
            return None;
        }
        let mut solides_ids: Vec<u64> = Vec::new();
        let mut entites_ids: Vec<u64> = Vec::new();
        for c in touches {
            match *c {
                hm_doc::Cle::SolideMonde(id) => {
                    if !solides_ids.contains(&id) {
                        solides_ids.push(id);
                    }
                }
                hm_doc::Cle::Entite(id) => {
                    if !entites_ids.contains(&id) {
                        entites_ids.push(id);
                    }
                }
                hm_doc::Cle::Monde | hm_doc::Cle::Groupe(_) | hm_doc::Cle::Haut(_) => return None,
            }
        }
        let mut ctx = Ctx { doc, r, bib, vfs, classe, modele_classe, icone_classe, visible, instance, aretes_modele };
        let mut zones_modifiees: Vec<(DVec3, DVec3)> = Vec::new();

        // 1. solides du monde touchés
        for id in solides_ids {
            self.solides.remove(&id);
            if let Some(ancienne) = self.boites_solides.remove(&id) {
                zones_modifiees.push(ancienne);
            }
            if let Some(s) = doc.solide(id) {
                let (boite, morceau) = construire_solide(&mut ctx, Proprio::Monde, s);
                if let Some(b) = boite {
                    self.boites_solides.insert(id, b);
                    zones_modifiees.push(b);
                }
                if let Some(m) = morceau {
                    self.solides.insert(id, m);
                }
            }
        }

        // 2. entités à brosses touchées (d'abord, afin de tenir `boites_solides` à jour pour les décals)
        let mut ponctuelles: Vec<u64> = Vec::new();
        for id in entites_ids {
            self.entites.remove(&id);
            self.decals.remove(&id);
            if let Some(anciens) = self.boites_entite.remove(&id) {
                for sid in anciens {
                    if let Some(b) = self.boites_solides.remove(&sid) {
                        zones_modifiees.push(b);
                    }
                }
            }
            let Some(e) = doc.entite(id) else { continue };
            if e.ponctuelle() {
                ponctuelles.push(id);
            } else {
                let mut morceaux = Vec::new();
                let mut sids = Vec::new();
                for s in &e.solides {
                    let (boite, morceau) = construire_solide(&mut ctx, Proprio::Entite(id), s);
                    if let Some(b) = boite {
                        self.boites_solides.insert(s.id, b);
                        sids.push(s.id);
                        zones_modifiees.push(b);
                    }
                    if let Some(m) = morceau {
                        morceaux.push(m);
                    }
                }
                if !sids.is_empty() {
                    self.boites_entite.insert(id, sids);
                }
                if !morceaux.is_empty() {
                    self.entites.insert(id, morceaux);
                }
            }
        }

        // 3. décals proches d'un solide qui a bougé ou disparu : à recalculer aussi
        if !zones_modifiees.is_empty() && !self.decals.is_empty() {
            for (&did, &o) in &self.decals {
                if !ponctuelles.contains(&did) && zones_modifiees.iter().any(|(lo, hi)| (o - *lo).min_element() >= -16.0 && (*hi - o).min_element() >= -16.0) {
                    ponctuelles.push(did);
                }
            }
        }

        // 4. entités ponctuelles touchées (et décals voisins)
        for id in ponctuelles {
            self.entites.remove(&id);
            let Some(e) = doc.entite(id) else { continue };
            if e.classe().eq_ignore_ascii_case("infodecal") {
                if let Some(o) = e.origine() {
                    self.decals.insert(id, o);
                }
            }
            if let Some(m) = construire_entite_ponctuelle(&mut ctx, e, &self.boites_solides) {
                self.entites.insert(id, vec![m]);
            }
        }

        Some(self.assembler())
    }

    /// Assemble une `Geometrie` à partir des morceaux en cache (sans recalculer les polygones ni les déplacements).
    pub fn assembler(&self) -> Geometrie {
        let mut n_sommets = 0usize;
        let mut n_poses = 0usize;
        let mut n_formes = 0usize;
        let mut n_objets = 1usize;
        let mut compter = |m: &Morceau| {
            n_sommets += m.sommets.len();
            n_poses += m.poses.len();
            n_formes += m.forme.is_some() as usize;
            n_objets += 1;
        };
        for m in self.solides.values() {
            compter(m);
        }
        for v in self.entites.values() {
            for m in v {
                compter(m);
            }
        }
        let mut g = Geometrie {
            sommets: Vec::with_capacity(n_sommets),
            lots: Vec::new(),
            poses: Vec::with_capacity(n_poses),
            objets: Vec::with_capacity(n_objets),
            formes: Vec::with_capacity(n_formes),
            min: Vec3::splat(f32::MAX),
            max: Vec3::splat(f32::MIN),
        };
        g.objets.push(None);
        let mut lot_de: std::collections::HashMap<(u32, bool, bool), usize> = std::collections::HashMap::new();
        let mut emettre = |m: &Morceau| {
            let objet = g.objets.len() as u32;
            g.objets.push(Some(m.designe));
            let base = g.sommets.len() as u32;
            let debut = g.sommets.len();
            g.sommets.extend_from_slice(&m.sommets);
            for v in &mut g.sommets[debut..] {
                v.object = objet;
            }
            for &((mat, outil, ombre), ref idx) in &m.tris {
                let li = *lot_de.entry((mat, outil, ombre)).or_insert_with(|| {
                    g.lots.push(LotMonde { materiau: mat, outil, ombre, indices: Vec::new() });
                    g.lots.len() - 1
                });
                let dest = &mut g.lots[li].indices;
                dest.reserve(idx.len());
                for &i in idx {
                    dest.push(base + i);
                }
            }
            for p in &m.poses {
                let mut pc = p.clone();
                pc.objet = objet;
                g.poses.push(pc);
            }
            if let Some(f) = &m.forme {
                g.formes.push(f.clone());
            }
            if m.min.x <= m.max.x {
                g.min = g.min.min(m.min);
                g.max = g.max.max(m.max);
            }
        };
        for m in self.solides.values() {
            emettre(m);
        }
        for v in self.entites.values() {
            for m in v {
                emettre(m);
            }
        }
        if g.min.x > g.max.x {
            g.min = Vec3::splat(-512.0);
            g.max = Vec3::splat(512.0);
        }
        g
    }
}

/// `classe` : couleur et boîte (sans modèle) d'une classe d'entité, tirées du FGD. `visible` : l'objet est montré
/// (sa boîte, ou son origine pour une entité ponctuelle) ; un objet caché n'est ni dessiné ni désignable.
/// `instance` : `(chemin_parent, fichier)` → `(chemin_résolu, document)` d'une `func_instance`, s'il se lit.
/// `aretes_modele` : les arêtes vives d'un modèle (et son corps) pour les vues 2D, ou `None` pour sa boîte.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn construire(doc: &Document, r: &Renderer, bib: &mut Bibliotheque, vfs: &Vfs, classe: &dyn Fn(&str) -> ([u8; 3], [f32; 3], [f32; 3]), modele_classe: &dyn Fn(&str) -> Option<(String, bool)>, icone_classe: &dyn Fn(&str) -> Option<String>, visible: &dyn Fn(&Designe, DVec3, DVec3) -> bool, instance: &dyn Fn(&str, &str) -> Option<(String, std::sync::Arc<Document>)>, aretes_modele: &dyn Fn(&str, u32) -> Option<std::sync::Arc<Vec<[[f32; 3]; 2]>>>) -> Geometrie {
    CacheScene::construire(doc, r, bib, vfs, classe, modele_classe, icone_classe, visible, instance, aretes_modele).1
}

fn dessiner_instance(
    e: &Entite,
    parent: &str,
    t_parent: glam::DMat4,
    externes: &[(String, String)],
    pile: &mut Vec<String>,
    m: &mut Morceau,
    aretes: &mut Vec<[Vec3; 2]>,
    lo: &mut Vec3,
    hi: &mut Vec3,
    ctx: &mut Ctx,
) {
    if pile.len() >= 16 {
        return;
    }
    let Some(fichier_brut) = e.get("file").filter(|f| !f.trim().is_empty()) else { return };
    let fichier = hm_doc::commandes::substituer_vars(fichier_brut, externes);
    let Some((resolu, idoc)) = (ctx.instance)(parent, &fichier) else { return };
    let cle_cycle = resolu.to_ascii_lowercase();
    if pile.contains(&cle_cycle) {
        return;
    }
    pile.push(cle_cycle);
    let t = t_parent * transformation(e).as_dmat4();
    let vars = hm_doc::commandes::parametres_instance(e, &idoc, externes);
    let sub = |s: &str| hm_doc::commandes::substituer_vars(s, &vars);
    let get = |ie: &Entite, k: &str| ie.get(k).map(|v| sub(v));

    // 1. solides et displacements de l'instance
    for (proprio, s) in idoc.tous_les_solides() {
        if s.cache {
            continue;
        }
        let (ombre_ent, outil_ent) = match proprio {
            Proprio::Monde => (true, false),
            Proprio::Entite(i) => idoc.entite(i).map_or((false, false), |ent| (entite_ombre(ent), classe_outil(&ent.classe().to_ascii_lowercase()))),
        };
        let a_disp = s.faces.iter().any(|f| f.disp.is_some());
        for (f, poly) in s.faces.iter().zip(s.polygones()) {
            if poly.len() < 3 {
                continue;
            }
            for k in 0..poly.len() {
                aretes.push([t.transform_point3(poly[k]).as_vec3(), t.transform_point3(poly[(k + 1) % poly.len()]).as_vec3()]);
            }
            if a_disp && f.disp.is_none() {
                continue;
            }
            let mat = sub(&f.materiau);
            let info = ctx.bib.materiau(ctx.r, ctx.vfs, &mat);
            let outil = outil_ent || info.outil.is_some();
            let ombre = ombre_ent && !outil_ent && materiau_ombre(&mat, &info) && (!a_disp || f.disp.is_some());
            let (tw, th) = (info.taille.0.max(1) as f64, info.taille.1.max(1) as f64);
            let uv = |p: DVec3| {
                let u = p.dot(f.u.dir) / f.u.echelle.max(1e-6) + f.u.decalage;
                let v = p.dot(f.v.dir) / f.v.echelle.max(1e-6) + f.v.decalage;
                [(u / tw) as f32, (v / th) as f32]
            };
            let base = m.sommets.len() as u32;
            match f.disp.as_ref().and_then(|d| deplacement(d, &poly, f.normale())) {
                Some(d) => {
                    let k = d.k();
                    let mut normales = vec![DVec3::ZERO; k * k];
                    let mut tris = Vec::with_capacity((k - 1) * (k - 1) * 2);
                    for i in 0..k - 1 {
                        for j in 0..k - 1 {
                            let (a, b, c, ee) = (i * k + j, (i + 1) * k + j, (i + 1) * k + j + 1, i * k + j + 1);
                            tris.push([a, b, c]);
                            tris.push([a, c, ee]);
                        }
                    }
                    let pts_m: Vec<DVec3> = d.points.iter().map(|p| t.transform_point3(*p)).collect();
                    for tr in &tris {
                        let nn = (pts_m[tr[2]] - pts_m[tr[0]]).cross(pts_m[tr[1]] - pts_m[tr[0]]);
                        for &v in tr {
                            normales[v] += nn;
                        }
                    }
                    let n_m = t.transform_vector3(f.normale()).normalize_or_zero();
                    for v in 0..k * k {
                        m.sommets.push(WVertex { pos: v3(pts_m[v]), normal: v3(normales[v].normalize_or(n_m)), uv: uv(d.flat[v]), object: 0, alpha: d.alphas[v] / 255.0 });
                        *lo = lo.min(pts_m[v].as_vec3());
                        *hi = hi.max(pts_m[v].as_vec3());
                    }
                    let idx: Vec<u32> = tris.iter().flat_map(|tr| tr.iter().map(|&v| base + v as u32)).collect();
                    m.ajouter_tri(info.indice, outil, ombre, &idx);
                }
                None => {
                    let n = t.transform_vector3(f.normale()).normalize_or_zero();
                    for p in &poly {
                        let w = t.transform_point3(*p);
                        m.sommets.push(WVertex { pos: v3(w), normal: v3(n), uv: uv(*p), object: 0, alpha: 0.0 });
                        *lo = lo.min(w.as_vec3());
                        *hi = hi.max(w.as_vec3());
                    }
                    let idx: Vec<u32> = (1..poly.len() as u32 - 1).flat_map(|i| [base, base + i, base + i + 1]).collect();
                    m.ajouter_tri(info.indice, outil, ombre, &idx);
                }
            }
        }
    }

    // 2. entités ponctuelles et instances imbriquées
    let t_f = t.as_mat4();
    for ie in idoc.entites() {
        if !ie.ponctuelle() || ie.cache {
            continue;
        }
        let cl = ie.classe().to_ascii_lowercase();
        if matches!(cl.as_str(), "func_instance_parms" | "func_instance_io_proxy") {
            continue;
        }
        if cl == "func_instance" {
            dessiner_instance(ie, &resolu, t, &vars, pile, m, aretes, lo, hi, ctx);
            continue;
        }
        let Some(o_loc) = ie.origine() else { continue };
        let o = t.transform_point3(o_loc);
        // overlays dans l'instance
        if cl == "info_overlay" {
            if let (Some(mat), Some(coins)) = (get(ie, "material"), hm_doc::decals::coins_overlay(ie, 0.4)) {
                let info = ctx.bib.materiau(ctx.r, ctx.vfs, &mat);
                let coins_m: [(DVec3, [f64; 2]); 4] = std::array::from_fn(|k| (t.transform_point3(coins[k].0), coins[k].1));
                let n = (coins_m[1].0 - coins_m[0].0).cross(coins_m[3].0 - coins_m[0].0).normalize_or(DVec3::Z);
                let base = m.sommets.len() as u32;
                for (p, uv) in &coins_m {
                    m.sommets.push(WVertex { pos: v3(*p), normal: v3(-n), uv: [uv[0] as f32, uv[1] as f32], object: 0, alpha: 0.0 });
                    *lo = lo.min(p.as_vec3());
                    *hi = hi.max(p.as_vec3());
                }
                m.ajouter_tri(info.indice, false, false, &[base, base + 1, base + 2, base, base + 2, base + 3, base, base + 2, base + 1, base, base + 3, base + 2]);
                for k in 0..4 {
                    aretes.push([coins_m[k].0.as_vec3(), coins_m[(k + 1) % 4].0.as_vec3()]);
                }
                continue;
            }
        }
        let (c, taille_min, taille_max) = (ctx.classe)(ie.classe());
        let defaut = (ctx.modele_classe)(ie.classe());
        let propre = get(ie, "model").filter(|mdl| mdl.to_ascii_lowercase().ends_with(".mdl"));
        let modele = propre.as_deref().or(defaut.as_ref().map(|(mdl, _)| mdl.as_str()));
        let inverse = propre.is_none() && defaut.as_ref().map_or(false, |(_, i)| *i);
        let projecteur = inverse && modele.map_or(false, |mdl| mdl.eq_ignore_ascii_case("models/editor/spot.mdl")) && ctx.vfs.locate(PROJECTEUR_HAMMERPP[0]).is_some();
        let modele = if projecteur { Some(PROJECTEUR_HAMMERPP[0]) } else { modele };
        match modele {
            Some(mdl) => {
                // transformation locale (modelscale éventuellement issu d'une $variable)
                let mut a = ie.angles();
                if inverse {
                    a.x = -a.x;
                }
                let sc = get(ie, "modelscale").and_then(|v| v.trim().parse::<f64>().ok()).filter(|s| *s > 0.0).unwrap_or(1.0);
                let rot: DMat3 = hm_geom::angles_to_mat(a.x, a.y, a.z) * DMat3::from_diagonal(DVec3::splat(sc));
                let t_loc = glam::DMat4::from_cols(rot.x_axis.extend(0.0), rot.y_axis.extend(0.0), rot.z_axis.extend(0.0), o_loc.extend(1.0)).as_mat4();
                let tm = t_f * t_loc;
                let corps = get(ie, "body").or_else(|| get(ie, "SetBodyGroup")).and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(0.0).max(0.0) as u32;
                let bornes = ctx.bib.modele_corps(ctx.r, ctx.vfs, mdl, corps).unwrap_or(([-16.0; 3], [16.0; 3]));
                let skin = get(ie, "skin").and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(0.0).max(0.0) as u32;
                let teinte = get(ie, if projecteur { "_light" } else { "rendercolor" })
                    .map(|s| hm_doc::kv::nombres(&s))
                    .filter(|v| v.len() >= 3)
                    .map(|v| [v[0] as f32 / 255.0, v[1] as f32 / 255.0, v[2] as f32 / 255.0, 1.0])
                    .unwrap_or([1.0; 4]);
                let ombre = cl == "prop_static" && get(ie, "disableshadows").map_or(true, |v| v.trim() != "1");
                m.poses.push(Pose { modele: mdl.to_string(), skin, corps, transform: tm, objet: 0, teinte, ombre });
                let (b0, b1) = (Vec3::from(bornes.0), Vec3::from(bornes.1));
                let (mut plo, mut phi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
                for k in 0..8 {
                    let p = tm.transform_point3(Vec3::new(if k & 1 == 0 { b0.x } else { b1.x }, if k & 2 == 0 { b0.y } else { b1.y }, if k & 4 == 0 { b0.z } else { b1.z }));
                    plo = plo.min(p);
                    phi = phi.max(p);
                }
                *lo = lo.min(plo);
                *hi = hi.max(phi);
                if let Some(ar) = (ctx.aretes_modele)(mdl, corps) {
                    aretes.extend(ar.iter().map(|[p, q]| [tm.transform_point3(Vec3::from(*p)), tm.transform_point3(Vec3::from(*q))]));
                } else {
                    aretes.extend(aretes_boite(plo, phi));
                }
            }
            None if (ctx.icone_classe)(ie.classe()).is_some() => {
                let info = ctx.bib.materiau(ctx.r, ctx.vfs, &(ctx.icone_classe)(ie.classe()).unwrap_or_default());
                let base = m.sommets.len() as u32;
                for (x, y, uv) in [(-8.0, -8.0, [0.0, 1.0]), (-8.0, 8.0, [0.0, 0.0]), (8.0, 8.0, [1.0, 0.0]), (8.0, -8.0, [1.0, 1.0])] {
                    m.sommets.push(WVertex { pos: v3(o), normal: [x, y, 0.0], uv, object: 0, alpha: -2.0 });
                }
                m.ajouter_tri(info.indice, false, false, &[base, base + 1, base + 2, base, base + 2, base + 3, base, base + 2, base + 1, base, base + 3, base + 2]);
                let ov = o.as_vec3();
                *lo = lo.min(ov + Vec3::from(taille_min));
                *hi = hi.max(ov + Vec3::from(taille_max));
            }
            None => {
                let ov = o.as_vec3();
                let (blo, bhi) = (ov + Vec3::from(taille_min), ov + Vec3::from(taille_max));
                let (centre, demi) = ((blo + bhi) * 0.5, (bhi - blo) * 0.5);
                let info = ctx.bib.couleur(ctx.r, [c[0], c[1], c[2], 255]);
                let mut idx = Vec::new();
                for (n, u, v) in [(Vec3::X, Vec3::Y, Vec3::Z), (-Vec3::X, Vec3::Z, Vec3::Y), (Vec3::Y, Vec3::Z, Vec3::X), (-Vec3::Y, Vec3::X, Vec3::Z), (Vec3::Z, Vec3::X, Vec3::Y), (-Vec3::Z, Vec3::Y, Vec3::X)] {
                    let b = m.sommets.len() as u32;
                    for (a, bb) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, 1.0), (1.0, -1.0)] {
                        let p = centre + (n + u * a + v * bb) * demi;
                        m.sommets.push(WVertex { pos: p.to_array(), normal: n.to_array(), uv: [0.0, 0.0], object: 0, alpha: 0.0 });
                    }
                    idx.extend([b, b + 1, b + 2, b, b + 2, b + 3]);
                }
                m.ajouter_tri(info, false, false, &idx);
                *lo = lo.min(blo);
                *hi = hi.max(bhi);
                aretes.extend(aretes_boite(blo, bhi));
            }
        }
    }
    pile.pop();
}

pub fn aretes_boite(lo: Vec3, hi: Vec3) -> Vec<[Vec3; 2]> {
    let c = |i: u32| Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z });
    let mut out = Vec::with_capacity(12);
    for i in 0..8u32 {
        for b in [1u32, 2, 4] {
            if i & b == 0 {
                out.push([c(i), c(i | b)]);
            }
        }
    }
    out
}

/// Les arêtes de toutes les formes, en sommets de lignes.
pub fn lignes(formes: &[Forme], filtre: impl Fn(&Forme) -> Option<[u8; 4]>) -> Vec<Sommet> {
    let mut out = Vec::new();
    for f in formes {
        let Some(c) = filtre(f) else { continue };
        for a in f.aretes.iter() {
            out.push(Sommet { pos: a[0].to_array(), couleur: c });
            out.push(Sommet { pos: a[1].to_array(), couleur: c });
        }
    }
    out
}

/// La grille d'un displacement, par le calcul de `hm-geom` (le bloc `dispinfo` lui est passé en texte).
fn deplacement(d: &hm_doc::kv::Bloc, poly: &[DVec3], n: DVec3) -> Option<hm_geom::Displacement> {
    let mut w = hm_doc::kv::Ecrivain::new(hm_doc::kv::Format { crlf: false, latin1: false });
    w.bloc(d, 0);
    let v = hm_vmf::Vmf::parse(w.out).ok()?;
    hm_geom::build_displacement(v.root.children.first()?, poly, n)
}

/// Le solide sous un point d'une vue 2D (axes `ax`, `ay`) : celui dont une arête passe à moins de `tol`, sinon le
/// plus petit dont la boîte contient le point. Rend tous les candidats, du meilleur au moins bon.
pub fn sous_le_point_2d(formes: &[Forme], ax: usize, ay: usize, p: [f32; 2], tol: f32) -> Vec<Designe> {
    let mut cands: Vec<(f32, Designe)> = Vec::new();
    for f in formes {
        let (lo, hi) = (f.min, f.max);
        let dedans = p[0] >= lo[ax] - tol && p[0] <= hi[ax] + tol && p[1] >= lo[ay] - tol && p[1] <= hi[ay] + tol;
        if !dedans {
            continue;
        }
        let mut d_arete = f32::MAX;
        for a in f.aretes.iter() {
            let (x0, y0, x1, y1) = (a[0][ax], a[0][ay], a[1][ax], a[1][ay]);
            let (dx, dy) = (x1 - x0, y1 - y0);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 1e-9 { (((p[0] - x0) * dx + (p[1] - y0) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
            let (qx, qy) = (x0 + t * dx - p[0], y0 + t * dy - p[1]);
            d_arete = d_arete.min((qx * qx + qy * qy).sqrt());
        }
        let aire = (hi[ax] - lo[ax]).max(1.0) * (hi[ay] - lo[ay]).max(1.0);
        // une arête sous le curseur passe devant ; sinon le plus petit objet qui contient le point
        let score = if d_arete <= tol { d_arete } else { tol + aire.sqrt() };
        cands.push((score, f.designe));
    }
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<Designe> = Vec::new();
    for (_, d) in cands {
        if !out.iter().any(|x| x.objet == d.objet) {
            out.push(d);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hm_doc::{Commande, Session};
    use hm_render::{Gpu, Renderer};

    use super::*;

    #[test]
    fn instances_imbriquees_entites_et_variables() {
        let Ok(gpu) = Gpu::new() else { return };
        let renderer = Renderer::new(gpu);
        let mut bib = Bibliotheque::nouvelle(&renderer);
        let vfs = Vfs::new();

        // instance enfant : un bloc de matériau $mat et un prop_static de modèle $mdl (skin par défaut dans func_instance_parms)
        let mut s_enfant = Session::nouvelle();
        s_enfant.executer(Commande::CreerBloc { min: [0.0; 3], max: [32.0; 3], materiau: "$mat".into(), classe: None }).unwrap();
        s_enfant
            .executer(Commande::CreerEntite {
                classe: "func_instance_parms".into(),
                origine: [0.0; 3],
                cles: vec![("parm1".into(), "$skin integer 3".into())],
            })
            .unwrap();
        s_enfant
            .executer(Commande::CreerEntite {
                classe: "prop_static".into(),
                origine: [16.0, 16.0, 32.0],
                cles: vec![("model".into(), "$mdl".into()), ("skin".into(), "$skin".into())],
            })
            .unwrap();
        // instance intermédiaire : instancie l'enfant en (100, 0, 0) et propage $mat_ext -> $mat, plus un cycle vers elle-même
        let mut s_milieu = Session::nouvelle();
        s_milieu
            .executer(Commande::CreerEntite {
                classe: "func_instance".into(),
                origine: [100.0, 0.0, 0.0],
                cles: vec![
                    ("file".into(), "enfant.vmf".into()),
                    ("replace01".into(), "$mat $mat_ext".into()),
                    ("replace02".into(), "$mdl models/props/test.mdl".into()),
                ],
            })
            .unwrap();
        // cycle intentionnel : ne doit pas boucler
        s_milieu.executer(Commande::CreerEntite { classe: "func_instance".into(), origine: [0.0; 3], cles: vec![("file".into(), "milieu.vmf".into())] }).unwrap();

        // carte racine : instancie milieu.vmf en (50, 0, 0) avec $mat_ext = dev/dev_measuregeneric01
        let mut s_racine = Session::nouvelle();
        s_racine
            .executer(Commande::CreerEntite {
                classe: "func_instance".into(),
                origine: [50.0, 0.0, 0.0],
                cles: vec![("file".into(), "milieu.vmf".into()), ("replace01".into(), "$mat_ext dev/dev_measuregeneric01".into())],
            })
            .unwrap();

        let doc_enfant = Arc::new(s_enfant.doc().clone());
        let doc_milieu = Arc::new(s_milieu.doc().clone());
        let instance = |_parent: &str, f: &str| match f {
            "milieu.vmf" => Some(("milieu.vmf".to_string(), doc_milieu.clone())),
            "enfant.vmf" => Some(("enfant.vmf".to_string(), doc_enfant.clone())),
            _ => None,
        };
        let geo = construire(
            s_racine.doc(),
            &renderer,
            &mut bib,
            &vfs,
            &|_| ([200, 200, 200], [-8.0; 3], [8.0; 3]),
            &|_| None,
            &|_| None,
            &|_, _, _| true,
            &instance,
            &|_, _| None,
        );
        // le prop_static de l'instance imbriquée est posé en (50 + 100 + 16, 16, 32) avec le modèle résolu et skin = 3
        assert_eq!(geo.poses.len(), 1);
        assert_eq!(geo.poses[0].modele, "models/props/test.mdl");
        assert_eq!(geo.poses[0].skin, 3);
        let p = geo.poses[0].transform.transform_point3(Vec3::ZERO);
        assert!((p - Vec3::new(166.0, 16.0, 32.0)).length() < 1e-3, "position inattendue : {p:?}");
        // le bloc de l'instance imbriquée (de 0..32) se trouve en x = 150..182
        assert!(geo.sommets.iter().any(|v| (v.pos[0] - 150.0).abs() < 1e-3), "sommets du bloc imbriqué manquants");
        assert!(geo.sommets.iter().any(|v| (v.pos[0] - 182.0).abs() < 1e-3), "sommets du bloc imbriqué manquants");
    }

    #[test]
    fn reconstruction_incrementale_egale_a_complete() {
        let Ok(gpu) = Gpu::new() else { return };
        let renderer = Renderer::new(gpu);
        let mut bib = Bibliotheque::nouvelle(&renderer);
        let vfs = Vfs::new();

        let mut s = Session::nouvelle();
        let b1 = s.executer(Commande::CreerBloc { min: [0.0; 3], max: [64.0; 3], materiau: "dev/dev_measuregeneric01".into(), classe: None }).unwrap().crees[0];
        let b2 = s.executer(Commande::CreerBloc { min: [128.0, 0.0, 0.0], max: [192.0, 64.0, 64.0], materiau: "dev/dev_measuregeneric01".into(), classe: Some("func_detail".into()) }).unwrap().crees[0];
        let e1 = s.executer(Commande::CreerEntite { classe: "prop_static".into(), origine: [32.0, 32.0, 64.0], cles: vec![("model".into(), "models/test.mdl".into())] }).unwrap().crees[0];
        s.executer(Commande::PoserDecal { point: [32.0, 32.0, 64.0], materiau: "decals/test".into() }).unwrap();

        let cl = |_: &str| ([200, 200, 200], [-8.0; 3], [8.0; 3]);
        let mdl = |_: &str| None;
        let ico = |_: &str| None;
        let vis = |_: &Designe, _: DVec3, _: DVec3| true;
        let inst = |_: &str, _: &str| None;
        let ar = |_: &str, _: u32| None;

        let (mut cache, _) = CacheScene::construire(s.doc(), &renderer, &mut bib, &vfs, &cl, &mdl, &ico, &vis, &inst, &ar);

        let verifier = |cache: &mut CacheScene, s: &Session, bib: &mut Bibliotheque, label: &str| {
            let inc = cache.mettre_a_jour(s.doc(), s.touches(), &renderer, bib, &vfs, &cl, &mdl, &ico, &vis, &inst, &ar).expect(label);
            let full = construire(s.doc(), &renderer, bib, &vfs, &cl, &mdl, &ico, &vis, &inst, &ar);
            assert_eq!(inc.sommets.len(), full.sommets.len(), "{label} : sommets");
            let tris = |g: &Geometrie| -> usize { g.lots.iter().map(|l| l.indices.len()).sum() };
            assert_eq!(tris(&inc), tris(&full), "{label} : indices");
            assert_eq!(inc.poses.len(), full.poses.len(), "{label} : poses");
            assert_eq!(inc.formes.len(), full.formes.len(), "{label} : formes");
            assert!((inc.min - full.min).length() < 1e-3 && (inc.max - full.max).length() < 1e-3, "{label} : bornes");
        };

        // déplacer un solide du monde (le décal posé dessus doit aussi se recalculer)
        s.executer(Commande::Deplacer { objets: vec![b1], delta: [0.0, 0.0, 16.0], verrou_texture: false }).unwrap();
        verifier(&mut cache, &s, &mut bib, "deplacer solide");
        // déplacer une entité à brosses
        s.executer(Commande::Deplacer { objets: vec![b2], delta: [16.0, 0.0, 0.0], verrou_texture: false }).unwrap();
        verifier(&mut cache, &s, &mut bib, "deplacer func_detail");
        // déplacer une entité ponctuelle
        s.executer(Commande::Deplacer { objets: vec![e1], delta: [0.0, 32.0, 0.0], verrou_texture: false }).unwrap();
        verifier(&mut cache, &s, &mut bib, "deplacer prop");
        // créer puis supprimer un bloc, puis annuler
        let b3 = s.executer(Commande::CreerBloc { min: [-64.0; 3], max: [-16.0; 3], materiau: "dev/dev_measuregeneric01".into(), classe: None }).unwrap().crees[0];
        verifier(&mut cache, &s, &mut bib, "creer bloc");
        s.executer(Commande::Supprimer { objets: vec![b3] }).unwrap();
        verifier(&mut cache, &s, &mut bib, "supprimer bloc");
        s.annuler().unwrap();
        verifier(&mut cache, &s, &mut bib, "annuler");
        s.retablir().unwrap();
        verifier(&mut cache, &s, &mut bib, "retablir");
    }
}

