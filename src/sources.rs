//! Abruf von Kursen und Suche bei den einzelnen Datenquellen.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use serde_json::Value;

use crate::model::{DailyBar, SourceKind, StockData, build_rows, today};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub symbol: String,
    pub name: String,
    pub exchange: String,
    pub kind: String,
    pub currency: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FetchRequest {
    pub source: SourceKind,
    pub symbol: String,
    pub key: String,
    pub start: Option<NaiveDate>,
    pub want_intraday: bool,
    pub name_hint: String,
    pub exchange_hint: String,
    pub currency_hint: Option<String>,
}

type Progress<'a> = &'a dyn Fn(String);

// ---------------------------------------------------------------- HTTP

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(40)))
            .user_agent(UA)
            .http_status_as_error(false)
            .build();
        ureq::Agent::new_with_config(config)
    })
}

fn get_text(url: &str, query: &[(&str, String)]) -> Result<(u16, String), String> {
    let mut req = agent().get(url).header("Accept", "application/json,text/plain,*/*");
    for (k, v) in query {
        req = req.query(*k, v);
    }
    let mut resp = req.call().map_err(|e| format!("Keine Verbindung: {e}"))?;
    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("Antwort nicht lesbar: {e}"))?;
    Ok((status, body))
}

fn parse_json(source: &str, status: u16, body: &str) -> Result<Value, String> {
    serde_json::from_str(body).map_err(|_| {
        let snippet: String = body.trim().chars().take(160).collect();
        if snippet.is_empty() {
            format!("{source}: leere Antwort (HTTP {status})")
        } else {
            format!("{source}: HTTP {status} – {snippet}")
        }
    })
}

/// Prozent-Kodierung für einen Pfadteil (z. B. ^GDAXI, EURUSD=X).
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|x: &f64| x.is_finite())
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_string()
}

fn now_string() -> String {
    Local::now().format("%d.%m.%Y %H:%M").to_string()
}

fn intraday_start(start: Option<NaiveDate>) -> NaiveDate {
    // Stundenkurse gibt es bei Yahoo nur für die letzten 730 Tage.
    let limit = today() - chrono::Days::new(728);
    match start {
        Some(s) if s > limit => s,
        _ => limit,
    }
}

fn missing_key(source: SourceKind) -> String {
    format!(
        "Für {} wird ein API-Schlüssel benötigt (oben rechts unter „API-Schlüssel“).",
        source.label()
    )
}

// ---------------------------------------------------------------- Öffentliche Funktionen

pub fn search(source: SourceKind, query: &str, key: &str) -> Result<Vec<SearchHit>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    if source.needs_key() && key.trim().is_empty() {
        return Err(missing_key(source));
    }
    match source {
        SourceKind::Yahoo => yahoo_search(query),
        SourceKind::TwelveData => twelve_search(query, key.trim()),
        SourceKind::Eodhd => eodhd_search(query, key.trim()),
        SourceKind::AlphaVantage => alpha_search(query, key.trim()),
    }
}

pub fn fetch(req: &FetchRequest, progress: Progress) -> Result<StockData, String> {
    if req.source.needs_key() && req.key.trim().is_empty() {
        return Err(missing_key(req.source));
    }
    let mut data = match req.source {
        SourceKind::Yahoo => yahoo_fetch(req, progress),
        SourceKind::TwelveData => twelve_fetch(req, progress),
        SourceKind::Eodhd => eodhd_fetch(req),
        SourceKind::AlphaVantage => alpha_fetch(req),
    }?;
    if data.rows.is_empty() {
        return Err("Keine Kursdaten im gewählten Zeitraum gefunden.".into());
    }
    if data.name.is_empty() {
        data.name = req.name_hint.clone();
    }
    if data.exchange.is_empty() {
        data.exchange = req.exchange_hint.clone();
    }
    if data.currency.is_empty() {
        data.currency = req.currency_hint.clone().unwrap_or_default();
    }
    let with_intraday = data.rows.iter().filter(|r| r.median_intraday.is_some()).count();
    if data.intraday_attempted && with_intraday > 0 && with_intraday < data.rows.len() {
        data.notes.push(format!(
            "Median aus Stundenkursen für {with_intraday} von {} Tagen, sonst aus Open/High/Low/Close.",
            data.rows.len()
        ));
    }
    Ok(data)
}

