import { useMemo } from "react";
import { removedTargets } from "../../app/removedTargets";
import { useRefreshSignal } from "../../components/common";
import { useResourceRead } from "../../hooks/useResourceRead";
import { taskCards } from "./resources";

export function clearWorkstreamCardsCache() {
  taskCards.clear();
}

export function useWorkstreamCards() {
  const { value, error, retry } = useResourceRead(taskCards, "board");
  useRefreshSignal(retry);
  // Permanent removal takes effect even if a background refresh fails or arrives late.
  // Search uses the array identity as its revision. Removed IDs are never reused.
  const cards = useMemo(() => value?.filter(task => !removedTargets.workstreams.has(task.id)) ?? null,
    [value, removedTargets.workstreams.size]);
  return { loadError: error, cards, refresh: retry };
}
