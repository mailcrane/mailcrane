// DOM test for static/js/admin-data.js (#689), with a tiny local DOM shim
// instead of jsdom (a new dependency is the maintainer's call). Run by
// tests/test_admin_page.py, or directly: node --test tests/admin-data.test.js
"use strict";

const test = require("node:test");
const assert = require("node:assert");
const path = require("node:path");

// ---------- The shim: just what admin-data.js uses ----------

class Element {
  constructor(tag, ns) {
    this.tagName = tag;
    this.namespaceURI = ns || "http://www.w3.org/1999/xhtml";
    this.children = [];
    this.attributes = {};
    this.listeners = {};
    this.className = "";
    this.hidden = false;
    this.value = "";
    this._text = "";
  }
  set textContent(value) {
    this.children = [];
    this._text = String(value);
  }
  get textContent() {
    return this._text + this.children.map((c) => c.textContent).join("");
  }
  set innerHTML(_value) {
    throw new Error("innerHTML must never be used");
  }
  setAttribute(name, value) {
    this.attributes[name] = String(value);
  }
  getAttribute(name) {
    return this.attributes[name];
  }
  append(...nodes) {
    // Strings become text nodes, as in the DOM.
    nodes.forEach((n) => this.children.push(typeof n === "string" ? new Text(n) : n));
  }
  replaceChildren(...nodes) {
    this._text = "";
    this.children = [...nodes];
  }
  addEventListener(type, handler) {
    (this.listeners[type] = this.listeners[type] || []).push(handler);
  }
  fire(type) {
    (this.listeners[type] || []).forEach((h) => h({ type }));
  }
  *walk() {
    yield this;
    for (const child of this.children) yield* child.walk();
  }
  findAll(predicate) {
    return [...this.walk()].filter(predicate);
  }
}

class Text extends Element {
  constructor(text) {
    super("#text");
    this._text = String(text);
  }
}

function makeDocument(ids) {
  const roots = Object.fromEntries(ids.map((id) => [id, new Element("div")]));
  return {
    roots,
    createElement: (tag) => new Element(tag),
    createElementNS: (ns, tag) => new Element(tag, ns),
    createTextNode: (text) => new Text(text),
    createDocumentFragment: () => new Element("#fragment"),
    getElementById: (id) => roots[id] || null,
  };
}

const AdminData = require(path.join(__dirname, "..", "static", "js", "admin-data.js"));

const NOW = Date.parse("2026-11-29T12:00:00Z");
const XSS = "<img src=x onerror=alert(1)>";

function fixture() {
  return {
    schema: 1,
    needs_human: [
      { number: 11, title: XSS, kind: "pr", label: "needs-decision", since: "2026-11-29T09:00:00Z" },
      { number: 10, title: "Pick the app name", kind: "issue", label: "needs-human", since: "2026-11-27T12:00:00Z" },
    ],
    needs_lead: [],
    merged: {
      today: 2,
      hours_today: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
      days: [
        { date: "2026-11-23", count: 0 },
        { date: "2026-11-24", count: 5 },
        { date: "2026-11-25", count: 3 },
        { date: "2026-11-26", count: 1 },
        { date: "2026-11-27", count: 0 },
        { date: "2026-11-28", count: 4 },
        { date: "2026-11-29", count: 2 },
      ],
      open_to_merge_minutes: { median: 90, p90: 600, count: 3 },
    },
    ci: {
      runs: 3,
      failure_rate: 0.333,
      median_minutes: 20,
      main_latest: { sha: "b".repeat(40), conclusion: "failure", at: "2026-11-29T11:30:00Z", first_failed_step: "test: cargo test" },
    },
    rules: [
      { number: 105, title: "Dequeue to hold back a queued PR", date: "2026-11-29T04:20:49Z" },
      ...Array.from({ length: 14 }, (_, i) => ({ number: 104 - i, title: `Rule ${104 - i}`, date: null })),
    ],
    reports: [],
    dropped: 1,
    errors: [],
    generated_at: "2026-11-29T11:54:00Z",
    website_sha: "a".repeat(40),
    main_inputs: null,
    input_hash: "0".repeat(64),
  };
}

const IDS = ["admin-needs", "admin-cards", "admin-exit", "admin-throughput", "admin-rules", "admin-reports"];

function rendered(data, now = NOW, fetcher) {
  const doc = makeDocument(IDS);
  AdminData.render(doc, data, now, fetcher);
  return doc;
}

const report = (id, date, body) => ({ id, date, body: body || `**mailbot.lead: report ${id}**
All fine.` });

