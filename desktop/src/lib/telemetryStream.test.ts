import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Coalescer } from "./telemetryStream";

describe("Coalescer", () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });

  it("batches lines that arrive inside the delay window into one flush", () => {
    const batches: string[][] = [];
    const coalescer = new Coalescer<string>((batch) => batches.push(batch), 16);
    coalescer.push("a");
    coalescer.push("b");
    coalescer.push("c");
    expect(batches).toEqual([]);
    vi.advanceTimersByTime(16);
    expect(batches).toEqual([["a", "b", "c"]]);
  });

  it("flushes immediately when the burst guard trips", () => {
    const batches: number[][] = [];
    const coalescer = new Coalescer<number>((batch) => batches.push(batch), 16, 4);
    coalescer.push(1);
    coalescer.push(2);
    coalescer.push(3);
    expect(batches).toEqual([]);
    coalescer.push(4);
    expect(batches).toEqual([[1, 2, 3, 4]]);
    vi.advanceTimersByTime(32);
    expect(batches).toEqual([[1, 2, 3, 4]]);
  });

  it("schedules exactly one timer per delay window", () => {
    const batches: string[][] = [];
    const coalescer = new Coalescer<string>((batch) => batches.push(batch), 16);
    coalescer.push("x");
    vi.advanceTimersByTime(8);
    coalescer.push("y");
    vi.advanceTimersByTime(8);
    // 16 ms after the first push the window closes; "y" rides the same flush.
    expect(batches).toEqual([["x", "y"]]);
    vi.advanceTimersByTime(16);
    expect(batches).toEqual([["x", "y"]]);
  });

  it("dispose flushes pending lines without losing them", () => {
    const batches: string[][] = [];
    const coalescer = new Coalescer<string>((batch) => batches.push(batch), 16);
    coalescer.push("late");
    coalescer.dispose();
    expect(batches).toEqual([["late"]]);
    vi.advanceTimersByTime(32);
    expect(batches).toEqual([["late"]]);
  });
});
