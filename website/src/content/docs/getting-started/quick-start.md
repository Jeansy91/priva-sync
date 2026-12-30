---
title: Quick start
description: Run PrivaSync with Docker Compose in about five minutes.
sidebar:
  order: 3
---

You need a Linux host (or any machine) with Docker and the Docker Compose plugin. This gets you a working server on `localhost`; for a public setup continue with the [Administration](../../admin/installation/) handbook.

## 1. Get the files

Get [`docker-compose.yml`](https://github.com/priva-sync/priva-sync/blob/main/docker-compose.yml) and [`.env.example`](https://github.com/priva-sync/priva-sync/blob/main/.env.example) from the repository. In `docker-compose.yml`, replace the `build:` block of the `server` service with the published image:

```yaml
image: ghcr.io/priva-sync/privasync-server:latest
```

Instead of `latest` you can pin a version. All versions are listed under [Releases](https://github.com/priva-sync/priva-sync/releases).

## 2. Create the `.env` file

Copy `.env.example` to `.env` and set the two required variables:

| Variable | Description |
| --- | --- |
| `DB_PASSWORD` | Password of the PostgreSQL database |
| `JWT_SECRET` | Secret for signing tokens, at least 32 characters |

```bash
cp .env.example .env
# generate a secret, then paste it into .env as JWT_SECRET
openssl rand -hex 32
```

## 3. Prepare the data directories and start

The container runs as the fixed non-root user 10001, so the directories must belong to it:

```bash
mkdir -p ./data ./config && chown -R 10001:10001 ./data ./config
docker compose up -d
```

The web UI and the REST API are now on `http://localhost:8080`, WebDAV on port `8081`. Check the health endpoint:

```bash
curl http://localhost:8080/healthz
```

## 4. Install the desktop client

Download the client for your system from the [Releases](https://github.com/priva-sync/priva-sync/releases/latest) page:

- **Windows (x86_64):** `privasync-windows-x86_64-setup.exe`
- **Linux (x86_64):** `privasync-linux-x86_64.AppImage` (make it executable and run it)
- **macOS (Apple Silicon / Intel):** `privasync-darwin-aarch64.dmg` / `privasync-darwin-x86_64.dmg`

Start the client, enter the URL of your server and sign in. The builds are not signed with a paid code-signing certificate, so Windows SmartScreen may warn on first start: choose "More info", then "Run anyway". The macOS builds are not notarized: open the app with right click, "Open".

## Before you go public

:::caution[Important]
- **Run exactly one server instance.** `--scale server=2` is not supported ([ADR-0039](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0039-single-server-instance.md)).
- **Use HTTPS** through a reverse proxy, and set `BASE_URL` and `CORS_ORIGINS` to your public URL, for example `https://sync.example.com`.
- **Behind a reverse proxy, set `TRUSTED_PROXIES`**, otherwise rate limit, login lockout and audit log lose their meaning.
:::

Settings come from environment variables or from a mounted `config/config.yaml`. Environment variables follow the format `PRIVASYNC_<SECTION>__<FIELD>`, with one underscore after `PRIVASYNC` and a double underscore between levels. For example `server.base_url` becomes `PRIVASYNC_SERVER__BASE_URL`. Environment variables win over the config file.

## Next steps

- [Installation](../../admin/installation/), [configuration](../../admin/configuration/) and [reverse proxy](../../admin/reverse-proxy/) in detail
- [The web interface](../../guide/web-interface/) for your users
