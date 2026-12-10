import { PaletteSearchProvider, PaletteSearchResult } from "./Types";
import React, { useEffect, useMemo, useRef, useState } from "react";

/*
 * Async search-provider plumbing for the command palette, isolated from the
 * rendering so the timing contract (debounce, stale discard, per-provider
 * error isolation) is directly unit-testable with fake timers.
 */

export const PROVIDER_SEARCH_DEBOUNCE_MS: number = 200;
export const PROVIDER_SEARCH_MIN_QUERY_LENGTH: number = 2;

export interface ProviderSearchSection {
  provider: PaletteSearchProvider;
  results: Array<PaletteSearchResult>;
  /**
   * True from the moment a searchable query is entered (including while the
   * debounce waits to fire) until this provider settles for that query.
   */
  isPending: boolean;
}

interface ProviderSearchState {
  /** Trimmed query the stored results and pending flags belong to. */
  query: string;
  /** Provider array reference the stored results and pending flags belong to. */
  providers: Array<PaletteSearchProvider>;
  resultsByProviderId: Record<string, Array<PaletteSearchResult>>;
  pendingByProviderId: Record<string, boolean>;
}

const EMPTY_SEARCH_STATE: ProviderSearchState = {
  query: "",
  providers: [],
  resultsByProviderId: {},
  pendingByProviderId: {},
};

/**
 * Runs every provider in parallel against the query, 200ms after the user
 * stops typing and only once the query is at least 2 characters.
 *
 * - Stale rows are dropped at once: results belong to the trimmed query and
 *   provider set that produced them, so rows found for earlier words are never
 *   listed or opened by Enter while new words wait for debounce or search
 *   (#13537).
 * - Stale responses are discarded: every query/provider change and debounced
 *   dispatch bumps a sequence token, and a response only lands if its token is
 *   still current.
 * - Providers are isolated: one rejecting shows an empty section for that
 *   provider and never disturbs the others (and never throws).
 *
 * NOTE for callers: memoize the `providers` array (useMemo) — a fresh array
 * identity on every render restarts the debounce timer each keystroke's
 * re-render, effectively working but wastefully re-arming.
 */
const useProviderSearch: (
  providers: Array<PaletteSearchProvider>,
  query: string,
) => Array<ProviderSearchSection> = (
  providers: Array<PaletteSearchProvider>,
  query: string,
): Array<ProviderSearchSection> => {
  const [state, setState] = useState<ProviderSearchState>(EMPTY_SEARCH_STATE);
  const sequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  const trimmedQuery: string = query.trim();
  const shouldSearch: boolean =
    providers.length > 0 &&
    trimmedQuery.length >= PROVIDER_SEARCH_MIN_QUERY_LENGTH;

  useEffect(() => {
    // Any query or provider change invalidates responses still in flight.
    sequenceRef.current++;

    if (!shouldSearch) {
      setState(EMPTY_SEARCH_STATE);
      return undefined;
    }

    // Drop the previous query's stored rows while we wait for the debounce.
    setState(EMPTY_SEARCH_STATE);

    const debounceTimer: ReturnType<typeof setTimeout> = setTimeout(() => {
      const sequence: number = ++sequenceRef.current;

      const allPending: Record<string, boolean> = {};
      providers.forEach((provider: PaletteSearchProvider) => {
        allPending[provider.id] = true;
      });

      setState({
        query: trimmedQuery,
        providers,
        resultsByProviderId: {},
        pendingByProviderId: allPending,
      });

      const settleProvider: (
        providerId: string,
        results: Array<PaletteSearchResult>,
      ) => void = (
        providerId: string,
        results: Array<PaletteSearchResult>,
      ): void => {
        if (sequence !== sequenceRef.current) {
          return; // A newer query or provider set has superseded this search.
        }
        setState((previous: ProviderSearchState): ProviderSearchState => {
          if (
            previous.query !== trimmedQuery ||
            previous.providers !== providers
          ) {
            return previous;
          }
          return {
            ...previous,
            resultsByProviderId: {
              ...previous.resultsByProviderId,
              [providerId]: results,
            },
            pendingByProviderId: {
              ...previous.pendingByProviderId,
              [providerId]: false,
            },
          };
        });
      };

      providers.forEach((provider: PaletteSearchProvider) => {
        provider
          .search(trimmedQuery)
          .then((results: Array<PaletteSearchResult>) => {
            settleProvider(provider.id, results);
          })
          .catch(() => {
            // A failed provider simply shows nothing — never an error state.
            settleProvider(provider.id, []);
          });
      });
    }, PROVIDER_SEARCH_DEBOUNCE_MS);

    return () => {
      clearTimeout(debounceTimer);
      sequenceRef.current++;
    };
  }, [trimmedQuery, providers, shouldSearch]);

  const isStateCurrent: boolean =
    state.query === trimmedQuery && state.providers === providers;

  return useMemo(() => {
    if (!shouldSearch) {
      return providers.map((provider: PaletteSearchProvider) => {
        return {
          provider,
          results: [],
          isPending: false,
        };
      });
    }

    if (!isStateCurrent) {
      return providers.map((provider: PaletteSearchProvider) => {
        return {
          provider,
          results: [],
          isPending: true,
        };
      });
    }

    return providers.map((provider: PaletteSearchProvider) => {
      return {
        provider,
        results: state.resultsByProviderId[provider.id] || [],
        isPending: Boolean(state.pendingByProviderId[provider.id]),
      };
    });
  }, [providers, shouldSearch, isStateCurrent, state]);
};

export default useProviderSearch;
