// diskwise desktop UI. Plain JS, no build step: talks to the Rust side through
// Tauri's global API (or the preview mock in dev/).
//
// Two sections, like the TUI: Suggestions (what to do; opens first) and Browse
// (where space goes). "Show on map" jumps from a suggestion to Browse with its
// items highlighted, and the chip there jumps back.
"use strict";

const tauri = window.__TAURI__;
const invoke = (cmd, args) => tauri.core.invoke(cmd, args);
const listen = (event, cb) => tauri.event.listen(event, (e) => cb(e.payload));

const SAFETY = {
  safe: { group: "Safe to clean", total: "safe to clean now", label: "Safe to clean" },
  caution: { group: "Safe after a step", total: "after a quick step", label: "Safe after a step" },
  review: { group: "Your call", total: "worth reviewing", label: "Your call" },
};
const LEVELS = ["safe", "caution", "review"];

const state = {
  summary: null,
  tab: "suggestions",
  current: null, // id of the suggestion shown in the Suggestions section
  view: null,
  selected: null, // path of the selected tile in Browse
  dupes: null, // the Duplicates section's data (see refreshDupes)
  dupe: null, // id of the duplicate group shown
  marked: new Set(), // ids of duplicate groups marked to be done together
  lastMarked: null, // the group last marked or unmarked (for shift-click ranges)
  overtime: null, // the Over time section's data (see refreshOverTime)
  ot: null, // key of the item shown there: "g:path", "v:id" or "c:path"
  ai: null, // unrecognized folders and the local model's guesses (see refreshAi)
  highlight: null, // id of the suggestion shown on the map
  mode: "map",
};

// ── Helpers ────────────────────────────────────────────────────────────────

const $ = (id) => document.getElementById(id);

/** Build an element: h("div", {class: "x", onclick}, child, "text", …). */
function h(tag, attrs = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "class") el.className = v;
    else if (k === "style") {
      for (const [prop, val] of Object.entries(v)) {
        if (val === null || val === undefined) continue;
        if (prop.startsWith("--")) el.style.setProperty(prop, val);
        else el.style[prop] = val;
      }
    } else el.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat()) {
    if (c === null || c === undefined || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}

/** Replace an element's children, skipping null/false (DOM's own replaceChildren
 *  would print them as text). */
function fill(el, ...children) {
  el.replaceChildren(...children.flat().filter((c) => c !== null && c !== undefined && c !== false));
}

/** Decimal units, like Finder (and the CLI). */
function bytes(n) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return i === 0 ? `${n} B` : `${v.toFixed(1)} ${units[i]}`;
}

function ago(unix) {
  if (!unix) return "unknown";
  const days = Math.floor((state.summary.scanned_at - unix) / 86400);
  if (days <= 0) return "today";
  if (days === 1) return "yesterday";
  if (days <= 60) return `${days} days ago`;
  if (days <= 730) return `${Math.floor(days / 30)} months ago`;
  return `${Math.floor(days / 365)} years ago`;
}

/** Text with `commands` in backticks, as nodes: commands become code with a
 *  Copy button (rule texts put every command in backticks; a test enforces it). */
function rich(text) {
  return text.split("`").map((part, i) => (i % 2 === 0 ? part : command(part)));
}

function command(cmd) {
  const button = h(
    "button",
    {
      type: "button",
      class: "copy",
      "aria-label": `Copy command: ${cmd}`,
      onclick: async (e) => {
        e.stopPropagation();
        const ok = await copyText(cmd);
        button.textContent = ok ? "Copied" : "Copy failed";
        button.classList.toggle("done", ok);
        setTimeout(() => {
          button.textContent = "Copy";
          button.classList.remove("done");
        }, 1600);
      },
    },
    "Copy",
  );
  return h("span", { class: "cmd" }, h("code", {}, cmd), button);
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    // Older webviews: fall back to a hidden textarea and execCommand.
    const area = h("textarea", { style: { position: "fixed", opacity: "0" } }, text);
    document.body.append(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    return ok;
  }
}

function badge(safety) {
  return h("span", { class: `badge b-${safety}`, "aria-hidden": "true" });
}

function finding(i) {
  // Suggestions are named by id everywhere: positions change when they re-sort.
  return state.summary.findings.find((f) => f.id === i);
}

let toastTimer;
function toast(message) {
  const t = $("toast");
  t.textContent = message;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 6000);
}

// ── Scanning ───────────────────────────────────────────────────────────────

function showScanning(title) {
  $("scanning").hidden = false;
  $("view-suggestions").hidden = true;
  $("view-browse").hidden = true;
  $("view-dupes").hidden = true;
  $("view-overtime").hidden = true;
  $("main-tabs").hidden = true;
  $("scan-title").textContent = title;
  $("scan-counts").textContent = "";
  $("scan-note").textContent = "";
}

const listening = [];
listening.push(listen("scan-progress", (p) => {
  $("scan-title").textContent = `Scanning ${p.root}`;
  $("scan-counts").textContent =
    `${p.files.toLocaleString()} files · ${p.dirs.toLocaleString()} folders · ${bytes(p.bytes)} · ${Math.round(p.seconds)}s`;
  if (p.seconds > 4) {
    $("scan-note").textContent =
      "A whole-disk scan takes under a minute. Folders macOS protects are skipped unless diskwise has Full Disk Access.";
  }
}));

listening.push(listen("scan-done", async (done) => {
  if (done.type === "failed") {
    $("scan-title").textContent = "The scan didn't finish";
    $("scan-counts").textContent = done.message;
    $("rescan").hidden = false;
    return;
  }
  state.summary = await invoke("summary");
  state.highlight = null;
  state.current = firstInOrder();
  // Duplicates are checked in the background from here on.
  state.dupes = { status: "checking", groups: [] };
  renderDupes();
  $("scanning").hidden = true;
  $("main-tabs").hidden = false;
  $("rescan").hidden = false;
  renderDisk();
  renderSuggestions();
  // Quick, and ready once the scan is: whichever of this and the
  // "overtime-done" event comes first, the newest data wins.
  refreshOverTime();
  await navigate(state.summary.root);
  setTab("suggestions");
  checkAccess();
}));

// ── Full Disk Access (macOS) ───────────────────────────────────────────────
// Only the person can grant it; diskwise opens the right page, shows itself
// in Finder to drag in, and notices when it's done.

let accessTimer;

/** After a scan: offer help if access is missing (unless put off), or always when asked. */
async function checkAccess(asked = false) {
  let granted;
  try {
    granted = await invoke("full_disk_access");
  } catch {
    return;
  }
  if (granted === true) {
    if (asked) toast("diskwise already has Full Disk Access.");
    return;
  }
  if (granted === null && asked) {
    toast("Full Disk Access is a macOS setting. On Linux, run diskwise as a user who can read those folders.");
    return;
  }
  if (granted === false && (asked || !localStorage.getItem("fda-later"))) showAccessDialog();
}

function showAccessDialog() {
  const dialog = $("dialog");
  // Never take over another dialog (a confirmation in progress).
  if (dialog.open) return;
  $("dialog-title").textContent = "Let diskwise see your whole disk";
  fill(
    $("dialog-body"),
    h("p", {}, "macOS hides some folders (Mail, Messages, other apps' data) until you allow it, so the totals come out short. diskwise only reads sizes and names; nothing leaves your Mac."),
    h(
      "ol",
      { class: "fda-steps" },
      h("li", {}, "Click Open Privacy settings: System Settings opens at Full Disk Access, and Finder shows diskwise."),
      h("li", {}, "Drag diskwise from Finder into the list (or turn its switch on if it's already there)."),
      h("li", {}, "Come back and click Reopen diskwise: macOS only lets an app use the permission once it starts again."),
    ),
    h("p", { class: "fda-wait", id: "fda-wait" }),
  );
  fill(
    $("dialog-actions"),
    h(
      "button",
      {
        type: "button",
        class: "btn",
        onclick: () => {
          localStorage.setItem("fda-later", "1");
          dialog.close();
        },
      },
      "Not now",
    ),
    h(
      "button",
      {
        type: "button",
        class: "btn primary",
        onclick: async () => {
          try {
            await invoke("open_full_disk_access");
          } catch (e) {
            // Settings didn't open: keep this button, to try again.
            toast(String(e));
            return;
          }
          waitForAccess();
          // Next: start again, which is when macOS applies the permission.
          // "Open Privacy settings" stays (as a plain button) in case they
          // closed System Settings too soon.
          if ($("fda-reopen")) return;
          const open = $("dialog-actions").lastElementChild;
          open.classList.remove("primary");
          open.after(
            h(
              "button",
              { type: "button", id: "fda-reopen", class: "btn primary", onclick: () => invoke("relaunch").catch((e) => toast(String(e))) },
              "Reopen diskwise",
            ),
          );
        },
      },
      "Open Privacy settings",
    ),
  );
  dialog.onclose = () => clearTimeout(accessTimer);
  dialog.returnValue = "";
  if (!dialog.open) dialog.showModal();
}

function waitForAccess() {
  $("fda-wait").textContent = "Once diskwise is in the list with its switch on, click Reopen diskwise.";
  clearTimeout(accessTimer);
  // One check at a time: the next is scheduled only after this one answers.
  const tick = async () => {
    let granted = null;
    try {
      granted = await invoke("full_disk_access");
    } catch {
      // Ask again next time.
    }
    if (!$("dialog").open) return;
    if (granted !== true) {
      accessTimer = setTimeout(tick, 3000);
      return;
    }
    localStorage.removeItem("fda-later");
    $("dialog-title").textContent = "Full Disk Access is on";
    fill($("dialog-body"), h("p", {}, "diskwise can see everything now. Scan again to include the folders it couldn't read before."));
    fill(
      $("dialog-actions"),
      h("button", { type: "button", class: "btn", onclick: () => $("dialog").close() }, "Later"),
      h(
        "button",
        {
          type: "button",
          class: "btn primary",
          onclick: () => {
            $("dialog").close();
            $("rescan").click();
          },
        },
        "Scan again",
      ),
    );
  };
  accessTimer = setTimeout(tick, 3000);
}

$("rescan").addEventListener("click", () => {
  showScanning("Starting the scan…");
  invoke("start_scan", { rescan: true }).catch((e) => toast(String(e)));
});

// ── Header and sections ────────────────────────────────────────────────────

function renderDisk() {
  const d = state.summary.disk;
  $("disk").hidden = !d;
  if (!d) return;
  const used = d.capacity - d.free;
  const pct = Math.round((used / d.capacity) * 100);
  $("disk-fill").style.width = `${pct}%`;
  $("disk-meter").setAttribute("aria-label", `Disk ${pct}% full`);
  $("disk-pct").textContent = `${pct}% full`;
  $("disk-free").textContent = `${bytes(d.free)} free of ${bytes(d.capacity)}`;
}

function setTab(tab) {
  state.tab = tab;
  $("tab-suggestions").setAttribute("aria-selected", tab === "suggestions");
  $("tab-browse").setAttribute("aria-selected", tab === "browse");
  $("tab-dupes").setAttribute("aria-selected", tab === "dupes");
  $("tab-overtime").setAttribute("aria-selected", tab === "overtime");
  $("view-suggestions").hidden = tab !== "suggestions";
  $("view-browse").hidden = tab !== "browse";
  $("view-dupes").hidden = tab !== "dupes";
  $("view-overtime").hidden = tab !== "overtime";
  hideTooltip();
  // The map lays out from its size, which is zero while hidden.
  if (tab === "browse" && state.view) renderBody();
}
$("tab-suggestions").addEventListener("click", () => setTab("suggestions"));
$("tab-browse").addEventListener("click", () => setTab("browse"));
$("tab-dupes").addEventListener("click", () => setTab("dupes"));
$("tab-overtime").addEventListener("click", () => setTab("overtime"));

// ── Suggestions section ────────────────────────────────────────────────────

