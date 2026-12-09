//! Fenêtre « Simulation physique » (équivalent de l'outil physique de Hammer++) : fait tomber les props sélectionnés
//! en temps réel avec aperçu en fil de fer dans toutes les vues, puis applique les positions et angles finaux en une
//! seule étape d'historique annulable.
use glam::DVec3;
use hm_edit::physique::{ReglagesPhysique, Simulation};
use hm_render::lignes::Sommet;

use super::Editeur;

#[derive(Default)]
pub struct EtatPhysique {
    pub ouverte: bool,
    pub en_cours: bool,
    pub reglages: ReglagesPhysique,
    pub sim: Option<Simulation>,
}

impl Editeur {
    pub(super) fn ouvrir_physique(&mut self) {
        self.physique.ouverte = true;
        self.physique.en_cours = false;
        self.preparer_physique();
    }

    fn preparer_physique(&mut self) {
        let Ok((_, ents, _)) = hm_doc::resoudre(self.session.doc(), &self.session.selection) else {
            self.physique.sim = None;
            return;
        };
        let ents: Vec<u64> = ents.into_iter().filter(|e| self.session.doc().entite(*e).map_or(false, |x| x.ponctuelle())).collect();
        // précharge les bornes locales des modèles de la zone pour `Simulation::nouvelle`
        let mut table_bornes: std::collections::HashMap<u64, (DVec3, DVec3)> = std::collections::HashMap::new();
        let ids_tous: Vec<(u64, Option<String>, String)> = self
            .session
            .doc()
            .entites()
            .filter(|e| e.ponctuelle())
            .map(|e| (e.id, e.get("model").filter(|m| m.to_ascii_lowercase().ends_with(".mdl")).map(String::from), e.classe().to_string()))
            .collect();
        for (id, mdl, classe) in ids_tous {
            let b = match mdl {
                Some(m) => self.info_modele(&m).map_or((DVec3::splat(-16.0), DVec3::splat(16.0)), |i| (glam::Vec3::from(i.bornes.0).as_dvec3(), glam::Vec3::from(i.bornes.1).as_dvec3())),
                None => self.fgd.classe(&classe).map_or((DVec3::splat(-8.0), DVec3::splat(8.0)), |c| {
                    let (lo, hi) = c.taille();
                    (glam::Vec3::from(lo).as_dvec3(), glam::Vec3::from(hi).as_dvec3())
                }),
            };
            table_bornes.insert(id, b);
        }
        let bornes = |id: u64| table_bornes.get(&id).copied().unwrap_or((DVec3::splat(-16.0), DVec3::splat(16.0)));
        match Simulation::nouvelle(self.session.doc(), &self.vfs, &ents, &bornes, self.physique.reglages) {
            Ok(s) => self.physique.sim = Some(s),
            Err(e) => {
                self.physique.sim = None;
                self.statut = e;
            }
        }
    }

    pub(super) fn fenetre_physique(&mut self, ctx: &egui::Context) {
        if !self.physique.ouverte {
            return;
        }
        if self.physique.en_cours {
            let dt = ctx.input(|i| i.stable_dt).clamp(0.004, 0.033) as f64;
            if let Some(sim) = &mut self.physique.sim {
                sim.reglages = self.physique.reglages;
                sim.avancer(dt);
                if sim.tout_au_repos() {
                    self.physique.en_cours = false;
                } else {
                    ctx.request_repaint();
                }
            }
        }
        let mut ouverte = self.physique.ouverte;
        let (mut preparer, mut avancer_2s, mut appliquer, mut raz) = (false, false, false, false);
        egui::Window::new(crate::langue::t("Simulation physique"))
            .open(&mut ouverte)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let n = self.physique.sim.as_ref().map_or(0, |s| s.corps.len());
                let t = self.physique.sim.as_ref().map_or(0.0, |s| s.temps);
                let actifs = self.physique.sim.as_ref().map_or(0, |s| s.corps.iter().filter(|c| !c.au_repos).count());
                ui.label(tr!("{n} prop(s) · {t:.2} s ({actifs} en mouvement)", "{n} prop(s) · {t:.2} s ({actifs} moving)"));
                egui::Grid::new("physique_reglages").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                    ui.label(crate::langue::t("Gravité (u/s²)"));
                    ui.add(egui::DragValue::new(&mut self.physique.reglages.gravite).range(0.0..=2400.0).speed(10.0));
                    ui.end_row();
                    ui.label(crate::langue::t("Rebond"));
                    ui.add(egui::DragValue::new(&mut self.physique.reglages.rebond).range(0.0..=0.8).speed(0.02));
                    ui.end_row();
                    ui.label(crate::langue::t("Frottement"));
                    ui.add(egui::DragValue::new(&mut self.physique.reglages.frottement).range(0.0..=1.5).speed(0.05));
                    ui.end_row();
                });
                ui.checkbox(&mut self.physique.reglages.pousser_hasard, crate::langue::t("Impulsion initiale au hasard (débris)"));
                ui.separator();
                ui.horizontal(|ui| {
                    let lib = if self.physique.en_cours { crate::langue::t("Pause") } else { crate::langue::t("Démarrer") };
                    if ui.add_enabled(n > 0, egui::Button::new(lib)).clicked() {
                        self.physique.en_cours = !self.physique.en_cours;
                    }
                    if ui.add_enabled(n > 0, egui::Button::new(crate::langue::t("Simuler 2 s"))).clicked() {
                        avancer_2s = true;
                    }
                    if ui.add_enabled(n > 0, egui::Button::new(crate::langue::t("Réinitialiser"))).clicked() {
                        raz = true;
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button(crate::langue::t("Prendre la sélection")).clicked() {
                        preparer = true;
                    }
                    if ui.add_enabled(n > 0 && t > 0.0, egui::Button::new(crate::langue::t("Appliquer"))).clicked() {
                        appliquer = true;
                    }
                });
            });
        self.physique.ouverte = ouverte;
        if !ouverte {
            self.physique.en_cours = false;
            self.physique.sim = None;
            return;
        }
        if preparer {
            self.physique.en_cours = false;
            self.preparer_physique();
        }
        if raz {
            self.physique.en_cours = false;
            if let Some(sim) = &mut self.physique.sim {
                sim.reinitialiser();
            }
        }
        if avancer_2s {
            self.physique.en_cours = false;
            if let Some(sim) = &mut self.physique.sim {
                sim.reglages = self.physique.reglages;
                for _ in 0..120 {
                    sim.avancer(1.0 / 60.0);
                    if sim.tout_au_repos() {
                        break;
                    }
                }
            }
        }
        if appliquer {
            self.physique.en_cours = false;
            if let Some(cmd) = self.physique.sim.as_ref().and_then(Simulation::commande) {
                self.executer(cmd);
                self.physique.sim = None;
                self.physique.ouverte = false;
            }
        }
    }

    /// Aperçu en fil de fer cyan des corps en cours de simulation physique (3D et 2D).
    pub(super) fn apercu_physique(&self) -> Vec<Sommet> {
        let Some(sim) = self.physique.sim.as_ref().filter(|_| self.physique.ouverte) else { return Vec::new() };
        let cyan = [60, 235, 255, 255];
        sim.aretes_apercu()
            .into_iter()
            .flat_map(|[a, b]| [Sommet { pos: a.as_vec3().to_array(), couleur: cyan }, Sommet { pos: b.as_vec3().to_array(), couleur: cyan }])
            .collect()
    }
}
