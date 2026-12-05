import { describe, expect, it } from "vitest";
import {
  DEFAULT_CONFIG,
  mergePersistedConfig,
  nextViewMode,
  VIEW_MODES,
} from "../config";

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

describe("mergePersistedConfig", () => {
  it("preserves a saved relay token when an unrelated setting changes before hydration", () => {
    const persisted = { ...DEFAULT_CONFIG, relay_token: "keep-this-token", opacity: 0.95 };

    const merged = mergePersistedConfig(persisted, { opacity: 0.8 });

    expect(merged.relay_token).toBe("keep-this-token");
    expect(merged.opacity).toBe(0.8);
  });

  it("still allows an explicit relay-token edit after startup", () => {
    const persisted = { ...DEFAULT_CONFIG, relay_token: "old-token" };

    const merged = mergePersistedConfig(persisted, { relay_token: "" });

    expect(merged.relay_token).toBe("");
  });
});