/** Suggestion indexes in display order: by safety level, then as analyzed (largest first). */
function inOrder() {
  return LEVELS.flatMap((k) => state.summary.findings.filter((f) => f.safety === k).map((f) => f.id));
}
/** Every row of the Suggestions list in order: suggestions, then guesses. */
function rowOrder() {
  const shown = state.ai && !["off", "nothing"].includes(state.ai.state);
  return [...inOrder(), ...(shown ? state.ai.rows.map((_, i) => guessId(i)) : [])];
}
function firstInOrder() {
  return inOrder()[0] ?? null;
}

function renderSuggestions() {
  const s = state.summary;
  fill(
    $("totals"),
    LEVELS.map((k) =>
      h("div", { class: "total" }, h("span", { class: "amount" }, bytes(s[k])), h("span", { class: "label" }, badge(k), SAFETY[k].total)),
    ),
    s.live
      ? null
      : h("p", { class: "unreadable" }, "This is a saved scan, so nothing can be moved to the Trash from it. Scan again to act on it."),
    s.unreadable
      ? h(
          "p",
          { class: "unreadable" },
          `${s.unreadable.toLocaleString()} folders couldn't be read. `,
          h("button", { type: "button", class: "link", onclick: () => checkAccess(true) }, "Give diskwise Full Disk Access"),
          " to include them.",
        )
      : null,
    overTimeLines(),
  );

  // Bars measure space you can free, on one scale across all suggestions so
  // lengths compare directly. Explanations (nothing to delete) get no bar: a
  // 21 GB "space the scan can't see" bar would dwarf what's really reclaimable.
  const frees = (f) => f.size_known && f.action !== "info";
  const largest = Math.max(1, ...s.findings.filter(frees).map((f) => f.bytes));
  fill(
    $("sg-list"),
    LEVELS.map((k) => {
      const fs = s.findings.filter((f) => f.safety === k);
      if (!fs.length) return null;
      return h(
        "section",
        { class: "sg-group" },
        h("h2", {}, badge(k), SAFETY[k].group),
        fs.map((f) =>
          h(
            "button",
            {
              type: "button",
              class: "sg-row",
              "data-id": f.id,
              "aria-current": f.id === state.current ? "true" : null,
              onclick: () => showSuggestion(f.id),
            },
            h("span", { class: "sg-title" }, f.title),
            h("span", { class: "sg-size" }, f.size_known ? bytes(f.bytes) : "size ?"),
            frees(f)
              ? h("span", { class: "sg-bar", "aria-hidden": "true" }, h("span", { class: `sg-fill b-${k}`, style: { width: `${(f.bytes / largest) * 100}%` } }))
              : h("span", { class: "sg-explains" }, "Explains space · nothing to delete"),
          ),
        ),
      );
    }),
    guessGroup(),
  );
  renderSuggestionDetail();
}

// ── Unrecognized folders: a local model's guesses, never suggestions ──────

/** A guess row's id: never a finding's, so it can't reach a Trash button. */
const guessId = (i) => `ai:${i}`;
function guessAt(id) {
  if (typeof id !== "string" || !id.startsWith("ai:")) return null;
  return state.ai?.rows[Number(id.slice(3))] ?? null;
}

function aiStatus(ai) {
  const model = ai.model ?? "local model";
  if (ai.state === "asking") {
    if (ai.model === null) return "Connecting to the local model…";
    return ai.current === null ? `Asking the ${model}…` : `Asking the ${model}: ${ai.current + 1} of ${ai.rows.length}…`;
  }
  if (ai.state === "unavailable") return `No local model available. ${ai.reason ?? ""}`;
  return `Guesses by the ${model}, on this computer. Not suggestions.`;
}

function guessGroup() {
  const ai = state.ai;
  if (!ai || ai.state === "off" || ai.state === "nothing") return null;
  if (!ai.rows.length && ai.state !== "unavailable") return null;
  return h(
    "section",
    { class: "sg-group sg-guesses" },
    h("h2", {}, h("span", { class: "guess-mark", "aria-hidden": "true" }, "○"), "Unrecognized folders"),
    h("p", { class: "sg-guess-status" }, aiStatus(ai)),
    ai.rows.map((r, i) =>
      h(
        "button",
        {
          type: "button",
          class: "sg-row",
          "data-id": guessId(i),
          "aria-current": guessId(i) === state.current ? "true" : null,
          onclick: () => showSuggestion(guessId(i)),
        },
        h("span", { class: "sg-title" }, r.guess ? `Probably ${r.guess.owner}` : r.shown.split("/").pop()),
        h("span", { class: "sg-size" }, bytes(r.bytes)),
        h(
          "span",
          { class: "sg-explains" },
          `${r.shown} · ${r.guess ? "AI guess" : r.error ? "no answer" : ai.current === i ? "asking…" : ai.state === "unavailable" ? "not asked" : "waiting"}`,
        ),
      ),
    ),
  );
}

function renderGuessDetail(pane, r) {
  const ai = state.ai;
  const model = ai.model ?? "local model";
  fill(
    pane,
    h(
      "header",
      { class: "sd-head" },
      h("p", { class: "sd-level" }, h("span", { class: "guess-mark", "aria-hidden": "true" }, "○"), "AI guess", h("span", { class: "sd-meta" }, "Unrecognized folder · not checked")),
      h("h1", {}, r.guess ? `Probably ${r.guess.owner}` : r.shown),
      h("p", { class: "sd-size" }, `${bytes(r.bytes)} · ${r.path}`),
    ),
    r.guess
      ? h(
          "section",
          { class: "sd-block" },
          h("h2", {}, "What it may be"),
          h("p", {}, r.guess.what),
          h("p", { class: "sd-note" }, `Guessed by the ${model} on this computer, which says ${r.guess.confidence} confidence.`),
        )
      : h("p", { class: "sd-why" }, r.error ? `The ${model} gave no usable answer: ${r.error}` : ai.state === "unavailable" ? ai.reason : `Asking the ${model}…`),
    h("p", { class: "warning" }, ai.not_a_suggestion),
    h(
      "section",
      { class: "sd-block" },
      h("h2", {}, "What the model was told"),
      h("p", { class: "sd-note" }, "Only this, and only on this computer: never the contents of any file."),
      h(
        "ul",
        { class: "sd-sent-list" },
        h("li", {}, h("span", { class: "k" }, "Folder"), r.sent.path),
        h("li", {}, h("span", { class: "k" }, "Size"), r.sent.size),
        h("li", {}, h("span", { class: "k" }, "Last changed"), r.sent.last_changed),
        r.sent.largest_items.length
          ? h("li", {}, h("span", { class: "k" }, "Largest items"), r.sent.largest_items.map((i) => `${i.name}${i.kind === "folder" ? "/" : ""} (${i.size})`).join(", "))
          : null,
      ),
      h("details", { class: "sd-raw" }, h("summary", {}, "Exactly as sent"), h("pre", { class: "sd-sent" }, JSON.stringify(r.sent, null, 2))),
    ),
    h("div", { class: "actions" }, h("button", { type: "button", class: "btn primary", onclick: () => showPathOnMap(r.path) }, "Show on map")),
  );
  pane.scrollTop = 0;
}

async function refreshAi() {
  try {
    state.ai = await invoke("ai_view");
  } catch {
    return;
  }
  // A guess that's gone (the model turned off, a rescan) leaves the detail.
  if (state.current?.startsWith?.("ai:") && !guessAt(state.current)) state.current = firstInOrder();
  if (state.summary) renderSuggestions();
}
listening.push(listen("ai", () => refreshAi()));

function showSuggestion(id) {
  state.current = id;
  for (const row of document.querySelectorAll(".sg-row")) {
    if (row.dataset.id === id) row.setAttribute("aria-current", "true");
    else row.removeAttribute("aria-current");
  }
  renderSuggestionDetail();
}

function renderSuggestionDetail() {
  const pane = $("sg-detail");
  const guess = guessAt(state.current);
  if (guess) return renderGuessDetail(pane, guess);
  const f = state.current !== null ? finding(state.current) : null;
  if (!f) {
    fill(pane, h("p", { class: "empty" }, "No suggestions: nothing diskwise recognizes takes up notable space."));
    return;
  }
  const items = f.items.map((i) =>
    h(
      "li",
      {},
      h("span", { class: "i-size" }, bytes(i.bytes)),
      h("span", { class: "i-path" }, i.path),
      i.source ? h("span", { class: "i-source" }, `from ${i.source}`) : null,
    ),
  );
  fill(
    pane,
    h(
      "header",
      { class: "sd-head" },
      h("p", { class: "sd-level" }, badge(f.safety), SAFETY[f.safety].label, h("span", { class: "sd-meta" }, `${f.category_label} · ${f.action_label}`)),
      h("h1", {}, f.title),
      h("p", { class: "sd-size" }, f.size_known ? bytes(f.bytes) : "Size not reported by the system"),
    ),
    h("p", { class: "sd-why" }, f.why),
    h("section", { class: "sd-block" }, h("h2", {}, "What to do"), h("p", {}, rich(f.how))),
    f.prevent ? h("section", { class: "sd-block" }, h("h2", {}, "To stop it coming back"), h("p", {}, rich(f.prevent))) : null,
    items.length
      ? h("section", { class: "sd-block" }, h("h2", {}, f.items.length === 1 ? "Where" : `Where (${f.items.length} items)`), h("ul", { class: "sd-items" }, items))
      : null,
    h(
      "div",
      { class: "actions" },
      f.items.length ? h("button", { type: "button", class: "btn primary", onclick: () => showOnMap(f) }, "Show on map") : null,
      f.can_trash
        ? h(
            "button",
            { type: "button", class: "btn", onclick: async () => showPlan(await invoke("plan_finding", { id: f.id })) },
            f.items.length > 1 ? `Move ${f.items.length} items to Trash…` : "Move to Trash…",
          )
        : null,
    ),
  );
  pane.scrollTop = 0;
}

// ── Browse section ─────────────────────────────────────────────────────────

async function navigate(path, select = null) {
  try {
    state.view = await invoke("view", { path });
  } catch (e) {
    // The folder may have just been moved to the Trash: go to its parent.
    const parent = path.replace(/\/[^/]+$/, "") || "/";
    if (parent !== path) return navigate(parent);
    toast(String(e));
    return;
  }
  state.selected = select;
  renderCrumbs();
  if (state.tab === "browse") renderBody();
  renderSelected();
}

function up() {
  const crumbs = state.view?.crumbs ?? [];
  if (crumbs.length > 1) navigate(crumbs[crumbs.length - 2].path, state.view.path);
}

function renderCrumbs() {
  const nav = $("crumbs");
  fill(nav);
  state.view.crumbs.forEach((c, i) => {
    const last = i === state.view.crumbs.length - 1;
    if (i > 0) nav.append(h("span", { class: "sep", "aria-hidden": "true" }, "›"));
    const label = i === 0 && c.name === "/" ? "Disk" : c.name;
    nav.append(h("button", { type: "button", "aria-current": last ? "page" : null, onclick: () => !last && navigate(c.path) }, label));
  });
}

function renderBody() {
  renderChip();
  $("map").hidden = state.mode !== "map";
  $("list").hidden = state.mode !== "list";
  if (state.mode === "map") renderMap();
  else renderList();
}

function setMode(mode) {
  state.mode = mode;
  $("as-map").setAttribute("aria-selected", mode === "map");
  $("as-list").setAttribute("aria-selected", mode === "list");
  if (state.view) renderBody();
}
$("as-map").addEventListener("click", () => setMode("map"));
$("as-list").addEventListener("click", () => setMode("list"));

async function showOnMap(f) {
  state.highlight = f.id;
  state.mode = "map";
  $("as-map").setAttribute("aria-selected", "true");
  $("as-list").setAttribute("aria-selected", "false");
  await navigate(f.common_parent ?? state.summary.root);
  setTab("browse");
}

function clearHighlight() {
  if (state.highlight === null) return;
  state.highlight = null;
  renderBody();
}

function backToSuggestion(id) {
  showSuggestion(id);
  setTab("suggestions");
  document.querySelector(`.sg-row[data-id="${CSS.escape(id)}"]`)?.scrollIntoView({ block: "nearest" });
}

