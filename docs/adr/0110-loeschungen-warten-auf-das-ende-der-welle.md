# ADR-0110: Ausgehende Löschungen warten auf das Ende ihrer Welle

**Status:** Accepted
**Datum:** 2027-01-01

## Kontext

Der Watcher meldet eine Massenlöschung Eintrag für Eintrag. Ein Upload-Zyklus,
der mitten hineinfällt, zeigt dem Bulk-Delete-Guard
([ADR-0064](0064-bulk-delete-guard-zaehlt-ordner-ueber-nachfahren.md)) nur den
Anfang. Gemessen unter Windows: Von 4.500 gelöschten Dateien in einem Ordner mit
6.000 gingen 44 an den Server, bevor der Dialog für die übrigen 4.456 erschien,
in einem zweiten Versuch 51 von 250. „Lokal wiederherstellen“ holt Gesendetes
nicht zurück.

## Entscheidung

- **Erst urteilen, dann senden.** Eine `pending_delete`-Zeile geht erst raus,
  wenn ihre Welle vorbei ist und der Guard danach alles Erfasste gesehen hat.
  Der Guard läuft dafür an dieser Stelle und nicht mehr mit jedem Stapel.
- **Wann die Welle vorbei ist.** Seit 10 Sekunden kam keine Löschung dazu, keine
  Zeile ist noch `disappeared`, kein Watcher-Ereignis wartet und kein Voll-Walk
  läuft. Bleibt etwas davon offen, ohne dass 30 Sekunden lang etwas dazukommt,
  wird nicht länger gewartet. Nach 120 Sekunden wird auch bei weiter wachsender
  Welle geurteilt, nach einem letzten Durchlauf für die `disappeared`-Zeilen.
- **Freigabe an der Zeile.** Ohne Einwand bekommen die Zeilen ein weiteres Bit
  in `delete_scope` ([ADR-0109](0109-massenloeschungs-bestaetigung-gilt-fuer-das-gezeigte.md)).
  Freigegebene und bestätigte Zeilen warten nie wieder, über alle Stapel und
  Neustarts. Die Trigger nehmen die Freigabe mit der Löschung weg, ein neuer
  Dialog ebenfalls.
- **Nur Löschungen warten.** Zurückgehaltene Zeilen kommen nicht in den
  Upload-Stapel. Uploads, Verschiebungen und Downloads laufen weiter. Ein Upload
  wartet nur, wenn ihm eine zurückgehaltene Löschung im Weg steht: eine Datei,
  wo er einen Ordner braucht, oder Einträge unter dem Pfad, an den er eine Datei
  legt ([ADR-0102](0102-ordner-zusammenfuehren-und-reihenfolge-je-pfad.md)).
- **Wieder da.** Kommt eine Datei vor dem Senden mit dem Inhalt des Servers
  zurück, entfällt die Löschung. Unter Windows entscheidet das der
  Auflösungsschritt ([ADR-0101](0101-verschieben-von-online-dateien-und-offene-move-auftraege.md)),
  sonst das Staging.
- **Gezielt wecken.** Die Engine merkt sich je Root den nächsten Zeitpunkt und
  startet dann einen Zyklus. Der Stand der Wellen liegt nur im Speicher; nach
  einem Neustart beginnt das Warten neu.

## Verworfen

- **Guard schon während der Welle:** der Dialog nennte nur einen Teil, und ein
  zweiter folgte.
- **Zeitstempel je Zeile:** braucht eine Migration; die Anzahl wartender
  Einträge zeigt ebenso, ob die Welle wächst.
- **Den ganzen Zyklus verzögern:** hielte auch Uploads auf.
- **Ohne Obergrenze warten:** ein stetiger Tropfen sendete nie.

## Konsequenzen

- Eine einzelne Löschung erreicht den Server rund 10 Sekunden später.
- Während des Wartens zeigt der Client „Synchronisiert…“.
- Dauert eine Welle länger als 120 Sekunden und liegt bis dahin unter den
  Schwellen, geht dieser Teil ohne Rückfrage raus. Der Rest wird als neue Welle
  beurteilt.
- Dasselbe gilt, wenn das Löschen länger als 10 Sekunden stockt.
- Lässt sich eine Zeile nicht auflösen oder läuft ein langer Voll-Walk, warten
  Löschungen bis zu 30 Sekunden.

## Referenzen

- [delete_wave.rs](../../apps/desktop/src-tauri/src/sync/delete_wave.rs) — Wartelogik
- [bulk_delete.rs](../../apps/desktop/src-tauri/src/db/bulk_delete.rs) — Marken
