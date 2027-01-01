# Referenzen und Drittanbieter

Didi's Scientific IMC Suite ist unter Apache-2.0 lizenziert (siehe LICENSE).
Die neuen Formatmodule wurden eigenständig in Rust implementiert. Folgende
öffentliche Projekte wurden zur Prüfung von Dateistruktur und Funktionsumfang
herangezogen; es wurde keine vollständige Bibliothek in den Programmcode kopiert.

- [RecordEvolution/IMCtermite](https://github.com/RecordEvolution/IMCtermite),
  Referenzstand `2eec5fae8e6a9389d2e466d3303b8f4a56d0ade2`, MIT-Lizenz;
  IMC2-Feldbelegung und Vergleichsmessungen.
- [jgoedeke/IMCtermite](https://github.com/jgoedeke/IMCtermite),
  Referenzstand `a5f3ae32433352d05aace1b14b6456eefd42a478`, MIT-Lizenz;
  zusätzlicher Abgleich strukturierter IMC3-Kanalbeschreibungen, RN1/RC5 und XY.
- [Apollo3zehn/ImcFamosFile](https://github.com/Apollo3zehn/ImcFamosFile), MIT-Lizenz;
  Komponenten-/Kanalzuordnung, Metadaten, komplexe Felder und RAW-Schreibmodell.
- [Hartwich/FamosIMC3-Converter](https://github.com/Hartwich/FamosIMC3-Converter);
  öffentlich dokumentierte IMC3-Blöcke und HDF5-Interoperabilität. Im Referenzrepo
  war keine eigenständige Lizenzdatei vorhanden; sein Programmcode wird nicht
  mitgeliefert. Die Rust-Implementierung verwendet ein eigenes, striktes Parsing
  statt der dort eingesetzten heuristischen Datentyp-Erkennung.
- [HDF5](https://github.com/HDFGroup/hdf5) und
  [hdf5-rust](https://github.com/metno/hdf5-rust) für HDF5-Dateien.
- [Apache Arrow/Parquet](https://github.com/apache/arrow-rs) für Parquet-Dateien.

Die grafische Gestaltung orientiert sich an üblichen wissenschaftlichen
Kurvenfenstern und der Bedienidee von imc FAMOS. Es werden keine FAMOS-Grafiken,
Logos oder Programmkomponenten ausgeliefert. imc und FAMOS sind Marken ihrer
jeweiligen Inhaber; dies ist kein offizielles imc-Produkt.

Die Installer enthalten zusätzlich THIRD_PARTY_LICENSES.txt mit den im lokalen
Cargo-Abhängigkeitsbaum der jeweiligen Plattform auffindbaren Lizenz- und
NOTICE-Dateien einschließlich der statisch eingebundenen nativen Bibliotheken.
Dazu gehören die Lizenzen der in die Oberfläche eingebetteten Schriften (Hack,
Ubuntu Light, Noto Emoji, emoji-icon-font; unter Linux zusätzlich Cantarell).
Nennt ein Paket nur seine Lizenz, ohne den Text mitzuliefern, verweist die Datei
auf den enthaltenen Standardtext. Fehlt für ein ausgeliefertes Paket jeder
Lizenztext, bricht der Paketbau ab.
