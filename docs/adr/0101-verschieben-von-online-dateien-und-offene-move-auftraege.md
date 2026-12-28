# ADR-0101: Die Zeile folgt der Datei, der Server-Move bleibt als Auftrag offen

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
- **Ein Blob ohne Zeile sagt nichts.** Programme speichern unter einem
  Hilfsnamen und benennen um. Trägt eine Zeile keine Identität, gilt die Datei
  an ihrem Pfad nur dann als fremd, wenn die Identität oder der Blob auf eine
  andere, dem Server bekannte Zeile zeigt, deren Datei nicht mehr an ihrem Pfad
  liegt (auch dort, wohin ein offener Auftrag sie gebracht hat). Sonst wird die
  Identität eingetragen. Ohne das pendelte eine solche Zeile endlos zwischen
  „verschwunden“ und „ausstehend“.
- **Die erste Identität wird am Inhalt geprüft, wenn der Blob widerspricht.**
  Nimmt eine synchrone Zeile ohne Identität die einer lokal vorhandenen Datei
  an, deren Platzhalter einen anderen Pfad nennt, wird die Datei einmal gehasht;
  weicht sie ab, ist die Zeile ausstehend. Größe und mtime allein könnten
  zufällig passen. Ohne Blob (kein Platzhalter) wird nicht gelesen, sonst läse
  der erste Start nach dem Update jede solche Datei ganz. In Kauf genommen: Eine
  fremde Datei ohne Blob mit gleicher Größe und gleichem mtime am Pfad einer
  Zeile ohne Identität gilt als deren Datei. Die Online-Datei einer anderen
  Zeile nimmt sie nie an.
- **Identitäten vor dem Verbinden.** Vor dem Anmelden bei Cloud Files tragen
  Zeilen ohne Identität die ihrer Online-Datei ein, wo immer im Root sie liegt:
  Deren Blob kann noch niemand umgeschrieben haben und nennt die Zeile. Danach
  lässt sich eine vor dem Start verschobene oder getauschte Datei unterscheiden.
  Ordner sind ausgenommen.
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
  Inhalt zu liefern. Vor dem Blob zählt die gelesene Datei: Kennt genau eine
  Zeile ihre Identität, wird deren Inhalt geholt und an deren Version gebunden.
  Ein Blob ohne Zeile führt zur Zeile am Ort der Datei. Ein Vergleich mit
  `server_hash` ist nicht möglich, weil Windows Ausschnitte anfordert. Den Ort
  liefert Windows nur mit
  `CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH`, sonst ist `NormalizedPath` NULL.
- **Der Blob wird nachgezogen.** Eine Datei, die eine andere ersetzt hat,
  behält den Pfad, von dem sie kam. Er wird vor dem Upload und vor
  „Speicherplatz freigeben“ aus dem Kontextmenü auf den Zeilenpfad gesetzt.
  Gibt der Explorer selbst frei, erfährt der Client nichts (der
  Dehydrate-Callback ist nicht registriert); dann trägt die Suche über die
  Identität.
- **Eine Seite älter als ein Move wird nicht angewendet.** Watcher und Walk
  merken Moves auch während eines Pulls vor. Nach jeder geholten und jeder
  angewendeten Seite prüft der Client, ob ein Auftrag offen ist, und hört dann
  auf; der Cursor hält den Rest fest. Sonst läse die Umbenennungserkennung den
  Vorsprung der Zeilen als Umbenennung auf dem Server und nähme den Move zurück.
- **Lesen, Prüfen und Eintragen unter einer Sperre** (`LocalDb::gate`,
  DB-weit, im selben Thread erneut nehmbar). Watcher, Walk, Resolve,
  Upload-Vorbereitung und Pull laufen in eigenen Tasks; wer mit einer alten Kopie
  einer Zeile entschied, löschte nach einem fertigen Tausch die eben verschobene
  Datei am Server. Blockiert wird auch, während unter der Sperre eine Datei
  gehasht wird (einmal ihr Inhalt, nur bei Zweifel am Ziel eines Moves), ein
  Ordner zusammengeführt oder Platzhalter umgestellt werden.
