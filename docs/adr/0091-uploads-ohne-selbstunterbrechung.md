# ADR-0091: Uploads ohne Selbstunterbrechung und Barrieren

**Status:** Accepted
**Datum:** 2026-12-01

## Kontext

Auf großen Sync-Roots (über 100 000 Dateien) lief der Upload in auffälligen
Schüben: Ein Log-Auszug zeigt pro Zyklus genau ein Upload-Häppchen von 200
Dateien (`UPLOAD_RUN_CHUNK`, ADR-0059), danach die Verarbeitung von 200
Server-Änderungen und eine Pause bis zum nächsten Zyklus. Die Pause wuchs mit
der Größe des Roots von rund 5 s auf 80 bis 140 s; etwa 40 % der Laufzeit
gingen in diesen Pausen verloren. Transiente Fehler oder Retries kamen nicht
vor. Drei Ursachen greifen ineinander:

1. **Selbstunterbrechung.** `upload_one` wandelt die Datei vor dem Upload in
   einen Platzhalter um und markiert sie als „syncing". Der Watcher meldet das
   als Änderung. `stage_upload` fand die Zeile `pending` mit unveränderter
   Größe und Zeit, las die Datei dennoch vollständig, schrieb die Zeile neu und
   hob sie in die Prioritätsspur. Der Zähler `lane_arrivals` stieg, und
   `process_uploads` brach den Batch nach dem ersten Häppchen ab (ADR-0059) —
   jeder Batch unterbrach sich selbst.
2. **Barriere je Häppchen.** `run_uploads` startete alle Dateien eines
   Häppchens und wartete auf alle. Am Ende lief nur noch die langsamste Datei
   (Parallelität 3 auf 1); eine Datei im Retry-Backoff
   (`BACKOFF_SECS = [0, 5, 30, 120, 600]`) hielt das nächste Häppchen bis zu
   rund 12,5 Minuten auf.
3. **Echo der eigenen Uploads.** Der Server-Feed liefert die gerade
   hochgeladenen Dateien zurück. `apply_server_change` berechnete für jede den
   Hash (volles Lesen, auch bei Videos), nur um bei „bereits synchron" zu enden.

## Entscheidung

**Watcher.** `stage_upload` behandelt eine Zeile im Status `pending`, deren
Größe und Änderungszeit mit der Datei übereinstimmen, nicht als Änderung: kein
Hash, kein Upsert, kein Eintritt in die Spur (`Ok(None)`). Die Zeile beschreibt
diese Bytes bereits; eine Attribut- oder Platzhalter-Änderung ist keine
Inhaltsänderung. Betroffen ist bewusst nur `pending`; `pending_failed`,
`in_use` und `blocked_remote_quota` behalten ihre bisherige Behandlung. Ändern
sich Größe oder Zeit (Datei wird noch geschrieben, echte Bearbeitung), greift
der bisherige Pfad unverändert.

**Gleitendes Fenster.** `process_uploads` ruft `run_uploads` einmal mit dem
ganzen Batch und der Ankunftsmarke auf. `run_uploads` hält höchstens
`concurrency * 2` Tasks gleichzeitig; sobald einer fertig ist, rückt der
nächste nach. Der Faktor 2 sorgt dafür, dass ein Task im Backoff zwar einen
Fensterplatz, aber keinen Transfer-Slot belegt und kein Slot leer bleibt. Die
Preemption nach ADR-0059 wird vor jeder zu startenden Datei geprüft statt alle
200 Dateien: Danach wird nichts mehr gestartet, die laufenden Tasks laufen aus,
und `run_uploads` meldet die Preemption. Nicht gestartete Dateien bleiben
`pending` — der Batch ist ein Fenster auf die Warteschlange, kein Anspruch
darauf. Die Nachrück-Entscheidung ist als reine Funktion (`spawn_budget`)
getestet. `UPLOAD_RUN_CHUNK` entfällt; das verfeinert den entsprechenden Punkt
aus ADR-0059, der Rest bleibt gültig.

**Echo ohne Hash.** `apply_server_change` kehrt früh zurück, wenn die lokale
Zeile `synced` ist, `server_version` und Server-Hash dem Feed-Eintrag
entsprechen und die Datei auf der Platte noch Größe und Änderungszeit der Zeile
hat (`is_own_echo`, reine Funktion mit Tests). Dann gibt es nichts zu
vergleichen und nichts neu zu lesen.

## Konsequenzen

- Ein Batch unterbricht sich nicht mehr durch die eigenen Uploads; Preemption
  tritt nur noch bei echten Live-Änderungen ein. Die Pausen nach je 200 Dateien
  entfallen, ebenso das erneute Lesen der Dateien im Watcher und im Echo.
- Die Preemption greift feiner (pro Datei) und kostet nur einen atomaren Lesezugriff.
- Es laufen höchstens `concurrency * 2` Upload-Tasks statt bis zu 200.
- Grenzfall: Die Änderungszeit hat Sekundenauflösung. Eine Bearbeitung mit
  gleicher Größe innerhalb derselben Sekunde wie das Staging sieht der Watcher
  nicht; es entfällt nur der Vorrang in der Spur. Der Hash-Vorlauf in
  `process_uploads` liest vor dem Upload ohnehin neu, der Inhalt bleibt also
  korrekt. Entsprechend nimmt der Echo-Kurzschluss eine gleich große, in
  derselben Sekunde geänderte Datei erst beim nächsten Walk wahr.
- Bekannter Restpunkt: Das Ende jedes 2000-Zeilen-Batches
  (`UPLOAD_BATCH_LIMIT`) bleibt eine Barriere. Eine Datei im Retry-Backoff
  verzögert weiterhin den nächsten Zyklus, aber nur einmal je Batch.

## Nachtrag: Störungen der Verbindung

Nach 6 Minuten Serverstörung begann der Upload erst 396 s nach der Rückkehr:
Die Dateien warteten in der Retry-Pause, der Batch lief so lange weiter.

- Meldet die SSE-Verbindung den Server nach Fehlversuchen wieder, enden alle
  Retry-Pausen sofort und ein Zyklus startet. Ein so verkürzter Versuch zählt
  in der Stufenfolge nicht mit (höchstens 10 Mal), damit eine flatternde
  Verbindung die Versuche nicht aufbraucht.
- Ohne Kontakt (keine Verbindung; solange SSE nicht verbinden kann auch
  Zeitüberschreitung und HTTP 5xx außer 507) wartet ein Upload oder Löschen
  höchstens 30 s je Pause und gibt danach auf. Der Versuch zählt nicht für die
  Datei. Die Zeile bleibt `pending` bzw. `pending_delete` und ruht 60 s, dann
  doppelt so lange, höchstens 300 s, damit große Dateien nicht in jedem Zyklus
  neu gehasht werden; beim Wiederverbinden ist sie sofort fällig.
- Ist der Server erreichbar, betrifft ein 502/503/504 die eine Anfrage (etwa
  eine Datei über dem Zeitlimit des Proxys): Er behält die Stufen und zählt.
