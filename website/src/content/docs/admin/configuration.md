---
title: Configuration reference
description: Every setting of the PrivaSync server, with environment variable, default and meaning.
sidebar:
  order: 3
---

The server reads its settings from environment variables and, optionally, from a `config.yaml`. Environment variables win over the file.

## How settings are applied

- **Environment variables** use the format `PRIVASYNC_<SECTION>__<FIELD>`: one underscore after the prefix, two underscores between levels. Example: `server.base_url` becomes `PRIVASYNC_SERVER__BASE_URL`.
- **Config file**: the server looks for `config.yaml` in `/config` and in the working directory. The Compose file mounts `./config` to `/config` read-only. A template is available as `apps/server/config.example.yaml` in the repository.
- **Compose `.env` file**: the shipped `docker-compose.yml` maps short names from `.env` (for example `BASE_URL`) to the `PRIVASYNC_...` variables. The tables below list both. A dash means there is no short name in the Compose file, so set the `PRIVASYNC_...` variable directly (under `environment:`) or use `config.yaml`.
- Durations use Go notation such as `30s`, `15m` or `720h`.

:::caution
The server validates the configuration at startup and exits with an error message if something is invalid. Check `docker compose logs server` after changing values.
:::

## Required

| `.env` name | Variable | Default | Description |
| --- | --- | --- | --- |
| `DB_PASSWORD` | (used in `PRIVASYNC_DATABASE__URL` and for PostgreSQL) | none | Database password. Pick a strong random value. |
| - | `PRIVASYNC_DATABASE__URL` | none | PostgreSQL connection URL. Compose builds it as `postgres://privasync:${DB_PASSWORD}@db:5432/privasync`. |
| `JWT_SECRET` | `PRIVASYNC_AUTH__JWT_SECRET` | none | Secret used to sign tokens. At least 32 characters, must not start with `changeme` or `change_me`. Generate with `openssl rand -hex 32`. |

## Server

| `.env` name | Variable | Default | Description |
| --- | --- | --- | --- |
| - | `PRIVASYNC_SERVER__HOST` | `0.0.0.0` | Address the listeners bind to. |
| - | `PRIVASYNC_SERVER__API_PORT` | `8080` | Port for the REST API, live updates and web interface. |
| - | `PRIVASYNC_SERVER__WEBDAV_PORT` | `8081` | Port for WebDAV. |
| `BASE_URL` | `PRIVASYNC_SERVER__BASE_URL` | `http://localhost:8080` | Public URL of the server. Used for links in emails, passkey (WebAuthn) host name and origin, secure cookies, and by the document server to fetch files. Use `https://cloud.example.com`. |
| `CORS_ORIGINS` | `PRIVASYNC_SERVER__CORS_ORIGINS` | `http://localhost:8080` | Comma-separated list of allowed browser origins. Set it to your public URL. |
| `TRUSTED_PROXIES` | `PRIVASYNC_SERVER__TRUSTED_PROXIES` | empty | Comma-separated networks (CIDR) or addresses whose `X-Forwarded-For` / `X-Real-IP` headers are believed. Empty means no forwarding header is trusted. Must be set behind a reverse proxy, see [Reverse proxy and HTTPS](/priva-sync/admin/reverse-proxy/). An invalid entry stops the server at startup. |
| - | `PRIVASYNC_SERVER__STATIC_PATH` | `/srv/web` in the image | Directory with the built web interface. Leave unchanged. |

## Database

| `.env` name | Variable | Default | Description |
| --- | --- | --- | --- |
| - | `PRIVASYNC_DATABASE__MAX_CONNS` | `20` | Maximum size of the connection pool. |
| - | `PRIVASYNC_DATABASE__MIN_CONNS` | `2` | Connections kept open. |
| - | `PRIVASYNC_DATABASE__CONN_MAX_LIFETIME` | `1h` | Maximum lifetime of a pooled connection. |

## Storage

| `.env` name | Variable | Default | Description |
| --- | --- | --- | --- |
| - | `PRIVASYNC_STORAGE__DATA_PATH` | `/data` | Directory inside the container where files and metadata are stored. Mount a persistent volume here. |
| `MAX_UPLOAD_SIZE_MB` | `PRIVASYNC_STORAGE__MAX_UPLOAD_SIZE_MB` | `10240` | Upload limit per file in MB (10 GB). |

## Authentication and sessions

