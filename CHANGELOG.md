# Änderungen

## Unreleased

### Sicherheit

- `hdf5-metno` auf 0.15.5 angehoben: behebt RUSTSEC-2026-0719 (Stapelüberlauf beim Öffnen präparierter HDF5-Dateien).

### Behoben – Auswertungen (Ergebnisse können von 1.0.0 abweichen)

- Bandpässe ab Ordnung 6 mit breitem Band schwingen nicht mehr auf.
- Wirk-, Scheinleistung und Effektivwerte gelten für die ganze Aufzeichnung statt nur für die ersten 200 Perioden. Dauer und Perioden stehen im Ergebnis. Gleichspannung wird ausgewertet.
- Oberschwingungen und THD folgen der Netzfrequenz in Blöcken zu 10 Perioden.
- Zweikanal-Auswertungen lehnen Aufnahmelücken ab und verwenden bei unterschiedlichen Abtastraten das feinere Raster. Der Kanalrechner filtert schnellere Kanäle vor dem Ausdünnen.
- FFT-Amplituden sind um den Lattenzauneffekt korrigiert. STFT und Wasserfall zeigen den Scheitelwert statt der halben Amplitude.
- Terz-, Oktav- und Bandleistungen rechnen Frequenzlinien anteilig an. Nicht auflösbare Bänder erscheinen als „nicht bestimmbar“.
- Die Sprungantwort mittelt den Anfangswert nur vor dem Sprung und warnt bei fehlendem Vorlauf.
- Die mittlere Drehzahl ist Umdrehungen durch Zeit.
- DIN EN 60068 gibt ohne Beschleunigungseinheit kein Urteil mehr aus, ISO 10816 warnt bei zu kleiner Bandbreite, und die Signalqualität trifft keine Aussage zur Sensoreignung.
- Der Kanalrechner erhält Messlücken bei `min` und `max`; `sign(0)` ergibt 0.
- Filterergebnisse nennen die Dämpfung an der Grenzfrequenz (−6 dB) und die wirksame Ordnung.

### Behoben – Import und Export

- IMC2: `CS` Version 2 einschließlich zlib-Kompression, Zeitzone in `NT` Version 2, eindeutige Zuordnung in aneinandergehängten Dateien. Ereigniskanäle werden mit Hinweis übersprungen statt als gleichmäßiges Signal gelesen.
- CSV und Excel: Tausendertrennzeichen werden gelesen, unlesbare Zellen mit Anzahl gemeldet, eigene Exporte mit mehreren Abtastraten und Fortsetzungsblättern richtig zurückgelesen, gerundete Zeitspalten als gleichmäßig erkannt.
- Exportierte Dateien erhalten unter Linux die üblichen Dateirechte statt 600.
- `imc_convert` benennt Ausgaben nach der Eingabedatei, gibt Importwarnungen immer aus, setzt den Stapel nach einer defekten Datei fort und kennt `--rate HZ`.
- Die Symbole `H`, `S` und `D` gelten nicht mehr als Zeiteinheiten.

### Behoben – Werkzeuge und Tests

- `imc_test`, `imc_finalize`, `imc_compare_runs` und `imc_studio` beachten jetzt wie `imc-info` die Umgebungsvariable `SUITE_LANGUAGE`. Mit `SUITE_LANGUAGE=en` entstehen auch die PDF-Prüfberichte auf Englisch.
- Die Lizenzdatei der Installer enthält nun die Lizenzen der eingebetteten Schriften (OFL, Ubuntu Font Licence, Hack, emoji-icon-font). Für Pakete ohne eigenen Lizenztext wird der passende Standardtext beigelegt; fehlt für ein ausgeliefertes Paket jeder Text, bricht der Paketbau ab.
- Integrationstests scheitern nicht mehr gelegentlich an HDF5-Dateisperren, die ein gleichzeitig gestarteter Kindprozess geerbt hat.

### Geändert

- Neue automatische Prüfung bei jedem Push auf `main` und jedem Pull Request: Formatierung, Clippy ohne Warnungen, alle Tests mit und ohne Oberfläche unter Linux sowie die Tests ohne Oberfläche unter Windows.
- Vor dem Bau des Linux-Pakets laufen die Tests; zum Paket entsteht eine Datei `SHA256SUMS`.
- Die Windows-MSI-Prüfung läuft nur noch auf ausdrücklichen Aufruf für ein angegebenes, bereits veröffentlichtes MSI. Zuvor prüfte sie bei Änderungen am Installer weiterhin das alte Paket 0.7.1.
- Die Mindestversion von Rust (1.96) ist im Paket hinterlegt.
- `image` und `zip` werden nur noch mit den benötigten Funktionen (PNG, Deflate) eingebunden. Dadurch entfallen unter Linux 67 mitgebaute Pakete der Kommandozeilenprogramme und 61 der Desktopanwendung.