// ---------------------------------------------------------------- Yahoo Finance

fn yahoo_search(query: &str) -> Result<Vec<SearchHit>, String> {
    let q = [
        ("q", query.to_string()),
        ("quotesCount", "25".into()),
        ("newsCount", "0".into()),
        ("listsCount", "0".into()),
        ("enableFuzzyQuery", "true".into()),
    ];
    let mut last_status = 0;
    for attempt in 0..3 {
        let host = if attempt % 2 == 0 { "query2" } else { "query1" };
        let (status, body) = get_text(&format!("https://{host}.finance.yahoo.com/v1/finance/search"), &q)?;
        last_status = status;
        if status == 429 {
            sleep(Duration::from_millis(1200 * (attempt + 1)));
            continue;
        }
        let v = parse_json("Yahoo", status, &body)?;
        let hits = v["quotes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|q| {
                        let symbol = str_of(&q["symbol"]);
                        if symbol.is_empty() {
                            return None;
                        }
                        let mut name = str_of(&q["longname"]);
                        if name.is_empty() {
                            name = str_of(&q["shortname"]);
                        }
                        Some(SearchHit {
                            symbol,
                            name,
                            exchange: str_of(&q["exchDisp"]),
                            kind: str_of(&q["typeDisp"]),
                            currency: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        return Ok(hits);
    }
    Err(format!("Yahoo drosselt gerade (HTTP {last_status}). Bitte kurz warten."))
}

fn yahoo_chart(symbol: &str, params: &[(&str, String)]) -> Result<Value, String> {
    let mut last = String::new();
    for attempt in 0..4u64 {
        let host = if attempt % 2 == 0 { "query1" } else { "query2" };
        let url = format!("https://{host}.finance.yahoo.com/v8/finance/chart/{}", enc(symbol));
        let (status, body) = get_text(&url, params)?;
        if status == 429 || status >= 500 {
            last = format!("Yahoo antwortet gerade nicht (HTTP {status}). Bitte gleich nochmal versuchen.");
            sleep(Duration::from_millis(1500 * (attempt + 1)));
            continue;
        }
        let v = parse_json("Yahoo", status, &body)?;
        let err = &v["chart"]["error"];
        if !err.is_null() {
            let desc = str_of(&err["description"]);
            return Err(if desc.contains("delisted") || desc.contains("No data found") {
                format!("Yahoo: keine Daten für „{symbol}“ (Symbol falsch oder nicht mehr gelistet).")
            } else {
                format!("Yahoo: {desc}")
            });
        }
        let r = v["chart"]["result"][0].clone();
        if r.is_null() {
            return Err(format!("Yahoo: keine Daten für „{symbol}“."));
        }
        return Ok(r);
    }
    Err(last)
}

struct YahooSeries {
    ts: Vec<i64>,
    open: Vec<Option<f64>>,
    high: Vec<Option<f64>>,
    low: Vec<Option<f64>>,
    close: Vec<Option<f64>>,
}

fn yahoo_series(r: &Value) -> YahooSeries {
    let arr = |v: &Value| -> Vec<Option<f64>> { v.as_array().map(|a| a.iter().map(num).collect()).unwrap_or_default() };
    let q = &r["indicators"]["quote"][0];
    YahooSeries {
        ts: r["timestamp"].as_array().map(|a| a.iter().filter_map(|t| t.as_i64()).collect()).unwrap_or_default(),
        open: arr(&q["open"]),
        high: arr(&q["high"]),
        low: arr(&q["low"]),
        close: arr(&q["close"]),
    }
}

struct ExchangeClock {
    tz: Option<chrono_tz::Tz>,
    offset: i64,
}

impl ExchangeClock {
    fn from_meta(meta: &Value) -> Self {
        ExchangeClock {
            tz: meta["exchangeTimezoneName"].as_str().and_then(|s| s.parse().ok()),
            offset: meta["gmtoffset"].as_i64().unwrap_or(0),
        }
    }

    fn date(&self, ts: i64) -> Option<NaiveDate> {
        let utc: DateTime<Utc> = Utc.timestamp_opt(ts, 0).single()?;
        Some(match self.tz {
            Some(tz) => utc.with_timezone(&tz).date_naive(),
            None => (utc + chrono::Duration::seconds(self.offset)).date_naive(),
        })
    }
}

fn yahoo_fetch(req: &FetchRequest, progress: Progress) -> Result<StockData, String> {
    let now = Utc::now().timestamp() + 3600;
    let mut params = vec![("interval", "1d".to_string()), ("includePrePost", "false".into())];
    match req.start {
        Some(s) => {
            let p1 = s.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - 86_400;
            params.push(("period1", p1.to_string()));
            params.push(("period2", now.to_string()));
        }
        None => params.push(("range", "max".into())),
    }
    let r = yahoo_chart(&req.symbol, &params)?;
    let meta = &r["meta"];
    let clock = ExchangeClock::from_meta(meta);
    let s = yahoo_series(&r);

    let mut daily = BTreeMap::new();
    for (i, &ts) in s.ts.iter().enumerate() {
        let (Some(o), Some(h), Some(l), Some(c)) = (
            s.open.get(i).copied().flatten(),
            s.high.get(i).copied().flatten(),
            s.low.get(i).copied().flatten(),
            s.close.get(i).copied().flatten(),
        ) else {
            continue;
        };
        let Some(date) = clock.date(ts) else { continue };
        if req.start.is_some_and(|st| date < st) {
            continue;
        }
        daily.insert(date, DailyBar { date, open: o, high: h, low: l, close: c });
    }

    let mut notes = Vec::new();
    let mut intraday = BTreeMap::new();
    if req.want_intraday {
        progress("lade Stundenkurse …".into());
        let p1 = intraday_start(req.start).and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        let hp = [
            ("interval", "1h".to_string()),
            ("includePrePost", "false".into()),
            ("period1", p1.to_string()),
            ("period2", now.to_string()),
        ];
        match yahoo_chart(&req.symbol, &hp) {
            Ok(hr) => {
                let hs = yahoo_series(&hr);
                collect_intraday(&mut intraday, hs.ts.iter().enumerate().filter_map(|(i, &ts)| {
                    Some((clock.date(ts)?, hs.open.get(i).copied().flatten(), hs.close.get(i).copied().flatten()))
                }));
            }
            Err(e) => notes.push(format!("Stundenkurse nicht verfügbar ({e}) – Median aus Open/High/Low/Close.")),
        }
    }

    let mut name = str_of(&meta["longName"]);
    if name.is_empty() {
        name = str_of(&meta["shortName"]);
    }
    Ok(StockData {
        symbol: Some(str_of(&meta["symbol"])).filter(|s| !s.is_empty()).unwrap_or_else(|| req.symbol.clone()),
        name,
        exchange: str_of(&meta["fullExchangeName"]),
        currency: str_of(&meta["currency"]),
        source: req.source,
        rows: build_rows(daily, &intraday),
        fetched_from: req.start,
        fetched_on: today(),
        fetched_at: now_string(),
        intraday_attempted: req.want_intraday,
        notes,
    })
}

/// Sammelt pro Tag: Eröffnung der ersten Stunde + Schluss jeder Stunde.
/// Erwartet die Stunden in zeitlicher Reihenfolge.
fn collect_intraday(
    out: &mut BTreeMap<NaiveDate, Vec<f64>>,
    bars: impl Iterator<Item = (NaiveDate, Option<f64>, Option<f64>)>,
) {
    for (date, open, close) in bars {
        let list = out.entry(date).or_default();
        if list.is_empty() {
            if let Some(o) = open {
                list.push(o);
            }
        }
        if let Some(c) = close {
            list.push(c);
        }
    }
}

// ---------------------------------------------------------------- Twelve Data

fn twelve_get(path: &str, params: &[(&str, String)], progress: Progress) -> Result<Value, String> {
    let url = format!("https://api.twelvedata.com/{path}");
    for attempt in 0..2 {
        let (status, body) = get_text(&url, params)?;
        let v = parse_json("Twelve Data", status, &body)?;
        if v["status"].as_str() == Some("error") {
            let code = v["code"].as_i64().unwrap_or(0);
            let msg = str_of(&v["message"]);
            if code == 429 && attempt == 0 && msg.contains("minute") {
                progress("Twelve-Data-Minutenlimit erreicht, warte 60 s …".into());
                sleep(Duration::from_secs(62));
                continue;
            }
            return Err(format!("Twelve Data: {msg}"));
        }
        return Ok(v);
    }
    Err("Twelve Data: Limit erreicht.".into())
}

fn twelve_search(query: &str, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = twelve_get(
        "symbol_search",
        &[("symbol", query.to_string()), ("outputsize", "30".into()), ("apikey", key.to_string())],
        &|_| {},
    )?;
    Ok(v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|d| {
                    let sym = str_of(&d["symbol"]);
                    let mic = str_of(&d["mic_code"]);
                    SearchHit {
                        symbol: if mic.is_empty() { sym } else { format!("{sym}:{mic}") },
                        name: str_of(&d["instrument_name"]),
                        exchange: format!("{} ({})", str_of(&d["exchange"]), str_of(&d["country"])),
                        kind: str_of(&d["instrument_type"]),
                        currency: Some(str_of(&d["currency"])).filter(|c| !c.is_empty()),
                    }
                })
                .collect()
        })
        .unwrap_or_default())
}

