/* Shroud desktop frontend — vanilla JS, talks to the Tauri Rust backend. */

(() => {
  "use strict";

  const $ = (id) => document.getElementById(id);
  const invoke = async (cmd, args = {}) => {
    if (!window.__TAURI__ || !window.__TAURI__.core) {
      throw new Error("Run this inside the Shroud desktop app.");
    }
    return window.__TAURI__.core.invoke(cmd, args);
  };

  const state = {
    queue: [],
    reports: [],
    excludes: [],
    lastReport: null,
    autoProtectEnabled: false,
  };

  const esc = (value) =>
    String(value == null ? "" : value)
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;");

  function toast(message) {
    const el = $("toast");
    el.textContent = message;
    el.classList.remove("hidden");
    clearTimeout(toast.timer);
    toast.timer = setTimeout(() => el.classList.add("hidden"), 3600);
  }

  function formatBytes(n) {
    const num = Number(n) || 0;
    if (num < 1024) return `${num} B`;
    if (num < 1024 * 1024) return `${(num / 1024).toFixed(1)} KB`;
    if (num < 1024 * 1024 * 1024) return `${(num / 1024 / 1024).toFixed(1)} MB`;
    return `${(num / 1024 / 1024 / 1024).toFixed(2)} GB`;
  }

  function splitPaths(raw) {
    return String(raw || "")
      .split(/\r?\n|,/)
      .map((s) => s.trim().replace(/^"|"$/g, ""))
      .filter(Boolean);
  }

  function parseExcludes() {
    const raw = $("opt-excludes").value || "";
    return raw
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
  }

  function loadSettings() {
    try {
      const saved = JSON.parse(localStorage.getItem("shroud.settings") || "{}");
      if (typeof saved.backup === "boolean") $("opt-backup").checked = saved.backup;
      if (typeof saved.randomize === "boolean") $("opt-randomize").checked = saved.randomize;
      if (typeof saved.removeGps === "boolean") $("opt-remove-gps").checked = saved.removeGps;
      if (typeof saved.removeDevice === "boolean") $("opt-remove-device").checked = saved.removeDevice;
      if (typeof saved.excludes === "string") $("opt-excludes").value = saved.excludes;
      if (typeof saved.autoFolders === "string") $("auto-folders").value = saved.autoFolders;
      if (saved.autoInterval) $("auto-interval").value = saved.autoInterval;
    } catch (_) {}
  }

  function saveSettings() {
    try {
      localStorage.setItem(
        "shroud.settings",
        JSON.stringify({
          backup: $("opt-backup").checked,
          randomize: $("opt-randomize").checked,
          removeGps: $("opt-remove-gps").checked,
          removeDevice: $("opt-remove-device").checked,
          excludes: $("opt-excludes").value,
          autoFolders: $("auto-folders").value,
          autoInterval: $("auto-interval").value,
        })
      );
    } catch (_) {}
  }

  function setAutoProtectUi(enabled, note) {
    state.autoProtectEnabled = !!enabled;
    const card = $("auto-protect-card");
    const status = $("auto-status");
    const button = $("auto-toggle");
    const settingsStatus = $("settings-auto-status");
    const settingsToggle = $("settings-auto-toggle");
    const settingsCard = $("settings-auto-card");
    card.classList.toggle("on", !!enabled);
    settingsCard.classList.toggle("on", !!enabled);
    status.textContent = enabled ? "ON" : "OFF";
    status.className = "tag" + (enabled ? " ok" : "");
    settingsStatus.textContent = enabled ? "ON" : "OFF";
    settingsStatus.className = "tag" + (enabled ? " ok" : "");
    if (settingsToggle) settingsToggle.checked = !!enabled;
    button.textContent = enabled ? "Turn off Auto Protect" : "Turn on Auto Protect";
    const message = note || (enabled
      ? "Auto Protect is on. New files in the watched folders will be cleaned automatically."
      : "Auto Protect is off. Nothing is being watched.");
    $("auto-note").textContent = message;
    $("settings-auto-note").textContent = message;
  }

  async function toggleAutoProtect() {
    const button = $("auto-toggle");
    const settingsToggle = $("settings-auto-toggle");
    button.disabled = true;
    try {
      if (state.autoProtectEnabled) {
        await invoke("stop_auto_protect");
        setAutoProtectUi(false, "Auto Protect is OFF. Nothing is being watched.");
        toast("Auto Protect is OFF.");
        return;
      }
      const folders = splitPaths($("auto-folders").value);
      if (!folders.length) {
        setAutoProtectUi(false, "Type a folder path to watch first, then turn Auto Protect on.");
        toast("Type a folder path to watch first.");
        return;
      }
      const interval = Math.max(2, parseInt($("auto-interval").value, 10) || 30);
      $("auto-interval").value = String(interval);
      await invoke("start_auto_protect", {
        paths: folders,
        excludes: parseExcludes(),
        interval,
        backup: $("opt-backup").checked,
        randomizeDates: $("opt-randomize").checked,
        removeGps: $("opt-remove-gps").checked,
        removeDevice: $("opt-remove-device").checked,
      });
      saveSettings();
      setAutoProtectUi(
        true,
        `Auto Protect is ON — watching ${folders.length} folder(s), checking every ${interval}s.`
      );
      toast("Auto Protect is ON.");
    } catch (e) {
      if (settingsToggle) settingsToggle.checked = state.autoProtectEnabled;
      toast(String(e));
    } finally {
      button.disabled = false;
    }
  }

  function wireAutoProtectEvents() {
    try {
      const listen = window.__TAURI__?.event?.listen;
      if (!listen) return;
      listen("auto-protect", (event) => {
        const payload = event?.payload || {};
        if (payload.kind === "report" && payload.report) {
          const report = payload.report;
          state.reports.unshift(report);
          renderRecent();
          renderVerification();
          if (report.error) {
            toast(`Auto Protect problem: ${report.error}`);
          } else if (report.changed) {
            const name = String(report.path).split(/[\\/]/).pop();
            toast(`Auto Protect cleaned: ${name}`);
          }
        } else if (payload.kind === "error") {
          toast(`Auto Protect problem: ${payload.message || "error"}`);
        } else if (payload.kind === "started" && payload.message) {
          $("auto-note").textContent = payload.message;
          $("settings-auto-note").textContent = payload.message;
        } else if (payload.kind === "stopped") {
          if (state.autoProtectEnabled) {
            setAutoProtectUi(false, "Auto Protect is OFF. Nothing is being watched.");
          }
        }
      });
    } catch (_) {}
  }

  function setTab(name) {
    document.querySelectorAll(".nav-item").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.tab === name);
    });
    document.querySelectorAll(".tab").forEach((section) => {
      section.classList.toggle("active", section.id === `tab-${name}`);
    });
    const titles = {
      dashboard: ["Start", "Remove hidden information from photos and videos without changing how they look."],
      queue: ["Files to clean", "Check what Shroud found before cleaning anything."],
      photo: ["Hidden Info", "See what private info is inside a photo — and what is left after cleaning."],
      verification: ["Results", "Shroud checks every file before replacing the original."],
      settings: ["Settings", "Turn Auto Protect on/off, choose cleaning options, or restore a backup."],
    };
    const [title, subtitle] = titles[name] || titles.dashboard;
    $("page-title").textContent = title;
    $("page-subtitle").textContent = subtitle;
  }

  function renderQueue() {
    $("stat-files").textContent = String(state.queue.length);
    $("queue-count").textContent = String(state.queue.length);
    const totalBytes = state.queue.reduce((sum, f) => sum + (f.size || 0), 0);
    $("queue-summary").textContent = state.queue.length
      ? `${state.queue.length} file(s) ready to clean · ${formatBytes(totalBytes)}`
      : "No files yet.";
    const el = $("queue-list");
    if (!state.queue.length) {
      el.className = "list empty";
      el.textContent = "No files yet. Go to Start and find a photo or folder.";
      return;
    }
    el.className = "list";
    el.innerHTML = state.queue
      .map(
        (f) => `<div class="item">
          <div class="item-main">
            <span class="item-title">${esc(f.path)}</span>
            <span class="item-sub">${esc(f.format)} · ${formatBytes(f.size)}</span>
          </div>
          <span class="row-tags">
            <button class="btn ghost small" type="button" data-inspect-path="${esc(f.path)}">Check hidden info</button>
            <span class="tag">${esc(f.format)}</span>
          </span>
        </div>`
      )
      .join("");
    $("sanitize-btn").disabled = false;
  }

  function renderRecent() {
    const el = $("recent-list");
    if (!state.reports.length) {
      el.className = "list empty";
      el.textContent = "Nothing yet. Find files to get started.";
      return;
    }
    el.className = "list";
    el.innerHTML = state.reports
      .slice(0, 8)
      .map((r) => {
        const status = r.error ? "FAILED" : r.changed ? "CLEANED" : "NOTHING HIDDEN";
        const cls = r.error ? "fail" : "ok";
        const removed = (r.removed || []).length;
        const detail = r.error
          ? esc(r.error)
          : r.changed
            ? `${removed} hidden item(s) removed`
            : "No hidden info — file left alone";
        return `<div class="item">
          <div class="item-main">
            <span class="item-title">${esc(r.path)}</span>
            <span class="item-sub">${detail}</span>
          </div>
          <span class="tag ${cls}">${status}</span>
        </div>`;
      })
      .join("");
  }

  function friendlyCheckName(name) {
    const labels = {
      pixel_sha256: "photo looks identical",
      dimensions: "same width & height",
      icc_profile: "colours / profile kept",
      orientation: "rotation kept",
      structural: "file structure intact",
      video_streams: "video & audio streams kept",
      video_packets: "video & audio data unchanged",
      video_ffprobe: "video check",
    };
    return labels[name] || name;
  }

  function renderMetaEntries(el, entries, mode) {
    if (!entries || !entries.length) {
      el.className = "list empty";
      el.textContent = mode === "before"
        ? "No embedded metadata found."
        : "Nothing left — clean.";
      return;
    }
    el.className = "list";
    el.innerHTML = entries
      .map((entry) => {
        const hidden = mode === "before" && entry.strippable;
        const label = hidden
          ? "WILL BE REMOVED"
          : entry.strippable
            ? "STAYS (rotation)"
            : "STAYS";
        return `<div class="meta-item ${hidden ? "hidden-meta" : "meta-keep"}">
          <div class="item-main">
            <span class="item-title">${esc(entry.name)}</span>
            <span class="item-sub">${esc(entry.detail || entry.kind)} · ${formatBytes(entry.bytes)}</span>
          </div>
          <span class="tag ${hidden ? "fail" : "ok"}">${label}</span>
        </div>`;
      })
      .join("");
  }

  function renderPhotoPreview(preview) {
    $("photo-result").classList.remove("hidden");
    $("photo-format").textContent = preview.format;
    const hiddenCount = (preview.before_metadata || []).filter((e) => e.strippable).length;
    $("photo-hidden-count").textContent = preview.changed
      ? `${Math.max(hiddenCount, (preview.removed || []).length)} item(s)`
      : "0 — nothing hidden";
    const v = preview.verification;
    const verifyText = v ? (v.passed ? "PASSED" : "FAILED") : "preview only";
    $("photo-verify").textContent = verifyText;
    $("photo-status").textContent = preview.changed ? "PRIVATE DATA FOUND" : "NOTHING HIDDEN";
    $("photo-status").className = "tag" + (preview.changed ? " fail" : " ok");

    renderMetaEntries($("photo-before"), preview.before_metadata || [], "before");
    renderMetaEntries($("photo-after"), preview.after_metadata || [], "after");

    const checksEl = $("photo-checks");
    if (v && (v.checks || []).length) {
      checksEl.className = "list";
      checksEl.innerHTML = v.checks
        .map((check) => `<div class="meta-item meta-keep">
          <div class="item-main">
            <span class="item-title">${esc(friendlyCheckName(check.name))}</span>
            <span class="item-sub">${esc(check.detail)}</span>
          </div>
          <span class="tag ${check.passed ? "ok" : "fail"}">${check.passed ? "PASS" : "FAIL"}</span>
        </div>`)
        .join("");
    } else {
      checksEl.className = "list empty";
      checksEl.textContent = "Preview only — full stream/packet verification runs when saving a video.";
    }

    const b = preview.before_probe;
    const a = preview.after_probe;
    const parts = [];
    if (b && a && b.pixel_sha256 && a.pixel_sha256) {
      parts.push(`photo identical: ${b.pixel_sha256 === a.pixel_sha256 ? "yes" : "NO"} · ${b.pixel_sha256.slice(0, 16)}…`);
    }
    if (b && a && b.width != null && a.width != null) {
      parts.push(`size: ${b.width}×${b.height} → ${a.width}×${a.height}`);
    }
    const warnings = (v && v.warnings) || [];
    if (warnings.length) parts.push(`warnings: ${warnings.join("; ")}`);
    $("photo-hashes").textContent = parts.join(" · ");
  }

  async function inspectPhoto(rawPath) {
    const path = String(rawPath || "").trim().replace(/^"|"$/g, "");
    if (!path) {
      toast("Enter a photo path first.");
      return;
    }
    const btn = $("photo-inspect-btn");
    btn.disabled = true;
    btn.textContent = "Checking…";
    $("photo-note").textContent = "Reading the photo without changing it…";
    try {
      const preview = await invoke("inspect_preview", { path });
      $("photo-note").textContent = preview.changed
        ? `Found ${preview.removed.length} hidden item(s): ${preview.removed.join(", ")}`
        : "Nothing hidden in this file — it is already clean.";
      renderPhotoPreview(preview);
    } catch (e) {
      $("photo-note").textContent = String(e);
      $("photo-result").classList.add("hidden");
      $("photo-status").textContent = "ERROR";
      $("photo-status").className = "tag fail";
      toast(String(e));
    } finally {
      btn.disabled = false;
      btn.textContent = "Show hidden info";
    }
  }

  function renderVerification() {
    const el = $("verification-list");
    const rows = state.reports.filter((r) => r.verification || r.error);
    if (!rows.length) {
      el.className = "list empty";
      el.textContent = "No results yet. Clean a file and its result will show here.";
      return;
    }
    el.className = "list";
    el.innerHTML = rows
      .slice()
      .reverse()
      .map((r) => {
        if (r.error) {
          return `<div class="item">
            <div class="item-main">
              <span class="item-title">${esc(r.path)}</span>
              <span class="item-sub">${esc(r.error)}</span>
            </div>
            <span class="tag fail">FAILED</span>
          </div>`;
        }
        const v = r.verification;
        const failed = v.checks.filter((c) => !c.passed).length;
        const detail = v.checks
          .map((c) => `${c.passed ? "✓" : "✗"} ${friendlyCheckName(c.name)}`)
          .join(" · ");
        const warnings = (v.warnings || []).length
          ? ` · note: ${v.warnings.join("; ")}`
          : "";
        const backup = r.backup_sha256 ? " · backup saved" : "";
        return `<div class="item">
          <div class="item-main">
            <span class="item-title">${esc(r.path)}</span>
            <span class="item-sub">${esc(detail + warnings + backup)}</span>
          </div>
          <span class="tag ${failed ? "fail" : "ok"}">${failed ? "FAILED" : "PASSED"}</span>
        </div>`;
      })
      .join("");
  }

  async function doScan() {
    const paths = splitPaths($("path-input").value);
    if (!paths.length) {
      toast("Type a file or folder path first.");
      return;
    }
    const btn = $("scan-btn");
    btn.disabled = true;
    btn.textContent = "Looking…";
    $("scan-note").textContent = "";
    try {
      const files = await invoke("scan_paths", {
        paths,
        excludes: parseExcludes(),
      });
      state.queue = files || [];
      state.reports = [];
      renderQueue();
      renderRecent();
      renderVerification();
      $("scan-note").textContent = state.queue.length
        ? `Found ${state.queue.length} file(s). Opening Files so you can clean them.`
        : "No supported photos or videos found in that path.";
      if (state.queue.length) setTab("queue");
      toast(
        state.queue.length
          ? `Found ${state.queue.length} file(s).`
          : "No supported photos or videos found."
      );
    } catch (e) {
      $("scan-note").textContent = String(e);
      toast(String(e));
    } finally {
      btn.disabled = false;
      btn.textContent = "Find files";
    }
  }

  async function doSanitize() {
    if (!state.queue.length) return;
    const btn = $("sanitize-btn");
    const dryRun = $("opt-dry-run").checked;
    btn.disabled = true;
    btn.textContent = dryRun ? "Testing…" : "Cleaning…";
    $("stat-last").textContent = "working…";
    try {
      const reports = await invoke("sanitize_files", {
        paths: state.queue.map((f) => f.path),
        backup: $("opt-backup").checked,
        dryRun: $("opt-dry-run").checked,
        randomizeDates: $("opt-randomize").checked,
        removeGps: $("opt-remove-gps").checked,
        removeDevice: $("opt-remove-device").checked,
      });
      state.reports = reports || [];
      renderRecent();
      renderVerification();
      const errors = state.reports.filter((r) => r.error).length;
      const changed = state.reports.filter((r) => !r.error && r.changed).length;
      $("stat-last").textContent = errors
        ? `${errors} failed`
        : dryRun
          ? `${changed} would be cleaned`
          : `${changed} cleaned`;
      if (!errors) $("stat-verified").textContent = dryRun ? "test passed" : "all passed";
      $("opt-dry-run").checked = false;
      toast(
        errors
          ? `Finished with problems: ${changed} cleaned, ${errors} failed.`
          : dryRun
            ? `Test finished: ${changed} file(s) would be cleaned. Nothing was changed.`
            : `Done: ${changed} file(s) cleaned and checked.`
      );
      setTab("verification");
    } catch (e) {
      $("stat-last").textContent = "problem";
      toast(String(e));
    } finally {
      btn.disabled = false;
      btn.textContent = "Clean these files";
    }
  }

  async function doVerifySingle() {
    const raw = $("verify-input").value.trim().replace(/^"|"$/g, "");
    if (!raw) {
      toast("Type a file path first.");
      return;
    }
    try {
      const report = await invoke("verify_file", { path: raw });
      state.reports.unshift({
        path: report.path,
        format: report.format,
        changed: false,
        removed: [],
        verification: {
          passed: true,
          checks: [{ name: "structural probe", passed: true, detail: "file opened and parsed successfully" }],
          warnings: [],
        },
        backup_sha256: null,
        error: null,
      });
      renderRecent();
      renderVerification();
      setTab("verification");
      toast("File checked — looks valid.");
    } catch (e) {
      toast(String(e));
    }
  }

  async function doRestore() {
    const sha = $("restore-sha").value.trim();
    if (!sha) {
      toast("Paste a backup code first.");
      return;
    }
    const to = $("restore-to").value.trim();
    try {
      const report = await invoke("restore_backup", {
        sha256: sha,
        to: to || null,
      });
      $("restore-note").textContent = `Original file restored (${formatBytes(report.size)}) to ${report.restored_to}`;
      toast("Original restored.");
    } catch (e) {
      $("restore-note").textContent = String(e);
      toast(String(e));
    }
  }

  function wireDragDrop() {
    try {
      const webview = window.__TAURI__?.webview?.getCurrentWebview?.();
      if (!webview?.onDragDropEvent) return;
      webview.onDragDropEvent((event) => {
        if (event.payload?.type === "drop") {
          $("path-input").value = (event.payload.paths || []).join(", ");
          doScan();
        }
      });
    } catch (_) {}
  }

  document.addEventListener("DOMContentLoaded", () => {
    document.querySelectorAll(".nav-item").forEach((btn) => {
      btn.addEventListener("click", () => setTab(btn.dataset.tab));
    });
    $("scan-btn").addEventListener("click", doScan);
    $("path-input").addEventListener("keydown", (e) => {
      if (e.key === "Enter") doScan();
    });
    $("sanitize-btn").addEventListener("click", doSanitize);
    $("refresh-queue").addEventListener("click", () => {
      state.reports = [];
      renderRecent();
      renderVerification();
    });
    $("verify-single-btn").addEventListener("click", doVerifySingle);
    $("restore-btn").addEventListener("click", doRestore);
    $("photo-inspect-btn").addEventListener("click", () => inspectPhoto($("photo-input").value));
    $("photo-input").addEventListener("keydown", (e) => {
      if (e.key === "Enter") inspectPhoto($("photo-input").value);
    });
    $("queue-list").addEventListener("click", (e) => {
      const btn = e.target.closest("[data-inspect-path]");
      if (!btn) return;
      $("photo-input").value = btn.dataset.inspectPath || "";
      setTab("photo");
      inspectPhoto($("photo-input").value);
    });
    $("auto-toggle").addEventListener("click", toggleAutoProtect);
    $("settings-auto-toggle").addEventListener("change", () => {
      const wanted = $("settings-auto-toggle").checked;
      if (wanted !== state.autoProtectEnabled) toggleAutoProtect();
    });
    document
      .querySelectorAll("#tab-settings input, #auto-folders, #auto-interval")
      .forEach((input) => {
        input.addEventListener("change", saveSettings);
      });
    loadSettings();
    setAutoProtectUi(false);
    renderQueue();
    renderRecent();
    renderVerification();
    wireDragDrop();
    wireAutoProtectEvents();
  });
})();