/** The suggestion shown on the map, with ways back and out. */
function renderChip() {
  const chip = $("chip");
  const f = state.highlight !== null ? finding(state.highlight) : null;
  chip.hidden = !f;
  if (!f) return;
  fill(
    chip,
    badge(f.safety),
    h("span", { class: "chip-title" }, `Showing ${f.title}`),
    h("button", { type: "button", class: "chip-back", onclick: () => backToSuggestion(f.id) }, "Back to suggestion"),
    h("button", { type: "button", class: "chip-x", "aria-label": "Stop showing this suggestion", onclick: clearHighlight }, "✕"),
  );
}

/** Does this tile contain (or is it) one of the highlighted suggestion's items? */
function isHit(tile) {
  if (state.highlight === null || !tile.path) return false;
  if (tile.finding === state.highlight) return true;
  const f = finding(state.highlight);
  return !!f && f.items.some((i) => i.path === tile.path || i.path.startsWith(tile.path + "/"));
}

function select(tile) {
  if (!tile.path) return;
  state.selected = tile.path;
  for (const el of document.querySelectorAll("[data-path]")) {
    const on = el.dataset.path === tile.path;
    if (el.classList.contains("tile")) el.setAttribute("aria-pressed", on);
    else el.setAttribute("aria-selected", on);
  }
  renderSelected();
}

function openTile(tile) {
  if (tile.openable) navigate(tile.path);
}

// ── Treemap ────────────────────────────────────────────────────────────────

/** Squarified treemap (Bruls, Huizing, van Wijk). `values` sorted descending. */
function squarify(values, x, y, w, h) {
  const total = values.reduce((a, b) => a + b, 0);
  if (total <= 0 || w <= 0 || h <= 0) return [];
  const scale = (w * h) / total;
  const areas = values.map((v) => v * scale);
  const rects = [];
  const worst = (row, side) => {
    const s = row.reduce((a, b) => a + b, 0);
    const max = Math.max(...row);
    const min = Math.min(...row);
    return Math.max((side * side * max) / (s * s), (s * s) / (side * side * min));
  };
  const place = (row) => {
    const s = row.reduce((a, b) => a + b, 0);
    if (w >= h) {
      const cw = s / h;
      let yy = y;
      for (const a of row) {
        rects.push({ x, y: yy, w: cw, h: a / cw });
        yy += a / cw;
      }
      x += cw;
      w -= cw;
    } else {
      const rh = s / w;
      let xx = x;
      for (const a of row) {
        rects.push({ x: xx, y, w: a / rh, h: rh });
        xx += a / rh;
      }
      y += rh;
      h -= rh;
    }
  };
  let row = [];
  for (const a of areas) {
    const side = Math.min(w, h);
    if (row.length === 0 || worst([...row, a], side) <= worst(row, side)) row.push(a);
    else {
      place(row);
      row = [a];
    }
  }
  if (row.length) place(row);
  return rects;
}

/** Cleanable space inside a folder, as tooltip/panel rows: safe and after a step apart. */
function insideRows(t, cls) {
  const safe = t.cleanable - t.cleanable_caution;
  return [
    safe > 0 ? h("div", { class: cls }, badge("safe"), `${bytes(safe)} safe to clean inside`) : null,
    t.cleanable_caution > 0 ? h("div", { class: cls }, badge("caution"), `${bytes(t.cleanable_caution)} safe after a step inside`) : null,
  ].filter(Boolean);
}

/** Fill heights for a miniature: safe from the bottom, then caution above it. */
function fillVars(g) {
  if (g.safety || !g.cleanable) return {};
  const pct = (n) => `${Math.min(100, (n / g.bytes) * 100)}%`;
  return { "--fill": pct(g.cleanable - g.cleanable_caution), "--fill2": pct(g.cleanable) };
}

function tileNote(t) {
  if (t.safety && t.direct) return finding(t.finding)?.title ?? null;
  if (t.kind === "rest") return `${(t.files + t.dirs).toLocaleString()} small items`;
  if (t.cleanable > 0) return `${bytes(t.cleanable)} cleanable inside`;
  return null;
}

function renderMap() {
  const map = $("map");
  fill(map);
  map.classList.toggle("highlighting", state.highlight !== null);
  const tiles = state.view.tiles.filter((t) => t.bytes > 0);
  const { width, height } = map.getBoundingClientRect();
  if (!tiles.length) {
    map.append(h("div", { class: "map-empty" }, "Nothing here takes up space on its own."));
    return;
  }
  const rects = squarify(tiles.map((t) => t.bytes), 0, 0, width, height);
  const gap = 2;
  tiles.forEach((t, i) => {
    const r = rects[i];
    const w = r.w - gap;
    const hgt = r.h - gap;
    if (w < 1 || hgt < 1) return;
    const name = t.kind === "rest" ? "Smaller items" : t.kind === "dir" ? `${t.name}/` : t.name;
    const note = tileNote(t);
    const showText = w >= 64 && hgt >= 34;
    const showNote = note && w >= 110 && hgt >= 56;
    // Big folders show their own contents in miniature, so cleanable space
    // deeper down is visible without opening them.
    const top = 8 + (showText ? 36 : 0) + (showNote ? 18 : 0) + 4;
    const nested = !t.direct && t.inner.length > 0 && w >= 120 && hgt - top >= 40 ? innerTiles(t, 9, top, w - 18, hgt - top - 9) : [];
    map.append(
      h(
        "button",
        {
          type: "button",
          class: `tile${isHit(t) ? " hit" : ""}`,
          "data-kind": t.kind,
          "data-safety": t.safety,
          "data-direct": t.safety ? String(t.direct) : null,
          "data-path": t.path,
          "aria-pressed": t.path && t.path === state.selected ? "true" : "false",
          "aria-label": `${name}, ${bytes(t.bytes)}${note ? `, ${note}` : ""}`,
          style: { left: `${r.x + gap / 2}px`, top: `${r.y + gap / 2}px`, width: `${w}px`, height: `${hgt}px` },
          onclick: () => select(t),
          ondblclick: () => openTile(t),
          onkeydown: (e) => e.key === "Enter" && (e.preventDefault(), openTile(t)),
          onmousemove: (e) => showTooltip(e, t),
          onmouseleave: hideTooltip,
        },
        showText ? h("span", { class: "t-name" }, name) : null,
        showText ? h("span", { class: "t-size" }, bytes(t.bytes)) : null,
        showNote ? h("span", { class: "t-note" }, note) : null,
        nested,
        // Too small for miniatures: a strip whose length is the cleanable share.
        t.cleanable > 0 && !t.direct && !nested.length
          ? h("span", {
              class: "t-strip",
              style: {
                width: `${Math.min(100, (t.cleanable / t.bytes) * 100)}%`,
                "--split": `${((t.cleanable - t.cleanable_caution) / t.cleanable) * 100}%`,
              },
            })
          : null,
      ),
    );
  });
}

function innerTiles(t, x, y, w, hgt) {
  const rects = squarify(t.inner.map((g) => g.bytes), x, y, w, hgt);
  return t.inner
    .map((g, i) => {
      const r = rects[i];
      if (!r || r.w < 2 || r.h < 2) return null;
      return h("span", {
        class: "inner",
        "aria-hidden": "true",
        "data-kind": g.kind,
        "data-safety": g.safety,
        "data-direct": g.safety ? String(g.direct) : null,
        style: {
          left: `${r.x + 0.5}px`,
          top: `${r.y + 0.5}px`,
          width: `${r.w - 1}px`,
          height: `${r.h - 1}px`,
          // Cleanable space deeper inside fills the miniature from the bottom:
          // safe first, safe-after-a-step above it.
          ...fillVars(g),
        },
      });
    })
    .filter(Boolean);
}

new ResizeObserver(() => state.view && state.tab === "browse" && state.mode === "map" && renderMap()).observe($("map"));

function showTooltip(e, t) {
  const tip = $("tooltip");
  const pct = state.view.bytes ? (t.bytes / state.view.bytes) * 100 : 0;
  const rows = [h("div", { class: "tt-name" }, t.kind === "rest" ? "Smaller items" : t.name)];
  rows.push(h("div", { class: "tt-row" }, `${bytes(t.bytes)} · ${pct.toFixed(1)}% of this folder`));
  if (t.safety) {
    const f = finding(t.finding);
    rows.push(h("div", { class: "tt-row" }, badge(t.safety), `${t.direct ? "" : "Inside "}${f?.title ?? ""}`));
  } else if (t.cleanable > 0) {
    rows.push(...insideRows(t, "tt-row"));
  }
  if (t.openable) rows.push(h("div", { class: "tt-row" }, "Double-click to open"));
  fill(tip, rows);
  tip.hidden = false;
  const x = Math.min(e.clientX + 14, window.innerWidth - tip.offsetWidth - 8);
  const y = Math.min(e.clientY + 16, window.innerHeight - tip.offsetHeight - 8);
  tip.style.left = `${x}px`;
  tip.style.top = `${y}px`;
}
function hideTooltip() {
  $("tooltip").hidden = true;
}

// ── List view ──────────────────────────────────────────────────────────────

function renderList() {
  // Same order as the map, but "smaller items" always last.
  const ordered = [...state.view.tiles.filter((t) => t.kind !== "rest"), ...state.view.tiles.filter((t) => t.kind === "rest")];
  const rows = ordered.map((t) => {
    const f = t.finding !== null ? finding(t.finding) : null;
    const pct = state.view.bytes ? (t.bytes / state.view.bytes) * 100 : 0;
    const name =
      t.kind === "rest"
        ? `${(t.files + t.dirs).toLocaleString()} smaller items`
        : t.kind === "link"
          ? `${t.name} → ${t.target ?? "?"}`
          : t.kind === "dir"
            ? `${t.name}/`
            : t.name;
    return h(
      "tr",
      {
        "data-path": t.path,
        "aria-selected": t.path && t.path === state.selected ? "true" : "false",
        onclick: () => select(t),
        ondblclick: () => openTile(t),
      },
      h("td", { class: t.kind === "link" ? "name link-name" : "name" }, name),
      h("td", { class: "num" }, bytes(t.bytes)),
      h("td", { class: "num" }, `${pct.toFixed(1)}%`),
      h("td", {}, f ? [badge(f.safety), " ", t.direct ? f.title : `Inside ${f.title}`] : t.cleanable ? [badge(t.cleanable_caution === t.cleanable ? "caution" : "safe"), " ", `${bytes(t.cleanable)} cleanable inside`] : ""),
    );
  });
  fill(
    $("list"),
    h(
      "table",
      {},
      h("thead", {}, h("tr", {}, h("th", {}, "Name"), h("th", { class: "num" }, "Size"), h("th", { class: "num" }, "Share"), h("th", {}, "Suggestion"))),
      h("tbody", {}, rows),
    ),
  );
}

// ── Selection panel ────────────────────────────────────────────────────────

