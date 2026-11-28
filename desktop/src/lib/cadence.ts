import { useEffect } from "react";

/**
 * TelemetryStream cadence policy — the single source of truth for every
 * periodic refresh in the app. All intervals live here as named entries so
 * tuning the polling budget happens in one place, and every timer is gated
 * through `useCadence` (which the L2 background mode turns off by passing
 * `null` while the window is hidden in the tray).
 */
export const CADENCE = {
  /** Visible-node latency probe driver (echo RTT refresh). */
  latencyTick: 1_000,
  /** Memory diagnostic status while a test is running. */
  memoryTestActive: 1_000,
  /** Memory diagnostic status while idle. */
  memoryTestIdle: 10_000,
  /** cocoindex-code daemon status. */
  cccStatus: 5_000,
  /** Floor for GPU residency sampling (profile telemetryIntervalMs wins if larger). */
  gpuResidencyFloor: 1_000,
  /** Graphics runtime status (push events cover changes; this is the safety net). */
  graphicsRuntime: 5_000,
  /** Serial keepalive for the commissioning link. */
  serialKeepalive: 5 * 60_000,
} as const;

/**
 * Interval hook with a uniform gating contract: `intervalMs === null` means
 * "paused" (no timer at all — used by L2 background mode). `immediate` runs
 * the callback once when the timer activates, matching the previous
 * refresh-on-activation behavior of the monitor polls.
 */
export function useCadence(
  callback: () => void,
  intervalMs: number | null,
  options: { immediate?: boolean } = {},
): void {
  const { immediate } = options;
  useEffect(() => {
    if (intervalMs === null) return;
    if (immediate) callback();
    const timer = window.setInterval(callback, intervalMs);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- cadence contract: callback identity is part of the gating decision
  }, [callback, intervalMs, immediate]);
}
