import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { VoiceWidget } from "./VoiceWidget";

vi.mock("../lib/bridge", () => ({
  bridge: {
    voice: {
      status: async () => ({ online: true, detail: "HTTP 200 OK" }),
      say: async () => ({ ok: true, reply: "ok cache=0 night=0 prio=normal vol=12 md5=test" }),
    },
  },
}));

describe("Voice widget", () => {
  it("renders the header, controls and the input row without speaking", () => {
    const html = renderToStaticMarkup(<VoiceWidget />);
    expect(html).toContain("Голос дому");
    // status loads in an effect, so the static render shows the offline header
    expect(html).toContain("G6 недосяжний");
    expect(html).toContain("Текст, який дім промовить у голос…");
    expect(html).toContain("Терміново");
    expect(html).toContain("Промовити");
    expect(html).toContain("Тест звʼязку");
  });
});