function renderSelected() {
  const pane = $("pane-selected");
  const v = state.view;
  const t = v?.tiles.find((x) => x.path && x.path === state.selected);
  if (!t) {
    const here = v ? v.crumbs[v.crumbs.length - 1].name : "";
    fill(
      pane,
      h("h2", { class: "sel-title" }, here === "/" ? "Disk" : here),
      v ? h("p", { class: "sel-facts" }, `${bytes(v.bytes)} · ${v.files.toLocaleString()} files · ${v.dirs.toLocaleString()} folders`) : null,
      h("p", { class: "empty" }, "Select something on the map to see what it is and what you can do with it."),
    );
    return;
  }
  const facts = [bytes(t.bytes)];
  if (t.kind === "dir") facts.push(`${t.files.toLocaleString()} files`, `${t.dirs.toLocaleString()} folders`);
  facts.push(`changed ${ago(t.changed)}`);
  const f = t.finding !== null ? finding(t.finding) : null;
  fill(
    pane,
    h("h2", { class: "sel-title" }, t.kind === "rest" ? "Smaller items" : t.name),
    h("p", { class: "sel-path" }, t.path),
    h("p", { class: "sel-facts" }, facts.join(" · ")),
    t.kind === "link" ? h("p", { class: "f-why" }, `A link to ${t.target}. What it points to is stored, and counted, there.`) : null,
    f
      ? h(
          "div",
          { class: "callout" },
          h("h3", {}, badge(f.safety), t.direct ? f.title : `Inside "${f.title}"`),
          h("p", { class: "f-how" }, rich(f.how)),
          h("button", { type: "button", class: "link", onclick: () => backToSuggestion(f.id) }, "Read the whole suggestion"),
        )
      : t.cleanable
        ? h("div", { class: "callout" }, h("h3", {}, `${bytes(t.cleanable)} cleanable inside`), ...insideRows(t, "f-inside"), h("p", { class: "f-why" }, "Open it to see where."))
        : h("p", { class: "f-meta" }, "No suggestion covers this item."),
    h(
      "div",
      { class: "actions" },
      t.openable ? h("button", { type: "button", class: "btn primary", onclick: () => navigate(t.path) }, "Open") : null,
      h("button", { type: "button", class: "btn", onclick: () => invoke("reveal", { path: t.path }).catch((e) => toast(String(e))) }, "Show in Finder"),
      h("button", { type: "button", class: "btn", onclick: async () => showPlan(await invoke("plan_path", { path: t.path })) }, "Move to Trash…"),
    ),
  );
}

// ── Duplicates section ─────────────────────────────────────────────────────
//
// Checked in the background after each scan (and after anything changes).
// Each extra copy has a chosen action the user can change; "Do it" carries
// out a group's choices after a confirmation, each step checked again first.

const baseName = (path) => path.replace(/\/$/, "").split("/").pop() || path;

async function refreshDupes() {
  try {
    state.dupes = await invoke("dupes");
  } catch {
    return;
  }
  const groups = state.dupes.groups;
  if (!groups.some((g) => g.id === state.dupe)) state.dupe = groups[0]?.id ?? null;
  // Marks stay on groups that are still listed.
  const listed = new Set(groups.map((g) => g.id));
  for (const id of state.marked) if (!listed.has(id)) state.marked.delete(id);
  renderDupes();
}

/** Groups in the order they're listed: folders, pairs, then files. */
function dupesInOrder() {
  const groups = state.dupes?.groups ?? [];
  return [...groups.filter((g) => g.folder && !g.near), ...groups.filter((g) => g.near), ...groups.filter((g) => !g.folder)];
}

/** Mark or unmark a group; with shift, everything between it and the last one too. */
function toggleMark(id, range) {
  const on = !state.marked.has(id);
  const order = dupesInOrder().map((g) => g.id);
  const [i, j] = [order.indexOf(state.lastMarked), order.indexOf(id)];
  const ids = range && i >= 0 && j >= 0 ? order.slice(Math.min(i, j), Math.max(i, j) + 1) : [id];
  for (const x of ids) on ? state.marked.add(x) : state.marked.delete(x);
  state.lastMarked = id;
  renderDupes();
}

/** The folders a group's copies sit in (matches dupes::group_folders). */
function groupFolders(g) {
  const dirs = g.copies.map((c) => c.path.slice(0, Math.max(c.path.lastIndexOf("/"), 1)));
  return [...new Set(dirs)].sort().join("\n");
}

/** Mark every group with copies in the same folders as this one. */
function markSimilar(g) {
  const key = groupFolders(g);
  const similar = (state.dupes?.groups ?? []).filter((x) => x.folder === g.folder && groupFolders(x) === key);
  for (const x of similar) state.marked.add(x.id);
  renderDupes();
  toast(`Marked ${similar.length} ${similar.length === 1 ? "group" : "groups"} with copies in the same folders.`);
}

async function doDupes(ids) {
  showDupePlan(ids, await invoke("dupe_plan", { ids }));
}

function dupeGroup(id) {
  return state.dupes?.groups.find((g) => g.id === id) ?? null;
}

function renderDupesTab() {
  const d = state.dupes;
  $("dupes-count").textContent = d?.status === "ready" ? `· ${d.groups.length}` : d?.status === "checking" ? "…" : "";
}

function renderDupesTotals(progress) {
  const d = state.dupes;
  if (!d || d.status === "checking" || d.status === "not_started") {
    const p = progress ?? { done: 0, total: 0 };
    const pct = p.total ? Math.round((p.done / p.total) * 100) : 0;
    fill(
      $("dp-totals"),
      h(
        "div",
        { class: "dp-progress" },
        h("span", { class: "label" }, p.total ? `Comparing contents: ${bytes(p.done)} of ${bytes(p.total)}` : "Looking for files with the same size…"),
        h("div", { class: "meter", role: "progressbar", "aria-valuenow": pct, "aria-valuemin": 0, "aria-valuemax": 100 }, h("div", { class: "meter-fill", style: { width: `${pct}%` } })),
      ),
    );
    return;
  }
  if (d.status === "unavailable") {
    fill($("dp-totals"), h("p", { class: "unreadable", style: { margin: 0 } }, d.message));
    return;
  }
  fill(
    $("dp-totals"),
    d.notice ? h("p", { class: "warning", style: { flexBasis: "100%", margin: 0 } }, d.notice) : null,
    h("div", { class: "total" }, h("span", { class: "amount" }, bytes(d.reclaimable)), h("span", { class: "label" }, "reclaimable from duplicates")),
    h("div", { class: "total" }, h("span", { class: "amount" }, String(d.groups.length)), h("span", { class: "label" }, "groups of copies")),
    d.kept || d.shared || d.remembered
      ? h(
          "div",
          { class: "unreadable" },
          [d.kept ? `${d.kept} kept as they are by your choice.` : null, d.shared ? `${d.shared} already stored once (hard links or clones).` : null].filter(Boolean).join(" "),
          d.remembered
            ? h("div", {}, h("button", { type: "button", class: "link", onclick: showRemembered }, `${d.remembered} remembered ${d.remembered === 1 ? "choice" : "choices"}…`))
            : null,
        )
      : null,
  );
}

function renderDupes(progress) {
  renderDupesTab();
  renderDupesTotals(progress);
  const d = state.dupes;
  const groups = d?.groups ?? [];
  const largest = Math.max(1, ...groups.map((g) => g.reclaimable));
  // A checkbox to mark the group (shift-click marks a range), beside the row.
  const marked = (g, button) =>
    h(
      "div",
      { class: "dp-item" },
      h("input", {
        type: "checkbox",
        class: "dp-mark",
        checked: state.marked.has(g.id) ? true : null,
        "aria-label": `Mark ${g.near ? g.near.b : g.copies[0].path}`,
        onclick: (e) => {
          e.preventDefault();
          toggleMark(g.id, e.shiftKey);
        },
      }),
      button,
    );
  const row = (g) =>
    marked(
      g,
      h(
        "button",
        { type: "button", class: "sg-row", "data-id": g.id, title: g.copies[0].path, "aria-current": g.id === state.dupe ? "true" : null, onclick: () => showDupe(g.id) },
        h("span", { class: "sg-title" }, baseName(g.copies[0].path), " ", h("span", { class: "dp-sub" }, `· ${g.copies.length} copies`)),
        h("span", { class: "sg-size" }, bytes(g.reclaimable)),
        h("span", { class: "sg-bar", "aria-hidden": "true" }, h("span", { class: "dp-fill", style: { width: `${(g.reclaimable / largest) * 100}%` } })),
      ),
    );
  const section = (title, gs) => (gs.length ? h("section", { class: "sg-group" }, h("h2", {}, title), gs.map(row)) : null);
  const nearRow = (g) =>
    marked(
      g,
      h(
        "button",
        { type: "button", class: "sg-row", "data-id": g.id, title: `${g.near.a}\n${g.near.b}`, "aria-current": g.id === state.dupe ? "true" : null, onclick: () => showDupe(g.id) },
        h("span", { class: "sg-title" }, baseName(g.near.b), " ", h("span", { class: "dp-sub" }, `· ${nearShort(g.near)}`)),
        h("span", { class: "sg-size" }, bytes(g.reclaimable)),
        h("span", { class: "sg-bar", "aria-hidden": "true" }, h("span", { class: "dp-fill", style: { width: `${(g.reclaimable / largest) * 100}%` } })),
      ),
    );
  const live = state.summary?.live;
  const markedGroups = groups.filter((g) => state.marked.has(g.id));
  const markBar = groups.length
    ? h(
        "div",
        { class: "dp-markbar" },
        markedGroups.length
          ? [
              h("span", {}, `${markedGroups.length} marked · ${bytes(markedGroups.reduce((a, g) => a + g.reclaimable, 0))}`),
              h("button", { type: "button", class: "btn primary", disabled: live ? null : true, onclick: () => doDupes(markedGroups.map((g) => g.id)) }, "Do marked…"),
              h("button", { type: "button", class: "link", onclick: () => { state.marked.clear(); renderDupes(); } }, "Clear"),
            ]
          : [
              h("span", { class: "dp-sub" }, "Tick groups to do several at once."),
              h("button", { type: "button", class: "link", onclick: () => { for (const g of groups) state.marked.add(g.id); renderDupes(); } }, "Mark all"),
            ],
      )
    : null;
  // Folders, then folders that are mostly the same, then files: acting on a
  // folder or a pair covers the files inside it.
  const pairs = groups.filter((g) => g.near);
  fill(
    $("dp-list"),
    d?.status === "ready" && !groups.length ? h("p", { class: "empty", style: { padding: "12px 10px" } }, "No duplicates that would free space.") : null,
    markBar,
    section("Folders", groups.filter((g) => g.folder && !g.near)),
    pairs.length ? h("section", { class: "sg-group" }, h("h2", {}, "Mostly the same or sharing files"), pairs.map(nearRow)) : null,
    section("Files", groups.filter((g) => !g.folder)),
  );
  renderDupeDetail();
}

function showDupe(id) {
  state.dupe = id;
  for (const row of document.querySelectorAll("#dp-list .sg-row")) {
    if (row.dataset.id === id) row.setAttribute("aria-current", "true");
    else row.removeAttribute("aria-current");
  }
  renderDupeDetail();
}

// What kind of pair (matches NearFolders::short / title in the core).
function nearShort(n) {
  if (n.contained) return "partial copy";
  if (n.overlap) return `${n.same_files.toLocaleString()} files in both`;
  return `${Math.floor(n.permille / 10)}% the same`;
}

function nearTitle(n) {
  return n.contained ? "Partial copy" : n.overlap ? "Share a lot of files" : "Mostly the same";
}

