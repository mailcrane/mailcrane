# Website for the alpha: research and plan (#688, with #689)

**Status: agreed** (the lead's decisions of 2026-11-28 are folded in; see [Decisions](#decisions)). Steps 1–5 of the [build order](#build-order) ship now as small PRs into `website`.

## What we have today

The site (`website/`, Zola, static, self-hosted fonts, no third-party requests) already has: Home, Features (seven areas from `data/features.json`, each marked Built, Partly built or Planned), What's coming (from `data/roadmap.json`), Download (with the nightly test build from `data/nightly.json`), Privacy (generated from `docs/privacy.md` on main), Docs, Contribute, and /admin. Seven screenshots sit in `static/screens/`, described in `data/screens.json`.

What's missing for the alpha: a page for testers, a clear way to join, feature pages a person can open, and screenshots that stay current as the UI changes.

## Research

Nine sites, read on 2026-11-28. Short quotes only.

| Site | Leads with | Screenshots | Download | Beta or alpha | Proof of claims |
|---|---|---|---|---|---|
| [Thunderbird for Android](https://www.thunderbird.net/en-US/mobile/) | A feature grid ("No Ads or Spyware", "Always Free and Open"), no headline | Cropped UI and short looping clips (light/dark as a clip) | Google Play and F-Droid side by side | None linked | Privacy policy and mission page; says OpenPGP needs OpenKeychain, plainly |
| [K-9 Mail](https://k9mail.app/) | "Advanced Email for Android" | One header image | Play, F-Droid, GitHub releases, Amazon | None | GitHub link; candid banner that work moved to Thunderbird |
| [FairEmail](https://email.faircode.eu/) | "Fully featured, privacy oriented email app for Android" | Ten labelled real screenshots (light, dark, compact) | Play, GitHub releases, F-Droid; size and Android version stated | None | Licence on GitHub; says what it doesn't support (Exchange) |
| [Proton Mail](https://proton.me/mail) | "Secure email that protects your privacy" | Phone images in a carousel | Store links in the nav | None linked | Transparency report, a named audit, a security contact; also big unsourced superlatives |
| [Tuta](https://tuta.com/) | "Turn ON Privacy" | Phone and tablet composites with a callout per feature | Play, F-Droid, "Download apk from GitHub" | None | GitHub, roadmap and status page in the footer; also "world's first" claims |
| [Signal](https://signal.org/) | "Speak Freely" | Two phones, then illustrated cards | One "Get Signal" button | Not on the home page | Nonprofit and funding stated plainly; GitHub linked |
| [Element](https://element.io/) | "We're interoperable. So you're sovereign." | Interface graphics, a federation diagram | A "Get the free app" button | "Labs" in the nav | Certifications, disclosure policy; a large logo wall |
| [Tusky](https://tusky.app/) | "Mastodon client for Android" | One screenshot | F-Droid and Play at the top, APK link | None | Licence, public issue tracker, changelog, named sponsor |
| [Ente](https://ente.com/) | "Safe home for your photos" / "End-to-end encrypted. Cross-platform. Open-source." | Phone carousel, illustrated feature cards | A Download page | None | GitHub; "audited" not linked to a report |

### What earns trust, and what doesn't

**Adopt:**

- **Say what it doesn't do.** FairEmail lists what it doesn't support. Thunderbird says OpenPGP needs a second app. This reads as honest, and it's the tone we want for a pre-alpha.
- **Link every claim to its proof.** Proton's transparency report and Bitwarden's audit and whitepaper links work because they're specific. For us, the proof is the code, the decision records and AGENTS.md, so each privacy claim links to one of them.
- **Real screenshots, labelled.** FairEmail's labelled light, dark and compact captures show the real app. Tuta's one callout per screenshot explains what you're looking at.
- **All the download routes in one place,** with what's needed (Android version, size). Tusky, FairEmail and Tuta put F-Droid, Play and the APK side by side.
- **A public issue tracker and changelog, linked from the home page** (Tusky, K-9).
- **Say who builds it and how it's paid for** (Signal, Thunderbird). For us that's the maintainer, contributors and an open AI fleet, with no company and no money behind it yet.

**Avoid:**

- Superlatives we can't source ("the most trusted", "world's first", "100 million users").
- Testimonial and logo walls. We have neither, and inventing them would be dishonest.
- Seasonal banners and pricing up top. We have no pricing.
- Carousels as the only way to see screenshots: they hide content and are hard with a keyboard. A scrollable strip with every image in the HTML is better.

**Nobody had a public beta page.** None of the nine home pages linked to a testing programme. That's a gap we can fill well: a plain Alpha page is useful and honest, and nobody else has one to copy.

## Constraints (unchanged from #688)

- Static, built by the existing Zola build. No third-party trackers, fonts, scripts or CDNs.
- Works without JavaScript everywhere except /admin. JavaScript may only enhance.
- Accessible: contrast at least 4.5:1 for text, keyboard reachable, visible focus, `prefers-reduced-motion` respected, real headings, alt text on every screenshot.
- Light and dark, following the site's existing tokens.
- Honest: pre-alpha, not on any store yet, features marked by status.
- Screenshots from synthetic data only. The Roborazzi goldens (#619) use fake data and are the source once #619 merges. Until then, the current `static/screens/` images stay.

## The pages

### Home

```
┌──────────────────────────────────────────────────────────────┐
│ [logo] Mailcrane     Features  Alpha  Privacy  Docs  ⋯  [◐]  │
├──────────────────────────────────────────────────────────────┤
│  PRE-ALPHA · not on app stores yet                           │
│                                                              │
│  Email for Android that keeps your mail                      │   ┌────────┐
│  between you and your provider.                              │   │ inbox  │
│                                                              │   │ light  │
│  Open source, no trackers, no account with us.               │   │        │
│                                                              │   └────────┘
│  [ Join the alpha ]   [ See what works ]                     │
├──────────────────────────────────────────────────────────────┤
│  Four pillars (one line each, each links to proof)          │
│  ┌──────────┐ ┌──────────┐ ┌──────────┐ ┌──────────────────┐ │
│  │ Private  │ │ Fast,    │ │ Open     │ │ Built in the     │ │
│  │ nothing  │ │ offline  │ │ source   │ │ open, by people  │ │
│  │ leaves   │ │ Rust core│ │ MPL-2.0  │ │ and an AI fleet  │ │
│  │ but mail │ │          │ │          │ │ → /admin         │ │
│  └──────────┘ └──────────┘ └──────────┘ └──────────────────┘ │
├──────────────────────────────────────────────────────────────┤
│  Screenshots: a strip, every image in the HTML, scrolls      │
│  sideways; each has a caption; a light/dark pair per screen  │
│  [inbox] [message: trackers blocked] [phishing] [compose] →  │
├──────────────────────────────────────────────────────────────┤
│  What works today (6 cards, status badge each, link to page) │
│  ✓ Works  ◐ Alpha  ○ Coming                                  │
├──────────────────────────────────────────────────────────────┤
│  What we never do (short list, each line → proof)            │
├──────────────────────────────────────────────────────────────┤
│  New in the latest nightly (from changelog fragments)        │
├──────────────────────────────────────────────────────────────┤
│  Footer: GitHub · Issues · Changelog · Privacy · /admin      │
└──────────────────────────────────────────────────────────────┘
```

- The headline is a draft. It says what the app does and what it doesn't do, with no superlatives. The lead or maintainer may want different words.
- "Join the alpha" goes to /alpha/. "See what works" goes to /features/.
- The pre-alpha line is always shown, not hidden in the FAQ.
- On a phone everything stacks in this order. The screenshot strip scrolls inside its own box.

### Alpha (new: /alpha/)

Built from `docs/alpha.md` (#671, merged), so the app's docs and the site say the same thing. Sections:

1. **What the alpha is.** Expect breakage, keep your usual app, an update may re-sync from the server.
2. **Who it's for.** People who can live with a rough app and will report what breaks.
3. **How to join.**
   - **Any IMAP provider with an app password:** download the test build and add your account. No sign-up needed. Questions and reports go through GitHub.
   - **Gmail:** you must be added as a Google test user first. Email the address you'll test with to **alpha@mailcrane.app** (it forwards to the maintainer, so no personal address is published), never in a public issue. Then Google's "hasn't verified this app" screen, and the 7-day sign-in limit, explained as in `docs/alpha.md`.
4. **Install and update.** The nightly test build from GitHub, with its date and commit (from `data/nightly.json`), the Android version needed, and how updates work.
5. **Known limits.** Generated at build time from open issues labelled `alpha-known` (the lead applies the label), so it stays current.
6. **Report a bug.** What to include, the issue template link, and a reminder: no real addresses or message content in issues.
7. **Your privacy as a tester.** Same as the app: nothing is collected.

### Features (rework of /features/)

- **A card grid, grouped by area:** Reading, Writing, Organising, Privacy and security, Accounts, Notifications, Look and feel. These are the seven groups already in `data/features.json`, with "Inbox" renamed "Reading" and "Write" renamed "Writing".
- **Filter by area** with plain links to `#area` anchors, which work without JavaScript. JavaScript may add show/hide filter buttons.
- **Each card links to its own page, `/features/<slug>/`**, so it can be shared and works without JavaScript. Optional enhancement: a `<details>` on the card with the short text, so the page isn't needed for a quick look. A real `<details>`/`<summary>` or a link, never a clickable `<div>`.
- **Status badge on every card and page:** Works, Alpha (works but rough), Coming. Each links to its issue or milestone. A colour plus a word, never colour alone.
- **"New in the latest nightly" badges** are out of alpha scope. When they come (after #689), they go on the **area**, not on single features.

### Feature page (new: /features/<slug>/)

```
┌──────────────────────────────────────────────┐
│ Features › Reading › Undo send               │
│ Undo send                       ✓ Works      │
│ What it does: one or two sentences.          │
│ Why it matters: one sentence.                │
│ ┌────────┐ ┌────────┐                        │
│ │ light  │ │ dark   │   screenshots, with    │
│ │        │ │        │   alt text and caption │
│ └────────┘ └────────┘                        │
│ How it works (optional small diagram, SVG)   │
│  send ─▶ [ 6 s hold, Undo shown ] ─▶ outbox  │
│ What we never do (privacy features only)     │
│  · …  → proof link (code, ADR, AGENTS.md)    │
│ Status and links: issue, docs page, changelog│
└──────────────────────────────────────────────┘
```

- Diagrams are inline SVG drawn in the site's tokens, so they follow light and dark with no image files. Only where they help: undo send, unified inbox, snooze, rules, conversation swipes, start view.
- Short looping clips are left out of the first build. If used later, they are `<video muted loop playsinline>` with a poster image, don't autoplay under `prefers-reduced-motion`, and keep the screenshots as the fallback.
- Every fact on a feature page links to its source. Each page names the issue or PR it's based on, so review can check it against the code.

### Privacy (rework of /privacy/)

Keep the generated policy as it is. Above it, add a short **"What Mailcrane never does"** list in plain words. Each line links to its proof:

| Never | Proof to link |
|---|---|
| Collects analytics, crash reports or ads | AGENTS.md §4.7; the dependency list (`cargo deny`) |
| Sends your mail through our own servers (the project has none) | `docs/privacy.md` |
| Loads remote images or tracking pixels unless you ask | AGENTS.md §4.6; the sanitiser in `mailcrane-mime` |
| Asks Google whether a link is safe (Safe Browsing) | #617 / PR #635 |
| Runs JavaScript from a message | AGENTS.md §4.6 |
| Falls back to an unencrypted connection | AGENTS.md §4.5 |
| Needs Google Play Services | AGENTS.md §4.7; UnifiedPush support |

Review checks each line against the **merged code** (for example #617's Safe Browsing change, ADR 0006), not decision text alone. A claim that isn't true in the code today is dropped or marked "planned".

### Download (small change)

- Today: the nightly test build (GitHub release), with its date, commit, size and Android version. F-Droid and Play show "Not yet", as they do now (`[extra.download]` in `zola.toml`).
- Add a line that the test build is for alpha testers, linking to /alpha/.
- No change to how releases are made.

### What's coming (small change)

- Add a progress bar per milestone (closed / total issues, from `data/roadmap.json`), as text plus a bar so it reads without colour.

### How it's built (new: /how-its-built/)

- Who builds Mailcrane: the maintainer, contributors, and a fleet of AI agents working in the open, each PR marked `fleet` and reviewed. Link `docs/fleet.md` and the /admin dashboard.
- How it's checked: one CI command, tests against fake mail servers, review and device QA for every fleet PR.
- The architecture in one diagram: Rust core, UniFFI, Android app, from `docs/architecture.md`.
- Plain words. This page exists because "built by people and AI" is part of the pitch, and it should be checkable, not a slogan.

### FAQ, Docs, Contribute

- FAQ: add the alpha questions (Is it safe to use with my real account? Why does Google warn me? Why does Gmail sign me out after a week? Why isn't it on F-Droid yet?).
- Docs and Contribute: unchanged, apart from links to /alpha/ and /how-its-built/.

### Navigation

Features · Alpha · Privacy · Docs, then a "More" menu (What's coming, How it's built, Download, Contribute, FAQ) that works as a plain link list without JavaScript. The theme toggle stays.

## /admin (#689, folds in #660)

#689 is the /admin redesign. It's planned here so the two share one look, but it gets its own plan comment on #689 before building. In short:

- The report renderer from #695 (#697, merged) is the base.
- All reports from #561 with paging (#660), newest first, cards as now.
- Pipeline views: PRs by stage (CI → review → QA → merge queue), CI pass rate, and the open/merge times the coach tracks, all from GitHub's public API within the existing request budget.
- Same rules as now: DOM only, no HTML from GitHub, no third-party requests except GitHub's API.

## Screenshots

1. **From the start,** Home and Features read `data/screens.json`. A screen with no image yet shows a **"Screenshot coming"** placeholder, never a broken image, and one follow-up issue tracks the missing screenshots. Until #619 merges, `static/screens/` stays as it is. No screenshots from phones or emulators with real data, ever.
2. **After #619:** a small script, `website/scripts/export_screens.py`, copies the chosen Roborazzi goldens from the `main` checkout into `website/static/screens/` and writes `data/screens.json` (file, theme, caption, alt text). The website workflow runs it at build time, as it already does for the privacy page. Captions and alt text live in one hand-written file, so every image has real alt text.
3. Each feature page lists the goldens it needs. A missing golden falls back to "Screenshot coming", never a broken image.

## Build order

Small PRs, each with review's light pass. Pages that depend on another PR wait for it.

1. **/alpha/** from `docs/alpha.md`, plus the Download line and the nav change. Unblocked now.
2. **Home** rework (hero, pillars, "What we never do", nightly strip), using the current screenshots.
3. **Privacy** "never" list, after review has checked every line.
4. **Features** grid, area filters and status badges; feature pages for the six areas that work today.
5. **How it's built.**
6. **Screenshot export script**, after #619 merges; then light/dark pairs on feature pages.
7. **/admin** redesign (#689), on its own plan, in #689's lane.
8. **Roadmap progress bars**, then **"New in the latest nightly"** badges on areas (after #689; out of alpha scope).

## Decisions

The lead's answers to the open questions (2026-11-28), with the coach's scope check:

1. **Wording:** docs drafts the headline and pillars with no superlatives; the lead picks; the maintainer may override at any time. Not a blocker. Options for the headline:
   - "Email for Android that keeps your mail between you and your provider."
   - "An open-source email app for Android. No trackers, no account with us."
   - "Your email on Android, private by default and built in the open."
2. **Gmail join path:** **alpha@mailcrane.app**, an alias that forwards to the maintainer. It's live, and no personal address is published.
3. **Known limits:** generated from an `alpha-known` label on open issues.
4. **Nightly badges:** out of alpha scope; when they come, on the area.
5. **Clips:** left out of the first build.
6. **Scope (coach):** Home and Features read `data/screens.json` from the start, with the "Screenshot coming" fallback; step 6 only adds the export script after #619. None of the build PRs touch `docs/fleet.md`.
