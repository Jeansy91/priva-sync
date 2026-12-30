<p align="center">
  <img src="apps/web/public/logo.png" height="96" alt="PrivaSync">
</p>

<h1 align="center">PrivaSync</h1>

<h3 align="center">Your files. Your server. In sync.</h3>

<p align="center">
  PrivaSync is self-hosted file sync for individuals and small teams.<br>
  Your server keeps your files as plain files on disk, conflicts never lose work,<br>
  and on Windows files show up in Explorer and download only when you open them.
</p>

<p align="center">
  <a href="#install-the-server"><img src="docs/badges/server.svg" height="56" alt="Self-host the server: Docker image on GHCR"></a>
  <a href="https://github.com/priva-sync/priva-sync/releases/latest/download/privasync-windows-x86_64-setup.exe"><img src="docs/badges/windows.svg" height="56" alt="Download the Windows client"></a>
  <a href="https://github.com/priva-sync/priva-sync/releases/latest/download/privasync-darwin-aarch64.dmg"><img src="docs/badges/macos.svg" height="56" alt="Download the macOS client"></a>
  <a href="https://github.com/priva-sync/priva-sync/releases/latest/download/privasync-linux-x86_64.AppImage"><img src="docs/badges/linux.svg" height="56" alt="Download the Linux AppImage"></a>
</p>

<p align="center">
  <a href="https://priva-sync.github.io/priva-sync/">Website</a> ·
  <a href="https://priva-sync.github.io/priva-sync/admin/installation/">Handbook</a> ·
  <a href="#install-the-server">Installation</a> ·
  <a href="https://github.com/priva-sync/priva-sync/releases">Releases</a> ·
  <a href="https://github.com/priva-sync/priva-sync/issues">Report a bug</a>
</p>

<p align="center">
  <a href="https://github.com/priva-sync/priva-sync/releases/latest"><img src="https://img.shields.io/github/v/release/priva-sync/priva-sync?sort=semver&amp;style=flat&amp;label=release" alt="Latest release"></a>
  <a href="https://github.com/priva-sync/priva-sync/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/priva-sync/priva-sync/ci.yml?branch=main&amp;style=flat&amp;label=CI" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/priva-sync/priva-sync?style=flat" alt="License: AGPL-3.0"></a>
  <a href="https://ko-fi.com/jeansy91"><img src="https://img.shields.io/badge/support-Ko--fi-FF5E5B?style=flat&amp;logo=ko-fi&amp;logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/files-dark.png">
    <img src="docs/images/files-light.png" width="800" alt="The PrivaSync web UI with folder tree, file list and detail panel">
  </picture>
</p>

## Features

| | |
|---|---|
| **Sync** | |
| Plain files on disk | The server stores files as plain files you can browse on the host. PostgreSQL holds only the index and metadata and can be rebuilt from the data directory. |
| Safe conflicts | Nothing is overwritten. The losing version is kept as a copy and resolved in the web UI. Correctness comes before speed. |
| Files on demand | On Windows, files appear in Explorer as Cloud Files placeholders and download when opened. |
| Delta sync | BLAKE3 deltas and chunked, resumable uploads, driven by a sync engine written in Rust. |
| **Web and sharing** | |
| Web UI | Browse, upload, search, preview and manage files, in German and English. |
| Sharing | Public links (optional password and expiry) or shares with other users (read, or read and write). |
| Trash | Restore deleted files. Trash counts toward your quota. |
| Office documents | Preview and edit through an external OnlyOffice-compatible document server (optional). |
| WebDAV | For rclone, Windows Explorer and other clients, with per-device app passwords. |
| **Security** | |
| Strong sign-in | TOTP two-factor authentication (with backup codes) or passkeys (WebAuthn). |
| Non-root container | The server runs as the fixed user 10001. |
| **Administration** | |
| One Compose stack | Server (with web UI, REST API with live updates over SSE, and WebDAV) plus PostgreSQL, as a ready-made image on GHCR. |
| Admin area | Users and quotas, audit log, devices and background jobs. E-mail notifications use your own SMTP server and are opt-in. |
| Matching clients | Desktop clients update themselves with signed updates. The server offers the client version that matches its own. |

## Screenshots

<table><tr>
    <td width="50%"><img src="docs/images/conflict-resolve.png" alt="Resolving a sync conflict with a side-by-side comparison"><br><sub>Resolving a sync conflict</sub></td>
    <td width="50%"><img src="docs/images/files-grid-light.png" alt="Files in the grid view with thumbnails"><br><sub>Grid view with thumbnails</sub></td>
</tr><tr>
    <td width="50%"><img src="docs/images/shares.png" alt="Shares with users and public links"><br><sub>Shares and public links</sub></td>
    <td width="50%"><img src="docs/images/admin-users.png" alt="User management with quotas"><br><sub>User management with quotas</sub></td>
</tr></table>

<details>
<summary><b>More screenshots</b></summary>

<table><tr>
    <td width="33%"><img src="docs/images/trash.png" alt="Trash with storage usage"><br><sub>Trash</sub></td>
    <td width="33%"><img src="docs/images/admin-devices.png" alt="Registered desktop clients"><br><sub>Registered devices</sub></td>
    <td width="33%"><img src="docs/images/audit-log.png" alt="Audit log"><br><sub>Audit log</sub></td>
</tr></table>

</details>

## Requirements

