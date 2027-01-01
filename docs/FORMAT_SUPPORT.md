# Datenformate und neue Funktionen ab 0.7.1

Die Parser sind eigenständige Rust-Implementierungen. Als funktionale Referenzen
wurden IMCtermite, ImcFamosFile und FamosIMC3-Converter verwendet. Die folgende
Tabelle beschreibt die implementierte Unterstützung, nicht sämtliche denkbaren
Varianten eines Herstellerformats.

| Format | Import | Export | Umfang und Grenzen |
|---|---|---|---|
| IMC2/FAMOS RAW/DAT | ja | ja | Integer 8/16/32/48/64 Bit, float32/64, digitale 16-Bit-Wörter, Bitkanäle, Little-/Big-Endian beim Lesen; Skalierung, Codepage, Ringpuffer, verschachtelte Daten, Mehrkanalfelder, gemeinsame X-Achsen und XY; komplexe Felder 4/5/6 mit zweiter Komponente; Gruppen, Texte, Einzelwerte und Kanaltrigger |
| IMC3 RAW/DAT | begrenzt | nein | Strukturierte, unkomprimierte RN1-Bündel (Mehrkanal und explizites XY) und indexierte RC5-Messungen (numerische Kanäle); CM1-Kalibrierung, Kanal-/Gruppen-/Textmetadaten und Trigger. Das bisherige Einkanal-Float32-Layout bleibt unterstützt. |
| CSV/TSV/TXT/ASC | ja | CSV/TSV/TXT | Wählbare Zeitspalte/-einheit beim Import; getrennte X/Y-Spalten je Kanal beim Export; frei wählbares Trennzeichen, korrektes Quoting, optionale absolute UTC-Zeitstempel. Zahlenexport mit Dezimalpunkt. |
| WAV | ja | nein | Unkomprimiertes Little-Endian RIFF/WAVE: Integer-PCM 8/16/24/32 Bit, IEEE-Float 32/64 Bit und entsprechende Extensible-Varianten. Amplituden relativ zur digitalen Vollaussteuerung, keine physikalische Kalibrierung. |
| Excel XLSX/XLSM/XLS/XLSB, ODS | ja | XLSX | Bestehender Tabellenimport; beim Export Messdaten oder Berichte, ohne Office-Laufzeit |
| JSON | ja | ja | Suite-Datensatzschema mit Metadaten, komplexer zweiter Komponente und exakten 64-Bit-ADC-Werten. NaN als `null`, ±Unendlich als explizite Zeichenfolge. Metadatenliste ohne Messwerte über CLI. |
| HDF5 | ja | ja | Komprimiertes Suite-Schema, Hartwich-Konverterlayout und klar definierte `/channels/name/value`-Gruppen; beliebige HDF5-Hierarchien und multidimensionale Arrays werden nicht als Messkanäle geraten. |
| Parquet | ja | ja | Komprimiertes Suite-Schema mit Metadaten und typisierten 64-Bit-Werten; zusätzlich flache numerische Tabellen. Fehlende/mehrdeutige Zeitinformation erzeugt keine erfundene Abtastrate. |
| PDF/DOCX/PPTX | nein | ja | Analyseberichte mit denselben Diagrammen, Tabellen und Beschriftungen |

## Bewusste Grenzen

- IMC2-Datentypen 9 (Transitional Recording) und 10 (ASCII-Timestamps) sind mangels
  verifiziertem Binärlayout in der Suite nicht implementiert. Die TSA-Beispiele
  im neueren IMCtermite-Fork sind keine allgemeine Unterstützung aller Varianten.
- IMC2: CS-Blöcke der Version 2 werden auch ZLIB-komprimiert gelesen; unbekannte
  Versionen und Kompressionsarten werden abgewiesen. NT Version 2 wird mit der
  gespeicherten Zeitzone nach UTC umgerechnet. NT Version 1 enthält keine Zeitzone:
  Die Uhrzeit bleibt wie aufgezeichnet, ein Importhinweis macht darauf aufmerksam.
- Numerische IMC2-Ereigniskanäle (`Cv`/`CV`) haben je Ereignis eine eigene Zeitbasis
  und werden mit Importwarnung übersprungen, nicht zu einem Signal verbunden.
- Aneinandergehängte IMC2-Dateien werden je Aufnahme (`CF`) aufgelöst. Bei
  doppelten CS-Indizes innerhalb einer Aufnahme gilt mit Importwarnung der erste
  Block nach der Kanalbeschreibung.