function renderNearDetail(g) {
  const n = g.near;
  const second = g.copies[1];
  const live = state.summary?.live;
  const list = (names, count) =>
    count
      ? h("ul", { class: "sd-items" }, names.map((p) => h("li", {}, h("span", { class: "dp-path", style: { gridColumn: "1 / -1" } }, p))), count > names.length ? h("li", {}, h("span", { class: "dp-sub" }, `… ${count} in all`)) : null)
      : h("p", { class: "dp-explain" }, "Nothing.");
  const show = (path) => h("button", { type: "button", class: "link", onclick: () => invoke("reveal", { path }).catch((e) => toast(String(e))) }, "Show in Finder");
  const explain = {
    store_once: "Store once: each file it shares with the first becomes a clone of its match. Names, places and its own files stay; the shared contents are stored once.",
    trash: "Goes to the Trash: everything in it is also in the first (files renamed or moved keep the first's names there).",
    keep: "Kept as it is, and remembered for next time.",
    review: "Your call: choose what happens to it.",
    nothing: "Its shared files already share storage with the first.",
  };
  fill(
    $("dp-detail"),
    h(
      "header",
      { class: "sd-head" },
      h("p", { class: "sd-level" }, nearTitle(n), h("span", { class: "sd-meta" }, `${bytes(n.same_bytes)} the same${n.moved ? ` · ${n.moved} files renamed or moved` : ""}`)),
      h("h1", {}, baseName(n.b)),
      h("p", { class: "sd-size" }, `${bytes(g.reclaimable)} reclaimable`),
    ),
    h(
      "p",
      { class: "sd-why" },
      n.contained
        ? "Everything in the second folder is also in the first."
        : n.overlap
          ? `${n.same_files.toLocaleString()} files are in both folders, but neither holds all of the other, so neither goes to the Trash.`
          : `These folders are ${Math.floor(n.permille / 10)}% the same, but not identical.`,
      " The first stays as it is.",
    ),
    h(
      "ul",
      { class: "dp-copies" },
      h(
        "li",
        { class: "dp-copy" },
        h("div", { class: "dp-copy-head" }, h("span", { class: "dp-role r-keeper" }, n.contained ? "Has it all" : "Keep"), h("span", { class: "dp-path" }, `${n.a}/`), h("span", { class: "dp-frees" }, `${bytes(n.size_a)} · ${n.files_a.toLocaleString()} files`)),
        h("div", { class: "dp-copy-body" }, h("div", { class: "dp-controls" }, show(n.a))),
      ),
      h(
        "li",
        { class: "dp-copy" },
        h("div", { class: "dp-copy-head" }, h("span", { class: `dp-role r-${second.action}` }, second.label[0].toUpperCase() + second.label.slice(1)), h("span", { class: "dp-path" }, `${n.b}/`), h("span", { class: "dp-frees" }, `${bytes(n.size_b)} · ${n.files_b.toLocaleString()} files`)),
        h(
          "div",
          { class: "dp-copy-body" },
          h("p", { class: "dp-explain" }, explain[second.action] ?? second.explain),
          second.synced ? h("p", { class: "dp-note" }, "In a synced folder: changes reach every synced device.") : null,
          h(
            "div",
            { class: "dp-controls" },
            second.choices.length
              ? h(
                  "div",
                  { class: "seg", role: "group", "aria-label": `What happens to ${n.b}` },
                  second.choices.map((ch) =>
                    h("button", { type: "button", "aria-pressed": ch.action === second.action ? "true" : "false", onclick: () => setDupeAction(g.id, second.path, ch.action) }, ch.label[0].toUpperCase() + ch.label.slice(1)),
                  ),
                )
              : null,
            show(n.b),
            h("button", { type: "button", class: "link", onclick: () => chooseIntentional(g.id, second.path) }, "Intentional…"),
          ),
        ),
      ),
    ),
    h(
      "div",
      { class: "actions", style: { marginBottom: "24px" } },
      h(
        "button",
        { type: "button", class: "btn primary", disabled: !live || g.steps === 0 ? true : null, onclick: () => doDupes([g.id]) },
        "Do it…",
      ),
    ),
    h("section", { class: "sd-block" }, h("h2", {}, "Only in the first"), list(n.only_a, n.only_a_count)),
    h("section", { class: "sd-block" }, h("h2", {}, "Only in the second"), list(n.only_b, n.only_b_count)),
  );
}

function renderDupeDetail() {
  const pane = $("dp-detail");
  const g = dupeGroup(state.dupe);
  if (g?.near) return renderNearDetail(g);
  if (!g) {
    fill(pane, state.dupes?.status === "ready" ? h("p", { class: "empty" }, "Nothing selected.") : null);
    return;
  }
  const live = state.summary?.live;
  const copy = (c, i) =>
    h(
      "li",
      { class: "dp-copy" },
      h(
        "div",
        { class: "dp-copy-head" },
        h("span", { class: `dp-role r-${c.action}` }, i === 0 ? "Keep" : c.label[0].toUpperCase() + c.label.slice(1)),
        h("span", { class: "dp-path" }, g.folder ? `${c.path}/` : c.path),
        h("span", { class: "dp-frees" }, i === 0 ? "" : c.frees ? `frees ${bytes(c.frees)}` : "frees nothing"),
      ),
      h(
        "div",
        { class: "dp-copy-body" },
        h("p", { class: "dp-explain" }, c.explain),
        c.compressed ? h("p", { class: "dp-note" }, "Compressed (.gz): it holds exactly what the other copies contain, in less space. A file and its .gz can't be stored once.") : null,
        c.synced && i > 0 ? h("p", { class: "dp-note" }, "In a synced folder: deleting it removes it on every synced device too.") : null,
        c.reference && i > 0
          ? h("p", { class: "dp-note" }, `${c.reference} ${c.choices.some((ch) => ch.action === "store_once") ? "Store once keeps that path working." : "Keeping it is safer."}`)
          : null,
        h(
          "div",
          { class: "dp-controls" },
          c.choices.length
            ? h(
                "div",
                { class: "seg", role: "group", "aria-label": `What happens to ${c.path}` },
                c.choices.map((ch) =>
                  h(
                    "button",
                    { type: "button", "aria-pressed": ch.action === c.action ? "true" : "false", onclick: () => setDupeAction(g.id, c.path, ch.action) },
                    ch.label[0].toUpperCase() + ch.label.slice(1),
                  ),
                ),
              )
            : null,
          i > 0 ? h("button", { type: "button", class: "link", onclick: () => setKeeper(g.id, c.path) }, "Keep this one instead") : null,
          h("button", { type: "button", class: "link", onclick: () => invoke("reveal", { path: c.path }).catch((e) => toast(String(e))) }, "Show in Finder"),
          i > 0 ? h("button", { type: "button", class: "link", onclick: () => chooseIntentional(g.id, c.path) }, "Intentional…") : null,
        ),
      ),
    );
  fill(
    pane,
    h(
      "header",
      { class: "sd-head" },
      h("p", { class: "sd-level" }, g.folder ? `Folder · ${g.files.toLocaleString()} files` : "File", h("span", { class: "sd-meta" }, `${g.copies.length} copies of ${bytes(g.size)}`)),
      h("h1", {}, baseName(g.copies[0].path)),
      h("p", { class: "sd-size" }, `${bytes(g.reclaimable)} reclaimable`),
    ),
    h(
      "p",
      { class: "sd-why" },
      "The first copy is kept. For each of the others, choose what happens to it: Trash, Store once (replaced by a clone of the kept copy, so both paths keep working while the contents are stored once), or Keep as is.",
    ),
    h("ul", { class: "dp-copies" }, g.copies.map(copy)),
    h(
      "div",
      { class: "actions" },
      h(
        "button",
        { type: "button", class: "btn primary", disabled: !live || g.steps === 0 ? true : null, onclick: () => doDupes([g.id]) },
        g.steps ? `Do it for ${g.steps} ${g.steps === 1 ? "copy" : "copies"}…` : "Do it…",
      ),
      g.undecided ? h("span", { class: "dp-sub" }, `${g.undecided} still your call`) : null,
      h("button", { type: "button", class: "link", title: "Mark every group whose copies sit in the same folders as these", onclick: () => markSimilar(g) }, "Mark similar"),
    ),
  );
}

async function setDupeAction(id, path, action) {
  try {
    state.dupes = await invoke("dupe_set_action", { id, path, action });
    renderDupes();
  } catch (e) {
    toast(String(e));
  }
}

async function setKeeper(id, path) {
  try {
    const r = await invoke("dupe_set_keeper", { id, path });
    await refreshDupes();
    if (r.offer) offerFolderOrder(r.offer);
  } catch (e) {
    toast(String(e));
  }
}

function offerFolderOrder(offer) {
  const dialog = $("dialog");
  $("dialog-title").textContent = "Remember this?";
  fill(
    $("dialog-body"),
    h("p", {}, "Always keep copies in"),
    h("p", { class: "dp-path" }, h("strong", {}, offer.prefer)),
    h("p", {}, "over copies in"),
    h("p", { class: "dp-path" }, h("strong", {}, offer.over)),
  );
  fill($("dialog-actions"), h("button", { class: "btn", value: "once" }, "Just this time"), h("button", { class: "btn primary", value: "always" }, "Always"));
  dialog.returnValue = "";
  dialog.onclose = async () => {
    if (dialog.returnValue !== "always") return;
    try {
      await invoke("dupe_prefer_folder", offer);
      toast("Saved. Checking duplicates again…");
    } catch (e) {
      toast(String(e));
    }
  };
  dialog.showModal();
}

async function chooseIntentional(id, path) {
  const options = await invoke("dupe_folder_options", { id, path });
  if (!options.length) return toast("There's no folder here to mark.");
  const dialog = $("dialog");
  $("dialog-title").textContent = "Intentional duplicates";
  fill(
    $("dialog-body"),
    h("p", {}, "Which folder's duplicates are intentional? Copies inside it are kept as they are and no longer suggested."),
    h(
      "ul",
      { class: "folder-options" },
      options.map((o, i) => h("li", {}, h("label", {}, h("input", { type: "radio", name: "folder", value: o, checked: i === 0 ? true : null }), o))),
    ),
  );
  fill($("dialog-actions"), h("button", { class: "btn", value: "cancel" }, "Cancel"), h("button", { class: "btn primary", value: "mark" }, "Mark as intentional"));
  dialog.returnValue = "";
  dialog.onclose = async () => {
    if (dialog.returnValue !== "mark") return;
    const folder = dialog.querySelector('input[name="folder"]:checked')?.value;
    if (!folder) return;
    try {
      await invoke("dupe_mark_intentional", { folder });
      toast(`Duplicates in ${folder} are now kept as they are.`);
    } catch (e) {
      toast(String(e));
    }
  };
  dialog.showModal();
}

async function showRemembered() {
  const dialog = $("dialog");
  const render = (items) => {
    fill(
      $("dialog-body"),
      items.length
        ? h(
            "ul",
            { class: "remembered" },
            items.map((r) =>
              h(
                "li",
                {},
                h("span", { class: "r-text" }, r.text),
                h(
                  "button",
                  {
                    type: "button",
                    class: "btn",
                    onclick: async (e) => {
                      e.preventDefault();
                      try {
                        render(await invoke("dupe_forget", { key: r.key }));
                      } catch (err) {
                        toast(String(err));
                      }
                    },
                  },
                  "Forget",
                ),
              ),
            ),
          )
        : h("p", { class: "empty" }, "Nothing is remembered."),
    );
  };
  $("dialog-title").textContent = "Remembered choices";
  render(await invoke("dupe_remembered"));
  fill($("dialog-actions"), h("button", { class: "btn primary", value: "ok" }, "Done"));
  dialog.onclose = null;
  dialog.showModal();
}

function showDupePlan(ids, plan) {
  const dialog = $("dialog");
  if (plan.type === "refuse") {
    $("dialog-title").textContent = plan.title;
    fill($("dialog-body"), h("p", {}, plan.body));
    fill($("dialog-actions"), h("button", { class: "btn primary", value: "ok" }, "OK"));
    dialog.onclose = null;
    dialog.showModal();
    return;
  }
  const label = { trash: "Trash", store_once: "Store once" };
  $("dialog-title").textContent = plan.groups > 1 ? `Deal with ${plan.groups} groups of copies?` : "Deal with these copies?";
  const count = (how) => plan.steps.filter((s) => s.how === how).length;
  const shown = 60;
  fill(
    $("dialog-body"),
    plan.keeper
      ? null
      : h("p", {}, [count("trash") ? `${count("trash")} to the Trash` : null, count("store_once") ? `${count("store_once")} stored once` : null].filter(Boolean).join(", ") + ". The first copy of each group stays as it is."),
    h(
      "ul",
      { class: "targets" },
      plan.keeper ? h("li", {}, h("span", { class: "i-size dp-role r-keeper" }, "Keep"), h("span", { class: "i-path" }, plan.keeper)) : null,
      plan.steps.slice(0, shown).map((s) => h("li", {}, h("span", { class: `i-size dp-role r-${s.how}` }, label[s.how]), h("span", { class: "i-path" }, `${s.target.copy}  ·  ${bytes(s.bytes)}`))),
      plan.steps.length > shown ? h("li", {}, h("span", { class: "dp-sub" }, `… and ${plan.steps.length - shown} more`)) : null,
    ),
    h("p", {}, `${bytes(plan.total)} freed in total. Each copy is checked again first: it must still match the kept one exactly. Copies moved to the Trash can be taken back out until it's emptied.`),
    plan.warning ? h("p", { class: "warning" }, plan.warning) : null,
  );
  fill($("dialog-actions"), h("button", { class: "btn", value: "cancel" }, "Cancel"), h("button", { class: "btn danger", value: "go" }, "Go ahead"));
  dialog.returnValue = "";
  dialog.onclose = async () => {
    if (dialog.returnValue !== "go") return;
    try {
      // Exactly the steps shown: the Rust side refuses if the group changed since.
      const result = await invoke("dupe_apply", { ids, steps: plan.steps });
      state.marked.clear();
      toast(result.failures.length ? `${result.message} ${result.failures.join("; ")}` : result.message);
    } catch (e) {
      toast(String(e));
    }
    state.summary = await invoke("summary");
    if (state.current === null || !finding(state.current)) state.current = firstInOrder();
    renderDisk();
    renderSuggestions();
    await navigate(state.view.path);
    await refreshDupes();
  };
  dialog.showModal();
}

