import { ConnectionBar } from "../components/ConnectionBar";
import {
  BedsideNodeWidget, ChoinkaNodeWidget, ClimateWidget, ConsoleWidget, EggCookerNodeWidget,
  EspMixerNodeWidget, GarlandNodeWidget, HeaterNodeWidget, HumidifierNodeWidget, LampNodeWidget,
  LightingWidget, MeshSensorsWidget, PowerLedNodeWidget,
} from "../components/ControlsView";
import { WeatherPanel } from "../components/WeatherPanel";
import { useAppServices } from "../core/appServices";
import { useConsoleEntries } from "../lib/consoleStore";
import { useLegacyState } from "../lib/legacyStore";
import { useL2Visible } from "../lib/l2visibility";

/**
 * TelemetryStream phase 6 — per-widget legacy subscriptions.
 *
 * Each widget declares the entry-level state paths it renders (paths come
 * from legacyStore.diffLegacyPaths). A telemetry line only re-renders the
 * widgets whose paths it actually changed: a lampk reply updates the lamp
 * widget and the lighting graph, not the climate chart; a CO2 sample
 * updates the sensor strips, not the lamp switch. `state` passed downstream
 * is the full snapshot, so inner components are unchanged.
 */
const withSensorTimestamps = (keys: readonly string[]): string[] =>
  keys.flatMap((key) => [`sensors.${key}`, `sensorUpdatedAt.${key}`]);

const MIXER_SENSOR_KEYS = ["ppm", "temperatureC", "humidityPercent", "lux"] as const;
const PARTICULATE_SENSOR_KEYS = ["pm1", "pm25", "pm10"] as const;
const ALL_SENSOR_KEYS = [...MIXER_SENSOR_KEYS, ...PARTICULATE_SENSOR_KEYS];

const SENSORS_FIELDS = withSensorTimestamps(ALL_SENSOR_KEYS);

const ESP_MIXER_FIELDS = [
  "nodeActivity.esp_mixer",
  ...withSensorTimestamps(MIXER_SENSOR_KEYS),
];

const LIGHTING_GRAPH_FIELDS = [
  "online",
  ...["garland", "esp_mixer", "bedside_light", "lampk", "kPowerLed"].map((node) => `nodeActivity.${node}`),
  ...["garland", "bedside", "lamp", "powerLed"].map((key) => `devices.${key}`),
  ...withSensorTimestamps(MIXER_SENSOR_KEYS),
];

const CLIMATE_GRAPH_FIELDS = [
  "online",
  ...["esp_mixer", "humidifier", "choinka", "Kheater", "jajowar"].map((node) => `nodeActivity.${node}`),
  ...["pump", "flow", "ionizer", "heater", "heaterRotation", "eggCooker"].map((key) => `devices.${key}`),
  ...withSensorTimestamps(ALL_SENSOR_KEYS),
  "controls.heaterClimate",
  "controls.choinkaStatus",
];

const HUMIDIFIER_FIELDS = [
  "nodeActivity.humidifier",
  ...["pump", "flow", "ionizer"].map((key) => `devices.${key}`),
  ...withSensorTimestamps(PARTICULATE_SENSOR_KEYS),
  "controls.turboMode",
  "controls.humidifierWaterLevel",
  "controls.humidifierColor",
];

const POWER_LED_FIELDS = [
  "nodeActivity.kPowerLed",
  "devices.powerLed",
  "controls.powerLedSchedule",
];

const HEATER_FIELDS = [
  "nodeActivity.Kheater",
  ...["heater", "heaterRotation"].map((key) => `devices.${key}`),
  ...withSensorTimestamps(["temperatureC", "humidityPercent"]),
  "controls.heaterMode",
  "controls.heaterTargetC",
  "controls.heaterStatus",
  "controls.heaterSchedule",
  "controls.heaterClimate",
  "controls.heaterSource",
];

const GARLAND_FIELDS = ["nodeActivity.garland", "devices.garland"];
const BEDSIDE_FIELDS = ["nodeActivity.bedside_light", "devices.bedside"];
const LAMP_FIELDS = ["nodeActivity.lampk", "devices.lamp", "controls.lampSchedule", "online"];
const EGG_COOKER_FIELDS = ["nodeActivity.jajowar", "devices.eggCooker"];
const CHOINKA_FIELDS = ["nodeActivity.choinka", "controls.choinkaStatus"];

export function ConnectionModuleWidget() { const app = useAppServices(); return <ConnectionBar status={app.meshStatus} busy={app.busy} autoRefresh={app.autoRefresh} autoRefreshMinutes={app.autoRefreshMinutes} debugEnabled={app.debugEnabled} onPair={app.pairRoot} onRevoke={app.revokeRoot} onRefresh={app.refreshAll} onAutoRefreshChange={app.setAutoRefresh} onAutoRefreshMinutesChange={app.setAutoRefreshMinutes} onDebugChange={app.setDebugEnabled} onSend={app.sendCommand} />; }
export function WeatherModuleWidget() { const app = useAppServices(); return <WeatherPanel weather={app.weather} loading={app.weatherLoading} onRefresh={app.refreshWeather} />; }
export function SensorsModuleWidget() { const app = useAppServices(); const state = useLegacyState(SENSORS_FIELDS); return <MeshSensorsWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function LightingModuleWidget() { const app = useAppServices(); const state = useLegacyState(LIGHTING_GRAPH_FIELDS); return <LightingWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function ClimateModuleWidget() { const app = useAppServices(); const state = useLegacyState(CLIMATE_GRAPH_FIELDS); return <ClimateWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function EspMixerModuleWidget() { const app = useAppServices(); const state = useLegacyState(ESP_MIXER_FIELDS); return <EspMixerNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function HumidifierModuleWidget() { const app = useAppServices(); const state = useLegacyState(HUMIDIFIER_FIELDS); return <HumidifierNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function PowerLedModuleWidget() { const app = useAppServices(); const state = useLegacyState(POWER_LED_FIELDS); return <PowerLedNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function HeaterModuleWidget() { const app = useAppServices(); const state = useLegacyState(HEATER_FIELDS); return <HeaterNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function GarlandModuleWidget() { const app = useAppServices(); const state = useLegacyState(GARLAND_FIELDS); return <GarlandNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function BedsideModuleWidget() { const app = useAppServices(); const state = useLegacyState(BEDSIDE_FIELDS); return <BedsideNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function LampModuleWidget() { const app = useAppServices(); const state = useLegacyState(LAMP_FIELDS); return <LampNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function EggCookerModuleWidget() { const app = useAppServices(); const state = useLegacyState(EGG_COOKER_FIELDS); return <EggCookerNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
export function ChoinkaModuleWidget() { const app = useAppServices(); const state = useLegacyState(CHOINKA_FIELDS); return <ChoinkaNodeWidget state={state} feedback={app.commandFeedback} onSend={app.sendCommand} />; }
function ConsoleEntriesView() {
  return <ConsoleWidget consoleEntries={useConsoleEntries()} />;
}

/** TelemetryStream phase 5: while hidden to tray the console widget does not
 *  subscribe at all - node0's ~2 log lines/s keep flowing into the ring, but
 *  nothing re-renders the 300-row list that nobody can see. On show it mounts
 *  fresh and renders the accumulated history once (auto-scroll lands on the
 *  tail, matching the live-tail behavior). */
export function ConsoleModuleWidget() {
  const visible = useL2Visible();
  return visible ? <ConsoleEntriesView /> : null;
}
