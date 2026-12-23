+++
title = "Privacy and safety"
description = "The app lock, sender checks, look-alike warnings, remote images, links and attachments."
template = "page.html"
weight = 6
+++

Mailcrane treats every message as untrusted. Scripts, forms and frames are removed before a message is shown. The [privacy policy](@/privacy.md) says what the app does and doesn't send anywhere.

## App lock

To ask for your fingerprint, face or screen lock before your mail shows, open **Settings** → **Privacy and security** → **App lock**. You need a screen lock set up in Android first. Then you can choose **Lock after**, how long Mailcrane stays open after you leave it. While the lock is on, screenshots and the recent-apps preview are blocked, unless you turn on **Allow screenshots**.

## Is this sender who it says?

In a message's header you may see a **Verified** or **Not verified** chip. It shows whether your email provider could confirm that the message came from the domain in the From address. Tap it for a plain explanation. Many genuine messages aren't verified, so read it as a hint.

Mailcrane also warns you when a sender's name pretends to be a different address. For example, a message from `someone@example.net` that is named `bank@example.com` shows a warning that the name shows one address but the message was sent from another.

<figure class="guide-shot"><img src="../../../screens/phishing-light.png" alt="A message whose sender name is ceo@example.com but whose address is x@example.net, with a red warning that names both addresses." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Pictures from the internet

A picture stored on the sender's server tells the sender you opened the message. So Mailcrane hides them: you see "Remote images are hidden" and a **Show images** button. Tap it to load them for that message, without cookies or a referrer. Pictures from known tracking services stay blocked even then, and the message says how many trackers it blocked.

For a sender you trust, open **More image options** to always show images from one address or from everyone at that domain.

## Links

In a formatted (HTML) message, tapping a link first shows where it really goes, with **Open**, **Copy link** and **Cancel**. Mailcrane warns you when:

- the link's text names a different site;
- the address is a number instead of a name;
- the address mixes alphabets, or uses look-alike letters;
- the link isn't encrypted (not `https`);
- there's a name and an `@` before the real site.

A plain-text message has no link text to compare, so there only a link that hides its real site is stopped and shown first: an address that is a number, has a name and an `@` before the site, mixes alphabets or uses look-alike letters. Other links open straight away, even without `https`. Check the address before you tap a link in a plain-text message from someone you don't know.

Mailcrane also removes tracking parts of links, such as `utm_source`, before it opens them. Two settings control this, both on by default, in **Settings** → **Privacy and security**: **Remove tracking from links** and **Confirm links before opening**. **Confirm links before opening** applies to formatted messages. In them, a link with a warning is always confirmed.

## Attachments

Files that can run code on your phone, such as scripts and installers, are spotted by their type and name. Mailcrane asks "Open this file?" before it opens one. Only open it if you trust the sender and expected it.

<figure class="guide-shot"><img src="../../../screens/qa/risky-attachment-light.webp" alt="An Open this file? dialog over a list of attachments, saying the file can run code on the device." width="540" height="1200" loading="lazy" decoding="async"></figure>

## What stays on your phone

Mailcrane has no servers, ads or analytics. Your mail goes only between your phone and your mail server, and your passwords stay in Android's secure storage. Contact photos, if you allow them, are read on your phone only.
