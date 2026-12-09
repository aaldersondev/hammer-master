//! Simulation physique de props (équivalent de l'outil physique de Hammer++) : fait tomber et s'empiler des entités
//! ponctuelles (props) sous gravité contre les brosses du monde, les displacements et les autres props, en employant
//! les convexes `.phy` (`hm_assets::collision`) quand ils existent, sinon la boîte du `.mdl`. Le résultat s'applique
//! en une seule commande `Commande::Lot` annulable.
use glam::{DMat3, DQuat, DVec3};
use hm_assets::Vfs;
use hm_doc::disp::Disp;
use hm_doc::{Commande, Document, Proprio};

/// Paramètres de la simulation.
#[derive(Clone, Copy, Debug)]
pub struct ReglagesPhysique {
    /// Gravité Source en unités/s² (600 par défaut = `sv_gravity`).
    pub gravite: f64,
    /// Rebond (0 à 0,8).
    pub rebond: f64,
    /// Frottement de Coulomb (0 à 1,5).
    pub frottement: f64,
    /// Légère impulsion initiale au hasard (pratique pour éparpiller un tas de débris).
    pub pousser_hasard: bool,
}

impl Default for ReglagesPhysique {
    fn default() -> Self {
        ReglagesPhysique { gravite: 600.0, rebond: 0.15, frottement: 0.65, pousser_hasard: false }
    }
}

/// Matrice Source `Rz(yaw) · Ry(pitch) · Rx(roll)` depuis `(pitch, yaw, roll)` en degrés.
pub fn angles_vers_mat(a: DVec3) -> DMat3 {
    DMat3::from_rotation_z(a.y.to_radians()) * DMat3::from_rotation_y(a.x.to_radians()) * DMat3::from_rotation_x(a.z.to_radians())
}

/// Angles Source `(pitch, yaw, roll)` en degrés depuis une matrice de rotation orthogonale.
pub fn mat_vers_angles(m: DMat3) -> DVec3 {
    let f = m.x_axis;
    let pitch = (-f.z).clamp(-1.0, 1.0).asin().to_degrees();
    let cp = (f.x * f.x + f.y * f.y).sqrt();
    let (yaw, roll) = if cp > 1e-5 {
        (f.y.atan2(f.x).to_degrees(), m.y_axis.z.atan2(m.z_axis.z).to_degrees())
    } else {
        ((-m.y_axis.x).atan2(m.y_axis.y).to_degrees(), 0.0)
    };
    let arr = |v: f64| {
        let r = (v * 100.0).round() / 100.0;
        if r == 0.0 { 0.0 } else { r }
    };
    DVec3::new(arr(pitch), arr(yaw), arr(roll))
}

#[derive(Clone, Debug)]
pub struct Corps {
    pub entite: u64,
    pub origine_depart: DVec3,
    pub angles_depart: DVec3,
    /// Centre de masse dans le monde.
    pub pos: DVec3,
    /// Décalage du centre de masse dans le repère local du modèle (origine = `pos - rot * decalage_com`).
    pub decalage_com: DVec3,
    pub rot: DQuat,
    pub vel: DVec3,
    pub omega: DVec3,
    /// Points de contact dans le repère local centré sur le centre de masse.
    pub points: Vec<DVec3>,
    /// Demi-dimensions de la boîte locale autour du centre de masse.
    pub demi: DVec3,
    pub rayon: f64,
    pub inv_masse: f64,
    pub inv_inertie_loc: DVec3,
    pub temps_calme: f64,
    pub au_repos: bool,
}

impl Corps {
    /// Origine de l'entité dans le monde.
    pub fn origine(&self) -> DVec3 {
        self.pos - self.rot * self.decalage_com
    }

    /// Angles Source `(pitch, yaw, roll)` en degrés.
    pub fn angles(&self) -> DVec3 {
        mat_vers_angles(DMat3::from_quat(self.rot))
    }

    fn inv_inertie_monde(&self) -> DMat3 {
        let r = DMat3::from_quat(self.rot);
        r * DMat3::from_diagonal(self.inv_inertie_loc) * r.transpose()
    }
}

struct BrosseStatique {
    lo: DVec3,
    hi: DVec3,
    /// Plans `(normale_sortante, d)` tels que `n · x <= d` à l'intérieur.
    plans: Vec<(DVec3, f64)>,
}

