# ADR-0100: Die Zeile folgt der Datei, der Server-Move bleibt als Auftrag offen

**Status:** Accepted
**Datum:** 2026-12-24

## Kontext

Wer unter Windows eine reine Online-Datei umbenannte oder verschob, verlor sie
auf dem Server. Der Watcher meldet `From` und `To` getrennt
([ADR-0063](0063-verschieben-an-der-dateiidentitaet-erkennen.md)). `From` machte
die Zeile verschwunden und später zur Löschung, `To` wurde verworfen, weil eine
dehydrierte Datei nicht hochgeladen werden darf. Der Platzhalter blieb unter dem
neuen Namen ohne Zeile zurück, sein Blob nannte den alten Pfad, und das Öffnen
endete mit 404. Dasselbe traf jeden Ordner mit Online-Dateien.

Hydrierte Dateien ohne gemerkte **Dateiidentität** (rund 24.500 von 25.200 in
echten Ordnern) gingen als Löschen plus Hochladen raus. Der Server widerruft
dabei die Freigabelinks. ADR-0063 hatte zugesagt, die Spalte auch bei Download
und Walk zu füllen; getan hat es nur das Staging des Watchers.

## Entscheidung

**Die Regel:** Der Client sendet für eine Zeile oder Ordnerzeile kein DELETE,
solange die Datei unter einem anderen Namen im selben Sync Root liegt.

- **Zwei Belege, keine Zeitannahme.** Von der verlassenen Zeile aus fragt der
  Client das Dateisystem, wo die Datei mit dieser Identität jetzt liegt
  (`OpenFileById`, `GetFinalPathNameByHandleW`). Vom neuen Pfad aus sucht er die
  Herkunft über die Identität oder über den Pfad im Blob des Platzhalters, der
  eine eigene Identität entbehrlich macht. Bestätigt wird ein Treffer durch
  Blob, sonst Größe und Inhalts-Hash, bei Online-Dateien Größe.
- **Ohne Identität entscheidet erst ein Voll-Walk.** Eine Zeile ohne Identität
  wird nur gelöscht, wenn ein Walk, der nach ihrem Verschwinden begann, sie
  nirgends gefunden hat.
- **Die Zeile folgt sofort, der Server über ein Journal.** Umbenennen der Zeilen
  und Eintrag in `local_moves` passieren in einer Transaktion. Die Aufträge
  werden der Reihe nach ausgeführt und überstehen Neustart und Ausfall. Solange
  einer offen ist, warten Uploads und Löschungen unter seinen Pfaden, und der
  Pull des Roots ruht.
- **Danach zeigt der Platzhalter auf den neuen Pfad** (`CfUpdatePlaceholder`,
  nur die Identität, ohne Hydration). Als synchron wird er dabei nur markiert,
  wenn der Server den Inhalt hat: Sonst könnte Windows eine noch nicht
  hochgeladene Änderung dehydrieren.
- **Ohne Download.** Schon das Öffnen mit `CfOpenFileWithOplock` lädt eine
  Online-Datei herunter (auf einem Gerät gemessen). Die Identität wird deshalb
  über ein `CreateFileW`-Handle mit `WRITE_DAC` geschrieben, ohne Rückfall.
  Lehnt Windows ab, bleibt der erledigte Auftrag stehen: Er hält weder Pull noch
  Uploads auf und wird je Zyklus einmal erneut versucht. Dasselbe gilt für
  Umbenennungen vom Server: Der Eintrag entsteht mit den Zeilen in einer
  Transaktion, ohne Server-Aufruf und ohne Echo, und verschwindet, sobald alle
  Platzhalter umgestellt sind. „Speicherplatz freigeben“ öffnet eine Datei ohne
  lokale Daten gar nicht erst.
- **Hydration mit altem Pfad.** Bis der Platzhalter umgestellt ist, verfolgt der
  Callback dessen Pfad durch das Journal: angefragt wird, wo die erledigten
  Aufträge die Datei hingebracht haben, geprüft wird gegen die Zeile nach allen
  Aufträgen. Trägt inzwischen eine neue Datei den alten Namen, entscheidet die
  Datei-Id, sonst der Ort; bleibt es offen, scheitert das Lesen, statt fremden
  Inhalt zu liefern. Den Ort liefert Windows nur mit
  `CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH`, sonst ist `NormalizedPath` NULL.
- **Nicht auf den Async-Threads.** Suchen, Hashen und Cloud-Files-Aufrufe laufen
  in `spawn_blocking`; der Hydrations-Callback braucht dieselbe Runtime.
- **Letzte Prüfung vor jedem DELETE**: derselbe Entscheid noch einmal,
  unmittelbar vor dem Senden.
- **Wenn der Server nicht kann:** 5xx und offline werden wiederholt. Eine Datei
  ohne bekannte Version wird vorher abgefragt, denn ohne `If-Match` legt der
  Server bei belegtem Ziel mit jedem Versuch eine Konfliktkopie an. Ist das
  Ziel belegt und wurde unsere Datei inzwischen weiter umbenannt, werden beide
  Aufträge zu einem. Geht das nicht (ein Ordner darüber wurde verschoben, oder
  ein Auftrag dazwischen braucht den Namen), oder liegt die Datei noch dort,
  bekommt sie einen freien Namen („name (2).ext“). Lehnt
  der Server endgültig ab, gehen hydrierte Dateien als neu hoch, Online-Dateien
  bleiben unberührt. Gelöscht wird in keinem dieser Fälle.
