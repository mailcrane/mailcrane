+++
title = "Alpha"
description = "Test Mailcrane before it's finished: what the alpha is, how to join, what doesn't work yet, and how to report a bug."
template = "alpha.html"
weight = 2
+++

## What the alpha is

Mailcrane isn't finished. The alpha is a pre-release build for a small group of testers, so expect rough edges:

- Things will break, sometimes badly. Keep using your usual email app alongside it.
- An update may need to sync your mail again from the server. Nothing is lost on the server: Mailcrane only keeps a copy on your phone.
- Features come and go between builds, and some screens are plain or unfinished.

It's for people who can live with a rough app and will tell us what goes wrong. Every bug you report helps, and you don't need to be technical to report one.

## Install and update

1. Download the test build above on your Android phone.
2. Open it. If Android asks, allow your browser or file manager to install apps.
3. Open Mailcrane and add your account.

To **update**, download the newer test build and install it the same way. It replaces the old one and keeps your accounts. Test builds are signed with a development key, so they update earlier test builds, but not a version from an app store.

## Gmail

Gmail accounts use **Sign in with Google**. Your password goes to Google in your browser, and Mailcrane never sees it. During the alpha it works a little differently from a finished app:

- **You must be added as a test user first.** Google lets an app that isn't verified yet sign in only the accounts its developer has listed. Email the Gmail address you'll test with to [alpha@mailcrane.app](mailto:alpha@mailcrane.app), and wait for a reply. Never post it in a public issue.
- **Google shows a warning the first time:** "Google hasn't verified this app". That's expected: Google's review of Mailcrane isn't finished yet. Tap **Advanced**, then **Go to Mailcrane (unsafe)**, and allow the access it asks for.
- **What Mailcrane can access:** your Gmail mailbox (Google's "read, compose, send and permanently delete" mail permission, the one every IMAP email app needs). Mailcrane uses it to sync, send and move your mail, and talks only to Gmail's own servers. Nothing else in your Google account is touched.
- **The sign-in lasts 7 days.** While the app is unverified, Google ends its sign-ins after a week, and Gmail stops syncing. Mailcrane then shows a banner above your messages: "The sign-in for *your address* has expired, so mail isn't syncing." Tap **Sign in again** and choose the same Google account in your browser. Your account, its settings and the mail on your phone stay as they are. The account list also shows "Sign in again" under the address. If only sending stopped working, the banner says "Mailcrane can't send from *your address* until you sign in again. New mail still arrives.", and **Sign in again** fixes that too. In a test build older than 29 November 2026, which has no button yet, remove the account (Settings → your account → Remove account) and add it again instead: that deletes only the copy on your phone, and your mail stays in Gmail.

## Other email providers

Accounts that use IMAP and SMTP with a password work normally: your own mail server, Fastmail, iCloud, Yahoo and many more. Mailcrane looks up your provider's settings from your address, or you can enter them yourself. See the [provider guides](@/docs/providers/_index.md). **iCloud Mail** has been tested on a real phone: see its [guide](@/docs/providers/icloud.md).

Many providers want an **app password** rather than your normal one when two-step sign-in is on: iCloud, Yahoo and Fastmail do. Make one in your provider's account settings and use it in Mailcrane. If setup says "This provider won't take this password from Mailcrane", that's what it needs: create an app password, or sign in to your account once in a web browser, then try again.

**If your password stops working** (you changed it, or revoked an app password), Mailcrane shows a banner above your messages: "The mail server stopped accepting the password for *your address*, so mail isn't syncing." Tap **Update password**, type the new password and tap **Save**. Mailcrane checks it with your mail server first ("Checking the new password with your mail server…"). If the server accepts it, the banner goes and your mail syncs again. If it refuses it, you'll see why, and the old password stays. If only sending stopped working, the banner says "Mailcrane can't send from *your address* until you update its password. New mail still arrives."

You can change the password Mailcrane uses at any time: **Settings → your account → Update password**. This needs a test build from 29 November 2026 or later.

## Known limits

- Signing in with a Microsoft account (Outlook.com, Hotmail, Microsoft 365) isn't built yet.
- Mailcrane isn't on F-Droid or Google Play yet: the alpha is the test build only.
- Right after you open Settings, a row can show its default value for a moment before your setting appears. It's only the display: a tap always changes your saved setting ([#921](https://github.com/mailcrane/mailcrane/issues/921)).
- The rest of the current list is on GitHub: [open issues labelled alpha-known](https://github.com/mailcrane/mailcrane/issues?q=is%3Aissue+is%3Aopen+label%3Aalpha-known).

## Report a bug

1. Open a [bug report](https://github.com/mailcrane/mailcrane/issues/new?template=bug_report.yml) on GitHub (you'll need a free GitHub account).
2. Say what happened, what you expected, and the steps that lead to it.
3. Add your phone's model and Android version, your email provider (its name only, such as "Gmail" or "Fastmail"), and the Mailcrane version from **Settings → About Mailcrane**.
4. A screenshot helps, as long as it shows no real mail.

**Never paste a password, a real email address or the content of a real message** into a bug report, a screenshot or a log: issues on GitHub are public. If the bug only shows with one particular message, describe it (for example "an HTML newsletter with a big table") instead of attaching it.

For a security problem, don't open a public issue: use GitHub's private reporting, as [SECURITY.md](https://github.com/mailcrane/mailcrane/blob/main/SECURITY.md) explains.

## Your privacy as a tester

The alpha collects nothing about you. Mailcrane connects to your email provider's servers and nothing else, apart from the few cases the [privacy policy](@/privacy.md) lists, such as Google's sign-in page for Gmail. It has no analytics, no ads and no crash reporting that phones home. Your mail and passwords stay on your phone and on your provider's servers.