struct DispStatique {
    lo: DVec3,
    hi: DVec3,
    tris: Vec<([DVec3; 3], DVec3)>,
}

struct ObbStatique {
    pos: DVec3,
    rot: DQuat,
    demi: DVec3,
    rayon: f64,
}

struct Contact {
    a: usize,
    b: Option<usize>,
    point: DVec3,
    normale: DVec3,
    penetration: f64,
}

pub struct Simulation {
    pub reglages: ReglagesPhysique,
    pub corps: Vec<Corps>,
    brosses: Vec<BrosseStatique>,
    disps: Vec<DispStatique>,
    obbs: Vec<ObbStatique>,
    pub temps: f64,
}

fn classe_non_solide(c: &str) -> bool {
    let c = c.to_ascii_lowercase();
    c.starts_with("trigger_") || matches!(c.as_str(), "func_illusionary" | "func_areaportal" | "func_areaportalwindow" | "func_viscluster" | "func_occluder" | "func_nav_blocker" | "func_nav_avoid" | "func_precipitation")
}

/// Construit les points de contact locaux (relatifs au centre de masse) d'un modèle depuis son `.phy` si lisible,
/// sinon les 8 coins et 6 centres de face de sa boîte.
fn points_contact(vfs: &Vfs, modele: Option<&str>, lo: DVec3, hi: DVec3, centre: DVec3) -> Vec<DVec3> {
    let mut pts: Vec<DVec3> = Vec::new();
    if let Some(m) = modele {
        if let Some(hulls) = hm_assets::collision::load_collision(vfs, m) {
            for h in hulls {
                for p in h.points {
                    let v = DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64) - centre;
                    if !pts.iter().any(|q| (*q - v).length_squared() < 4.0) {
                        pts.push(v);
                        if pts.len() >= 48 {
                            break;
                        }
                    }
                }
                if pts.len() >= 48 {
                    break;
                }
            }
        }
    }
    if pts.len() < 8 {
        pts.clear();
        let d = ((hi - lo) * 0.5).max(DVec3::splat(2.0));
        for sx in [-1.0, 1.0] {
            for sy in [-1.0, 1.0] {
                for sz in [-1.0, 1.0] {
                    pts.push(DVec3::new(sx * d.x, sy * d.y, sz * d.z));
                }
            }
        }
        for axe in 0..3 {
            for s in [-1.0, 1.0] {
                let mut p = DVec3::ZERO;
                p[axe] = s * d[axe];
                pts.push(p);
            }
        }
    }
    pts
}

