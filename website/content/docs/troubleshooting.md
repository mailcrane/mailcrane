+++
title = "Troubleshooting"
description = "Fixes for common problems, and how to report one safely."
template = "page.html"
weight = 4
+++

## Adding an account fails

Mailcrane says which server failed (incoming or outgoing) and why. Check the password first: some providers need an app password (see the [provider guides](@/docs/providers/_index.md)). If automatic setup found the wrong settings, set up manually with the details your provider publishes; see [Add an account](@/docs/add-account.md).

## Mailcrane says to sign in again

A banner above your messages says the mail server stopped accepting your sign-in, so mail isn't syncing.

- **A Google account:** tap **Sign in again** and choose the same Google account in your browser.
- **A password account** ("The mail server stopped accepting the password for…"): you changed your password, or revoked an app password. Tap **Update password**, type the new password and tap **Save**. Mailcrane checks it with your mail server first, and keeps the old one if the server refuses it.
- **Only sending stopped** ("Mailcrane can't send from… New mail still arrives."): sign in again or update the password the same way.

Your account, its settings and the mail on your phone stay as they are. You can also change the password any time in [Settings](@/docs/settings.md): your account, then **Update password**.

## Setup says the provider won't take this password

The full message is "This provider won't take this password from Mailcrane." Create an app password in your account's security settings and enter it instead, or sign in to your account once in a web browser, then try again.

## New mail arrives late

Without always-on sync, Mailcrane checks about every 15 minutes. Turn on **Settings → Notifications → Always-on sync** for mail within a minute. If notifications are still late, Android may be saving battery: Settings explains how to turn off battery optimisation for Mailcrane.

## Pictures are missing from a message

Remote images are hidden until you tap **Load remote images**, because loading them tells the sender you opened the message. Images from known tracking services stay blocked even then.

If you trust a sender, tap **Always for** their address, or **Always for** their domain, next to **Load remote images**. Their messages then load images without asking. Mailcrane offers this only when your provider's checks confirm that the message really comes from that address or domain; if a later message fails those checks, it asks again. There's no setting that loads images from everyone. To stop trusting a sender, remove them under **Settings → your account → Trusted image senders**.

## Reporting a problem

For a project or website issue, search [open GitHub issues](https://github.com/mailcrane/mailcrane/issues) or start a [Discussion](https://github.com/mailcrane/mailcrane/discussions). Include the app version and platform when relevant, but never include passwords, account details, message contents, or private screenshots.

For security problems, follow the private reporting instructions in [SECURITY.md](https://github.com/mailcrane/mailcrane/blob/main/SECURITY.md), not a public issue.