- **Ein Move muss noch stimmen.** Am Ziel liegt die Datei der bewegten Zeile,
  oder ihre Identität ist im Ordner nirgends mehr zu finden; geprüft wird an der
  frisch gelesenen Zeile, unmittelbar vor dem Eintragen. Weicht die Zeile des
  Aufrufers in Identität oder Version ab, geschieht nichts, und meinen zwei
  Zeilen dieselbe Datei, wird nie gelöscht. Ausgenommen, weil nichts zu
  vergleichen ist: Zeilen ohne Identität, Ordner und die eigenen
  Umbenennungen des Journals (Parken beim Tausch, Ausweichname „(2)“,
  zurückgenommener Move).
- **Keine veraltete Auskunft.** Die Suche nach der Identität wird geglaubt, wenn
  am genannten Ort auch diese Datei liegt; sonst wird neu gesucht (dreimal, dann
  „nicht feststellbar“). Ohne das ging im Zufallstest Inhalt verloren, auch durch
  Uploads über die Zeile einer Online-Datei.
- **Netz vor jedem DELETE einer Datei**, unabhängig von der Buchführung: Liegt die
  Datei der Zeile, die gehen soll, nur online noch im Sync-Ordner (nicht
  Papierkorb, nicht außerhalb), geht kein DELETE hinaus, mit einer Warnzeile im
  Log. Ausgenommen ist, wenn der Server denselben Inhalt für die Zeile am
  Fundort ohnehin hat. Ein Journal-Löschauftrag merkt sich dafür Identität, Hash,
  Server-Id, Größe und mtime des Verdrängten (Migration 21). Wird er
  unterdrückt, bekommt die Datei ihre Zeile zurück: am bisherigen Serverpfad,
  oder, wenn der inzwischen einer anderen Zeile gehört, unter einem freien Namen,
  wohin der Auftrag als Move umgeschrieben wird; von dort folgt sie ihrer Datei
  wie jede andere. Beansprucht die Zeile am Fundort dieselbe Datei, lässt sie
  los, und der Pull holt ihren Serverstand erneut. Ohne Identität (ältere Zeilen
  und Aufträge) wird gesendet wie bisher. Ist die Suche nicht feststellbar,
  wartet der Journal-Auftrag und wird nach fünf Versuchen ohne DELETE verworfen
  (der Pull holt die Datei zurück); beim Löschen einer Zeile gilt das Urteil wie
  bisher.
- **Jeder Eintrag prüft noch einmal, unter derselben Sperre.** Auch innerhalb einer
  Seite kann ein Move dazukommen. Vor jedem Eintrag und jeder Umbenennung bricht
  der Client ab, wenn inzwischen ein Auftrag offen ist, und lässt den Cursor
  stehen. Das Schreiben selbst (Platzhalter, veröffentlichter Download,
  Konfliktkopie, Ordner, Umbenennung, Löschung) prüft noch einmal und hält dabei
  dieselbe Sperre wie das Eintragen eines Auftrags. Liegt die
  Datei der Zeile schon woanders, ohne dass der Watcher das gemeldet hat,
  entsteht am alten Pfad kein neuer Platzhalter; der Eintrag kommt in die
  Wiederholungsliste.
- **Eine Server-Umbenennung gibt keine Identität weiter.** Steht am Ziel eine
  andere Datei als die der Zeile, oder hat eine andere den alten Pfad
  übernommen, während die eigene woanders liegt, wird nicht gespiegelt. Die
  Einträge werden dann einzeln angewendet.
- **Was unter einem Ordner neu ist, zieht nicht mit um.** Liegt nach dem
  Umbenennen unter dem alten Namen schon Neues (neuer Ordner gleichen Namens)
  oder im Ziel eine Datei, die inzwischen hineingeschoben wurde, wird der Ordner
  Eintrag für Eintrag verschoben: Neues bleibt unter dem alten Namen, keine
  Zeile verdrängt eine andere dem Namen nach.
- **Ältere Server und die Version.** Lehnt der Server einen Move nur wegen der
  Version ab, fragt der Client die Quelle ab. Antwortet statt der lebenden Zeile
  ein Tombstone, gilt die Version aus der Ablehnung, wenn diese die Quelle nennt
  und die Auflistung des Ordners dort die Datei der Zeile zeigt (File-Id oder
  Hash, soweit bekannt).
