# ADR-0101: Ordner zusammenführen und Reihenfolge je Pfad in der Outbox

**Status:** Accepted
**Datum:** 2026-12-25

## Kontext

Die Datenbank benennt einen Ordner sofort um, die Platte erst über einen
Outbox-Eintrag. Lag am Ziel schon ein Verzeichnis (Rest eines gelöschten
Ordners, Zwischendatei eines Uploads), scheiterte das Umbenennen dauerhaft:
Die Zeilen zeigten auf den neuen Namen, die Bytes blieben unter dem alten,
jeder Download ergab 404. Die Reihenfolge galt nur innerhalb einer Gruppe
([ADR-0098](0098-outbox-in-stapeln-abarbeiten.md)), deshalb liefen spätere
Einträge an wartenden vorbei und konnten deren Bytes überschreiben.

## Entscheidung

- **Zusammenführen.** Ein Ordner-Rename auf ein vorhandenes Verzeichnis
  verschiebt Eintrag für Eintrag. Eine Datei am Ziel wird nie überschrieben;
  dann bleibt der Eintrag zur Wiederholung stehen. Staging- und Temp-Dateien
  bleiben, wo ihr Upload sie erwartet. Zugriffe laufen über `os.Root` auf den
  Sync-Root.
- **Leere Reste am Ziel einer Datei.** Steht dort ein Verzeichnisbaum ohne
  jede Datei, wird er vor dem Umbenennen entfernt.
- **Überholte Dateien.** Liegt am Ziel schon nachweislich der Inhalt der
  lebenden Zeile (Größe und Hash) und holt kein offener Eintrag die Datei dort
  ab, wandert die Quelle nach `.trash/.superseded/`. Gehört eine Quelldatei
  laut Datenbank an ihren alten Platz (neuer Ordner mit altem Namen), bleibt
  sie dort.
- **Reihenfolge.** `outbox.ord` hält die Einreihungsreihenfolge fest.
  Storage-Einträge mit gleichen, über- oder untergeordneten Pfaden laufen in
  dieser Reihenfolge, auch über Gruppen und Stapel hinweg. Der Worker bleibt
  dafür einzeln ([ADR-0039](0039-single-server-instance.md)).
- **Keine Sperre für alles.** Ein gescheiterter Eintrag hält nur Einträge auf
  seinen Pfaden auf. Scheiterte nur das Zusammenführen an belegten Zielen, sind
  das allein die übrigen Dateien. Ein Eintrag ohne Quelle, vor dem nichts
  offen ist, das sie noch liefern könnte, wird mit Warnung abgeschlossen; er
  nähme sonst später Neues am selben Pfad mit.
- **Ordner löschen.** Nach den Verschiebungen in den Papierkorb räumt
  `storage_prune` die leeren Verzeichnisse ab: nie rekursiv, nie eine Datei,
  nie ein Verzeichnis mit lebender Zeile.
- **Belegtes Ziel in der Datenbank.** Eine leere Ordnerzeile am Ziel, an der
  keine Freigabe hängt, geht im verschobenen Ordner auf. Alles andere am Ziel,
  auch Dateien ohne eigene Ordnerzeile, ist ein Konflikt (409).

## Verworfen

- **Nur zusammenführen:** Uploads überschrieben weiter wartende Bytes.
- **Nach einigen Versuchen nicht mehr warten:** dieselbe Gefahr, nur später.
- **Am Ziel überschreiben:** kann die neuere Fassung vernichten.

## Konsequenzen

- Hängende Ordner-Renames lösen sich nach dem Update beim nächsten Versuch
  (höchstens 5 Minuten). Nicht heilbar ist ein Ordner, dessen Rename nach
  weiteren Umbenennungen schon als erledigt gilt.
- Bleibt ein Ziel dauerhaft durch eine fremde Datei belegt, warten die
  Einträge auf diesen Pfaden, bis jemand sie entfernt.
- Solange ein Eintrag gescheitert ist, liest der Worker je Stapel alle offenen
  Storage-Einträge.
- `.trash/.superseded/` wird nicht automatisch geleert und zählt nicht zur
  Quota.
