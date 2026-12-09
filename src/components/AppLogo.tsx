import logo from "../assets/app-logo-192.webp";

/**
 * The app logo (a 192 px copy of src-tauri/icons/source/app-logo.png, also
 * the window/installer icon). Decorative by default (`alt=""`) because the
 * app name is shown beside it; pass `labelled` where it stands alone.
 */
export function AppLogo({ size, labelled = false }: { size: number; labelled?: boolean }) {
  return (
    <img
      src={logo}
      alt={labelled ? "SOL Wallet" : ""}
      aria-hidden={labelled ? undefined : true}
      width={size}
      height={size}
      className="app-logo"
      draggable={false}
    />
  );
}
