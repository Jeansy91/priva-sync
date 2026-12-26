# ADR-0103: Dauerhaft scheiternde Outbox-Einträge bremsen andere nicht

**Status:** Accepted
**Datum:** 2026-12-26

## Kontext

Manche Speicheraufträge können so, wie sie sind, nie gelingen: ein Ziel unter
einer Datei, ein ungültiger Pfad, ein Ordner, der als Ganzes in den Papierkorb
soll. Der Worker brach nach jedem Fehler den Stapel ab, las vor jedem Claim
alle offenen Speicheraufträge aller Sync-Roots und versuchte jeden Eintrag alle
fünf Minuten erneut. Ein Root mit vielen solchen Einträgen bremste damit alle.

## Entscheidung

- **Stapel läuft weiter.** Nach einem Fehler werden im Stapel nur die Einträge
  auf überlappenden Pfaden übersprungen (samt allem, was diese aufhalten
  müssen). Die Reihenfolge je Pfad aus
  [ADR-0102](0102-ordner-zusammenfuehren-und-reihenfolge-je-pfad.md) bleibt.
- **Nur betroffene Roots.** Gehaltene Zeilen werden nur aus Roots mit einem
  gescheiterten Speicherauftrag gelesen (Migration 047). Pfade verschiedener
  Roots überlappen nie.
- **Längerer Backoff.** Fehler, die ein weiterer Versuch allein nicht löst,
  warten das Zwölffache: von 12 Sekunden bis zu einer Stunde.
- **Datei im Weg.** Steht dort, wo ein Verschieben oder Kopieren ein
  Verzeichnis braucht, eine Datei, dürfen Einträge genau auf dieser Datei den
  gescheiterten überholen. Nur so kann sie verschwinden. Einträge auf höheren
  Ordnern warten weiter.
- **Ordner-Papierkorb aus alten Versionen.** Ist die Quelle eines
  `storage_trash` ein Verzeichnis, wird nichts verschoben: Lebende Zeilen
  behalten ihre Dateien und den Ordner, nur leere Verzeichnisse gehen, der
  Ordner verschwindet aus der Papierkorb-Liste.
- **Neue Fälle entstehen nicht.** Schreiben unter eine Datei wird in der
  Transaktion abgelehnt (422).
- **`.trash/.superseded/`** wird nach der Aufbewahrungsfrist des Papierkorbs
  geleert, gemessen ab dem Ablegen. `.superseded` ist deshalb als neuer Name
  im Root reserviert.

## Verworfen

- **Nach einigen Versuchen aufgeben:** Die Zeilen der Datenbank und die Platte
  liefen dauerhaft auseinander, und spätere Einträge könnten Bytes
  überschreiben.
- **Hängende Ziele selbst umbenennen:** änderte Namen, die Clients kennen.

## Konsequenzen

- Ist die Ursache behoben, kann es bis zu einer Stunde dauern, bis ein solcher
  Eintrag läuft.
- Ein Verschieben unter eine Datei aus alten Versionen bleibt offen, bis jemand
  die Datei löscht oder verschiebt.
