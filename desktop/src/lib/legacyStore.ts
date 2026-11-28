import { useCallback, useRef, useSyncExternalStore } from "react";
import { initialLegacyState, type LegacyState } from "./protocol";

/**
 * TelemetryStream phase 6 — legacyState leaves the AppController.
 *
 * Every KeeLink line used to setLegacyState() on the controller, which
 * re-created the appServices context value and re-rendered every module
 * widget (~12 per page) even though a typical line only concerns one node.
 * The store keeps the same LegacyState object graph, but publishes with an
 * entry-level change set ("devices.lamp", "sensors.temperatureC",
 * "nodeActivity.lampk", ...) and notifies only widgets whose declared field
 * paths intersect the change set. While the window is hidden to tray the
 * store stays suspended: the snapshot keeps advancing, but nothing notifies;
 * on show a single flush re-renders the subscribed widgets.
 */

interface StoreListener {
  fields: ReadonlySet<string>;
  callback: () => void;
  dirty: boolean;
}

let snapshot: LegacyState = initialLegacyState;
let suspended = false;
const listeners = new Set<StoreListener>();

function diffRecordEntries(
  previous: Record<string, unknown>,
  next: Record<string, unknown>,
  container: string,
  changed: Set<string>,
): void {
  for (const key of Object.keys(previous)) {
    // Direct compare: null is a valid entry value (unknown device state).
    if (previous[key] !== next[key]) changed.add(`${container}.${key}`);
  }
  for (const key of Object.keys(next)) {
    if (!(key in previous)) changed.add(`${container}.${key}`);
  }
}

function diffHeaterStatus(previous: LegacyState["controls"]["heaterStatus"], next: LegacyState["controls"]["heaterStatus"], changed: Set<string>): void {
  let differs = false;
  for (const key of Object.keys(previous) as Array<keyof typeof previous>) {
    if (previous[key] !== next[key]) {
      differs = true;
      break;
    }
  }
  if (!differs) {
    for (const key of Object.keys(next) as Array<keyof typeof previous>) {
      if (previous[key] !== next[key]) {
        differs = true;
        break;
      }
    }
  }
  if (differs) changed.add("controls.heaterStatus");
}

interface ScheduleDiffShape {
  generation: number;
  enabled: boolean;
  persistenceEnabled: boolean;
  clockValid: boolean;
  activeIndex: number | null;
  nextIndex?: number | null;
  outputOn?: boolean;
  diagnostics: unknown;
  points: Array<unknown>;
}

function diffScheduleState(previous: ScheduleDiffShape, next: ScheduleDiffShape, path: string, changed: Set<string>): void {
  if (previous === next) return;
  const scalarDiffers = previous.generation !== next.generation
    || previous.enabled !== next.enabled
    || previous.persistenceEnabled !== next.persistenceEnabled
    || previous.clockValid !== next.clockValid
    || previous.activeIndex !== next.activeIndex
    || previous.nextIndex !== next.nextIndex
    || previous.outputOn !== next.outputOn
    || previous.diagnostics !== next.diagnostics;
  let differs = scalarDiffers || previous.points.length !== next.points.length;
  if (!differs) {
    for (let index = 0; index < previous.points.length; index += 1) {
      if (previous.points[index] !== next.points[index]) {
        differs = true;
        break;
      }
    }
  }
  if (differs) changed.add(path);
}

