import { useEffect, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { setLegacySuspended } from "./legacyStore";

/**
 * L2 background mode visibility signal.
 *
 * The Rust shell emits "l2-visibility" with `false` when the main window is
 * hidden to tray and `true` when it is shown again. Polling loops subscribe
 * and throttle themselves while hidden so the background process stays cheap
 * while keeping the mesh link alive.
 *
 * Outside Tauri (vite dev in a plain browser) there is no shell and no event:
 * the app is always "visible", so the subscription resolves to a no-op.
 */
export function onL2Visibility(
  callback: (visible: boolean) => void,
): Promise<UnlistenFn> {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
    return Promise.resolve(() => {});
  }
  return listen<boolean>("l2-visibility", (event) => callback(event.payload));
}

let cachedVisible = true;
const hiddenListeners = new Set<(visible: boolean) => void>();
let wirePromise: Promise<void> | null = null;

function publish(visible: boolean) {
  cachedVisible = visible;
  // TelemetryStream phase 6: the legacyStore suspends notifications while
  // hidden (snapshot stays fresh, nothing re-renders) and flushes on show.
  setLegacySuspended(!visible);
  for (const listener of hiddenListeners) listener(visible);
}

/** Pull the real window state from the shell. */
function syncFromShell(): void {
  invoke<boolean>("l2_query_visibility")
    .then(publish)
    .catch(() => undefined);
}

function ensureWired() {
  if (!wirePromise) {
    wirePromise = onL2Visibility(publish)
      .then((unlisten) => {
        // Keep the subscription alive for the whole app session.
        void unlisten;
        // Pull model: a --start-hidden boot emits l2-visibility=false before
        // the webview mounts, so no listener hears it and the optimistic
        // "visible" cache would keep the whole foreground workload running
        // in tray. Ask the shell for the real state once the listener is up.
        if ("__TAURI_INTERNALS__" in window) {
          syncFromShell();
        }
      });
    // External shows (Win32 ShowWindow from the admin bridge, 0.15.15) never
    // reach show_main_window, and Windows may deny the accompanying
    // SetForegroundWindow (foreground lock) so no Focused event fires
    // either. The browser visibilitychange fires on ANY host-window
    // visibility flip and the DOM focus event on any click - re-query the
    // real state there. publish() is idempotent, so extra syncs are free.
    document.addEventListener("visibilitychange", () => syncFromShell());
    window.addEventListener("focus", () => syncFromShell());
  }
  return wirePromise;
}

/** Is the main window currently visible? (cached; false in tray mode) */
export function l2VisibleNow(): boolean {
  return cachedVisible;
}

/** Subscribe to visibility changes; returns an unsubscribe function. */
export function subscribeL2Visibility(callback: (visible: boolean) => void): () => void {
  hiddenListeners.add(callback);
  void ensureWired();
  return () => hiddenListeners.delete(callback);
}

/** React hook: true while the window is visible, false while hidden to tray. */
export function useL2Visible(): boolean {
  const [visible, setVisible] = useState(cachedVisible);
  useEffect(() => subscribeL2Visibility(setVisible), []);
  return visible;
}

/** Interval the L2 background (hidden) mode uses for mesh telemetry polls. */
export const L2_HIDDEN_CLIMATE_INTERVAL_MS = 60_000 as const;
