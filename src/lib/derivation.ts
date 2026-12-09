/** Display text for an account's `derivationPath` ("imported-key" → "Imported key"). */
export function derivationLabel(path: string): string {
  return path === "imported-key" ? "Imported key" : path;
}
