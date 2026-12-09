// Shared `vi.mock("../api")` factory: every command is a vi.fn, the error
// helpers stay real. Tests set per-case behavior with mockResolvedValue etc.
import { vi } from "vitest";

export async function apiMockFactory(importOriginal: () => Promise<unknown>) {
  const real = (await importOriginal()) as typeof import("../api");
  const mocked: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(real)) {
    mocked[key] = typeof value === "function" && key !== "isWalletError" ? vi.fn() : value;
  }
  return mocked;
}