- **Kein Auftrag hält den Pull für immer an.** Offline und 5xx werden weiter
  abgewartet. Bleibt ein Auftrag trotz Antwort des Servers liegen (fünfmal je
  Programmlauf), wird er aufgegeben: Zieht dieselbe Datei später weiter, beginnt
  der nächste Auftrag dort, wo der Server sie hat. Sonst wird die Umbenennung
  lokal zurückgenommen, wenn der alte Pfad frei ist, andernfalls gilt dasselbe
  wie bei einer endgültigen Ablehnung, und der Stand des alten Pfads wird neu
  geholt. Gelöscht wird nichts.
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
  bleiben unberührt. Gelöscht wird in keinem dieser Fälle. Eine Datei, die ein
  späterer Auftrag von außerhalb hineinschiebt, behält ihre Version: Der Server
  hat sie noch, der eigene Move bringt sie mit.
- **Das eigene Echo.** Einen Verzeichnis-Move meldet der Changes-Feed zurück
  ([ADR-0065](0065-teilbaum-move-reist-als-ein-praefix-ereignis.md)). Der Client merkt ihn
  sich und übergeht ihn, sonst träfe er einen neuen Ordner unter dem alten Namen.
  Vergessen wird er erst, wenn der Cursor über seine Feed-Seite hinaus ist: Eine
  abgebrochene Seite kommt noch einmal, und das Echo gälte sonst als Umbenennung
  am Server, die den lokalen Ordner umbenennt und mit späteren Tombstones leert.
  Je Seite deckt jeder Vermerk nur ein Ereignis, ein weiteres gleiches gilt als
  fremd. Ordner-Ereignisse, die dieselben Pfade berühren, werden dafür in der
  Reihenfolge des Feeds angewendet.
- **Während eine Anfrage läuft, geht es lokal weiter.** Was vor einem Move,
  Upload oder Löschen gelesen wurde, sagt nichts darüber, wo die Dateien bei der
  Antwort stehen. Jede Antwort wird deshalb unter der Sperre auf das Journal und
  die Zeilen angewendet, wie sie dann sind: Die Versionserhöhung trifft alles,
  was mit dem Move mitkam, wo immer es inzwischen liegt, in einer Transaktion mit
  dem Abschluss des Auftrags. Ein während des Uploads vorgemerkter Stand bleibt
  offen, eine inzwischen an den Pfad verschobene Datei bleibt stehen.
- **Verlorene Versionen heilen.** Antwortet der Server beim Öffnen mit anderer
  Version, oder kommt ein eigener Ordner-Move zurück, übernimmt die Zeile die
  Version nur bei gleicher Datei-Id und gleichem Hash.
- **„Speicherplatz freigeben“ stellt den Platzhalter her.** Windows löscht das
  In-Sync-Bit beim Umbenennen, und eine Konvertierung kann scheitern. Nach der
  Prüfung wird beides nachgeholt, ebenso beim Start.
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
- **Eine Zeile ist eine Datei.** Liegt an ihrem Pfad eine andere, während ihre
  eigene noch woanders im Root ist und nicht vollständig lokal, wird nie
  hochgeladen: Erst folgt die Zeile ihrer Datei (ein belegtes Ziel wird
  geparkt), sonst wartet sie. Das gilt beim Vormerken, im Walk, im Pull und
  unmittelbar vor dem Upload. Eine als synchron geführte Zeile wird an fremder
  Identität neu beurteilt, auch bei gleicher Größe und mtime.
- **Unveränderter Inhalt ist kein Konflikt.** Meldet der Feed für einen Pfad den
  Hash, den die Zeile schon vom Server hat (typisch das Echo des eigenen Moves),
  übernimmt der Client nur die Version; eine lokale Änderung oder Löschung bleibt
  offen. Dafür bleibt `server_hash` beim Vormerken erhalten, und beim
  Nachführen von Größe und mtime entfällt der veraltete `content_hash`. Findet
  die Prüfung vor dem Anwenden eines Eintrags erst einen Move, wartet der Eintrag.
- **Versionen im Journal.** Ein Move erhöht auch die Version schon notierter
  Löschungen derselben Datei. Hinter einer solchen Löschung gehört der Pfad einer
  anderen Datei, deren Zeile ein früherer Auftrag nicht anfasst. Wurde eine
  Datei bearbeitet und dann über eine andere geschoben, gilt die alte als
  angekommen, sobald der Server den Inhalt genau dieser Datei hat.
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

## Prüfung und offene Fälle

