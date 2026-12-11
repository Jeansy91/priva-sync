---
title: Users, quotas and monitoring
description: "The administration area of the web interface: users, storage quotas, devices, statistics, audit log and background jobs."
sidebar:
  order: 7
---

Administrators see an **Administration** section in the web interface with the pages below. Everything here is also restricted server-side to accounts with the admin role.

## Users

There is no public sign-up. Accounts are created by an administrator.

### Add a user

1. Open **User management** and choose **Add user**.
2. Enter a username (3 to 64 characters: letters, digits, `.`, `_`, `-`), an email address and a role (user or admin).
3. The user receives an email with a link to choose their own password. The link is valid for 72 hours. This needs [SMTP](/priva-sync/admin/email/).

Passwords must be at least 12 characters long.

### Manage a user

The actions menu of each user offers:

| Action | Effect |
| --- | --- |
| **Set quota** | Maximum storage in GB. `0` means unlimited. |
| **Recompute storage** | Recalculates the user's used storage from the files. |
| **Lift login lock** | Clears a temporary lock after too many failed logins. |
| **Lock / Unlock** | Deactivates or reactivates the account. A locked account cannot sign in. |
| **Make admin / Revoke admin** | Changes the role. |

The table also shows each user's storage usage, trash size, whether two-factor authentication is on and whether the account is active or locked.

## Storage quotas

- Files in the trash **count toward the quota** until they are purged.
- When a user's usage crosses 80 % (warning) and 95 % (critical), the user can get a notification mail if SMTP is on and they have notifications enabled.
- If counters look wrong after a restore or manual file changes, use **Recompute storage** for the user or run the job "Recalculate storage counters" (see below).

## Statistics

The **Statistics** page is a live overview: server version, uptime, database size, pending outbox entries, user counts (total, active, admins, with 2FA, locked), sync folders, files (live, in trash, open conflicts), shares (total, active, password-protected), storage used and quota sum, free and total disk space, quota health at 80 % and 95 %, and logins and failed logins of the last 24 hours.

Keep an eye on free disk space here.

## Devices

The **Devices** page lists every signed-in client with user, device name, platform, OS version, client version, IP address and last access. Removing an entry only removes it from this overview. The device's session stays valid and the entry reappears when the device syncs again. To cut a device off, lock the user.

## Audit log

The **Audit log** shows security-relevant events, newest first, filterable by event, user and date range. Events include:

- Logins (success, failure, lockout), logout, token refresh
- Password change and reset, username and email change
- Two-factor enabled or disabled
- Files deleted, Office documents saved
- Shares created and removed
- Admin actions: user created, updated, deleted, quota set, storage recomputed, user unlocked

The IP address recorded for each event is only meaningful when `TRUSTED_PROXIES` is set correctly, see [Reverse proxy and HTTPS](/priva-sync/admin/reverse-proxy/).

## Background jobs

The **Jobs** page shows the maintenance jobs with last run, status and processed items. Each can be started manually with **Run now**; only one run per job at a time.

| Job | Schedule | What it does |
| --- | --- | --- |
| Empty trash (>30 days) | Daily, 00:00 UTC | Permanently removes trash entries older than 30 days |
| Purge old login attempts | Daily, 00:00 UTC | Cleans the login attempt history |
| Remove orphan sidecars | Weekly, 00:00 UTC | Deletes metadata files of sync folders and shares whose database row is gone (user metadata is deliberately kept for recovery) |
| Remove orphan thumbnails | Weekly, 00:00 UTC | Deletes cached thumbnails that no longer belong to any file |
| Restore missing directory entries | Weekly, 00:00 UTC | Repairs missing folder rows in the index |
| Recalculate storage counters | Weekly, 00:00 UTC | Recomputes used storage per user |
| Delete orphan user data folders | Manual only | Deletes data folders of users that no longer exist in the database or in the metadata |

:::caution
"Delete orphan user data folders" deletes data. Make sure you have a backup and understand why folders are orphaned, for example after a failed restore, before you run it.
:::
