import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CopyButton } from "./CopyButton";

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

it("a secret copy is cleared after 60 s, even after unmount", async () => {
  const view = render(<CopyButton text="the-key" secret />);
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
  });
  expect(writeText).toHaveBeenCalledWith("the-key");
  view.unmount();
  await act(async () => {
    await vi.advanceTimersByTimeAsync(60_000);
  });
  expect(writeText).toHaveBeenLastCalledWith("");
});

it("a plain copy is never cleared", async () => {
  render(<CopyButton text="an-address" />);
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
  });
  await act(async () => {
    await vi.advanceTimersByTimeAsync(120_000);
  });
  expect(writeText).toHaveBeenCalledTimes(1);
});
