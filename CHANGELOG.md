# Änderungen

## Unreleased

### Behoben

- `imc_test`, `imc_finalize`, `imc_compare_runs` und `imc_studio` beachten jetzt wie `imc-info` die Umgebungsvariable `SUITE_LANGUAGE`. Mit `SUITE_LANGUAGE=en` entstehen auch die PDF-Prüfberichte auf Englisch.
- Die Lizenzdatei der Installer enthält nun die Lizenzen der eingebetteten Schriften (OFL, Ubuntu Font Licence, Hack, emoji-icon-font). Für Pakete ohne eigenen Lizenztext wird der passende Standardtext beigelegt; fehlt für ein ausgeliefertes Paket jeder Text, bricht der Paketbau ab.
- Integrationstests scheitern nicht mehr gelegentlich an HDF5-Dateisperren, die ein gleichzeitig gestarteter Kindprozess geerbt hat.

### Geändert

- Neue automatische Prüfung bei jedem Push auf `main` und jedem Pull Request: Formatierung, Clippy ohne Warnungen, alle Tests mit und ohne Oberfläche unter Linux sowie die Tests ohne Oberfläche unter Windows.
- Vor dem Bau des Linux-Pakets laufen die Tests; zum Paket entsteht eine Datei `SHA256SUMS`.
- Die Windows-MSI-Prüfung läuft nur noch auf ausdrücklichen Aufruf für ein angegebenes, bereits veröffentlichtes MSI. Zuvor prüfte sie bei Änderungen am Installer weiterhin das alte Paket 0.7.1.
- Die Mindestversion von Rust (1.96) ist im Paket hinterlegt.
- `image` und `zip` werden nur noch mit den benötigten Funktionen (PNG, Deflate) eingebunden. Dadurch entfallen unter Linux 67 mitgebaute Pakete der Kommandozeilenprogramme und 61 der Desktopanwendung.
