import { useQuery } from "@tanstack/react-query";
import { appStatus } from "../api";
import { STATUS_KEY } from "./queryClient";

/** `app_status` (initialized / unlocked / network). Invalidate STATUS_KEY after changing the network. */
export function useAppStatus() {
  return useQuery({ queryKey: STATUS_KEY, queryFn: appStatus });
}