impl Simulation {
    /// Prépare une simulation pour les entités ponctuelles `entites`. `bornes_entite` donne la boîte locale `(min, max)`
    /// d'une entité (issue de son `.mdl` ou du FGD).
    pub fn nouvelle(doc: &Document, vfs: &Vfs, entites: &[u64], bornes_entite: &dyn Fn(u64) -> (DVec3, DVec3), reglages: ReglagesPhysique) -> Result<Simulation, String> {
        let mut corps = Vec::new();
        let (mut zone_lo, mut zone_hi) = (DVec3::splat(f64::MAX), DVec3::splat(f64::MIN));
        for (idx, &id) in entites.iter().enumerate() {
            let Some(e) = doc.entite(id) else { continue };
            if !e.ponctuelle() {
                continue;
            }
            let Some(o) = e.origine() else { continue };
            let ang = e.angles();
            let rot = DQuat::from_mat3(&angles_vers_mat(ang)).normalize();
            let (lo, hi) = bornes_entite(id);
            let centre = (lo + hi) * 0.5;
            let demi = ((hi - lo) * 0.5).max(DVec3::splat(2.0));
            let pos = o + rot * centre;
            let modele = e.get("model").filter(|m| m.to_ascii_lowercase().ends_with(".mdl"));
            let points = points_contact(vfs, modele, lo, hi, centre);
            let rayon = points.iter().map(|p| p.length()).fold(demi.length(), f64::max);
            // masse proportionnelle au volume (bornée pour la stabilité)
            let vol = (demi.x * 2.0 * demi.y * 2.0 * demi.z * 2.0).max(64.0);
            let masse = (vol / 1000.0).clamp(1.0, 200.0);
            let inv_masse = 1.0 / masse;
            let (hx, hy, hz) = (demi.x * 2.0, demi.y * 2.0, demi.z * 2.0);
            let inv_inertie_loc = DVec3::new(12.0 / (masse * (hy * hy + hz * hz)), 12.0 / (masse * (hx * hx + hz * hz)), 12.0 / (masse * (hx * hx + hy * hy)));
            let (vel, omega) = if reglages.pousser_hasard {
                // bruit déterministe léger par index d'entité
                let k = (idx as u64).wrapping_mul(6364136223846793005).wrapping_add(id);
                let f = |s: u32| (((k >> s) & 0xff) as f64 / 255.0 - 0.5) * 2.0;
                (DVec3::new(f(0) * 60.0, f(8) * 60.0, f(16).abs() * 30.0), DVec3::new(f(24) * 3.0, f(32) * 3.0, f(40) * 3.0))
            } else {
                (DVec3::ZERO, DVec3::ZERO)
            };
            zone_lo = zone_lo.min(pos - DVec3::splat(rayon));
            zone_hi = zone_hi.max(pos + DVec3::splat(rayon));
            corps.push(Corps {
                entite: id,
                origine_depart: o,
                angles_depart: ang,
                pos,
                decalage_com: centre,
                rot,
                vel,
                omega,
                points,
                demi,
                rayon,
                inv_masse,
                inv_inertie_loc,
                temps_calme: 0.0,
                au_repos: false,
            });
        }
        if corps.is_empty() {
            return Err(hm_langue::t("aucune entité ponctuelle sélectionnée").into());
        }
        // ne garde que la géométrie statique dans un voisinage généreux (très rapide même sur une grosse map)
        let z_lo = zone_lo - DVec3::new(1024.0, 1024.0, 4096.0);
        let z_hi = zone_hi + DVec3::new(1024.0, 1024.0, 1024.0);
        let touche_zone = |a: DVec3, b: DVec3| a.x <= z_hi.x && b.x >= z_lo.x && a.y <= z_hi.y && b.y >= z_lo.y && a.z <= z_hi.z && b.z >= z_lo.z;

        let mut brosses = Vec::new();
        let mut disps = Vec::new();
        for (proprio, s) in doc.tous_les_solides() {
            if s.cache {
                continue;
            }
            if let Proprio::Entite(eid) = proprio {
                if doc.entite(eid).map_or(false, |e| classe_non_solide(e.classe())) {
                    continue;
                }
            }
            let polys = s.polygones();
            let mut pts = polys.iter().flatten();
            let Some(p0) = pts.next().copied() else { continue };
            let (lo, hi) = pts.fold((p0, p0), |(a, b), p| (a.min(*p), b.max(*p)));
            let a_disp = s.faces.iter().any(|f| f.disp.is_some());
            if a_disp {
                for (f, poly) in s.faces.iter().zip(&polys) {
                    let Some(d) = f.disp.as_ref().and_then(Disp::lire) else { continue };
                    let Some((_, m)) = d.points(poly, f.normale()) else { continue };
                    let (dlo, dhi) = m.iter().fold((DVec3::splat(f64::MAX), DVec3::splat(f64::MIN)), |(a, b), p| (a.min(*p), b.max(*p)));
                    if !touche_zone(dlo, dhi) {
                        continue;
                    }
                    let k = d.cote();
                    let mut tris = Vec::with_capacity((k - 1) * (k - 1) * 2);
                    for i in 0..k - 1 {
                        for j in 0..k - 1 {
                            let (a, b, c, e) = (m[i * k + j], m[(i + 1) * k + j], m[(i + 1) * k + j + 1], m[i * k + j + 1]);
                            for tri in [[a, b, c], [a, c, e]] {
                                let n = (tri[2] - tri[0]).cross(tri[1] - tri[0]).normalize_or_zero();
                                if n != DVec3::ZERO {
                                    tris.push((tri, n));
                                }
                            }
                        }
                    }
                    disps.push(DispStatique { lo: dlo, hi: dhi, tris });
                }
                continue;
            }
            if !touche_zone(lo, hi) {
                continue;
            }
            let plans: Vec<(DVec3, f64)> = s
                .faces
                .iter()
                .filter_map(|f| {
                    let n = f.normale();
                    (n.length_squared() > 0.5).then(|| (n, n.dot(f.plan[1])))
                })
                .collect();
            if plans.len() >= 4 {
                brosses.push(BrosseStatique { lo, hi, plans });
            }
        }

        // autres props visibles dans la zone : obstacles statiques (tables, caisses…)
        let mut obbs = Vec::new();
        for e in doc.entites() {
            if !e.ponctuelle() || e.cache || entites.contains(&e.id) {
                continue;
            }
            if !e.get("model").map_or(false, |m| m.to_ascii_lowercase().ends_with(".mdl")) {
                continue;
            }
            let Some(o) = e.origine() else { continue };
            let (lo, hi) = bornes_entite(e.id);
            let centre = (lo + hi) * 0.5;
            let demi = ((hi - lo) * 0.5).max(DVec3::splat(2.0));
            let rot = DQuat::from_mat3(&angles_vers_mat(e.angles())).normalize();
            let pos = o + rot * centre;
            let rayon = demi.length();
            if touche_zone(pos - DVec3::splat(rayon), pos + DVec3::splat(rayon)) {
                obbs.push(ObbStatique { pos, rot, demi, rayon });
            }
        }

        Ok(Simulation { reglages, corps, brosses, disps, obbs, temps: 0.0 })
    }

