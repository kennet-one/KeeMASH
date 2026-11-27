import { listen, type UnlistenFn } from "@tauri-apps/api/event";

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

/** Interval the L2 background (hidden) mode uses for mesh telemetry polls. */
export const L2_HIDDEN_CLIMATE_INTERVAL_MS = 60_000 as const;
