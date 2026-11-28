// /admin (#417): the live state of the repository, from GitHub's public REST
// API. This is the one page on the site that calls a third party at run time;
// website/README.md records the exception.
//
// - GitHub text (titles, names, labels) comes from anyone, so it only ever
//   reaches the page through textContent, never innerHTML.
// - Links are built from validated numbers, or are URLs checked to start with
//   https://github.com/mailcrane/mailcrane/.
// - Unauthenticated, GitHub allows 60 requests an hour per network, and a 304
//   counts like any other answer. So this page spends at most BUDGET requests
//   per rolling hour in this browser (counted in localStorage, so reloads and
//   other tabs share it): 2 every 5 minutes, 5 every 15 minutes (one of them
//   the lead's reports, #562), and a comments request only when an open fleet
//   PR has changed. That is about 44 an hour, leaving room for the Refresh
//   button. ETags still save bandwidth.
// - The reports are Markdown written by the fleet's lead. They are built
//   with DOM nodes and textContent too (a small subset: paragraphs, lists,
//   headings, pipe tables with trend markers, bold, code, links), so no
//   HTML from a comment ever reaches the page.
// - Refreshes only while the tab is visible.
"use strict";

(() => {
  const OWNER = "mailcrane";
  // The maintainer's account: the fleet posts its reports and reviews as it.
  const MAINTAINER = "level-98";
  const API = `https://api.github.com/repos/${OWNER}/mailcrane`;
  const REPO = `https://github.com/${OWNER}/mailcrane`;
  const HOUR = 60 * 60 * 1000;
  const DAY = 24 * HOUR;
  const BUDGET = 50;
  const FAST_MS = 5 * 60 * 1000;
  const SLOW_MS = 15 * 60 * 1000;
  const LOW_REMAINING = 5;
  const PREFIX = "mailcrane-admin:";
  // The pinned, locked issue the lead posts its reports on (#561), and how
  // each report starts.
  const REPORTS_ISSUE = 561;
  const REPORT_START = "**mailbot.lead: report";
  const REPORTS_SHOWN = 5;

  const $ = (id) => document.getElementById(id);
  const statusLine = $("admin-status");
  const errorLine = $("admin-error");
  const refreshButton = $("admin-refresh");
  if (!statusLine || !errorLine || !refreshButton) return;

  // ---------- Small helpers ----------

  const isNumber = (n) => Number.isSafeInteger(n) && n > 0;
  // A commit SHA: hex with at least one letter, so a date like 20261126 isn't one.
  const SHA = /\b(?=[0-9]*[a-f])[0-9a-f]{7,40}\b/;
  const isSha = (s) => typeof s === "string" && /^[0-9a-f]{7,40}$/.test(s) && /[a-f]/.test(s);
  const text = (s) => (typeof s === "string" ? s : "");
  const list = (value) => (Array.isArray(value) ? value : []);
  const names = (labels) => list(labels).map((l) => text(l && l.name));
  const time = (iso) => {
    const t = Date.parse(iso);
    return Number.isFinite(t) ? t : 0;
  };
  const hasNextPage = (response) => /rel="next"/.test(response.headers.get("Link") || "");

  // ---------- Storage (may be blocked: private browsing, strict settings) ----------

  const memory = new Map();
  // Set once a write fails (storage full or blocked). From then on this tab
  // trusts its own copy first: storage still returns the old values, which
  // would freeze the request budget and let the ticker fire nonstop.
  let writeFailed = false;

  function load(key, fallback) {
    if (writeFailed && memory.has(key)) return memory.get(key);
    try {
      const raw = localStorage.getItem(PREFIX + key);
      return raw === null ? fallback : JSON.parse(raw);
    } catch (error) {
      return memory.has(key) ? memory.get(key) : fallback;
    }
  }

  function save(key, value) {
    memory.set(key, value);
    try {
      localStorage.setItem(PREFIX + key, JSON.stringify(value));
    } catch (error) {
      // Full or blocked: this tab keeps going on the in-memory copy.
      writeFailed = true;
    }
  }

  // ---------- The request budget: BUDGET per rolling hour, in this browser ----------

  function spent() {
    const now = Date.now();
    return list(load("spent", [])).filter((t) => Number.isFinite(t) && t <= now && now - t < HOUR);
  }

  const budgetLeft = () => BUDGET - spent().length;

  // When `needed` requests fit in the budget again (now, if they already do).
  function budgetFreeAt(needed) {
    const times = spent().sort((a, b) => a - b);
    const over = times.length + needed - BUDGET;
    return over <= 0 ? Date.now() : times[over - 1] + HOUR;
  }

  function spend() {
    const times = spent();
    times.push(Date.now());
    save("spent", times);
  }

  // ---------- Requests ----------

  // Only the fields the page shows are kept, so storage stays small.
  const slimPull = (pr) => ({
    number: pr && pr.number,
    title: text(pr && pr.title),
    draft: Boolean(pr && pr.draft),
    labels: names(pr && pr.labels),
    sha: text(pr && pr.head && pr.head.sha),
    created_at: text(pr && pr.created_at),
    updated_at: text(pr && pr.updated_at),
    merged_at: text(pr && pr.merged_at),
  });
  const slimRun = (run) => ({
    id: run && run.id,
    event: text(run && run.event),
    branch: text(run && run.head_branch),
    sha: text(run && run.head_sha),
    status: text(run && run.status),
    conclusion: text(run && run.conclusion),
    created_at: text(run && run.created_at),
  });

  // The start of the day before yesterday, UTC, to the second: the reports
  // URL stays the same all day, so its ETag keeps saving requests' bandwidth,
  // and hourly reports make well under 100 in that window.
  function reportsSince() {
    const start = Math.floor(Date.now() / DAY) * DAY - 2 * DAY;
    return new Date(start).toISOString().replace(/\.\d{3}Z$/, "Z");
  }

  const ENDPOINTS = {
    reports: {
      path: () => `/issues/${REPORTS_ISSUE}/comments?per_page=100&since=${reportsSince()}`,
      // Only the maintainer's own reports count (the fleet posts as that
      // account); anyone else could type the same start.
      slim: (data) =>
        list(data)
          .filter((c) => c && text(c.user && c.user.login) === MAINTAINER && text(c.body).startsWith(REPORT_START))
          .map((c) => ({ url: text(c.html_url), created_at: text(c.created_at), body: text(c.body).slice(0, 8000) }))
          .sort((a, b) => time(b.created_at) - time(a.created_at))
          .slice(0, REPORTS_SHOWN),
    },
    open: {
      path: "/pulls?state=open&per_page=100",
      slim: (data, response) => ({ more: hasNextPage(response), items: list(data).map(slimPull) }),
    },
    ci: {
      path: "/actions/workflows/ci.yml/runs?per_page=100",
      slim: (data) => list(data && data.workflow_runs).map(slimRun),
    },
    releases: {
      // 30, not 10: debug-latest is one release updated in place, so it
      // sorts by when it was first made, behind the nightlies (#712).
      path: "/releases?per_page=30",
      slim: (data) =>
        list(data).map((r) => ({
          name: text(r && r.name),
          tag: text(r && r.tag_name),
          draft: Boolean(r && r.draft),
          published_at: text(r && r.published_at),
          commitish: text(r && r.target_commitish),
          assets: list(r && r.assets).map((a) => ({
            name: text(a && a.name),
            url: text(a && a.browser_download_url),
            size: Number(a && a.size) || 0,
            // GitHub's own SHA-256 of the file, as "sha256:<64 hex>".
            sha256: (text(a && a.digest).match(/^sha256:([0-9a-f]{64})$/) || [])[1] || "",
          })),
        })),
    },
    issues: {
      path: "/issues?state=open&per_page=100",
      slim: (data, response) => ({
        more: hasNextPage(response),
        items: list(data)
          .filter((i) => i && !i.pull_request)
          .map((i) => ({
            number: i.number,
            title: text(i.title),
            labels: names(i.labels),
            assigned: list(i.assignees).length > 0,
            created_at: text(i.created_at),
          })),
      }),
    },
    closed: {
      path: "/pulls?state=closed&sort=updated&direction=desc&per_page=50",
      slim: (data, response) => ({ more: hasNextPage(response), items: list(data).map(slimPull) }),
    },
    release: {
      path: "/actions/workflows/release.yml/runs?per_page=3",
      slim: (data) => list(data && data.workflow_runs).map(slimRun),
    },
    // The newest comments in the whole repository, for "reviewed on head".
    comments: {
      path: "/issues/comments?sort=created&direction=desc&per_page=100",
      slim: (data) =>
        list(data).map((c) => ({
          number: Number((text(c && c.issue_url).match(/\/issues\/(\d+)$/) || [])[1]),
          login: text(c && c.user && c.user.login),
          // A review comment names the commit near its start.
          start: text(c && c.body).slice(0, 400),
          created_at: text(c && c.created_at),
        })),
    },
  };
  const FAST = ["open", "ci"];
  const SLOW = ["releases", "issues", "closed", "release", "reports"];

  let errors = new Set();
  let remaining = null;

  const pausedUntil = () => Number(load("pausedUntil", 0)) || 0;

  function pauseUntil(at) {
    if (at > pausedUntil()) save("pausedUntil", at);
  }

  function noteRateLimit(response) {
    const left = response.headers.get("X-RateLimit-Remaining");
    const reset = response.headers.get("X-RateLimit-Reset");
    if (left !== null && Number.isFinite(Number(left))) {
      // The lowest figure of this refresh: answers arrive in any order.
      remaining = remaining === null ? Number(left) : Math.min(remaining, Number(left));
      if (Number(left) < LOW_REMAINING && reset !== null && Number.isFinite(Number(reset))) {
        pauseUntil(Number(reset) * 1000);
      }
    }
    const retryAfter = Number(response.headers.get("Retry-After"));
    if (Number.isFinite(retryAfter) && retryAfter > 0) pauseUntil(Date.now() + retryAfter * 1000);
  }

  // Fetches one endpoint and saves its slim data. The page always renders
  // from what's saved; failures go to `errors`.
  async function refreshEndpoint(key) {
    const endpoint = ENDPOINTS[key];
    const stored = load(`data:${key}`, null);
    if (budgetLeft() < 1) {
      errors.add("this browser’s hourly request budget is used up");
      return;
    }
    const headers = { Accept: "application/vnd.github+json" };
    if (stored && typeof stored.etag === "string") headers["If-None-Match"] = stored.etag;
    spend();
    let response;
    try {
      // no-store: the browser's own cache would turn GitHub's 304 into a 200.
      const path = typeof endpoint.path === "function" ? endpoint.path() : endpoint.path;
      response = await fetch(API + path, {
        headers,
        cache: "no-store",
        credentials: "omit",
        referrerPolicy: "no-referrer",
      });
    } catch (error) {
      errors.add("GitHub couldn’t be reached");
      return;
    }
    noteRateLimit(response);
    if (response.status === 304 && stored) {
      save(`data:${key}`, { ...stored, savedAt: Date.now() });
      return;
    }
    if (response.ok) {
      try {
        const data = endpoint.slim(await response.json(), response);
        save(`data:${key}`, { etag: response.headers.get("ETag"), data, savedAt: Date.now() });
      } catch (error) {
        errors.add("GitHub sent something unreadable");
      }
      return;
    }
    if (response.status === 403 || response.status === 429) {
      pauseUntil(Date.now() + 10 * 60 * 1000);
      errors.add("GitHub’s rate limit was reached");
      return;
    }
    errors.add(`GitHub answered ${response.status}`);
  }

  const saved = (key) => {
    const entry = load(`data:${key}`, null);
    return entry ? entry.data : null;
  };

  // ---------- Reviews: whether the fleet's review seat commented on the head ----------

  // Fetched only when an open fleet PR's head or update time changed since the
  // last look (a new comment changes its update time).
  async function refreshReviews() {
    const open = saved("open");
    const fleet = list(open && open.items).filter((pr) => pr.labels.includes("fleet") && isNumber(pr.number));
    const known = load("reviews", {});
    const changed = fleet.some((pr) => {
      const seen = known[pr.number];
      return !seen || seen.sha !== pr.sha || seen.updated !== pr.updated_at;
    });
    if (!changed) return;
    await refreshEndpoint("comments");
    const comments = saved("comments");
    if (comments === null) return;
    // Fewer than a page means this is every comment there is.
    const complete = comments.length < 100;
    const oldest = comments.length > 0 ? time(comments[comments.length - 1].created_at) : 0;
    const reviews = {};
    fleet.forEach((pr) => {
      // Only the maintainer's own comments count (the fleet posts as that
      // account); anyone else could type the same prefix.
      const mine = comments.filter(
        (c) => c.number === pr.number && c.login === MAINTAINER && c.start.startsWith("**mailbot.review:**"),
      );
      let state;
      if (mine.some((c) => isSha(pr.sha) && c.start.includes(pr.sha.slice(0, 7)))) state = "head";
      else if (mine.length > 0) state = "earlier";
      else if (complete || oldest <= time(pr.created_at)) state = "none";
      else state = "unknown";
      reviews[pr.number] = { sha: pr.sha, updated: pr.updated_at, state };
    });
    save("reviews", reviews);
  }

  // ---------- Building the page (textContent only) ----------

  function node(tag, className, content) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (content !== undefined && content !== null) element.textContent = String(content);
    return element;
  }

  // A link only to the repository on github.com; anything else becomes text.
  function link(href, content, className) {
    if (typeof href !== "string" || !href.startsWith(`${REPO}/`)) return node("span", className, content);
    const a = node("a", className, content);
    a.href = href;
    a.rel = "noreferrer";
    return a;
  }

  function when(iso) {
    const t = time(iso);
    if (!t) return node("span", "admin-muted", "");
    const minutes = Math.round((Date.now() - t) / 60000);
    let ago;
    if (minutes < 1) ago = "just now";
    else if (minutes < 60) ago = `${minutes} min ago`;
    else if (minutes < 48 * 60) ago = `${Math.round(minutes / 60)} h ago`;
    else ago = `${Math.round(minutes / 1440)} days ago`;
    const span = node("time", "admin-muted", ago);
    span.dateTime = new Date(t).toISOString();
    span.title = new Date(t).toLocaleString();
    return span;
  }

  const pill = (label, tone) => node("span", `admin-pill admin-pill-${tone}`, label);

  // A workflow run's state; `prefix` names it ("CI") where that isn't obvious.
  function runPill(run, prefix = "") {
    const say = (state) => (prefix ? `${prefix} ${state}` : state);
    if (!run) return pill(say("unknown"), "neutral");
    if (run.status !== "completed") return pill(say(run.status === "queued" ? "queued" : "running"), "running");
    if (run.conclusion === "success") return pill(say("passed"), "ok");
    if (run.conclusion === "skipped" || run.conclusion === "neutral") return pill(say(run.conclusion), "neutral");
    return pill(say(run.conclusion || "failed"), "fail");
  }

  function fill(id, children, emptyText, note) {
    const target = $(id);
    if (!target) return;
    target.replaceChildren();
    if (children === null) {
      target.append(node("p", "admin-empty", "Not available yet."));
      return;
    }
    if (children.length === 0) {
      target.append(node("p", "admin-empty", emptyText));
    } else {
      const ul = node("ul", "admin-list");
      children.forEach((child) => ul.append(child));
      target.append(ul);
    }
    if (note) target.append(node("p", "admin-meta", note));
  }

  function row(...parts) {
    const li = node("li", "admin-row");
    parts.filter(Boolean).forEach((part) => li.append(part));
    return li;
  }

  function numbered(kind, item) {
    const wrap = node("span", "admin-title");
    if (isNumber(item.number)) wrap.append(link(`${REPO}/${kind}/${item.number}`, `#${item.number}`, "admin-num"), " ");
    wrap.append(item.title);
    return wrap;
  }

  // Downloads (#712): the newest nightly test build and the debug build
  // (debug-latest), each with its commit, date, size and SHA-256.
  function megabytes(bytes) {
    return bytes > 0 ? `${(bytes / 1048576).toFixed(1)} MB` : "";
  }

  function download(release, label, warning) {
    const box = node("div", "admin-download-row");
    box.append(node("h3", "admin-download-title", label));
    if (!release) {
      box.append(node("p", "admin-empty", "None yet."));
      return box;
    }
    if (warning) box.append(node("p", "admin-warning", warning));
    const apk = list(release.assets).find((a) => a.name.endsWith(".apk") && a.url.startsWith(`${REPO}/releases/download/`));
    if (apk) box.append(link(apk.url, `Download ${apk.name}`, "button button-primary admin-download"));
    const meta = node("p", "admin-meta");
    const commit = isSha(release.commitish) ? release.commitish : (release.name.match(SHA) || [])[0];
    meta.append(node("span", null, release.name || release.tag), " · ", when(release.published_at));
    if (isSha(commit)) meta.append(" · ", link(`${REPO}/commit/${commit}`, commit.slice(0, 7), "admin-num"));
    if (apk && apk.size) meta.append(` · ${megabytes(apk.size)}`);
    box.append(meta);
    if (apk && apk.sha256) {
      const sum = node("p", "admin-meta admin-sha");
      sum.append("SHA-256 ", node("code", null, apk.sha256));
      const sums = list(release.assets).find((a) => a.name === "SHA256SUMS" && a.url.startsWith(`${REPO}/releases/download/`));
      if (sums) sum.append(" · ", link(sums.url, "SHA256SUMS"));
      box.append(sum);
    }
    return box;
  }

  function renderBuild() {
    const target = $("admin-build");
    if (!target) return;
    target.replaceChildren();
    const releases = saved("releases");
    if (releases === null) {
      target.append(node("p", "admin-empty", "Not available yet."));
      return;
    }
    // Newest first by publish time: GitHub lists releases by when they were
    // created, which isn't always the order they were published.
    const all = list(releases)
      .filter((r) => !r.draft)
      .sort((a, b) => time(b.published_at) - time(a.published_at));
    target.append(
      download(all.find((r) => r.tag.startsWith("test-build-")), "Nightly test build"),
      download(
        all.find((r) => r.tag === "debug-latest"),
        "Debug build (latest main)",
        "Test data only. This is app.mailcrane.debug, signed with the project's public debug key (ADR 0011): anyone can build an update for it, so never add a real account.",
      ),
    );
  }

  function renderPrs() {
    const open = saved("open");
    if (open === null) return fill("admin-prs", null);
    const ci = list(saved("ci"));
    const reviews = load("reviews", {});
    const fleet = list(open.items).filter((pr) => pr.labels.includes("fleet"));
    fill(
      "admin-prs",
      fleet.map((pr) => {
        const badges = node("span", "admin-badges");
        badges.append(pr.draft ? pill("draft", "neutral") : pill("ready", "running"));
        badges.append(runPill(ci.find((r) => r.sha === pr.sha), "CI"));
        const review = reviews[pr.number];
        const state = review && review.sha === pr.sha ? review.state : "unknown";
        const label = { head: "reviewed on head", earlier: "reviewed earlier", none: "not reviewed" }[state];
        badges.append(pill(label || "review unknown", state === "head" ? "ok" : "neutral"));
        if (pr.labels.includes("qa-verified")) badges.append(pill("qa-verified", "ok"));
        if (pr.labels.includes("security")) badges.append(pill("security", "fail"));
        badges.append(when(pr.created_at));
        return row(numbered("pull", pr), badges);
      }),
      "No open fleet pull requests.",
      open.more ? "More than 100 pull requests are open; only the newest 100 are checked." : null,
    );
  }

  function renderMerged() {
    const closed = saved("closed");
    if (closed === null) return fill("admin-merged", null);
    const merged = list(closed.items)
      .filter((pr) => pr.labels.includes("fleet") && pr.merged_at && Date.now() - time(pr.merged_at) < DAY)
      .sort((a, b) => time(b.merged_at) - time(a.merged_at));
    fill(
      "admin-merged",
      merged.map((pr) => row(numbered("pull", pr), when(pr.merged_at))),
      "Nothing merged in the last 24 hours.",
      closed.more ? "Only the 50 most recently updated closed pull requests are checked." : null,
    );
  }

  function renderRuns(id, runs) {
    if (runs === null) return fill(id, null);
    fill(
      id,
      runs.slice(0, 3).map((run) => {
        const title = node("span", "admin-title");
        const label = `${run.event} on ${run.branch || "?"}`;
        title.append(isNumber(run.id) ? link(`${REPO}/actions/runs/${run.id}`, label) : node("span", null, label));
        const badges = node("span", "admin-badges");
        badges.append(runPill(run), when(run.created_at));
        return row(title, badges);
      }),
      "No runs yet.",
    );
  }

  function renderIssues() {
    const target = $("admin-issues");
    const issues = saved("issues");
    if (!target) return;
    if (issues === null) return fill("admin-issues", null);
    const open = list(issues.items);
    const count = (predicate) => open.filter(predicate).length;
    // With more than one page, the counts are only a lower bound.
    const atLeast = issues.more ? "≥ " : "";
    const counts = node("p", "admin-counts");
    const stat = (n, label) => {
      const s = node("span", "admin-stat");
      s.append(node("strong", null, `${atLeast}${n}`), ` ${label}`);
      return s;
    };
    counts.append(
      stat(count((i) => i.labels.includes("agent-ready") && !i.assigned), "agent-ready, free"),
      stat(count((i) => i.labels.includes("needs-human")), "needs-human"),
      stat(count((i) => !i.labels.some((l) => l.startsWith("area:"))), "untriaged"),
    );
    const newest = open
      .slice()
      .sort((a, b) => time(b.created_at) - time(a.created_at))
      .slice(0, 5)
      .map((issue) => row(numbered("issues", issue), when(issue.created_at)));
    fill("admin-issues", newest, "No open issues.");
    target.prepend(counts);
  }

  // ---------- Reports: a small Markdown subset, DOM nodes only ----------

  // A link in a report: http(s) URLs only, opened without a referrer or a
  // handle back to this page. Anything else stays text.
  function reportLink(href, content) {
    if (typeof href !== "string" || !/^https?:\/\/[^\s]+$/.test(href)) return document.createTextNode(content);
    const a = node("a", null, content);
    a.href = href;
    a.rel = "noopener noreferrer";
    return a;
  }

  // **bold**, `code`, [text](https://…), bare https:// URLs and #123.
  const INLINE = /(\*\*([^*]+)\*\*)|(`([^`]+)`)|(\[([^\]]+)\]\((https?:\/\/[^\s)]+)\))|(https?:\/\/[^\s<>()]+)|(#(\d+)\b)/g;

  // Trend markers in a table row (#695). `better` is the row's direction:
  // "lower" (times, failures, waits: the default) or "higher". A marker
  // pointing the better way is green, the other way red; ➖ is flat. The
  // colour is never the only signal: a hidden word says better or worse.
  const TREND = /[▲▼➖]/g;

  function trend(text, better) {
    const fragment = document.createDocumentFragment();
    let last = 0;
    for (const m of text.matchAll(TREND)) {
      if (m.index > last) fragment.append(text.slice(last, m.index));
      let tone = "flat";
      if (m[0] !== "➖") tone = (m[0] === "▼") === (better !== "higher") ? "good" : "bad";
      // ➖ is an emoji on most systems and ignores the colour, so a flat
      // marker shows as a plain dash.
      const span = node("span", `admin-trend admin-trend-${tone}`, tone === "flat" ? "–" : m[0]);
      span.append(node("span", "admin-sr", { good: " better", bad: " worse", flat: " no change" }[tone]));
      fragment.append(span);
      last = m.index + m[0].length;
    }
    fragment.append(text.slice(last));
    return fragment;
  }

  // `better` is set only inside a table row; elsewhere markers stay text.
  function inline(line, better) {
    const fragment = document.createDocumentFragment();
    const plain = (text) => fragment.append(better ? trend(text, better) : text);
    let last = 0;
    for (const m of line.matchAll(INLINE)) {
      if (m.index > last) plain(line.slice(last, m.index));
      if (m[1]) {
        const strong = node("strong");
        strong.append(inline(m[2], better));
        fragment.append(strong);
      } else if (m[3]) fragment.append(node("code", null, m[4]));
      else if (m[5]) fragment.append(reportLink(m[7], m[6]));
      else if (m[8]) fragment.append(reportLink(m[8], m[8]));
      else fragment.append(reportLink(`${REPO}/issues/${m[10]}`, m[9]));
      last = m.index + m[0].length;
    }
    plain(line.slice(last));
    return fragment;
  }

  // A pipe-table row's cells. A pipe inside `code` or written as \| is text.
  function cells(line) {
    const out = [];
    let cell = "";
    let inCode = false;
    for (let i = 0; i < line.length; i += 1) {
      const c = line[i];
      if (c === "\\" && line[i + 1] === "|") {
        cell += "|";
        i += 1;
      } else if (c === "`") {
        inCode = !inCode;
        cell += c;
      } else if (c === "|" && !inCode) {
        out.push(cell.trim());
        cell = "";
      } else cell += c;
    }
    out.push(cell.trim());
    // The outer pipes leave an empty first and last cell.
    if (line.startsWith("|")) out.shift();
    if (line.endsWith("|") && !line.endsWith("\\|") && out.length > 0) out.pop();
    return out;
  }

  const ALIGN_ROW = /^\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?$/;

  // A GitHub-style table: header row, alignment row, body rows. A row says
  // which way is better with a "↓better" or "↑better" cell.
  function table(lines) {
    const head = cells(lines[0]);
    const aligns = cells(lines[1]).map((a) => {
      if (a.startsWith(":") && a.endsWith(":")) return "center";
      if (a.endsWith(":")) return "right";
      return "left";
    });
    const width = head.length;
    const cell = (tag, text, i, better) => {
      const c = node(tag, `admin-align-${aligns[i] || "left"}`);
      if (tag === "th") c.scope = "col";
      c.append(inline(text, better));
      return c;
    };
    const t = node("table", "admin-table");
    const thead = node("thead");
    const tr = node("tr");
    head.forEach((text, i) => tr.append(cell("th", text, i)));
    thead.append(tr);
    const tbody = node("tbody");
    lines.slice(2).forEach((line) => {
      const row = cells(line).slice(0, width);
      while (row.length < width) row.push("");
      const said = row.find((text) => /[↓↑]\s*better/i.test(text));
      const better = said && said.includes("↑") ? "higher" : "lower";
      const r = node("tr");
      row.forEach((text, i) => r.append(cell("td", text, i, better)));
      tbody.append(r);
    });
    t.append(thead, tbody);
    // Wide tables scroll inside their own box, never the page; the box takes
    // keyboard focus so it can be scrolled without a mouse.
    const wrap = node("div", "admin-table-wrap");
    wrap.tabIndex = 0;
    wrap.setAttribute("role", "region");
    wrap.setAttribute("aria-label", "Table, scrolls sideways");
    wrap.append(t);
    return wrap;
  }

  // Paragraphs (lines joined until a blank line), "- " or "* " lists,
  // headings (# to ### as h3, #### and deeper as h4: the card's title is the
  // h2) and pipe tables. Nothing else is interpreted.
  function markdown(body) {
    const fragment = document.createDocumentFragment();
    let paragraph = [];
    let items = null;
    const flush = () => {
      if (paragraph.length === 0) return;
      const p = node("p");
      paragraph.forEach((line, i) => {
        if (i > 0) p.append(" ");
        p.append(inline(line));
      });
      fragment.append(p);
      paragraph = [];
    };
    const lines = body
      .replace(/\r\n?/g, "\n")
      .split("\n")
      .map((raw) => raw.trim());
    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      const item = line.match(/^[-*]\s+(.*)$/);
      const heading = line.match(/^(#{1,6})\s+(.*)$/);
      if (line.startsWith("|") && ALIGN_ROW.test(lines[i + 1] || "") && lines[i + 1].includes("-")) {
        flush();
        items = null;
        let end = i + 2;
        while (end < lines.length && lines[end].startsWith("|")) end += 1;
        fragment.append(table(lines.slice(i, end)));
        i = end - 1;
      } else if (heading) {
        flush();
        items = null;
        const h = node(heading[1].length >= 4 ? "h4" : "h3", "admin-report-heading");
        h.append(inline(heading[2]));
        fragment.append(h);
      } else if (item) {
        flush();
        if (!items) {
          items = node("ul");
          fragment.append(items);
        }
        const li = node("li");
        li.append(inline(item[1]));
        items.append(li);
      } else if (line === "") {
        flush();
        items = null;
      } else {
        items = null;
        paragraph.push(line);
      }
    }
    flush();
    return fragment;
  }

  function renderReports() {
    const target = $("admin-reports");
    const reports = saved("reports");
    if (!target) return;
    if (reports === null) return fill("admin-reports", null);
    // One card per report: its time is the title; only the newest is open.
    const items = list(reports).map((report, index) => {
      const li = node("li", "admin-report");
      const details = node("details", "admin-report-card");
      details.open = index === 0;
      const summary = node("summary", "admin-report-head");
      const t = time(report.created_at);
      const stamp = t
        ? new Date(t).toLocaleString(undefined, { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })
        : "Report";
      summary.append(node("strong", null, stamp), " · ", when(report.created_at));
      const body = node("div", "admin-report-body");
      const source = node("p", "admin-meta");
      source.append(link(report.url, "Open on GitHub"));
      body.append(markdown(text(report.body)), source);
      details.append(summary, body);
      li.append(details);
      return li;
    });
    fill("admin-reports", items, "No reports in the last two days.");
  }

  function renderAll() {
    renderReports();
    renderBuild();
    renderPrs();
    renderMerged();
    const ci = saved("ci");
    renderRuns("admin-ci", ci === null ? null : list(ci).filter((r) => r.event === "push" && r.branch === "main"));
    const release = saved("release");
    renderRuns("admin-release", release === null ? null : list(release));
    renderIssues();
  }

  // ---------- Scheduling ----------

  const lastRun = (tier) => Number(load(`last:${tier}`, 0)) || 0;

  function clock(ms) {
    return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  }

  function countdown(ms) {
    const s = Math.max(0, Math.ceil(ms / 1000));
    return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  }

  // When the next automatic refresh happens: the next tier due, no earlier
  // than the budget and any rate-limit pause allow.
  function nextDue() {
    const fast = Math.max(lastRun("fast") + FAST_MS, budgetFreeAt(FAST.length));
    const slow = Math.max(lastRun("slow") + SLOW_MS, budgetFreeAt(SLOW.length));
    return Math.max(Math.min(fast, slow), pausedUntil());
  }

  let running = false;
  let lastOutcome = "";

  function showStatus() {
    const parts = [];
    if (lastOutcome) parts.push(lastOutcome);
    const now = Date.now();
    if (pausedUntil() > now) parts.push(`paused until ${clock(pausedUntil())} (GitHub’s limit)`);
    else if (!running) parts.push(`next refresh in ${countdown(nextDue() - now)}`);
    parts.push(`${budgetLeft()} of ${BUDGET} requests left this hour`);
    if (remaining !== null) parts.push(`GitHub: ${remaining} left for this network`);
    statusLine.textContent = parts.join(" · ");
    // The button spends the fast tier's requests: only when the budget has them.
    const wait = Math.max(budgetFreeAt(FAST.length), pausedUntil()) - now;
    refreshButton.disabled = running || wait > 0;
    refreshButton.textContent = wait > 0 ? `Refresh (${countdown(wait)})` : "Refresh";
  }

  async function refresh(manual) {
    if (running || pausedUntil() > Date.now()) return;
    running = true;
    errors = new Set();
    remaining = null;
    showStatus();
    const now = Date.now();
    try {
      const fastDue = manual || now - lastRun("fast") >= FAST_MS;
      const slowDue = now - lastRun("slow") >= SLOW_MS;
      if (fastDue && budgetLeft() >= FAST.length) {
        await Promise.all(FAST.map(refreshEndpoint));
        save("last:fast", Date.now());
        await refreshReviews();
      }
      if (slowDue && budgetLeft() >= SLOW.length) {
        await Promise.all(SLOW.map(refreshEndpoint));
        save("last:slow", Date.now());
      }
    } finally {
      running = false;
    }
    renderAll();
    if (errors.size > 0) {
      const times = Object.keys(ENDPOINTS)
        .map((key) => load(`data:${key}`, null))
        .filter(Boolean)
        .map((entry) => entry.savedAt)
        .filter(Number.isFinite);
      const savedNote =
        times.length === 0 ? "Nothing is saved in this browser yet." : `Showing what was saved by ${clock(Math.min(...times))}.`;
      errorLine.hidden = false;
      errorLine.textContent = `${[...errors].join("; ")}. ${savedNote}`;
      lastOutcome = `Tried at ${clock(Date.now())}`;
    } else {
      errorLine.hidden = true;
      errorLine.textContent = "";
      lastOutcome = `Updated at ${clock(Date.now())}`;
    }
    showStatus();
  }

  // Forget keys from older versions of this page (whole raw responses).
  try {
    const keep = new Set(["spent", "pausedUntil", "reviews", "last:fast", "last:slow"]);
    Object.keys(ENDPOINTS).forEach((key) => keep.add(`data:${key}`));
    for (let i = localStorage.length - 1; i >= 0; i -= 1) {
      const key = localStorage.key(i);
      if (key && key.startsWith(PREFIX) && !keep.has(key.slice(PREFIX.length))) localStorage.removeItem(key);
    }
  } catch (error) {
    // Storage blocked: nothing to clean.
  }

  refreshButton.addEventListener("click", () => refresh(true));

  // Once a second while visible: update the countdown, refresh when due.
  let ticker = null;
  function tick() {
    if (!running && Date.now() >= nextDue()) refresh(false);
    else showStatus();
  }
  function start() {
    clearInterval(ticker);
    if (document.hidden) return;
    ticker = setInterval(tick, 1000);
    tick();
  }
  document.addEventListener("visibilitychange", start);

  // Show what's saved at once, then refresh whatever is due.
  renderAll();
  start();
})();