/** Entry-level change set between two LegacyState snapshots. */
export function diffLegacyPaths(previous: LegacyState, next: LegacyState): Set<string> {
  const changed = new Set<string>();
  if (previous === next) return changed;
  if (previous.online !== next.online) changed.add("online");
  if (previous.lastLine !== next.lastLine) changed.add("lastLine");
  if (previous.notificationKey !== next.notificationKey) changed.add("notificationKey");
  if (previous.commandError !== next.commandError) changed.add("commandError");
  diffRecordEntries(previous.devices, next.devices, "devices", changed);
  diffRecordEntries(previous.sensors, next.sensors, "sensors", changed);
  diffRecordEntries(previous.sensorUpdatedAt, next.sensorUpdatedAt, "sensorUpdatedAt", changed);
  if (previous.typedSensors !== next.typedSensors) changed.add("typedSensors");
  diffRecordEntries(previous.nodeActivity, next.nodeActivity, "nodeActivity", changed);
  const previousControls = previous.controls;
  const nextControls = next.controls;
  const scalarControls: Array<"turboMode" | "humidifierColor" | "humidifierWaterLevel" | "heaterMode" | "heaterTargetC"> = [
    "turboMode",
    "humidifierColor",
    "humidifierWaterLevel",
    "heaterMode",
    "heaterTargetC",
  ];
  for (const key of scalarControls) {
    if (previousControls[key] !== nextControls[key]) changed.add(`controls.${key}`);
  }
  if (previousControls.choinkaStatus !== nextControls.choinkaStatus) changed.add("controls.choinkaStatus");
  if (previousControls.heaterClimate !== nextControls.heaterClimate) changed.add("controls.heaterClimate");
  if (previousControls.heaterSource !== nextControls.heaterSource) changed.add("controls.heaterSource");
  diffHeaterStatus(previousControls.heaterStatus, nextControls.heaterStatus, changed);
  diffScheduleState(previousControls.heaterSchedule, nextControls.heaterSchedule, "controls.heaterSchedule", changed);
  diffScheduleState(previousControls.powerLedSchedule, nextControls.powerLedSchedule, "controls.powerLedSchedule", changed);
  diffScheduleState(previousControls.lampSchedule, nextControls.lampSchedule, "controls.lampSchedule", changed);
  return changed;
}

function notify(changed: ReadonlySet<string>): void {
  if (changed.size === 0) return;
  for (const listener of [...listeners]) {
    if (listener.dirty) continue; // re-render already scheduled; it reads the latest snapshot
    let relevant = false;
    for (const field of listener.fields) {
      if (changed.has(field)) {
        relevant = true;
        break;
      }
    }
    if (relevant) {
      listener.dirty = true;
      listener.callback();
    }
  }
}

/** Publish a fresh snapshot from the KeeLink stream. Never call with a stale clone. */
export function publishLegacyState(next: LegacyState): void {
  if (next === snapshot) return;
  const changed = diffLegacyPaths(snapshot, next);
  snapshot = next;
  if (suspended) return;
  notify(changed);
}

/** Current snapshot (stream-fresh even while suspended). */
export function getLegacySnapshot(): LegacyState {
  return snapshot;
}

/**
 * L2 suspension: while hidden to tray the store keeps the snapshot fresh but
 * notifies nobody (no reconciliation without paint). On unsuspend every
 * listener flushes once with the accumulated state.
 */
export function setLegacySuspended(next: boolean): void {
  if (suspended === next) return;
  suspended = next;
  if (!next) {
    for (const listener of [...listeners]) {
      listener.dirty = true;
      listener.callback();
    }
  }
}

function subscribeLegacyListener(fields: readonly string[], callback: () => void): { listener: StoreListener; unsubscribe: () => void } {
  const listener: StoreListener = { fields: new Set(fields), callback, dirty: false };
  listeners.add(listener);
  return {
    listener,
    unsubscribe: () => {
      listeners.delete(listener);
    },
  };
}

/** Test-only: subscribe a plain callback to field paths. */
export function subscribeLegacyListenerForTest(fields: readonly string[], callback: () => void): { unsubscribe: () => void } {
  return subscribeLegacyListener(fields, callback);
}

/**
 * Subscribe a widget to the legacy stream. `fields` lists the entry-level
 * state paths the widget renders (see diffLegacyPaths); the widget only
 * re-renders when one of them changes. Pass a module-level constant.
 */
export function useLegacyState(fields: readonly string[]): LegacyState {
  const cacheRef = useRef<LegacyState | null>(null);
  const listenerRef = useRef<StoreListener | null>(null);
  const fieldsRef = useRef(fields);
  fieldsRef.current = fields;

  const getSnapshot = useCallback((): LegacyState => {
    const listener = listenerRef.current;
    // Only a notified (or freshly mounted) hook may advance its cache: a
    // parent-driven re-render with no relevant change returns the cached
    // snapshot, so useSyncExternalStore bails out instead of tearing.
    if (listener && listener.dirty) {
      listener.dirty = false;
      cacheRef.current = snapshot;
    }
    if (cacheRef.current === null) cacheRef.current = snapshot;
    return cacheRef.current;
  }, []);

  const subscribe = useCallback((callback: () => void): (() => void) => {
    const { listener, unsubscribe } = subscribeLegacyListener(fieldsRef.current, callback);
    listenerRef.current = listener;
    return () => {
      if (listenerRef.current === listener) listenerRef.current = null;
      unsubscribe();
    };
  }, []);

  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}
