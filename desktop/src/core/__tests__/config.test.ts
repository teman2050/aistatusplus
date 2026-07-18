import { describe, expect, it } from "vitest";
import { nextViewMode, VIEW_MODES } from "../config";

describe("nextViewMode", () => {
  it("cycles normal -> compact -> full -> normal", () => {
    expect(nextViewMode("normal")).toBe("compact");
    expect(nextViewMode("compact")).toBe("full");
    expect(nextViewMode("full")).toBe("normal");
  });

  it("returns to the start after one full lap", () => {
    let mode = VIEW_MODES[0];
    for (let i = 0; i < VIEW_MODES.length; i++) mode = nextViewMode(mode);
    expect(mode).toBe(VIEW_MODES[0]);
  });
});
