//! Excel-Export mit rust_xlsxwriter.

use std::collections::HashSet;
use std::path::Path;

use rust_xlsxwriter::{
    Chart, ChartFormat, ChartLegendPosition, ChartLine, ChartLineDashType, ChartType, Color, Format, FormatAlign,
    FormatBorder, Workbook, XlsxError,
};

use crate::model::{DayRow, MedianMode, StockData, TimeRange, currency_symbol, price_decimals};

pub struct ExportOptions {
    pub newest_first: bool,
    pub with_chart: bool,
    pub median_mode: MedianMode,
    pub range: TimeRange,
}

pub struct ExportItem<'a> {
    pub data: &'a StockData,
    pub rows: &'a [DayRow],
}

const HEADERS: [&str; 6] = ["Datum", "Open", "Close", "Min", "Max", "Median"];

fn sheet_name(symbol: &str, used: &mut HashSet<String>) -> String {
    let clean: String = symbol
        .chars()
        .map(|c| if "[]:*?/\\'".contains(c) { '_' } else { c })
        .take(28)
        .collect();
    let base = if clean.is_empty() { "Aktie".to_string() } else { clean };
    let mut name = base.clone();
    let mut i = 2;
    while used.contains(&name.to_lowercase()) || name.eq_ignore_ascii_case("Info") {
        name = format!("{base}_{i}");
        i += 1;
    }
    used.insert(name.to_lowercase());
    name
}

fn price_format(currency: &str, decimals: usize) -> String {
    let zeros = "0".repeat(decimals);
    let sym = currency_symbol(currency);
    if sym.is_empty() {
        format!("#,##0.{zeros}")
    } else {
        format!("#,##0.{zeros} \"{sym}\"")
    }
}

pub fn write_workbook(path: &Path, items: &[ExportItem], opts: &ExportOptions) -> Result<(), String> {
    build(path, items, opts).map_err(|e| format!("Excel-Datei konnte nicht geschrieben werden: {e}"))
}

