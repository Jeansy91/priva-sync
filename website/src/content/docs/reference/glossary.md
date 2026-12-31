---
title: Glossary
description: The key terms used in PrivaSync and in this handbook.
sidebar:
  order: 3
---

The project's own glossary ([docs/glossary.md](https://github.com/priva-sync/priva-sync/blob/main/docs/glossary.md), in German) is more detailed and developer oriented. These are the terms an administrator meets.

## Server

**Quota** (UI: "Kontingent" in German): a user's storage budget. Used bytes plus trash bytes count against it; the trash has no limit of its own (ADR-0004).

**Sync root** (UI: "sync folder"): a top-level folder registered by a user. Every file belongs to exactly one sync root.

**Share:** gives a second party access to a path inside a sync root. Two kinds: `public` (anonymous link by token) and `user` (for a specific recipient). Shares can allow writing and can expire.

**Shared mount:** the recipient's view of an incoming user share. It looks like a root folder of its own but is a reference to the giver's sync root and path. Public shares do not create shared mounts (ADR-0010, ADR-0012).

**Conflict:** competing writes to the same path. The loser is stored as `<orig>.conflict-<timestamp>.<ext>`, and a conflict record links the two (ADR-0003).

**Trash:** soft-delete area. Deleted files keep counting toward the quota until the trash is emptied, the purge job (30 days) removes them, or the sync root is deleted.

**Quota state:** `ok`, `warning80` or `critical95`. Entering a higher state sends exactly one e-mail (if SMTP is configured); stepping down is silent.

**Sync coordinator:** the service that orchestrates all mutating file operations as one transaction, checks the quota before staging and distinguishes version conflicts (409) from real conflicts (ADR-0022).

**Outbox:** a table of transactionally recorded side effects (storage rename, SSE, mail), processed by an in-process worker.

**Document server** (ADR-0027): an externally operated, OnlyOffice-API-compatible server for office preview and editing. An empty `document_server.url` means the feature is off.

**App password / device password** (ADR-0040): a per-device password for WebDAV. The account password does not work on the WebDAV port. It is shown once, can be revoked individually, and the server stores only its hash.

**Changes feed** (ADR-0036): the endpoint through which desktop clients fetch all changes since their cursor. The cursor is a monotonic change sequence, not a timestamp.

**Release** (ADR-0088): a GitHub release `vX.Y.Z` with the client assets. The client version always equals the server version; the server distributes no binaries itself.

**Target:** platform key in updater format: `windows-x86_64`, `darwin-aarch64`, `darwin-x86_64`, `linux-x86_64`, `linux-aarch64`.

## Desktop

**Placeholder:** a file shown in Explorer that is downloaded only when opened (Windows Cloud Files).

**Full walk** (ADR-0037): a complete traversal of a sync root against the local index to catch offline changes. Runs at start, on reconnect and periodically as a safety net; chunked, with checkpoint, resumable.

**Bulk-delete guard** (ADR-0064): pauses a sync root and asks for confirmation when a deletion looks suspiciously large (over 30 % of tracked rows or an absolute threshold).

**Move** (ADR-0063): the same file at a different path in the same sync root, detected by file identity rather than name.

**Revocation:** a share that is deleted, expired or whose root is deleted. Locally it behaves like removing the mount.
