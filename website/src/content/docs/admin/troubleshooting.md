---
title: Troubleshooting
description: Where to find logs and how to solve the most common problems.
sidebar:
  order: 11
---

## Health check

```bash
curl -fsS http://localhost:8080/healthz
```

The server answers `ok` with HTTP 200. The Compose file uses the same endpoint as the container health check. `docker compose ps` shows whether the server is `healthy`.

## Logs

**Server.** Logs go to standard output and are also written to daily files:

```bash
docker compose logs -f server          # live
ls ./data/.logs/                        # server-YYYY-MM-DD.log
```

**Desktop client.** The client writes a rotating log file, one file per day, kept for seven days. It contains file paths, folder names and server addresses, so review it before sharing it.

| OS | Folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\io.github.jeansy91.privasync\logs` |
| macOS | `~/Library/Logs/io.github.jeansy91.privasync` |
| Linux | `$XDG_DATA_HOME/io.github.jeansy91.privasync/logs`, usually `~/.local/share/io.github.jeansy91.privasync/logs` |

By default the file contains `info` level and above. To collect more detail for a bug report, start the client with the environment variable `PRIVASYNC_LOG=privasync=debug,warn`.

## Common problems

### The server does not start

Read `docker compose logs server`. Typical causes:

- `auth.jwt_secret is required`, `must be at least 32 characters` or `must not be a placeholder value`: set a real `JWT_SECRET`.
- `database.url is required` or the database connection fails: check `DB_PASSWORD` and that the `db` container is healthy. Note that changing `DB_PASSWORD` later does not change the password of an existing database volume.
- `server.trusted_proxies`: an entry is not a valid CIDR or IP address.
- `document_server.url and document_server.jwt_secret must both be set or both be empty`.
- `smtp.host is required when smtp.enabled=true`, or an invalid `smtp.tls_mode`.

### Permission denied on the data directory

The container runs as `10001:10001`:

```bash
chown -R 10001:10001 ./data ./config
docker compose restart server
```

### I lost the setup token

The token is printed on every start while no administrator exists: `docker compose logs server | grep -A4 "FIRST-RUN ADMIN SETUP"`. A restart generates a new one. After the administrator was created, `/setup` no longer works.

### Live updates only arrive after a reload

Your reverse proxy buffers the event stream at `/api/v1/events`. Disable response buffering (`proxy_buffering off` in nginx, `flush_interval -1` in Caddy). See [Reverse proxy and HTTPS](/priva-sync/admin/reverse-proxy/).

### Uploads fail with 413 or stall

- `413 Request Entity Too Large` from nginx: set `client_max_body_size 0;` (or a large value).
- Other proxies or CDNs in front (for example a CDN with a body size cap) can cap requests as well. Chunk requests can be up to 256 MiB.
- The server's own limit is `MAX_UPLOAD_SIZE_MB` (default 10240).
- Make sure the disk has free space and the user's quota is not exhausted.

### Everyone shows the same IP, or users lock each other out

`TRUSTED_PROXIES` is empty behind a proxy. The server logs `forwarding headers received but server.trusted_proxies is empty`. Set it to the proxy's network.

### Login works, but the browser shows CORS errors

`CORS_ORIGINS` must contain the exact origin you use in the browser, for example `https://cloud.example.com`, without a trailing path.

### Two-factor codes are rejected

TOTP codes depend on the clock. Make sure the **server** and the user's phone have the correct time (enable NTP on the host). After too many wrong codes the account is blocked for the lockout window (15 minutes by default), and an administrator can lift the login lock.

### Users never get their invitation mail

Check `SMTP_ENABLED=true`, the SMTP settings, and the server log for `mail: send failed`. See [Email notifications](/priva-sync/admin/email/).

### WebDAV returns 401

The account password is not accepted on WebDAV. Create a device password in *Settings, Security*. See [Security hardening](/priva-sync/admin/security/).

### Office documents show "not supported"

See [Office documents](/priva-sync/admin/office/), most often the URL contains a path or `BASE_URL` is not reachable from the document server.

### Desktop client does not offer an update

Updates are offered only when the server runs a published release image and the client is older than the server. The client also needs internet access to GitHub. A locally built image has no client manifest.

### Storage numbers are wrong

Run **Recalculate storage counters** on the **Jobs** page or **Recompute storage** for a single user. See [Users, quotas and monitoring](/priva-sync/admin/users-and-quotas/).

### Locked out as the only administrator

The repository contains a `mkadmin` tool (`apps/server/cmd/mkadmin`) that creates or resets an admin account directly in the database. It is not included in the server image, run it from a checkout with Go installed. The password is passed in the `MKADMIN_PASSWORD` environment variable or on standard input, never as a flag:

```bash
cd priva-sync/apps/server
DATABASE_URL='postgres://privasync:<DB_PASSWORD>@<db-host>:5432/privasync' \
MKADMIN_PASSWORD='<at least 12 characters>' \
  go run ./cmd/mkadmin -username admin -email admin@example.com
```

For an existing username it replaces the password and role and ends all of that account's sessions.

## Asking for help

Open an issue at <https://github.com/priva-sync/priva-sync/issues> with your server version, what you tried and the relevant log lines (remove secrets, addresses and file names you do not want to share). Do not report security problems publicly, see [Security hardening](/priva-sync/admin/security/).
