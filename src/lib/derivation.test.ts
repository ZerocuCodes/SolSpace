import { describe, expect, it } from "vitest";
import { derivationLabel } from "./derivation";

describe("derivationLabel", () => {
  it("names imported keys and passes paths through", () => {
    expect(derivationLabel("imported-key")).toBe("Imported key");
    expect(derivationLabel("m/44'/501'/0'/0'")).toBe("m/44'/501'/0'/0'");
    expect(derivationLabel("bare-seed")).toBe("bare-seed");
  });
});
