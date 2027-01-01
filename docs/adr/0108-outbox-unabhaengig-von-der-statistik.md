# ADR-0108: Outbox unabhängig von der Statistik, erledigte Zeilen löschen

**Status:** Accepted
**Datum:** 2027-01-01

## Kontext

Nach dem Löschen großer Ordner warteten über 100.000 Aufträge, neben rund
5 Millionen erledigten. Der Claim aus
[ADR-0098](0098-outbox-in-stapeln-abarbeiten.md) lief viele Minuten ohne
Ergebnis: Die Statistik stammte von einer leeren Warteschlange und schätzte eine
offene Zeile. Damit erschien jeder Teilindex auf `done_at IS NULL` gleich gut,
der Planner nahm einen ohne `group_id`, und der Claim wurde quadratisch. Ein
`ANALYZE` hilft nur, bis das nächste die Warteschlange wieder leer antrifft.
Erledigte Zeilen wurden nie gelöscht, und das Löschen eines Ordners schrieb und
committete jede Datei einzeln. Ein Abbruch, etwa durch das Zeitlimit eines
Proxys, ließ den Ordner halb gelöscht zurück.

## Entscheidung

- **Eigene Ausdrücke statt `done_at IS NULL`.** Claim und Auslieferungsprüfung
  ([ADR-0104](0104-auslieferung-nur-passend-zur-zeile.md)) fragen über
  `CASE WHEN done_at IS NULL THEN … END`. Darauf passt nur der dafür angelegte
  Teilindex, gleich was die Statistik sagt (Migration 051). Gehaltene Zeilen
  liest der Claim einmal und nicht je Kandidat. Die Auslieferungsprüfung sucht
  jeden Pfad einzeln, weil PostgreSQL `= ANY` auf der zweiten Indexspalte sonst
  auch nur filtert.
- **Aufbewahrung 7 Tage.** Erledigte Zeilen liest niemand. Der tägliche Job
  `outbox_purge` löscht ältere.
- **Seitenbereiche statt Index auf `done_at`.** Der Job geht die Tabelle über
  `ctid` in Schritten von 64 Seiten durch, jeder mit eigenem Commit und nach
  dem Löschen mit einer halben Sekunde Pause. Ein Abbruch ist jederzeit möglich.
- **Höchstens 200.000 Zeilen je Lauf.** Ein Rückstand verteilt sich so über
  mehrere Tage statt als eine lange Schreiblast anzufallen. Der Job läuft wie
  die anderen Wartungs-Jobs auch beim Serverstart.
- **Ordner löschen in einer Transaktion.** Dateizeilen und Outbox-Einträge
  werden je 1.000 Zeilen in wenigen Statements geschrieben, die Quota einmal.
  Je Datei entstehen dieselben Einträge und Ereignisse wie vorher.

## Gemessen

PostgreSQL 16, lokale Platte:

| | vorher | nachher |
|---|---|---|
| Claim, 60.000 offene Zeilen, veraltete Statistik | Abbruch nach 5 s | 3–4 ms |
| Ordner mit 20.000 Dateien löschen | 28 s | 2,3 s |

Auf 5,26 Millionen erledigten Zeilen (3,4 GB) baut die Migration jeden Index in
unter einer Sekunde aus dem Cache und schreibt 92 kB WAL. Ein Schritt der
Bereinigung löscht rund 770 Zeilen und schreibt 0,5 MB WAL. Ein voller Lauf
sind damit gut 2 Minuten und rund 140 MB WAL, 5 Millionen Zeilen brauchen etwa
26 Läufe.

## Verworfen

- **Autovacuum häufiger oder `ANALYZE` im Worker:** Jede Statistik einer leeren
  Warteschlange führt zurück in den schlechten Plan.
- **Planner-Einstellungen je Abfrage:** hängt an Kostenschätzungen und Version.
- **Vorgänger über Fensterfunktionen berechnen:** planunabhängig, liest aber je
  Stapel die ganze Warteschlange.
- **Index auf `done_at`:** Sein Aufbau über Millionen Zeilen schreibt auf einen
  Schlag viel WAL, und jedes Markieren müsste ihn pflegen.

## Konsequenzen

- Neue Abfragen offener Zeilen, deren Kosten nicht mit der Warteschlange wachsen
  dürfen, nutzen dieselben Ausdrücke.
- Der Start nach dem Update liest die Tabelle einmal je neuem Index.
- Jeder Start und jeder manuelle Aufruf löscht weitere 200.000 Zeilen. Fallen
  dauerhaft mehr als so viele je Tag an, wächst die Tabelle weiter.
- Die Bereinigung verkleinert die Datei der Tabelle kaum. Der Platz wird
  wiederverwendet; zurück ans Dateisystem gibt ihn nur `VACUUM FULL`.
- Das Autovacuum, das auf die Löschungen folgt, läuft mit den Einstellungen der
  Datenbank.
- Während ein großer Ordner gelöscht wird, warten andere Schreiber desselben
  Sync-Roots.
