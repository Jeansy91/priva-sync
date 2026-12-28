# ADR-0105: Verknüpfungen werden nicht synchronisiert, ausgeschlossene Dateien bleiben liegen

**Status:** Accepted
**Datum:** 2026-12-26

## Kontext

Der Client folgte Verknüpfungen (Symlinks, unter Windows auch Junctions und
Mount-Points) im Sync-Ordner. Zeigt eine nach außen, landete deren Ziel auf dem
Server, und Änderungen vom Server wirkten außerhalb des Sync-Ordners.

Löschte der Server einen Ordner, entfernte der Client ihn rekursiv. Dateien,
die per Ausschlussmuster ([ADR-0020](0020-sync-exclusion-patterns.md)) nie auf
dem Server waren, gingen dabei ohne Kopie verloren.

## Entscheidung

**Verknüpfungen**

- Unterhalb des Sync-Ordners wird keine Verknüpfung betreten, hochgeladen oder
  zum Schreiben, Löschen und Verschieben benutzt. Geprüft wird zentral bei der
  Pfadauflösung (`sync/paths.rs`). Der Sync-Ordner selbst darf eine sein.
- Als Verknüpfung gilt, was Rust als Symlink meldet: unter Windows jeder
  Reparse Point mit Name-Surrogate-Tag. Platzhalter der Cloud Files API sind
  ebenfalls Reparse Points, tragen aber keinen solchen Tag.
- Zeilen an und unter einer Verknüpfung werden vergessen, nicht als gelöscht
  behandelt. Der Server behält, was er hat. Gemeldet wird im Log.
- Ausnahme: Liegt die Datei einer solchen Zeile (nach Dateiidentität) anderswo
  im Sync-Ordner und kennt sie dort noch keine Zeile, wurde sie verschoben,
  bevor die Verknüpfung ihren Platz einnahm. Die Zeile bleibt und zieht mit
  ([ADR-0101](0101-verschieben-von-online-dateien-und-offene-move-auftraege.md)).
- Für das Nachsehen, ob am Platz einer Zeile etwas steht, gilt hinter einer
  Verknüpfung: nichts. Eine einzelne Verknüpfung bricht keinen Durchgang ab.
- Ein Verschwinden ohne Zeile wird nicht mehr als Löschung vorgemerkt, auch
  nicht ohne Auffinden über die Dateiidentität (Linux, macOS). Sonst würde das
  Entfernen einer Verknüpfung den gleichnamigen Ordner auf dem Server löschen.

**Ordner, die der Server löscht**

- Entfernt wird nur, was eine Zeile hat, was eben als Konfliktkopie gerettet
  wurde, was lokal keine Bytes hat, Systemreste (`Thumbs.db`, `.DS_Store`,
  `desktop.ini` usw.) und eigene temporäre Downloads.
- Ausgeschlossene und fremde `.tmp`-Dateien bleiben, mit ihnen die Ordner
  darüber. Ohne Zeile und nicht leer wird ein solcher Ordner nicht wieder
  hochgeladen.

**Downloads und Ausschlussmuster** bleiben wie in ADR-0020: Die Muster wirken
nur von lokal zum Server. Eine lokale Datei ohne Zeile wird aber nie ohne Kopie
ersetzt, auch nicht in einer nur lesbaren Freigabe.

**Sperre gegen Massenlöschung** ([ADR-0064](0064-bulk-delete-guard-zaehlt-ordner-ueber-nachfahren.md)):
Auch eingehend zählt eine Ordnerzeile ihre Nachfahren mit, jede Zeile nur
einmal.

## Verworfen

- **Zeilen unter Verknüpfungen behalten:** Jede Stelle, die über Zeilen
  urteilt, müsste sie ausnehmen; eine vergessene Stelle löscht auf dem Server.
- **Ausgeschlossene Dateien als Konfliktkopie retten:** Ein ausgeschlossener
  Ordner wie `node_modules` würde vollständig kopiert.

## Konsequenzen

- Wer bisher über eine Verknüpfung synchronisiert hat, bekommt dort keine
  Änderungen mehr. Die Server-Kopien bleiben und sind von Hand zu löschen.
- Wird eine Verknüpfung durch einen echten Ordner ersetzt, gilt sein Inhalt als
  neu; abweichende Stände ergeben Konfliktkopien.
- Ein Ordner mit ausgeschlossenen Dateien bleibt lokal stehen, obwohl er auf
  dem Server gelöscht ist. Leert der Nutzer ihn, gilt er als neuer leerer
  Ordner.
- Die Pfadauflösung kostet je Pfadbestandteil eine Abfrage mehr.
- Junctions und Platzhalter sind unter Windows nicht zur Laufzeit erprobt.