test("a hostile title is shown as text, never as an element", () => {
  const doc = rendered(fixture());
  const needs = doc.roots["admin-needs"];
  assert.ok(needs.textContent.includes(XSS));
  for (const root of Object.values(doc.roots)) {
    assert.strictEqual(root.findAll((e) => e.tagName === "img").length, 0);
  }
});

test("links are built only from validated numbers", () => {
  const data = fixture();
  data.needs_human.push({ number: "javascript:alert(1)", title: "bad", kind: "pr", label: "needs-human", since: null });
  const doc = rendered(data);
  const links = doc.roots["admin-needs"].findAll((e) => e.tagName === "a").map((a) => a.href);
  assert.deepStrictEqual(links, [
    "https://github.com/mailcrane/mailcrane/pull/11",
    "https://github.com/mailcrane/mailcrane/issues/10",
  ]);
});

test("needs rows: newest first, 5 shown, the rest behind a toggle", () => {
  const data = fixture();
  data.needs_human = Array.from({ length: 8 }, (_, i) => ({
    number: 100 + i, title: `Item ${i}`, kind: "issue", label: "needs-human",
    since: new Date(NOW - (i + 1) * 3600000).toISOString().replace(".000", ""),
  })).reverse(); // oldest first, as the data file has them
  const root = rendered(data).roots["admin-needs"];
  const lists = root.findAll((e) => e.tagName === "ul");
  const items = lists[0].children;
  assert.strictEqual(items[0].textContent.includes("#100"), true); // newest: 1 h
  assert.deepStrictEqual(items.map((li) => li.hidden), [false, false, false, false, false, true, true, true]);
  const toggle = root.findAll((e) => e.tagName === "button")[0];
  assert.strictEqual(toggle.textContent, "Show 3 more");
  toggle.fire("click");
  assert.ok(items.every((li) => !li.hidden));
  assert.strictEqual(toggle.textContent, "Show fewer");
  toggle.fire("click");
  assert.strictEqual(items[7].hidden, true);
});

test("needs rows show the label's age, and empty groups say so", () => {
  const text = rendered(fixture()).roots["admin-needs"].textContent;
  assert.ok(text.includes("3 h"), text);
  assert.ok(text.includes("2 days"), text);
  assert.ok(text.includes("Nothing waits for the lead."));
  assert.ok(text.includes("#852"));
});

test("cards: merges, latency, CI with the failed step, data age", () => {
  const text = rendered(fixture()).roots["admin-cards"].textContent;
  assert.ok(text.includes("Merged today2"), text);
  assert.ok(text.includes("median 90 min"), text);
  assert.ok(text.includes("p90 10.0 h"), text);
  assert.ok(text.includes("33 % failed of 3 runs"), text);
  assert.ok(text.includes("failing test: cargo test"), text);
  assert.ok(text.includes("6 min old"), text);
  assert.ok(text.includes("1 item(s) hidden"), text);
});

test("the data age turns amber after 30 minutes and red after 60", () => {
  // The data-age card is the last card.
  const tones = (minutes) => {
    const cards = rendered(fixture(), Date.parse("2026-11-29T11:54:00Z") + minutes * 60000).roots["admin-cards"].children;
    return cards[cards.length - 1].className;
  };
  assert.strictEqual(tones(10), "admin-stat-card");
  assert.strictEqual(tones(45), "admin-stat-card admin-stat-warn");
  assert.strictEqual(tones(90), "admin-stat-card admin-stat-fail");
});

test("errors from the build are listed", () => {
  const data = fixture();
  data.errors = ["ci: RuntimeError"];
  data.ci = null;
  const text = rendered(data).roots["admin-cards"].textContent;
  assert.ok(text.includes("Error: ci: RuntimeError"));
});

test("charts are SVG with a text summary", () => {
  const doc = rendered(fixture());
  const svgs = [...Object.values(doc.roots)].flatMap((r) => r.findAll((e) => e.tagName === "svg"));
  assert.strictEqual(svgs.length, 2);
  assert.ok(svgs.every((s) => s.namespaceURI === "http://www.w3.org/2000/svg"));
  assert.ok(svgs[0].getAttribute("aria-label").includes("2026-11-24: 5"));
  assert.strictEqual(svgs[1].findAll((e) => e.tagName === "rect").length, 24);
});

test("rules: the latest 10, then all with a search", () => {
  const root = rendered(fixture()).roots["admin-rules"];
  const [latest, toggle, all] = root.children;
  assert.strictEqual(latest.children.length, 10);
  assert.ok(latest.textContent.startsWith("105. Dequeue"));
  assert.strictEqual(all.hidden, true);
  toggle.fire("click");
  assert.strictEqual(all.hidden, false);
  const [search, count, list] = all.children;
  assert.strictEqual(list.children.length, 15);
  search.value = "dequeue queued";
  search.fire("input");
  assert.strictEqual(list.children.length, 1);
  assert.strictEqual(count.textContent, "1 of 15 rules");
});

