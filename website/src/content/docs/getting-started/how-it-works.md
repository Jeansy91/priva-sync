---
title: How it works
description: The architecture of PrivaSync explained for administrators - components, data flow and what is stored where.
sidebar:
  order: 2
---

This page explains what you are going to run and what lives where. For the full technical overview see [Architecture](../../reference/architecture/).

## The components

| Component | Technology | What it does |
| --- | --- | --- |
| **Server** | Go, chi, PostgreSQL | REST API, SSE live updates, WebDAV, sync coordination. Also serves the web UI. |
| **Web UI** | React, TypeScript | Browse, upload, search, preview, share, admin area. Delivered by the server. |
| **Desktop client** | Tauri 2, sync engine in Rust | Mirrors folders between a computer and the server. |
| **PostgreSQL** | PostgreSQL 16 | Index and metadata. |

```text
Desktop (Tauri) -+
Browser (React) -+-- REST + SSE --> Server (Go) --> PostgreSQL (index, metadata)
rclone / WebDAV -+                       +--------> /data (plain files)
```

## What is stored where

- **`/data`** (mounted from `./data`): your users' files, as plain files in the folder structure they see. Next to them are small metadata sidecars and the server logs.
- **PostgreSQL**: the index, metadata, users, shares, quotas, audit log. It speeds everything up, but the files themselves do not live in it. Sidecar files in the data directory make it possible to rebuild the database state.
- **`/config`** (optional, read-only): a `config.yaml`. Everything can also be set through environment variables.

:::caution
Backups of `./data` contain credentials: the sidecars under `./data/users/` and `./data/shares/` hold password hashes and link tokens. Store backups encrypted and with restricted access.
:::

Back up **both** the data directory and the database. The data directory is the part you cannot afford to lose.

## How a sync works

1. A desktop client watches its folders with a file system watcher. A chunked, resumable full walk catches changes made while the client was offline.
2. Changes are uploaded in chunks. Large files use delta sync with BLAKE3 hashes, so only changed blocks travel.
3. The server is the single source of truth. It orchestrates every write (upload, move, delete, restore) in one transaction, checks the quota first, and records the result.
4. Other clients learn about changes through a live SSE connection and pull them from an ordered changes feed, using a sequence cursor rather than timestamps.

Moving a file is recognised by the file's identity, not its name, so a move is not mistaken for a delete plus a new upload.

## Conflicts never lose data

If two clients change the same file at the same time, one write wins. The losing version is saved next to it as `<name>.conflict-<timestamp>.<ext>` and appears in the web UI, where you can compare both versions side by side and decide. Uploads of identical content are not treated as a conflict.

## Quotas and trash

Each user has a storage quota. Deleted files go to the trash and **still count toward the quota** until the trash is emptied, the 30-day purge removes them, or the sync folder is deleted. Admins set quotas per user. The server can send e-mails when a user crosses 80 % and 95 %, if you configure SMTP.

## Ways to get at your files

| Access | Port | Authentication |
| --- | --- | --- |
| Web UI and REST API | 8080 | Account sign-in, optional TOTP or passkeys |
| WebDAV | 8081 | Per-device **app passwords** (the account password does not work there) |
| Desktop client | 8080 | Account sign-in with refreshing tokens |

## Security model in short

- Short-lived access tokens with a rotating refresh token; optional TOTP and passkeys.
- Rate limiting and login lockout. Behind a reverse proxy, set `TRUSTED_PROXIES`, otherwise every user looks like the proxy.
- The container runs as the non-root user 10001.
- Client updates are verified with an Ed25519 signature before they are installed.

## Operational facts worth knowing

- **One server instance only.** Tokens live in process memory, the SSE hub is process-local and the outbox has a single worker.
- **The server does not distribute client binaries itself.** It offers the client version that matches its own and points the updater at the GitHub release.
- **Optional office editing** needs a separate OnlyOffice-compatible document server that you run yourself.

Ready? Continue with the [Quick start](../quick-start/).