    pub fn tout_au_repos(&self) -> bool {
        self.corps.iter().all(|c| c.au_repos)
    }

    pub fn reinitialiser(&mut self) {
        for c in &mut self.corps {
            c.rot = DQuat::from_mat3(&angles_vers_mat(c.angles_depart)).normalize();
            c.pos = c.origine_depart + c.rot * c.decalage_com;
            c.vel = DVec3::ZERO;
            c.omega = DVec3::ZERO;
            c.temps_calme = 0.0;
            c.au_repos = false;
        }
        self.temps = 0.0;
    }

    /// Fait avancer la simulation de `dt` secondes (découpé en 4 sous-pas pour la stabilité).
    pub fn avancer(&mut self, dt: f64) {
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 || self.tout_au_repos() {
            return;
        }
        let sous_pas = 4;
        let h = dt / sous_pas as f64;
        for _ in 0..sous_pas {
            self.pas(h);
        }
        self.temps += dt;
    }

    fn pas(&mut self, h: f64) {
        // 1. intégration des vitesses et positions
        for c in &mut self.corps {
            if c.au_repos {
                continue;
            }
            c.vel.z -= self.reglages.gravite * h;
            c.vel *= 1.0 - 0.15 * h;
            c.omega *= 1.0 - 0.4 * h;
            c.pos += c.vel * h;
            let dq = DQuat::from_xyzw(c.omega.x, c.omega.y, c.omega.z, 0.0) * c.rot;
            c.rot = (c.rot + dq * (0.5 * h)).normalize();
        }

        // 2. détection des contacts
        let mut contacts: Vec<Contact> = Vec::new();
        let n_corps = self.corps.len();
        for i in 0..n_corps {
            let c = &self.corps[i];
            if c.au_repos {
                continue;
            }
            let clo = c.pos - DVec3::splat(c.rayon + 2.0);
            let chi = c.pos + DVec3::splat(c.rayon + 2.0);
            // brosses statiques
            for b in &self.brosses {
                if clo.x > b.hi.x || chi.x < b.lo.x || clo.y > b.hi.y || chi.y < b.lo.y || clo.z > b.hi.z || chi.z < b.lo.z {
                    continue;
                }
                for &ploc in &c.points {
                    let pw = c.pos + c.rot * ploc;
                    let mut pire = f64::MIN;
                    let mut n_pire = DVec3::Z;
                    let mut dedans = true;
                    for &(n, d) in &b.plans {
                        let s = n.dot(pw) - d;
                        if s >= 0.0 {
                            dedans = false;
                            break;
                        }
                        if s > pire {
                            pire = s;
                            n_pire = n;
                        }
                    }
                    if dedans {
                        contacts.push(Contact { a: i, b: None, point: pw, normale: n_pire, penetration: -pire });
                    }
                }
            }
            // displacements statiques
            for d in &self.disps {
                if clo.x > d.hi.x || chi.x < d.lo.x || clo.y > d.hi.y || chi.y < d.lo.y || clo.z > d.hi.z || chi.z < d.lo.z {
                    continue;
                }
                for &ploc in &c.points {
                    let pw = c.pos + c.rot * ploc;
                    for &(tri, n) in &d.tris {
                        let dist = n.dot(pw - tri[0]);
                        if dist < -16.0 || dist >= 0.0 {
                            continue;
                        }
                        let proj = pw - n * dist;
                        if point_dans_triangle(proj, tri[0], tri[1], tri[2]) {
                            contacts.push(Contact { a: i, b: None, point: pw, normale: n, penetration: -dist });
                        }
                    }
                }
            }
            // props statiques (OBB)
            for ob in &self.obbs {
                if (c.pos - ob.pos).length_squared() > (c.rayon + ob.rayon + 2.0).powi(2) {
                    continue;
                }
                for (pt, n, pen) in contacts_obb(c.pos, c.rot, c.demi, ob.pos, ob.rot, ob.demi) {
                    contacts.push(Contact { a: i, b: None, point: pt, normale: n, penetration: pen });
                }
            }
        }
        // contacts entre corps dynamiques (empilement de props par SAT OBB-OBB)
        for i in 0..n_corps {
            for j in (i + 1)..n_corps {
                let (ca, cb) = (&self.corps[i], &self.corps[j]);
                if ca.au_repos && cb.au_repos {
                    continue;
                }
                if (ca.pos - cb.pos).length_squared() > (ca.rayon + cb.rayon + 2.0).powi(2) {
                    continue;
                }
                for (pt, n, pen) in contacts_obb(ca.pos, ca.rot, ca.demi, cb.pos, cb.rot, cb.demi) {
                    contacts.push(Contact { a: i, b: Some(j), point: pt, normale: n, penetration: pen });
                }
            }
        }

        // 3. résolution par impulsions séquentielles (4 itérations)
        let mu = self.reglages.frottement.clamp(0.0, 2.0);
        let e_base = self.reglages.rebond.clamp(0.0, 0.8);
        for _ in 0..4 {
            for ct in &contacts {
                let n = ct.normale;
                let ia = ct.a;
                let (ra, inv_ma, inv_ia, va, wa) = {
                    let a = &self.corps[ia];
                    (ct.point - a.pos, a.inv_masse, a.inv_inertie_monde(), a.vel, a.omega)
                };
                let (rb, inv_mb, inv_ib, vb, wb) = match ct.b {
                    Some(ib) => {
                        let b = &self.corps[ib];
                        (ct.point - b.pos, b.inv_masse, b.inv_inertie_monde(), b.vel, b.omega)
                    }
                    None => (DVec3::ZERO, 0.0, DMat3::ZERO, DVec3::ZERO, DVec3::ZERO),
                };
                let v_rel = (va + wa.cross(ra)) - (vb + wb.cross(rb));
                let vn = v_rel.dot(n);
                let bias = 0.25 * (ct.penetration - 0.05).max(0.0) / h;
                let e = if vn < -40.0 { e_base } else { 0.0 };
                let rna = ra.cross(n);
                let rnb = rb.cross(n);
                let denom = inv_ma + inv_mb + (inv_ia * rna).cross(ra).dot(n) + (inv_ib * rnb).cross(rb).dot(n);
                if denom <= 1e-12 {
                    continue;
                }
                let jn = (-(1.0 + e) * vn + bias).max(0.0) / denom;
                let imp_n = n * jn;
                // frottement tangentiel
                let vt = v_rel - n * vn;
                let vt_len = vt.length();
                let imp_t = if vt_len > 1e-6 && mu > 0.0 {
                    let t = vt / vt_len;
                    let rta = ra.cross(t);
                    let rtb = rb.cross(t);
                    let dt_denom = inv_ma + inv_mb + (inv_ia * rta).cross(ra).dot(t) + (inv_ib * rtb).cross(rb).dot(t);
                    if dt_denom > 1e-12 {
                        let jt = (-vt_len / dt_denom).clamp(-mu * jn, mu * jn);
                        t * jt
                    } else {
                        DVec3::ZERO
                    }
                } else {
                    DVec3::ZERO
                };
                let imp = imp_n + imp_t;
                {
                    let a = &mut self.corps[ia];
                    a.vel += imp * inv_ma;
                    a.omega += inv_ia * ra.cross(imp);
                    if ct.penetration > 0.1 {
                        let corr = n * ((ct.penetration - 0.05) * 0.2 * (inv_ma / (inv_ma + inv_mb)));
                        a.pos += corr;
                    }
                }
                if let Some(ib) = ct.b {
                    let b = &mut self.corps[ib];
                    b.vel -= imp * inv_mb;
                    b.omega -= inv_ib * rb.cross(imp);
                    if ct.penetration > 0.1 {
                        let corr = n * ((ct.penetration - 0.05) * 0.2 * (inv_mb / (inv_ma + inv_mb)));
                        b.pos -= corr;
                    }
                    if imp.length() > 1.0 {
                        b.au_repos = false;
                        b.temps_calme = 0.0;
                    }
                }
            }
        }

        // 4. mise en sommeil des corps immobiles
        for c in &mut self.corps {
            if c.au_repos {
                continue;
            }
            if c.vel.length() < 2.0 && c.omega.length() < 0.08 {
                c.temps_calme += h;
                if c.temps_calme >= 0.35 {
                    c.vel = DVec3::ZERO;
                    c.omega = DVec3::ZERO;
                    c.au_repos = true;
                }
            } else {
                c.temps_calme = 0.0;
            }
        }
    }

