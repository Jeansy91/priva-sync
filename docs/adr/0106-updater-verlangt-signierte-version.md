# ADR-0106: Der Updater verlangt die Version in der Signatur

**Status:** Accepted
**Datum:** 2026-12-26

## Kontext

Die Antwort der Update-Adresse ist nicht signiert, nur das Paket. Die darin
genannte Version belegt deshalb nicht, welcher Stand hinter URL und Signatur
steht. Die Prüfungen auf Version und Release-Adresse
([ADR-0088](0088-client-updates-direkt-von-github-passend-zur-server-version.md),
[ADR-0095](0095-client-updates-von-zwei-repo-adressen.md)) vergleichen nur die
Angaben der Antwort.

`tauri build` ab 2.12 schreibt `version:x.y.z` in den signierten Kommentar, und
`tauri-plugin-updater` kann ihn gegen die angekündigte Version prüfen.

## Entscheidung

`plugins.updater.requireSignedVersion` ist in `tauri.conf.json` gesetzt. Ein
Paket, dessen Signatur keine oder eine andere Version nennt, wird abgelehnt.

## Konsequenzen

- Releases müssen mit Tauri CLI 2.12 oder neuer signiert werden. Von Hand
  signierte Pakete ohne Versionsangabe installiert kein Client mehr.
- Ein Zurückgehen auf eine Signatur ohne Version ist nicht möglich.
- Clients bis 0.18.7 prüfen die Version nicht; für sie gilt der Schutz erst
  nach dem Update.
