import { Megaphone, RefreshCw, Send, TriangleAlert, Volume2 } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { bridge } from "../lib/bridge";
import type { VoiceSayResult, VoiceStatus } from "../types";

/** Абсолютна шкала гучності юніта: музичний стрім G6 має 25 кроків. */
export const VOICE_VOLUME_MAX = 25;

/**
 * Голос дому — G6 voice unit (LG G6 + Piper TTS): POST тексту і дім промовляє
 * його на обох динаміках. Гучність — АБСОЛЮТНА шкала юніта (0..25): слайдер
 * застосовує рівень на телефоні наживо (vol.sh), промовляння йде саме на тому
 * рівні, що вказано; юніт сам тримає нічний режим (22:00–06:59): звичайне
 * мовчить, термінове без вказаної гучності грає капом 5.
 */
export function VoiceWidget() {
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [text, setText] = useState("");
  const [urgent, setUrgent] = useState(false);
  const [volume, setVolume] = useState<number | null>(null);
  const [volApplying, setVolApplying] = useState(false);
  const [busy, setBusy] = useState(false);
  const [lastReply, setLastReply] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const applyTimer = useRef<number | null>(null);
  const effectiveVolume = volume ?? status?.volume ?? 12;

  const refreshStatus = useCallback(() => {
    void bridge.voice.status().then(setStatus).catch(() => undefined);
  }, []);

  useEffect(() => {
    refreshStatus();
  }, [refreshStatus]);

  useEffect(() => () => {
    if (applyTimer.current !== null) window.clearTimeout(applyTimer.current);
  }, []);

  const applyVolume = useCallback((next: number) => {
    setVolApplying(true);
    void bridge.voice.setVolume(next)
      .then((result) => {
        if (!result.ok) setError(`юніт відповів: ${result.reply}`);
      })
      .catch(() => undefined)
      .finally(() => setVolApplying(false));
  }, []);

  const onVolumeChange = useCallback((next: number) => {
    setVolume(next);
    if (applyTimer.current !== null) window.clearTimeout(applyTimer.current);
    applyTimer.current = window.setTimeout(() => {
      applyTimer.current = null;
      applyVolume(next);
    }, 400);
  }, [applyVolume]);

  const speak = useCallback(async (body: string) => {
    const trimmed = body.trim();
    if (!trimmed || busy) return;
    setBusy(true);
    setError(null);
    try {
      const result: VoiceSayResult = await bridge.voice.say(trimmed, urgent, effectiveVolume);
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
  }, [busy, urgent, effectiveVolume, refreshStatus]);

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
          <input
            type="range"
            min={0}
            max={VOICE_VOLUME_MAX}
            value={effectiveVolume}
            onChange={(event) => onVolumeChange(Number(event.target.value))}
            aria-label="Гучність дому (абсолютна шкала юніта)"
          />
          <span title="Абсолютна шкала юніта">{volApplying ? "…" : `${effectiveVolume}/${VOICE_VOLUME_MAX}`}</span>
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
