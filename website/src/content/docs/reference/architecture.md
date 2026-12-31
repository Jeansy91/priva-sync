---
title: Architecture
description: Components, data flow and consistency model of PrivaSync in short form.
sidebar:
  order: 1
---

PrivaSync is a self-hosted file sync with a central server, a desktop client, a web client and its own sync engine. Correctness under concurrent writes is a hard requirement; speed comes after. The full specification is [SPEC.md](https://github.com/priva-sync/priva-sync/blob/main/SPEC.md); this page is the short version. The project's technical documentation is written in German.

## Components

| Part | Technology | Directory |
| --- | --- | --- |
| Server | Go (standard library, chi), PostgreSQL | `apps/server` |
| Desktop client | Tauri v2 (Rust shell) + TypeScript, own sync engine in Rust | `apps/desktop` |
| Web client | React 19 + Vite | `apps/web` |
| Shared API client | TypeScript, used by web and desktop | `packages/api-client` |
| Shared UI building blocks | React components, design tokens | `packages/ui` |
| Translations | `@privasync/i18n` | `packages/i18n` |

The repository is a monorepo: a pnpm workspace for JS/TS, one Go module for the server, a Cargo workspace for the desktop client.

## Data flow

- Desktop and web talk to the server over REST (`/api/v1/...`) and SSE (`/sse/events`), using the same API client.
- WebDAV (separate port, app passwords, ADR-0040) is an additional access path for rclone, Explorer and Finder. It goes through the sync coordinator like everything else (ADR-0018).
- The server is the single source of truth for file state, quota, trash, shares and conflicts. Clients mirror that state locally.
- The server stores files as plain files on disk; PostgreSQL holds index and metadata. Sidecar JSON files make recovery possible (ADR-0001).

## Server core

- **Sync coordinator:** orchestrates all mutating operations (upload, move, delete, restore, empty trash) as a unit of work (ADR-0022). It checks the quota before staging and distinguishes version conflicts (`If-Match`, HTTP 409) from real conflicts.
- **Outbox:** side effects (storage rename, SSE, mail) are recorded transactionally and processed by an in-process worker, with a fallback poll for crash recovery.
- **Domain event bus:** publish/subscribe for domain events; critical subscribers run inside the transaction, reactive ones after the commit.
- **Changes feed:** clients fetch changes through a monotonic sequence cursor, not timestamps (ADR-0036). Folder moves travel as a single prefix event (ADR-0065).
- **One instance:** the server is deliberately not horizontally scalable (ADR-0039).

## Desktop sync engine

- Decision logic is pure and separate from execution (ADR-0024).
- Change detection is event based through the file system watcher; a chunked, resumable full walk catches offline changes and lost events (ADR-0037, ADR-0056, ADR-0058).
- Moves are recognised by file identity, not by name (ADR-0063).
- Windows placeholders use the Cloud Files API (ADR-0005); on-demand hydration runs with hash provenance and a version pin (ADR-0048).
- Auth refresh and server access go through a central `AuthedApi` (ADR-0025, ADR-0071).

## Web client

- The URL is the source of truth for navigation: current folder and search query live in the route.
- One unified listing component renders table and grid, including shared mounts (ADR-0012).
- Visible texts go through `@privasync/i18n`.

## Security and operations

- Short-lived access tokens with a rotating refresh token (ADR-0042, ADR-0046), optional TOTP and passkeys (ADR-0026). SSE uses its own cookie (ADR-0038).
- The security audit is a release gate in CI (ADR-0007, ADR-0030, ADR-0031).
- Client updates: the server only offers the client version of its own version. The update feed (`/updates/{target}/{version}`) points directly at the GitHub release assets; asset names and signatures sit in a manifest that CI embeds before the image build (ADR-0088). The repository must be public for this. The web download page (`/download`) lists installers for all platforms via the public endpoint `GET /api/v1/client/downloads`.
- The server container runs as a non-root user (ADR-0034).

The reasoning behind each decision is in its ADR, see [Architecture decisions](../decisions/).