test("missing sections say they aren't available", () => {
  const data = fixture();
  data.rules = null;
  data.merged = null;
  data.needs_human = null;
  const doc = rendered(data);
  assert.ok(doc.roots["admin-rules"].textContent.includes("Not available"));
  assert.ok(doc.roots["admin-throughput"].textContent.includes("Not available"));
  assert.ok(doc.roots["admin-needs"].textContent.includes("Not available"));
});

test("a failed load shows an error instead of throwing", async () => {
  const doc = makeDocument(IDS);
  await AdminData.load(doc, async () => ({ ok: false, status: 404 }));
  assert.ok(doc.roots["admin-cards"].textContent.includes("HTTP 404"));
  await AdminData.load(doc, async () => ({ ok: true, json: async () => null }));
  assert.ok(doc.roots["admin-cards"].textContent.includes("couldn't be loaded"));
});

// ---------- Reports (#660) ----------

const REPORT_BODY = [
  "**mailbot.lead: report, 2026-11-29 06:00 UTC (hourly)**",
  "",
  "### Headline",
  "7 merges, see #874 and [the board](https://github.com/mailcrane/mailcrane/projects) or [bad](javascript:alert(1)).",
  "",
  "| Metric | Better | Before | After |",
  "|---|---|---|---|",
  "| Disk free | ↑better | 50 GB | 63 GB ▲ |",
  "",
  "- one `code` item",
  "- " + XSS,
].join("\n");

test("reports: grouped by day, the newest open, Markdown as DOM nodes only", () => {
  const data = fixture();
  data.reports = [
    report(3, "2026-11-29T06:00:00Z", REPORT_BODY),
    report(2, "2026-11-29T05:00:00Z"),
    report(1, "2026-11-28T23:00:00Z"),
  ];
  const root = rendered(data).roots["admin-reports"];
  const headings = root.findAll((e) => e.tagName === "h3" && e.className === "admin-subhead").map((h) => h.textContent);
  assert.deepStrictEqual(headings, ["2026-11-29 (UTC)", "2026-11-28 (UTC)"]);
  const cards = root.findAll((e) => e.tagName === "details");
  assert.deepStrictEqual(cards.map((c) => c.open), [true, false, false]);
  assert.ok(cards[0].textContent.startsWith("06:00 UTC"));
  // The table, the trend marker, the list and the heading are built; no HTML from the body.
  assert.strictEqual(cards[0].findAll((e) => e.tagName === "table").length, 1);
  assert.strictEqual(cards[0].findAll((e) => e.className.startsWith("admin-trend admin-trend-good")).length, 1);
  assert.strictEqual(cards[0].findAll((e) => e.tagName === "h3" && e.className === "admin-report-heading").length, 1);
  assert.ok(cards[0].textContent.includes(XSS));
  assert.strictEqual(root.findAll((e) => e.tagName === "img").length, 0);
  // Links: http(s) and #123 only; javascript: stays text; the source link uses the comment id.
  const hrefs = cards[0].findAll((e) => e.tagName === "a").map((a) => a.href);
  assert.deepStrictEqual(hrefs, [
    "https://github.com/mailcrane/mailcrane/issues/874",
    "https://github.com/mailcrane/mailcrane/projects",
    "https://github.com/mailcrane/mailcrane/issues/561#issuecomment-3",
  ]);
  assert.ok(cards[0].textContent.includes("bad"));
});

test("reports: a report without a valid id gets no source link", () => {
  const data = fixture();
  data.reports = [{ id: "x", date: "2026-11-29T06:00:00Z", body: "**mailbot.lead: report** ok" }];
  const root = rendered(data).roots["admin-reports"];
  assert.strictEqual(root.findAll((e) => e.tagName === "a").length, 0);
});

