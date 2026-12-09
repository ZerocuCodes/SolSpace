import { useId, type InputHTMLAttributes, type ReactNode, type TextareaHTMLAttributes } from "react";

interface FieldChrome {
  label: string;
  /** Shown under the field, announced politely, and marks the field invalid. */
  error?: string | null;
  hint?: string;
}

export type TextFieldProps = FieldChrome &
  InputHTMLAttributes<HTMLInputElement> & { multiline?: false };
export type TextAreaFieldProps = FieldChrome &
  TextareaHTMLAttributes<HTMLTextAreaElement> & { multiline: true };

/** Labeled text input (or textarea with `multiline`) with hint and error text. */
export function TextField(props: TextFieldProps | TextAreaFieldProps) {
  const autoId = useId();
  const id = props.id ?? autoId;
  const { label, error, hint } = props;
  const hintId = hint ? `${id}-hint` : undefined;
  const errorId = `${id}-error`;
  const describedBy = [hintId, error ? errorId : undefined].filter(Boolean).join(" ") || undefined;
  const common = {
    id,
    className: ["field-input", props.className].filter(Boolean).join(" "),
    "aria-invalid": error ? true : undefined,
    "aria-describedby": describedBy,
  };

  let control;
  if (props.multiline) {
    const { label: _l, error: _e, hint: _h, multiline: _m, ...ta } = props;
    control = <textarea {...ta} {...common} />;
  } else {
    const { label: _l, error: _e, hint: _h, multiline: _m, ...inp } = props;
    control = <input type="text" {...inp} {...common} />;
  }

  return (
    <div className="field">
      <label htmlFor={id} className="field-label">
        {label}
      </label>
      {control}
      {hint && (
        <p id={hintId} className="field-hint">
          {hint}
        </p>
      )}
      <p id={errorId} className="field-error" aria-live="polite">
        {error ?? ""}
      </p>
    </div>
  );
}

export interface CheckboxProps extends Omit<InputHTMLAttributes<HTMLInputElement>, "type"> {
  label: ReactNode;
}

export function Checkbox({ label, id, ...rest }: CheckboxProps) {
  const autoId = useId();
  const cid = id ?? autoId;
  return (
    <div className="checkbox">
      <input type="checkbox" id={cid} {...rest} />
      <label htmlFor={cid}>{label}</label>
    </div>
  );
}
