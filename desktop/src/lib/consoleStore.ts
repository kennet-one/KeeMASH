import { useSyncExternalStore } from "react";
import type { ConsoleEntry } from "../components/ControlsView";

/**
 * TelemetryStream phase 3 — console entries leave the AppController.
 *
 * node0 streams ~2 log lines/s over KeeLink, and every flush used to
 * setEntries() on the AppController: the whole application tree reconciled
 * per log batch even while the window was hidden to tray. The store keeps
 * the ring at the same 300-entry cap; only the console widget subscribes.
 */

const RING_LIMIT = 300;

let entries: ConsoleEntry[] = [];
let nextId = 0;
const listeners = new Set<() => void>();

export function appendConsoleLine(direction: ConsoleEntry["direction"], text: string): void {
  nextId += 1;
  const entry: ConsoleEntry = { id: nextId, timestamp: Date.now(), direction, text };
  entries = [...entries.slice(-(RING_LIMIT - 1)), entry];
  for (const listener of listeners) listener();
}

export function useConsoleEntries(): ConsoleEntry[] {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => entries,
  );
}
