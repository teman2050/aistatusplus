import { describe, expect, it } from "vitest";
import { hudCssToLogicalScale } from "../hudSizing";

describe("HUD window sizing", () => {
  it("keeps one CSS pixel per logical pixel at matching display scales", () => {
    expect(hudCssToLogicalScale(1.75, 1.75)).toBe(1);
    expect(Math.ceil(344 * hudCssToLogicalScale(1.75, 1.75))).toBe(344);
  });

  it("widens the logical window when WebView content is scaled beyond the Tauri window", () => {
    const scale = hudCssToLogicalScale(2.25, 1.75);
    expect(scale).toBeCloseTo(2.25 / 1.75);
    expect(Math.ceil(344 * scale)).toBe(443);
    expect(443 * 1.75).toBeGreaterThanOrEqual(344 * 2.25);
  });

  it("never shrinks the fixed HUD and safely handles invalid scale reports", () => {
    expect(hudCssToLogicalScale(1.25, 1.75)).toBe(1);
    expect(hudCssToLogicalScale(Number.NaN, 0)).toBe(1);
  });
});
