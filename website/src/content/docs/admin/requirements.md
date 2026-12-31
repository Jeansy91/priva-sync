---
title: Requirements
description: What you need before installing PrivaSync on your own server.
sidebar:
  order: 1
---

PrivaSync is a single Go server plus a PostgreSQL database. It runs well on a small VPS, a home server or a NAS that can run Docker.

## Server

| Component | Requirement |
| --- | --- |
| Operating system | Any Linux host that runs Docker. The published image is built for `linux/amd64`. |
| Container runtime | Docker Engine with the Compose plugin (`docker compose`). |
| Database | PostgreSQL. The reference `docker-compose.yml` uses `postgres:16-alpine`. |
| Disk | Enough space for your files **plus** the trash (deleted files count toward the owner's quota), thumbnails and temporary upload chunks. Plan for the data directory to be the largest consumer. |
| Memory / CPU | No fixed minimum is published. The server streams files instead of buffering them, so a small instance is enough for a handful of users. |

:::note
PrivaSync must run as **exactly one server instance**. Download tokens, the live-update hub and the mail outbox worker live inside the process, so you cannot scale the `server` service to more than one replica. See [Security](/priva-sync/admin/security/) and ADR-0039 in the repository.
:::

## Network

| Port | Purpose |
| --- | --- |
| `8080` | REST API, live updates (SSE) and the web interface |
| `8081` | WebDAV (optional, for rclone, file managers and similar clients) |

Both ports speak plain HTTP. Put a reverse proxy with TLS in front of them, see [Reverse proxy and HTTPS](/priva-sync/admin/reverse-proxy/).

## Domain and HTTPS

- Use a dedicated host name such as `cloud.example.com` that points to your server.
- Always serve PrivaSync over HTTPS. Login cookies are marked `Secure` when `BASE_URL` starts with `https://`, and passkeys (WebAuthn) are bound to the host name taken from `BASE_URL`.
- Choose your final host name before users register passkeys. Changing it later invalidates them.

## Optional components

- **SMTP server** for invitation, password-reset and notification mail, see [Email notifications](/priva-sync/admin/email/). Without SMTP, new users cannot receive their invitation link.
- **OnlyOffice-compatible document server** for viewing and editing Office documents in the browser, see [Office documents](/priva-sync/admin/office/).

## Clients

Desktop clients (Windows, macOS, Linux) are published as assets of the [GitHub releases](https://github.com/priva-sync/priva-sync/releases). Automatic client updates need each client to reach GitHub. The server itself does not need access to GitHub.

Next step: [Installation](/priva-sync/admin/installation/).
