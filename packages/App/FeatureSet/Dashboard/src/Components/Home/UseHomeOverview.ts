import {
  fetchHomeOverview,
  fetchHomeOverviewParts,
  HOME_ATTENTION_SIGNAL_PRODUCTS,
  HomeLaterField,
  HomeOverviewCore,
  HomeOverviewData,
  HomeOverviewLater,
  HomeOverviewLoad,
  readProductSignals,
} from "./HomeOverviewData";
import {
  HOME_OVERVIEW_TOTALS,
  HomeOverviewPart,
  HomeOverviewTotal,
} from "Common/Types/Dashboard/DashboardHomeOverview";
import OwnedBy from "Common/Types/BaseDatabase/OwnedBy";
import ObjectID from "Common/Types/ObjectID";
import ProductKey from "Common/Types/Product/ProductKey";
import API from "Common/UI/Utils/API/API";
import CoalescedRefresh from "Common/UI/Utils/CoalescedRefresh";
import useLiveRefresh from "Common/UI/Utils/UseLiveRefresh";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertOwnerTeam from "Common/Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "Common/Models/DatabaseModels/AlertOwnerUser";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import {
  MutableRefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * Home's open-work numbers and rows, loaded once per project and kept fresh.
 *
 * - The first load shows skeletons; a refresh keeps what is on screen and
 *   only turns the refresh button's icon, so the page never flashes empty.
 * - A response that arrives after the project changed, or after a newer
 *   request went out, is dropped: it would show one project's incidents
 *   under another project's name.
 * - It follows what it counts as it changes (#8963), one part at a time
 *   (#12439): an incident opened reads the open incidents again, a monitor
 *   going offline the monitors that are not operational, an SLO at risk the
 *   SLOs - anywhere in the project, by anyone - and nothing else. Quietly:
 *   what is on screen stays, the refresh button stays still, and a read
 *   that fails keeps it. At once for the first change of a kind, then at
 *   most once every HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS however many of
 *   that kind follow (UseLiveRefresh), never while the tab is hidden, and
 *   only on the app's live connection. What each change says is only that
 *   a record changed: the part is read again with the reader's own
 *   permissions.
 *
 *   Each change used to read the whole batch again - 7 to 13 requests -
 *   at most every five seconds: in an outage, when incidents, alerts and
 *   monitors change every second, 84 to 156 requests a minute from every
 *   open Home tab, most of them answering what had not changed.
 * - The two totals (monitors, SLOs) move only when one is created, archived
 *   or deleted. A change of their kind reads them again at most once every
 *   HOME_OVERVIEW_TOTALS_MIN_INTERVAL_IN_MS after they were last read (the
 *   batch's read included), and the last change is always read. While there
 *   are none, a change reads them with their part at once: the first one
 *   created shows straight away, and a project with none sends no flood of
 *   changes.
 * - A Home tab left in the background reads nothing while it is hidden.
 *   Looked at again, it reads at once the parts whose kind changed
 *   meanwhile, and the whole batch once what it shows is older than
 *   STALE_AFTER_MS - the batch's answer then stands for every part. Nothing
 *   polls: a tab nobody reads makes no requests.
 * - Every read is ONE request (#12710): the whole batch, a part (with its
 *   total when that is read with it), or a total. The server reads them and
 *   the states they are scoped to (DashboardHomeOverviewAPI), so no state
 *   list is ever read here.
 * - The batch reads the open work of the products the project uses in that
 *   same request (#12726). Nothing holds Home back for it: a signal the
 *   server is still reading when the rest is read comes back late, and is
 *   read again on its own; Data Observability's issues are read beside the
 *   request. Home shows what it has, and each lands when it is read -
 *   keeping, meanwhile, what was on screen for it. Only the headline waits
 *   for a signal with nothing on screen yet, and only when it would say all
 *   is well (isAwaitingSignals): a signal can only add work, so incidents or
 *   issues already found stand.
 * - Filtered by owner (#12701), every read - the first, Refresh, a part read
 *   after a change - is narrowed to what the Owner chip matches, and the
 *   products' own open work, which has no owners, is not read; the totals
 *   stay the project's. Another filter is another page: what was counted for
 *   the last one leaves the screen at once, and an answer for it that
 *   arrives late is dropped. Who owns a record then decides whether it
 *   counts, so an owner added to or taken off an incident or an alert - the
 *   owner tables that announce theirs (#12591) - reads its part as a change
 *   of the record does, at the same pace.
 */

export const HOME_OVERVIEW_STALE_AFTER_MS: number = 60 * 1000;

/*
 * How long the headline waits, at most, for a signal with nothing on screen
 * yet before it says what it knows: Data Observability's issues take half a
 * second and more for twenty thousand tables. A signal landing after that
 * moves it then.
 */
export const HOME_SIGNALS_HEADLINE_WAIT_MS: number = 3 * 1000;

/*
 * How close together two reads of one part may come while changes of its
 * kind keep coming. Home is a summary, not a queue: in an outage it reads
 * its incidents, alerts and monitors twice a minute each, not every five
 * seconds (LIVE_ROWS_MIN_INTERVAL_IN_MS, the lists' pace).
 */
export const HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS: number = 30 * 1000;

// How close together two reads of a total may come, the batch's included.
export const HOME_OVERVIEW_TOTALS_MIN_INTERVAL_IN_MS: number = 5 * 60 * 1000;

/*
 * The kinds of record the batch counts (HomeOverviewData): a change to any
 * of them can move a number, the headline or a row of Needs attention.
 */
export const HOME_OVERVIEW_LIVE_MODEL_TYPES: ReadonlyArray<{
  new (): BaseModel;
}> = [Incident, Alert, Monitor, ScheduledMaintenance, ServiceLevelObjective];

// The two totals the batch reads beside the parts (Common's HomeOverviewTotal).
export { HomeOverviewTotal };

const TOTALS: ReadonlyArray<HomeOverviewTotal> = HOME_OVERVIEW_TOTALS;

// A total read alone, in one request, as the batch reads it.
const readTotalAlone: (
  projectId: ObjectID,
  total: HomeOverviewTotal,
) => Promise<number> = async (
  projectId: ObjectID,
  total: HomeOverviewTotal,
): Promise<number> => {
  const read: Partial<HomeOverviewCore> = await fetchHomeOverviewParts(
    projectId,
    { parts: [], totals: [total] },
  );

  // fetchHomeOverviewParts read it, or threw.
  return read[total] as number;
};

// One part of the batch, and the kind of record whose changes move it.
export interface HomeOverviewSection {
  modelType: { new (): BaseModel };
  /*
   * The kind's owner tables, where they announce their changes (#12591):
   * while Home is filtered by owner, an owner added or taken off moves the
   * part as a change of the record does (#12701).
   */
  ownerModelTypes?: ReadonlyArray<{ new (): BaseModel }> | undefined;
  // The part the server reads for it, alone, as the batch reads it.
  part: HomeOverviewPart;
  // The total a change of the same kind can move, if any.
  total?: HomeOverviewTotal | undefined;
}

const INCIDENTS_SECTION: HomeOverviewSection = {
  modelType: Incident,
  ownerModelTypes: [IncidentOwnerUser, IncidentOwnerTeam],
  part: HomeOverviewPart.ActiveIncidents,
};

const ALERTS_SECTION: HomeOverviewSection = {
  modelType: Alert,
  ownerModelTypes: [AlertOwnerUser, AlertOwnerTeam],
  part: HomeOverviewPart.ActiveAlerts,
};

const MONITORS_SECTION: HomeOverviewSection = {
  modelType: Monitor,
  part: HomeOverviewPart.NotOperationalMonitors,
  total: HomeOverviewTotal.TotalMonitors,
};

const MAINTENANCE_SECTION: HomeOverviewSection = {
  modelType: ScheduledMaintenance,
  part: HomeOverviewPart.OngoingMaintenance,
};

const SLOS_SECTION: HomeOverviewSection = {
  modelType: ServiceLevelObjective,
  part: HomeOverviewPart.SlosNeedingAttention,
  total: HomeOverviewTotal.TotalSlos,
};

// The parts that follow their changes, one for each kind the batch counts.
export const HOME_OVERVIEW_SECTIONS: ReadonlyArray<HomeOverviewSection> = [
  INCIDENTS_SECTION,
  ALERTS_SECTION,
  MONITORS_SECTION,
  MAINTENANCE_SECTION,
  SLOS_SECTION,
];

const isPageHidden: () => boolean = (): boolean => {
  return (
    typeof document !== "undefined" && document.visibilityState === "hidden"
  );
};

/*
 * One part following the changes of its kind in the project on show: read
 * alone, at once for the first change, then at most once every
 * HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS however many follow. Filtered by
 * owner, its owner tables' changes are its changes too, at the same pace.
 */
const useSectionFollowsChanges: (data: {
  section: HomeOverviewSection;
  projectIdString: string | null;
  isFilteredByOwner: boolean;
  readAfterChange: (section: HomeOverviewSection) => Promise<void>;
}) => void = (data: {
  section: HomeOverviewSection;
  projectIdString: string | null;
  isFilteredByOwner: boolean;
  readAfterChange: (section: HomeOverviewSection) => Promise<void>;
}): void => {
  const modelTypes: Array<{ new (): BaseModel }> = data.isFilteredByOwner
    ? [data.section.modelType, ...(data.section.ownerModelTypes || [])]
    : [data.section.modelType];

  useLiveRefresh({
    modelTypes: modelTypes,
    isEnabled: Boolean(data.projectIdString),
    getTenantId: (): ObjectID | null => {
      return data.projectIdString ? new ObjectID(data.projectIdString) : null;
    },
    refresh: (): Promise<void> => {
      return data.readAfterChange(data.section);
    },
    minIntervalInMs: HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS,
  });
};

export interface UseHomeOverviewResult {
  data: HomeOverviewData | null;
  // The first load, before anything can be drawn.
  isLoading: boolean;
  // A refresh while the last result stays on screen.
  isRefreshing: boolean;
  // Why the last load failed, or "" when it did not.
  error: string;
  // When `data` was read.
  loadedAt: Date | null;
  /*
   * A signal with nothing on screen yet is still being read (at most
   * HOME_SIGNALS_HEADLINE_WAIT_MS): the headline does not say all is well
   * before it lands.
   */
  isAwaitingSignals: boolean;
  refresh: () => void;
}

interface LoadOptions {
  isRefresh: boolean;
  /*
   * A read nobody asked for: Home following a change it heard. Quiet - the
   * refresh button does not turn - and one that fails keeps what is on
   * screen rather than saying it could not refresh; the next change, or
   * Refresh, reads again.
   */
  isBackground?: boolean | undefined;
}

const useHomeOverview: (
  projectId: ObjectID | null,
  activeProducts?: ReadonlyArray<ProductKey>,
  ownedBy?: OwnedBy | null,
) => UseHomeOverviewResult = (
  projectId: ObjectID | null,
  activeProducts: ReadonlyArray<ProductKey> = [],
  ownedBy: OwnedBy | null = null,
): UseHomeOverviewResult => {
  const projectIdString: string | null = projectId
    ? projectId.toString()
    : null;

  /*
   * The owner filter by its VALUE, as the server reads it ("" when Home is
   * not filtered): a caller that builds the filter again on every render
   * must not re-fire the batch.
   */
  const ownerFilterKey: string = ownedBy ? ownedBy.toString() : "";
  const isFilteredByOwner: boolean = ownerFilterKey !== "";

  /*
   * Keep only the active products that produce Home attention signals, in
   * canonical order, serialized to a stable string so re-renders never
   * trigger duplicate fetches.
   */
  const signalProducts: Array<ProductKey> =
    HOME_ATTENTION_SIGNAL_PRODUCTS.filter((product: ProductKey): boolean => {
      return activeProducts.includes(product);
    });
  const signalProductsKey: string = signalProducts.join(",");

  const [data, setData] = useState<HomeOverviewData | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(Boolean(projectId));
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [loadedAt, setLoadedAt] = useState<Date | null>(null);
  const [isAwaitingSignals, setIsAwaitingSignals] = useState<boolean>(false);

  // Every load takes a number; only the latest one may write its result.
  const latestRequest: MutableRefObject<number> = useRef<number>(0);
  const loadedAtRef: MutableRefObject<Date | null> = useRef<Date | null>(null);
  const isLoadInFlight: MutableRefObject<boolean> = useRef<boolean>(false);
  const hasData: MutableRefObject<boolean> = useRef<boolean>(false);
  // The batch being read, for a read after a change to wait for.
  const readInFlight: MutableRefObject<Promise<HomeOverviewData> | null> =
    useRef<Promise<HomeOverviewData> | null>(null);
  // The project on show: a read for one that was left never starts.
  const shownProjectId: MutableRefObject<string | null> = useRef<string | null>(
    projectIdString,
  );
  shownProjectId.current = projectIdString;
  const signalProductsRef: MutableRefObject<Array<ProductKey>> =
    useRef<Array<ProductKey>>(signalProducts);
  signalProductsRef.current = signalProducts;
  // The owner filter on show: every read narrows itself to it.
  const ownedByRef: MutableRefObject<OwnedBy | null> = useRef<OwnedBy | null>(
    ownedBy,
  );
  ownedByRef.current = ownedBy;
  // Tracks which product signal set the last batch or side-load already fetched.
  const fetchedSignalKeyRef: MutableRefObject<string> = useRef<string>("");
  // Signals read on their own while the batch was out: kept when it lands.
  const pendingSignalsRef: MutableRefObject<Partial<HomeOverviewData> | null> =
    useRef<Partial<HomeOverviewData> | null>(null);
  /*
   * The signals still to come with nothing on screen for them, each counted
   * once for every read that will bring it: the headline waits while any is
   * (isAwaitingSignals), at most HOME_SIGNALS_HEADLINE_WAIT_MS.
   */
  const awaitedFields: MutableRefObject<Map<HomeLaterField, number>> = useRef<
    Map<HomeLaterField, number>
  >(new Map<HomeLaterField, number>());
  const awaitTimer: MutableRefObject<ReturnType<typeof setTimeout> | null> =
    useRef<ReturnType<typeof setTimeout> | null>(null);
  // What is on screen, for a change to ask whether a total is still none.
  const dataRef: MutableRefObject<HomeOverviewData | null> =
    useRef<HomeOverviewData | null>(data);
  dataRef.current = data;
  // Each total's reads after a change, for the project on show.
  const totalRefreshes: MutableRefObject<
    Partial<Record<HomeOverviewTotal, CoalescedRefresh>>
  > = useRef<Partial<Record<HomeOverviewTotal, CoalescedRefresh>>>({});

  /*
   * Puts what was read on its own - a part, a total - on screen beside the
   * rest. Kept in dataRef at once as well: a change heard before React draws
   * it asks of it whether a total is still none.
   */
  const showPart: (update: Partial<HomeOverviewData>) => void = useCallback(
    (update: Partial<HomeOverviewData>): void => {
      if (dataRef.current) {
        dataRef.current = { ...dataRef.current, ...update };
      }

      setData((previous: HomeOverviewData | null): HomeOverviewData | null => {
        return previous ? { ...previous, ...update } : previous;
      });
    },
    [],
  );

  // Waits for nothing any more: the headline says what it knows.
  const stopAwaiting: () => void = useCallback((): void => {
    awaitedFields.current = new Map<HomeLaterField, number>();

    if (awaitTimer.current) {
      clearTimeout(awaitTimer.current);
      awaitTimer.current = null;
    }

    setIsAwaitingSignals(false);
  }, []);

  /*
   * Counts what a read will bring that has nothing on screen yet, and
   * answers how to let it go once the read lands, however it lands.
   */
  const awaitFields: (fields: ReadonlyArray<HomeLaterField>) => () => void =
    useCallback(
      (fields: ReadonlyArray<HomeLaterField>): (() => void) => {
        const awaited: Map<HomeLaterField, number> = awaitedFields.current;
        const counted: Array<HomeLaterField> = fields.filter(
          (field: HomeLaterField): boolean => {
            return !dataRef.current || dataRef.current[field] === undefined;
          },
        );

        if (counted.length === 0) {
          return (): void => {};
        }

        for (const field of counted) {
          awaited.set(field, (awaited.get(field) || 0) + 1);
        }

        setIsAwaitingSignals(true);

        if (!awaitTimer.current) {
          awaitTimer.current = setTimeout(
            stopAwaiting,
            HOME_SIGNALS_HEADLINE_WAIT_MS,
          );
        }

        let isLetGo: boolean = false;

        return (): void => {
          // Once - and not after the wait was given up or started again.
          if (isLetGo || awaited !== awaitedFields.current) {
            return;
          }

          isLetGo = true;

          for (const field of counted) {
            const left: number = (awaited.get(field) || 0) - 1;

            if (left > 0) {
              awaited.set(field, left);
            } else {
              awaited.delete(field);
            }
          }

          if (awaited.size === 0) {
            stopAwaiting();
          }
        };
      },
      [stopAwaiting],
    );

  /*
   * What lands after a load or on its own, each when it is read: shown
   * while `isCurrent` says it still answers for what is on screen, and let
   * go by the headline however it lands.
   */
  const showLater: (
    later: ReadonlyArray<HomeOverviewLater>,
    isCurrent: () => boolean,
  ) => void = useCallback(
    (
      later: ReadonlyArray<HomeOverviewLater>,
      isCurrent: () => boolean,
    ): void => {
      for (const each of later) {
        const letGo: () => void = awaitFields(each.fields);

        each.read
          .then((update: Partial<HomeOverviewData>): void => {
            if (isCurrent()) {
              showPart(update);
            }
          })
          .catch(() => {
            // It never fails: a read that fails brings none.
          })
          .finally(letGo);
      }
    },
    [awaitFields, showPart],
  );

  const load: (options: LoadOptions) => Promise<void> = useCallback(
    async (options: LoadOptions): Promise<void> => {
      if (!projectIdString || projectIdString !== shownProjectId.current) {
        return;
      }

      latestRequest.current += 1;
      const requestNumber: number = latestRequest.current;
      isLoadInFlight.current = true;

      const isBackground: boolean = Boolean(options.isBackground);

      /*
       * A refresh with nothing on screen yet - Try again after a failed
       * first load - is a load: the skeletons say something is happening.
       * A read nobody asked for says nothing at all.
       */
      if (!isBackground) {
        if (options.isRefresh && hasData.current) {
          setIsRefreshing(true);
        } else {
          setIsLoading(true);
        }
      }

      try {
        const readOwnedBy: OwnedBy | null = ownedByRef.current;
        // Filtered by owner, the products' open work is not read (it has no owners).
        const productsToQuery: Array<ProductKey> = readOwnedBy
          ? []
          : signalProductsRef.current;
        const productsKeyForRequest: string = productsToQuery.join(",");
        fetchedSignalKeyRef.current = productsKeyForRequest;
        pendingSignalsRef.current = null;

        const loading: Promise<HomeOverviewLoad> = fetchHomeOverview(
          new ObjectID(projectIdString),
          productsToQuery,
          readOwnedBy,
        );
        // What a part read after a change waits for: what Home shows at once.
        const reading: Promise<HomeOverviewData> = loading.then(
          (loaded: HomeOverviewLoad): HomeOverviewData => {
            return loaded.data;
          },
        );
        reading.catch(() => {
          // Its failure is the load's, handled below.
        });
        readInFlight.current = reading;

        const result: HomeOverviewLoad = await loading;

        if (requestNumber !== latestRequest.current) {
          return;
        }

        /*
         * What lands later keeps, meanwhile, what was on screen for it - a
         * refresh's signals stay until their new answer - and signals read
         * on their own while the batch was out are kept as well.
         */
        const kept: Partial<HomeOverviewData> = {};

        for (const later of result.later) {
          for (const field of later.fields) {
            if (dataRef.current && dataRef.current[field] !== undefined) {
              (kept as Record<string, unknown>)[field] = dataRef.current[field];
            }
          }
        }

        const mergedResult: HomeOverviewData = {
          ...result.data,
          ...kept,
          ...(pendingSignalsRef.current || {}),
        };

        const now: Date = new Date();
        loadedAtRef.current = now;
        hasData.current = true;
        dataRef.current = mergedResult;
        setData(mergedResult);
        setLoadedAt(now);
        setError("");

        // The batch read the totals: their next read after a change waits.
        for (const total of TOTALS) {
          totalRefreshes.current[total]?.restartInterval();
        }

        // Each lands on its own, while this is still the latest load.
        showLater(result.later, (): boolean => {
          return (
            requestNumber === latestRequest.current &&
            projectIdString === shownProjectId.current
          );
        });
      } catch (err) {
        if (requestNumber !== latestRequest.current) {
          return;
        }

        /*
         * What is on screen was right a moment ago: a read nobody asked for
         * keeps it, and the next change reads again. With nothing on screen,
         * the failure is said, as a first load's is.
         */
        if (isBackground && hasData.current) {
          return;
        }

        setError(API.getFriendlyMessage(err));
      } finally {
        if (requestNumber === latestRequest.current) {
          isLoadInFlight.current = false;
          readInFlight.current = null;
          setIsLoading(false);
          setIsRefreshing(false);
        }
      }
    },
    [projectIdString, showLater],
  );

  useEffect(() => {
    /*
     * A new project, or another owner filter: nothing counted for the last
     * one may stay on screen.
     */
    setData(null);
    dataRef.current = null;
    hasData.current = false;
    setLoadedAt(null);
    loadedAtRef.current = null;
    setError("");
    setIsRefreshing(false);
    fetchedSignalKeyRef.current = "";
    pendingSignalsRef.current = null;
    // Nor is anything of it awaited.
    stopAwaiting();

    if (!projectIdString) {
      // Drop anything still in flight for the project that was left.
      latestRequest.current += 1;
      isLoadInFlight.current = false;
      readInFlight.current = null;
      setIsLoading(false);
      return;
    }

    load({ isRefresh: false }).catch(() => {
      // handled in load.
    });
    /*
     * Keyed on the id's string VALUE, not the ObjectID instance: a caller
     * that builds the id again on every render must not re-fire the batch.
     * The owner filter likewise.
     */
  }, [projectIdString, ownerFilterKey]);

  /*
   * When ProjectProducts finishes loading after Home mounted and discovers
   * active signal products (Security Events, Data Security, Data Observability,
   * Exceptions, AI Insights), read only those product signals - one request
   * without the parts, and Data Observability's issues on their own - and
   * merge each in as it lands, without re-fetching the core batch or
   * flashing skeletons.
   */
  useEffect(() => {
    if (
      !projectIdString ||
      // Filtered by owner, the products' open work is not shown.
      ownerFilterKey ||
      !signalProductsKey ||
      signalProductsKey === fetchedSignalKeyRef.current
    ) {
      return undefined;
    }

    let isCurrent: boolean = true;
    fetchedSignalKeyRef.current = signalProductsKey;

    const isShown: () => boolean = (): boolean => {
      return isCurrent && projectIdString === shownProjectId.current;
    };

    showLater(
      readProductSignals(
        new ObjectID(projectIdString),
        signalProductsRef.current,
      ).map((later: HomeOverviewLater): HomeOverviewLater => {
        return {
          fields: later.fields,
          // Kept for a batch out meanwhile, which read them not.
          read: later.read.then(
            (update: Partial<HomeOverviewData>): Partial<HomeOverviewData> => {
              if (isShown()) {
                pendingSignalsRef.current = {
                  ...(pendingSignalsRef.current || {}),
                  ...update,
                };
              }

              return update;
            },
          ),
        };
      }),
      isShown,
    );

    return () => {
      isCurrent = false;
    };
  }, [projectIdString, signalProductsKey, ownerFilterKey]);

  // The headline's wait ends with Home.
  useEffect(() => {
    return () => {
      if (awaitTimer.current) {
        clearTimeout(awaitTimer.current);
        awaitTimer.current = null;
      }
    };
  }, []);

  /*
   * A total read again after a change of its kind, quietly. A batch that
   * went out since answers for it, so this read gives way to it.
   */
  const readTotal: (total: HomeOverviewTotal) => Promise<void> = useCallback(
    async (total: HomeOverviewTotal): Promise<void> => {
      if (
        !projectIdString ||
        projectIdString !== shownProjectId.current ||
        !hasData.current
      ) {
        return;
      }

      const batch: number = latestRequest.current;

      try {
        const value: number = await readTotalAlone(
          new ObjectID(projectIdString),
          total,
        );

        if (
          batch !== latestRequest.current ||
          projectIdString !== shownProjectId.current
        ) {
          return;
        }

        const update: Partial<HomeOverviewData> = {};
        update[total] = value;
        showPart(update);
      } catch {
        // What is on screen stays; the next change of its kind asks again.
      }
    },
    [projectIdString, showPart],
  );

  const readTotalRef: MutableRefObject<
    (total: HomeOverviewTotal) => Promise<void>
  > = useRef<(total: HomeOverviewTotal) => Promise<void>>(readTotal);
  readTotalRef.current = readTotal;

  /*
   * A change to one part of what the batch counts: that part is read again,
   * alone and quietly. A batch already out - the first load, Refresh - may
   * have started before the change, so it is waited for, never dropped, and
   * the part read after it. A batch that goes out while the part is read
   * answers for it: the part's answer gives way to it.
   */
  const readSectionAfterChange: (
    section: HomeOverviewSection,
  ) => Promise<void> = useCallback(
    async (section: HomeOverviewSection): Promise<void> => {
      const reading: Promise<HomeOverviewData> | null = isLoadInFlight.current
        ? readInFlight.current
        : null;

      if (reading) {
        await reading.catch(() => {
          // That read's own failure is handled where it was made.
          return null;
        });
      }

      if (!projectIdString || projectIdString !== shownProjectId.current) {
        return;
      }

      // Nothing on screen to update (the first load failed): the batch, quietly.
      if (!hasData.current) {
        await load({ isRefresh: true, isBackground: true });
        return;
      }

      const batch: number = latestRequest.current;
      const projectId: ObjectID = new ObjectID(projectIdString);
      const total: HomeOverviewTotal | undefined = section.total;
      /*
       * None yet: the change may be the first one, so its total is read
       * with it - and a project with none sends no flood of their changes.
       */
      const isTotalRead: boolean = Boolean(
        total && dataRef.current && dataRef.current[total] === 0,
      );
      let isTotalFresh: boolean = false;

      try {
        /*
         * One request: the part, and its total with it when that is read -
         * the part narrowed to the owner filter on show (#12701). Another
         * filter sends a batch of its own, which this answer gives way to.
         */
        const update: Partial<HomeOverviewCore> = await fetchHomeOverviewParts(
          projectId,
          {
            parts: [section.part],
            totals: total && isTotalRead ? [total] : [],
          },
          ownedByRef.current,
        );

        if (
          batch === latestRequest.current &&
          projectIdString === shownProjectId.current
        ) {
          if (total && isTotalRead) {
            isTotalFresh = true;
          }

          showPart(update);

          const now: Date = new Date();
          loadedAtRef.current = now;
          setLoadedAt(now);
          setError("");
        }
      } catch {
        /*
         * A read nobody asked for: what is on screen stays, and the next
         * change of its kind reads again.
         */
      }

      if (total) {
        const totalRefresh: CoalescedRefresh | undefined =
          totalRefreshes.current[total];

        // Read now: the next one waits. Not read: it follows, in its time.
        if (isTotalFresh) {
          totalRefresh?.restartInterval();
        } else {
          totalRefresh?.request();
        }
      }
    },
    [projectIdString, load, showPart],
  );

  /*
   * Each part hears the changes of its own kind. Heard before the stale
   * check below (effects run in order), so a tab that comes back with a
   * change pending reads that part at once; a batch the stale check sends
   * then answers for every part, and the part's answer gives way to it.
   */
  useSectionFollowsChanges({
    section: INCIDENTS_SECTION,
    projectIdString,
    isFilteredByOwner,
    readAfterChange: readSectionAfterChange,
  });
  useSectionFollowsChanges({
    section: ALERTS_SECTION,
    projectIdString,
    isFilteredByOwner,
    readAfterChange: readSectionAfterChange,
  });
  useSectionFollowsChanges({
    section: MONITORS_SECTION,
    projectIdString,
    isFilteredByOwner,
    readAfterChange: readSectionAfterChange,
  });
  useSectionFollowsChanges({
    section: MAINTENANCE_SECTION,
    projectIdString,
    isFilteredByOwner,
    readAfterChange: readSectionAfterChange,
  });
  useSectionFollowsChanges({
    section: SLOS_SECTION,
    projectIdString,
    isFilteredByOwner,
    readAfterChange: readSectionAfterChange,
  });

  useEffect(() => {
    if (!projectIdString || typeof document === "undefined") {
      return;
    }

    const onVisibilityChange: () => void = (): void => {
      if (document.visibilityState !== "visible" || isLoadInFlight.current) {
        return;
      }

      const lastLoadedAt: Date | null = loadedAtRef.current;

      if (
        lastLoadedAt &&
        Date.now() - lastLoadedAt.getTime() >= HOME_OVERVIEW_STALE_AFTER_MS
      ) {
        load({ isRefresh: true }).catch(() => {
          // handled in load.
        });
      }
    };

    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [projectIdString, load]);

  /*
   * The totals' reads after a change, for the project on show: at most once
   * every HOME_OVERVIEW_TOTALS_MIN_INTERVAL_IN_MS after they were last read,
   * the batch's read included. Never while the tab is hidden: one due then
   * is read when the tab is looked at again, unless a batch is going out -
   * heard after the stale check above, so the batch it sends is out by then.
   */
  useEffect(() => {
    if (!projectIdString) {
      return undefined;
    }

    const pending: Set<HomeOverviewTotal> = new Set<HomeOverviewTotal>();
    const refreshes: Partial<Record<HomeOverviewTotal, CoalescedRefresh>> = {};

    for (const total of TOTALS) {
      const totalRefresh: CoalescedRefresh = new CoalescedRefresh({
        minIntervalInMs: HOME_OVERVIEW_TOTALS_MIN_INTERVAL_IN_MS,
        refresh: async (): Promise<void> => {
          if (isPageHidden()) {
            pending.add(total);
            return;
          }

          await readTotalRef.current(total);
        },
      });

      // The batch for this project is out, or read already.
      totalRefresh.restartInterval();
      refreshes[total] = totalRefresh;
    }

    totalRefreshes.current = refreshes;

    const onVisibilityChange: () => void = (): void => {
      if (isPageHidden() || pending.size === 0) {
        return;
      }

      const due: Array<HomeOverviewTotal> = Array.from(pending);
      pending.clear();

      // A batch going out reads them.
      if (isLoadInFlight.current) {
        return;
      }

      for (const total of due) {
        readTotalRef
          .current(total)
          .then((): void => {
            refreshes[total]?.restartInterval();
          })
          .catch(() => {
            // handled in readTotal.
          });
      }
    };

    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibilityChange);
    }

    return () => {
      for (const total of TOTALS) {
        refreshes[total]?.stop();
      }

      if (totalRefreshes.current === refreshes) {
        totalRefreshes.current = {};
      }

      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
    };
  }, [projectIdString]);

  const refresh: () => void = useCallback((): void => {
    load({ isRefresh: true }).catch(() => {
      // handled in load.
    });
  }, [load]);

  return {
    data,
    isLoading,
    isRefreshing,
    error,
    loadedAt,
    isAwaitingSignals,
    refresh,
  };
};

export default useHomeOverview;