    /// Arêtes monde des boîtes orientées de tous les corps (pour l'aperçu en direct dans les vues 3D et 2D).
    pub fn aretes_apercu(&self) -> Vec<[DVec3; 2]> {
        let mut out = Vec::with_capacity(self.corps.len() * 12);
        for c in &self.corps {
            let d = c.demi;
            let coin = |k: u32| {
                let l = DVec3::new(if k & 1 == 0 { -d.x } else { d.x }, if k & 2 == 0 { -d.y } else { d.y }, if k & 4 == 0 { -d.z } else { d.z });
                c.pos + c.rot * l
            };
            for i in 0..8u32 {
                for b in [1u32, 2, 4] {
                    if i & b == 0 {
                        out.push([coin(i), coin(i | b)]);
                    }
                }
            }
        }
        out
    }

    /// Commande unique (annulable) qui écrit les positions et angles simulés dans le document.
    pub fn commande(&self) -> Option<Commande> {
        let mut commandes = Vec::new();
        for c in &self.corps {
            let o = c.origine();
            let a = c.angles();
            if (o - c.origine_depart).length() > 1e-3 || (a - c.angles_depart).length() > 1e-3 {
                commandes.push(Commande::Cles {
                    entite: c.entite,
                    cles: vec![("origin".into(), Some(hm_doc::modele::texte_vec3(o))), ("angles".into(), Some(hm_doc::modele::texte_vec3(a)))],
                });
            }
        }
        if commandes.is_empty() {
            return None;
        }
        Some(Commande::Lot { nom: hm_langue::tr!("simulation physique ({} objet(s))", "physics simulation ({} object(s))", commandes.len()), commandes })
    }
}

