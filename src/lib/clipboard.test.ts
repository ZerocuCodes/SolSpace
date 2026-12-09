import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { copyText, SECRET_CLEAR_MS } from "./clipboard";

let writeText: ReturnType<typeof vi.fn>;

beforeEach(() => {
  vi.useFakeTimers();
  writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
});

afterEach(() => {
  vi.runOnlyPendingTimers();
  vi.useRealTimers();
});

describe("copyText", () => {
  it("clears a secret after 60 s", async () => {
    expect(SECRET_CLEAR_MS).toBe(60_000);
    await copyText("secret-key", { secret: true });
    expect(writeText).toHaveBeenLastCalledWith("secret-key");
    await vi.advanceTimersByTimeAsync(59_999);
    expect(writeText).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(writeText).toHaveBeenLastCalledWith("");
    expect(writeText).toHaveBeenCalledTimes(2);
  });

  it("leaves a later copy alone", async () => {
    await copyText("secret-key", { secret: true });
    await copyText("an-address");
    await vi.advanceTimersByTimeAsync(SECRET_CLEAR_MS);
    expect(writeText).toHaveBeenCalledTimes(2);
    expect(writeText).toHaveBeenLastCalledWith("an-address");
  });

  it("restarts the timer when the secret is copied again", async () => {
    await copyText("secret-key", { secret: true });
    await vi.advanceTimersByTimeAsync(30_000);
    await copyText("secret-key", { secret: true });
    await vi.advanceTimersByTimeAsync(30_000);
    expect(writeText).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(writeText).toHaveBeenLastCalledWith("");
  });

  it("does not schedule a clear when the copy failed", async () => {
    writeText.mockRejectedValueOnce(new Error("denied"));
    await expect(copyText("secret-key", { secret: true })).rejects.toThrow("denied");
    await vi.advanceTimersByTimeAsync(SECRET_CLEAR_MS);
    expect(writeText).toHaveBeenCalledTimes(1);
  });
});
