export interface SpinnerProps {
  size?: "sm" | "md" | "lg";
  /** Accessible label; pass "" when the surrounding text already says it. */
  label?: string;
}

export function Spinner({ size = "md", label = "Loading" }: SpinnerProps) {
  return (
    <span
      className={`spinner spinner-${size}`}
      role={label ? "status" : undefined}
      aria-label={label || undefined}
      aria-hidden={label ? undefined : true}
    />
  );
}

/** Centered spinner filling its container (route/page loading). */
export function PageSpinner({ label = "Loading" }: { label?: string }) {
  return (
    <div className="page-spinner">
      <Spinner size="lg" label={label} />
    </div>
  );
}