fn build(path: &Path, items: &[ExportItem], opts: &ExportOptions) -> Result<(), XlsxError> {
    let mut wb = Workbook::new();
    let header = Format::new()
        .set_bold()
        .set_font_color(Color::White)
        .set_background_color(Color::RGB(0x1F4E78))
        .set_border_bottom(FormatBorder::Thin)
        .set_align(FormatAlign::Center);
    let date_fmt = Format::new().set_num_format("dd.mm.yyyy").set_align(FormatAlign::Left);
    let bold = Format::new().set_bold();
    let wrap = Format::new().set_text_wrap().set_align(FormatAlign::Top);
    let top = Format::new().set_align(FormatAlign::Top);

    let mut used = HashSet::new();
    let mut names = Vec::new();

    for item in items {
        let d = item.data;
        let name = sheet_name(&d.symbol, &mut used);
        names.push(name.clone());
        let ws = wb.add_worksheet();
        ws.set_name(&name)?;

        let decimals = price_decimals(item.rows);
        let money = Format::new().set_num_format(price_format(&d.currency, decimals));

        for (c, h) in HEADERS.iter().enumerate() {
            ws.write_string_with_format(0, c as u16, *h, &header)?;
        }
        let ordered: Vec<&DayRow> = if opts.newest_first {
            item.rows.iter().rev().collect()
        } else {
            item.rows.iter().collect()
        };
        for (i, r) in ordered.iter().enumerate() {
            let row = (i + 1) as u32;
            ws.write_date_with_format(row, 0, r.date, &date_fmt)?;
            let values = [r.open, r.close, r.min, r.max, r.median(opts.median_mode)];
            for (c, v) in values.iter().enumerate() {
                ws.write_number_with_format(row, (c + 1) as u16, *v, &money)?;
            }
        }
        ws.set_column_width(0, 13)?;
        for c in 1..=5 {
            ws.set_column_width(c, 15)?;
        }
        ws.set_freeze_panes(1, 0)?;
        let last = ordered.len() as u32;
        if last > 0 {
            ws.autofilter(0, 0, last, 5)?;
        }

        if opts.with_chart && last > 1 {
            let mut chart = Chart::new(ChartType::Line);
            let series = [
                (2u16, "Close", 0x1F77B4u32, ChartLineDashType::Solid),
                (5, "Median", 0xFF7F0E, ChartLineDashType::Solid),
                (3, "Min", 0x2CA02C, ChartLineDashType::Dash),
                (4, "Max", 0xD62728, ChartLineDashType::Dash),
            ];
            for (col, label, color, dash) in series {
                chart
                    .add_series()
                    .set_name(label)
                    .set_categories((name.as_str(), 1, 0, last, 0))
                    .set_values((name.as_str(), 1, col, last, col))
                    .set_format(
                        ChartFormat::new()
                            .set_line(ChartLine::new().set_color(Color::RGB(color)).set_width(1.25).set_dash_type(dash)),
                    );
            }
            chart.title().set_name(&format!("{} – {}", d.symbol, d.name));
            chart.x_axis().set_num_format("mm.yyyy");
            if opts.newest_first {
                chart.x_axis().set_reverse();
            }
            chart.y_axis().set_num_format(price_format(&d.currency, decimals.min(2)));
            chart.legend().set_position(ChartLegendPosition::Bottom);
            chart.set_width(820).set_height(420);
            ws.insert_chart(1, 7, &chart)?;
        }
    }

    // Übersicht
    let info = wb.add_worksheet();
    info.set_name("Info")?;
    info.write_string_with_format(0, 0, "Aktien-Export", &bold)?;
    info.write_string(1, 0, "Erstellt am")?;
    info.write_string(1, 1, chrono::Local::now().format("%d.%m.%Y %H:%M").to_string())?;
    info.write_string(2, 0, "Zeitraum")?;
    info.write_string(2, 1, opts.range.label())?;
    info.write_string(3, 0, "Median")?;
    info.write_string(3, 1, opts.median_mode.label())?;
    info.write_string(4, 0, "Spalten")?;
    info.write_string(
        4,
        1,
        "Min = Tagestief, Max = Tageshoch, Open/Close = Eröffnungs-/Schlusskurs (nicht dividendenbereinigt)",
    )?;

    let head = [
        "Blatt", "Symbol", "Name", "Börse", "Währung", "Quelle", "Erster Tag", "Letzter Tag", "Handelstage", "Abgerufen",
        "Hinweise",
    ];
    for (c, h) in head.iter().enumerate() {
        info.write_string_with_format(6, c as u16, *h, &header)?;
    }
    for (i, (item, sheet)) in items.iter().zip(&names).enumerate() {
        let row = 7 + i as u32;
        let d = item.data;
        info.write_string_with_format(row, 0, sheet, &top)?;
        info.write_string_with_format(row, 1, &d.symbol, &top)?;
        info.write_string_with_format(row, 2, &d.name, &top)?;
        info.write_string_with_format(row, 3, &d.exchange, &top)?;
        info.write_string_with_format(row, 4, &d.currency, &top)?;
        info.write_string_with_format(row, 5, d.source.label(), &top)?;
        if let (Some(f), Some(l)) = (item.rows.first(), item.rows.last()) {
            info.write_date_with_format(row, 6, f.date, &date_fmt.clone().set_align(FormatAlign::Top))?;
            info.write_date_with_format(row, 7, l.date, &date_fmt.clone().set_align(FormatAlign::Top))?;
        }
        info.write_number_with_format(row, 8, item.rows.len() as f64, &top)?;
        info.write_string_with_format(row, 9, &d.fetched_at, &top)?;
        info.write_string_with_format(row, 10, d.notes.join("\n"), &wrap)?;
    }
    let widths = [14.0, 12.0, 34.0, 14.0, 9.0, 14.0, 12.0, 12.0, 12.0, 17.0, 60.0];
    for (c, w) in widths.iter().enumerate() {
        info.set_column_width(c as u16, *w)?;
    }
    info.set_column_width(0, 14)?;

    wb.save(path)?;
    Ok(())
}