fn twelve_params(req: &FetchRequest, interval: &str, start: Option<NaiveDate>) -> Vec<(&'static str, String)> {
    let (sym, mic) = match req.symbol.split_once(':') {
        Some((s, m)) => (s.to_string(), Some(m.to_string())),
        None => (req.symbol.clone(), None),
    };
    let mut p = vec![
        ("symbol", sym),
        ("interval", interval.to_string()),
        ("outputsize", "5000".into()),
        ("order", "asc".into()),
        ("apikey", req.key.trim().to_string()),
    ];
    if let Some(m) = mic {
        p.push(("mic_code", m));
    }
    if let Some(s) = start {
        p.push(("start_date", s.format("%Y-%m-%d").to_string()));
    }
    p
}

fn twelve_fetch(req: &FetchRequest, progress: Progress) -> Result<StockData, String> {
    let v = twelve_get("time_series", &twelve_params(req, "1day", req.start), progress)?;
    let mut daily = BTreeMap::new();
    for d in v["values"].as_array().into_iter().flatten() {
        let dt = str_of(&d["datetime"]);
        let Ok(date) = NaiveDate::parse_from_str(dt.get(..10).unwrap_or(""), "%Y-%m-%d") else { continue };
        let (Some(o), Some(h), Some(l), Some(c)) = (num(&d["open"]), num(&d["high"]), num(&d["low"]), num(&d["close"])) else {
            continue;
        };
        daily.insert(date, DailyBar { date, open: o, high: h, low: l, close: c });
    }

    let mut notes = Vec::new();
    let mut intraday = BTreeMap::new();
    if req.want_intraday {
        progress("lade Stundenkurse …".into());
        match twelve_get("time_series", &twelve_params(req, "1h", Some(intraday_start(req.start))), progress) {
            Ok(hv) => {
                let mut bars: Vec<(String, Option<f64>, Option<f64>)> = hv["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|d| (str_of(&d["datetime"]), num(&d["open"]), num(&d["close"])))
                    .collect();
                bars.sort_by(|a, b| a.0.cmp(&b.0));
                collect_intraday(
                    &mut intraday,
                    bars.into_iter().filter_map(|(dt, o, c)| {
                        Some((NaiveDate::parse_from_str(dt.get(..10)?, "%Y-%m-%d").ok()?, o, c))
                    }),
                );
            }
            Err(e) => notes.push(format!("Stundenkurse nicht verfügbar ({e}) – Median aus Open/High/Low/Close.")),
        }
    }

    let meta = &v["meta"];
    Ok(StockData {
        symbol: req.symbol.clone(),
        name: String::new(),
        exchange: str_of(&meta["exchange"]),
        currency: str_of(&meta["currency"]),
        source: req.source,
        rows: build_rows(daily, &intraday),
        fetched_from: req.start,
        fetched_on: today(),
        fetched_at: now_string(),
        intraday_attempted: req.want_intraday,
        notes,
    })
}

// ---------------------------------------------------------------- EODHD

fn eodhd_get(url: &str, params: &[(&str, String)]) -> Result<Value, String> {
    let (status, body) = get_text(url, params)?;
    if status == 401 || status == 403 {
        return Err(format!("EODHD: Schlüssel ungültig oder Daten nicht im Tarif enthalten (HTTP {status}). {}", body.trim().chars().take(120).collect::<String>()));
    }
    if status == 402 || status == 429 {
        return Err("EODHD: Tageslimit erreicht (kostenlos 20 Abfragen/Tag).".into());
    }
    if status == 404 {
        return Err("EODHD: Symbol nicht gefunden (Format z. B. TUI1.XETRA oder AAPL.US).".into());
    }
    parse_json("EODHD", status, &body)
}

fn eodhd_search(query: &str, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = eodhd_get(
        &format!("https://eodhd.com/api/search/{}", enc(query)),
        &[("api_token", key.to_string()), ("fmt", "json".into()), ("limit", "30".into())],
    )?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .map(|d| SearchHit {
                    symbol: format!("{}.{}", str_of(&d["Code"]), str_of(&d["Exchange"])),
                    name: str_of(&d["Name"]),
                    exchange: format!("{} ({})", str_of(&d["Exchange"]), str_of(&d["Country"])),
                    kind: str_of(&d["Type"]),
                    currency: Some(str_of(&d["Currency"])).filter(|c| !c.is_empty()),
                })
                .collect()
        })
        .unwrap_or_default())
}

