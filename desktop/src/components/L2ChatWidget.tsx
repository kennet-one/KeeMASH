import { Bot, Coins, RefreshCw, Send, Sparkles, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { bridge } from "../lib/bridge";
import { useAppServices } from "../core/appServices";
import type { L2ChatMessage, L2ChatResult, L2ChatStatus } from "../types";

type Bubble = { role: "user" | "assistant" | "error"; content: string };

const MAX_BUBBLES = 40;

/**
 * L2 — Kennet's digital piece: the in-app AI contact with the live house
 * context. The Rust backend (l2_chat.rs) injects system-map + company-vision
 * + current-context + the L2's own memory; the widget is just the surface.
 */
export function L2ChatWidget() {
  const { meshStatus } = useAppServices();
  const [bubbles, setBubbles] = useState<Bubble[]>([]);
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<L2ChatStatus | null>(null);
  const busyRef = useRef(false);
  const listRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    let active = true;
    void bridge.l2.status().then((next) => { if (active) setStatus(next); }).catch(() => undefined);
    return () => { active = false; };
  }, []);

  useEffect(() => {
    listRef.current?.scrollTo({ top: listRef.current.scrollHeight });
  }, [bubbles]);

  const live = [
    `node0: ${meshStatus.connected ? `підключений (${meshStatus.transport}, ${meshStatus.latencyMs ?? "?"} мс, ${meshStatus.address ?? "?"})` : "не підключений"}`,
    `фаза: ${meshStatus.reconnectPhase}`,
  ].join("; ");

  const send = useCallback(async (text: string) => {
    const trimmed = text.trim();
    if (!trimmed || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setBubbles((current) => {
      const next = [...current, { role: "user" as const, content: trimmed }];
      return next.length > MAX_BUBBLES ? next.slice(next.length - MAX_BUBBLES) : next;
    });
    setInput("");
    try {
      const history: L2ChatMessage[] = [];
      for (const bubble of bubbles) {
        if (bubble.role === "user" || bubble.role === "assistant") {
          history.push({ role: bubble.role, content: bubble.content });
        }
      }
      history.push({ role: "user", content: trimmed });
      const result: L2ChatResult = await bridge.l2.chat(history, live);
      setBubbles((current) => [...current, { role: "assistant", content: result.reply }]);
      setStatus((current) => current == null ? current : {
        ...current,
        requests: (current.requests ?? 0) + 1,
        estimated_eur: result.estimated_eur,
      });
    } catch (error) {
      const message = String(error ?? "невідома помилка");
      const hint = message.includes("capability")
        ? "Модулю Enjoy бракує права l2.chat — надай його в Module Manager."
        : message;
      setBubbles((current) => [...current, { role: "error", content: hint }]);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }, [bubbles, live]);

  const refreshStatus = useCallback(async () => {
    try { setStatus(await bridge.l2.status()); } catch { /* keep the old status */ }
  }, []);

  return <section className="l2-chat" aria-label="L2 AI-контакт">
    <header>
      <div><Sparkles size={18} /><strong>L2 · AI-контакт</strong></div>
      <span role="status">
        <Bot size={14} /> {status?.key_ready ? `${status.model}` : "ключ недоступний"}
        {" · "}<Coins size={14} /> {status ? `~${status.estimated_eur.toFixed(4)} €` : "--"}
      </span>
      <button type="button" className="icon-button" aria-label="Оновити статус" title="Оновити статус" onClick={() => void refreshStatus()}>
        <RefreshCw size={16} />
      </button>
    </header>
    <div className="l2-chat-list" ref={listRef}>
      {bubbles.length === 0 && <p className="l2-chat-empty">
        Питай що завгодно — я бачу карту дому, своє бачення (KENNET Audio) і свою пам'ять.
      </p>}
      {bubbles.map((bubble, index) => (
        <div key={index} className={`l2-chat-bubble l2-chat-${bubble.role}`}>
          {bubble.role === "error" && <TriangleAlert size={14} />}
          <span>{bubble.content}</span>
        </div>
      ))}
      {busy && <div className="l2-chat-bubble l2-chat-assistant l2-chat-thinking">думаю…</div>}
    </div>
    <form className="l2-chat-input" onSubmit={(event) => { event.preventDefault(); void send(input); }}>
      <input
        value={input}
        onChange={(event) => setInput(event.target.value)}
        placeholder={busy ? "L2 відповідає…" : "Питання до L2…"}
        disabled={busy}
        aria-label="Питання до L2"
      />
      <button type="submit" disabled={busy || input.trim().length === 0} aria-label="Надіслати">
        <Send size={16} />
      </button>
    </form>
  </section>;
}