test("reports: Load older adds three more days at a time from admin-reports.json", async () => {
  const data = fixture();
  data.reports = [report(10, "2026-11-29T06:00:00Z")];
  const archive = [
    report(10, "2026-11-29T06:00:00Z"),
    report(9, "2026-11-28T12:00:00Z"),
    report(8, "2026-11-28T11:00:00Z"),
    report(7, "2026-11-27T12:00:00Z"),
    report(6, "2026-11-26T12:00:00Z"),
    report(5, "2026-11-25T12:00:00Z"),
  ];
  const asked = [];
  const fetcher = async (url) => {
    asked.push(url);
    return { ok: true, json: async () => ({ schema: 1, generated_at: "2026-11-29T06:00:00Z", reports: archive }) };
  };
  const root = rendered(data, NOW, fetcher).roots["admin-reports"];
  const [, more, status] = root.children;
  await more.listeners.click[0]();
  let ids = root.findAll((e) => e.tagName === "details").map((d) => d.textContent.match(/report (\d+)/)[1]);
  assert.deepStrictEqual(ids, ["10", "9", "8", "7", "6"]); // 28th, 27th and 26th: three days
  assert.strictEqual(status.textContent, "1 older report(s) left.");
  await more.listeners.click[0]();
  ids = root.findAll((e) => e.tagName === "details").map((d) => d.textContent.match(/report (\d+)/)[1]);
  assert.deepStrictEqual(ids, ["10", "9", "8", "7", "6", "5"]);
  assert.strictEqual(status.textContent, "No older reports.");
  assert.strictEqual(more.hidden, true);
  assert.deepStrictEqual(asked, ["/admin-reports.json"]); // fetched once
});

test("reports: a failed archive load says so", async () => {
  const data = fixture();
  data.reports = [report(1, "2026-11-29T06:00:00Z")];
  const root = rendered(data, NOW, async () => ({ ok: false, status: 404 })).roots["admin-reports"];
  const [, more, status] = root.children;
  await more.listeners.click[0]();
  assert.ok(status.textContent.includes("HTTP 404"));
  assert.strictEqual(more.disabled, false);
});

test("reports: none, or not in this build", () => {
  const data = fixture();
  data.reports = [];
  assert.ok(rendered(data).roots["admin-reports"].textContent.includes("No reports yet."));
  data.reports = null;
  assert.ok(rendered(data).roots["admin-reports"].textContent.includes("Not available"));
});

// ---------- Exit criteria (#689, the lead's decision) ----------

test("exit criteria: each against its target, with met or missed", () => {
  const data = fixture();
  data.exit = {
    hours: 24, since: "2026-11-28T21:29:00Z", lead_wait_median: 0.5, lead_wait_p90: 2.5, lead_wait_count: 40,
    lead_wait_worst: [{ number: 884, minutes: 12 }, { number: "x", minutes: 9 }, { number: 873, minutes: 4 }],
    cleared_to_merged_p90: 51.1, cleared_to_merged_count: 60,
  };
  data.ci.failure_rate = 0.04;
  const rows = rendered(data).roots["admin-exit"].children[0].children;
  const texts = rows.map((r) => r.textContent);
  assert.ok(texts[0].includes("Lead wait, p90: 3 min") && texts[0].includes("met") && texts[0].includes("< 5 min"), texts[0]);
  assert.ok(texts[0].includes("40 PRs since 21:29 UTC 2026-11-28"), texts[0]);
  assert.ok(texts[0].includes("Median 1 min.") && texts[0].includes("Slowest: #884 12 min, #873 4 min."), texts[0]);
  assert.ok(texts[0].includes("for Android, QA passed"), texts[0]);
  assert.ok(texts[1].includes("51 min") && texts[1].includes("missed") && texts[1].includes("≤ 30 min"), texts[1]);
  assert.ok(texts[2].includes("4 %") && texts[2].includes("met") && texts[2].includes("can't tell avoidable"), texts[2]);
  assert.ok(texts[3].includes("no data") && texts[3].includes("pipeline data"), texts[3]);
});

test("exit criteria: PRs stuck over 15 min come from the pipeline data", () => {
  const data = fixture();
  data.exit = null;
  data.pipeline = { columns: [], stuck: [1210, "x", 1208] };
  const text = rendered(data).roots["admin-exit"].children[0].children.map((r) => r.textContent).join(" | ");
  assert.ok(text.includes("Conflicts or ejections waiting over 15 min: 2") && text.includes("missed") && text.includes("#1210, #1208"), text);
  data.pipeline = { columns: [], stuck: [] };
  const clear = rendered(data).roots["admin-exit"].children[0].children.map((r) => r.textContent).join(" | ");
  assert.ok(clear.includes("min: 0") && clear.includes("None at the last sweep."), clear);
});

test("exit criteria: missing data says so instead of claiming a pass", () => {
  const data = fixture();
  data.exit = null;
  data.ci = null;
  const text = rendered(data).roots["admin-exit"].textContent;
  assert.ok(text.includes("Lead wait: not available"));
  const ci = rendered(data).roots["admin-exit"].children[0].children[1].textContent;
  assert.ok(ci.startsWith("Real CI failures: –") && ci.includes("no data"), ci);
  assert.ok(!text.includes("met"), text);
});
