/// <reference types="vite/client" />

interface ImportMetaEnv {
  /** package.json version, injected by `define` in vite/vitest config. */
  readonly VITE_APP_VERSION?: string;
}
