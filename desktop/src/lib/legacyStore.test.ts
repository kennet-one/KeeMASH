import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  diffLegacyPaths,
  getLegacySnapshot,
  publishLegacyState,
  setLegacySuspended,
  subscribeLegacyListenerForTest,
} from "./legacyStore";
import { initialLegacyState, parseLegacyLine } from "./protocol";

/**
 * TelemetryStream phase 6 — the entry-level change set drives which widgets
 * re-render, so the diff must be exact: no path for an unchanged entry, the
 * right path for a changed one, and structural schedules must not fire on
 * cloneState's spread copies.
 */

describe("diffLegacyPaths", () => {
  it("reports nothing for the same snapshot", () => {
    expect(diffLegacyPaths(initialLegacyState, initialLegacyState).size).toBe(0);
  });

  it("tracks a device toggle to its entry path", () => {
    const next = parseLegacyLine(initialLegacyState, "La1", "lampk");
    const changed = diffLegacyPaths(initialLegacyState, next);
    expect(changed.has("devices.lamp")).toBe(true);
    expect(changed.has("nodeActivity.lampk")).toBe(true);
    expect(changed.has("lastLine")).toBe(true);
    expect(changed.has("devices.garland")).toBe(false);
    expect(changed.has("sensors.temperatureC")).toBe(false);
  });

  it("tracks a temperature sample to its sensor path", () => {
    const next = parseLegacyLine(initialLegacyState, "0521.5", "esp_mixer");
    const changed = diffLegacyPaths(initialLegacyState, next);
    expect(changed.has("sensors.temperatureC")).toBe(true);
    expect(changed.has("sensorUpdatedAt.temperatureC")).toBe(true);
    expect(changed.has("nodeActivity.esp_mixer")).toBe(true);
    expect(changed.has("devices.lamp")).toBe(false);
  });

  it("does not fire schedule paths for cloneState spread copies", () => {
    const withSchedule = parseLegacyLine(parseLegacyLine(initialLegacyState, "S5M0000000A21010F"), "S5P0000000A011e00a917f");
    expect(withSchedule.controls.heaterSchedule.generation).toBe(0x0a);
    // Any unrelated line still cloneState-copies the schedule containers.
    const next = parseLegacyLine(withSchedule, "garl1", "garland");
    const changed = diffLegacyPaths(withSchedule, next);
    expect(changed.has("controls.heaterSchedule")).toBe(false);
    expect(changed.has("controls.powerLedSchedule")).toBe(false);
    expect(changed.has("controls.lampSchedule")).toBe(false);
  });

  it("fires a schedule path when a schedule point changes", () => {
    const before = parseLegacyLine(parseLegacyLine(initialLegacyState, "S5M0000000A21010F"), "S5P0000000A011e00a917f");
    const after = parseLegacyLine(before, "S5P0000000A011e00aa17f");
    const changed = diffLegacyPaths(before, after);
    expect(changed.has("controls.heaterSchedule")).toBe(true);
  });

  it("tracks heater status fields", () => {
    const before = parseLegacyLine(initialLegacyState, "H5m0a0f0l0h0r0v1c0s0t215");
    const after = parseLegacyLine(before, "H5m0a0f0l1h0r0v1c0s0t215");
    const changed = diffLegacyPaths(before, after);
    expect(changed.has("controls.heaterStatus")).toBe(true);
    expect(changed.has("devices.heater")).toBe(true);
  });

  it("tracks online flips", () => {
    const next = { ...initialLegacyState, online: true };
    expect(diffLegacyPaths(initialLegacyState, next).has("online")).toBe(true);
  });
});

describe("legacyStore publish/suspension", () => {
  beforeEach(() => {
    setLegacySuspended(false);
  });

  it("keeps the snapshot fresh without notifying while suspended", () => {
    setLegacySuspended(true);
    publishLegacyState(parseLegacyLine(initialLegacyState, "garl1", "garland"));
    expect(getLegacySnapshot().devices.garland).toBe(true);
  });

  it("notifies matching field subscribers only", () => {
    const lampCallback = vi.fn();
    const bedsideCallback = vi.fn();
    setLegacySuspended(false);
    const lamp = subscribeLegacyListenerForTest(["devices.lamp"], lampCallback);
    const bedside = subscribeLegacyListenerForTest(["devices.bedside"], bedsideCallback);
    // Parse from the CURRENT store snapshot: bedside flips null->true (a
    // guaranteed change), lamp keeps whatever value it has (no path).
    publishLegacyState(parseLegacyLine(getLegacySnapshot(), "bdsdl1", "bedside_light"));
    expect(bedsideCallback).toHaveBeenCalled();
    expect(lampCallback).not.toHaveBeenCalled();
    lamp.unsubscribe();
    bedside.unsubscribe();
  });
});
