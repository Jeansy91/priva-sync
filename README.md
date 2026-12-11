<p align="center"><b>English</b> · <a href="README.de.md">Deutsch</a></p>

<p align="center">
  <br>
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
  <a href="#server-in-five-minutes"><img src="docs/badges/server.svg" height="56" alt="Self-host the server: Docker image on GHCR"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-windows-x86_64-setup.exe"><img src="docs/badges/windows.svg" height="56" alt="Download the Windows client"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-darwin-aarch64.dmg"><img src="docs/badges/macos.svg" height="56" alt="Download the macOS client"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-linux-x86_64.AppImage"><img src="docs/badges/linux.svg" height="56" alt="Download the Linux AppImage"></a>
</p>

<p align="center">
  <a href="https://jeansy91.github.io/priva-sync/">Website</a> ·
  <a href="https://jeansy91.github.io/priva-sync/admin/installation/">Handbook</a> ·
  <a href="#installation">Installation</a> ·
  <a href="https://github.com/Jeansy91/priva-sync/releases">Releases</a> ·
  <a href="https://github.com/Jeansy91/priva-sync/issues">Report a bug</a>
</p>

<p align="center">
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest"><img src="https://img.shields.io/github/v/release/Jeansy91/priva-sync?sort=semver&amp;style=flat&amp;label=release" alt="Latest release"></a>
  <a href="https://github.com/Jeansy91/priva-sync/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Jeansy91/priva-sync/ci.yml?branch=main&amp;style=flat&amp;label=CI" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Jeansy91/priva-sync?style=flat" alt="License: AGPL-3.0"></a>
  <a href="https://ko-fi.com/jeansy91"><img src="https://img.shields.io/badge/support-Ko--fi-FF5E5B?style=flat&amp;logo=ko-fi&amp;logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/files-dark.png">
    <img src="docs/images/files-light.png" width="800" alt="The PrivaSync web UI with folder tree, file list and detail panel">
  </picture>
</p>