listening.push(listen("dupes-progress", (p) => {
  if (state.dupes?.status === "ready") state.dupes = { ...state.dupes, status: "checking" };
  if (!state.dupes) state.dupes = { status: "checking", groups: [] };
  renderDupesTab();
  renderDupesTotals(p);
}));
listening.push(listen("dupes-done", () => refreshDupes()));

// ── Over time section ──────────────────────────────────────────────────────

/** The Suggestions totals' short lines: what changed over time, each a way
 *  into the Over time section (the same wording as the TUI's). */
function overTimeLines() {
  const o = state.overtime;
  if (!o) return null;
  const line = (text, key) =>
    text
      ? h(
          "li",
          {},
          h("span", { class: "ot-mark", "aria-hidden": "true" }, "◷"),
          h("button", { type: "button", class: "link", onclick: () => showOverTime(key) }, text),
        )
      : null;
  const g = o.trend ? { path: "" } : o.growth?.grew?.[0];
  const gKey = o.trend ? "t:" : "g:";
  const v = o.versions.groups[0];
  const c = o.cold.items[0];
  const lines = [
    line(o.growth_line, g ? `${gKey}${g.path}` : null),
    line(o.versions_line, v ? `v:${v.versions[0].path}` : null),
    line(o.cold_line, c ? `c:${c.path}` : null),
  ].filter(Boolean);
  return lines.length ? h("ul", { class: "ot-lines", "aria-label": "Over time" }, lines) : null;
}

async function refreshOverTime() {
  try {
    state.overtime = await invoke("overtime");
  } catch {
    return;
  }
  const keys = otKeys();
  if (!keys.includes(state.ot)) state.ot = keys[0] ?? null;
  renderOverTime();
  if (state.summary) renderSuggestions();
}

/** Every listed item's key, in order. */
function otKeys() {
  const o = state.overtime;
  if (!o) return [];
  return [
    ...(o.trend ? ["t:", ...o.trend.series.map((s) => `t:${s.path}`)] : (o.growth?.grew ?? []).map((c) => `g:${c.path}`)),
    ...o.versions.groups.map((g) => `v:${g.versions[0].path}`),
    ...o.cold.items.map((c) => `c:${c.path}`),
  ];
}

function showOverTime(key) {
  setTab("overtime");
  if (key) showOt(key);
}

/** 2 → "2", 1.5 → "1.5" (years in labels). */
const years = (y) => String(Math.round(y * 10) / 10);
const signed = (n) => (n < 0 ? `−${bytes(-n)}` : `+${bytes(n)}`);
const shortDate = (unix) => new Date(unix * 1000).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
const month = (unix) => new Date(unix * 1000).toLocaleDateString(undefined, { month: "short", year: "numeric" });

function renderOverTime() {
  const o = state.overtime;
  if (!o) return;
  const g = o.growth;
  fill(
    $("ot-totals"),
    o.notice ? h("p", { class: "warning", style: { flexBasis: "100%", margin: 0 } }, o.notice) : null,
    o.trend
      ? h(
          "div",
          { class: "total" },
          h("span", { class: "amount" }, signed(o.trend.total[o.trend.total.length - 1] - o.trend.total[0])),
          h("span", { class: "label" }, `over ${Math.round((o.trend.at[o.trend.at.length - 1] - o.trend.at[0]) / 86400)} days`),
        )
      : h(
          "div",
          { class: "total" },
          h("span", { class: "amount" }, g ? signed(g.after - g.before) : "—"),
          h("span", { class: "label" }, g ? `since ${shortDate(g.since)}` : "no earlier scan yet"),
        ),
    h("div", { class: "total" }, h("span", { class: "amount" }, bytes(o.versions.groups.reduce((a, x) => a + x.older, 0))), h("span", { class: "label" }, "in older versions")),
    h("div", { class: "total" }, h("span", { class: "amount" }, bytes(o.cold.items.reduce((a, x) => a + x.allocated, 0))), h("span", { class: "label" }, `unchanged for ${years(o.min_age_years)}+ years`)),
    h(
      "div",
      { class: "unreadable" },
      o.unseen_note ? h("div", {}, o.unseen_note) : null,
      "Information only: nothing here is moved or deleted.",
      o.remembered
        ? h("div", {}, h("button", { type: "button", class: "link", onclick: showRemembered }, `${o.remembered} remembered ${o.remembered === 1 ? "choice" : "choices"}…`))
        : null,
    ),
  );
  const largest = (xs) => Math.max(1, ...xs);
  const row = (key, title, sub, size, frac) =>
    h(
      "button",
      { type: "button", class: "sg-row", "data-id": key, title: key.slice(2), "aria-current": key === state.ot ? "true" : null, onclick: () => showOt(key) },
      h("span", { class: "sg-title" }, title, " ", h("span", { class: "dp-sub" }, sub)),
      h("span", { class: "sg-size" }, size),
      h("span", { class: "sg-bar", "aria-hidden": "true" }, h("span", { class: "dp-fill", style: { width: `${frac * 100}%` } })),
    );
  const section = (title, rows, empty) => h("section", { class: "sg-group" }, h("h2", {}, title), rows.length ? rows : h("p", { class: "empty", style: { padding: "4px 10px", margin: 0 } }, empty));
  const grew = g?.grew ?? [];
  const gMax = largest(grew.map((c) => c.after - c.before));
  const vMax = largest(o.versions.groups.map((x) => x.older));
  const cMax = largest(o.cold.items.map((x) => x.allocated));
  const t = o.trend;
  const days = t ? Math.round((t.at[t.at.length - 1] - t.at[0]) / 86400) : 0;
  const trendRow = (key, title, sub, values) =>
    h(
      "button",
      { type: "button", class: "sg-row", "data-id": key, title: key.slice(2) || state.summary?.root, "aria-current": key === state.ot ? "true" : null, onclick: () => showOt(key) },
      h("span", { class: "sg-title" }, title, " ", h("span", { class: "dp-sub" }, sub)),
      h("span", { class: "sg-size" }, signed(values[values.length - 1] - values[0])),
      spark(values),
    );
  fill(
    $("ot-list"),
    t
      ? section(
          `Over ${days} days`,
          [
            trendRow("t:", `All of ${baseName(state.summary?.root ?? "/") || "the disk"}`, `· ${bytes(t.total[t.total.length - 1])}`, t.total),
            ...t.series.map((s) => trendRow(`t:${s.path}`, baseName(s.path), s.sizes[0] ? `· was ${bytes(s.sizes[0])}` : "· new", s.sizes)),
          ],
          "",
        )
      : null,
    t ? null : section(
      g ? `Grew since ${shortDate(g.since)}` : "Growth",
      grew.map((c) => row(`g:${c.path}`, baseName(c.path), c.before ? `· was ${bytes(c.before)}` : "· new", signed(c.after - c.before), (c.after - c.before) / gMax)),
      g ? `Nothing grew by ${o.min_change_mb} MB or more.` : "No earlier scan of this folder yet. The next scan will show what grew since this one.",
    ),
    section(
      "Older versions",
      o.versions.groups.map((x) => row(`v:${x.versions[0].path}`, x.name, `· ${x.versions.length} versions`, bytes(x.older), x.older / vMax)),
      "None found.",
    ),
    section(
      `Unchanged for ${years(o.min_age_years)}+ years`,
      o.cold.items.map((c) => row(`c:${c.path}`, baseName(c.path), `· since ${month(c.newest_mtime)}`, bytes(c.allocated), c.allocated / cMax)),
      "Nothing big.",
    ),
  );
  renderOtDetail();
}

function showOt(key) {
  state.ot = key;
  for (const row of document.querySelectorAll("#ot-list .sg-row")) {
    if (row.dataset.id === key) row.setAttribute("aria-current", "true");
    else row.removeAttribute("aria-current");
  }
  renderOtDetail();
}

/** Show a path on the map: its folder, with it selected. */
async function showPathOnMap(path) {
  state.highlight = null;
  const parent = path.replace(/\/[^/]+$/, "") || "/";
  await navigate(parent, path);
  setTab("browse");
}

async function keepOt(path, kind) {
  try {
    await invoke("overtime_keep", { path, kind });
    toast(kind === "here" ? "It stays on this disk: it won't be listed again (undo from the remembered choices)." : "Kept as it is (undo from the remembered choices).");
  } catch (e) {
    toast(String(e));
  }
}

function renderOtDetail() {
  const pane = $("ot-detail");
  const o = state.overtime;
  const key = state.ot;
  if (!o || !key) {
    fill(pane, h("p", { class: "empty" }, "Nothing selected."));
    return;
  }
  const kind = key.slice(0, 1);
  const path = key.slice(2);
  if (kind === "t") return renderTrendDetail(pane, o, path);
  const finder = (p) => h("button", { type: "button", class: "link", onclick: () => invoke("reveal", { path: p }).catch((e) => toast(String(e))) }, "Show in Finder");
  const onMap = (p) => h("button", { type: "button", class: "link", onclick: () => showPathOnMap(p) }, "Show on map");
  if (kind === "g") {
    const c = o.growth?.grew.find((x) => x.path === path);
    if (!c) return fill(pane, null);
    fill(
      pane,
      h(
        "header",
        { class: "sd-head" },
        h("p", { class: "sd-level" }, c.before ? "Grew" : "New", h("span", { class: "sd-meta" }, `since the scan of ${shortDate(o.growth.since)}`)),
        h("h1", {}, baseName(c.path)),
        h("p", { class: "sd-size" }, `${signed(c.after - c.before)} · ${bytes(c.before)} → ${bytes(c.after)}`),
      ),
      h("p", { class: "dp-path" }, c.is_dir ? `${c.path}/` : c.path),
      c.parts?.length
        ? h(
            "section",
            { class: "sd-block" },
            h("h2", {}, "Mostly in"),
            h("ul", { class: "sd-items" }, c.parts.map((p) => h("li", {}, h("span", { class: "i-size" }, signed(p.after - p.before)), h("span", { class: "i-path" }, p.path), h("span", {})))),
          )
        : null,
      h("div", { class: "dp-controls", style: { marginTop: "16px" } }, onMap(c.path), finder(c.path)),
    );
    return;
  }
  if (kind === "v") {
    const g = o.versions.groups.find((x) => x.versions[0].path === path);
    if (!g) return fill(pane, null);
    fill(
      pane,
      h(
        "header",
        { class: "sd-head" },
        h("p", { class: "sd-level" }, "Older versions", h("span", { class: "sd-meta" }, `${g.versions.length} versions · newest = ${g.by === "number" ? "highest version" : "changed last"}`)),
        h("h1", {}, g.name),
        h("p", { class: "sd-size" }, `${bytes(g.older)} in older versions`),
      ),
      h("p", { class: "sd-why" }, "Files named as versions of one another. The newest is probably the one you want, but that's a guess: an old version may be the only copy of something. Look before you remove any."),
      h(
        "ul",
        { class: "ot-versions" },
        g.versions.map((v, i) => {
          const role = i < g.newest ? "newest" : v.kept ? "kept" : "older";
          return h(
            "li",
            {},
            h("span", { class: `v-role v-${role}` }, role[0].toUpperCase() + role.slice(1)),
            h("span", { class: "v-date" }, new Date(v.mtime * 1000).toLocaleDateString()),
            h("span", { class: "v-size" }, bytes(v.allocated)),
            h("span", { class: "dp-path" }, v.path),
            v.synced || v.reference
              ? h("p", { class: "dp-note", style: { gridColumn: "4" } }, [v.synced ? "In a synced folder." : null, v.reference].filter(Boolean).join(" "))
              : null,
            h(
              "div",
              { class: "dp-controls" },
              onMap(v.path),
              finder(v.path),
              role === "older" ? h("button", { type: "button", class: "link", onclick: () => keepOt(v.path, "version") }, "Keep as is") : null,
            ),
          );
        }),
      ),
    );
    return;
  }
  const c = o.cold.items.find((x) => x.path === path);
  if (!c) return fill(pane, null);
  fill(
    pane,
    h(
      "header",
      { class: "sd-head" },
      h("p", { class: "sd-level" }, `Unchanged for ${years(o.min_age_years)}+ years`, h("span", { class: "sd-meta" }, c.is_dir ? `${c.files.toLocaleString()} files` : "File")),
      h("h1", {}, baseName(c.path)),
      h("p", { class: "sd-size" }, bytes(c.allocated)),
    ),
    h("p", { class: "dp-path" }, c.is_dir ? `${c.path}/` : c.path),
    h("p", { class: "sd-why" }, `Nothing in it has changed since ${shortDate(c.newest_mtime)}. If you don't need it on this disk, it could live on another drive. "Unchanged" means not modified: opening files doesn't count.`),
    h("p", { class: "dp-explain" }, "If an app such as Lightroom or Photos manages these files, move them from inside the app so it keeps track of them."),
    c.synced ? h("p", { class: "dp-note" }, "It's in (or holds) a synced folder: moving it elsewhere removes it from the sync on every device.") : null,
    h(
      "div",
      { class: "dp-controls", style: { marginTop: "16px" } },
      h("button", { type: "button", class: "btn", onclick: () => keepOt(c.path, "here") }, "It belongs here"),
      onMap(c.path),
      finder(c.path),
    ),
  );
}

