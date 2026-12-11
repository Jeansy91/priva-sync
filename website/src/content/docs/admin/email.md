---
title: Email notifications
description: Connect PrivaSync to an SMTP server for invitations, password resets and notifications.
sidebar:
  order: 5
---

Mail delivery is **off by default**. PrivaSync works without it, with one important exception: new accounts are created by an administrator and receive an invitation link by email, so you need SMTP to onboard users.

:::caution[Without SMTP no invitation is sent]
When an admin creates a user, the account stays unusable until the user opens the invitation link and sets a password. The link is only delivered by email (it is valid for 72 hours). With `SMTP_ENABLED=false` the mail is silently dropped. Password-reset mails need SMTP as well.
:::

## Enable SMTP

Add these values to `.env` and restart the server:

```ini
SMTP_ENABLED=true
SMTP_HOST=smtp.example.com
SMTP_PORT=587
SMTP_USER=noreply@example.com
SMTP_PASSWORD=<password>
SMTP_FROM_NAME=PrivaSync
SMTP_FROM_EMAIL=noreply@example.com
SMTP_TLS_MODE=starttls
```

| `SMTP_TLS_MODE` | Typical port | Meaning |
| --- | --- | --- |
| `starttls` (default) | 587 | Connect unencrypted, upgrade with STARTTLS |
| `tls` | 465 | Implicit TLS (SMTPS) |
| `none` | 25 | No encryption, only for a trusted local relay |

With `SMTP_ENABLED=true` the server requires `SMTP_HOST` and `SMTP_FROM_EMAIL` and a valid TLS mode, and refuses to start otherwise. See the [configuration reference](/priva-sync/admin/configuration/).

Set `BASE_URL` to your public address first, because links in the emails are built from it.

## Which mails are sent

Mails are rendered in the recipient's preferred language (English or German) and delivered through a durable queue, so a temporary SMTP outage delays mails instead of losing them. Failures are written to the server log.

| Mail | Trigger | Depends on user setting |
| --- | --- | --- |
| Welcome / invitation | An admin creates the account | No |
| Password reset | A user requests a reset | No |
| Email address change request and confirmation | A user changes the address (sent to the new address, and a notice to the old one) | No |
| Two-factor authentication disabled | A user turns off TOTP | No |
| Repeated two-factor failures | Several failed second-factor attempts | No |
| Passkey registered | A user adds a passkey | No |
| Share received / share revoked | Someone shares a folder with the user or removes the share | Yes |
| Sync conflict | A conflict copy was created | Yes |
| Storage quota warning | The user's storage crosses 80 % or 95 % of the quota | Yes |

Users control the notification mails marked "Yes" with their email notification preference in their account settings. It is enabled by default for new accounts. The security-related mails are always sent when SMTP is enabled.

## Check that it works

1. Restart the server and watch the log: `docker compose logs -f server`.
2. Create a test user in the admin area. A successful delivery logs `mail: sent`, a failure logs `mail: send failed` with the reason.
3. If nothing is logged at all, confirm `SMTP_ENABLED=true` reached the container: `docker compose exec server env | grep SMTP`.
