import type { HTMLAttributes, ReactNode } from "react";

export interface CardProps extends Omit<HTMLAttributes<HTMLElement>, "title"> {
  title?: ReactNode;
  /** Right-aligned header content (buttons, badges). */
  actions?: ReactNode;
  as?: "section" | "div" | "article";
}

export function Card({ title, actions, as: Tag = "section", className, children, ...rest }: CardProps) {
  return (
    <Tag className={["card", "surface-chrome", className].filter(Boolean).join(" ")} {...rest}>
      {(title || actions) && (
        <header className="card-header">
          {title && <h2 className="card-title">{title}</h2>}
          {actions && <div className="row">{actions}</div>}
        </header>
      )}
      {children}
    </Tag>
  );
}
