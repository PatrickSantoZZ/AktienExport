# Aktien-Export

Kleines Windows-Programm (eine einzelne .exe, keine Installation): Aktien suchen, beliebig viele in eine Liste
aufnehmen, Tageskurse ansehen und als Excel-Tabelle exportieren.

Spalten je Handelstag: **Datum, Open, Close, Min, Max, Median**

- Zeitraum frei einstellbar (Tage/Wochen/Monate/Jahre oder alles), Schnellwahl 1 M … 5 J
- Median wahlweise **aus Stundenkursen** (echter Tages-Median, bis 2 Jahre zurück) oder aus Open/High/Low/Close
- Einzelansicht mit Diagramm und Tabelle, Vergleichsansicht aller Aktien in %
- Excel: ein Blatt je Aktie (oder je Aktie eine Datei), echte Datumswerte, Währungsformat, Filter,
  optional Diagramm, Info-Blatt mit Quelle und Hinweisen
- Liste und Einstellungen bleiben nach dem Schließen erhalten

## Datenquellen

| Quelle | Schlüssel | Hinweise |
|---|---|---|
| Yahoo Finance | nein | weltweit inkl. XETRA (`.DE`), Suche nach Name/ISIN, Stundenkurse |
| Twelve Data | kostenlos | 800 Abfragen/Tag, gratis nur US-Börsen, Stundenkurse |
| EODHD | kostenlos | 20 Abfragen/Tag, 1 Jahr Verlauf, XETRA (`.XETRA`) |
| Alpha Vantage | kostenlos | 25 Abfragen/Tag, gratis letzte 100 Handelstage, XETRA (`.DEX`) |

Kurse sind nicht dividendenbereinigt (echte gehandelte Preise). Angaben ohne Gewähr.

## Bauen

```
cargo build --release
```

Ergebnis: `target/release/aktien_export.exe` (Laufzeitbibliothek statisch gelinkt, läuft ohne Zusatzpakete).