Ein Zufallstest (`sync/sim_tests.rs`, fester Seed) spielt Umbenennen, Tauschen,
Ersetzen, Bearbeiten, Löschen und Anlegen gegen ein Servermodell, mit verlorenen,
vertauschten und verspäteten Ereignissen und beliebig eingestreuten
Sync-Schritten, auch während eine Feed-Seite angewendet wird, und doppelten
Umbenennungs-Ereignissen; ein zweiter
zusätzlich Ordner-Umbenennungen. Ein Teil der Zeilen
hat keine Identität (auch bei Online-Dateien), ein Teil der Platzhalter nennt
einen Hilfsnamen, und am Ende muss jede synchrone Datei auch nach dem Freigeben
ihren eigenen Inhalt öffnen. Er verschränkt auf der Ebene ganzer Funktionen; die
Sperre prüft ein eigener Test mit mehreren Threads. Im Modell
haben Zeilen ohne Identität einen eigenen mtime (siehe oben). Ergebnis über
100.000 Szenarien: ohne Ordner-Umbenennung alle richtig, mit
Ordner-Umbenennung 38 Fehlschläge (siehe unten; nach der letzten Korrektur nur
die zuvor gescheiterten Seeds erneut geprüft).
Mit der gemeinsamen Sperre über 20.000 Szenarien: ohne Ordner-Umbenennung alle
richtig, mit ihr 2 Fehlschläge (offene Zeilen, kein Inhalt verloren).
Seit das Modell Umbenennungen auch wie Windows meldet und alte Ordnernamen
sofort neu benutzt: ohne Ordner-Umbenennung alle richtig, mit ihr 3 von 20.000
(offene Zeilen, kein Inhalt verloren), nur mit Ereignissen alle richtig.

Vier weitere Läufe lassen Benutzer, Watcher und Menü auch zwischen Anfrage und
Antwort handeln. Sie sind nur an den Inhalten gemessen: Nichts geht verloren, es
kann aber unter einem freien Namen wie „name (2)“ liegen, und eine Zeile für eine
übrig gebliebene Kopie am Server darf offen bleiben.

**Ordner umbenannt, alter Name sofort neu benutzt.** Windows meldet eine
Umbenennung als Entfernen und neuen Eintrag, nie als Paar. Die Identität eines
Ordners entsteht nicht durch Kopieren: Trägt die Zeile sie, ist der Ordner an
ihrem Pfad nur ein gleichnamiger neuer. Eine lokale Datei, die unter demselben
Namen in einem anderen Ordner liegt, während eine neue an ihrem Pfad steht, ist
dann mit ihrem Ordner gewandert und kein Editor-Speichern, wenn dieser Ordner
nach Identität der alte ist oder der Server darin noch nichts hat. Ein nicht
leerer Ordner ohne Zeile, der gemeldet wird, wird samt Inhalt vorgemerkt.

**„Speicherplatz freigeben“** im Menü leert eine Datei nur, wenn ihre Zeile
synced ist, ihre Identität, Größe und mtime passen, der Server den Inhalt hat,
kein Auftrag sie betrifft, keine zweite Zeile dieselbe Datei meint und im
Sync-Ordner keine Zeile auf ihre Datei wartet (sonst ließ sich im Zufallstest
eine Datei mit fremdem Inhalt öffnen). Der Rest wird ausgelassen und gemeldet.
Das Freigeben durch den Explorer selbst und durch die Speicheroptimierung von
Windows geht am Client vorbei.

Bekannte Lücken:

- **Nur mit Ereignissen** bleibt im Zufallstest ein Teil der Szenarien bis zum
  nächsten Walk unvollständig (von 2.000: ohne Ordner-Umbenennung 8, mit ihr 27;
  `SIM_COMPLETE=1`).
- **Eine einzige Datei in einem Ordner ohne Zeile**, in den schon anderes
  gewandert ist, gilt weiter als Editor-Speichern.
- **Eine offene Zeile, die nie entschieden wird** (`Hold`), sperrt das Freigeben
  im ganzen Sync-Ordner.
- **Weiterbewegt nach der Prüfung:** Eine Antwort der Suche nach der Identität
  gilt nur, wenn die Datei beim Nachlesen dort liegt. Was der Benutzer zwischen
  diesem Nachlesen und der Verwendung bewegt, sieht niemand.
- **Ordner-Umbenennungen**, gemischt mit Dateioperationen (38 der 100.000
  Szenarien): 36 behalten eine offene Zeile, 2 lassen eine Datei nicht öffnen.
  Nicht einzeln untersucht.