listening.push(listen("overtime-done", () => refreshOverTime()));

// ── Growth trend charts ────────────────────────────────────────────────────

const NS = "http://www.w3.org/2000/svg";
/** An SVG element: s("line", {x1: 0, …}, …children). */
function s(tag, attrs = {}, ...children) {
  const el = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) if (v !== null && v !== undefined) el.setAttribute(k, v);
  for (const c of children.flat(Infinity)) if (c !== null && c !== undefined && c !== false) el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  return el;
}

/** "Nice" tick values covering [lo, hi], about `n` of them. */
function ticks(lo, hi, n = 4) {
  const span = hi - lo || Math.abs(hi) || 1;
  const raw = span / n;
  const mag = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((x) => span / x <= n) ?? 10 * mag;
  const out = [];
  for (let v = Math.floor(lo / step) * step; v <= hi + step / 2; v += step) out.push(v);
  return out;
}

/** A tiny line of `values` (shape only: scaled to its own range, or to a shared [lo, hi]). */
function spark(values, lo = Math.min(...values), hi = Math.max(...values)) {
  const W = 200, H = 30, pad = 2;
  const y = (v) => (hi === lo ? H / 2 : H - pad - ((v - lo) / (hi - lo)) * (H - 2 * pad));
  const x = (i) => (values.length < 2 ? W / 2 : (i / (values.length - 1)) * W);
  const d = values.map((v, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(v).toFixed(1)}`).join("");
  return s("svg", { class: "spark", viewBox: `0 0 ${W} ${H}`, preserveAspectRatio: "none", "aria-hidden": "true" }, lo < 0 && hi > 0 ? s("line", { class: "zero", x1: 0, x2: W, y1: y(0), y2: y(0) }) : null, s("path", { class: "line", d, "vector-effect": "non-scaling-stroke" }));
}

/** Change since the first scan, over time: a line and light area on a zero
 *  baseline, recessive grid, the latest value labeled, a crosshair with a
 *  tooltip, and the same numbers as a table. `sizes` per scan in `at`. */
function trendChart(at, sizes, label) {
  const change = sizes.map((v) => v - sizes[0]);
  const W = 640, H = 220, L = 64, R = 76, T = 12, B = 26;
  const lo = Math.min(0, ...change), hi = Math.max(0, ...change);
  const ys = ticks(lo, hi);
  const [y0, y1] = [Math.min(lo, ys[0]), Math.max(hi, ys[ys.length - 1])];
  const x = (i) => L + (at.length < 2 ? 0 : ((at[i] - at[0]) / (at[at.length - 1] - at[0])) * (W - L - R));
  const y = (v) => T + (1 - (v - y0) / (y1 - y0 || 1)) * (H - T - B);
  const pts = change.map((v, i) => [x(i), y(v)]);
  const line = pts.map(([px, py], i) => `${i ? "L" : "M"}${px.toFixed(1)},${py.toFixed(1)}`).join("");
  const area = `${line}L${pts[pts.length - 1][0].toFixed(1)},${y(0).toFixed(1)}L${pts[0][0].toFixed(1)},${y(0).toFixed(1)}Z`;
  const dayLabel = (t) => new Date(t * 1000).toLocaleDateString(undefined, { day: "numeric", month: "short" });
  const xTicks = [0, Math.floor((at.length - 1) / 2), at.length - 1].filter((v, i, a) => a.indexOf(v) === i);
  const last = pts.length - 1;
  const hair = s("line", { class: "hair", y1: T, y2: H - B, visibility: "hidden" });
  const dot = s("circle", { class: "end", r: 4, visibility: "hidden" });
  const svg = s(
    "svg",
    { viewBox: `0 0 ${W} ${H}`, role: "img", "aria-label": `${label}: ${signed(change[last])} from ${dayLabel(at[0])} to ${dayLabel(at[last])}` },
    ys.map((v) => [s("line", { class: v === 0 ? "zero" : "grid", x1: L, x2: W - R, y1: y(v), y2: y(v) }), s("text", { class: "tick", x: L - 8, y: y(v) + 4, "text-anchor": "end" }, v === 0 ? "0" : signed(v))]),
    lo === 0 || !ys.includes(0) ? s("line", { class: "zero", x1: L, x2: W - R, y1: y(0), y2: y(0) }) : null,
    xTicks.map((i) => s("text", { class: "tick", x: x(i), y: H - 6, "text-anchor": i === 0 ? "start" : i === last ? "end" : "middle" }, dayLabel(at[i]))),
    s("path", { class: "area", d: area }),
    s("path", { class: "line", d: line }),
    s("circle", { class: "end", cx: pts[last][0], cy: pts[last][1], r: 4 }),
    s("text", { class: "end-label", x: pts[last][0] + 8, y: pts[last][1] + 4 }, signed(change[last])),
    hair,
    dot,
  );
  const tip = h("div", { class: "chart-tip", hidden: true });
  const wrap = h("div", { class: "chart" }, svg, tip);
  // The crosshair finds the nearest scan: readers aim at a date, not a 2px line.
  const hit = s("rect", { class: "hit", x: L, y: T, width: W - L - R, height: H - T - B });
  const move = (e) => {
    const box = svg.getBoundingClientRect();
    const px = ((e.clientX - box.left) / box.width) * W;
    let i = 0;
    pts.forEach(([qx], j) => {
      if (Math.abs(qx - px) < Math.abs(pts[i][0] - px)) i = j;
    });
    for (const [el, a] of [[hair, { x1: pts[i][0], x2: pts[i][0] }], [dot, { cx: pts[i][0], cy: pts[i][1] }]]) {
      for (const [k, v] of Object.entries(a)) el.setAttribute(k, v);
      el.setAttribute("visibility", "visible");
    }
    fill(tip, h("span", { class: "d" }, new Date(at[i] * 1000).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" })), h("span", { class: "k" }), `${signed(change[i])} · ${bytes(sizes[i])}`);
    tip.hidden = false;
    tip.style.left = `${(pts[i][0] / W) * 100}%`;
    tip.style.top = `${Math.max(0, (pts[i][1] / H) * box.height - 52)}px`;
  };
  hit.addEventListener("mousemove", move);
  hit.addEventListener("mouseleave", () => {
    tip.hidden = true;
    hair.setAttribute("visibility", "hidden");
    dot.setAttribute("visibility", "hidden");
  });
  svg.append(hit);
  const table = h(
    "details",
    { class: "chart-table" },
    h("summary", {}, "Show as table"),
    h("table", {}, h("tr", {}, h("th", {}, "Scan"), h("th", {}, "Size"), h("th", {}, "Change")), at.map((t, i) => h("tr", {}, h("td", {}, new Date(t * 1000).toLocaleString()), h("td", {}, bytes(sizes[i])), h("td", {}, signed(change[i]))))),
  );
  return [wrap, table];
}

function renderTrendDetail(pane, o, path) {
  const t = o.trend;
  if (!t) return fill(pane, null);
  const first = (a) => new Date(a * 1000).toLocaleDateString(undefined, { day: "numeric", month: "short" });
  const span = `${first(t.at[0])} – ${first(t.at[t.at.length - 1])}`;
  if (!path) {
    // The whole folder, then its biggest growers on one shared scale, so
    // their heights compare.
    const root = state.summary?.root ?? "/";
    const changes = t.series.map((x) => x.sizes.map((v) => v - x.sizes[0]));
    const lo = Math.min(0, ...changes.flat()), hi = Math.max(0, ...changes.flat());
    fill(
      pane,
      h(
        "header",
        { class: "sd-head" },
        h("p", { class: "sd-level" }, "Growth", h("span", { class: "sd-meta" }, `${t.at.length} daily scans · ${span}`)),
        h("h1", {}, root === "/" ? "The whole disk" : baseName(root)),
        h("p", { class: "sd-size" }, `${signed(t.total[t.total.length - 1] - t.total[0])} · now ${bytes(t.total[t.total.length - 1])}`),
      ),
      trendChart(t.at, t.total, "Total"),
      t.series.length
        ? h(
            "section",
            { class: "sd-block" },
            h("h2", {}, "Biggest growers"),
            h("p", { class: "dp-explain" }, "Each on the same scale, so heights compare. Click one for its own chart."),
            h(
              "div",
              { class: "multiples" },
              t.series.map((x, i) =>
                h(
                  "button",
                  { type: "button", class: "multiple", title: x.path, onclick: () => showOt(`t:${x.path}`) },
                  h("span", { class: "m-name" }, h("span", {}, baseName(x.path)), h("span", { class: "m-delta" }, signed(x.sizes[x.sizes.length - 1] - x.sizes[0]))),
                  spark(changes[i], lo, hi),
                ),
              ),
            ),
          )
        : h("p", { class: "dp-explain" }, "Nothing grew by enough to list over this period."),
    );
    return;
  }
  const x = t.series.find((z) => z.path === path);
  if (!x) return fill(pane, null);
  fill(
    pane,
    h(
      "header",
      { class: "sd-head" },
      h("p", { class: "sd-level" }, "Growth", h("span", { class: "sd-meta" }, `${x.sizes.length} daily scans · ${span}`)),
      h("h1", {}, baseName(x.path)),
      h("p", { class: "sd-size" }, `${signed(x.sizes[x.sizes.length - 1] - x.sizes[0])} · ${bytes(x.sizes[0])} → ${bytes(x.sizes[x.sizes.length - 1])}`),
    ),
    h("p", { class: "dp-path" }, x.path),
    trendChart(t.at, x.sizes, baseName(x.path)),
    h(
      "div",
      { class: "dp-controls" },
      h("button", { type: "button", class: "link", onclick: () => showPathOnMap(x.path) }, "Show on map"),
      h("button", { type: "button", class: "link", onclick: () => invoke("reveal", { path: x.path }).catch((e) => toast(String(e))) }, "Show in Finder"),
    ),
  );
}

// ── Settings window ────────────────────────────────────────────────────────

async function openSettings() {
  try {
    renderSettings(await invoke("settings_get"));
  } catch (e) {
    toast(String(e));
    return;
  }
  if (!$("settings").open) $("settings").showModal();
}
$("open-settings").addEventListener("click", openSettings);
$("settings-done").addEventListener("click", () => $("settings").close());

/** Save a change: the whole settings object, with `edit` applied. */
async function changeSetting(view, edit) {
  const next = structuredClone(view.settings);
  edit(next);
  try {
    renderSettings(await invoke("settings_set", { settings: next }));
  } catch (e) {
    toast(String(e));
    renderSettings(view);
  }
}

function renderSettings(v) {
  const s = v.settings;
  const row = (label, control, help, extra = null, disabled = false) =>
    h("div", { class: "st-row", "aria-disabled": disabled ? "true" : null }, h("label", { class: "st-label" }, label), control, help ? h("p", { class: "st-help" }, help) : null, extra);
  const toggle = (on, onchange, disabled = false) =>
    h("input", { type: "checkbox", role: "switch", checked: on ? true : null, disabled: disabled ? true : null, onchange: (e) => onchange(e.target.checked) });
  const choose = (value, options, onchange, disabled = false) =>
    h(
      "select",
      { disabled: disabled ? true : null, onchange: (e) => onchange(options[e.target.selectedIndex][1]) },
      options.map(([label, val]) => h("option", { selected: JSON.stringify(val) === JSON.stringify(value) ? true : null }, label)),
    );
  const steps = (value, list, unit) => {
    const all = list.includes(value) ? list : [...list, value].sort((a, b) => a - b);
    return all.map((n) => [`${n} ${unit}`, n]);
  };
  const group = (title, ...rows) => h("section", { class: "st-group" }, h("h3", {}, title), rows);
  const sched = v.schedule;
  const last = sched.last;
  const snapshotsOn = async (on) => {
    try {
      renderSettings(await invoke(on ? "snapshots_on" : "snapshots_off"));
      toast(on ? "Daily snapshots are on." : "Daily snapshots are off. Saved scans are kept.");
    } catch (e) {
      toast(String(e));
      renderSettings(await invoke("settings_get"));
    }
  };
  fill(
    $("settings-body"),
    v.problem ? h("p", { class: "st-problem" }, v.problem) : null,
    group(
      "Daily snapshots",
      row(
        "Take a snapshot every day",
        toggle(sched.installed, snapshotsOn, !!sched.unsupported),
        "A scan a day, kept so Over time can show growth as a trend. The system runs it in the background (launchd on macOS, systemd on Linux), even when diskwise is closed.",
        h(
          "div",
          { class: "st-status" },
          sched.installed ? h("span", {}, `Runs ${sched.program ?? "?"}`) : null,
          last ? h("span", {}, `Last run ${new Date(last.at * 1000).toLocaleString()}: ${last.message}`) : sched.installed ? h("span", {}, "Not run yet.") : null,
          sched.installed
            ? h(
                "button",
                {
                  type: "button",
                  class: "link",
                  onclick: async () => {
                    try {
                      await invoke("snapshots_run");
                      toast("Started in the background. Open Settings again in a minute to see how it went.");
                    } catch (e) {
                      toast(String(e));
                    }
                  },
                },
                "Run now",
              )
            : null,
        ),
        sched.program_missing ? h("p", { class: "st-note" }, "The program it runs isn't there any more: turn snapshots off and on again.") : null,
      ),
      sched.installed && v.os === "macos" && last?.full_disk_access !== true
        ? h(
            "p",
            { class: "st-note" },
            last?.full_disk_access === false
              ? `The last run had no Full Disk Access, so some folders were left out. Add ${sched.program} in System Settings → Privacy & Security → Full Disk Access, then Run now.`
              : `It needs Full Disk Access of its own: add ${sched.program} in System Settings → Privacy & Security → Full Disk Access, then Run now to check.`,
          )
        : null,
      row(
        "Time",
        h("input", { type: "time", value: s.snapshots.time, onchange: (e) => e.target.value && changeSetting(v, (n) => (n.snapshots.time = e.target.value)) }),
        "If the computer is asleep then, it runs as soon as it wakes.",
      ),
      row(
        "Folders",
        choose(s.snapshots.folders, v.folder_choices, (f) => changeSetting(v, (n) => (n.snapshots.folders = f))),
        "Growth compares scans of the same folder: pick what you look at in diskwise.",
      ),
      row("Skip on battery", toggle(s.snapshots.skip_on_battery, (on) => changeSetting(v, (n) => (n.snapshots.skip_on_battery = on))), "The next day's run catches up."),
      row("Keep", choose(s.snapshots.keep_days, steps(s.snapshots.keep_days, [14, 30, 60, 90, 180, 365], "days"), (d) => changeSetting(v, (n) => (n.snapshots.keep_days = d))), "One scan a day per folder, under a megabyte each for a home folder."),
    ),
    group(
      "Checks",
      row("Duplicates", toggle(s.checks.duplicates, (on) => changeSetting(v, (n) => (n.checks.duplicates = on))), "Copies of the same folders and files, checked after each scan."),
      row("Older versions", toggle(s.checks.versions, (on) => changeSetting(v, (n) => (n.checks.versions = on))), "Files named as versions of one another (Foo-3.1.dmg, Foo-3.4.dmg)."),
      row("Unchanged for years", toggle(s.checks.cold, (on) => changeSetting(v, (n) => (n.checks.cold = on))), "Big folders and files nothing has changed in for a long time."),
      row("Growth", toggle(s.checks.growth, (on) => changeSetting(v, (n) => (n.checks.growth = on))), "What grew since an earlier scan."),
    ),
    group(
      "Over time",
      row("Unchanged for at least", choose(s.cold.years, steps(s.cold.years, [1, 2, 3, 5, 10], "years"), (y) => changeSetting(v, (n) => (n.cold.years = y)))),
      row("Smallest unchanged item", choose(s.cold.min_size_mb, steps(s.cold.min_size_mb, [10, 50, 100, 250, 500, 1000], "MB"), (m) => changeSetting(v, (n) => (n.cold.min_size_mb = m)))),
      row("Smallest change listed", choose(s.growth.min_change_mb, steps(s.growth.min_change_mb, [10, 50, 100, 250, 500, 1000], "MB"), (m) => changeSetting(v, (n) => (n.growth.min_change_mb = m)))),
      row("Trend covers", choose(s.growth.trend_days, steps(s.growth.trend_days, [7, 14, 30, 90, 180, 365], "days"), (d) => changeSetting(v, (n) => (n.growth.trend_days = d)))),
    ),
    group(
      "Local model",
      row(
        "Explain folders no rule recognizes",
        toggle(s.llm.enabled, (on) => changeSetting(v, (n) => (n.llm.enabled = on))),
        "Asks a model on this computer, never in the cloud, what big folders no rule recognizes might be. Its guesses are listed under Suggestions, never as suggestions: nothing can be done from them. Only app and system folders are described (their path, size and the names of their largest items), never your own files or anything's contents.",
      ),
      row(
        "Model",
        choose(
          s.llm.backend,
          [
            ["Automatic: Apple's if this Mac has it, else Ollama", "auto"],
            ["Apple's on-device model (Apple Intelligence)", "apple"],
            ["Ollama", "ollama"],
          ],
          (b) => changeSetting(v, (n) => (n.llm.backend = b)),
          !s.llm.enabled,
        ),
        "Apple's model needs macOS 26 with Apple Intelligence on. Ollama (ollama.com) works anywhere: install it, then download a model, e.g. qwen2.5:7b.",
        null,
        !s.llm.enabled,
      ),
    ),
    group(
      "Remembered choices",
      row(
        `${v.remembered} remembered ${v.remembered === 1 ? "choice" : "choices"}`,
        h("button", { type: "button", class: "btn", onclick: showRemembered }, "Review…"),
        "Duplicates kept as they are, preferred folders, older versions kept, folders that belong here.",
      ),
    ),
  );
}

// ── Dialogs ────────────────────────────────────────────────────────────────

function showPlan(plan) {
  const dialog = $("dialog");
  const body = $("dialog-body");
  const actions = $("dialog-actions");
  if (plan.type === "refuse") {
    $("dialog-title").textContent = plan.title;
    fill(body, h("p", {}, rich(plan.body)));
    fill(actions, h("button", { class: "btn primary", value: "ok" }, "OK"));
    dialog.onclose = null;
    dialog.showModal();
    return;
  }
  $("dialog-title").textContent = plan.targets.length > 1 ? `Move ${plan.targets.length} items to the Trash?` : "Move to the Trash?";
  fill(
    body,
    h("ul", { class: "targets" }, plan.targets.map((t) => h("li", {}, h("span", { class: "i-size" }, bytes(t.bytes)), h("span", { class: "i-path" }, t.path)))),
    h("p", {}, `${bytes(plan.total)} in total. You can take items back out of the Trash until it's emptied.`),
    plan.warning ? h("p", { class: "warning" }, rich(plan.warning)) : null,
  );
  fill(actions, h("button", { class: "btn", value: "cancel" }, "Cancel"), h("button", { class: "btn danger", value: "trash" }, "Move to Trash"));
  dialog.returnValue = "";
  dialog.onclose = async () => {
    if (dialog.returnValue !== "trash") return;
    const result = await invoke("trash", { paths: plan.targets.map((t) => t.path) });
    toast(result.failures.length ? `${result.message} ${result.failures.join("; ")}` : result.message);
    state.summary = await invoke("summary");
    // The suggestion may be gone (all its items trashed): show the next one.
    if (state.current === null || !finding(state.current)) state.current = firstInOrder();
    if (state.highlight !== null && !finding(state.highlight)) state.highlight = null;
    renderDisk();
    renderSuggestions();
    await navigate(state.view.path);
  };
  dialog.showModal();
}