/// Contacts entre deux boîtes orientées A et B (normale dirigée de B vers A, pénétration minimale par SAT sur les
/// six axes de face). Retourne jusqu'à 4 points de contact pour stabiliser l'empilement de boîtes identiques.
fn contacts_obb(pa: DVec3, ra: DQuat, da: DVec3, pb: DVec3, rb: DQuat, db: DVec3) -> Vec<(DVec3, DVec3, f64)> {
    let ma = DMat3::from_quat(ra);
    let mb = DMat3::from_quat(rb);
    let axes_a = [ma.x_axis, ma.y_axis, ma.z_axis];
    let axes_b = [mb.x_axis, mb.y_axis, mb.z_axis];
    let d = pa - pb;
    let mut pen_min = f64::MAX;
    let mut normale = DVec3::Z;
    let mut de_a = true;
    for (est_a, axes) in [(true, axes_a), (false, axes_b)] {
        for axe in axes {
            let ra_proj = da.x * axes_a[0].dot(axe).abs() + da.y * axes_a[1].dot(axe).abs() + da.z * axes_a[2].dot(axe).abs();
            let rb_proj = db.x * axes_b[0].dot(axe).abs() + db.y * axes_b[1].dot(axe).abs() + db.z * axes_b[2].dot(axe).abs();
            let dist = d.dot(axe).abs();
            let pen = ra_proj + rb_proj - dist;
            if pen <= 0.0 {
                return Vec::new();
            }
            if pen < pen_min {
                pen_min = pen;
                normale = if d.dot(axe) >= 0.0 { axe } else { -axe };
                de_a = est_a;
            }
        }
    }
    // génère les sommets de la face incidente les plus profonds le long de `normale`
    let (p_inc, m_inc, d_inc, dir_support) = if de_a {
        // normale sort de A vers B : on prend les sommets de B les plus avancés dans +normale
        (pb, mb, db, normale)
    } else {
        // normale sort de B vers A : on prend les sommets de A les plus avancés dans -normale
        (pa, ma, da, -normale)
    };
    let mut coins: Vec<(f64, DVec3)> = Vec::with_capacity(8);
    for sx in [-1.0, 1.0] {
        for sy in [-1.0, 1.0] {
            for sz in [-1.0, 1.0] {
                let w = p_inc + m_inc * DVec3::new(sx * d_inc.x, sy * d_inc.y, sz * d_inc.z);
                coins.push((w.dot(dir_support), w));
            }
        }
    }
    let max_proj = coins.iter().map(|(s, _)| *s).fold(f64::MIN, f64::max);
    let mut out = Vec::new();
    for (s, w) in coins {
        if max_proj - s <= 1.0 {
            out.push((w, normale, pen_min));
        }
    }
    if out.is_empty() {
        out.push(((pa + pb) * 0.5, normale, pen_min));
    }
    out
}