fn eodhd_fetch(req: &FetchRequest) -> Result<StockData, String> {
    let mut params = vec![
        ("api_token", req.key.trim().to_string()),
        ("fmt", "json".into()),
        ("period", "d".into()),
    ];
    if let Some(s) = req.start {
        params.push(("from", s.format("%Y-%m-%d").to_string()));
    }
    let v = eodhd_get(&format!("https://eodhd.com/api/eod/{}", enc(&req.symbol)), &params)?;
    let Some(arr) = v.as_array() else {
        return Err(format!("EODHD: unerwartete Antwort: {}", v.to_string().chars().take(160).collect::<String>()));
    };
    let mut daily = BTreeMap::new();
    for d in arr {
        let Ok(date) = NaiveDate::parse_from_str(&str_of(&d["date"]), "%Y-%m-%d") else { continue };
        let (Some(o), Some(h), Some(l), Some(c)) = (num(&d["open"]), num(&d["high"]), num(&d["low"]), num(&d["close"])) else {
            continue;
        };
        daily.insert(date, DailyBar { date, open: o, high: h, low: l, close: c });
    }
    let mut notes = Vec::new();
    if let (Some(s), Some(first)) = (req.start, daily.keys().next()) {
        if (*first - s).num_days() > 20 {
            notes.push(format!(
                "EODHD liefert erst ab {} (kostenloser Tarif: nur 1 Jahr).",
                first.format("%d.%m.%Y")
            ));
        }
    }
    let currency = req.currency_hint.clone().unwrap_or_else(|| guess_currency(&req.symbol));
    Ok(StockData {
        symbol: req.symbol.clone(),
        name: String::new(),
        exchange: req.symbol.rsplit_once('.').map(|(_, e)| e.to_string()).unwrap_or_default(),
        currency,
        source: req.source,
        rows: build_rows(daily, &BTreeMap::new()),
        fetched_from: req.start,
        fetched_on: today(),
        fetched_at: now_string(),
        intraday_attempted: false,
        notes,
    })
}