| `.env` name | Variable | Default | Description |
| --- | --- | --- | --- |
| `ACCESS_TOKEN_TTL` | `PRIVASYNC_AUTH__ACCESS_TOKEN_TTL` | `15m` | Lifetime of an access token. |
| `REFRESH_TOKEN_TTL` | `PRIVASYNC_AUTH__REFRESH_TOKEN_TTL` | `720h` | Lifetime of a refresh token (30 days). It bounds how long a device stays signed in. |
| - | `PRIVASYNC_AUTH__REFRESH_ROTATION_GRACE` | `30s` | How long a just-rotated refresh token is still accepted. Covers parallel refreshes of one client. `0` disables the grace window. |
| `TWO_FA_SESSION_TTL` | `PRIVASYNC_AUTH__TWO_FA_SESSION_TTL` | `5m` | Time allowed to enter the second factor after the password. |
| - | `PRIVASYNC_AUTH__PASSKEY_CHALLENGE_TTL` | `2m` | Time allowed to complete a passkey ceremony. |
| `MAX_LOGIN_ATTEMPTS` | `PRIVASYNC_AUTH__MAX_LOGIN_ATTEMPTS` | `10` | Failed logins before the account is locked temporarily. |
| `LOGIN_LOCKOUT_WINDOW` | `PRIVASYNC_AUTH__LOGIN_LOCKOUT_WINDOW` | `15m` | Window in which failed logins are counted. |
| `MAX_TWO_FA_ATTEMPTS` | `PRIVASYNC_AUTH__MAX_TWO_FA_ATTEMPTS` | `5` | Failed TOTP or backup-code attempts per user before lockout. Counted separately from logins. |
| `TWO_FA_LOCKOUT_WINDOW` | `PRIVASYNC_AUTH__TWO_FA_LOCKOUT_WINDOW` | `15m` | Window for the second-factor counter. |

## Sync

| `.env` name | Variable | Default | Description |
| --- | --- | --- | --- |
| `DELTA_THRESHOLD_MB` | `PRIVASYNC_SYNC__DELTA_THRESHOLD_MB` | `1` | Files above this size are transferred as deltas (only changed blocks). |
| `BLOCK_SIZE_MB` | `PRIVASYNC_SYNC__BLOCK_SIZE_MB` | `1` | Block size used for delta calculation. |

The defaults are fine for almost every installation.

## Email (SMTP)

See [Email notifications](/priva-sync/admin/email/) for the full picture.

| `.env` name | Variable | Default | Description |
| --- | --- | --- | --- |
| `SMTP_ENABLED` | `PRIVASYNC_SMTP__ENABLED` | `false` | Turns mail delivery on. When `false`, no mail is sent. |
| `SMTP_HOST` | `PRIVASYNC_SMTP__HOST` | empty | SMTP server. Required when enabled. |
| `SMTP_PORT` | `PRIVASYNC_SMTP__PORT` | `587` | SMTP port. |
| `SMTP_USER` | `PRIVASYNC_SMTP__USERNAME` | empty | SMTP user name. |
| `SMTP_PASSWORD` | `PRIVASYNC_SMTP__PASSWORD` | empty | SMTP password. |
| `SMTP_FROM_NAME` | `PRIVASYNC_SMTP__FROM_NAME` | `PrivaSync` in the Compose file | Sender name. |
| `SMTP_FROM_EMAIL` | `PRIVASYNC_SMTP__FROM_EMAIL` | empty | Sender address. Required when enabled. |
| `SMTP_TLS_MODE` | `PRIVASYNC_SMTP__TLS_MODE` | `starttls` | `none`, `starttls` (typically port 587) or `tls` (implicit TLS, typically port 465). |

## Office documents (optional)

See [Office documents](/priva-sync/admin/office/). Both values empty means the feature is off. Setting only one of them stops the server at startup.

| `.env` name | Variable | Default | Description |
| --- | --- | --- | --- |
| `DOCUMENT_SERVER_URL` | `PRIVASYNC_DOCUMENT_SERVER__URL` | empty | Base URL of the document server, without a path. |
| `DOCUMENT_SERVER_JWT_SECRET` | `PRIVASYNC_DOCUMENT_SERVER__JWT_SECRET` | empty | Secret shared with the document server. At least 32 characters. Separate from `JWT_SECRET`. |

## Example `config.yaml`

```yaml
server:
  base_url: "https://cloud.example.com"
  cors_origins: ["https://cloud.example.com"]
  trusted_proxies: ["172.16.0.0/12"]

storage:
  max_upload_size_mb: 10240

auth:
  access_token_ttl: "15m"
  refresh_token_ttl: "720h"
```

Place it in `./config/config.yaml`. Keep secrets (`jwt_secret`, `database.url`, SMTP password) in `.env` rather than in this file.