- Kompression, Ereignis-/TSA-Kanäle, Bitkanäle und Hüllkurvenblöcke werden bei
  strukturiertem IMC3 nicht dekodiert. Z-Achsenangaben sind Metadaten.
- BUS-Extraktionsregeln und proprietäre Ereignisreferenzen werden als Zusatzdaten
  erhalten und mit Hinweis versehen; es erfolgt keine vollständige BUS-/CAN-Dekodierung.
- Puffersegmente einschließlich Zeitlücken werden erhalten. CZ-/Ereignismetadaten
  stellen noch keine vollständige dreidimensionale oder ereignisbasierte Auswertung dar.
  Unter **Messdaten → Metadaten und Importhinweise → Aufnahmesegmente als einzelne Kanäle anzeigen** lassen sich
  zusammenhängende Segmente als eigene Kanäle übernehmen. FFT, Filter und andere
  gleichmäßig abtastende DSP-Verfahren weisen ungleichmäßige Zeitraster und
  Segmentlücken ab. Eine ausdrücklich gesetzte manuelle Abtastrate überschreibt
  diese Prüfung; sie rekonstruiert keine fehlenden Messwerte.
- 64-Bit-Rohwerte bleiben exakt in den Metadaten und binären Exporten erhalten.
  Physikalische Berechnungen verwenden `f64`; oberhalb 2^53 sind nicht mehr alle
  Ganzzahlen darin exakt darstellbar. Der Import weist darauf hin.
- RAW-Export stellt physikalische Werte als float64 dar; konsistente exakte
  64-Bit-Rohwerte behalten die Kalibrierung. Nicht darstellbare Kombinationen werden
  abgewiesen. JSON/HDF5/Parquet eignen sich zum vollständigen Suite-Austausch.

## Tabellenimport (CSV und Excel)

- Wiederholte X-Spalten des eigenen Exports (`Kanal: X [s]` in CSV, `Zeit [s]` in
  Excel) gelten jeweils für die folgenden Messspalten. Kanäle mit verschiedenen
  Abtastraten behalten so ihre Zeitachse. Eine manuell gewählte Zeitspalte oder
  Abtastrate gilt dagegen für die ganze Tabelle.
- Fortsetzungsblätter `Name (2)`, `Name (3)` mit gleicher Kopfzeile werden angehängt.
  Weitere Blätter mit Daten werden nicht gelesen und als Importwarnung genannt.
- Tausendertrennzeichen werden nur eindeutig erkannt (`1.234,5`, `1,234.5`,
  `1.234.567`), nicht bei `1.234`. Nicht lesbare Zellen im Messbereich gelten als
  fehlend; eine Importwarnung nennt Spalte und Anzahl.
- Gerundete Zeitstempel ergeben ein gleichmäßiges Raster, wenn jede Abweichung
  durch die letzte gedruckte Stelle erklärbar ist und der Zeitschritt mindestens
  zehn Einheiten dieser Stelle beträgt. Lücken und größerer Jitter bleiben erhalten.

## Stromstoß und Peak

Unter **Messdaten** wird der gemessene Peak direkt an der Kurve beschriftet,
wahlweise nur im sichtbaren Ausschnitt. Die Auswahl erfolgt aus Originalsamples,
vor der Min-/Max-Reduktion für die Anzeige. Negative Stromstöße und Randpunkte
werden berücksichtigt. Messcursor A/B rasten ebenfalls an Originalsamples ein.

Unter **Auswertung → Strom & Spannung** bietet **Peak im Diagramm** zusätzlich
Zeitfenster, Polarität, Grundwert und Breitenpegel. Die Pulsbreite wird durch
lineare Interpolation der Flanken bestimmt; Ladung und I²t gelten nur für das
angezeigte Breitenintervall und werden auf Ampere umgerechnet. Fehlende Flanken,
Messlücken und Segmentgrenzen liefern keine erfundene vollständige Pulsbreite.
Der analoge Spitzenwert zwischen zwei Abtastpunkten ist nicht rekonstruierbar.

Die Zeitfenster für Pulse, Prüfungen und den selektiven IMC3-Import schließen
beide Grenzen ein. Bei gleichmäßigem Raster zählt zum Beispiel der Messwert
nach drei Schritten von 0,1 s zum Fenster von 0 bis 0,3 s. Für die Pulsbreite,
Ladung und I²t verwendet die Suite die Zeitabstände direkt im Abtastraster.

