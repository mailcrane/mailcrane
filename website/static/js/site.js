const themeToggle = document.querySelector("#theme-toggle");
const themeColor = document.querySelector('meta[name="theme-color"]');

function applyTheme(theme, persist = false) {
  const isDark = theme === "dark";
  document.documentElement.dataset.theme = theme;
  document.documentElement.style.colorScheme = theme;
  themeToggle.setAttribute("aria-pressed", String(isDark));
  themeToggle.setAttribute("aria-label", `Switch to ${isDark ? "light" : "dark"} theme`);
  themeToggle.title = `Switch to ${isDark ? "light" : "dark"} theme`;
  themeColor.content = isDark ? "#0F1424" : "#F4F6FB";

  document.querySelectorAll(".brand-wordmark").forEach((wordmark) => {
    wordmark.src = isDark ? wordmark.dataset.darkSrc : wordmark.dataset.lightSrc;
  });

  if (persist) {
    try {
      localStorage.setItem("mailcrane-theme", theme);
    } catch (error) {
      // Storage can be blocked (private browsing, strict settings); the theme still applies for this page.
    }
  }
}

applyTheme(document.documentElement.dataset.theme === "dark" ? "dark" : "light");
themeToggle.addEventListener("click", () => {
  applyTheme(document.documentElement.dataset.theme === "dark" ? "light" : "dark", true);
});

const systemColorScheme = window.matchMedia("(prefers-color-scheme: dark)");
let userChoseTheme = false;
try {
  const saved = localStorage.getItem("mailcrane-theme");
  userChoseTheme = saved === "light" || saved === "dark";
} catch (error) {
  // Storage is unavailable, so follow the system setting.
}
themeToggle.addEventListener("click", () => {
  userChoseTheme = true;
});
systemColorScheme.addEventListener("change", (event) => {
  if (!userChoseTheme) {
    applyTheme(event.matches ? "dark" : "light");
  }
});

// /features/ (#994): each card opens its details in one dialog. Without JavaScript, or without
// <dialog> support, the cards open in place (each is a <details>), as before. A link to a card
// (/features/#trackers-blocked) opens it.
const featureDialog = document.getElementById("feature-dialog");
const canDialog = featureDialog && typeof featureDialog.showModal === "function";
let featureOpener = null;
// Whether the open dialog put the card's hash in the address (then closing takes it out again).
let featureSetHash = false;

function openFeature(card) {
  const details = card.querySelector("details.feature-more");
  if (!canDialog) {
    if (details) details.open = true;
    return;
  }
  const title = card.querySelector("h3");
  const status = title ? title.querySelector(".stage-tag") : null;
  const text = card.querySelector(":scope > p");
  const body = card.querySelector("[data-feature-body]");
  // Text only from the page's own card, copied as text or as a copy of its own markup.
  const titleText = title ? Array.from(title.childNodes).filter((n) => n.nodeType === Node.TEXT_NODE).map((n) => n.textContent).join("").trim() : "";
  featureDialog.querySelector(".feature-dialog-title").textContent = titleText;
  const statusSlot = featureDialog.querySelector(".feature-dialog-status");
  statusSlot.replaceChildren(...(status ? [status.cloneNode(true)] : []));
  featureDialog.querySelector(".feature-dialog-text").textContent = text ? text.textContent : "";
  const bodySlot = featureDialog.querySelector(".feature-dialog-body");
  bodySlot.replaceChildren(...(body ? [body.cloneNode(true)] : []));
  // The box fits what it shows (#1862): one phone sits beside the text in a narrower box, a tablet or
  // several screens go under it, and the width follows the number of screens.
  const asideSlot = featureDialog.querySelector(".feature-dialog-aside");
  asideSlot.replaceChildren();
  const shots = bodySlot.querySelector(".feature-shots");
  const count = shots ? shots.children.length : 0;
  // A tablet screenshot spans the whole row, so only phones count as columns for the width.
  const phones = shots ? shots.querySelectorAll(":scope > li:not(:has(.tablet-frame))").length : 0;
  let layout = "none";
  if (count === 1 && !shots.querySelector(".tablet-frame")) layout = "one";
  else if (count > 0) layout = "many";
  featureDialog.dataset.layout = layout;
  featureDialog.style.setProperty("--shots", String(Math.max(phones, 1)));
  if (layout === "one") asideSlot.append(shots);
  // Load every screen now, the other theme's file too, so a theme change while it's open shows no empty frame.
  featureDialog.querySelectorAll(".feature-dialog-columns img").forEach((img) => img.removeAttribute("loading"));
  // A second card opened over the first (a hashchange while open): the first isn't expanded any more.
  if (featureOpener) featureOpener.setAttribute("aria-expanded", "false");
  featureOpener = card.querySelector("summary");
  if (featureOpener) featureOpener.setAttribute("aria-expanded", "true");
  if (!featureDialog.open) featureDialog.showModal();
  featureDialog.querySelector(".feature-dialog-close").focus();
  if (card.id && window.location.hash !== `#${card.id}`) {
    history.replaceState(null, "", `#${card.id}`);
    featureSetHash = true;
  }
}

if (canDialog) {
  // With the dialog, a linked card isn't also outlined (site.css): the dialog shows which it is.
  document.documentElement.classList.add("has-feature-dialog");
  document.querySelectorAll(".feature-card").forEach((card) => {
    const summary = card.querySelector("summary.feature-card-box");
    if (!summary) return;
    summary.setAttribute("aria-haspopup", "dialog");
    summary.setAttribute("aria-expanded", "false");
    summary.addEventListener("click", (event) => {
      event.preventDefault();
      openFeature(card);
    });
  });

  featureDialog.querySelector(".feature-dialog-close").addEventListener("click", () => featureDialog.close());
  // A click on the backdrop (the dialog itself, outside its inner box) closes it, only when the press
  // started there too: a drag that starts inside (selecting text) and ends outside doesn't.
  let pressedOnBackdrop = false;
  featureDialog.addEventListener("pointerdown", (event) => {
    pressedOnBackdrop = event.target === featureDialog;
  });
  featureDialog.addEventListener("click", (event) => {
    if (event.target === featureDialog && pressedOnBackdrop) featureDialog.close();
    pressedOnBackdrop = false;
  });
  // Esc closes a modal dialog natively; either way, focus goes back to the card.
  featureDialog.addEventListener("close", () => {
    if (featureOpener) {
      featureOpener.setAttribute("aria-expanded", "false");
      featureOpener.focus();
    }
    featureDialog.querySelector(".feature-dialog-body").replaceChildren();
    featureDialog.querySelector(".feature-dialog-aside").replaceChildren();
    // Only a hash the dialog put there: one from a real navigation keeps its history entry.
    if (featureSetHash && window.location.hash) history.replaceState(null, "", window.location.pathname + window.location.search);
    featureSetHash = false;
  });
}

function openLinkedFeature() {
  let id = "";
  try {
    id = decodeURIComponent(window.location.hash.slice(1));
  } catch (error) {
    return; // A malformed escape in the hash (#100%) names no card.
  }
  if (!id) return;
  const card = document.getElementById(id);
  if (card && card.classList.contains("feature-card")) openFeature(card);
}

openLinkedFeature();
window.addEventListener("hashchange", openLinkedFeature);
