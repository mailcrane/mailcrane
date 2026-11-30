// /admin's data sections (#689): rendered from /admin-data.json, which the
// website build generates from an allow-list of public fields
// (scripts/update_admin.py, data/admin-schema.json). No GitHub calls here.
//
// - Every string reaches the page through textContent, never innerHTML.
//   Titles come from anyone's issue or PR, so they're treated as text only.
// - Links are built only from validated issue and PR numbers.
// - Charts are inline SVG built with DOM calls; no chart library.
// - The lead's reports come from here too (#660): the newest in /admin-data.json,
//   every one in /admin-reports.json, fetched only for "Load older".
// - The live sections (downloads, PRs, CI runs, release, issues) are admin.js.
"use strict";

const AdminData = (() => {
  const REPO = "https://github.com/mailcrane/mailcrane";
  const SVG = "http://www.w3.org/2000/svg";
  const STALE_MINUTES = 30;
  const DEAD_MINUTES = 60;
  const RULES_SHOWN = 10;
  const NEEDS_SHOWN = 5;
  const REPORTS_ISSUE = 561;
  // Where a report may live: the owner report's tracker (#1070) and the older one.
  const REPORT_ISSUES = [1069, 561];
  // Days of older reports added per "Load older" click (#660).
  const OLDER_DAYS = 3;
  // The exit criteria and their targets: the lead's decision on #689 (08:04), matching the coach's.
  const LEAD_WAIT_TARGET = 5;
  const CLEARED_TO_MERGED_TARGET = 30;
  const CI_FAILURE_TARGET = 0.05;

  function el(doc, tag, className, content) {
    const element = doc.createElement(tag);
    if (className) element.className = className;
    if (content !== undefined && content !== null) element.textContent = String(content);
    return element;
  }

  function svgEl(doc, tag, attributes) {
    const element = doc.createElementNS(SVG, tag);
    Object.entries(attributes || {}).forEach(([name, value]) => element.setAttribute(name, String(value)));
    return element;
  }

  const isNumber = (value) => typeof value === "number" && Number.isFinite(value);
  const isCount = (value) => Number.isInteger(value) && value >= 0;

  function itemLink(doc, item) {
    // Only a validated number becomes a URL; the title is text.
    const number = Number.isInteger(item.number) && item.number > 0 ? item.number : null;
    const title = typeof item.title === "string" ? item.title : "";
    const wrap = el(doc, "span", "admin-title");
    if (number === null) {
      wrap.append(el(doc, "span", null, title));
      return wrap;
    }
    const a = el(doc, "a", null, `#${number}`);
    a.href = `${REPO}/${item.kind === "pr" ? "pull" : "issues"}/${number}`;
    a.rel = "noreferrer";
    wrap.append(a, el(doc, "span", null, ` ${title}`));
    return wrap;
  }

  function minutesSince(iso, now) {
    const t = typeof iso === "string" ? Date.parse(iso) : NaN;
    return Number.isNaN(t) ? null : Math.max(0, Math.round((now - t) / 60000));
  }

  function age(minutes) {
    if (minutes === null) return "unknown";
    if (minutes < 60) return `${minutes} min`;
    if (minutes < 48 * 60) return `${Math.round(minutes / 60)} h`;
    return `${Math.round(minutes / 1440)} days`;
  }

  function duration(minutes) {
    if (!isNumber(minutes)) return "–";
    return minutes < 120 ? `${Math.round(minutes)} min` : `${(minutes / 60).toFixed(1)} h`;
  }

  const pill = (doc, label, tone) => el(doc, "span", `admin-pill admin-pill-${tone}`, label);

  function card(doc, title, value, detail, tone) {
    const box = el(doc, "div", `admin-stat-card${tone ? ` admin-stat-${tone}` : ""}`);
    box.append(el(doc, "p", "admin-stat-title", title), el(doc, "p", "admin-stat-value", value));
    if (detail) box.append(detail);
    return box;
  }

  // Bars for a list of counts, with a text summary for screen readers.
  function bars(doc, counts, label, width, height) {
    const values = counts.map((c) => (isCount(c) ? c : 0));
    const top = Math.max(1, ...values);
    const gap = 2;
    const bar = Math.max(1, (width - gap * (values.length - 1)) / values.length);
    const svg = svgEl(doc, "svg", {
      viewBox: `0 0 ${width} ${height}`,
      width,
      height,
      role: "img",
      class: "admin-bars",
    });
    svg.setAttribute("aria-label", label);
    values.forEach((value, i) => {
      const h = value === 0 ? 1 : Math.max(2, Math.round((value / top) * (height - 2)));
      svg.append(svgEl(doc, "rect", { x: (i * (bar + gap)).toFixed(1), y: height - h, width: bar.toFixed(1), height: h, rx: 1 }));
    });
    return svg;
  }

  // ---------- Reports: a small Markdown subset, DOM nodes only ----------
  // Moved from admin.js (#562, #695) unchanged, apart from taking the document
  // as `doc`: paragraphs, lists, headings, pipe tables with trend markers,
  // bold, code and links, built with DOM nodes, so no HTML from a comment
  // ever reaches the page.
  function markdownFor(doc) {
    const node = (tag, className, content) => el(doc, tag, className, content);

    // A link in a report: http(s) URLs only, opened without a referrer or a
    // handle back to this page. Anything else stays text.
    function reportLink(href, content) {
      if (typeof href !== "string" || !/^https?:\/\/[^\s]+$/.test(href)) return doc.createTextNode(content);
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
      const fragment = doc.createDocumentFragment();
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
      const fragment = doc.createDocumentFragment();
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
      const fragment = doc.createDocumentFragment();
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
    return markdown;
  }

  // ---------- Sections ----------

  function needsList(doc, rows, now, emptyText) {
    if (rows === null || rows === undefined) return el(doc, "p", "admin-empty", "Not available in this build.");
    if (!Array.isArray(rows) || rows.length === 0) return el(doc, "p", "admin-empty", emptyText);
    // Newest label first: long-standing items sink, so what just started waiting is on top.
    const sorted = [...rows].sort((a, b) => (minutesSince(a.since, now) ?? 1e12) - (minutesSince(b.since, now) ?? 1e12));
    const wrap = el(doc, "div");
    const ul = el(doc, "ul", "admin-list");
    const items = [];
    sorted.forEach((row, i) => {
      const li = el(doc, "li", "admin-row");
      const badges = el(doc, "span", "admin-badges");
      const minutes = minutesSince(row.since, now);
      badges.append(pill(doc, String(row.label || ""), "neutral"), el(doc, "span", "admin-muted", age(minutes)));
      li.append(itemLink(doc, row), badges);
      li.hidden = i >= NEEDS_SHOWN;
      items.push(li);
      ul.append(li);
    });
    wrap.append(ul);
    if (sorted.length > NEEDS_SHOWN) {
      const more = sorted.length - NEEDS_SHOWN;
      const toggle = el(doc, "button", "button button-small button-outline", `Show ${more} more`);
      toggle.type = "button";
      let expanded = false;
      toggle.addEventListener("click", () => {
        expanded = !expanded;
        // A plain array: a browser's ul.children is an HTMLCollection, with no forEach.
        items.forEach((li, i) => {
          if (i >= NEEDS_SHOWN) li.hidden = !expanded;
        });
        toggle.textContent = expanded ? "Show fewer" : `Show ${more} more`;
      });
      wrap.append(toggle);
    }
    return wrap;
  }

  function renderNeeds(doc, data, now) {
    const target = doc.getElementById("admin-needs");
    if (!target) return;
    target.replaceChildren(
      el(doc, "h3", "admin-subhead", "Needs Alex"),
      needsList(doc, data.needs_human, now, "Nothing waits for Alex."),
      el(doc, "h3", "admin-subhead", "Needs the lead"),
      needsList(doc, data.needs_lead, now, "Nothing waits for the lead."),
      el(doc, "h3", "admin-subhead", "Blocked pull requests"),
      el(doc, "p", "admin-empty", "Comes with the pipeline board (#852)."),
    );
  }

  function renderCards(doc, data, now) {
    const target = doc.getElementById("admin-cards");
    if (!target) return;
    const cards = [];
    const merged = data.merged;
    if (merged && isCount(merged.today)) {
      const days = Array.isArray(merged.days) ? merged.days : [];
      const counts = days.map((d) => d && d.count);
      const summary = days.map((d) => `${d && d.date}: ${d && d.count}`).join(", ");
      cards.push(card(doc, "Merged today", String(merged.today), bars(doc, counts, `Merges per day, last 7 days: ${summary}`, 112, 28)));
      const latency = merged.open_to_merge_minutes || {};
      cards.push(card(doc, "Open to merge", `median ${duration(latency.median)}`, el(doc, "p", "admin-meta", `p90 ${duration(latency.p90)}, ${isCount(latency.count) ? latency.count : 0} PRs in 7 days`)));
    } else {
      cards.push(card(doc, "Merged today", "–", el(doc, "p", "admin-meta", "Not available in this build.")));
    }
    const ci = data.ci;
    if (ci) {
      const rate = isNumber(ci.failure_rate) ? `${Math.round(ci.failure_rate * 100)} % failed` : "no runs";
      const detail = el(doc, "div", "admin-meta");
      detail.append(el(doc, "span", null, `${rate} of ${isCount(ci.runs) ? ci.runs : 0} runs in 24 h. main: `));
      const latest = ci.main_latest;
      if (latest && latest.conclusion === "failure") {
        detail.append(pill(doc, "failing", "fail"));
        if (latest.first_failed_step) detail.append(el(doc, "span", null, ` ${latest.first_failed_step}`));
      } else if (latest && latest.conclusion === "success") {
        detail.append(pill(doc, "passing", "ok"));
      } else {
        detail.append(pill(doc, "unknown", "neutral"));
      }
      cards.push(card(doc, "CI, median run", duration(ci.median_minutes), detail));
    }
    const minutes = minutesSince(data.generated_at, now);
    const tone = minutes === null || minutes > DEAD_MINUTES ? "fail" : minutes > STALE_MINUTES ? "warn" : null;
    const notes = el(doc, "div", "admin-meta");
    const errors = Array.isArray(data.errors) ? data.errors : [];
    if (tone) notes.append(el(doc, "p", null, "The data job may have failed: this is older than it should be."));
    errors.forEach((e) => notes.append(el(doc, "p", null, `Error: ${e}`)));
    if (isCount(data.dropped) && data.dropped > 0) notes.append(el(doc, "p", null, `${data.dropped} item(s) hidden: they looked like private data.`));
    cards.push(card(doc, "Data age", minutes === null ? "unknown" : `${age(minutes)} old`, notes, tone));
    target.replaceChildren(...cards);
  }

  // Open PRs with a conflict or a merge-queue ejection and no activity for over 15 minutes: from pr-sweep's
  // rows through the pipeline data, so a build without them shows no data, not a pass.
  function stuckCriterion(doc, data) {
    const name = "Conflicts or ejections waiting over 15 min:";
    const stuck = data.pipeline && Array.isArray(data.pipeline.stuck) ? data.pipeline.stuck.filter(Number.isInteger) : null;
    if (stuck === null) return criterion(doc, name, "–", "0", null, "Needs the pipeline data, which this build doesn't have.");
    return criterion(doc, name, String(stuck.length), "0", stuck.length === 0,
      stuck.length ? `PRs ${stuck.map((n) => `#${n}`).join(", ")}.` : "None at the last sweep.");
  }

  function criterion(doc, name, value, target, met, note) {
    const li = el(doc, "li", "admin-row");
    const title = el(doc, "span", "admin-title");
    title.append(el(doc, "strong", null, name), el(doc, "span", null, ` ${value}`));
    if (note) title.append(el(doc, "span", "admin-meta admin-block", note));
    const badges = el(doc, "span", "admin-badges");
    badges.append(
      met === null ? pill(doc, "no data", "neutral") : pill(doc, met ? "met" : "missed", met ? "ok" : "fail"),
      el(doc, "span", "admin-muted", `target ${target}`),
    );
    li.append(title, badges);
    return li;
  }

  // Ready means cleared, green and, for an Android PR, QA passed: the definition shared with the
  // coach's reports. Median and the slowest PRs, so a p90 can be traced to its cause.
  function leadWaitNote(exit, hours) {
    const count = isCount(exit.lead_wait_count) ? exit.lead_wait_count : 0;
    const since = typeof exit.since === "string" ? ` since ${exit.since.slice(11, 16)} UTC ${exit.since.slice(0, 10)}` : ` in ${hours} h`;
    let note = `From ready (cleared, green and, for Android, QA passed) to queued: ${count} PRs${since}.`;
    if (isNumber(exit.lead_wait_median)) note += ` Median ${duration(exit.lead_wait_median)}.`;
    const worst = Array.isArray(exit.lead_wait_worst)
      ? exit.lead_wait_worst.filter((w) => w && Number.isInteger(w.number) && w.number > 0 && isNumber(w.minutes))
      : [];
    if (worst.length) note += ` Slowest: ${worst.map((w) => `#${w.number} ${duration(w.minutes)}`).join(", ")}.`;
    return note;
  }

  function renderExit(doc, data) {
    const target = doc.getElementById("admin-exit");
    if (!target) return;
    const exit = data.exit;
    const ul = el(doc, "ul", "admin-list");
    if (exit) {
      const hours = isCount(exit.hours) ? exit.hours : 24;
      const wait = isNumber(exit.lead_wait_p90) ? exit.lead_wait_p90 : null;
      const merge = isNumber(exit.cleared_to_merged_p90) ? exit.cleared_to_merged_p90 : null;
      ul.append(
        criterion(doc, "Lead wait, p90:", duration(wait), `< ${LEAD_WAIT_TARGET} min`,
          wait === null ? null : wait < LEAD_WAIT_TARGET,
          leadWaitNote(exit, hours)),
        criterion(doc, "Cleared to merged, p90:", duration(merge), `≤ ${CLEARED_TO_MERGED_TARGET} min`,
          merge === null ? null : merge <= CLEARED_TO_MERGED_TARGET,
          `Includes the merge queue's CI, ${isCount(exit.cleared_to_merged_count) ? exit.cleared_to_merged_count : 0} PRs in ${hours} h.`),
      );
    } else {
      ul.append(el(doc, "li", "admin-row admin-empty", "Lead wait: not available in this build."));
    }
    const rate = data.ci && isNumber(data.ci.failure_rate) ? data.ci.failure_rate : null;
    ul.append(
      criterion(doc, "Real CI failures:", rate === null ? "–" : `${Math.round(rate * 100)} %`,
        `< ${Math.round(CI_FAILURE_TARGET * 100)} % avoidable`, rate === null ? null : rate < CI_FAILURE_TARGET,
        "The data can't tell avoidable failures from real ones yet, so this counts every failure in 24 h (rule 97)."),
      stuckCriterion(doc, data),
    );
    target.replaceChildren(ul);
  }

  // The pipeline board (#689): pr-sweep's open fleet PRs, by what each waits on, then today's merges.
  function renderPipeline(doc, data) {
    const target = doc.getElementById("admin-pipeline");
    if (!target) return;
    const columns = data.pipeline && Array.isArray(data.pipeline.columns) ? data.pipeline.columns : null;
    if (!columns) {
      target.replaceChildren(el(doc, "p", "admin-empty", "Not available in this build."));
      return;
    }
    const grid = el(doc, "div", "admin-pipeline");
    for (const column of columns) {
      if (!column || typeof column.title !== "string") continue;
      const box = el(doc, "div", "admin-pipeline-column");
      box.append(el(doc, "h3", null, `${column.title} (${isCount(column.count) ? column.count : 0})`));
      const ul = el(doc, "ul", "admin-list");
      for (const card of Array.isArray(column.cards) ? column.cards : []) {
        if (!card || !Number.isInteger(card.number) || typeof card.title !== "string") continue;
        const li = el(doc, "li", "admin-row");
        const a = el(doc, "a", null, `#${card.number} ${card.title}`);
        a.href = `${REPO}/pull/${card.number}`;
        a.rel = "noopener noreferrer";
        li.append(a);
        const bits = [];
        if (card.draft) bits.push("draft");
        if (card.base === "website") bits.push("website");
        if (isCount(card.age_min)) bits.push(card.age_min < 120 ? `${card.age_min} min since its push` : `${Math.round(card.age_min / 60)} h since its push`);
        for (const f of Array.isArray(card.flags) ? card.flags : []) if (typeof f === "string") bits.push(f);
        if (bits.length) li.append(el(doc, "span", "admin-meta", ` ${bits.join(" · ")}`));
        ul.append(li);
      }
      box.append(ul);
      grid.append(box);
    }
    const today = data.merged && Array.isArray(data.merged.hours_today) ? data.merged.hours_today.reduce((n, c) => n + (isCount(c) ? c : 0), 0) : null;
    const merged = el(doc, "div", "admin-pipeline-column");
    merged.append(el(doc, "h3", null, `Merged today (${today === null ? "–" : today})`));
    grid.append(merged);
    target.replaceChildren(grid);
  }

  // The Seats card (#689): each seat's items in progress or in review, from the boards.
  function renderSeats(doc, data) {
    const target = doc.getElementById("admin-seats");
    if (!target) return;
    const rows = data.seats && Array.isArray(data.seats.rows) ? data.seats.rows : null;
    if (!rows) {
      // A recorded "seats: …" error means the token was there but the read failed.
      const failed = Array.isArray(data.errors) && data.errors.some((e) => typeof e === "string" && e.startsWith("seats:"));
      target.replaceChildren(el(doc, "p", "admin-empty", failed
        ? "Board data couldn't be read in this build."
        : "Board data unavailable: this build has no token that can read the boards."));
      return;
    }
    if (!rows.length) {
      target.replaceChildren(el(doc, "p", "admin-empty", "No seat has an item in progress or in review."));
      return;
    }
    const ul = el(doc, "ul", "admin-list");
    for (const row of rows) {
      if (!row || typeof row.seat !== "string") continue;
      const li = el(doc, "li", "admin-row");
      const count = (n) => (isCount(n) ? n : 0);
      li.append(el(doc, "strong", null, row.seat), doc.createTextNode(`: ${count(row.in_progress)} in progress, ${count(row.in_review)} in review or QA`));
      const items = Array.isArray(row.items) ? row.items.filter((i) => i && Number.isInteger(i.number) && typeof i.title === "string") : [];
      if (items.length) {
        const sub = el(doc, "ul", "admin-list");
        for (const item of items) {
          const a = el(doc, "a", null, `#${item.number} ${item.title}`);
          a.href = `${REPO}/issues/${item.number}`;
          a.rel = "noopener noreferrer";
          const it = el(doc, "li", "admin-row");
          it.append(a);
          sub.append(it);
        }
        li.append(sub);
      }
      ul.append(li);
    }
    target.replaceChildren(ul);
  }

  // Alpha progress (#689): #917's tallies and the roadmap's columns. The M0–M6 bars return once the board's
  // Phase is filled (#1064).
  function renderAlpha(doc, data) {
    const target = doc.getElementById("admin-alpha");
    if (!target) return;
    const a = data.alpha;
    if (!a) {
      target.replaceChildren(el(doc, "p", "admin-empty", "Not available in this build."));
      return;
    }
    const count = (n) => (isCount(n) ? n : 0);
    const ul = el(doc, "ul", "admin-list");
    ul.append(el(doc, "li", "admin-row", `Alpha checklist (#917), fleet items: ${count(a.fleet_done)} of ${count(a.fleet_all)} done.`));
    ul.append(el(doc, "li", "admin-row", `Alpha checklist (#917), the maintainer's items: ${count(a.you_done)} of ${count(a.you_all)} done.`));
    const stale = Array.isArray(a.stale) ? a.stale.filter((n) => Number.isInteger(n)) : [];
    if (stale.length) ul.append(el(doc, "li", "admin-row", `Done but not ticked on #917: ${stale.map((n) => `#${n}`).join(", ")}.`));
    const columns = Array.isArray(a.columns) ? a.columns.filter((c) => c && typeof c.title === "string" && isCount(c.count)) : [];
    if (columns.length) ul.append(el(doc, "li", "admin-row", `Roadmap: ${columns.map((c) => `${c.title} ${c.count}`).join(", ")}.`));
    target.replaceChildren(ul, el(doc, "p", "admin-meta", "Milestone bars (M0 to M6) return once the board's Phase is filled in (#1064)."));
  }

  function renderThroughput(doc, data) {
    const target = doc.getElementById("admin-throughput");
    if (!target) return;
    const hours = data.merged && Array.isArray(data.merged.hours_today) ? data.merged.hours_today : null;
    if (!hours) {
      target.replaceChildren(el(doc, "p", "admin-empty", "Not available in this build."));
      return;
    }
    const busiest = hours.reduce((best, c, i) => (isCount(c) && c > hours[best] ? i : best), 0);
    target.replaceChildren(
      bars(doc, hours, `Merges per hour today (UTC): ${hours.map((c, i) => `${i}:00 ${c}`).join(", ")}`, 288, 48),
      el(doc, "p", "admin-meta", `Merges per hour today, UTC. Busiest: ${busiest}:00 with ${hours[busiest] || 0}.`),
    );
  }

  function ruleItem(doc, rule) {
    const li = el(doc, "li", "admin-row");
    li.append(el(doc, "span", "admin-title", `${Number.isInteger(rule.number) ? rule.number : "?"}. ${rule.title || ""}`));
    return li;
  }

  function renderRules(doc, data) {
    const target = doc.getElementById("admin-rules");
    if (!target) return;
    const rules = Array.isArray(data.rules) ? data.rules : null;
    if (!rules) {
      target.replaceChildren(el(doc, "p", "admin-empty", "Not available in this build."));
      return;
    }
    const latest = el(doc, "ul", "admin-list");
    rules.slice(0, RULES_SHOWN).forEach((rule) => latest.append(ruleItem(doc, rule)));
    const all = el(doc, "div", "admin-rules-all");
    all.hidden = true;
    const search = el(doc, "input", "admin-search");
    search.type = "search";
    search.placeholder = "Search the rules";
    search.setAttribute("aria-label", "Search the rules");
    const list = el(doc, "ul", "admin-list");
    const count = el(doc, "p", "admin-meta");
    const filter = () => {
      const words = String(search.value || "").toLowerCase().split(/\s+/).filter(Boolean);
      const shown = rules.filter((rule) => {
        const text = `${rule.number}. ${rule.title || ""}`.toLowerCase();
        return words.every((w) => text.includes(w));
      });
      list.replaceChildren(...shown.map((rule) => ruleItem(doc, rule)));
      count.textContent = `${shown.length} of ${rules.length} rules`;
    };
    search.addEventListener("input", filter);
    all.append(search, count, list);
    const toggle = el(doc, "button", "button button-small button-outline", `Show all ${rules.length} rules`);
    toggle.type = "button";
    toggle.addEventListener("click", () => {
      all.hidden = !all.hidden;
      toggle.textContent = all.hidden ? `Show all ${rules.length} rules` : "Hide the full list";
      if (!all.hidden) filter();
    });
    target.replaceChildren(latest, toggle, all);
  }

  // ---------- Reports (#660): grouped by day, newest open, older on request ----------

  const reportDay = (report) => {
    const t = Date.parse(report && report.date);
    return Number.isNaN(t) ? "Undated" : new Date(t).toISOString().slice(0, 10);
  };

  function reportCard(doc, markdown, report, open) {
    const details = el(doc, "details", "admin-report-card");
    details.open = open;
    const summary = el(doc, "summary", "admin-report-head");
    const t = Date.parse(report.date);
    summary.append(el(doc, "strong", null, Number.isNaN(t) ? "Report" : `${new Date(t).toISOString().slice(11, 16)} UTC`));
    const body = el(doc, "div", "admin-report-body");
    body.append(markdown(typeof report.body === "string" ? report.body : ""));
    // Only a validated comment id becomes a link.
    if (Number.isInteger(report.id) && report.id > 0) {
      const source = el(doc, "p", "admin-meta");
      const a = el(doc, "a", null, "Open on GitHub");
      const issue = REPORT_ISSUES.includes(report.issue) ? report.issue : REPORTS_ISSUE;
      a.href = `${REPO}/issues/${issue}#issuecomment-${report.id}`;
      a.rel = "noopener noreferrer";
      source.append(a);
      body.append(source);
    }
    details.append(summary, body);
    const li = el(doc, "li", "admin-report");
    li.append(details);
    return li;
  }

  function renderReports(doc, data, fetcher) {
    const target = doc.getElementById("admin-reports");
    if (!target) return;
    const first = Array.isArray(data.reports) ? data.reports : null;
    if (!first) {
      target.replaceChildren(el(doc, "p", "admin-empty", "Not available in this build."));
      return;
    }
    if (first.length === 0) {
      target.replaceChildren(el(doc, "p", "admin-empty", "No reports yet."));
      return;
    }
    const markdown = markdownFor(doc);
    const days = el(doc, "div", "admin-report-days");
    const lists = new Map();
    const shownIds = new Set();
    let opened = false;
    let oldest = null;
    const add = (report) => {
      const day = reportDay(report);
      if (!lists.has(day)) {
        const ul = el(doc, "ul", "admin-list");
        lists.set(day, ul);
        days.append(el(doc, "h3", "admin-subhead", day === "Undated" ? day : `${day} (UTC)`), ul);
      }
      lists.get(day).append(reportCard(doc, markdown, report, !opened));
      opened = true;
      if (Number.isInteger(report.id)) shownIds.add(report.id);
      if (typeof report.date === "string" && (oldest === null || report.date < oldest)) oldest = report.date;
    };
    first.forEach(add);
    const status = el(doc, "p", "admin-meta");
    const more = el(doc, "button", "button button-small button-outline", "Load older reports");
    more.type = "button";
    let archive = null;
    more.addEventListener("click", async () => {
      more.disabled = true;
      try {
        if (archive === null) {
          const response = await fetcher("/admin-reports.json", { cache: "no-store" });
          if (!response.ok) throw new Error(`HTTP ${response.status}`);
          const file = await response.json();
          archive = file && Array.isArray(file.reports) ? file.reports : [];
        }
        const older = archive.filter(
          (r) => r && !shownIds.has(r.id) && typeof r.date === "string" && (oldest === null || r.date < oldest),
        );
        const next = [];
        const seen = new Set();
        for (const report of older) {
          const day = reportDay(report);
          if (!seen.has(day) && seen.size === OLDER_DAYS) break;
          seen.add(day);
          next.push(report);
        }
        next.forEach(add);
        const left = older.length - next.length;
        status.textContent = left > 0 ? `${left} older report(s) left.` : "No older reports.";
        more.hidden = left === 0;
      } catch (error) {
        status.textContent = `Older reports couldn't be loaded (${error.message}).`;
      }
      more.disabled = false;
    });
    target.replaceChildren(days, more, status);
  }

  function render(doc, data, now, fetcher) {
    renderNeeds(doc, data, now);
    renderCards(doc, data, now);
    renderPipeline(doc, data);
    renderSeats(doc, data);
    renderAlpha(doc, data);
    renderExit(doc, data);
    renderThroughput(doc, data);
    renderRules(doc, data);
    renderReports(doc, data, fetcher || (() => Promise.reject(new Error("no fetch"))));
  }

  function renderError(doc, message) {
    const target = doc.getElementById("admin-cards");
    if (target) target.replaceChildren(el(doc, "p", "admin-error", message));
  }

  async function load(doc, fetcher) {
    try {
      const response = await fetcher("/admin-data.json", { cache: "no-store" });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const data = await response.json();
      if (!data || typeof data !== "object") throw new Error("not an object");
      render(doc, data, Date.now(), fetcher);
    } catch (error) {
      renderError(doc, `The admin data couldn't be loaded (${error.message}).`);
    }
  }

  function start() {
    load(document, window.fetch.bind(window));
    const refresh = document.getElementById("admin-refresh");
    if (refresh) refresh.addEventListener("click", () => load(document, window.fetch.bind(window)));
  }

  return { render, load, start };
})();

if (typeof module !== "undefined" && module.exports) {
  module.exports = AdminData;
} else if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", AdminData.start);
} else {
  AdminData.start();
}