> [!NOTE]
> PrivaSync is young and under active development. If something does not work,
> please [report it](https://github.com/Jeansy91/priva-sync/issues).

## What PrivaSync does differently

<p align="center">
  <img src="docs/images/conflict-resolve.png" width="49%" alt="Resolving a sync conflict with a side-by-side comparison">
  <img src="docs/images/files-grid-light.png" width="49%" alt="Files in the grid view with thumbnails">
</p>

**Plain files on disk.** The server stores your files as plain files, so you can browse them directly on the host. PostgreSQL only holds the index and metadata and can be rebuilt from the data directory.

**Conflicts never lose work.** Nothing is overwritten: the losing version is kept as a copy and can be resolved in the web UI. Correctness comes before speed.

**Files on demand.** On Windows, files appear in Explorer through Cloud Files placeholders and are downloaded only when you need them.

**Only send what changed.** Delta sync with BLAKE3 and chunked, resumable uploads for large files, driven by a custom sync engine written in Rust.

## For admins

<p align="center">
  <img src="docs/images/admin-users.png" width="32%" alt="User management with quotas">
  <img src="docs/images/admin-devices.png" width="32%" alt="Registered desktop clients">
  <img src="docs/images/audit-log.png" width="32%" alt="Audit log">
</p>

**One Docker Compose stack.** The server (with the web UI) and PostgreSQL, with a ready-made image on the GitHub Container Registry.

**Everything in view.** Users and quotas, audit log, devices and background jobs live in the admin area. E-mail notifications go through your own SMTP server and are opt-in.

**Clients that match the server.** Desktop clients update themselves with signed updates, and the server always offers the client version that matches its own.

## For everyone using it

<p align="center">
  <img src="docs/images/shares.png" width="49%" alt="Shares with users and public links">
  <img src="docs/images/trash.png" width="49%" alt="Trash with storage usage">
</p>

- **Web UI** for browsing, uploading, searching, previewing and managing files, in German and English
- **Sharing** with public links (optional password and expiry) or with other users (read, or read and write)
- **Trash** with restore, counted toward your quota
- **Office documents** can be previewed and edited through an external OnlyOffice-compatible document server (optional)
- **WebDAV** for rclone, Windows Explorer and other clients, using per-device app passwords
- **Strong sign-in** with TOTP two-factor authentication (with backup codes) or passkeys (WebAuthn)

## The small print

- The server runs as a fixed non-root user (10001) inside the container
- One server serves the web UI, the REST API (with live updates over SSE) and WebDAV
- The desktop sync engine is written in Rust
- Technical documentation in the repository is written in German, code comments are in English

## Requirements

| | |
|---|---|
| Server | Linux host with Docker Engine and the Compose plugin (the image is built for `linux/amd64`). PostgreSQL comes with the bundled compose file. |
| Windows | Windows 10 or 11, x64 (placeholder files need Windows 10 version 1709 or newer) |
| macOS | Apple Silicon or Intel |
| Linux | x64, as an AppImage |

## Installation

### Server in five minutes

A ready-made server image, including the web UI, is published to the GitHub Container Registry on every release: `ghcr.io/jeansy91/privasync-server`.

1. Get [`docker-compose.yml`](docker-compose.yml) and [`.env.example`](.env.example) from this repository and replace the `build:` block of the `server` service with the published image:

   ```yaml
   image: ghcr.io/jeansy91/privasync-server:latest
   ```

   Instead of `latest` you can pin a version. All versions are listed under [Releases](https://github.com/Jeansy91/priva-sync/releases).

2. Create a `.env` file from `.env.example` and set the two required variables:

   | Variable | Description |
   |---|---|
   | `DB_PASSWORD` | Password of the PostgreSQL database |
   | `JWT_SECRET` | Secret for signing tokens, at least 32 characters (`openssl rand -hex 32`) |

3. Prepare the data directories and start the stack. The container runs as the fixed non-root user 10001:

   ```bash
   mkdir -p ./data ./config && chown -R 10001:10001 ./data ./config
   docker compose up -d
   ```

The web UI and the REST API run on `http://localhost:8080`, WebDAV on port `8081`. Set `BASE_URL` and `CORS_ORIGINS` to the public URL of your instance, for example `https://sync.example.com`, and run PrivaSync behind a TLS-terminating reverse proxy.

> [!WARNING]
> **Run exactly one server instance.** `--scale server=2` is not supported: tokens live in process memory, the SSE hub is process-local and the outbox relies on a single worker. A second instance causes broken downloads, missing live updates and duplicate e-mails. See [ADR-0039](docs/adr/0039-single-server-instance.md).

> [!IMPORTANT]
> **Behind a reverse proxy, set `TRUSTED_PROXIES`.** Otherwise the server sees every user under the proxy address and rate limit, login lockout and audit log lose their meaning.

Settings come from environment variables or a mounted `config/config.yaml` (template: [`apps/server/config.example.yaml`](apps/server/config.example.yaml)). Environment variables win over the config file.
More on configuration, reverse proxy, backup and updating is in the handbook:
[Installation](https://jeansy91.github.io/priva-sync/admin/installation/),
[configuration](https://jeansy91.github.io/priva-sync/admin/configuration/),
[reverse proxy](https://jeansy91.github.io/priva-sync/admin/reverse-proxy/),
[backup and restore](https://jeansy91.github.io/priva-sync/admin/backup-and-restore/),
[updating](https://jeansy91.github.io/priva-sync/admin/updating/).
The repository version is [docs/deployment.md](docs/deployment.md) (German).

### Desktop client

<p>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-windows-x86_64-setup.exe"><img src="docs/badges/windows.svg" height="56" alt="Download the Windows client"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-darwin-aarch64.dmg"><img src="docs/badges/macos.svg" height="56" alt="Download the macOS client"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-linux-x86_64.AppImage"><img src="docs/badges/linux.svg" height="56" alt="Download the Linux AppImage"></a>
</p>

Start the client, enter the URL of your server and sign in. On Intel Macs use [`privasync-darwin-x86_64.dmg`](https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-darwin-x86_64.dmg). On Linux, make the AppImage executable and run it. All versions are on the [releases page](https://github.com/Jeansy91/priva-sync/releases). The client then updates itself: your server offers the client version that matches its own and points the updater at the GitHub release. This only works while the GitHub repository is public, because the downloads are anonymous.

<details>
<summary><b>First start, signing and updates</b></summary>

The builds are not signed with a paid code-signing certificate, so Windows SmartScreen may warn on first start: choose "More info", then "Run anyway". The macOS builds are not notarized either: open the app via right click, "Open". Updates are verified with an Ed25519 signature before they are installed. Background in [docs/releasing.md](docs/releasing.md).

</details>

## Building from source

Requirements: Go, Node.js with pnpm, the Rust toolchain (for the desktop client) and PostgreSQL.

```bash
pnpm install
cp .env.example .env     # set DB_HOST, DB_PASSWORD and JWT_SECRET
make dev-server          # Go server
make dev-web             # Vite dev server
pnpm --filter @privasync/desktop tauri dev
```

Run the tests with `make test-server`, `pnpm --filter @privasync/web test`, `pnpm --filter @privasync/desktop test` and `cd apps/desktop/src-tauri && cargo test`. `make help` lists all targets. The full guide, including coverage gates, is in [docs/development.md](docs/development.md).

## Documentation

- [Handbook and website](https://jeansy91.github.io/priva-sync/): installation, operation and use, in English and German
- [Documentation index](docs/README.md), [architecture overview](docs/architecture.md) and [specification](SPEC.md)
- [Architecture Decision Records](docs/adr/README.md): **design decisions and their reasoning are written down here, one record per decision**
- [Deployment](docs/deployment.md), [development](docs/development.md) and [releasing](docs/releasing.md), [glossary](docs/glossary.md)

The technical documentation in the repository is written in German. Code comments are in English.

## How PrivaSync is built

PrivaSync is a hobby project, and I want to be open about what that means. Almost all code, tests and documentation are written with [Claude Code](https://claude.com/claude-code), Anthropic's coding assistant, working together with me. Every commit it worked on says so with a `Co-Authored-By` line.

I decide what PrivaSync does and how it feels. I review the changes and test them. On top of that, every change goes through tests and security scans in CI, and releases are built only by GitHub from the public source code.

PrivaSync itself has no AI features and sends nothing to AI services. AI makes mistakes, and so do I. If something looks wrong, please [tell me](https://github.com/Jeansy91/priva-sync/issues).

## Contributing

Bug reports, ideas, pull requests and translations are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first.

## Security

Please report vulnerabilities privately, not in a public issue. See [SECURITY.md](SECURITY.md).

## Support

A [star on GitHub](https://github.com/Jeansy91/priva-sync) takes one click and helps others find PrivaSync. If you like it, you can support its development on Ko-fi.

<a href="https://ko-fi.com/jeansy91"><img src="docs/badges/kofi.svg" height="56" alt="Buy me a coffee on Ko-fi"></a>

## License

PrivaSync is free software under the [GNU Affero General Public License v3.0](LICENSE). If you run a modified version for other people, for example as a hosted service, you have to offer them your modified source code.
