import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { L2ChatWidget } from "./L2ChatWidget";

vi.mock("../core/appServices", () => ({
  useAppServices: () => ({
    meshStatus: { connected: true, transport: "wss", address: "192.168.1.50", latencyMs: 6, reconnectPhase: "live" },
  }),
}));
vi.mock("../lib/bridge", () => ({
  bridge: {
    l2: {
      status: async () => ({ key_ready: true, model: "mistral-small-2603", requests: 2, prompt_tokens: 100, completion_tokens: 50, estimated_eur: 0.0073 }),
      chat: async () => ({ reply: "Тестова відповідь L2.", prompt_tokens: 10, completion_tokens: 5, estimated_eur: 0.0074 }),
    },
  },
}));

describe("L2 chat widget", () => {
  it("renders the header, the empty state and the input row without sending", () => {
    const html = renderToStaticMarkup(<L2ChatWidget />);
    expect(html).toContain("L2 · AI-контакт");
    // status loads in an effect, so the static render shows the idle header
    expect(html).toContain("ключ недоступний");
    expect(html).toContain("Питання до L2…");
    expect(html).toContain("я бачу карту дому");
    expect(html).toContain("Надіслати");
  });
});