- **Das eigene Echo.** Einen Verzeichnis-Move meldet der Changes-Feed zurück
  ([ADR-0065](0065-teilbaum-move-reist-als-ein-praefix-ereignis.md)). Der Client merkt ihn
  sich und übergeht ihn, sonst träfe er einen neuen Ordner unter dem alten Namen.
- **Tombstones sind nur ein Hinweis.** Ein Move hinterlässt im Feed am
  verlassenen Pfad einen Tombstone mit neuer Id; steht dort inzwischen eine
  andere Datei, träfe er sie. Maßgeblich ist die Reihenfolge des Feeds: Ein
  lebender Eintrag oder ein Ordner-Move mit höherer `seq` am selben Pfad (oder
  darunter) hebt die Vormerkung auf, egal auf welcher Seite er kommt und was
  beim Anwenden aus ihm wird. Gelöscht wird erst nach der letzten Seite, und
  vorher fragt der Client alle vorgemerkten Pfade gebündelt ab: Was lebt,
  bleibt, ohne Antwort bleibt alles vorgemerkt.
- **Eine Stat-Antwort „gelöscht“ belegt nichts.** Ein Pfad trägt neben der
  lebenden Zeile Tombstones früherer Dateien, und ältere Server antworten mit
  irgendeiner davon. Der Server liefert jetzt die lebende, sonst die neueste
  Zeile. Der Client bleibt auch ohne das sicher: Der Retry-Lauf merkt eine
  Löschung nur vor, wenn die Id die der Zeile ist, ein Move gilt erst bei
  unbekanntem Pfad als ohne Quelle, und ein freier Name muss ganz ohne
  Geschichte sein. Der Fall „aus dem Mount hinausverschoben“ (fremde Id, kein
  lebender Eintrag) wird über den Feed weiterhin gelöscht.
- **Ordner, die in einem vorhandenen aufgehen** (Ordner gelöscht, ein anderer
  bekommt seinen Namen), werden Eintrag für Eintrag verschoben. Fehlende
  Dateien darunter werden wie jede andere verschwundene beurteilt. Den leeren
  Quellordner löscht der Client erst, wenn die Auflistung des Servers darunter
  nur noch Ordner zeigt, denn ein Ordner-DELETE nimmt alles mit.
- **Geparkte Namen** (`.privasync-swap-`, beim Tausch zweier Namen) legt der
  Pull nie lokal an. Wird die Datei einer verschwundenen Zeile inzwischen als
  neue vorgemerkt (gleiche Identität, nie hochgeladen), übernimmt unmittelbar
  vor dem Upload die Zeile sie, statt eine zweite Datei anzulegen.
- **Identität genügt, wenn der alte Pfad leer ist.** Eine bearbeitete und
  umbenannte Datei bestätigt weder Inhalt noch sicher ihr Blob; die
  NTFS-Datei-Id trägt eine Sequenznummer und benennt nur diese eine Datei.
- **Versionen beim Empfänger.** Der Server erhöht `server_version` jeder
  verschobenen Zeile, die Nachfahren erscheinen aber nicht im Feed. Der Client
  erhöht sie beim Anwenden eines Präfix-Ereignisses selbst, einmal je Ereignis;
  bei per File-Id erkannten Umbenennungen übernimmt er die Version des Eintrags.
  Sonst scheitert die Hydration an [ADR-0048](0048-placeholder-hash-provenance-and-version-pin.md).
- **Die Identität wird nachgetragen** bei Walk, Upload, Download, Anlegen von
  Platzhaltern und Übernahme vorhandener Dateien, in Stapeln und ohne Migration.

Ohne Zugriff über die Identität (Linux, macOS) bleibt es beim Join aus ADR-0063;
Umbenennungen laufen auch dort über das Journal.

## Verworfen

- **Zeitfenster zum Paaren von `From` und `To`:** Es rät, wie in ADR-0063.
- **Nur die Löschung zurückhalten**, bis `To` gestagt ist: Ein verlorenes
  Ereignis oder ein Neustart reicht, und die Datei ist wieder gelöscht.
- **Alle Platzhalter nach dem Blob absuchen:** Bei Millionen Zeilen zu teuer;
  der Zugriff über die Identität kostet ein Handle je verschwundener Zeile.

## Konsequenzen

- Freigabelinks und File-Id bleiben bei Umbenennungen erhalten.
- Löschungen von Zeilen ohne Identität warten auf einen Voll-Walk, auf großen
  Roots lange. Nach dem ersten Walk haben die Zeilen eine Identität.
- Ein dauerhaft mit 5xx scheiternder Move hält den Pull seines Roots an.
- Online-Dateien, die in einen ausgeschlossenen Ordner oder einen anderen Sync
  Root wandern, werden weder gelöscht noch verschoben.
- Schon verwaiste Platzhalter (Zeile gelöscht, Blob unbekannt) werden nicht
  angefasst, nur im Log gemeldet.
- Zwei Tabellen (`local_moves`, `local_move_echoes`) und ein Index mehr.

## Referenzen

- [ADR-0063](0063-verschieben-an-der-dateiidentitaet-erkennen.md)
- [ADR-0065](0065-teilbaum-move-reist-als-ein-praefix-ereignis.md)
- [ADR-0099](0099-lokale-pfade-in-jeder-unicode-schreibweise.md)