fn guess_currency(symbol: &str) -> String {
    let suffix = symbol.rsplit_once('.').map(|(_, s)| s.to_uppercase()).unwrap_or_default();
    match suffix.as_str() {
        "US" | "" => "USD",
        "XETRA" | "F" | "DE" | "DEX" | "BE" | "MU" | "STU" | "HM" | "DU" | "PA" | "AS" | "MI" | "MC" | "VI" | "BR" | "LS" | "HE" | "IR" => "EUR",
        "LSE" | "L" | "LON" => "GBp",
        "SW" | "SWX" => "CHF",
        "TO" | "V" | "TRT" => "CAD",
        _ => "",
    }
    .to_string()
}

// ---------------------------------------------------------------- Alpha Vantage

fn alpha_get(params: &[(&str, String)]) -> Result<Value, String> {
    let (status, body) = get_text("https://www.alphavantage.co/query", params)?;
    let v = parse_json("Alpha Vantage", status, &body)?;
    if let Some(e) = v["Error Message"].as_str() {
        return Err(format!("Alpha Vantage: {e}"));
    }
    Ok(v)
}

fn alpha_search(query: &str, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = alpha_get(&[
        ("function", "SYMBOL_SEARCH".into()),
        ("keywords", query.to_string()),
        ("apikey", key.to_string()),
    ])?;
    if let Some(info) = v["Information"].as_str().or(v["Note"].as_str()) {
        return Err(format!("Alpha Vantage: {info}"));
    }
    Ok(v["bestMatches"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|d| SearchHit {
                    symbol: str_of(&d["1. symbol"]),
                    name: str_of(&d["2. name"]),
                    exchange: str_of(&d["4. region"]),
                    kind: str_of(&d["3. type"]),
                    currency: Some(str_of(&d["8. currency"])).filter(|c| !c.is_empty()),
                })
                .collect()
        })
        .unwrap_or_default())
}

