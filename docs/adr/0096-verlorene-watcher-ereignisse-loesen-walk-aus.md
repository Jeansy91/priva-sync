# ADR-0096: Verlorene Dateisystem-Ereignisse lösen sofort einen Voll-Walk aus

**Status:** Accepted
**Datum:** 2026-12-23

## Kontext

Entstehen sehr viele Dateien auf einmal, läuft unter Windows der Puffer von
`ReadDirectoryChangesW` über (unter Linux die inotify-Warteschlange). In einem
Test mit 4000 Dateien bemerkte der Client nur 276. `notify` meldet den Verlust
als Ereignis ohne Pfad mit `Flag::Rescan`; der Watcher hat es verworfen. Die
übrigen Dateien fand erst der Sicherheitsnetz-Lauf nach bis zu 20 Minuten
([ADR-0037](0037-local-reconcile-scale-redesign.md)), bis dahin meldete die
Oberfläche „alles aktuell“.

Begünstigt wurde der Überlauf durch den Kanal zur Sync-Engine: 256 Plätze, und
ein voller Kanal hält den Callback-Thread von `notify` an.

## Entscheidung

- Der Watcher reicht die Meldung als `FileEvent::Rescan` weiter. Die Engine
  startet daraufhin im nächsten entprellten Zyklus einen Voll-Walk über alle
  Roots, denn welcher betroffen ist, ist nicht bekannt.
- Läuft für einen Root bereits ein Walk
  ([ADR-0056](0056-walk-entkoppelt-uploads-laufen-mit.md)), kann er am
  betroffenen Verzeichnis schon vorbei sein. Er wird deshalb nach seinem Ende
  noch einmal vollständig durchlaufen. Mehrere Meldungen ergeben einen
  weiteren Durchlauf; davor liegen 10 Sekunden Pause, damit anhaltende
  Änderungen keine Walks ohne Unterbrechung erzeugen.
- Der Kanal fasst 8192 Ereignisse.
- Solange ein Walk läuft, meldet der Client „wird synchronisiert“ statt „alles
  aktuell“.

Der Sicherheitsnetz-Lauf bleibt für Verluste, die niemand meldet.

## Verworfen

- **Nur den Puffer vergrößern:** Das verschiebt die Grenze, ein größerer Schub
  geht weiterhin unbemerkt verloren.
- **Ein Watcher je Root, um den betroffenen Root zu kennen:** vorerst nicht,
  denn ein Walk über unveränderte Roots liest nur Metadaten.

## Konsequenzen

- Nach einem Überlauf kostet es einen Walk über alle Roots, auf sehr großen
  Roots spürbar.
- Bei anhaltendem Überlauf wiederholt sich der Walk, mit der Pause dazwischen.
