import { useQuery } from "@tanstack/react-query";
import { getSettings } from "../../api";

export const SETTINGS_KEY = ["settings"] as const;

export function useSettings() {
  return useQuery({ queryKey: SETTINGS_KEY, queryFn: getSettings });
}
