# IMC Scientific Suite v1.0.1

> **Unabhängiges Projekt:** Ich, der Entwickler dieser Anwendung, und die IMC Scientific Suite stehen in keiner geschäftlichen, organisatorischen oder sonstigen Verbindung zur imc Test & Measurement GmbH. Die Suite ist kein offizielles imc-Produkt und wird von imc weder entwickelt noch unterstützt oder empfohlen. Die Bezeichnungen imc und FAMOS dienen hier ausschließlich der Beschreibung der unterstützten Messdaten und Formate.
>
> **Independent project:** The developer and IMC Scientific Suite are not affiliated with imc Test & Measurement GmbH. This is not an official imc product and is not developed, supported or endorsed by imc. The names imc and FAMOS are used only to describe supported measurement data and formats.

**Messdaten öffnen, Signale analysieren und Prüfergebnisse nachvollziehbar dokumentieren.**

Die IMC Scientific Suite ist eine native Rust-Desktopanwendung für Messdaten aus imc/FAMOS sowie für Tabellen und offene Austauschformate. Sie verbindet interaktive Kurven, Signal- und Schwingungsanalyse, automatisierte Grenzwertprüfung und Berichtsexport in einer Anwendung. Die Oberfläche lässt sich zwischen Deutsch und Englisch umschalten.

**Vom Python-Prototyp zur Rust-Anwendung:** Ausgangspunkt war ein Python-Programm mit rund **20.000 Zeilen Code**. Mit Unterstützung von **OpenAI GPT6.2 Sol** und **Anthropic Claude Opus 5.5** wurde die Implementierung überarbeitet und als native Rust-Desktopanwendung neu umgesetzt. Die veröffentlichte Desktopanwendung benötigt keine Python-Laufzeit.

**Dank an die Referenzprojekte.** Die Arbeit ihrer Autorinnen, Autoren und Mitwirkenden war eine wichtige Grundlage für Formatabgleich, Optimierung und Tests der Rust-Implementierung:

