import { useSyncExternalStore } from "react";
import type { GpuResidencySnapshot, ResourceSample } from "../types";

/**
 * TelemetryStream phase 2 — per-slice monitor stores.
 *
 * Resource samples arrive at ~1 Hz and the GPU residency snapshot at the
 * profile cadence. Holding them in AppController state meant the entire
 * AppServices context re-rendered every second, dragging every mounted
 * widget through reconciliation. These external stores let ONLY the monitor
 * widgets that actually display the data re-render.
 */

let resourceHistory: ResourceSample[] = [];
const resourceListeners = new Set<() => void>();

export function appendResourceSample(sample: ResourceSample): void {
  resourceHistory = [...resourceHistory.slice(-89), sample];
  for (const listener of resourceListeners) listener();
}

export function useResourceHistory(): ResourceSample[] {
  return useSyncExternalStore(
    (listener) => {
      resourceListeners.add(listener);
      return () => {
        resourceListeners.delete(listener);
      };
    },
    () => resourceHistory,
  );
}

let gpuResidencySnapshot: GpuResidencySnapshot | null = null;
const gpuListeners = new Set<() => void>();

export function setGpuResidencySnapshot(next: GpuResidencySnapshot | null): void {
  gpuResidencySnapshot = next;
  for (const listener of gpuListeners) listener();
}

export function useGpuResidency(): GpuResidencySnapshot | null {
  return useSyncExternalStore(
    (listener) => {
      gpuListeners.add(listener);
      return () => {
        gpuListeners.delete(listener);
      };
    },
    () => gpuResidencySnapshot,
  );
}