Für automatische Prüfungen mit `imc_test` und `imc_finalize` brauchen Tabellen
eine vollständig belegte, streng steigende Zeitspalte mit erkennbarer Einheit,
etwa `Zeit [ms]`. Mehrere deklarierte Zeitspalten müssen nach der Umrechnung
in Sekunden dasselbe Raster ergeben. Bei fehlender oder mehrdeutiger Zeitachse
lautet das Urteil „nicht entscheidbar“ (Exitcode 2). In der Oberfläche lässt
sich die Achse unter **Messdaten → Zeitachse des Tabellenimports** festlegen.
Anschließend kann die Messung etwa als JSON exportiert und geprüft werden.

## Powercurve

**Auswertung → Strom & Spannung → Powercurve / XY** stellt den Hauptkanal als Y
über dem Zweitkanal X dar, zum Beispiel Leistung über Drehzahl oder
Windgeschwindigkeit. Messpunkte, Klassenmittel, Minimum und Maximum sind sichtbar.
Alle gültigen zugeordneten Messpunkte gehen in die Klassenstatistik ein. Bei
unterschiedlichen Zeitrastern wird über den gemeinsamen Bereich interpoliert.
Eine Leistungskennlinie ist keine automatische Windturbinen-Zertifizierung.

## Stapelkonvertierung

```sh
imc_convert messungen/ --recursive --pattern '*.raw' --format h5 --output ausgabe/
imc_convert a.raw b.dat --combine --format parquet --output ausgabe/
imc_convert messung.raw --per-channel --delimiter ';' --format csv --output ausgabe/
imc_convert messung.raw --absolute-time --format csv --output ausgabe/
imc_convert messung.raw --list
imc_convert messungen/ --recursive --check --status-json
imc-info messung.raw --keys --values 5 --json --strict
```

Vorhandene Ausgaben werden nur mit `--overwrite` ersetzt. Quelldateien dürfen nie
als Ziel verwendet werden. Unter Linux installiert das Paket zusätzlich den
Aufrufnamen `imc-convert`.

Ausgaben heißen nach der Eingabedatei. Importwarnungen erscheinen immer auf stderr.
Tabellen ohne Zeitspalte werden mit angenommenen 1000 Hz gelesen und gemeldet;
`--rate HZ` legt die Abtastrate fest.

Ohne `--combine` wird jeweils nur eine Eingabedatei verarbeitet. `--list` gibt
keine Samples aus, liest die Dateien aber weiterhin mit dem normalen Importer.
`--check` prüft Import und Struktur, keine fachlichen Prüfstands-Grenzwerte.
`--status-json` dokumentiert pro Eingabe das Importergebnis und pro Ausgabedatei
den Exportstatus. Bei Einzelkonvertierung bleiben Teilerfolge erhalten.
Bei `--combine` wird nichts geschrieben oder überschrieben, wenn eine
Eingabedatei fehlschlägt. Ein Fehler ergibt einen Exitcode ungleich null.

`imc-info --json` liefert eine versionierte Diagnose auch bei Importfehlern.
Mit `--keys` werden Blockkennungen und Bytepositionen ausgegeben, mit
`--values N` bis zu N X/Y-Paare pro Kanal. `--strict` behandelt
Importhinweise für automatisierte Prüfungen als Warnstatus mit Exitcode 3;
Datei- und Importfehler ergeben Exitcode 1.

Abgeleitete Kanäle enthalten Operation, Eingangskanalnamen, relevante
Parameter und Suite-Version als strukturierte Herkunftsinformation.
JSON, HDF5 und Parquet erhalten diese Daten; in der Oberfläche können
die Metadaten ohne Messwert-Arrays als JSON kopiert werden.

## Selektiver IMC3-Import

Für strukturierte RN1- und RC5-Dateien liest `imc-info FILE --preview --json`
den Kanalindex, nicht die Samplearrays. `imc_convert --channel NAME` wählt
einen exakten Anzeigenamen aus und kann wiederholt werden. `--time-window A B`
begrenzt Zeitkanäle auf das inklusive Intervall in Sekunden, relativ zu
jedem einzelnen Kanal. Es erfolgt kein Abgleich mit den absoluten Triggerzeiten oder
zwischen den Kanälen. Der Import erfolgt, ohne zu
interpolieren oder die X-Achse auf null zu verschieben. Bei expliziten Zeitachsen
werden die X-Werte zur Validierung gelesen, bei gleichmäßigem Raster wird der
gewählte Bereich direkt adressiert. Zeitlich beschnittene Ausgaben dokumentieren
den Ausschnitt und tragen eine Importwarnung für nachgelagerte Prüfungen.

`imc-info FILE --quality --json` untersucht dagegen die eingelesenen Samples,
Trigger und bekannten Segmentgrenzen. Es macht keine Aussage zur
Synchronisation der Uhren verschiedener Geräte.