- **Ordner ohne Identität**, dessen Platzhalter den Pfad eines anderen Ordners
  ohne Identität nennt, bekommt seine erst, wenn jener eine hat (nächster Walk).
  Zwei vor dem ersten Walk getauschte Ordner warten so aufeinander (aus dem Code
  gelesen, nicht getestet).
- **Zeile ohne Identität, deren Datei fehlt:** Die Prüfung vor dem Anlegen eines
  Platzhalters erkennt den Move nicht, bevor ihn der Watcher meldet.
- **Schon falsch heruntergeladene Dateien** (lokal, als synchron geführt) erkennt
  der Client nicht; erneutes Freigeben und Öffnen heilt sie.
- **Freigeben durch den Explorer** meldet Windows ohne registrierten
  Dehydrate-Callback nicht; das Öffnen hängt dann an der eingetragenen Identität.

## Nachtrag: eine Datei, eine Zeile

- Eine Zeile mit Identität übernimmt nie die einer anderen Datei. Steht am Ziel eine fremde Online-Datei, wird die Zeile beurteilt; steht dort eine fremde Datei mit Inhalt, geht sie in den Upload.
- Die Identität einer Online-Datei, die eine andere dem Server bekannte Zeile trägt, wird nicht vergeben, denn nur deren Inhalt kann den Platzhalter füllen. Mit lokalem Inhalt darf vorübergehend eine zweite Zeile dieselbe Datei nennen.
- Der Walk löst Altbestand auf: Die Zeile, an deren Pfad die Datei liegt, behält die Identität; eine Zeile, an deren Pfad etwas anderes liegt, bekommt dessen Identität oder keine. Es entstehen weder Moves noch Löschungen.
- Gleiche Größe und Änderungszeit wie eine synchrone Zeile, aber anderer Inhalt, ist keine Bearbeitung und erlaubt keine Löschung.

## Nachtrag: In-Sync und Freigeben nur über ein exklusives Handle

Zwischen Prüfen und Handeln kann der Benutzer eine andere Datei unter denselben Namen legen. Freigeben und das Setzen des In-Sync-Bits öffnen die Datei deshalb einmal ohne Freigabe für andere (`LocalFs::hold`), vergleichen Identität, Größe und Änderungszeit über dieses Handle und handeln über dasselbe Handle. Ist die Datei offen, bleibt sie, wie sie ist. Nicht abgedeckt ist das Aktualisieren eines Platzhalters auf einen neuen Serverstand (`update_placeholder`).

## Nachtrag: während des Uploads und Fehler des Servers

- Eine während des Uploads verschwundene Datei bleibt `disappeared`; der Serverstand wird nur vermerkt. Eine neue Datei, die währenddessen umbenannt wurde, wird als Move nachgetragen; ist sie weg und hat keine Zeile, folgt ein Löschauftrag mit der erhaltenen Version.
- Antwortet der Server auf einen Move wiederholt mit 5xx, während andere Anfragen gelingen, werden bei vorhandenem Zielordner die Dateien einzeln verschoben, sonst wird der Auftrag verlustfrei aufgegeben. Bei einem allgemeinen Ausfall wird nichts aufgegeben.
- Ein 409 für einen Ordner-Move führt ebenfalls zum Verschieben einzeln, wenn der Ordner hier alles enthält, was der Server am Ziel hat.

## Nachtrag: der Benutzer handelt, während der Client eine Datei beurteilt

- Walk, Watcher und `settle_occupant` sehen sich die Datei einmal an (Identität, Größe, Änderungszeit) und noch einmal, bevor sie eine Zeile schreiben. Weicht etwas ab, wird nichts geschrieben; Watcher-Ereignis oder nächster Walk beurteilen den Pfad neu. Eine Identität wird nur geschrieben, wenn ihre Datei noch am Pfad steht. Die Dateien werden dafür nicht exklusiv geöffnet. Das Fenster zwischen letztem Ansehen und Schreiben bleibt.
- Die Antwort auf einen Upload setzt eine Zeile, die das Journal inzwischen verschoben hat, nur dann auf synchron, wenn sie für die gesendete Datei steht.
- Hat der Server den Inhalt einer verschobenen Datei schon am Ziel, übernimmt die Zeile dort deren Identität, bevor der alte Pfad gelöscht wird.
- Eine nie gesendete Zeile, an deren Pfad eine Online-Datei liegt, wird verworfen statt auf synchron gesetzt: Die nächste Löschmeldung des Servers zu dem Pfad würde sonst diese Datei entfernen.
- Vor jedem Upload wird erneut geprüft, ob inzwischen ein Move den Pfad zurückhält. Wird ein Ordner umbenannt, während gerade ein Upload unter seinem alten Namen läuft, nimmt der Server die neue Datei weiterhin mit.