fn alpha_fetch(req: &FetchRequest) -> Result<StockData, String> {
    let key = req.key.trim().to_string();
    let needs_full = req.start.is_none_or(|s| (today() - s).num_days() > 140);
    let call = |size: &str| {
        alpha_get(&[
            ("function", "TIME_SERIES_DAILY".into()),
            ("symbol", req.symbol.clone()),
            ("outputsize", size.to_string()),
            ("apikey", key.clone()),
        ])
    };
    let mut notes = Vec::new();
    let mut v = call(if needs_full { "full" } else { "compact" })?;
    if v.get("Time Series (Daily)").is_none() {
        let info = v["Information"].as_str().or(v["Note"].as_str()).unwrap_or_default().to_string();
        if needs_full && info.to_lowercase().contains("premium") {
            notes.push("Alpha Vantage kostenlos: nur die letzten 100 Handelstage.".to_string());
            v = call("compact")?;
        } else if !info.is_empty() {
            return Err(format!("Alpha Vantage: {info}"));
        }
    }
    let Some(series) = v["Time Series (Daily)"].as_object() else {
        let info = v["Information"].as_str().or(v["Note"].as_str()).unwrap_or("keine Daten");
        return Err(format!("Alpha Vantage: {info}"));
    };
    let mut daily = BTreeMap::new();
    for (d, bar) in series {
        let Ok(date) = NaiveDate::parse_from_str(d, "%Y-%m-%d") else { continue };
        if req.start.is_some_and(|s| date < s) {
            continue;
        }
        let (Some(o), Some(h), Some(l), Some(c)) =
            (num(&bar["1. open"]), num(&bar["2. high"]), num(&bar["3. low"]), num(&bar["4. close"]))
        else {
            continue;
        };
        daily.insert(date, DailyBar { date, open: o, high: h, low: l, close: c });
    }
    let currency = req.currency_hint.clone().unwrap_or_else(|| guess_currency(&req.symbol));
    Ok(StockData {
        symbol: req.symbol.clone(),
        name: String::new(),
        exchange: String::new(),
        currency,
        source: req.source,
        rows: build_rows(daily, &BTreeMap::new()),
        fetched_from: req.start,
        fetched_on: today(),
        fetched_at: now_string(),
        intraday_attempted: false,
        notes,
    })
}
