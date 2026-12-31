---
title: Backup and restore
description: What to back up, how to restore, and how the database index can be rebuilt from the data directory.
sidebar:
  order: 8
---

PrivaSync keeps two kinds of state:

| What | Where | Role |
| --- | --- | --- |
| **Files and metadata** | `./data` (mounted at `/data`) | The source of truth. Files are stored unmodified and unencrypted as plain files, mirroring the folder structure of the clients. |
| **Index and accounts** | PostgreSQL (Docker volume `pgdata`) | A cache of the file index plus account data. It can be reconstructed from `./data` after a total loss, with limits (see below). |

**Back up both.** A restore from both is faster and loses less than a rebuild.

## What to back up

- `./data`, including hidden folders. Preserve file ownership (`10001:10001`) and permissions when copying.
- A PostgreSQL dump, for example:

  ```bash
  docker compose exec -T db pg_dump -U privasync privasync | gzip > privasync-$(date +%F).sql.gz
  ```

- Your `.env` file (it contains `JWT_SECRET` and `DB_PASSWORD`) and, if used, `./config/config.yaml`.

You do not need to back up `./data/.chunks` (temporary upload chunks), thumbnails (a cache that is regenerated) or the logs in `./data/.logs`.

:::danger[Backups contain credentials]
`./data/users/` and `./data/shares/` contain metadata files with password hashes and public-link tokens. Store backups encrypted, restrict access and keep file permissions. The server creates these directories with mode `0700` and files with `0600`.
:::

Take database and data backups at about the same time. For a fully consistent snapshot, stop the server briefly (`docker compose stop server`), or use a filesystem or volume snapshot of both.

## Restore from a full backup

1. Stop the stack and put `./data` back with the original ownership:

   ```bash
   docker compose down
   chown -R 10001:10001 ./data
   ```

2. Start only the database and load the dump:

   ```bash
   docker compose up -d db
   gunzip -c privasync-YYYY-MM-DD.sql.gz | docker compose exec -T db psql -U privasync privasync
   ```

   Use a fresh, empty database for this.

3. Restore your `.env`, then start everything: `docker compose up -d`.
4. Run **Recalculate storage counters** on the **Jobs** page if usage numbers look off.

## Rebuild the database from the data directory

If the database is lost but `./data` is intact, the database can be reconstructed. The repository contains a `recover` tool that reads the metadata files and the file tree and re-creates:

- users, from `data/users/*.json`
- sync folders, from `data/sync_roots/*.json`
- shares, from `data/shares/*.json`
- the file index including trashed files, by scanning the directories (file hashes are recomputed)

Existing rows are left untouched and migrations run first. The tool is **not part of the published server image**. Run it from a checkout of the repository with a Go toolchain, against a reachable database:

```bash
git clone https://github.com/priva-sync/priva-sync.git
cd priva-sync/apps/server
DATABASE_URL='postgres://privasync:<DB_PASSWORD>@<db-host>:5432/privasync' \
  go run ./cmd/recover -data /path/to/data
```

The `db` service of the example Compose file does not publish a port; either run the command in a container on the same network or temporarily publish the port to localhost.

What does **not** come back:

- Two-factor (TOTP) secrets and backup codes are not stored in the metadata files. Affected users must set up two-factor authentication again.
- Data that only lived in the database, such as audit log entries, device overview, app passwords and sessions. Users sign in again and create new app passwords.

Because the rebuild recomputes hashes of every file, it can take a long time on large data sets.

## Test your backups

A backup you never restored is a hope, not a backup. Restore into a separate directory and database on a test machine from time to time and sign in.