// ── Keyboard ───────────────────────────────────────────────────────────────

document.addEventListener("keydown", (e) => {
  // ⌘, opens Settings, as everywhere on macOS.
  if (e.metaKey && e.key === ",") {
    e.preventDefault();
    if ($("scanning").hidden) openSettings();
    return;
  }
  if ($("dialog").open || $("settings").open || !$("scanning").hidden) return;
  // ⌘1 … ⌘4 switch sections, as 1 … 4 do in the TUI.
  if (e.metaKey && ["1", "2", "3", "4"].includes(e.key)) {
    e.preventDefault();
    setTab({ 1: "suggestions", 2: "browse", 3: "dupes", 4: "overtime" }[e.key]);
    return;
  }
  if (state.tab === "dupes") {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const ids = [...document.querySelectorAll("#dp-list .sg-row")].map((r) => r.dataset.id);
      const i = ids.indexOf(state.dupe);
      const next = ids[Math.max(0, Math.min(ids.length - 1, i + (e.key === "ArrowDown" ? 1 : -1)))];
      if (next !== undefined) {
        showDupe(next);
        document.querySelector(`#dp-list .sg-row[data-id="${CSS.escape(next)}"]`)?.scrollIntoView({ block: "nearest" });
      }
    }
    return;
  }
  if (state.tab === "suggestions") {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const order = rowOrder();
      const i = order.indexOf(state.current);
      const next = order[Math.max(0, Math.min(order.length - 1, i + (e.key === "ArrowDown" ? 1 : -1)))];
      if (next !== undefined) {
        showSuggestion(next);
        document.querySelector(`.sg-row[data-id="${CSS.escape(next)}"]`)?.scrollIntoView({ block: "nearest" });
      }
    }
    return;
  }
  if (e.key === "Backspace" || (e.key === "Escape" && state.highlight === null)) {
    e.preventDefault();
    up();
  } else if (e.key === "Escape") {
    clearHighlight();
  }
});

// ── Start ──────────────────────────────────────────────────────────────────

// Start only once both listeners are registered: a small saved snapshot can load
// before an unawaited listen() is in place, leaving the app on "Scanning" forever.
Promise.all(listening)
  .then(() => invoke("start_scan", { rescan: false }))
  .catch((e) => {
    $("scan-title").textContent = "Couldn't start";
    $("scan-counts").textContent = String(e);
  });