- **[RecordEvolution/IMCtermite](https://github.com/RecordEvolution/IMCtermite):** IMC2-Feldbelegung und Vergleichsmessungen.
- **[jgoedeke/IMCtermite](https://github.com/jgoedeke/IMCtermite):** Referenz für strukturierte IMC3-Mehrkanaldateien, RN1/RC5 und explizite XY-Achsen.
- **[Apollo3zehn/ImcFamosFile](https://github.com/Apollo3zehn/ImcFamosFile):** Komponenten- und Kanalzuordnung, Metadaten, komplexe Felder und RAW-Schreibmodell.
- **[Hartwich/FamosIMC3-Converter](https://github.com/Hartwich/FamosIMC3-Converter):** öffentlich dokumentierte IMC3-Blöcke und HDF5-Interoperabilität.

Referenzstände, Lizenzen und mitgelieferte Abhängigkeiten sind in den [Drittanbieterhinweisen](THIRD_PARTY_NOTICES.md) dokumentiert.

[Quellcode v1.0.1](https://github.com/Djelli96/IMCScientificSuite/tree/v1.0.1) · [Installationspakete](https://github.com/Djelli96/IMCScientificSuite/releases) · [Datenformate](#datenformate) · [Prüfprofile](#prüfprofile-und-serienvergleich) · [English](#english)

![Messdatenansicht mit Kanalwahl, gekoppelten Kurven und Messcursor](docs/screenshots/v095_01_daten.png)

## Installation

Die verfügbaren Installer und Prüfsummen stehen unter [GitHub Releases](https://github.com/Djelli96/IMCScientificSuite/releases). Prüfe die Versionsnummer im Dateinamen. Falls das gewünschte Paket fehlt, kannst du die Suite [aus dem Quellcode bauen](#aus-dem-quellcode-bauen). Eine Installation aus einem fertigen Paket benötigt weder Rust noch Python.

| Plattform | Paket | Installation |
| --- | --- | --- |
| Windows x64 | `Didi-Scientific-IMC-Suite-Setup-<Version>-x64.msi` | MSI öffnen und den Anweisungen folgen. Die Anwendung erscheint im Startmenü. |
| Linux amd64 | `didis-scientific-imc-suite_<Version>_amd64.deb` | Im Downloadordner `sudo apt install ./Dateiname.deb` ausführen. Dabei `Dateiname.deb` durch den Paketnamen ersetzen. |

Das Debian-Paket enthält die Mindestversion von GLIBC und die benötigten Systembibliotheken als Paketabhängigkeiten. Es ist nicht für jede ältere Linux-Distribution geeignet.

### Neu in v1.0.1

**Korrekturversion.** Einige Auswertungen liefern andere Zahlen als v1.0.0. Werte Nachweise, die auf den folgenden Funktionen beruhen, bitte neu aus.

- **Auswertungen:** Leistung und Effektivwerte gelten für die ganze Aufzeichnung. THD, Bandpässe ab Ordnung 6, FFT-Amplituden, STFT, Oktavbänder, Sprungantwort und mittlere Drehzahl sind korrigiert.
- **Import:** Tausendertrennzeichen in CSV und Excel, neuere FAMOS-Datenblöcke (`CS` Version 2) und eigene Exporte mit mehreren Abtastraten werden richtig gelesen.
- **Berichte und Kurven:** Diagramme zeigen keine Spitzen mehr, die in den Messdaten fehlen.
- **Sicherheit:** Die HDF5-Bibliothek ist gegen RUSTSEC-2026-0719 aktualisiert.

Alle Änderungen stehen im [Änderungsprotokoll](CHANGELOG.md).

### Neu in v1.0.0

- Grenzwertprüfungen berücksichtigen Messwerte an den Grenzen von Zeitfenstern auch bei Nachkommastellen korrekt.
- Die Signalberechnung erhält Messlücken. Pulsbreiten und Integrale bleiben auch bei großen Zeitstempeln präzise.
- Die Oberfläche verwirft veraltete Analyseergebnisse, wenn sich die Auswahl ändert.
- Der Export schützt die Quelldatei vor Überschreiben. Beim erneuten Einlesen von JSON bleiben die exportierten Gleitkommawerte erhalten.

### Was v0.9.5 ergänzt

- **Selektiver IMC3-Import:** Kanalindex ohne Sample-Dekodierung, kanalselektives Laden und relative Zeitfenster.
- **Mehr Analyse:** H1-Frequenzgang und Kohärenz, lückenerhaltendes Resampling, Ordnungsanalyse mit Anti-Aliasing und Rainflow-Matrix.
- **Reproduzierbare Prüfungen:** versionierte Prüfprofile, PDF-/JSON-Nachweise, Übergabe abgeschlossener Aufnahmen aus STUDIO und Referenzlaufvergleich.
- **Robustere Verarbeitung:** korrigierte Zeitachsen und Importfälle, Ausgabe großer Excel-Datenblöcke auf mehreren Blättern und atomarer Ersatz von Exportdateien.

## In drei Schritten zur ersten Auswertung

1. **Messdaten:** Eine Aufnahme über **Öffnen** oder per Drag-and-drop laden. Für den Einstieg gibt es im Dateimenü eine integrierte Beispielmessung. In der Kanalliste die gewünschten Signale einblenden.
2. **Auswertung:** Je nach Aufgabe z. B. **Strom & Spannung**, **Frequenz**, **Schwingung** oder **Mechanik & Ereignisse** wählen. Primär- und Zweitkanal können unterschiedliche Rollen haben, etwa Eingang und Ausgang beim Frequenzgang.
3. **Bericht:** Interessante Ergebnisse sammeln und als PDF, Word, PowerPoint, Excel oder Text ausgeben. Messwert- und Berichtsexport sind getrennt.

Die Kurvenansicht bietet Zoom, Verschieben, gekoppelte Zeitachsen und überlagerte Kanäle gleicher Einheit. Messcursor A/B rasten an aufgenommenen Samples ein und zeigen Werte und Differenzen. Die Anzeige reduziert lange Kurven; für Peak und Cursor bleiben die Originalsamples maßgeblich.

## Funktionen

### Stromstoß und XY-Kennlinie

**Stromstoß:** Die Peak-Markierung zeigt den tatsächlich aufgezeichneten Spitzenwert — im gesamten Kanal oder im sichtbaren Ausschnitt. Die Pulsauswertung berücksichtigt Polarität, Grundwert, Zeitfenster und Breitenpegel. Sie meldet Peakzeit, Sampleindex und interpolierte Pulsbreite sowie bei Stromkanälen Ladung und I²t im gefundenen Breitenintervall. Fehlende Flanken und Aufnahmelücken werden nicht durch erfundene Pulsbreiten ersetzt. Eine analoge Spitze zwischen zwei Samples ist nicht rekonstruierbar.

![Synthetischer Stromstoß mit Peak-Marker, Zeitpunkt und Samplewert](docs/screenshots/v095_07_stromstoss.png)

**XY-Kennlinie:** Der Hauptkanal bildet Y, der Zweitkanal X, z. B. Leistung über Drehzahl. Die Ansicht zeigt die Punktwolke und Klassenmittel, Minimum und Maximum. Standardabweichung und Punktzahl je Klasse ergänzen die Auswertung. Unterschiedliche Zeitraster werden, sofern möglich, im gemeinsamen Zeitbereich unter Berücksichtigung der Triggerzeiten ausgerichtet.

![XY-Kennlinie mit Messpunktwolke und Klassenstatistik](docs/screenshots/v095_08_powercurve.png)

### Signal-, Frequenz- und Schwingungsanalyse

| Bereich | Was die Suite auswertet |
| --- | --- |
| Zeitbereich und Statistik | Kennwerte, Verteilungen, Histogramme, Peaks, Trends, Hüllkurve und Autokorrelation |
| Frequenz und Zeit-Frequenz | FFT, Welch-PSD, Oktav-/Terzbänder, STFT, Spektrogramm, Wavelet und Wasserfall; H1-Frequenzgang mit Betrag, Phase, Kreuzleistungsdichte und Kohärenz auf gemeinsamem aufgezeichnetem Zeitraster |
| Filter und Qualität | Filter als abgeleitete Kanäle, Zeitgitter und Kanalabgleich, Ausreißer, Messunsicherheit und Hinweise zur Aufnahmequalität |
| Korrelation | Pearson, Spearman, Kendall und Kreuzkorrelation mit Zeitversatz |
| Schwingung | Beschleunigung integrieren, Geschwindigkeit ausgeben, Hüllkurvenspektren mit Lagerfrequenzen, Tacho-/Ordnungsanalyse und ausgewählte ISO-/DIN-Auswerteverfahren |
| Elektrik | RMS, Harmonische, THD, Wirk-/Blind-/Scheinleistung, Leistungsfaktor, Welligkeit, Einschaltstrom und Pulsauswertung |
| Mechanik und Ereignisse | Rainflow einschließlich Amplitude–Mittelwert-Matrix und fester Klassen, Wöhlerlinie/Miner-Schaden, Drehzahl, Schwellwertereignisse, Sprungantwort und Kanalrechner |

Beim Heruntertakten werden regelmäßige Aufnahmeblöcke separat vorgefiltert; Aufnahmelücken werden nicht überbrückt. Das ursprüngliche Signal bleibt erhalten. Bei ausreichend langer Drehzahländerung zeigt die Tacho-/Ordnungsanalyse zusätzlich eine Ordnungskarte nach Drehzahlklasse. Eigene Auswerteverfahren ersetzen keine Zertifizierung.

| Frequenzanalyse | Schwingungsanalyse |
| --- | --- |
| ![Frequenzanalyse der Beispielaufnahme](docs/screenshots/v095_04_frequenz.png) | ![Schwingungsanalyse der Beispielaufnahme](docs/screenshots/v095_02_schwingung.png) |

### Berichte und Datenqualität

Datei- und Kanaltrigger, getrennte Aufnahmesegmente sowie bekannte Lücken und ungültige Samples werden separat ausgewiesen. Triggerzeiten allein belegen keine Gerätesynchronisation. Auf Wunsch lassen sich Segmente als eigene Kanäle untersuchen. Abgeleitete Signale dokumentieren ihre Herkunft und Verarbeitung; diese Informationen bleiben in JSON, HDF5 und Parquet erhalten.

![Berichtsbereich der IMC Scientific Suite](docs/screenshots/v095_06_bericht.png)

## Datenformate

| Format | Import | Export | Hinweise |
| --- | --- | --- | --- |
| IMC2 / FAMOS RAW, DAT | Ja | Ja | Skalierung, Codepages, Ringpuffer, Gruppen, Mehrkanalfelder, gemeinsame X-Achsen, XY, komplexe Werte und Kanaltrigger |
| IMC3 RAW, DAT | Begrenzt | — | Unkomprimierte RN1-Bündel, indexierte RC5-Messungen und unterstütztes Einkanal-Layout; bei strukturiertem IMC3 auch Kanalindex ohne Sample-Dekodierung |
| CSV, TSV, TXT, ASC | Ja | CSV, TSV, TXT | Wählbare Zeitspalte und -einheit; getrennte X/Y-Spalten beim Export |
| XLSX, XLSM, XLS, XLSB, ODS | Ja | XLSX | Messdaten und Berichte ohne Office-Installation |
| WAV | Ja | — | Unkomprimiertes RIFF/WAVE PCM und IEEE-Float; Amplituden relativ zur digitalen Vollaussteuerung |
| JSON, HDF5, Parquet | Ja | Ja | Definierte Austauschschemata mit Metadaten; zusätzlich ausgewählte externe HDF5-Layouts und flache Parquet-Tabellen |
| PDF, DOCX, PPTX | — | Ja | Analyseberichte mit Tabellen und Abbildungen |

Komprimiertes IMC3, IMC3-Export, IMC2-Typen 9/10 und vollständige BUS-/CAN- bzw. TSA-Ereignisdekodierung sind nicht implementiert. Die Suite interpretiert unbekannte Binärformate und HDF5-Hierarchien nicht auf Verdacht als Messwerte. Für physikalische Berechnungen verwendet sie `f64`; exakte ADC-Rohwerte können separat erhalten bleiben. Die Details stehen unter [Datenformate und Funktionsgrenzen](docs/FORMAT_SUPPORT.md).

## Prüfprofile und Serienvergleich

Über **Datei → Prüfprofile** lassen sich versionierte JSON-Profile mit mehreren Kanälen anlegen und auf abgeschlossene Aufnahmen anwenden. Ein Prüflauf meldet Einzelgrenzen und Gesamturteil, z. B. für Spitzenbetrag, Pulsbreite, Ladung, I²t oder Mindestspannung. Zeitfenster, Einheiten, Kanäle und Grenzen müssen zum Prüfverfahren passen; das [Beispielprofil](examples/acceptance-profile.json) dient als Vorlage, nicht als Prüfstandard.

```bash
imc_test versuch.raw --profile examples/acceptance-profile.json --pdf pruefbericht.pdf > ergebnis.json
imc_test versuch.raw --channel 'Strom L1' --expect-unit A --peak-min 10 --peak-max 30 --width-max 0.0005
```

Bei auswertbarem Import hat ein bestätigtes Nichtbestehen Vorrang vor anderen nicht entscheidbaren Einzelprüfungen. Nicht ausdrücklich zugelassene Importwarnungen machen den Lauf nicht entscheidbar; sie bleiben im Ergebnis sichtbar. Die CLI liefert Exitcode `0` für bestanden, `1` für nicht bestanden, `2` für nicht entscheidbar und `3` für Aufruf- oder Ausgabefehler.

Berichtssprache und übersetzte Meldungen von `imc_test`, `imc_finalize`, `imc_compare_runs`, `imc_studio`, `imc_convert` und `imc-info` richten sich nach der Umgebungsvariable `SUITE_LANGUAGE`: `en` für Englisch, sonst Deutsch. In der Oberfläche bestimmt sie die Startsprache. Hilfetexte und ein Teil der Fehlermeldungen liegen nur in einer Sprache vor.

```bash
SUITE_LANGUAGE=en imc_test versuch.raw --profile examples/acceptance-profile.json --pdf report.pdf > result.json
```

Unter PowerShell wird die Variable vorher mit `$env:SUITE_LANGUAGE = 'en'` gesetzt.

Der Serienvergleich stellt identische Prüfprofile und Kriterien einem Referenzlauf gegenüber. Fehlende Ergebnisse werden nicht als null gewertet und die ursprünglichen Prüfurteile bleiben unverändert.

```bash
imc_compare_runs referenz.json lauf-02.json lauf-03.json > vergleich.json
```

### Zusammenarbeit mit imc STUDIO

- **Experiment öffnen:** Der Windows-Launcher kann ein vorbereitetes `.imcstudio`-Experiment oder einen `imcDB://`-Verweis an imc STUDIO übergeben. Mess- und Sequencer-Start verlangen in der Oberfläche eine Bestätigung. Der Start des Programms ist keine Bestätigung der Messung.
- **Abgeschlossene Datei bewerten:** [STUDIO-Dateiübergabe](docs/STUDIO_TEST_HANDOFF.md) mit `imc_finalize` speichert PDF, JSON und SHA-256-Manifest unter einer eindeutigen Lauf-ID. Identische Wiederholungen verwenden vorhandene Ergebnisse; Konflikte überschreiben sie nicht.
- **Lokale Vorschau:** [NDJSON-Vorschau](docs/LOCAL_MEASUREMENT_PREVIEW.md) für Simulation, Replay oder einen lokalen Sender. Sie ist keine direkte Hardware- oder STUDIO-Live-Anbindung und steuert kein angeschlossenes Gerät.

## Stapelkonvertierung und Diagnose

Die Pakete liefern neben der Desktopanwendung diese Werkzeuge:

| Programm | Aufgabe |
| --- | --- |
| `imc-info` | Dateistruktur, Kanäle, Trigger und Importwarnungen untersuchen |
| `imc_convert` | Messdateien auswählen, prüfen und im Stapel konvertieren |
| `imc_test` | Einen Puls oder ein Mehrkanal-Prüfprofil bewerten |
| `imc_finalize` | Einen abgeschlossenen Prüflauf mit Bericht und Manifest archivieren |
| `imc_compare_runs` | Vergleichbare Prüfläufe gegenüber einem Referenzlauf auswerten |
| `imc_studio` | Experimente unter Windows öffnen; außerdem Simulations- und Replay-Daten ausgeben |

Unter Windows stehen die Programme im Installationsordner unter `%LOCALAPPDATA%\Didi's Scientific IMC Suite`; auf Linux gibt es zusätzlich die Aufrufnamen `imc-convert` und `scientific-suite`.

```bash
imc-info versuch.raw --preview --json
imc-info versuch.raw --quality --json --strict
imc_convert versuch.raw --channel 'Strom L1' --time-window 0 0.01 --format parquet
imc_convert messungen/ --recursive --pattern '*.raw' --check --status-json
imc_convert messungen/ --recursive --pattern '*.raw' --format h5 --output ausgabe/
```

`--preview` liest den Index einer strukturierten IMC3-Datei. Ein Zeitfenster für den selektiven Import bezieht sich relativ auf jeden ausgewählten Kanal, nicht auf eine synchronisierte UTC-Achse. `--check` prüft Import und Struktur und erzeugt keine Messdateien. `--status-json` protokolliert die Ergebnisse. `--combine` schreibt kein Teilergebnis, wenn eine Eingabedatei fehlschlägt. Vorhandene Ausgaben werden nur mit `--overwrite` ersetzt; ein fehlgeschlagener Schreibvorgang erhält die alte Datei.

## Aus dem Quellcode bauen

Rust ab Version 1.96, CMake, ein C/C++-Compiler und die Systembibliotheken für Grafik und Schrift werden zum Bauen benötigt. Die Anwendung selbst braucht keine Python-Laufzeit. Die [optionalen Python-Bindings](bindings/python/README.md) verwenden dieselben Rust-Importer und -Exporter ohne GUI-Abhängigkeiten.

```bash
cargo build --locked --release --bins
cargo test --locked
cargo clippy --locked --all-targets
cargo build --locked --release --no-default-features --bins
```

Der letzte Befehl baut nur die Kommandozeilenprogramme. Die Desktopanwendung startet mit `cargo run --locked --release --bin scientific_suite`.

Für lokale Pakete gibt es [den Linux-Build](installer/build-linux.sh), [den nativen Windows-Build mit WiX 6](installer/build.ps1) und [den Windows-Crossbuild unter Linux](installer/build-windows.sh). Die Paketdateien landen unter `target/installer`.

## Herkunft und Lizenz

Die Suite steht unter [Apache-2.0](LICENSE). Die Rust-Formatmodule sind eigenständig implementiert. [Drittanbieterhinweise](THIRD_PARTY_NOTICES.md) dokumentieren Format-Referenzen und mitgelieferte Abhängigkeiten. imc und FAMOS sind Marken ihrer jeweiligen Inhaber; die Suite ist kein offizielles imc-Produkt.

## English

**IMC Scientific Suite v1.0.1** is a native Rust desktop application for measurement analysis, signal processing and reproducible test reports. Its German and English interface separates **Measurements**, **Analysis** and **Report**.

The project started as a Python program of around **20,000 lines of code** and was reworked and rebuilt as a native Rust desktop application with help from **OpenAI Codex** and **Anthropic Claude**. Thanks to the contributors to **RecordEvolution/IMCtermite**, **jgoedeke/IMCtermite**, **Apollo3zehn/ImcFamosFile** and **Hartwich/FamosIMC3-Converter**. Their work served as technical references for format compatibility, optimization and cross-checks. See the [third-party notices](THIRD_PARTY_NOTICES.md) for attribution and licensing details.

- Work with supported IMC2/IMC3 recordings, spreadsheets, WAV, JSON, HDF5 and Parquet.
- Inspect sampled peaks, cursor differences, pulse width, charge and I²t; make XY curves, spectra, transfer functions, order maps and Rainflow matrices.
- Set the environment variable `SUITE_LANGUAGE=en` for English reports and messages from the command-line tools, and to start the desktop application in English.
- Evaluate completed acquisitions against test profiles and compare runs against a reference. Export measurement data separately from PDF, Word, PowerPoint and Excel reports.

See [GitHub Releases](https://github.com/Djelli96/IMCScientificSuite/releases) for available Windows x64 MSI and Linux amd64 DEB packages. Check the version in the filename or build from the [v1.0.1 source](https://github.com/Djelli96/IMCScientificSuite/tree/v1.0.1). The installed applications do not need Rust or Python. STUDIO integration opens experiments or hands off **completed** recordings; it is not a live hardware-control interface.
