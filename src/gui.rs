//! `dashcam gui`: a read-only desktop GUI over the local timeline (eframe/egui).
//!
//! Sessions on the left, the selected session's events on the right with
//! expandable payloads, and a costs window with per-model token/cost totals.
//! It opens the same store the CLI does and never writes.

use std::path::PathBuf;

use eframe::egui;

use dashcam::event::Event;
use dashcam::store::Store;
use dashcam::usage::PriceRow;

use crate::tui::{aggregate, kind_label, truncate, CostRow};

struct App {
    store: Store,
    db_label: String,
    prices: Vec<PriceRow>,
    sessions: Vec<(i64, String, Option<String>, i64)>,
    sel: usize,
    events: Vec<Event>,
    show_costs: bool,
    costs: Vec<CostRow>,
}

impl App {
    fn reload(&mut self) {
        self.sessions = self.store.sessions().unwrap_or_default();
        if self.sel >= self.sessions.len() {
            self.sel = self.sessions.len().saturating_sub(1);
        }
        self.load_events();
        self.recalc_costs();
    }

    fn load_events(&mut self) {
        self.events = match self.sessions.get(self.sel) {
            Some((id, _, _, _)) => self.store.events(*id).unwrap_or_default(),
            None => Vec::new(),
        };
    }

    fn recalc_costs(&mut self) {
        let mut all: Vec<Event> = Vec::new();
        for (id, _, _, _) in &self.sessions {
            if let Ok(ev) = self.store.events(*id) {
                all.extend(ev);
            }
        }
        self.costs = aggregate(&all, &self.prices);
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(format!("dashcam gui v{}", env!("CARGO_PKG_VERSION")));
                ui.label(format!(
                    "{} | {} sessions",
                    self.db_label,
                    self.sessions.len()
                ));
                if ui.button("Refresh").clicked() {
                    self.reload();
                }
                ui.toggle_value(&mut self.show_costs, "Costs");
            });
        });

        egui::SidePanel::left("sessions").default_width(360.0).show(ctx, |ui| {
            ui.heading("sessions");
            let mut pick: Option<usize> = None;
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for (i, (id, started, note, hops)) in self.sessions.iter().enumerate() {
                    let label = format!(
                        "{}  {}  {}  {} hops",
                        id,
                        truncate(started, 19),
                        note.as_deref().map(|n| truncate(n, 24)).unwrap_or_else(|| "-".to_string()),
                        hops
                    );
                    if ui.selectable_label(i == self.sel, label).clicked() {
                        pick = Some(i);
                    }
                }
            });
            if let Some(i) = pick {
                if self.sel != i {
                    self.sel = i;
                    self.load_events();
                }
            }
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let title = self
                .sessions
                .get(self.sel)
                .map(|(id, _, _, _)| format!("events - session {}", id))
                .unwrap_or_else(|| "events".to_string());
            ui.heading(title);
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for ev in &self.events {
                    ui.horizontal(|ui| {
                        ui.monospace(format!("{:>5}  ", ev.seq));
                        ui.monospace(format!("{:<6}", kind_label(ev.kind)));
                        ui.label(truncate(&ev.summary, 110));
                    });
                    if !ev.payload.is_empty() && ev.payload != "{}" {
                        ui.collapsing("payload", |ui| {
                            ui.monospace(&ev.payload);
                        });
                    }
                    ui.separator();
                }
            });
        });

        if self.show_costs {
            egui::Window::new("costs").show(ctx, |ui| {
                if self.prices.is_empty() {
                    ui.label("dollars need --prices or DASHCAM_PRICES");
                    ui.separator();
                }
                egui::Grid::new("costs_grid").striped(true).show(ui, |ui| {
                    ui.strong("model");
                    ui.strong("turns");
                    ui.strong("prompt");
                    ui.strong("completion");
                    ui.strong("cost");
                    ui.end_row();
                    for r in &self.costs {
                        ui.label(truncate(&r.model, 28));
                        ui.label(r.turns.to_string());
                        ui.label(r.prompt.to_string());
                        ui.label(r.completion.to_string());
                        ui.label(format!("${:.4}", r.cost));
                        ui.end_row();
                    }
                });
            });
        }
    }
}

pub fn run(db_path: PathBuf, prices: Vec<PriceRow>) -> Result<(), String> {
    let mut key_path = db_path.clone();
    key_path.set_file_name("key");
    let hex = dashcam::key::load_or_create(&key_path).map_err(|e| e.to_string())?;
    let store = Store::open(&db_path, Some(&hex)).map_err(|e| e.to_string())?;
    let mut app = App {
        store,
        db_label: db_path.display().to_string(),
        prices,
        sessions: Vec::new(),
        sel: 0,
        events: Vec::new(),
        show_costs: false,
        costs: Vec::new(),
    };
    app.reload();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1100.0, 700.0]),
        ..Default::default()
    };
    eframe::run_native("dashcam", opts, Box::new(move |_cc| Ok(Box::new(app))))
        .map_err(|e| e.to_string())
}