| | |
|---|---|
| Server | Linux host with Docker Engine and the Compose plugin (image built for `linux/amd64`). PostgreSQL comes with the bundled compose file. |
| Windows | Windows 10 or 11, x64 (placeholder files need version 1709 or newer) |
| macOS | Apple Silicon or Intel |
| Linux | x64, as an AppImage |

## Install the server

The image `ghcr.io/priva-sync/privasync-server` is published to the GitHub Container Registry on every release.

1. Get [`docker-compose.yml`](docker-compose.yml) and [`.env.example`](.env.example) from this repository. In the `server` service, replace the `build:` block with the image (pin a version instead of `latest` if you like, see [Releases](https://github.com/priva-sync/priva-sync/releases)):

   ```yaml
   image: ghcr.io/priva-sync/privasync-server:latest
   ```

2. Copy `.env.example` to `.env` and set the two required variables:

   | Variable | Description |
   |---|---|
   | `DB_PASSWORD` | Password of the PostgreSQL database |
   | `JWT_SECRET` | Secret for signing tokens, at least 32 characters (`openssl rand -hex 32`) |

3. Prepare the data directories and start the stack:

   ```bash
   mkdir -p ./data ./config && chown -R 10001:10001 ./data ./config
   docker compose up -d
   ```

The web UI and REST API listen on `http://localhost:8080`, WebDAV on `8081`. Set `BASE_URL` and `CORS_ORIGINS` to your public URL (for example `https://sync.example.com`) and run behind a TLS-terminating reverse proxy.

> [!WARNING]
> **Run exactly one server instance.** `--scale server=2` is not supported: tokens live in process memory, the SSE hub is process-local and the outbox relies on a single worker. A second instance causes broken downloads, missing live updates and duplicate e-mails. See [ADR-0039](docs/adr/0039-single-server-instance.md).

> [!IMPORTANT]
> **Behind a reverse proxy, set `TRUSTED_PROXIES`.** Otherwise the server sees every user under the proxy address, and rate limit, login lockout and audit log lose their meaning.

Settings come from environment variables or a mounted `config/config.yaml` (template: [`apps/server/config.example.yaml`](apps/server/config.example.yaml)); environment variables win. Handbook: [installation](https://priva-sync.github.io/priva-sync/admin/installation/), [configuration](https://priva-sync.github.io/priva-sync/admin/configuration/), [reverse proxy](https://priva-sync.github.io/priva-sync/admin/reverse-proxy/), [backup and restore](https://priva-sync.github.io/priva-sync/admin/backup-and-restore/), [updating](https://priva-sync.github.io/priva-sync/admin/updating/).
The repository version is [docs/deployment.md](docs/deployment.md) (German).

## Install the desktop client

Download the client with the badges at the top of this page, start it, enter your server URL and sign in.

- Intel Mac: [`privasync-darwin-x86_64.dmg`](https://github.com/priva-sync/priva-sync/releases/latest/download/privasync-darwin-x86_64.dmg)
- Linux: make the AppImage executable, then run it
- All versions: [releases page](https://github.com/priva-sync/priva-sync/releases)
- Updates: the client updates itself. Your server points the updater at the GitHub release that matches its own version. This works only while the GitHub repository is public, because the downloads are anonymous.

<details>
<summary><b>First start, signing and updates</b></summary>

The builds are not signed with a paid code-signing certificate, so Windows SmartScreen may warn on first start: choose "More info", then "Run anyway". The macOS builds are not notarized either: open the app via right click, "Open". Updates are verified with an Ed25519 signature before they are installed. Background in [docs/releasing.md](docs/releasing.md).

</details>

## Documentation

- [Handbook website](https://priva-sync.github.io/priva-sync/): installation, operation and use, in English and German
- [Documentation index](docs/README.md), [architecture](docs/architecture.md), [specification](SPEC.md), [glossary](docs/glossary.md)
- [Architecture Decision Records](docs/adr/README.md): **design decisions and their reasoning are written down here, one record per decision**
- [Deployment](docs/deployment.md), [development](docs/development.md), [releasing](docs/releasing.md)

Technical documentation in the repository is written in German, code comments are in English.

## Development

Requirements: Go, Node.js with pnpm, the Rust toolchain (desktop client) and PostgreSQL.

```bash
pnpm install
cp .env.example .env     # set DB_HOST, DB_PASSWORD and JWT_SECRET
make dev-server          # Go server
make dev-web             # Vite dev server
pnpm --filter @privasync/desktop tauri dev
```

Tests: `make test-server`, `pnpm --filter @privasync/web test`, `pnpm --filter @privasync/desktop test`, `cd apps/desktop/src-tauri && cargo test`. `make help` lists all targets. The full guide, including coverage gates, is in [docs/development.md](docs/development.md).

PrivaSync is developed with the help of [Claude Code](https://claude.com/claude-code). Commits it worked on carry a `Co-Authored-By` line. The maintainer reviews and tests every change, and CI runs tests and security scans. PrivaSync itself has no AI features and sends no data to AI services.

## Contributing

Bug reports, ideas, pull requests and translations are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first.

## Security

Please report vulnerabilities privately, not in a public issue. See [SECURITY.md](SECURITY.md).

## Support

If PrivaSync is useful to you, you can support its development on Ko-fi.

<a href="https://ko-fi.com/jeansy91"><img src="docs/badges/kofi.svg" height="56" alt="Support on Ko-fi"></a>

## License

PrivaSync is free software under the [GNU Affero General Public License v3.0](LICENSE). If you run a modified version for other people, for example as a hosted service, you have to offer them your modified source code.
