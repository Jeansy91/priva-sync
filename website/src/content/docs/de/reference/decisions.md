---
title: Architekturentscheidungen
description: Index aller Architecture Decision Records (ADRs) von PrivaSync.
sidebar:
  order: 2
---

Jede wesentliche Design-Entscheidung von PrivaSync steht als Architecture Decision Record (ADR) in einer eigenen Datei. Sie erklären, *warum* das System sich so verhält, wie es das tut, und das ist für Administratoren oft genau die Antwort, wenn etwas überrascht, zum Beispiel [warum nur genau eine Serverinstanz unterstützt wird](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0039-single-server-instance.md).

:::note
Die ADRs sind in der Arbeitssprache des Projekts verfasst: viele auf Deutsch (besonders die neueren), ältere auf Englisch. Die Titel stehen hier so, wie sie in den Dateien lauten. Die Dateien liegen auf GitHub und ändern sich nach der Annahme nicht mehr: Eine geänderte Entscheidung wird zu einer neuen ADR, die die alte ablöst.
:::

Siehe auch [Richtlinien und Format der ADRs](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/README.md).

## Alle Entscheidungen

- [ADR-0001: Dateisystem-Resilienz via JSON-Sidecars](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0001-fs-resilience-sidecars.md)
- [ADR-0002: Delta-Sync mit BLAKE3 + rsync-Block-Hashes](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0002-delta-sync-blake3.md)
- [ADR-0003: Konflikte als Loser-Kopie + DB-Row](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0003-conflict-loser-copy.md)
- [ADR-0004: Trash zählt zur Quota (kein separater Topf)](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0004-trash-counts-toward-quota.md)
- [ADR-0005: Cloud Files via WinRT `StorageProviderSyncRootManager`](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0005-cloud-files-winrt.md)
- [ADR-0006: Eigene Sync-Engine in Rust statt Rclone-Wrapper](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0006-own-sync-engine.md)
- [ADR-0007: Security-Audit als Release-Gate](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0007-security-audit-release-gate.md)
- [ADR-0008: Files-Listing und Suche auf Million-File-Roots](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0008-files-listing-and-search-scale.md)
- [ADR-0009: Eigentümer und letzter Bearbeiter in der Detailansicht](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0009-detail-panel-owner-and-last-modifier.md)
- [ADR-0010: Shared Mounts — Empfänger-Sicht auf eingehende user-Shares](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0010-shared-mounts-recipient-view.md)
- [ADR-0011: Shared Mounts — Desktop-Sync](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0011-shared-mounts-desktop-sync.md)
- [ADR-0012: Vereinheitlichte Listing-View und Mount-Decoration](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0012-unified-listing-view-and-mount-decoration.md)
- [ADR-0013: Letzter Bearbeiter pro Datei (zieht ADR-0009 Stufe-2 vor)](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0013-last-modifier-tracking.md)
- [ADR-0014: Share-Permission-Wechsel ohne Widerruf](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0014-share-permission-update.md) *(abgelöst durch ADR-0015)*
- [ADR-0015: Eine User-Freigabe pro Pfad (Grants) + Public-Dual-Link](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0015-share-grants-and-public-dual-link.md)
- [ADR-0016: Konflikt-Auflösung mit Strategien (keep_current / keep_conflict / keep_both)](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0016-conflict-resolution-strategies.md)
- [ADR-0017: File-Mutation-Handler-Dedup via MutationContext, Coordinator bleibt der tiefe Kern](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0017-file-mutation-handler-dedup.md)
- [ADR-0018: WebDAV als FileSystem-Adapter über dem Sync Coordinator](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0018-webdav-over-coordinator.md)
- [ADR-0019: WebDAV PROPPATCH ohne Dead-Property-Store (vorerst)](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0019-webdav-proppatch-no-dead-props.md)
- [ADR-0020: Globale Sync-Ausschlussmuster (.gitignore-Semantik)](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0020-sync-exclusion-patterns.md)
- [ADR-0021: Explorer-Kontextmenü über Shell-Ext + Named-Pipe + Daemon-Service](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0021-explorer-context-menu.md) *(abgelöst durch ADR-0080)*
- [ADR-0022: Coordinator-Mutation als Unit-of-Work — TX-Runner, Outbox-Batch, ein Conflict-Materialisierer](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0022-coordinator-unit-of-work.md)
- [ADR-0023: SSE-Liefersemantik explizit — Durable via Outbox, Ephemeral via Hub](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0023-sse-delivery-semantics.md)
- [ADR-0024: Desktop-Sync-Engine — Entscheidungslogik pur, Ausführung getrennt](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0024-desktop-engine-decision-execution-split.md)
- [ADR-0025: Desktop Auth-Refresh als API-Client-Seam](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0025-desktop-auth-refresh-seam.md)
- [ADR-0026: Passkey/WebAuthn-Login als eigenständige Anmeldemethode](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0026-passkey-webauthn-login.md)
- [ADR-0027: Euro-Office als externer, konfigurierbarer Document-Server](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0027-euro-office-external-document-server.md)
- [ADR-0028: Coverage-Basis fuer das AC-Ziel des Servers](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0028-coverage-basis-scope.md)
- [ADR-0029: Handler-Repository-Entkopplung ueber schmale Rollen-Interfaces](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0029-handler-repository-seam.md)
- [ADR-0030: Security-CI-Gates kalibrieren statt Rauschen unterdruecken](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0030-security-gate-calibration.md)
- [ADR-0031: Security-Findings-Review — Inline-Suppression, echte Fixes, ein bewusstes Deferral](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0031-security-findings-review.md)
- [ADR-0032: pnpm `trustPolicyExclude` fuer zwei bekannte False-Positives](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0032-pnpm-trustpolicy-exclude.md)
- [ADR-0033: Euro-Office Bearbeiten + Speichern über opaken Callback-Token und bestehende Konflikt-Pipeline](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0033-euro-office-edit-save.md)
- [ADR-0034: Non-root Container-USER mit fester UID](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0034-nonroot-container-user.md)
- [ADR-0035: Admin-Release-Verwaltung: server-seitiger Manifest-Bau, inkrementelles Upload-Modell](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0035-admin-release-management.md) *(abgelöst durch ADR-0088)*
- [ADR-0036: Changes-Feed mit monotoner Sequenz statt Timestamp-Cursor](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0036-changes-feed-sequence-cursor.md)
- [ADR-0037: Lokaler Reconcile — selten, gechunkt, hierarchischer Diff statt Voll-Walk pro Zyklus](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0037-local-reconcile-scale-redesign.md)
- [ADR-0038: SSE-Stream authentifiziert über ein eigenes Cookie, nicht über die URL](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0038-sse-cookie-auth.md)
- [ADR-0039: Genau eine Serverinstanz](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0039-single-server-instance.md)
- [ADR-0040: WebDAV authentifiziert über App-Passwörter, nicht über das Kontopasswort](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0040-webdav-app-passwords.md)
- [ADR-0041: Ein Verzeichnis ist eine Zeile, keine Ableitung](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0041-directories-are-rows.md)
- [ADR-0042: Eine Session endet nur, wenn der Server den Refresh-Token ablehnt](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0042-session-survives-refresh-races-and-blips.md) *(abgelöst durch ADR-0046)*
- [ADR-0043: Complete nimmt an, ein eigener Worker assembliert](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0043-chunked-upload-assembly-worker.md)
- [ADR-0044: Ein CI-Workflow, Builds hinter denselben Gates](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0044-single-ci-workflow.md)
- [ADR-0045: Chunks schreiben an ihren Offset, ein Lesedurchgang publiziert](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0045-chunks-write-at-offset.md) *(abgelöst durch ADR-0066)*
- [ADR-0046: Eine Session endet nur bei Ablehnung — in jedem Client, und die Rotation bekommt ein Kulanzfenster](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0046-refresh-rotation-grace-window.md)
- [ADR-0047: Downloads streamen über eine gestagte Temp-Datei](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0047-downloads-stream-through-a-staged-temp-file.md)
- [ADR-0048: Hash-Provenienz und Versions-Pin der Cloud-Filter-Hydration](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0048-placeholder-hash-provenance-and-version-pin.md)
- [ADR-0049: Office-Formatumfang und Round-Trip-Editierbarkeit](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0049-office-format-range-and-round-trip-editability.md)
- [ADR-0050: Der Desktop-Client schreibt ein rotierendes Dateilog](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0050-desktop-client-schreibt-ein-rotierendes-dateilog.md)
- [ADR-0051: Löschen mit If-Match](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0051-delete-mit-if-match.md)
- [ADR-0052: Ordner-Status wird über eine Invalidierungs-Kette wiederhergestellt](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0052-ordner-status-per-invalidierungs-kette.md)
- [ADR-0053: CI setzt den Tag, der Tag baut nur noch](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0053-ci-taggt-selbst-nach-gruenen-gates.md) *(abgelöst durch ADR-0054)*
- [ADR-0054: Ein Lauf pro Release — Gates, Tag und Publish in derselben Ausführung](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0054-ein-lauf-pro-release.md)
- [ADR-0055: Job-Outputs nur als Ja/Nein, Werte aus der Quelle](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0055-job-output-nur-als-ja-nein.md)
- [ADR-0056: Der Voll-Walk läuft entkoppelt, Uploads laufen mit — und ein Abbruch verliert nichts](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0056-walk-entkoppelt-uploads-laufen-mit.md)
- [ADR-0057: Ein Sync-Root auf einem Laufwerks-Root synchronisiert ohne Platzhalter](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0057-laufwerks-roots-synchronisieren-ohne-platzhalter.md)
- [ADR-0058: Der Walk-Checkpoint steht auf jeder Ebene, nicht nur auf der obersten](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0058-walk-checkpoint-auf-jeder-ebene.md)
- [ADR-0059: Live-Änderungen überholen die Walk-Warteschlange](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0059-live-aenderungen-ueberholen-die-walk-warteschlange.md)
- [ADR-0060: Clients aktualisieren sich beim Start selbst, vor allem anderen](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0060-clients-aktualisieren-sich-beim-start-selbst.md)
- [ADR-0061: Geräte registrieren sich bei jedem Refresh, Löschen ist reine Buchführung](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0061-geraete-registrieren-sich-bei-jedem-refresh.md)
- [ADR-0062: Ein offener Änderungs-Auftrag benennt den Pfad, nicht den Zustand](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0062-offener-aenderungs-auftrag-benennt-den-pfad.md)
- [ADR-0063: Verschieben wird an der Dateiidentität erkannt, nicht am Namen](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0063-verschieben-an-der-dateiidentitaet-erkennen.md)
- [ADR-0064: Bulk-Delete-Guard zählt Ordner über Nachfahren, löst über Ratio ODER absolute Schwelle aus](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0064-bulk-delete-guard-zaehlt-ordner-ueber-nachfahren.md)
- [ADR-0065: Teilbaum-Move reist als ein Präfix-Ereignis im Changes-Feed](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0065-teilbaum-move-reist-als-ein-praefix-ereignis.md)
- [ADR-0066: Chunk-Grösse passt sich pro Chunk an, Adressierung wird Byte-Range](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0066-chunk-groesse-passt-sich-pro-chunk-an.md)
- [ADR-0067: Web-Audio/Video streamt über einen Media-Grant statt Voll-Download](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0067-web-media-streaming-ueber-grant-token.md)
- [ADR-0068: Client-Import aus konfigurierbarer Release-Quelle](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0068-client-import-aus-konfigurierbarer-release-quelle.md) *(abgelöst durch ADR-0088)*
- [ADR-0069: Desktop-Commands melden Fehler als `{error, code}`](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0069-desktop-command-fehler-als-code.md)
- [ADR-0070: Der Start wartet weder auf den Platzhalter-Pass noch auf einen neu begonnenen Adopt-Pass](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0070-start-wartet-weder-auf-platzhalter-pass-noch-auf-adopt-neustart.md)
- [ADR-0071: Die Sync-Engine erreicht den Server nur über `AuthedApi`](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0071-sync-engine-erreicht-den-server-nur-ueber-authedapi.md)
- [ADR-0072: Lese- und Schreib-Timeout sind Idle-Timeouts](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0072-lese-und-schreib-timeout-sind-idle-timeouts.md)
- [ADR-0073: Browser-Downloads laufen über den Download-Manager des Browsers](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0073-browser-downloads-laufen-ueber-den-download-manager.md)
- [ADR-0074: Mehrere Sync-Roots erscheinen unter einem PrivaSync-Namespace](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0074-explorer-namespace-for-multiple-sync-roots.md) *(abgelöst durch ADR-0075)*
- [ADR-0075: Explorer-Namespace zeigt Sync-Roots mit ihren Ordner-Icons](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0075-explorer-namespace-links-preserve-root-icons.md) *(abgelöst durch ADR-0076)*
- [ADR-0076: Explorer-Namespace bindet Sync-Roots als aufklappbare Ordner](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0076-explorer-namespace-expandable-sync-roots.md)
- [ADR-0077: Uploads lesen aus einem Snapshot, der unter Schreibsperre entsteht](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0077-uploads-lesen-aus-einem-gesperrten-snapshot.md) *(abgelöst durch ADR-0078)*
- [ADR-0078: Upload-Snapshots liegen im verwalteten Cache mit Speicherreserve](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0078-upload-snapshots-im-cache-mit-speicherreserve.md) *(abgelöst durch ADR-0079)*
- [ADR-0079: Chunked-Uploads setzen nur mit verifiziertem Snapshot fort](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0079-chunked-upload-resume-mit-verifiziertem-snapshot.md)
- [ADR-0080: Windows-11-Explorer-Menü über Sparse Package](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0080-windows-11-explorer-menue-ueber-sparse-package.md) *(abgelöst durch ADR-0081)*
- [ADR-0081: Maschinenweiter Trust für das Windows-11-Sparse-Package](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0081-windows-11-sparse-package-machine-trust.md)
- [ADR-0082: Explorer-Menü-Icons aus dem Web-Iconset und flaches Untermenü](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0082-explorer-menue-icons-und-flaches-untermenue.md)
- [ADR-0083: Legacy-Dateien als Jet-Datenbanken sperren, Konflikt-Mails als Tagesdigest](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0083-legacy-lockdatei-und-konflikt-tagesdigest.md)
- [ADR-0084: Konfliktvergleich zeigt exakte Größe, Datum und Bildvorschau](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0084-konfliktvergleich-mit-datum-groesse-und-bildvorschau.md)
- [ADR-0085: Identische Uploads sind kein Konflikt](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0085-identische-uploads-sind-kein-konflikt.md)
- [ADR-0086: GitHub-Releases als Release-Quelle](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0086-github-releases-als-release-quelle.md) *(abgelöst durch ADR-0088)*
- [ADR-0087: App-Identifier, Herausgeber und Update-Endpunkt aus der Server-URL](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0087-app-identifier-und-update-endpunkt.md)
- [ADR-0088: Client-Updates direkt von GitHub, immer passend zur Server-Version](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0088-client-updates-direkt-von-github-passend-zur-server-version.md)
- [ADR-0089: Lange Pfade unter Windows](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0089-lange-pfade-unter-windows.md)
- [ADR-0090: Ein öffentlicher Link pro Pfad, mit umschaltbarer Rolle und Passwort](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0090-ein-oeffentlicher-link-mit-passwort.md)
- [ADR-0091: Uploads ohne Selbstunterbrechung und Barrieren](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0091-uploads-ohne-selbstunterbrechung.md)
- [ADR-0092: Projekt-Website und Handbuch mit Astro Starlight](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0092-projekt-website-mit-starlight.md)