## Nachtrag: in sync heißt nicht Größe und Zeit

Manche Programme schreiben in eine Datei und lassen Größe und Änderungszeit, wie
sie waren. Windows nimmt dabei nur die In-Sync-Marke weg. Wer dann nach Größe und
Zeit neu markiert, leert beim „Speicherplatz freigeben“ den neuen Inhalt, und
zurück kommt der alte.

- Ohne In-Sync-Marke wird vor dem Markieren und vor dem Leeren der Inhalt
  gehasht und mit dem `server_hash` der Zeile verglichen. Nur bei Gleichheit wird
  markiert oder geleert; sonst wird die Zeile „pending“ und die Änderung
  hochgeladen. Ohne `server_hash` geschieht nichts.
- Gehasht wird ohne exklusives Handle und ohne Gate: Bei mehreren Gigabyte darf
  kein anderes Programm so lange ausgesperrt sein. Vorher werden Identität,
  Größe und `ChangeTime` (Unix: `ctime`) gemerkt und unter dem kurzen exklusiven
  Handle verglichen. Jedes Schreiben ändert `ChangeTime`, auch eines, das die
  Änderungszeit zurücksetzt. Weicht etwas ab, geschieht nichts.
- Walk und Watcher lesen eine nach Größe und Zeit unveränderte Datei ebenfalls,
  wenn ihrem Platzhalter die Marke fehlt.
- Unter dem Gate wird die Zeile erneut geprüft.
- Auch nach Umbenennen, Upload und Download fehlt die Marke zunächst. Dann wird
  einmal gehasht.
- Eine Datei, die kein Platzhalter ist, wird so nicht bemerkt. Geleert wird sie
  aber auch nicht ungelesen.

## Nachtrag: der Server überschreibt und löscht nur, was unverändert ist

- Vor dem Löschen: Lokale Bytes ohne In-Sync-Marke, oder mit anderer Größe oder
  Zeit als in der Zeile, werden gehasht (ohne Gate) und mit `server_hash`
  verglichen. Mit Marke wird nicht gelesen, damit Massenlöschungen schnell
  bleiben.
- Eine veränderte Datei bleibt liegen und wird als neue hochgeladen. Unter einem
  gelöschten Ordner wird sie wie bisher eine nie hochgeladene Datei neben den
  Ordner in eine `.conflict`-Kopie gerettet, ebenso eine Datei ohne Zeile.
  Scheitert die Kopie, bleibt der Ordner.
- Vor dem Überschreiben: Was beurteilt wurde, muss beim Schreiben noch dasselbe
  sein (Stempel wie oben), sonst wird die Änderung später erneut angewendet.
  Lokale Bytes ohne Zeile gelten als lokale Änderung (Konfliktweg).
- Ein Walk hebt ein vorgemerktes Löschen nicht auf, wenn die Datei unverändert
  ist. Sonst ging es verloren, solange die Seite noch lief oder die
  Massenlöschung auf Bestätigung wartete.
- Bewusst verworfen wird nur die Änderung in einer schreibgeschützten Freigabe
  (ADR-0011).

## Nachtrag: einen Ordner löschen, während unter dem Namen wieder einer steht

Der Server löscht mit einem Ordner alles darunter, ohne `If-Match`. Wurde ein
Ordner gelöscht und sofort ein anderer auf seinen Namen gelegt, urteilte der
Client nach der Identität der alten Ordnerzeile („weg“) und schickte diese
Löschung neben den Uploads ab. Sie nahm die neuen Dateien am Server mit, der
Pull entfernte sie dann lokal.

- Steht am Pfad wieder ein Ordner, ist die Ordnerzeile nicht gelöscht
  (`Verdict::Present`). Die alten Dateien werden einzeln gelöscht, mit Version.
- Ordner-Löschungen laufen nach allem anderen eines Schubs, die äußersten
  zuerst. Ordner, die nicht ineinander liegen, laufen nebeneinander (bis zu 3),
  ebenso die Listen einer Ebene; höchstens 3 Anfragen sind gleichzeitig
  unterwegs. Währenddessen wird nichts hochgeladen. Eine Löschung
  beantwortet die vorgemerkten Ordner darunter mit: eine `DELETE`-Anfrage je
  Baum, eine Liste je Ordner darin, ein `stat`.
