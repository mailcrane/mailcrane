+++
title = "iCloud Mail"
description = "Add an iCloud Mail account with an app-specific password."
template = "page.html"
weight = 3
+++

iCloud Mail works in Mailcrane. It was first tested on a real phone on 29 November 2026, with a test build from that day.

## Before you start

iCloud Mail needs an **app-specific password**, not your normal Apple Account password. Make one in your Apple Account's sign-in and security settings, and keep it until you've typed it into Mailcrane. You can revoke it there at any time, which signs Mailcrane out of iCloud.

## Add the account

1. Add an account in Mailcrane, as in [Add an account](@/docs/add-account.md), with your iCloud address.
2. Use the app-specific password as the password.

Mailcrane finds iCloud's server settings by itself, so there's nothing else to type.

## What's been tested

On the real phone test, these worked:

- **Setup:** the settings were found automatically, and the app-specific password signed in.
- **Folders:** Sent, Drafts, Trash and Archive appeared, and moving a message to Archive worked.
- **Sending** a message.
- **New mail** arrived while the app was open, without pulling down to refresh.

Not tested on iCloud yet: notifications while the app is closed, replying and forwarding, attachments, deleting, drafts syncing with other apps, and search. The full list is on the [provider test page](https://github.com/mailcrane/mailcrane/blob/main/docs/providers.md). If you try one of them, a [provider report](https://github.com/mailcrane/mailcrane/issues/new?template=provider_report.yml) helps, even when everything works. Never include your address or password.
