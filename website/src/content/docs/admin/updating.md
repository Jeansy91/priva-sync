---
title: Updating
description: Update the server image and how desktop clients follow automatically.
sidebar:
  order: 9
---

## Update the server

Check the [release notes](https://github.com/priva-sync/priva-sync/releases) first, then:

```bash
# take a backup first, see "Backup and restore"
docker compose pull
docker compose up -d
```

The server applies database migrations automatically on start. Watch the log:

```bash
docker compose logs -f server
```

Verify with `curl -fsS http://localhost:8080/healthz` and check the version on the **Statistics** page of the admin area.

If you pinned a version, change the tag in `docker-compose.yml` (`ghcr.io/priva-sync/privasync-server:<version>`) before pulling. Pinning is recommended for production so that updates happen when you decide.

:::caution[Back up before updating]
Migrations change the database schema, and a rollback to an older server image after a migration is not guaranteed to work. Keep a database dump from before the update, see [Backup and restore](/priva-sync/admin/backup-and-restore/).
:::

:::note
Only the latest release receives security fixes. Keep the server current.
:::

Instructions for specific upgrades, such as ownership changes of the data directory, are in the release notes. If you update an installation from before the container ran as a non-root user, run `chown -R 10001:10001 ./data ./config` once.

## Desktop clients

Desktop clients update themselves on start. The server only offers the client version that **matches its own version**:

1. A new release is published on GitHub with the installers and signed update packages for Windows, macOS and Linux.
2. You update the server image to that version.
3. When a client starts, it asks the server for updates. The server points it directly to the matching release assets on GitHub.
4. The client verifies the cryptographic signature of the update before installing it.

Consequences for you:

- Keeping the server current is how you roll out client updates. There is nothing to upload or import and nothing to configure.
- Clients never move to a version newer than the server, and never downgrade.
- The server host does not need access to GitHub, but every client does, because downloads come straight from GitHub's release assets.
- A locally built server image contains no client manifest and therefore offers no updates. Use the published image.

## Installing clients the first time

Point users to the release assets on the [releases page](https://github.com/priva-sync/priva-sync/releases) (Windows installer, Linux AppImage, macOS disk images). PrivaSync does not use paid code-signing certificates, so Windows SmartScreen or macOS Gatekeeper may show a warning on first launch. On Windows choose **More info**, then **Run anyway**. On macOS right-click the app and choose **Open**. The automatic updates are verified separately by the update signature.

User-facing steps are in the [Quick start](/priva-sync/getting-started/quick-start/).
