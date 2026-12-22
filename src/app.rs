use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Layout, RichText};
use egui_extras::{Column, TableBuilder};
use egui_plot::{FilledArea, HoverPosition, Legend, Line, Plot, PlotPoints};
use serde::{Deserialize, Serialize};

use crate::export::{ExportItem, ExportOptions, write_workbook};
use crate::model::{
    DayRow, MedianMode, SourceKind, StockData, TimeRange, Unit, date_to_x, fmt_num, fmt_price, price_decimals, today,
    x_to_date,
};
use crate::sources::{self, FetchRequest, SearchHit};

const C_CLOSE: Color32 = Color32::from_rgb(0x4F, 0xB3, 0xFF);
const C_MEDIAN: Color32 = Color32::from_rgb(0xFF, 0x7F, 0x0E);
const C_BAND: Color32 = Color32::from_rgba_premultiplied(0x50, 0x50, 0x50, 0x50);
const C_UP: Color32 = Color32::from_rgb(0x2C, 0xA0, 0x2C);
const C_DOWN: Color32 = Color32::from_rgb(0xD6, 0x27, 0x28);
const C_WARN: Color32 = Color32::from_rgb(0xE0, 0x8A, 0x00);

const PRESETS: [(&str, u32, Unit); 8] = [
    ("1 M", 1, Unit::Monate),
    ("3 M", 3, Unit::Monate),
    ("4 M", 4, Unit::Monate),
    ("6 M", 6, Unit::Monate),
    ("1 J", 1, Unit::Jahre),
    ("2 J", 2, Unit::Jahre),
    ("5 J", 5, Unit::Jahre),
    ("Alles", 1, Unit::Alles),
];

const HEADERS: [&str; 6] = ["Datum", "Open", "Close", "Min", "Max", "Median"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WatchEntry {
    pub symbol: String,
    pub name: String,
    pub exchange: String,
    pub currency: Option<String>,
    pub source: SourceKind,
    pub export: bool,
}

impl WatchEntry {
    fn key(&self) -> String {
        format!("{}|{}", self.source.id(), self.symbol)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub range: TimeRange,
    pub median_mode: MedianMode,
    pub source: SourceKind,
    pub keys: BTreeMap<String, String>,
    pub newest_first: bool,
    pub excel_chart: bool,
    pub one_file: bool,
    pub watchlist: Vec<WatchEntry>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            range: TimeRange::default(),
            median_mode: MedianMode::Intraday,
            source: SourceKind::Yahoo,
            keys: BTreeMap::new(),
            newest_first: false,
            excel_chart: true,
            one_file: true,
            watchlist: vec![WatchEntry {
                symbol: "TUI1.DE".into(),
                name: "TUI AG".into(),
                exchange: "XETRA".into(),
                currency: Some("EUR".into()),
                source: SourceKind::Yahoo,
                export: true,
            }],
        }
    }
}

enum Busy {
    Loading(String),
    Failed(String),
}

enum Job {
    Load { id: String, req: FetchRequest },
}

enum Msg {
    Progress(String, String),
    Loaded(String, Box<Result<StockData, String>>),
    Search(u64, SourceKind, Result<Vec<SearchHit>, String>),
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Single,
    Compare,
}

enum Action {
    Select(String),
    Remove(String),
    Reload(String),
    Add(WatchEntry),
}

pub struct App {
    s: Settings,
    data: HashMap<String, StockData>,
    busy: HashMap<String, Busy>,
    selected: Option<String>,
    view: View,

    search_text: String,
    search_hits: Vec<SearchHit>,
    search_hits_source: SourceKind,
    searching: bool,
    searched_once: bool,
    search_error: Option<String>,
    search_gen: u64,

    job_tx: Sender<Job>,
    msg_tx: Sender<Msg>,
    msg_rx: Receiver<Msg>,
    ctx: egui::Context,

