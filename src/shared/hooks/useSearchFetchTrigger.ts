import { useEffect } from "react";

interface UseSearchFetchTriggerOptions {
  debouncedSearch: string;
  isComposing: boolean;
  typeFilter?: string | null;
  showTagManager?: boolean;
  fetchHistory: (reset?: boolean) => void;
}

export const useSearchFetchTrigger = ({
  debouncedSearch,
  isComposing,
  typeFilter,
  showTagManager = false,
  fetchHistory
}: UseSearchFetchTriggerOptions) => {
  useEffect(() => {
    // Returning from the tag manager needs a refresh, just like a new query.
    if (!isComposing && !showTagManager) {
      fetchHistory(true);
    }
  }, [debouncedSearch, isComposing, typeFilter, fetchHistory, showTagManager]);
};
