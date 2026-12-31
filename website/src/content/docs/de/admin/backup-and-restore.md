---
title: Backup und Wiederherstellung
description: Was du sichern solltest, wie du wiederherstellst und wie sich der Datenbankindex aus dem Datenverzeichnis neu aufbauen lässt.
sidebar:
  order: 8
---

PrivaSync hält zwei Arten von Zustand:

| Was | Wo | Rolle |
| --- | --- | --- |
| **Dateien und Metadaten** | `./data` (eingehängt unter `/data`) | Die maßgebliche Quelle. Dateien liegen unverändert und unverschlüsselt als normale Dateien vor und spiegeln die Ordnerstruktur der Clients. |
| **Index und Konten** | PostgreSQL (Docker-Volume `pgdata`) | Ein Cache des Dateiindex plus Kontodaten. Nach einem Totalverlust lässt sich die Datenbank aus `./data` rekonstruieren, allerdings mit Einschränkungen (siehe unten). |

**Sichere beides.** Eine Wiederherstellung aus beiden geht schneller und verliert weniger als ein Neuaufbau.

## Was du sichern solltest

- `./data`, einschließlich versteckter Ordner. Behalte beim Kopieren Dateibesitzer (`10001:10001`) und Berechtigungen bei.
- Einen PostgreSQL-Dump, zum Beispiel:

  ```bash
  docker compose exec -T db pg_dump -U privasync privasync | gzip > privasync-$(date +%F).sql.gz
  ```

- Deine `.env` (sie enthält `JWT_SECRET` und `DB_PASSWORD`) und, falls verwendet, `./config/config.yaml`.

Nicht sichern musst du `./data/.chunks` (temporäre Upload-Chunks), Thumbnails (ein Cache, der neu erzeugt wird) und die Logs in `./data/.logs`.

:::danger[Backups enthalten Zugangsdaten]
`./data/users/` und `./data/shares/` enthalten Metadaten-Dateien mit Passwort-Hashes und Tokens öffentlicher Links. Speichere Backups verschlüsselt, schränke den Zugriff ein und behalte die Dateiberechtigungen bei. Der Server legt diese Verzeichnisse mit dem Modus `0700` und die Dateien mit `0600` an.
:::

Erstelle Datenbank- und Daten-Backup etwa zur selben Zeit. Für einen vollständig konsistenten Snapshot stoppst du den Server kurz (`docker compose stop server`) oder nutzt einen Dateisystem- oder Volume-Snapshot von beidem.

## Aus einem vollständigen Backup wiederherstellen

1. Stoppe den Stack und spiele `./data` mit dem ursprünglichen Besitzer zurück:

   ```bash
   docker compose down
   chown -R 10001:10001 ./data
   ```

2. Starte nur die Datenbank und spiele den Dump ein:

   ```bash
   docker compose up -d db
   gunzip -c privasync-YYYY-MM-DD.sql.gz | docker compose exec -T db psql -U privasync privasync
   ```

   Verwende dafür eine frische, leere Datenbank.

3. Stelle deine `.env` wieder her und starte dann alles: `docker compose up -d`.
4. Führe auf der Seite **Jobs** den Job **Speicherzähler neu berechnen** aus, wenn die Nutzungszahlen nicht stimmen.

## Datenbank aus dem Datenverzeichnis neu aufbauen

Ist die Datenbank verloren, aber `./data` intakt, lässt sich die Datenbank rekonstruieren. Das Repository enthält dafür das Werkzeug `recover`. Es liest die Metadaten-Dateien und den Dateibaum und erstellt Folgendes neu:

- Nutzer aus `data/users/*.json`
- Sync-Ordner aus `data/sync_roots/*.json`
- Freigaben aus `data/shares/*.json`
- den Dateiindex einschließlich Dateien im Papierkorb, indem die Verzeichnisse durchsucht werden (Datei-Hashes werden neu berechnet)

Bestehende Zeilen bleiben unangetastet, und die Migrationen laufen zuerst. Das Werkzeug ist **nicht Teil des veröffentlichten Server-Images**. Führe es aus einem Checkout des Repositorys mit einer Go-Toolchain gegen eine erreichbare Datenbank aus:

```bash
git clone https://github.com/priva-sync/priva-sync.git
cd priva-sync/apps/server
DATABASE_URL='postgres://privasync:<DB_PASSWORD>@<db-host>:5432/privasync' \
  go run ./cmd/recover -data /path/to/data
```

Der Dienst `db` der Beispiel-Compose-Datei veröffentlicht keinen Port. Führe den Befehl entweder in einem Container im selben Netzwerk aus oder veröffentliche den Port vorübergehend auf localhost.

Was **nicht** zurückkommt:

- Zwei-Faktor-Geheimnisse (TOTP) und Backup-Codes stehen nicht in den Metadaten-Dateien. Betroffene Nutzer müssen die Zwei-Faktor-Authentifizierung neu einrichten.
- Daten, die nur in der Datenbank lagen, etwa Audit-Log-Einträge, die Geräteübersicht, App-Passwörter und Sitzungen. Nutzer melden sich neu an und legen neue App-Passwörter an.

Weil beim Neuaufbau die Hashes jeder Datei neu berechnet werden, kann das bei großen Datenbeständen lange dauern.

## Backups testen

Ein Backup, das du nie wiederhergestellt hast, ist nur eine Hoffnung. Spiele hin und wieder auf einem Testrechner in ein separates Verzeichnis und eine separate Datenbank zurück und melde dich an.
