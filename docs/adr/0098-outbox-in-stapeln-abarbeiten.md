# ADR-0098: Outbox in Stapeln abarbeiten

**Status:** Accepted
**Datum:** 2026-12-24

## Kontext

Nach einem Upload von 12.000 kleinen Dateien liefen die Umbenennungen der
Staging-Dateien im Mittel erst nach 62, spätestens nach 81 Minuten. So lange
kann kein anderer Client die Datei laden. Der Worker holte jede Zeile einzeln
und markierte sie einzeln, bei etwa 10 Zeilen pro Sekunde.

Gemessen mit 48.000 wartenden Zeilen (PostgreSQL 16, lokale Platte): Die
Abfrage der nächsten Zeile dauert 0,3 bis 0,8 ms und wächst nicht mit dem
Rückstand (ohne aktuelle Statistik bis 22 ms). Jede Zeile kostet aber zwei
WAL-Syncs (96.017 für 48.000 Zeilen): Die Abfrage mit `FOR UPDATE` schreibt
ebenso ein Commit wie das Markieren. Auf einer Platte mit 20 bis 50 ms je
Sync bestimmt das allein die Dauer.

## Entscheidung

- **Stapel.** Ein Claim liefert bis zu 500 fällige Zeilen in der Reihenfolge
  `next_attempt_at, seq`, ohne Zeilensperre und damit ohne Commit. Ausgeführt
  wird nacheinander, markiert gemeinsam in einem Statement.
- **Reihenfolge in der Gruppe.** Jede Zeile nennt ihren nächsten offenen
  Vorgänger und läuft nur, wenn dieser im selben Stapel erfolgreich war. Zeilen
  hinter einem fehlgeschlagenen oder zurückgestellten Gruppenkopf werden gar
  nicht geholt. Nach einem erfolgreichen Wiederholungsversuch beginnt ein neuer
  Claim, damit die freigewordene Gruppe vor neueren Zeilen läuft.
- **Sofort markiert** (samt allem davor Ausgeführten) werden Umbenennen ohne
  Staging-Quelle, Wiederherstellen, Kopieren und Mails. Ein wiederholtes
  Umbenennen oder Wiederherstellen schlüge dauerhaft fehl
  ([ADR-0097](0097-zeile-und-seiteneffekte-in-einer-transaktion.md)).
- **Gemeinsam markiert** werden SSE, Umbenennen aus einer Staging-Datei,
  Verschieben in den Papierkorb und endgültiges Löschen. Ihre Wiederholung ist
  harmlos, solange keine andere noch unmarkierte Zeile dieselben Pfade
  berührt. Deshalb wird vor einer Zeile mit gleichem, über- oder
  untergeordnetem Pfad erst markiert. Sonst verschöbe etwa ein wiederholtes
  Löschen die inzwischen neu hochgeladene Datei in den Papierkorb.
- **Fehlgeschlagenes Markieren** hält den Worker an. Er merkt sich die
  ausgeführten Zeilen und markiert sie beim nächsten Lauf, ohne sie erneut
  auszuführen. Beim Herunterfahren wartet der Server auf den Worker.
- **Konflikt-Mail.** Ihr Handler markiert Geschwisterzeilen selbst; danach
  beginnt ein neuer Claim.
- **SSE.** `quota_updated` geht je Benutzer und Stapel nur einmal raus. Der
  Puffer je Verbindung wächst von 16 auf 1024 Ereignisse, weil der Hub sonst
  bei diesem Tempo verwirft.

## Gemessen

48.000 Zeilen aus 12.000 Uploads:

| | lokale Platte | 30 ms je WAL-Sync |
|---|---|---|
| vorher | 55 s, 96.017 Syncs | rund 35 ms je Zeile, hochgerechnet 28 min oder mehr |
| nachher | 1,7 s, 85 Syncs | 6 s, 111 Syncs |

Die 30 ms wurden mit `strace` in die `fdatasync`-Aufrufe von PostgreSQL
eingefügt, vorher an 2.000 Zeilen gemessen.

## Verworfen

- **Nur das Markieren bündeln:** Der Claim je Zeile behielte sein Commit.
- **Alles gemeinsam markieren:** Ein wiederholtes Umbenennen A nach B schlüge
  dauerhaft fehl oder verschöbe die Bytes eines neuen A.
- **Handler parallel ausführen:** Die Handler brauchen Mikrosekunden.
- **`synchronous_commit = off` für den Worker:** Nach einem Datenbankabsturz
  kämen auch sofort markierte Zeilen wieder.

## Konsequenzen

- Nach einem Absturz laufen bis zu 500 Zeilen erneut statt einer. SSE-Ereignisse
  kommen dann doppelt an, Mails nicht häufiger als bisher.
- Umbenennen ohne Staging-Quelle kostet weiter ein Commit je Zeile. 12.000
  einzelne Umbenennungen brauchen bei 30 ms rund 6 Minuten.
- Erledigte Zeilen bleiben in der Tabelle; ein Aufräumen gibt es noch nicht.
