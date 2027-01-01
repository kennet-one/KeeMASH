import { Megaphone, RefreshCw, Send, TriangleAlert, Volume2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { bridge } from "../lib/bridge";
import type { VoiceSayResult, VoiceStatus } from "../types";

/**
 * Голос дому — G6 voice unit (LG G6 + Piper TTS): POST тексту і дім промовляє
 * його на обох динаміках. Юніт сам тримає нічний режим (22:00–06:59): звичайне
 * мовчить, термінове грає тихо; повтори летять у md5-кеш миттєво.
 */
export function VoiceWidget() {
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [text, setText] = useState("");
  const [urgent, setUrgent] = useState(false);
  const [volume, setVolume] = useState(12);
  const [busy, setBusy] = useState(false);
  const [lastReply, setLastReply] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refreshStatus = useCallback(() => {
    void bridge.voice.status().then(setStatus).catch(() => undefined);
  }, []);

  useEffect(() => {
    refreshStatus();
  }, [refreshStatus]);

  const speak = useCallback(async (body: string) => {
    const trimmed = body.trim();
    if (!trimmed || busy) return;
    setBusy(true);
    setError(null);
    try {
      const result: VoiceSayResult = await bridge.voice.say(trimmed, urgent, volume);
      setLastReply(result.ok ? result.reply : `юніт відповів: ${result.reply}`);
      refreshStatus();
    } catch (caught) {
      const message = String(caught ?? "невідома помилка");
      setError(
        message.includes("capability")
          ? "Модулю Main бракує права voice.speak — надай його в Module Manager."
          : message,
      );
    } finally {
      setBusy(false);
    }
  }, [busy, urgent, volume, refreshStatus]);

  return <section className="voice-widget" aria-label="Голос дому">
    <header>
      <div><Megaphone size={18} /><strong>Голос дому</strong></div>
      <span role="status">
        <span className={`voice-dot ${status?.online ? "is-online" : ""}`} aria-hidden="true" />
        {status?.online ? "G6 в мережі" : "G6 недосяжний"}
      </span>
      <button type="button" className="icon-button" aria-label="Оновити статус" title="Оновити статус" onClick={refreshStatus}>
        <RefreshCw size={16} />
      </button>
    </header>
    <div className="voice-body">
      <div className="voice-controls">
        <label className="voice-urgent">
          <input type="checkbox" checked={urgent} onChange={(event) => setUrgent(event.target.checked)} />
          Терміново (будить нічний режим)
        </label>
        <label className="voice-volume">
          <Volume2 size={14} />
          <input type="range" min={0} max={15} value={volume} onChange={(event) => setVolume(Number(event.target.value))} aria-label="Гучність" />
          <span>{volume}/15</span>
        </label>
      </div>
      <form className="voice-input" onSubmit={(event) => { event.preventDefault(); void speak(text); }}>
        <textarea
          value={text}
          onChange={(event) => setText(event.target.value)}
          rows={2}
          placeholder={busy ? "Юніт синтезує…" : "Текст, який дім промовить у голос…"}
          disabled={busy}
          aria-label="Текст для озвучення"
        />
        <button type="submit" disabled={busy || text.trim().length === 0} aria-label="Промовити">
          <Send size={16} />
        </button>
      </form>
      <div className="voice-actions">
        <button type="button" className="command-button" disabled={busy} onClick={() => void speak("Увага. Тест голосового каналу. Дім чує.")}>
          Тест звʼязку
        </button>
        {busy && <span className="voice-hint">синтез ≈ 1.6× довжини тексту…</span>}
      </div>
      {lastReply && <div className="voice-reply" title={lastReply}>{lastReply}</div>}
      {error && <div className="voice-error"><TriangleAlert size={14} /> {error}</div>}
    </div>
  </section>;
}
