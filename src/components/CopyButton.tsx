import { useEffect, useRef, useState } from "react";
import { copyText } from "../lib/clipboard";
import { Button, type ButtonVariant } from "./ui";

/**
 * Copies `text` to the clipboard and shows "Copied" for 2 seconds. A `secret`
 * is cleared from the clipboard after 60 s (see `lib/clipboard`).
 */
export function CopyButton({
  text,
  variant = "secondary",
  secret = false,
}: {
  text: string;
  variant?: ButtonVariant;
  secret?: boolean;
}) {
  const [state, setState] = useState<"idle" | "copied" | "failed">("idle");
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);

  const copy = async () => {
    try {
      await copyText(text, { secret });
      setState("copied");
    } catch {
      setState("failed");
    }
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setState("idle"), 2000);
  };

  return (
    <Button variant={variant} onClick={copy} aria-live="polite">
      {state === "copied" ? "Copied" : state === "failed" ? "Copy failed" : "Copy"}
    </Button>
  );
}
