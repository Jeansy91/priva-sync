# ADR-0104: Dateien nur ausliefern, wenn die Platte zur Zeile passt

**Status:** Accepted
**Datum:** 2026-12-26

## Kontext

Die Datenbank ändert Pfade sofort, die Platte erst über die Outbox
([ADR-0097](0097-zeile-und-seiteneffekte-in-einer-transaktion.md),
[ADR-0102](0102-ordner-zusammenfuehren-und-reihenfolge-je-pfad.md)). Dazwischen
kann an einem Pfad eine andere Datei liegen als die, die seine Zeile
beschreibt. Ein Größenvergleich gab es nur bei einem Teil der Endpunkte, und er
erkennt gleich große Dateien nicht.

## Entscheidung

- **Eine Funktion für alle Wege.** Jeder Endpunkt, der Inhalte ausgibt
  (Downloads, öffentliche Links, ZIP, Media, Office, Vorschaubilder,
  Archivliste, Konfliktkopien, WebDAV, Delta-Basis), öffnet über
  `delivery.Open`.
- **Prüfen, öffnen, erneut prüfen.** Vor und nach dem Öffnen darf kein offener
  Storage-Auftrag des Roots den Pfad, einen Ordner darüber oder etwas darunter
  ändern. Danach müssen außerdem `id`, Pfad, `server_version` und `seq` der
  Zeile unverändert sein und die Größe passen. Ausgeliefert wird aus dem
  geöffneten Handle; Dateien werden nur durch Umbenennen ersetzt.
- **Welche Aufträge zählen.** `rename`, `trash` und `untrash` mit Quelle und
  Ziel, `copy` nur mit dem Ziel. `delete` und `prune` ändern unter keinem
  lebenden Pfad Bytes. Groß- und Kleinschreibung wird zusammengefasst.
- **Antwort.** „Noch nicht bereit“ ist 404 wie ein fehlender Pfad. Der
  Desktop-Client wiederholt den Download später. WebDAV listet die Datei weiter.
  Die Delta-Anfrage meldet `delta_available: false`.
- **ZIP.** Ist noch nichts gesendet, antwortet der Server 404. Danach bricht er
  die Verbindung ab, ohne das Archiv abzuschließen.
- **Index.** Migration 048 indiziert die offenen Aufträge nach Root und Pfad.
  Mit 48.000 offenen Zeilen dauert die Abfrage rund 0,1 ms.

## Verworfen

- **Nur die Größe vergleichen:** Gleich große Dateien blieben unerkannt.
- **Hash beim Ausliefern prüfen:** Liest jede Datei zweimal und bricht Range.
- **Fehlende Dateien im ZIP auslassen:** Das Archiv sähe vollständig aus.
- **Auf die Outbox warten:** Ein gescheiterter Auftrag hielte Anfragen offen.

## Konsequenzen

- Nach Umbenennen oder Upload ist eine Datei erst abrufbar, wenn der Worker
  ihren Auftrag erledigt hat. Bleibt ein Auftrag dauerhaft hängen, bleiben die
  betroffenen Pfade gesperrt, und ein ZIP über sie schlägt fehl.
- Jede Auslieferung kostet zwei Abfragen, im ZIP je Datei.
