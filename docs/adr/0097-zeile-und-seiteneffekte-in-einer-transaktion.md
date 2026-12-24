# ADR-0097: Dateizeile und Seiteneffekte in einer Transaktion

**Status:** Accepted
**Datum:** 2026-12-24

## Kontext

PostgreSQL ist während eines großen Uploads abgestürzt. Danach gab es zwei
Dateien mit Zeile in `files`, aber ohne Bytes auf der Platte, und der Client
hielt sie für gespeichert. Der Upload schrieb die Zeile mit eigenem Commit und
erst danach die Outbox-Einträge, darunter das Umbenennen der Staging-Datei.
Brach der zweite Schritt ab, blieb die Zeile ohne ihr Umbenennen zurück, und
der Adapter löschte die Staging-Datei. Die Wiederholung des Clients galt als
identischer Upload ([ADR-0085](0085-identische-uploads-sind-kein-konflikt.md)),
die neuen Bytes wurden verworfen.

Der Unit-of-Work-Rahmen aus [ADR-0022](0022-coordinator-unit-of-work.md) gab
die Transaktion vor, mehrere Mutationen schrieben die Zeile aber am Rahmen
vorbei über den Pool.

## Entscheidung

- **Eine Transaktion.** Jede Coordinator-Mutation schreibt Zeilen (samt
  Elternverzeichnissen und Versionsprüfung), Outbox-Einträge und Bus-Buchungen
  in derselben Transaktion. In ihr wird keine zweite Pool-Verbindung belegt,
  auch nicht von Bus-Subscribern. Dateizugriffe, deren Dauer mit der
  Dateigröße wächst, laufen vorher.
- **Schreibsperre je Sync-Root.** Eine Transaktion, die `files`-Zeilen eines
  Roots schreibt, nimmt zuerst ein Advisory-Lock auf diesen Root. Die `seq`
  einer Zeile wird beim Schreiben vergeben
  ([ADR-0036](0036-changes-feed-sequence-cursor.md)), sichtbar wird sie erst beim
  Commit. Ohne Sperre könnte eine höhere `seq` vor einer niedrigeren sichtbar
  werden, und ein Client überspränge die niedrigere dauerhaft.
- **Sperrreihenfolge:** Root-Lock, dann `files`, dann `shares`, zuletzt die
  `users`-Zeile der Quota.
- **Identischer Upload.** Die Staging-Datei wird nur verworfen, wenn am Ziel
  eine Datei mit der Größe der Zeile liegt. Sonst wird unter Sperre geprüft, ob
  die Zeile noch dieselbe ist, und ein Umbenennen auf das Ziel eingereiht. Es
  entsteht keine neue Version, kein Konflikt und keine Quota-Änderung. Hat sich
  die Zeile geändert, wird der Upload neu bewertet.
- **Wiederholte Umbenennungen.** Fehlt die Quelle und existiert das Ziel, gilt
  der Schritt nur dann als erledigt, wenn die Quelle eine Staging-Datei oder
  das Ziel ein Papierkorb-Pfad ist. Beide gehören zu genau einem Eintrag.

## Verworfen

- **Zeile nach einem Fehler wieder zurücknehmen:** Stirbt die Datenbank oder
  der Server dazwischen, findet das Zurücknehmen nicht statt.
- **Nur die Zeile sperren:** Die Sperre ordnet Schreiber derselben Datei, nicht
  die `seq` verschiedener Dateien.
- **Bei identischem Upload den Hash der Datei prüfen:** Das liest bei jedem
  erneut verbundenen Ordner den gesamten Bestand.
- **Jedes Umbenennen mit vorhandenem Ziel als erledigt werten:** Wartet ein
  früherer Eintrag noch auf seine Wiederholung, würde der spätere übersprungen
  und der frühere verschöbe die Datei danach.

## Konsequenzen

- Schreibende Transaktionen eines Roots laufen nacheinander. Sie enthalten nur
  Datenbankarbeit und wenige Dateiattribut-Abfragen.
- Schon vorher verlorene Inhalte kommen zurück, sobald ein Client dieselbe
  Datei erneut hochlädt. Eine Datei mit gleicher Größe, aber altem Inhalt wird
  dabei nicht erkannt.
- Meldet der Commit einen Fehler, obwohl er durchgeführt wurde, löscht der
  Adapter die Staging-Datei trotzdem. Erst die Wiederholung des Clients stellt
  die Bytes wieder her.
