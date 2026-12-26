import { invoke } from "@tauri-apps/api/core";

// Frameless window chrome controls (minimize / maximize / close / drag region).
// All operations call custom Rust commands on the main window, so we never need to
// widen capabilities/default.json beyond core:default and never touch innerHTML.

const DRAG_BLOCK_TAGS = new Set([
  "BUTTON",
  "A",
  "INPUT",
  "SELECT",
  "TEXTAREA",
  "LABEL",
  "SUMMARY",
]);

function isInteractiveTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  if (DRAG_BLOCK_TAGS.has(target.tagName)) return true;
  if (target.closest("[role='menu'], [role='menuitem'], [contenteditable='true']")) {
    return true;
  }
  return false;
}

export function setupWindowControls(): void {
  const minBtn = document.getElementById("win-min-btn");
  const maxBtn = document.getElementById("win-max-btn");
  const closeBtn = document.getElementById("win-close-btn");

  const setMaximized = (maximized: boolean): void => {
    document.documentElement.dataset.maximized = maximized ? "true" : "false";
    if (!maxBtn) return;
    maxBtn.setAttribute("aria-label", maximized ? "还原窗口" : "最大化");
    maxBtn.title = maximized ? "还原" : "最大化";
    maxBtn.querySelector(".win-icon-maximize")?.classList.toggle("hidden", maximized);
    maxBtn.querySelector(".win-icon-restore")?.classList.toggle("hidden", !maximized);
  };

  const syncMaximized = async (): Promise<void> => {
    try {
      const maximized = await invoke<boolean>("opakt_window_is_maximized");
      setMaximized(maximized);
    } catch {
      // Non-Tauri preview or transient IPC unavailability: keep default icon state.
    }
  };

  const toggleMaximize = async (): Promise<void> => {
    try {
      const maximized = await invoke<boolean>("opakt_window_toggle_maximize");
      setMaximized(maximized);
    } catch {
      await syncMaximized();
    }
  };

  minBtn?.addEventListener("click", () => {
    void invoke("opakt_window_minimize").catch(() => {});
  });

  maxBtn?.addEventListener("click", () => {
    void toggleMaximize();
  });

  closeBtn?.addEventListener("click", () => {
    void invoke("opakt_window_close").catch(() => {});
  });

  // Drag empty areas of the topbar; double-click empty areas to toggle maximize.
  // Interactive controls (buttons, theme menu, version badge) never trigger drag.
  //
  // Native-like threshold model: pressing the mouse button does NOT immediately enter
  // start_dragging's modal SC_MOVE loop, because a modal drag loop started on the first
  // click swallows the second click (WM_LBUTTONDBLCLK), breaking double-click maximize.
  // Instead, arm a pending drag on press and only invoke start_dragging once the pointer
  // moves past a small drag threshold (4 CSS px) while the button is held.
  interface PendingDrag {
    x: number;
    y: number;
    started: boolean;
  }
  let pendingDrag: PendingDrag | null = null;
  const DRAG_THRESHOLD_PX = 4;

  document.addEventListener("mousedown", (event) => {
    if (event.button !== 0 || (event.detail !== 1 && event.detail !== 2)) {
      return;
    }
    const target = event.target;
    if (!(target instanceof Element) || !target.closest(".topbar")) {
      pendingDrag = null;
      return;
    }
    if (isInteractiveTarget(target) || target.closest(".window-controls")) {
      pendingDrag = null;
      return;
    }
    event.preventDefault();
    if (event.detail >= 2) {
      // Double-click sequence: never arm drag; toggle happens on `dblclick` (after mouseup).
      pendingDrag = null;
      return;
    }
    pendingDrag = { x: event.clientX, y: event.clientY, started: false };
  });

  // Trigger maximize/restore on `dblclick` rather than the second `mousedown`, so the
  // final mouseup/click complete on the unmodified layout (matches native titlebar timing
  // and avoids the cursor landing over a newly repositioned button right after maximizing).
  document.addEventListener("dblclick", (event) => {
    if (event.button !== 0) return;
    const target = event.target;
    if (!(target instanceof Element) || !target.closest(".topbar")) {
      return;
    }
    if (isInteractiveTarget(target) || target.closest(".window-controls")) {
      return;
    }
    event.preventDefault();
    pendingDrag = null;
    void toggleMaximize();
  });

  document.addEventListener("mousemove", (event) => {
    const drag = pendingDrag;
    if (!drag || drag.started) return;
    if ((event.buttons & 1) === 0) {
      pendingDrag = null;
      return;
    }
    if (Math.hypot(event.clientX - drag.x, event.clientY - drag.y) >= DRAG_THRESHOLD_PX) {
      drag.started = true;
      void invoke("opakt_window_start_dragging")
        .catch(() => {})
        .finally(() => {
          pendingDrag = null;
        });
    }
  });

  window.addEventListener("mouseup", () => {
    pendingDrag = null;
  });
  window.addEventListener("blur", () => {
    pendingDrag = null;
  });

  // Keep icon & edge border in sync for OS-driven state changes (Aero Snap, taskbar, Alt+F4 restore).
  let resizeTimer: number | undefined;
  window.addEventListener("resize", () => {
    window.clearTimeout(resizeTimer);
    resizeTimer = window.setTimeout(() => {
      void syncMaximized();
    }, 25);
  });

  void syncMaximized();
}
