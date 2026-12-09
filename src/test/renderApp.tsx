import { render } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { AppRoutes } from "../routes";
import { createQueryClient } from "../lib/queryClient";

/** Renders the real route tree at `path` with a fresh query client. */
export function renderApp(path: string) {
  const client = createQueryClient({ retry: false });
  const utils = render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[path]}>
        <AppRoutes />
      </MemoryRouter>
    </QueryClientProvider>,
  );
  return { ...utils, client };
}
