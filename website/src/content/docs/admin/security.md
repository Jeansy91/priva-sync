---
title: Security hardening
description: Recommended settings and the security features of PrivaSync that administrators should know.
sidebar:
  order: 10
---

## Checklist

- [ ] Serve PrivaSync **only over HTTPS** ([Reverse proxy and HTTPS](/priva-sync/admin/reverse-proxy/)).
- [ ] Set a random `JWT_SECRET` (at least 32 characters) and a strong `DB_PASSWORD`. Never commit `.env`.
- [ ] Set `BASE_URL` and `CORS_ORIGINS` to your public URL.
- [ ] Set `TRUSTED_PROXIES` to your proxy's network, and leave it empty if there is no proxy.
- [ ] Do not publish the PostgreSQL port.
- [ ] Run **exactly one** server instance.
- [ ] Encrypt and protect backups, they contain password hashes and link tokens.
- [ ] Ask users to enable two-factor authentication or passkeys.
- [ ] Keep the server up to date ([Updating](/priva-sync/admin/updating/)).

## Container runs as non-root

The server container runs as the fixed user and group `10001:10001`, not as root. You hand ownership of `./data` and `./config` to this ID before the first start (`chown -R 10001:10001 ./data ./config`). The image does not change ownership at runtime. The config directory is mounted read-only.

## Accounts and sessions

- No public registration. Administrators invite users; invitation links expire after 72 hours.
- Passwords need at least 12 characters and are stored as Argon2id hashes.
- **Login lockout:** after `MAX_LOGIN_ATTEMPTS` failures (default 10) within `LOGIN_LOCKOUT_WINDOW` (15 minutes) the account is locked temporarily. Administrators can lift the lock in the user list.
- **Second factor:** users can enable TOTP (authenticator app, with backup codes) and register **passkeys** (WebAuthn) in their security settings. Failed second-factor attempts have their own counter (`MAX_TWO_FA_ATTEMPTS`, default 5). Users receive mail notifications when two-factor is disabled, a passkey is added or repeated second-factor failures occur, if [SMTP](/priva-sync/admin/email/) is enabled.
- There is currently no server setting that forces every user to enable two-factor authentication. Check the **2FA** column in the user list and ask users directly.
- Access tokens are short-lived (15 minutes by default). Refresh tokens rotate on every use. Shorten `REFRESH_TOKEN_TTL` if you want devices to sign in again more often.
- Passkeys are bound to the host name in `BASE_URL`. Do not change the host name after users registered passkeys.

## Rate limits

Built-in per-IP limits protect sensitive endpoints:

| Endpoint group | Limit |
| --- | --- |
| Login and passkey login | 5 requests per minute (burst 5) |
| Public share password unlock | 5 requests per minute (burst 5), separate bucket |
| Client update feed and token download endpoints | 1 request per second (burst 30) |
| Anonymous public share pages | 2 requests per second (burst 60) |
| WebDAV | 20 requests per second (burst 100) |

These limits are only effective when the server sees the real client address, which is why `TRUSTED_PROXIES` matters.

## WebDAV uses app passwords

The account password does **not** work on the WebDAV port. Basic authentication cannot ask for a second factor, so accepting the account password would let anyone with the password bypass TOTP. Instead, each user creates a **device password** under *Settings, Security, Device passwords*:

- one password per device or program, shown exactly once;
- individually revocable without touching the account;
- the server stores only a hash, and records when each one was last used.

If you have rclone or mounted drives configured with an account password, they must be switched to a device password. The desktop client uses its own token and is not affected.

## Public links

Public share links can be protected with a password. The audit log records shares created and removed. The **Statistics** page shows how many shares are active and how many are password-protected.

## Request size limits

JSON API requests are capped at 1 MiB (64 KiB for login and other credential endpoints). File upload size is bounded by `MAX_UPLOAD_SIZE_MB`.

## Updates are signed

Desktop client updates carry an Ed25519 signature that the client verifies before installing. A compromised download host cannot push unsigned code to clients.

## Reporting vulnerabilities

Please do not open public issues for security problems. Use the private reporting form on GitHub: [Report a vulnerability](https://github.com/priva-sync/priva-sync/security/advisories/new). More details are in [SECURITY.md](https://github.com/priva-sync/priva-sync/blob/main/SECURITY.md).
