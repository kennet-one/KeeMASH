import { CircuitBoard, RefreshCw, ShieldAlert, TriangleAlert, Usb } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAppServices } from "../core/appServices";
import { LocalizedText, useLocale } from "../i18n/locale";
import type { OtaLocalStatus, OtaRemoteStatus } from "../types";
import { bridge } from "../lib/bridge";

interface InventoryNode {
  tag?: string;
  mac?: string;
  offline?: boolean;
}

/**
 * Firmware manager — flash node0 (self OTA) or any mesh child over the node0
 * HTTPS OTA API. Status is fetched on demand (mount + manual refresh + after
 * an upload), never on a background timer, so the hidden tray stays at its
 * idle CPU budget. The flash button is a two-step arm/confirm control; the
 * OTA PIN is sent only with the upload and never rendered back.
 */
export function FirmwareManagerWidget() {
  const { text } = useLocale();
  const { meshInventory, meshStatus } = useAppServices();
  const [localStatus, setLocalStatus] = useState<OtaLocalStatus | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [loadingStatus, setLoadingStatus] = useState(false);
  const [target, setTarget] = useState<"node0" | "remote">("node0");
  const [childMac, setChildMac] = useState("");
  const [childStatus, setChildStatus] = useState<OtaRemoteStatus | null>(null);
  const [childError, setChildError] = useState<string | null>(null);
  const [binPath, setBinPath] = useState("");
  const [pin, setPin] = useState("");
  const [armed, setArmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [elapsed, setElapsed] = useState(0);
  const [result, setResult] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const armTimer = useRef<number | null>(null);
  const busySince = useRef(0);

  const children = useMemo(() => {
    const inventory = meshInventory as { nodes?: InventoryNode[] } | null;
    const rootMac = (meshStatus?.rootIdentity ?? "").replace(/:/g, "").toLowerCase();
    return (inventory?.nodes ?? [])
      .filter((node): node is InventoryNode & { tag: string; mac: string } =>
        Boolean(node && typeof node.tag === "string" && typeof node.mac === "string" && node.mac.replace(/:/g, "").toLowerCase() !== rootMac))
      .map((node) => ({ tag: node.tag, mac: node.mac, offline: node.offline === true }));
  }, [meshInventory, meshStatus]);

  const refreshStatus = useCallback(async () => {
    setLoadingStatus(true);
    setStatusError(null);
    try {
      setLocalStatus(await bridge.ota.localStatus());
    } catch (cause) {
      setLocalStatus(null);
      setStatusError(String(cause));
    } finally {
      setLoadingStatus(false);
    }
  }, []);

  useEffect(() => {
    void refreshStatus();
  }, [refreshStatus]);

  useEffect(() => {
    if (!busy) return;
    const started = Date.now();
    busySince.current = started;
    setElapsed(0);
    const timer = window.setInterval(() => setElapsed(Math.floor((Date.now() - started) / 1000)), 1000);
    return () => window.clearInterval(timer);
  }, [busy]);

  const disarm = useCallback(() => {
    setArmed(false);
    if (armTimer.current !== null) {
      window.clearTimeout(armTimer.current);
      armTimer.current = null;
    }
  }, []);

  useEffect(() => () => {
    if (armTimer.current !== null) window.clearTimeout(armTimer.current);
  }, []);

  const checkChild = useCallback(async () => {
    if (!childMac) return;
    setChildStatus(null);
    setChildError(null);
    try {
      setChildStatus(await bridge.ota.remoteStatus(childMac));
    } catch (cause) {
      setChildError(String(cause));
    }
  }, [childMac]);

  const flash = useCallback(async () => {
    if (busy) return;
    if (!binPath.trim() || !pin.trim() || (target === "remote" && !childMac)) {
      setError(target === "remote" && !childMac ? text("firmware.selectChildFirst") : text("firmware.fieldRequired"));
      return;
    }
    setBusy(true);
    setError(null);
    setResult(null);
    disarm();
    try {
      const outcome = await bridge.ota.upload({
        target,
        mac: target === "remote" ? childMac : undefined,
        path: binPath.trim(),
        pin: pin.trim(),
      });
      setResult(outcome.message);
      if (target === "node0") void refreshStatus();
    } catch (cause) {
      setError(String(cause));
      void refreshStatus();
    } finally {
      setBusy(false);
    }
  }, [binPath, busy, childMac, disarm, pin, refreshStatus, target, text]);

  const onFlashClick = useCallback(() => {
    if (busy) return;
    if (!armed) {
      setArmed(true);
      if (armTimer.current !== null) window.clearTimeout(armTimer.current);
      armTimer.current = window.setTimeout(() => setArmed(false), 5000);
      return;
    }
    void flash();
  }, [armed, busy, flash]);

  const canFlash = !busy && binPath.trim().length > 0 && pin.trim().length > 0 && (target === "node0" || childMac.length > 0);
  const node0Online = meshStatus?.connected === true;

  return <div className="firmware-manager-widget">
    <section className="firmware-node0">
      <header>
        <span className="firmware-section-title"><CircuitBoard size={16} /><LocalizedText textKey="firmware.node0Status" /></span>
        <button className="command-button" type="button" disabled={loadingStatus || busy} onClick={() => void refreshStatus()}>
          <RefreshCw className={loadingStatus ? "spin" : ""} size={14} />
          <LocalizedText textKey="common.refresh" />
        </button>
      </header>
      {statusError && <p className="firmware-error"><TriangleAlert size={15} />{statusError}{!node0Online && <small>{text("firmware.notConnected")}</small>}</p>}
      {!statusError && !localStatus && <p className="firmware-hint"><LocalizedText textKey="firmware.notChecked" /></p>}
      {localStatus && <dl className="firmware-facts">
        <div><dt><LocalizedText textKey="firmware.slot.running" /></dt><dd><code>{localStatus.running_label ?? "?"}</code></dd></div>
        <div><dt><LocalizedText textKey="firmware.slot.update" /></dt><dd><code>{localStatus.update_label ?? "?"}</code></dd></div>
        <div><dt><LocalizedText textKey="firmware.version" /></dt><dd><code>{localStatus.app_version ?? "?"}</code></dd></div>
        <div><dt><LocalizedText textKey="firmware.rollback" /></dt><dd><code>{localStatus.rollback_state ?? "?"}</code></dd></div>
        <div className={localStatus.enabled === false ? "is-warning" : ""}><dt><LocalizedText textKey="firmware.enabled" /></dt><dd>{localStatus.enabled === false ? <LocalizedText textKey="firmware.disabled" /> : (localStatus.busy ? <LocalizedText textKey="firmware.busyNow" /> : <LocalizedText textKey="common.waiting" />)}</dd></div>
      </dl>}
    </section>

    <section className="firmware-flash">
      <header><span className="firmware-section-title"><Usb size={16} /><LocalizedText textKey="firmware.flashTitle" /></span></header>
      <div className="firmware-target" role="radiogroup" aria-label={text("firmware.target")}>
        <label className={target === "node0" ? "is-active" : ""}>
          <input type="radio" name="firmware-target" checked={target === "node0"} onChange={() => { setTarget("node0"); setChildStatus(null); setChildError(null); disarm(); }} />
          <span>{text("firmware.targetNode0")}</span>
        </label>
        <label className={target === "remote" ? "is-active" : ""}>
          <input type="radio" name="firmware-target" checked={target === "remote"} onChange={() => { setTarget("remote"); disarm(); }} />
          <span>{text("firmware.targetChild")}</span>
        </label>
      </div>

      {target === "remote" && <div className="firmware-child-row">
        <select value={childMac} onChange={(event) => { setChildMac(event.target.value); setChildStatus(null); setChildError(null); disarm(); }} aria-label={text("firmware.targetChild")}>
          <option value="">{text("firmware.childPlaceholder")}</option>
          {children.map((child) => <option key={child.mac} value={child.mac}>{child.tag}{child.offline ? ` · ${text("firmware.offline")}` : ` · ${text("firmware.online")}`}</option>)}
        </select>
        <button className="command-button" type="button" disabled={!childMac} onClick={() => void checkChild()}>
          <LocalizedText textKey="firmware.checkChild" />
        </button>
        {childStatus && (childStatus.route_ready
          ? <span className="firmware-route is-ready">{childStatus.v2_ready ? "v2 · " : ""}{text("firmware.routeReady")}</span>
          : <span className="firmware-route is-missing">{childStatus.supported === false ? text("firmware.unsupported") : text("firmware.routeMissing")}</span>)}
        {childError && <span className="firmware-error-inline" title={childError}><TriangleAlert size={14} /></span>}
      </div>}

      <label className="firmware-field">
        <span><LocalizedText textKey="firmware.path" /></span>
        <input type="text" value={binPath} onChange={(event) => { setBinPath(event.target.value); disarm(); }} placeholder="C:\...\build\node0.bin" spellCheck={false} />
      </label>
      <label className="firmware-field">
        <span><LocalizedText textKey="firmware.pin" /></span>
        <input type="password" value={pin} onChange={(event) => { setPin(event.target.value); disarm(); }} autoComplete="off" />
      </label>

      <div className="firmware-actions">
        <button className={`firmware-flash-button${armed ? " is-armed" : ""}`} type="button" disabled={!canFlash} onClick={onFlashClick}>
          <ShieldAlert size={15} />
          {busy
            ? <span>{text("firmware.flashing")} · {elapsed}s</span>
            : <LocalizedText textKey={armed ? "firmware.confirmFlash" : "firmware.flash"} />}
        </button>
        {armed && !busy && <small className="firmware-armed-hint">{text("firmware.armHint")}</small>}
      </div>

      {result && <p className="firmware-result">{result}</p>}
      {error && <p className="firmware-error"><TriangleAlert size={15} />{error}</p>}
      {busy && <p className="firmware-hint">{text("firmware.busyHint")}</p>}
    </section>
  </div>;
}
