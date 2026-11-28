/**
 * TelemetryStream — front-side coalescing for the KeeLink push stream.
 *
 * node0 pushes a WSS frame per log line / event / heartbeat, and each frame
 * arrives as a separate Tauri IPC task, so React re-renders once per line when
 * handlers call setState directly. The coalescer collects lines that arrive in
 * the same burst and hands them to the app in one batch, collapsing a log
 * burst of N lines into a single render pass.
 *
 * Flush policy:
 *  - visible window: at most `maxDelayMs` (one frame at 60 Hz) of latency;
 *  - burst guard: `maxBatch` pending lines flush immediately (never let a
 *    hot stream grow the queue unbounded);
 *  - hidden window: browser timer clamping throttles to ~1 s, which is fine
 *    because the L2 background mode detaches the UI tree while hidden.
 */
export class Coalescer<T> {
  private queue: T[] = [];
  private timer: number | null = null;

  constructor(
    private readonly flush: (batch: T[]) => void,
    private readonly maxDelayMs = 16,
    private readonly maxBatch = 64,
  ) {}

  push(item: T): void {
    this.queue.push(item);
    if (this.queue.length >= this.maxBatch) {
      this.cancelTimer();
      this.flushNow();
      return;
    }
    if (this.timer === null) {
      this.timer = setTimeout(() => {
        this.timer = null;
        this.flushNow();
      }, this.maxDelayMs) as unknown as number;
    }
  }

  /** Flush whatever is pending (effect cleanup must not lose lines). */
  dispose(): void {
    this.cancelTimer();
    this.flushNow();
  }

  private flushNow(): void {
    if (this.queue.length === 0) return;
    const batch = this.queue;
    this.queue = [];
    this.flush(batch);
  }

  private cancelTimer(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }
}
