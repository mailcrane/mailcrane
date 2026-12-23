+++
title = "Encrypted mail"
description = "OpenPGP and S/MIME in Mailcrane: what exists in the alpha, where it's switched on, and what's unfinished."
template = "page.html"
weight = 7
+++

Encryption keeps the body and attachments of a message private from anyone who reads your mail server. Mailcrane supports two kinds: **OpenPGP** and **S/MIME**.

## This is unfinished

The OpenPGP and S/MIME screens are built, but they are switched off in every released version while they're tested. Today they show only in the nightly test build. If you can't find **OpenPGP keys** or **S/MIME certificates** in **Settings** → **Advanced**, your build doesn't have them yet. The alpha page lists known gaps.

Don't depend on encryption in the alpha for anything you can't afford to get wrong.

## What encryption doesn't hide

The subject, the addresses (From, To and Cc) and the date stay readable by your mail provider. The compose screen reminds you: "The subject isn't encrypted."

## OpenPGP

In **Settings** → **Advanced** → **OpenPGP keys**, pick an account and tap **Create key**, or **Import from file** to use a key you already have. You can share or save your public key from the same screen. Secret keys are stored wrapped by a key in Android's secure hardware storage,.

Mailcrane learns other people's public keys from their mail (Autocrypt), or from keys you import. They are listed under **Contacts' keys**.

## S/MIME

S/MIME is a standard used by many employers. In **Settings** → **Advanced** → **S/MIME certificates**, tap **Import a certificate** and pick the `.p12` or `.pfx` file your provider or employer gave you, then type the file's password. Mailcrane takes RSA keys of 2048 bits or more, and P-256 or P-384 keys. Certificates for each account are listed with their dates, and you can remove one.

## Writing an encrypted message

In the compose screen, **Encrypt** and **Sign** switches appear. A line under them says whether every recipient has a key. Each recipient shows as having a key or not. If a recipient has no key, the message can't be encrypted to them, and Mailcrane asks before it sends: **Cancel** or **Send unencrypted**. It never sends a message unencrypted without asking.

The same controls cover both kinds. Mailcrane uses S/MIME when your account and every recipient have a certificate, and OpenPGP when every recipient has a key. A reply to an encrypted message is encrypted by default, and turning that off asks you to confirm.

## Reading an encrypted message

Mailcrane decrypts a message in memory when you open it. A banner drawn by the app, above the message, says what it found, for example **Encrypted · Signed by …**, **Signed by an unknown key**, or **The signature doesn't match: the message may have been changed**. Only a message that is fully decrypted, correctly signed and from the matching sender gets the positive style. If a message can't be opened, the banner says why, such as "It was encrypted for someone else: none of your keys can open it."

## Not there yet

- Keys from key servers and online certificate revocation checks aren't supported.
- An encrypted subject isn't supported.
- Encrypted messages aren't searched by their text.
