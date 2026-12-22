use std::collections::BTreeMap;

use chrono::{Datelike, Local, Months, NaiveDate};
use serde::{Deserialize, Serialize};

/// Datenquellen, zwischen denen man im Programm wählen kann.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceKind {
    Yahoo,
    TwelveData,
    Eodhd,
    AlphaVantage,
}

impl SourceKind {
    pub const ALL: [SourceKind; 4] = [
        SourceKind::Yahoo,
        SourceKind::TwelveData,
        SourceKind::Eodhd,
        SourceKind::AlphaVantage,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Yahoo => "Yahoo Finance",
            SourceKind::TwelveData => "Twelve Data",
            SourceKind::Eodhd => "EODHD",
            SourceKind::AlphaVantage => "Alpha Vantage",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            SourceKind::Yahoo => "Yahoo",
            SourceKind::TwelveData => "Twelve",
            SourceKind::Eodhd => "EODHD",
            SourceKind::AlphaVantage => "AlphaV",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            SourceKind::Yahoo => "yahoo",
            SourceKind::TwelveData => "twelvedata",
            SourceKind::Eodhd => "eodhd",
            SourceKind::AlphaVantage => "alphavantage",
        }
    }

    pub fn needs_key(self) -> bool {
        !matches!(self, SourceKind::Yahoo)
    }

    /// Kann die Quelle Stundenkurse liefern (für den echten Tages-Median)?
    pub fn supports_intraday(self) -> bool {
        matches!(self, SourceKind::Yahoo | SourceKind::TwelveData)
    }

    pub fn signup_url(self) -> &'static str {
        match self {
            SourceKind::Yahoo => "https://finance.yahoo.com",
            SourceKind::TwelveData => "https://twelvedata.com/register",
            SourceKind::Eodhd => "https://eodhd.com/register",
            SourceKind::AlphaVantage => "https://www.alphavantage.co/support/#api-key",
        }
    }

    pub fn info(self) -> &'static str {
        match self {
            SourceKind::Yahoo => {
                "Kostenlos, kein Schlüssel. Weltweite Börsen (XETRA = .DE, Tradegate, US …), \
                 Suche nach Name/ISIN, Stundenkurse der letzten 2 Jahre für den Tages-Median. \
                 Inoffizielle Schnittstelle: kann sich ändern oder kurz drosseln."
            }
            SourceKind::TwelveData => {
                "Kostenloser Schlüssel: 800 Abfragen/Tag, 8 pro Minute. Gratis nur US-Börsen \
                 (XETRA erst ab bezahltem Tarif). Mit Stundenkursen für den Tages-Median."
            }
            SourceKind::Eodhd => {
                "Kostenloser Schlüssel: 20 Abfragen/Tag, Tageskurse nur für das letzte Jahr. \
                 Viele Börsen inkl. XETRA (Endung .XETRA). Median aus Open/High/Low/Close."
            }
            SourceKind::AlphaVantage => {
                "Kostenloser Schlüssel: 25 Abfragen/Tag, gratis nur die letzten 100 Handelstage. \
                 XETRA mit Endung .DEX. Median aus Open/High/Low/Close."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unit {
    Tage,
    Wochen,
    Monate,
    Jahre,
    Alles,
}

impl Unit {
    pub const ALL: [Unit; 5] = [Unit::Tage, Unit::Wochen, Unit::Monate, Unit::Jahre, Unit::Alles];

    pub fn label(self) -> &'static str {
        match self {
            Unit::Tage => "Tage",
            Unit::Wochen => "Wochen",
            Unit::Monate => "Monate",
            Unit::Jahre => "Jahre",
            Unit::Alles => "Alles",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRange {
    pub amount: u32,
    pub unit: Unit,
}

impl Default for TimeRange {
    fn default() -> Self {
        TimeRange { amount: 1, unit: Unit::Jahre }
    }
}

impl TimeRange {
    /// Erster Tag des Zeitraums (None = gesamte Historie).
    pub fn start(&self, today: NaiveDate) -> Option<NaiveDate> {
        let n = self.amount.max(1);
        match self.unit {
            Unit::Tage => today.checked_sub_days(chrono::Days::new(n as u64)),
            Unit::Wochen => today.checked_sub_days(chrono::Days::new(7 * n as u64)),
            Unit::Monate => today.checked_sub_months(Months::new(n)),
            Unit::Jahre => today.checked_sub_months(Months::new(12 * n)),
            Unit::Alles => None,
        }
    }

    pub fn label(&self) -> String {
        if self.unit == Unit::Alles {
            return "gesamte Historie".into();
        }
        let n = self.amount.max(1);
        let unit = match (self.unit, n == 1) {
            (Unit::Tage, true) => "Tag",
            (Unit::Wochen, true) => "Woche",
            (Unit::Monate, true) => "Monat",
            (Unit::Jahre, true) => "Jahr",
            (u, _) => u.label(),
        };
        format!("{n} {unit}")
    }

    pub fn file_tag(&self) -> String {
        if self.unit == Unit::Alles {
            return "Alles".into();
        }
        self.label().replace(' ', "")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MedianMode {
    /// Median aus den Stundenkursen des Tages, falls die Quelle sie hat.
    Intraday,
    /// Median aus Open, High, Low, Close.
    Ohlc,
}

impl MedianMode {
    pub fn label(self) -> &'static str {
        match self {
            MedianMode::Intraday => "aus Stundenkursen",
            MedianMode::Ohlc => "aus Open/High/Low/Close",
        }
    }
}

/// Eine Tageszeile wie in der Excel-Tabelle.
#[derive(Clone, Debug)]
pub struct DayRow {
    pub date: NaiveDate,
    pub open: f64,
    pub close: f64,
    pub min: f64,
    pub max: f64,
    pub median_ohlc: f64,
    pub median_intraday: Option<f64>,
}

impl DayRow {
    pub fn median(&self, mode: MedianMode) -> f64 {
        match mode {
            MedianMode::Intraday => self.median_intraday.unwrap_or(self.median_ohlc),
            MedianMode::Ohlc => self.median_ohlc,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StockData {
    pub symbol: String,
    pub name: String,
    pub exchange: String,
    pub currency: String,
    pub source: SourceKind,
    /// Aufsteigend nach Datum sortiert.
    pub rows: Vec<DayRow>,
    /// Ab diesem Tag wurde geladen (None = gesamte Historie).
    pub fetched_from: Option<NaiveDate>,
    pub fetched_on: NaiveDate,
    pub fetched_at: String,
    pub intraday_attempted: bool,
    pub notes: Vec<String>,
}

impl StockData {
    /// Zeilen im gewählten Zeitraum.
    pub fn rows_since(&self, start: Option<NaiveDate>) -> &[DayRow] {
        match start {
            None => &self.rows,
            Some(s) => {
                let i = self.rows.partition_point(|r| r.date < s);
                &self.rows[i..]
            }
        }
    }

    /// Deckt der geladene Datenbestand den Zeitraum ab, ohne neu zu laden?
    pub fn covers(&self, start: Option<NaiveDate>, today: NaiveDate) -> bool {
        if self.fetched_on != today {
            return false;
        }
        match (self.fetched_from, start) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(f), Some(s)) => f <= s,
        }
    }
}

pub struct DailyBar {
    pub date: NaiveDate,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

pub fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let n = values.len();
    Some(if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    })
}

/// Baut die Tageszeilen. `intraday` enthält pro Tag die Kurse zu jeder vollen Stunde
/// (Eröffnung der ersten Stunde und Schluss jeder Stunde).
pub fn build_rows(daily: BTreeMap<NaiveDate, DailyBar>, intraday: &BTreeMap<NaiveDate, Vec<f64>>) -> Vec<DayRow> {
    daily
        .into_values()
        .filter(|b| b.open.is_finite() && b.close.is_finite() && b.high.is_finite() && b.low.is_finite())
        .map(|b| {
            // Yahoo liefert float32-Rauschen (9.199999809…): auf sinnvolle Stellen runden.
            let b = DailyBar {
                date: b.date,
                open: round_price(b.open),
                high: round_price(b.high),
                low: round_price(b.low),
                close: round_price(b.close),
            };
            let mut ohlc = [b.open, b.high, b.low, b.close];
            let median_ohlc = median(&mut ohlc).unwrap_or(b.close);
            let median_intraday = intraday.get(&b.date).and_then(|v| {
                let mut v = v.clone();
                if v.len() >= 2 { median(&mut v).map(round_price) } else { None }
            });
            DayRow {
                date: b.date,
                open: b.open,
                close: b.close,
                min: b.low,
                max: b.high,
                median_ohlc,
                median_intraday,
            }
        })
        .collect()
}

pub fn round_price(v: f64) -> f64 {
    let f = if v.abs() >= 1.0 { 1e4 } else { 1e6 };
    (v * f).round() / f
}

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// Tage seit 1970 als f64 für die Diagramm-X-Achse.
pub fn date_to_x(d: NaiveDate) -> f64 {
    d.num_days_from_ce() as f64 - 719_163.0
}

pub fn x_to_date(x: f64) -> Option<NaiveDate> {
    NaiveDate::from_num_days_from_ce_opt((x.round() + 719_163.0) as i32)
}

pub fn currency_symbol(code: &str) -> String {
    match code {
        "EUR" => "€".into(),
        "USD" => "$".into(),
        "GBP" => "£".into(),
        "GBp" | "GBX" => "GBp".into(),
        "JPY" => "¥".into(),
        "" => String::new(),
        other => other.to_string(),
    }
}

/// Deutsche Zahlenschreibweise: 1.234,56
pub fn fmt_num(v: f64, decimals: usize) -> String {
    if !v.is_finite() {
        return "–".into();
    }
    let s = format!("{:.*}", decimals, v.abs());
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), Some(f.to_string())),
        None => (s.clone(), None),
    };
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(c);
    }
    let sign = if v < 0.0 && s.chars().any(|c| c.is_ascii_digit() && c != '0') { "-" } else { "" };
    match frac {
        Some(f) => format!("{sign}{grouped},{f}"),
        None => format!("{sign}{grouped}"),
    }
}

/// Nachkommastellen passend zum Kursniveau.
pub fn price_decimals(rows: &[DayRow]) -> usize {
    let max = rows.iter().map(|r| r.max).fold(0.0_f64, f64::max);
    if max > 0.0 && max < 1.0 { 4 } else { 2 }
}

pub fn fmt_price(v: f64, currency: &str, decimals: usize) -> String {
    let sym = currency_symbol(currency);
    if sym.is_empty() {
        fmt_num(v, decimals)
    } else {
        format!("{} {}", fmt_num(v, decimals), sym)
    }
}