fn point_dans_triangle(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> bool {
    let (v0, v1, v2) = (c - a, b - a, p - a);
    let (d00, d01, d02, d11, d12) = (v0.dot(v0), v0.dot(v1), v0.dot(v2), v1.dot(v1), v1.dot(v2));
    let denom = d00 * d11 - d01 * d01;
    if denom.abs() < 1e-12 {
        return false;
    }
    let u = (d11 * d02 - d01 * d12) / denom;
    let v = (d00 * d12 - d01 * d02) / denom;
    u >= -1e-4 && v >= -1e-4 && u + v <= 1.0 + 1e-4
}

#[cfg(test)]
mod tests {
    use super::*;
    use hm_doc::{Ref, Session};

    #[test]
    fn angles_aller_retour() {
        for a in [DVec3::new(0.0, 0.0, 0.0), DVec3::new(25.0, 130.0, -40.0), DVec3::new(-45.0, -75.0, 90.0), DVec3::new(89.0, 10.0, 20.0)] {
            let m0 = angles_vers_mat(a);
            let m1 = angles_vers_mat(mat_vers_angles(m0));
            let err = (m0.x_axis - m1.x_axis).length() + (m0.y_axis - m1.y_axis).length() + (m0.z_axis - m1.z_axis).length();
            assert!(err < 1e-3, "écart {err} pour {a:?}");
        }
    }

    #[test]
    fn chute_et_empilement_sur_sol() {
        let mut s = Session::nouvelle();
        // sol de z = -16 à z = 0
        s.executer(Commande::CreerBloc { min: [-256.0, -256.0, -16.0], max: [256.0, 256.0, 0.0], materiau: "dev/dev_measuregeneric01".into(), classe: None }).unwrap();
        // deux caisses 32×32×32 (boîte locale -16..16) lâchées l'une au-dessus de l'autre
        let Ref::Entite(e1) = s.executer(Commande::CreerEntite { classe: "prop_physics".into(), origine: [0.0, 0.0, 80.0], cles: vec![] }).unwrap().crees[0] else { panic!() };
        let Ref::Entite(e2) = s.executer(Commande::CreerEntite { classe: "prop_physics".into(), origine: [0.0, 0.0, 140.0], cles: vec![] }).unwrap().crees[0] else { panic!() };
        let vfs = Vfs::new();
        let mut sim = Simulation::nouvelle(s.doc(), &vfs, &[e1, e2], &|_| (DVec3::splat(-16.0), DVec3::splat(16.0)), ReglagesPhysique::default()).unwrap();
        for _ in 0..180 {
            sim.avancer(1.0 / 60.0);
        }
        // la caisse du bas repose sur le sol (centre en z ≈ 16), celle du haut dessus (centre en z ≈ 48)
        let z1 = sim.corps[0].origine().z;
        let z2 = sim.corps[1].origine().z;
        assert!((z1 - 16.0).abs() < 2.0, "caisse 1 z={z1}");
        assert!((z2 - 48.0).abs() < 3.0, "caisse 2 z={z2}");
        // appliqué au document puis annulé à l'octet
        let avant = s.doc().ecrire();
        let cmd = sim.commande().unwrap();
        s.executer(cmd).unwrap();
        assert!((s.doc().entite(e1).unwrap().origine().unwrap().z - z1).abs() < 0.1);
        s.annuler().unwrap();
        assert!(s.doc().ecrire() == avant);
    }
}
