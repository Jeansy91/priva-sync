# ADR-0109: Eine Massenlöschungs-Bestätigung gilt für die gezeigten Einträge

**Status:** Accepted
**Datum:** 2027-01-01

## Kontext

Der Bulk-Delete-Guard ([ADR-0064](0064-bulk-delete-guard-zaehlt-ordner-ueber-nachfahren.md))
merkte sich eine Bestätigung als Flag je Sync Root, das beim ersten Lesen
verfiel. Beim Löschen eines Ordnerinhalts mit rund 85.000 Einträgen zeigte sich:

- Die Bestätigung galt für einen Upload-Stapel von 2.000 Einträgen, danach
  pausierte der Root erneut.
- Das Flag hatte keinen Umfang. Blieb es liegen, gab es beim nächsten Anlass auch
  Löschungen frei, die niemand gesehen hatte.
- Nach einer Ordnerlöschung pausierte der eingehende Guard wegen der eigenen
  Löschungen: `delete_folder` vergaß nur die Zeilen der Ordner. Die Dateizeilen
  darunter blieben `synced` ohne Datei, und die Tombstones aus dem Feed galten
  als Löschungen von anderswo.

## Entscheidung

- **Die Bestätigung steht an der Zeile** (`local_files.delete_scope`,
  Client-Migration 24). Öffnet ein Guard den Dialog, markiert er, was er zählt,
  Ordnerinhalt eingeschlossen. Die Bestätigung gilt für genau diese Zeilen, über
  alle Stapel und Neustarts. Der Guard beurteilt den Rest, gemessen an den
  Dateien, die nach den bestätigten übrig bleiben.
- **Die Marke verfällt mit der Löschung.** Trigger nehmen sie weg, sobald eine
  Zeile den Löschzustand verlässt oder umbenannt wird, und unter einem Ordner,
  der wieder steht oder dessen Zeile entfällt. Wird derselbe Pfad erneut
  gelöscht, fragt der Client erneut. Eine `synced`-Zeile, die als Ordnerinhalt
  markiert ist, behält die Marke, wenn ihre eigene Löschung nachgemeldet wird.
- **Beide Richtungen getrennt.** Ein neuer Dialog ersetzt Marken nur in seiner
  Richtung. Verwürfe er auch die andere, fragten zwei gleichzeitige Wellen
  abwechselnd ohne Ende.
- **Pausieren verwirft.** „Pausieren“ und „Pausiert lassen“ nehmen alle Marken
  des Roots weg, ebenso „Lokal wiederherstellen“ und das Entfernen des Roots.
- **Alte Flags geben nichts frei.** Die Migration löscht sie.
- **Eigenes Echo.** Eine beantwortete Ordnerlöschung vergisst alle Zeilen
  darunter, deren Datei fehlt. Ging die Antwort verloren, verwirft ein Tombstone
  eine Zeile ohne Datei unter einem noch vorgemerkten oder gescheiterten Ordner,
  statt sie als eingehende Löschung vorzumerken. Alles andere zählt wie bisher.

- **„Lokal wiederherstellen“ holt gezielt.** Bisher wurde ein ungenutzter
  Schlüssel gelöscht statt des Feed-Cursors, nichts kam zurück. Jetzt ersetzt
  der Client die vorgemerkten Zeilen, und unter vorgemerkten Ordnern die Zeilen
  ohne Datei, durch fällige Einträge in `failed_server_changes`
  ([ADR-0062](0062-offener-aenderungs-auftrag-benennt-den-pfad.md)).
  Der Cursor bleibt: Den ganzen Feed neu zu lesen, prüfte jede Datei und wendete
  alte Tombstones erneut an.

## Verworfen

- **Flag bis zum leeren Queue behalten:** gäbe spätere Wellen mit frei.
- **Zeitfenster oder Anzahl als Umfang:** sagt nicht, welche Einträge.
- **Liste der Pfade in eigener Tabelle:** müsste jede Zustandsänderung der Zeile
  nachvollziehen; die Trigger tun das an einer Stelle.
- **Alle Tombstones ohne lokale Datei verwerfen:** ändert den eingehenden Guard
  auch für Fälle, die mit eigenen Löschungen nichts zu tun haben.

## Konsequenzen

- Was erst nach dem Öffnen des Dialogs erfasst wird, ist nicht bestätigt. Ist es
  für sich verdächtig, erscheint ein weiterer Dialog mit allem, was dann offen
  ist. Das gilt auch, wenn der erste Dialog auslöste, bevor alle Löschungen
  erfasst waren.
- Kleine spätere Löschungen unter den Schwellen laufen wie bisher ohne Rückfrage.
- Zeilen, die eine frühere Version nach einer Ordnerlöschung als eingehend
  vorgemerkt hat, bleiben vorgemerkt. Der Dialog erscheint dafür noch einmal.

## Referenzen

- [transfer.rs](../../apps/desktop/src-tauri/src/sync/transfer.rs) — `hold_bulk_delete`
- [bulk_delete.rs](../../apps/desktop/src-tauri/src/db/bulk_delete.rs) — Marken
- [folders.rs](../../apps/desktop/src-tauri/src/sync/moves/folders.rs) — `delete_folder`
