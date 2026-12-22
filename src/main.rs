#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod export;
mod model;
mod sources;

fn icon() -> egui::IconData {
    // Kleines Balkendiagramm als Fenstersymbol.
    const S: usize = 64;
    let mut rgba = vec![0u8; S * S * 4];
    let bars = [(6, 26, 0x2C, 0xA0, 0x2C), (20, 38, 0x1F, 0x77, 0xB4), (34, 18, 0xD6, 0x27, 0x28), (48, 50, 0xFF, 0x7F, 0x0E)];
    for (x0, h, r, g, b) in bars {
        for x in x0..x0 + 11 {
            for y in (S - 4 - h)..(S - 4) {
                let i = (y * S + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    }
    egui::IconData { rgba, width: S as u32, height: S as u32 }
}

use eframe::egui;

fn main() -> eframe::Result<()> {
    #[allow(deprecated)] // ring hat kein Post-Quantum, für Kursabfragen egal
    let _ = rustls::crypto::ring::default_provider().install_default();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Aktien-Export")
            .with_inner_size([1320.0, 840.0])
            .with_min_inner_size([960.0, 600.0])
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_native("AktienExport", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

#[cfg(test)]
mod live_tests {
    use crate::export::{ExportItem, ExportOptions, write_workbook};
    use crate::model::*;
    use crate::sources::*;

    fn init() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    fn req(source: SourceKind, symbol: &str, key: &str, months: u32, intraday: bool) -> FetchRequest {
        FetchRequest {
            source,
            symbol: symbol.into(),
            key: key.into(),
            start: TimeRange { amount: months, unit: Unit::Monate }.start(today()),
            want_intraday: intraday,
            name_hint: String::new(),
            exchange_hint: String::new(),
            currency_hint: None,
        }
    }

    fn show(d: &StockData) {
        println!("{} | {} | {} | {} | {} Zeilen | notes {:?}", d.symbol, d.name, d.exchange, d.currency, d.rows.len(), d.notes);
        for r in d.rows.iter().take(2).chain(d.rows.iter().rev().take(3)) {
            println!("  {} O {:.3} C {:.3} Min {:.3} Max {:.3} MedOHLC {:.3} MedH {:?}", r.date, r.open, r.close, r.min, r.max, r.median_ohlc, r.median_intraday.map(|m| (m * 1000.0).round() / 1000.0));
        }
    }

    #[test]
    #[ignore]
    fn live_all() {
        init();
        let p = |t: String| println!("  progress: {t}");
        for (src, q, key) in [
            (SourceKind::Yahoo, "TUI", ""),
            (SourceKind::Yahoo, "DE000TUAG505", ""),
            (SourceKind::TwelveData, "AAPL", "demo"),
            (SourceKind::Eodhd, "TUI", "demo"),
            (SourceKind::AlphaVantage, "tesco", "demo"),
        ] {
            match search(src, q, key) {
                Ok(h) => println!("SUCHE {} '{q}': {} Treffer, erste: {:?}", src.label(), h.len(), h.iter().take(3).map(|h| format!("{} {} [{}]", h.symbol, h.name, h.exchange)).collect::<Vec<_>>()),
                Err(e) => println!("SUCHE {} '{q}': FEHLER {e}", src.label()),
            }
        }
        let mut ok = Vec::new();
        for r in [
            req(SourceKind::Yahoo, "TUI1.DE", "", 12, true),
            req(SourceKind::Yahoo, "^GDAXI", "", 4, true),
            req(SourceKind::Yahoo, "NVDA", "", 30, true),
            req(SourceKind::Yahoo, "GIBTSNICHT.XX", "", 4, true),
            req(SourceKind::TwelveData, "AAPL", "demo", 4, true),
            req(SourceKind::Eodhd, "AAPL.US", "demo", 4, false),
            req(SourceKind::AlphaVantage, "IBM", "demo", 4, false),
            req(SourceKind::AlphaVantage, "IBM", "demo", 12, false),
        ] {
            println!("== {} {}", r.source.label(), r.symbol);
            match fetch(&r, &p) {
                Ok(d) => {
                    show(&d);
                    ok.push(d);
                }
                Err(e) => println!("  FEHLER: {e}"),
            }
        }
        let items: Vec<ExportItem> = ok.iter().map(|d| ExportItem { data: d, rows: &d.rows }).collect();
        let out = std::env::var("EXPORT_OUT").unwrap_or("test.xlsx".into());
        write_workbook(std::path::Path::new(&out), &items, &ExportOptions { newest_first: false, with_chart: true, median_mode: MedianMode::Intraday, range: TimeRange::default() }).unwrap();
        println!("Export: {out}");
    }

    #[test]
    fn median_and_format() {
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(fmt_num(1234567.891, 2), "1.234.567,89");
        assert_eq!(fmt_num(-0.5, 2), "-0,50");
        assert_eq!(fmt_num(7.0, 2), "7,00");
        let t = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        assert_eq!(TimeRange { amount: 4, unit: Unit::Monate }.start(t), NaiveDate::from_ymd_opt(2026, 8, 22));
    }
    use chrono::NaiveDate;
}
