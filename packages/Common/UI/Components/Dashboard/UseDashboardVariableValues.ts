import DashboardVariable, {
  DashboardVariableType,
} from "../../../Types/Dashboard/DashboardVariable";
import { ATTRIBUTE_VALUES_LIMIT } from "../../../Types/Telemetry/AttributeSuggestionLimits";
import {
  MutableRefObject,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * What the picker of a Telemetry Attribute variable offers, on a dashboard
 * and on its public page: the first values of its attribute by name. Of an
 * attribute with more than these, the server is asked for the values that
 * hold what is typed (issue #20427).
 */

// How long the reader has to stop typing before the server is asked.
const SEARCH_PAUSE_IN_MS: number = 400;

export interface DashboardVariableValues {
  // By name, with those that a search found.
  values: Array<string>;
  // The first values are on their way.
  isLoading: boolean;
  // Those that hold what is typed are on their way.
  isSearching: boolean;
  // Hand the picker's onSearchTextChange this.
  onSearchTextChange: (text: string) => void;
}

export default function useDashboardVariableValues(data: {
  variable: DashboardVariable;
  /*
   * Reads the first values that hold `searchText`, of all of them for "". A
   * new function reads the picker's values again.
   */
  readValues: (searchText: string) => Promise<Array<string>>;
}): DashboardVariableValues {
  const { readValues } = data;
  const hasValues: boolean =
    data.variable.type === DashboardVariableType.TelemetryAttribute &&
    Boolean(data.variable.attributeKey);

  const [firstValues, setFirstValues] = useState<Array<string>>([]);
  const [foundValues, setFoundValues] = useState<Array<string>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [isSearching, setIsSearching] = useState<boolean>(false);
  const pauseRef: MutableRefObject<ReturnType<typeof setTimeout> | undefined> =
    useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  // Counts the searches: the answer to an older one is not taken.
  const searchRef: MutableRefObject<number> = useRef<number>(0);

  const stopSearch: () => void = useCallback((): void => {
    clearTimeout(pauseRef.current);
    searchRef.current++;
  }, []);

  useEffect(() => {
    let cancelled: boolean = false;

    setFoundValues([]);
    setIsSearching(false);
    setIsLoading(hasValues);

    if (hasValues) {
      readValues("")
        .catch((): Array<string> => {
          return [];
        })
        .then((values: Array<string>) => {
          if (cancelled) {
            return;
          }
          setFirstValues(values);
          setIsLoading(false);
        });
    }

    return () => {
      cancelled = true;
      stopSearch();
    };
  }, [hasValues, readValues, stopSearch]);

  const mayHaveMore: boolean = firstValues.length >= ATTRIBUTE_VALUES_LIMIT;

  const onSearchTextChange: (text: string) => void = useCallback(
    (text: string): void => {
      stopSearch();

      const searchText: string = text.trim();
      const isAsked: boolean = mayHaveMore && searchText !== "";

      setIsSearching(isAsked);

      if (!isAsked) {
        return;
      }

      const search: number = searchRef.current;

      pauseRef.current = setTimeout(() => {
        readValues(searchText)
          .catch((): Array<string> => {
            // Those read already are still offered.
            return [];
          })
          .then((values: Array<string>) => {
            if (search !== searchRef.current) {
              return;
            }
            setFoundValues((found: Array<string>): Array<string> => {
              return [...found, ...values];
            });
            setIsSearching(false);
          });
      }, SEARCH_PAUSE_IN_MS);
    },
    [mayHaveMore, readValues, stopSearch],
  );

  // One that was found stays: it may be the one that is picked.
  const values: Array<string> = useMemo((): Array<string> => {
    return foundValues.length === 0
      ? firstValues
      : Array.from(new Set([...firstValues, ...foundValues])).sort();
  }, [firstValues, foundValues]);

  return { values, isLoading, isSearching, onSearchTextChange };
}
