import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { VOICE_VOLUME_MAX, VoiceWidget } from "./VoiceWidget";

vi.mock("../lib/bridge", () => ({
  bridge: {
    voice: {
      status: async () => ({ online: true, detail: "HTTP 200 OK", volume: 17 }),
      say: async () => ({ ok: true, reply: "ok cache=0 night=0 prio=normal vol=12 md5=test" }),
      setVolume: async () => ({ ok: true, reply: "ok vol=12 prev=12" }),
      streamStart: async () => ({ active: true, relay: "ok relay rate=48000" }),
      streamStop: async () => ({ active: false, relay: "idle" }),
      streamStatus: async () => ({ active: false, relay: "idle" }),
      streamVolume: async () => "ok vol=12",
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
    expect(html).toContain("Дублювати звук ноута");
  });

  it("uses the unit's absolute 0..25 volume scale, not the old 15-step one", () => {
    expect(VOICE_VOLUME_MAX).toBe(25);
    const html = renderToStaticMarkup(<VoiceWidget />);
    expect(html).toContain('max="25"');
    expect(html).toContain("12/25");
    expect(html).not.toContain("/15");
  });
});
