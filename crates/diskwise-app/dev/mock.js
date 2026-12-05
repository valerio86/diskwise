// Stands in for Tauri's bridge so ui/ can be previewed in a browser with
// fixtures from a real snapshot (see write_preview_fixture in session.rs).
// URL parameters drive the starting state for screenshots:
//   ?path=/Users/x/Library   open a folder        &select=/Users/x/Library/Caches
//   &finding=python-venv     show a suggestion     &show=1  show it on the map
//   &tab=browse              start in Browse
//   &mode=list               list view             &trash=/path  open the trash dialog
//   &tab=dupes&dupe=3        a duplicate group (by position)  &live=1  as if freshly scanned
//   &dupeplan=1  its confirmation   &intentional=1  the folder chooser   &offer=1  "remember this?"
//   &tab=overtime&ot=v:/path  an Over time item ("g:", "v:" or "c:" and its path)
//   &ai=done|asking|unavailable  unrecognized folders and guesses   &guess=0  show one
//   &settings=1  open Settings
"use strict";
(() => {
  const F = window.FIXTURE;
  const listeners = {};
  const plan = (targets, warning) => ({
    type: "confirm",
    targets,
    total: targets.reduce((a, t) => a + t.bytes, 0),
    warning,
  });
  const handlers = {
    start_scan: () => {
      setTimeout(() => (listeners["scan-done"] || []).forEach((cb) => cb({ payload: { type: "ready" } })), 30);
      setTimeout(() => (listeners["dupes-done"] || []).forEach((cb) => cb({ payload: null })), 60);
    },
    dupes: () => F.dupes,
    overtime: () => F.overtime,
    settings_get: () => F.settings,
    settings_set: ({ settings }) => ((F.settings.settings = settings), F.settings),
    snapshots_on: () => ((F.settings.schedule = { installed: true, time: F.settings.settings.snapshots.time, program: "/Applications/diskwise.app/Contents/MacOS/diskwise-app", last: null }), F.settings),
    snapshots_off: () => ((F.settings.schedule = { installed: false }), F.settings),
    snapshots_run: () => null,
    overtime_keep: () => null,
    dupe_set_action: ({ id, path, action }) => {
      const c = F.dupes.groups.find((g) => g.id === id).copies.find((x) => x.path === path);
      c.action = action;
      c.label = { trash: "trash", store_once: "store once", keep: "keep as is" }[action];
      return F.dupes;
    },
    dupe_set_keeper: () => ({ offer: { prefer: "/Users/x/Projects/site", over: "/Users/x/Downloads" } }),
    dupe_prefer_folder: () => null,
    dupe_folder_options: ({ path }) => {
      const parts = path.split("/");
      return [1, 2, 3].map((n) => parts.slice(0, parts.length - n).join("/")).filter((p) => p.split("/").length > 3);
    },
    dupe_mark_intentional: () => null,
    dupe_remembered: () => [
      { key: "intentional:/Users/x/Development/stilson-road", text: "Duplicates in /Users/x/Development/stilson-road are intentional: kept as they are." },
      { key: "order:a", text: "Copies in /Users/x/Projects/site are kept over copies in /Users/x/Downloads." },
    ],
    dupe_forget: () => [],
    dupe_plan: ({ ids }) => {
      const gs = F.dupes.groups.filter((x) => ids.includes(x.id));
      const steps = gs.flatMap((g) =>
        g.copies
          .slice(1)
          .filter((c) => c.action === "trash" || c.action === "store_once")
          .map((c) => ({ target: { keeper: g.copies[0].path, copy: c.path, folder: g.folder, partial: !!g.near }, how: c.action, bytes: c.frees, synced: c.synced, reference: c.reference ?? null, can_store_once: true })),
      );
      return { type: "confirm", keeper: gs.length === 1 ? gs[0].copies[0].path : null, groups: gs.length, steps, total: steps.reduce((a, s) => a + s.bytes, 0), warning: null };
    },
    dupe_apply: () => ({ moved: 0, bytes: 0, failures: [], message: "Preview: nothing was changed." }),
    summary: () => F.summary,
    view: ({ path }) => {
      if (F.views[path]) return F.views[path];
      throw "That folder isn't in the preview fixture.";
    },
    plan_path: ({ path }) => plan([{ path, bytes: 330100000 }], null),
    plan_finding: ({ id }) => {
      const f = F.summary.findings.find((x) => x.id === id);
      return plan(f.items.map((i) => ({ path: i.path, bytes: i.bytes })), "Before you confirm: quit the app first.");
    },
    trash: ({ paths }) => ({ moved: paths.length, bytes: 0, failures: [], message: "Preview: nothing was moved." }),
    reveal: () => null,
    full_disk_access: () => (new URLSearchParams(location.search).get("fda") === "0" ? false : true),
    open_full_disk_access: () => null,
    relaunch: () => null,
    // Unrecognized folders: sample guesses (made up, generic paths).
    ai_view: () => {
      const which = new URLSearchParams(location.search).get("ai");
      if (!which) return { state: "off", rows: [], model: null, reason: null, current: null, not_a_suggestion: "" };
      const sent = (path, size, items) => ({ os: "macOS", path, size, last_changed: "2026-11-29", largest_items: items.map(([name, s, kind]) => ({ name, size: s, kind })) });
      const rows = [
        {
          path: "/Library/Application Support/Adobe",
          shown: "/Library/Application Support/Adobe",
          bytes: 1304000000,
          sent: sent("/Library/Application Support/Adobe", "1.3 GB", [["Reader", "553.2 MB", "folder"], ["CEP", "363.0 MB", "folder"], ["Installers", "233.0 MB", "folder"]]),
          guess: which === "done" ? { what: "This folder contains various Adobe application support files, including Reader, CEP extensions and installers.", owner: "Adobe", confidence: "high" } : null,
          error: null,
        },
        {
          path: "/Users/x/Library/Application Support/Google/Chrome/Default",
          shown: "~/Library/Application Support/Google/Chrome/Default",
          bytes: 847200000,
          sent: sent("~/Library/Application Support/Google/Chrome/Default", "847.2 MB", [["IndexedDB", "397.7 MB", "folder"], ["Extensions", "137.9 MB", "folder"], ["File System", "45.1 MB", "folder"]]),
          guess: which === "done" ? { what: "This folder contains user data, including browsing history, local storage, and extension settings for Google Chrome.", owner: "Google Chrome", confidence: "high" } : null,
          error: null,
        },
      ];
      return {
        state: which,
        model: which === "unavailable" ? null : "ollama:qwen2.5:7b",
        reason: which === "unavailable" ? "Apple Intelligence is turned off, and Ollama isn't running. Install Ollama from https://ollama.com and download a model: ollama pull qwen2.5:7b" : null,
        current: which === "asking" ? 1 : null,
        rows,
        not_a_suggestion: "Not a suggestion: diskwise doesn't know this folder and this guess isn't checked. Ask whoever made the app before removing anything.",
      };
    },
  };
  window.__TAURI__ = {
    core: { invoke: async (cmd, args) => handlers[cmd](args || {}) },
    event: {
      listen: async (name, cb) => {
        (listeners[name] = listeners[name] || []).push(cb);
        return () => {};
      },
    },
  };
  window.addEventListener("load", () => {
    const q = new URLSearchParams(location.search);
    setTimeout(async () => {
      if (q.get("ai")) await refreshAi();
      if (q.get("guess")) {
        showSuggestion(`ai:${q.get("guess")}`);
        document.querySelector(".sg-guesses")?.scrollIntoView();
      }
      if (q.get("settings")) {
        await openSettings();
        if (q.get("settings") === "bottom") $("settings-body").scrollTop = 1e6;
      }
      if (q.get("finding")) showSuggestion(q.get("finding"));
      if (q.get("show")) await showOnMap(finding(q.get("finding")));
      if (q.get("tab")) setTab(q.get("tab"));
      if (q.get("mode")) setMode(q.get("mode"));
      if (q.get("path")) await navigate(q.get("path"));
      if (q.get("select")) {
        const t = state.view.tiles.find((x) => x.path === q.get("select"));
        if (t) select(t);
      }
      if (q.get("trash")) showPlan(await invoke("plan_path", { path: q.get("trash") }));
      if (q.get("live")) {
        F.summary.live = true;
        state.summary.live = true;
      }
      if (q.get("dupe")) {
        await refreshDupes();
        showDupe(F.dupes.groups[Number(q.get("dupe"))].id);
      }
      if (q.get("near")) {
        await refreshDupes();
        showDupe(F.dupes.groups.filter((g) => g.near)[Number(q.get("near"))].id);
      }
      const g = dupeGroup(state.dupe);
      if (q.get("marked")) {
        await refreshDupes();
        for (const x of F.dupes.groups.slice(0, Number(q.get("marked")))) state.marked.add(x.id);
        renderDupes();
      }
      if (q.get("dupeplan") && g) doDupes(state.marked.size ? [...state.marked] : [g.id]);
      if (q.get("intentional") && g) chooseIntentional(g.id, g.copies[1].path);
      if (q.get("remembered")) {
        F.dupes.remembered = 2;
        renderDupes();
        showRemembered();
      }
      if (q.get("settings")) {
        if (q.get("settings") === "on") await invoke("snapshots_on");
        if (q.get("settings") === "nofda")
          F.settings.schedule = { installed: true, time: "12:30", program: "/Applications/diskwise.app/Contents/MacOS/diskwise-app", last: { at: 1795950000, ok: true, message: "Saved, but without Full Disk Access some folders were left out.", folders: [], full_disk_access: false } };
        await openSettings();
      }
      if (q.get("ot")) {
        await refreshOverTime();
        showOt(q.get("ot"));
      }
      if (q.get("offer")) offerFolderOrder({ prefer: g.copies[0].path.replace(/\/[^/]+$/, ""), over: g.copies[1].path.replace(/\/[^/]+$/, "") });
    }, 150);
  });
})();