- Wird der Schub unterbrochen oder schlägt eine Anfrage fehl, bleibt die Zeile
  vorgemerkt.
- Ein Ordner wird am Server nur gelöscht, wenn keine Zeile darunter offen ist
  und jede Datei, die der Server dort hat, zu einer Zeile mit diesem Inhalt
  gehört, deren Datei lokal fehlt. Sonst gehen nur diese Dateien, einzeln mit
  Version; der Ordner bleibt und der Pull holt den Rest.
- Eine ausgeschlossene Datei (Ignore-Muster, `.tmp`, `.conflict.`) ohne Zeile
  hält den Ordner nicht fest, sie wird wie bisher mitgelöscht.
- Was nach der Antwort unter dem Pfad liegt, wird neu hochgeladen.

Grenze: Zwischen der Liste und der Löschung kann ein anderes Gerät etwas in den
Ordner legen; es landet im Papierkorb des Servers. Schließen lässt sich das nur
am Server, etwa mit einer Löschung nur für Ordner ohne Dateien. Dateien, deren
Name hier nicht angelegt werden kann, halten den Ordner am Server fest.

Hat eine Zeile ungemeldet die Identität einer neuen Datei an ihrem Pfad
übernommen, während ihr Upload aussteht, und wird die Online-Datei, die den
Pfad noch nennt, anderswo gefunden, gehört die Zeile wieder ihr (`claim`).

## Nachtrag: ein überholter Upload bleibt nicht am Server liegen

Ein Ordner wurde gelöscht, während eine große Datei daraus hochlud, und ein
anderer bekam seinen Namen. Der Server speicherte die alte Datei erst danach,
keine Zeile stand mehr für sie, sie blieb dort liegen. Der Ordner-Move traf auf
sie, die alte Fassung gewann, die neue wurde zur `.conflict`-Kopie.

Jeder Upload wird deshalb vor dem Senden notiert (`local_unclaimed`: Pfad,
Hash, Version; `-1` ohne Antwort), bis eine Zeile oder ein Lösch-Auftrag für
ihn steht. Was übrig ist, wird vor den Moves erledigt:

- Liegt am Server unter dem Pfad nicht dieser Inhalt in dieser Version, hat
  jemand anderes geschrieben: nichts tun. Ohne Antwort wird eine Stunde lang
  nachgesehen, ein langsamer Server kann noch speichern.
- Steht unter dem Namen eine eigene Zeile, übernimmt sie Hash und Version, ihr
  Upload ersetzt die Fassung mit `If-Match`. Ein Lösch-Auftrag bekommt die
  Version.
- Sonst DELETE mit `If-Match`, danach die leeren Ordner darüber, für die hier
  nichts steht.

Trifft ein Upload auf einen Konflikt mit selbst gesendetem Inhalt, übernimmt
die Zeile dessen Version, statt eine Konfliktkopie anzulegen. Der Pull wartet,
solange ein beantworteter, überholter Upload offen ist.

## Bekannte Grenzen

- Verschwindet ein Ordner, der keine eigene Ordnerzeile hat, bemerkt der Walk die
  Zeilen darunter nicht; sie bleiben „synced“. Es geht kein Inhalt verloren, der
  Server behält eine Kopie. Im Walk wird das nicht geändert: Zeilen auf Verdacht
  als verschwunden vorzumerken, könnte Dateien am Server löschen.
- Vereinzelt behält der Server nach überlappenden Aktionen eine Kopie einer
  Datei, die lokal woanders liegt.
- Zwischen dem letzten Blick und dem Schreiben oder Löschen bleibt ein sehr
  kurzes Fenster. Ein Programm, das auch `ChangeTime` zurücksetzt, wird nicht
  bemerkt.
- Wird eine Online-Datei ohne Ereignis während eines Walks verschoben und an
  ihren Pfad eine neue gelegt, kann deren Upload den Inhalt am Server
  überschreiben, wenn er läuft, bevor die verschobene Datei gesehen wurde.

## Referenzen

- [ADR-0063](0063-verschieben-an-der-dateiidentitaet-erkennen.md)
- [ADR-0065](0065-teilbaum-move-reist-als-ein-praefix-ereignis.md)
- [ADR-0099](0099-lokale-pfade-in-jeder-unicode-schreibweise.md)
