+++
title = "Settings and help"
description = "Where to find settings, how to read the version, and how to get help or report a bug."
template = "page.html"
weight = 9
+++

## Settings

Open **Settings** from the menu. At the top is a search box: type a word such as "dark", "battery" or "signature" and tap the result. Below it are your accounts and the groups of settings:

- **General:** conversations, when a message counts as read, what opens after you delete or move one, which inbox the app opens on, how long Undo send waits, and what each swipe does.
- **Notifications:** new-mail alerts and always-on sync.
- **Appearance:** light, dark or follow the system, colours from your wallpaper on Android 12 and later, and how dense the list is.
- **Privacy and security:** link cleaning and confirmation, hiding message content, and the app lock.
- **Advanced:** push wake-ups, and downloading recent mail in the background, so it opens at once, even offline. In the nightly test build, this is also where the OpenPGP and S/MIME screens are.

[Settings](@/docs/settings.md) explains each one, and what's on an account's own page: its signature, rules, server settings, password and colour.

<figure class="guide-shot"><img src="../../../screens/qa/settings-top-light.webp" alt="The top level of Settings: two accounts and Add account, then General, Notifications, Appearance, Privacy and security, Advanced and About Mailcrane." width="540" height="1200" loading="lazy" decoding="async"></figure>

<figure class="guide-shot"><img src="../../../screens/qa/general-settings-light.webp" alt="The General settings screen with groups for Conversations, Reading, Writing and Swipe actions." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Add, change or remove an account

Add one under **Settings** → **Add account**. To change a password, tap the account and then **Update password**. To remove an account, tap it and then **Remove account**: its mail, drafts and password are deleted from your phone, and nothing is deleted on your mail server.

## Get help or report a bug

- **Read first:** [Troubleshooting](@/docs/troubleshooting.md) covers the common problems, and the [FAQ](@/docs/faq.md) the common questions. The [alpha page](@/alpha.md) lists what is known not to work yet.
- **Ask a question:** use [GitHub Discussions](https://github.com/mailcrane/mailcrane/discussions).
- **Report a bug:** open an [alpha bug report](https://github.com/mailcrane/mailcrane/issues/new?template=alpha-bug.yml). It needs a free GitHub account. Add the version from **Settings** → **About Mailcrane**, the steps that lead to the problem, what happened and what you expected.

Issues on GitHub are public. **Never paste a password, a real email address or the text of a real message** into a bug report or a screenshot. Write `someone@example.com` instead, or describe the message in words.

For a security problem, don't open a public issue. Follow the private reporting steps in [SECURITY.md](https://github.com/mailcrane/mailcrane/blob/main/SECURITY.md).

<figure class="guide-shot"><img src="../../../screens/qa/about-light.webp" alt="The About Mailcrane screen with the version, the website, a Privacy policy row, the source code on GitHub and the licence." width="540" height="1200" loading="lazy" decoding="async"></figure>