    status: String,
    last_export: Option<PathBuf>,
    show_keys: bool,
    reveal_keys: bool,
    range_dirty: Option<Instant>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let s: Settings = cc
            .storage
            .and_then(|st| eframe::get_value(st, eframe::APP_KEY))
            .unwrap_or_default();

        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (msg_tx, msg_rx) = mpsc::channel::<Msg>();
        {
            let tx = msg_tx.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                for Job::Load { id, req } in job_rx {
                    let _ = tx.send(Msg::Progress(id.clone(), "lädt …".into()));
                    ctx.request_repaint();
                    let (tx2, ctx2, id2) = (tx.clone(), ctx.clone(), id.clone());
                    let progress = move |t: String| {
                        let _ = tx2.send(Msg::Progress(id2.clone(), t));
                        ctx2.request_repaint();
                    };
                    let res = sources::fetch(&req, &progress);
                    let _ = tx.send(Msg::Loaded(id, Box::new(res)));
                    ctx.request_repaint();
                }
            });
        }

        let selected = s.watchlist.first().map(|e| e.key());
        let source = s.source;
        App {
            s,
            data: HashMap::new(),
            busy: HashMap::new(),
            selected,
            view: View::Single,
            search_text: String::new(),
            search_hits: Vec::new(),
            search_hits_source: source,
            searching: false,
            searched_once: false,
            search_error: None,
            search_gen: 0,
            job_tx,
            msg_tx,
            msg_rx,
            ctx: cc.egui_ctx.clone(),
            status: "Bereit.".into(),
            last_export: None,
            show_keys: false,
            reveal_keys: false,
            range_dirty: None,
        }
    }

    fn key_for(&self, source: SourceKind) -> String {
        self.s.keys.get(source.id()).cloned().unwrap_or_default()
    }

    fn entry(&self, key: &str) -> Option<&WatchEntry> {
        self.s.watchlist.iter().find(|e| e.key() == key)
    }

    // ------------------------------------------------------------ Hintergrund

    fn poll(&mut self) {
        while let Ok(msg) = self.msg_rx.try_recv() {
            match msg {
                Msg::Progress(id, text) => {
                    if self.entry(&id).is_some() {
                        self.busy.insert(id, Busy::Loading(text));
                    }
                }
                Msg::Loaded(id, res) => {
                    let Some(pos) = self.s.watchlist.iter().position(|e| e.key() == id) else { continue };
                    match *res {
                        Ok(d) => {
                            let e = &mut self.s.watchlist[pos];
                            if e.name.is_empty() {
                                e.name = d.name.clone();
                            }
                            if e.exchange.is_empty() {
                                e.exchange = d.exchange.clone();
                            }
                            if e.currency.is_none() && !d.currency.is_empty() {
                                e.currency = Some(d.currency.clone());
                            }
                            self.status = format!("{}: {} Handelstage geladen.", d.symbol, d.rows.len());
                            self.busy.remove(&id);
                            self.data.insert(id, d);
                        }
                        Err(e) => {
                            self.status = format!("{}: {}", self.s.watchlist[pos].symbol, e);
                            self.busy.insert(id, Busy::Failed(e));
                        }
                    }
                }
                Msg::Search(generation, source, res) => {
                    if generation != self.search_gen {
                        continue;
                    }
                    self.searching = false;
                    self.searched_once = true;
                    self.search_hits_source = source;
                    match res {
                        Ok(h) => {
                            self.search_hits = h;
                            self.search_error = None;
                        }
                        Err(e) => {
                            self.search_hits.clear();
                            self.search_error = Some(e);
                        }
                    }
                }
            }
        }
    }

    /// Lädt alles nach, was fehlt oder den Zeitraum nicht abdeckt.
    fn ensure_loaded(&mut self) {
        if self.range_dirty.is_some() {
            return;
        }
        let day = today();
        let start = self.s.range.start(day);
        let mut jobs = Vec::new();
        for e in &self.s.watchlist {
            let id = e.key();
            if self.busy.contains_key(&id) {
                continue;
            }
            let want_intraday = self.s.median_mode == MedianMode::Intraday && e.source.supports_intraday();
            let ok = self
                .data
                .get(&id)
                .is_some_and(|d| d.covers(start, day) && (!want_intraday || d.intraday_attempted));
            if !ok {
                jobs.push((id, self.request_for(e, start, want_intraday)));
            }
        }
        for (id, req) in jobs {
            self.queue(id, req);
        }
    }

    fn request_for(&self, e: &WatchEntry, start: Option<chrono::NaiveDate>, want_intraday: bool) -> FetchRequest {
        FetchRequest {
            source: e.source,
            symbol: e.symbol.clone(),
            key: self.key_for(e.source),
            start,
            want_intraday,
            name_hint: e.name.clone(),
            exchange_hint: e.exchange.clone(),
            currency_hint: e.currency.clone(),
        }
    }

    fn queue(&mut self, id: String, req: FetchRequest) {
        self.busy.insert(id.clone(), Busy::Loading("wartet …".into()));
        let _ = self.job_tx.send(Job::Load { id, req });
    }

    fn reload(&mut self, id: &str) {
        if matches!(self.busy.get(id), Some(Busy::Loading(_))) {
            return;
        }
        self.busy.remove(id);
        self.data.remove(id);
    }

    fn reload_all(&mut self) {
        let ids: Vec<String> = self.s.watchlist.iter().map(|e| e.key()).collect();
        for id in ids {
            self.reload(&id);
        }
    }

    fn clear_errors(&mut self, source: Option<SourceKind>) {
        let failed: Vec<String> = self
            .busy
            .iter()
            .filter(|(id, b)| {
                matches!(b, Busy::Failed(_)) && source.is_none_or(|s| id.starts_with(&format!("{}|", s.id())))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in failed {
            self.busy.remove(&id);
        }
    }

    fn start_search(&mut self) {
        let q = self.search_text.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.search_gen += 1;
        self.searching = true;
        self.search_error = None;
        let (generation, source, key) = (self.search_gen, self.s.source, self.key_for(self.s.source));
        let (tx, ctx) = (self.msg_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let r = sources::search(source, &q, &key);
            let _ = tx.send(Msg::Search(generation, source, r));
            ctx.request_repaint();
        });
    }

    fn apply(&mut self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Select(k) => {
                    self.selected = Some(k);
                    self.view = View::Single;
                }
                Action::Remove(k) => {
                    self.s.watchlist.retain(|e| e.key() != k);
                    self.data.remove(&k);
                    self.busy.remove(&k);
                    if self.selected.as_deref() == Some(k.as_str()) {
                        self.selected = self.s.watchlist.first().map(|e| e.key());
                    }
                }
                Action::Reload(k) => self.reload(&k),
                Action::Add(e) => {
                    let k = e.key();
                    if self.entry(&k).is_none() {
                        self.status = format!("{} hinzugefügt.", e.symbol);
                        self.s.watchlist.push(e);
                    }
                    self.selected = Some(k);
                    self.view = View::Single;
                }
            }
        }
    }

    // ------------------------------------------------------------ Export

    fn export(&mut self) {
        let start = self.s.range.start(today());
        let mut skipped = Vec::new();
        let mut items = Vec::new();
        for e in self.s.watchlist.iter().filter(|e| e.export) {
            match self.data.get(&e.key()) {
                Some(d) if !d.rows_since(start).is_empty() => items.push(ExportItem { data: d, rows: d.rows_since(start) }),
                _ => skipped.push(e.symbol.clone()),
            }
        }
        if items.is_empty() {
            self.status = "Nichts zu exportieren: bei mindestens einer geladenen Aktie den Haken setzen.".into();
            return;
        }
        let opts = ExportOptions {
            newest_first: self.s.newest_first,
            with_chart: self.s.excel_chart,
            median_mode: self.s.median_mode,
            range: self.s.range,
        };
        let tag = self.s.range.file_tag();
        let date = today().format("%Y-%m-%d");
        let fix = |e: String| {
            if e.contains("os error 32") || e.contains("os error 5") || e.contains("ermission") {
                format!("{e} – ist die Datei noch in Excel geöffnet?")
            } else {
                e
            }
        };

        let result: Result<(PathBuf, usize), String> = if self.s.one_file {
            let default_name = if items.len() == 1 {
                format!("{}_{tag}_{date}.xlsx", safe_file(&items[0].data.symbol))
            } else {
                format!("Aktien_{tag}_{date}.xlsx")
            };
            let Some(path) = rfd::FileDialog::new()
                .set_title("Excel-Datei speichern")
                .add_filter("Excel-Arbeitsmappe", &["xlsx"])
                .set_file_name(&default_name)
                .save_file()
            else {
                return;
            };
            let path = if path.extension().is_none() { path.with_extension("xlsx") } else { path };
            write_workbook(&path, &items, &opts).map(|_| (path, items.len())).map_err(fix)
        } else {
            let Some(dir) = rfd::FileDialog::new().set_title("Ordner für die Excel-Dateien wählen").pick_folder() else {
                return;
            };
            let mut res = Ok((dir.clone(), 0));
            for item in &items {
                let path = dir.join(format!("{}_{tag}_{date}.xlsx", safe_file(&item.data.symbol)));
                if let Err(e) = write_workbook(&path, std::slice::from_ref(item), &opts) {
                    res = Err(fix(format!("{}: {e}", item.data.symbol)));
                    break;
                }
                if let Ok((_, n)) = &mut res {
                    *n += 1;
                }
            }
            res
        };

        match result {
            Ok((path, n)) => {
                let mut msg = format!("✔ {n} Aktie(n) exportiert: {}", path.display());
                if !skipped.is_empty() {
                    msg += &format!("  (übersprungen, noch nicht geladen: {})", skipped.join(", "));
                }
                self.status = msg;
                self.last_export = Some(path);
            }
            Err(e) => self.status = format!("⚠ {e}"),
        }
    }

    // ------------------------------------------------------------ Oberfläche

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let before = self.s.range;
            ui.label(RichText::new("Zeitraum").strong());
            if self.s.range.unit != Unit::Alles {
                ui.add(egui::DragValue::new(&mut self.s.range.amount).range(1..=600).speed(0.15));
            }
            egui::ComboBox::from_id_salt("unit").selected_text(self.s.range.unit.label()).width(80.0).show_ui(ui, |ui| {
                for u in Unit::ALL {
                    ui.selectable_value(&mut self.s.range.unit, u, u.label());
                }
            });
            for (label, amount, unit) in PRESETS {
                let active = self.s.range.unit == unit && (unit == Unit::Alles || self.s.range.amount == amount);
                if ui.selectable_label(active, label).clicked() {
                    self.s.range = TimeRange { amount, unit };
                }
            }
            if self.s.range != before {
                self.range_dirty = Some(Instant::now());
            }

            ui.separator();
            ui.label(RichText::new("Median").strong());
            let before_mode = self.s.median_mode;
            egui::ComboBox::from_id_salt("median")
                .selected_text(self.s.median_mode.label())
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.s.median_mode, MedianMode::Intraday, MedianMode::Intraday.label())
                        .on_hover_text("Echter Tages-Median aus den Kursen jeder Handelsstunde (Yahoo, Twelve Data; bis 2 Jahre zurück).");
                    ui.selectable_value(&mut self.s.median_mode, MedianMode::Ohlc, MedianMode::Ohlc.label())
                        .on_hover_text("Median der vier Werte Open, High, Low, Close – geht mit jeder Quelle und jedem Zeitraum.");
                });
            if before_mode != self.s.median_mode {
                self.clear_errors(None);
            }
            ui.separator();
            ui.checkbox(&mut self.s.newest_first, "Neueste oben");
        });

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let start = self.s.range.start(today());
            let n = self
                .s
                .watchlist
                .iter()
                .filter(|e| e.export && self.data.get(&e.key()).is_some_and(|d| !d.rows_since(start).is_empty()))
                .count();
            let btn = egui::Button::new(RichText::new(format!("📊 Excel exportieren ({n})")).strong());
            if ui
                .add_enabled(n > 0, btn)
                .on_hover_text("Exportiert alle Aktien mit Haken in der Liste links.")
                .clicked()
            {
                self.export();
            }
            ui.radio_value(&mut self.s.one_file, true, "eine Datei (ein Blatt je Aktie)");
            ui.radio_value(&mut self.s.one_file, false, "je Aktie eine Datei");
            ui.checkbox(&mut self.s.excel_chart, "Diagramm in Excel");

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("🔑 API-Schlüssel").clicked() {
                    self.show_keys = !self.show_keys;
                }
                if ui.button("↻ Alle neu laden").clicked() {
                    self.reload_all();
                }
            });
        });
        ui.add_space(4.0);
    }

    fn left_panel(&mut self, ui: &mut egui::Ui) {
        let mut actions = Vec::new();
        ui.add_space(6.0);
        ui.heading("Suchen & hinzufügen");
        ui.horizontal(|ui| {
            ui.label("Quelle");
            egui::ComboBox::from_id_salt("source").selected_text(self.s.source.label()).show_ui(ui, |ui| {
                for s in SourceKind::ALL {
                    let text = if s.needs_key() { format!("{} (Schlüssel)", s.label()) } else { format!("{} (frei)", s.label()) };
                    ui.selectable_value(&mut self.s.source, s, text);
                }
            });
        });
        ui.label(RichText::new(self.s.source.info()).size(12.0).weak());
        if self.s.source.needs_key() && self.key_for(self.s.source).trim().is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(C_WARN, "Noch kein Schlüssel eingetragen.");
                if ui.small_button("Eintragen …").clicked() {
                    self.show_keys = true;
                }
            });
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 90.0).max(80.0);
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.search_text)
                    .hint_text("Name, Symbol oder ISIN")
                    .desired_width(w),
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter || ui.button("🔍 Suchen").clicked() {
                self.start_search();
                r.request_focus();
            }
        });
        let typed = self.search_text.trim().to_uppercase();
        if !typed.is_empty()
            && ui
                .small_button(format!("„{typed}“ direkt als Symbol hinzufügen"))
                .on_hover_text("Wenn du das Kürzel schon kennst, z. B. TUI1.DE (Yahoo), AAPL (Twelve), TUI1.XETRA (EODHD)")
                .clicked()
        {
            actions.push(Action::Add(WatchEntry {
                symbol: typed,
                name: String::new(),
                exchange: String::new(),
                currency: None,
                source: self.s.source,
                export: true,
            }));
        }

        if self.searching {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("suche …");
            });
        }
        if let Some(e) = &self.search_error {
            ui.colored_label(C_DOWN, e);
        }
        if !self.searching && self.searched_once && self.search_hits.is_empty() && self.search_error.is_none() {
            ui.label(RichText::new("Nichts gefunden.").weak());
        }
        if !self.search_hits.is_empty() {
            ui.label(RichText::new(format!("{} Treffer · {}", self.search_hits.len(), self.search_hits_source.label())).size(12.0).weak());
            egui::ScrollArea::vertical().id_salt("hits").max_height(230.0).show(ui, |ui| {
                for (i, h) in self.search_hits.iter().enumerate() {
                    let entry = WatchEntry {
                        symbol: h.symbol.clone(),
                        name: h.name.clone(),
                        exchange: h.exchange.clone(),
                        currency: h.currency.clone(),
                        source: self.search_hits_source,
                        export: true,
                    };
                    let exists = self.entry(&entry.key()).is_some();
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            let b = ui.add_enabled(!exists, egui::Button::new(if exists { "✔" } else { "➕" }));
                            if b.on_hover_text("Zur Liste hinzufügen").clicked() {
                                actions.push(Action::Add(entry));
                            }
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(&h.symbol).strong());
                                    ui.label(&h.name);
                                });
                                ui.label(RichText::new(format!("{} · {}", h.exchange, h.kind)).size(12.0).weak());
                            });
                        });
                    });
                }
            });
        }

        ui.add_space(6.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.heading(format!("Meine Liste ({})", self.s.watchlist.len()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("keine").on_hover_text("Alle Export-Haken entfernen").clicked() {
                    self.s.watchlist.iter_mut().for_each(|e| e.export = false);
                }
                if ui.small_button("alle").on_hover_text("Alle zum Export anhaken").clicked() {
                    self.s.watchlist.iter_mut().for_each(|e| e.export = true);
                }
            });
        });
        ui.label(RichText::new("Haken = kommt mit in den Excel-Export").size(12.0).weak());
        ui.add_space(2.0);

        let start = self.s.range.start(today());
        egui::ScrollArea::vertical().id_salt("watch").auto_shrink([false, false]).show(ui, |ui| {
            if self.s.watchlist.is_empty() {
                ui.label(RichText::new("Noch leer – oben suchen und mit ➕ hinzufügen.").weak());
            }
            for e in self.s.watchlist.iter_mut() {
                let key = e.key();
                let selected = self.selected.as_deref() == Some(key.as_str());
                let busy = self.busy.get(&key);
                let data = self.data.get(&key);
                ui.push_id(&key, |ui| {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut e.export, "").on_hover_text("Beim Excel-Export mitnehmen");
                        let title = RichText::new(&e.symbol).strong();
                        if ui.selectable_label(selected, title).clicked() {
                            actions.push(Action::Select(key.clone()));
                        }
                        match busy {
                            Some(Busy::Loading(t)) => {
                                ui.spinner().on_hover_text(t);
                            }
                            Some(Busy::Failed(t)) => {
                                ui.colored_label(C_DOWN, "⚠").on_hover_text(t);
                            }
                            None => {}
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("✕").on_hover_text("Aus der Liste entfernen").clicked() {
                                actions.push(Action::Remove(key.clone()));
                            }
                            if ui.small_button("↻").on_hover_text("Neu laden").clicked() {
                                actions.push(Action::Reload(key.clone()));
                            }
                        });
                    });
                    let mut line = String::new();
                    if !e.name.is_empty() {
                        line += &e.name;
                        line += " · ";
                    }
                    line += e.source.short();
                    match (busy, data) {
                        (Some(Busy::Loading(t)), _) => line += &format!(" · {t}"),
                        (Some(Busy::Failed(_)), _) => line += " · Fehler",
                        (None, Some(d)) => {
                            let rows = d.rows_since(start);
                            if let Some(last) = rows.last() {
                                line += &format!(" · {}", fmt_price(last.close, &d.currency, price_decimals(rows)));
                            }
                        }
                        _ => {}
                    }
                    ui.add(egui::Label::new(RichText::new(line).size(12.0).weak()).truncate());
                    ui.add_space(3.0);
                });
            }
        });
        self.apply(actions);
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(&self.status).truncate());
            if let Some(p) = &self.last_export {
                if ui.small_button("im Explorer zeigen").clicked() {
                    let mut cmd = std::process::Command::new("explorer");
                    if p.is_file() {
                        cmd.arg(format!("/select,{}", p.display()));
                    } else {
                        cmd.arg(p);
                    }
                    let _ = cmd.spawn();
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("Kursdaten ohne Gewähr").small().weak());
            });
        });
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.view, View::Single, RichText::new("📈 Einzelansicht").size(15.0));
            ui.selectable_value(&mut self.view, View::Compare, RichText::new("⚖ Vergleich (alle)").size(15.0));
        });
        ui.separator();
        let action = match self.view {
            View::Single => self.single_view(ui),
            View::Compare => {
                self.compare_view(ui);
                None
            }
        };
        if let Some(a) = action {
            self.apply(vec![a]);
        }
    }

    fn single_view(&self, ui: &mut egui::Ui) -> Option<Action> {
        let Some(key) = self.selected.clone() else {
            ui.centered_and_justified(|ui| ui.label("Links eine Aktie suchen und mit ➕ hinzufügen."));
            return None;
        };
        let entry = self.entry(&key)?;
        let mut action = None;
        if let Some(Busy::Failed(err)) = self.busy.get(&key) {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(C_DOWN, format!("⚠ {}: {err}", entry.symbol));
                if ui.button("Nochmal versuchen").clicked() {
                    action = Some(Action::Reload(key.clone()));
                }
            });
        }
        let Some(d) = self.data.get(&key) else {
            if let Some(Busy::Loading(t)) = self.busy.get(&key) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("{} {t}", entry.symbol));
                });
            }
            return action;
        };

        let start = self.s.range.start(today());
        let rows = d.rows_since(start);
        let dec = price_decimals(rows);
        let cur = d.currency.as_str();

        ui.horizontal_wrapped(|ui| {
            ui.heading(if d.name.is_empty() { &d.symbol } else { &d.name });
            if let Some(Busy::Loading(t)) = self.busy.get(&key) {
                ui.spinner();
                ui.label(RichText::new(t).weak());
            }
        });
        ui.label(
            RichText::new(format!(
                "{} · {} · {} · Quelle: {} · Stand {}",
                d.symbol,
                if d.exchange.is_empty() { "–" } else { &d.exchange },
                if cur.is_empty() { "–" } else { cur },
                d.source.label(),
                d.fetched_at
            ))
            .weak(),
        );

        if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
            let change = (last.close / first.close - 1.0) * 100.0;
            let lo = rows.iter().min_by(|a, b| a.min.total_cmp(&b.min)).unwrap();
            let hi = rows.iter().max_by(|a, b| a.max.total_cmp(&b.max)).unwrap();
            ui.horizontal_wrapped(|ui| {
                ui.label("Letzter Schluss");
                ui.strong(fmt_price(last.close, cur, dec));
                ui.separator();
                ui.label(format!("Veränderung ({})", self.s.range.label()));
                ui.colored_label(
                    if change >= 0.0 { C_UP } else { C_DOWN },
                    RichText::new(format!("{}{} %", if change >= 0.0 { "+" } else { "" }, fmt_num(change, 2))).strong(),
                );
                ui.separator();
                ui.label(format!("Tief {} am {}", fmt_price(lo.min, cur, dec), lo.date.format("%d.%m.%Y")));
                ui.separator();
                ui.label(format!("Hoch {} am {}", fmt_price(hi.max, cur, dec), hi.date.format("%d.%m.%Y")));
                ui.separator();
                ui.label(format!("{} Handelstage", rows.len()));
            });
        }
        for n in &d.notes {
            ui.colored_label(C_WARN, format!("ℹ {n}"));
        }
        if rows.is_empty() {
            ui.label("Keine Kurse im gewählten Zeitraum.");
            return action;
        }
        ui.add_space(4.0);

        // Diagramm
        let xs: Vec<f64> = rows.iter().map(|r| date_to_x(r.date)).collect();
        let mins: Vec<f64> = rows.iter().map(|r| r.min).collect();
        let maxs: Vec<f64> = rows.iter().map(|r| r.max).collect();
        let close: Vec<[f64; 2]> = rows.iter().map(|r| [date_to_x(r.date), r.close]).collect();
        let med: Vec<[f64; 2]> = rows.iter().map(|r| [date_to_x(r.date), r.median(self.s.median_mode)]).collect();
        let cur_owned = cur.to_string();
        let height = (ui.available_height() * 0.5).max(220.0);
        Plot::new(format!("plot-{key}-{}", self.s.range.label()))
            .height(height)
            .legend(Legend::default())
            .x_axis_formatter(|m, _| x_to_date(m.value).map(|d| d.format("%d.%m.%y").to_string()).unwrap_or_default())
            .y_axis_formatter(move |m, _| fmt_num(m.value, if dec > 2 { 3 } else { 2 }))
            .label_formatter(move |pos| {
                let (name, p) = match pos {
                    HoverPosition::NearDataPoint { plot_name, position, .. } => (plot_name.to_string(), *position),
                    HoverPosition::Elsewhere { position } => (String::new(), *position),
                };
                let date = x_to_date(p.x).map(|d| d.format("%a %d.%m.%Y").to_string()).unwrap_or_default();
                Some(format!("{name}\n{date}\n{}", fmt_price(p.y, &cur_owned, dec)).trim_start().to_string())
            })
            .show(ui, |p| {
                p.add(FilledArea::new("Min–Max", &xs, &mins, &maxs).fill_color(C_BAND));
                p.line(Line::new("Close", PlotPoints::from(close)).color(C_CLOSE).width(1.6));
                p.line(Line::new("Median", PlotPoints::from(med)).color(C_MEDIAN).width(1.3));
            });

        ui.add_space(6.0);
        self.table(ui, rows, cur, dec);
        action
    }

    fn table(&self, ui: &mut egui::Ui, rows: &[DayRow], cur: &str, dec: usize) {
        let n = rows.len();
        let mode = self.s.median_mode;
        let newest_first = self.s.newest_first;
        TableBuilder::new(ui)
            .id_salt("days")
            .striped(true)
            .cell_layout(Layout::right_to_left(Align::Center))
            .column(Column::exact(100.0))
            .columns(Column::remainder().at_least(95.0), 5)
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .header(24.0, |mut h| {
                for t in HEADERS {
                    h.col(|ui| {
                        ui.strong(t);
                    });
                }
            })
            .body(|body| {
                body.rows(20.0, n, |mut row| {
                    let i = row.index();
                    let r = &rows[if newest_first { n - 1 - i } else { i }];
                    row.col(|ui| {
                        ui.label(r.date.format("%d.%m.%Y").to_string());
                    });
                    for v in [r.open, r.close, r.min, r.max] {
                        row.col(|ui| {
                            ui.label(fmt_price(v, cur, dec));
                        });
                    }
                    row.col(|ui| {
                        let text = fmt_price(r.median(mode), cur, dec);
                        if mode == MedianMode::Intraday && r.median_intraday.is_none() {
                            ui.label(RichText::new(text).italics().weak())
                                .on_hover_text("Für diesen Tag keine Stundenkurse – Median aus Open/High/Low/Close.");
                        } else {
                            ui.label(text);
                        }
                    });
                });
            });
    }

    fn compare_view(&self, ui: &mut egui::Ui) {
        let start = self.s.range.start(today());
        let mut series = Vec::new();
        for e in &self.s.watchlist {
            if let Some(d) = self.data.get(&e.key()) {
                let rows = d.rows_since(start);
                if rows.len() >= 2 {
                    series.push((e, d, rows));
                }
            }
        }
        if series.is_empty() {
            ui.label("Noch keine geladenen Aktien. Links suchen und hinzufügen.");
            return;
        }
        ui.label(
            RichText::new(format!(
                "Kursentwicklung in % seit Beginn des Zeitraums ({}) – so lassen sich auch verschiedene Währungen vergleichen.",
                self.s.range.label()
            ))
            .weak(),
        );
        let height = (ui.available_height() * 0.6).max(240.0);
        Plot::new(format!("compare-{}", self.s.range.label()))
            .height(height)
            .legend(Legend::default())
            .x_axis_formatter(|m, _| x_to_date(m.value).map(|d| d.format("%d.%m.%y").to_string()).unwrap_or_default())
            .y_axis_formatter(|m, _| format!("{} %", fmt_num(m.value, 0)))
            .label_formatter(|pos| {
                let (name, p) = match pos {
                    HoverPosition::NearDataPoint { plot_name, position, .. } => (plot_name.to_string(), *position),
                    HoverPosition::Elsewhere { position } => (String::new(), *position),
                };
                let date = x_to_date(p.x).map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default();
                Some(format!("{name}\n{date}\n{}{} %", if p.y >= 0.0 { "+" } else { "" }, fmt_num(p.y, 2)).trim_start().to_string())
            })
            .show(ui, |p| {
                for (e, _, rows) in &series {
                    let base = rows[0].close;
                    let pts: Vec<[f64; 2]> = rows.iter().map(|r| [date_to_x(r.date), (r.close / base - 1.0) * 100.0]).collect();
                    p.line(Line::new(e.symbol.clone(), PlotPoints::from(pts)).width(1.6));
                }
            });

        ui.add_space(8.0);
        egui::ScrollArea::vertical().id_salt("cmp").show(ui, |ui| {
            egui::Grid::new("cmp-grid").striped(true).spacing([18.0, 6.0]).show(ui, |ui| {
                for h in ["Symbol", "Name", "Start", "Ende", "Veränderung", "Tief", "Hoch", "Ø Median"] {
                    ui.strong(h);
                }
                ui.end_row();
                for (e, d, rows) in &series {
                    let dec = price_decimals(rows);
                    let first = rows.first().unwrap();
                    let last = rows.last().unwrap();
                    let change = (last.close / first.close - 1.0) * 100.0;
                    let lo = rows.iter().map(|r| r.min).fold(f64::INFINITY, f64::min);
                    let hi = rows.iter().map(|r| r.max).fold(f64::NEG_INFINITY, f64::max);
                    let avg_med = rows.iter().map(|r| r.median(self.s.median_mode)).sum::<f64>() / rows.len() as f64;
                    ui.label(RichText::new(&e.symbol).strong());
                    let name: String = d.name.chars().take(34).collect();
                    ui.label(if d.name.chars().count() > 34 { format!("{name}…") } else { name });
                    ui.label(fmt_price(first.close, &d.currency, dec));
                    ui.label(fmt_price(last.close, &d.currency, dec));
                    ui.colored_label(
                        if change >= 0.0 { C_UP } else { C_DOWN },
                        format!("{}{} %", if change >= 0.0 { "+" } else { "" }, fmt_num(change, 2)),
                    );
                    ui.label(fmt_price(lo, &d.currency, dec));
                    ui.label(fmt_price(hi, &d.currency, dec));
                    ui.label(fmt_price(avg_med, &d.currency, dec));
                    ui.end_row();
                }
            });
        });
    }

    fn keys_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_keys;
        let mut changed = Vec::new();
        egui::Window::new("🔑 API-Schlüssel")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_width(480.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| {
                ui.label(
                    "Yahoo Finance braucht keinen Schlüssel. Für die anderen Quellen kostenlos registrieren \
                     und den Schlüssel hier eintragen. Er bleibt nur auf diesem PC.",
                );
                for src in SourceKind::ALL.into_iter().filter(|s| s.needs_key()) {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.strong(src.label());
                        ui.hyperlink_to("kostenlosen Schlüssel holen ↗", src.signup_url());
                    });
                    ui.label(RichText::new(src.info()).size(12.0).weak());
                    let key = self.s.keys.entry(src.id().to_string()).or_default();
                    let r = ui.add(
                        egui::TextEdit::singleline(key)
                            .password(!self.reveal_keys)
                            .hint_text("API-Schlüssel")
                            .desired_width(f32::INFINITY),
                    );
                    if r.changed() {
                        changed.push(src);
                    }
                }
                ui.separator();
                ui.checkbox(&mut self.reveal_keys, "Schlüssel anzeigen");
            });
        self.show_keys = open;
        for s in changed {
            self.clear_errors(Some(s));
        }
    }
}

fn safe_file(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect()
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        if let Some(t) = self.range_dirty {
            if t.elapsed() > Duration::from_millis(600) {
                self.range_dirty = None;
                self.clear_errors(None);
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(150));
            }
        }
        self.ensure_loaded();

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("left")
            .resizable(true)
            .default_size(340.0)
            .min_size(260.0)
            .show(ui, |ui| self.left_panel(ui));
        egui::CentralPanel::default_margins().show(ui, |ui| self.central(ui));

        if self.show_keys {
            let ctx = ui.ctx().clone();
            self.keys_window(&ctx);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.s);
    }
}
