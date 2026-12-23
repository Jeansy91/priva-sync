# ADR-0094: Android-App mit Flutter in einem eigenen Repository

**Status:** Accepted
**Datum:** 2026-12-23

## Kontext

Die SPEC (§11) und [Issue #4](https://github.com/Jeansy91/priva-sync/issues/4)
sehen für Phase 2 eine mobile App mit Flutter vor, bisher als Ordner `mobile/`
in diesem Repository. Umgesetzt ist davon noch nichts.

Zwei Dinge sprechen gegen den Ordner:

- Ein Release ist hier ein einziger Lauf für Server und Desktop-Clients
  ([ADR-0054](0054-ein-lauf-pro-release.md)), und der Server bietet nur die
  Clients seiner eigenen Version an
  ([ADR-0088](0088-client-updates-direkt-von-github-passend-zur-server-version.md)).
  Eine App, die der Nutzer selbst installiert, braucht einen eigenen Takt und
  muss mit mehreren Server-Versionen zurechtkommen.
- Flutter bringt eine eigene Toolchain (Dart, Android SDK, Gradle) mit, die mit
  pnpm, Go und Cargo nichts teilt. Jeder CI-Lauf hier würde länger, ohne dass
  Server oder Desktop etwas davon haben.

Es fehlt außerdem ein Vertrag, gegen den ein getrenntes Repository bauen kann.
Die SPEC nennt eine generierte OpenAPI-Beschreibung, es gibt sie aber nicht; die
Bindings in `packages/api-client` sind von Hand geschrieben.

## Entscheidung

**1. Flutter, zuerst nur Android.** iOS bleibt aus derselben Codebasis möglich,
ist aber nicht Teil der ersten Version. Der Umfang bleibt der aus SPEC §11:
Anmeldung mit 2FA, Dateien ansehen und herunterladen, Kamera-Backup in eine
Richtung, öffentliche Links öffnen. Kein Zwei-Wege-Sync, keine
Konfliktauflösung.

**2. Eigenes Repository** mit eigener CI, eigener Versionsnummer und eigenem
Signaturschlüssel. Der Ordner `mobile/` entfällt. Beide Repositories sollen in
einer gemeinsamen GitHub-Organisation liegen.

**3. Eine OpenAPI-Beschreibung ist der Vertrag.** Sie lebt hier beim Server und
beschreibt zunächst nur die Endpunkte, die die App nutzt. Ein Server-Test
vergleicht sie mit den registrierten Routen, damit sie nicht veraltet. Die App
erzeugt ihren Client daraus und prüft beim Verbinden, ob der Server neu genug
ist.

**4. Das Kamera-Backup nutzt die vorhandenen Chunk-Uploads**
([ADR-0043](0043-chunked-upload-assembly-worker.md),
[ADR-0066](0066-chunk-groesse-passt-sich-pro-chunk-an.md)). Sie lassen sich
fortsetzen, und das ist nötig, weil Android einen Hintergrundlauf jederzeit
beenden kann.

## Verworfen

- **`mobile/` in diesem Repository:** koppelt den Release-Takt der App an den
  Server und belastet jeden CI-Lauf.
- **Native Android-App mit Kotlin:** hätte beim Hintergrund-Backup weniger
  Reibung, iOS bräuchte dann aber eine zweite App.
- **`packages/api-client` weiterverwenden:** TypeScript hilft einer Dart-App
  nicht, und ohne maschinenlesbare Beschreibung müssten beide Seiten von Hand
  synchron bleiben.

## Konsequenzen

- Eine Änderung an einem beschriebenen Endpunkt kann eine bereits installierte
  App brechen. Solche Änderungen müssen abwärtskompatibel sein oder die nötige
  Mindestversion anheben.
- Oberfläche und Hintergrund-Backup der App müssen sich eine gemeinsame,
  gesperrte Token-Erneuerung teilen: Ein nach Ablauf der Grace-Zeit erneut
  benutzter Refresh-Token beendet alle Sitzungen des Nutzers
  ([ADR-0046](0046-refresh-rotation-grace-window.md)).
- Passkeys in der App brauchen später eine Erweiterung der erlaubten Herkunft
  am Server ([ADR-0026](0026-passkey-webauthn-login.md)).
- Ein Umzug dieses Repositories in eine Organisation betrifft auch die
  Desktop-Clients: Sie akzeptieren Updates nur von der fest eingebauten
  Repository-Adresse (ADR-0088). Vor einem Wechsel der angekündigten Adresse
  muss ein Release ausgeliefert sein, dessen Clients beide Adressen annehmen.
