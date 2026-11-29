// /admin's data sections (#689): rendered from /admin-data.json, which the
// website build generates from an allow-list of public fields
// (scripts/update_admin.py, data/admin-schema.json). No GitHub calls here.
//
// - Every string reaches the page through textContent, never innerHTML.
//   Titles come from anyone's issue or PR, so they're treated as text only.
// - Links are built only from validated issue and PR numbers.
// - Charts are inline SVG built with DOM calls; no chart library.
// - The live sections below (reports, downloads, CI runs) are still admin.js.
"use strict";

const AdminData = (() => {
  const REPO = "https://github.com/mailcrane/mailcrane";
  const SVG = "http://www.w3.org/2000/svg";
  const STALE_MINUTES = 30;
  const DEAD_MINUTES = 60;
  const RULES_SHOWN = 10;
  const NEEDS_SHOWN = 5;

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

  function render(doc, data, now) {
    renderNeeds(doc, data, now);
    renderCards(doc, data, now);
    renderThroughput(doc, data);
    renderRules(doc, data);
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
      render(doc, data, Date.now());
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
