---
title: What is PrivaSync
description: PrivaSync is self-hosted file sync for individuals and small teams.
sidebar:
  order: 1
---

PrivaSync mirrors your files between several devices and one central server that you run yourself. It consists of a **Go server** (REST API, WebDAV and the sync engine), a **web UI** that the server delivers itself, and **desktop clients** for Windows, macOS and Linux. There is also an [Android app](../../guide/android-app/) in an early stage of development.

Its priorities are, in this order: correctness, then speed. **No data loss, not even on conflicts.**

## What makes it different

- **Plain files.** The server stores your files as ordinary files on disk. You can browse, back up or `rsync` the data directory on the host without PrivaSync running.
- **The database is an index.** PostgreSQL only holds the index and metadata. It can be rebuilt from the data directory.
- **Conflicts keep both sides.** When two clients change the same file, the losing version is kept as a copy next to the original and can be resolved in the web UI.
- **One server, one container.** The published image `ghcr.io/priva-sync/privasync-server` contains the server and the web UI. Together with PostgreSQL it is a two-service Docker Compose stack.

## What you get

- Bidirectional sync with any number of desktop clients, delta sync with BLAKE3 and resumable uploads for large files
- Windows Cloud Files placeholders: files show up in Explorer and are downloaded on demand
- A web UI to browse, upload, search, preview and manage files (German and English)
- Trash with restore (it counts toward the user quota), public share links with optional password and expiry, and shares with other users
- WebDAV access with per-device app passwords, for rclone, Windows Explorer and others
- TOTP two-factor authentication with backup codes, or passkeys
- An admin area for users, quotas, audit log, devices and background jobs
- Optional office document preview and editing through an external OnlyOffice-compatible document server
- Optional e-mail notifications through your own SMTP server
- Desktop clients that update themselves with signed updates

## Who it is for

Individuals and small teams who want Dropbox-style sync without giving their data to a third party, and who are comfortable running a Docker Compose stack. This handbook is written with the person who sets it up in mind.

## Good to know before you start

- PrivaSync runs as **exactly one server instance**. It is not designed for horizontal scaling ([ADR-0039](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0039-single-server-instance.md)).
- Run it behind a **TLS-terminating reverse proxy** when it is reachable from the internet.
- The desktop client's self-update downloads from GitHub Releases, so the GitHub repository has to stay public for updates to work.

## Where to go next

- [How it works](../how-it-works/) explains the moving parts.
- [Quick start](../quick-start/) gets a server running in about five minutes.
- The [Administration](../../admin/installation/) section is the full setup manual, and the [User guide](../../guide/web-interface/) covers day-to-day use.
