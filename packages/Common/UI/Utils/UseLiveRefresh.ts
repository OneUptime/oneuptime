import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ObjectID from "../../Types/ObjectID";
import ModelEventType from "../../Types/Realtime/ModelEventType";
import CoalescedRefresh from "./CoalescedRefresh";
import { getOpenLiveConnection } from "./LiveConnection";
/*
 * Type-only on purpose: a part that reads again joins the connection the app
 * opened (LiveConnection), so a page that opens none - a status page - does
 * not load Realtime and socket.io with it.
 */
import type Realtime from "./Realtime";
import {
  LIVE_ROWS_MIN_INTERVAL_IN_MS,
  getLiveRowEventTypes,
} from "../Components/ModelTable/LiveRows";
import { getRecordIdText } from "../Components/ObjectID/RecordIdText";
import { MutableRefObject, useEffect, useMemo, useRef } from "react";

/*
 * A PART OF A PAGE THAT READS AGAIN WHEN WHAT IT SHOWS CHANGES.
 *
 * The server announces every record of some tables that is created, changed
 * or deleted - Incident, Alert, Monitor, ScheduledMaintenance and the rest
 * (a model's enableRealtimeEventsOn) - to the people who may read it. A part
 * that shows such records hears those announcements for the project it is
 * drawn in, for every kind it shows, and reads again:
 *
 *   - at once for the first change, then at most once every
 *     LIVE_ROWS_MIN_INTERVAL_IN_MS however many follow, of whichever kind
 *     (one CoalescedRefresh for all of them): a bulk action that resolves
 *     thousands of alerts announces every one, and is two reads, not one per
 *     record; the last change is always read;
 *   - not while the tab is hidden: it reads once when the tab is looked at
 *     again, if anything changed meanwhile;
 *   - only on the live connection the app keeps open (the Dashboard opens it
 *     as it starts, before anything is drawn). A page drawn without one - a
 *     preview, a status page - opens none on its account, and does not even
 *     load one.
 *
 * An announcement says only that a record changed, never what it holds: the
 * part reads what it shows again, through the API, with the reader's own
 * permissions. So nothing reaches the page that the person may not read.
 *
 * A side menu's count (UseLiveCount) and Home's overview (UseHomeOverview)
 * read again this way. A kind the server announces nothing for is not heard.
 *
 * A part that shows one record hears that record alone (modelId, #12435):
 * its own room, where the server announces every change of it and of no
 * other. An incident's Who Was Told reads again when the incident changes,
 * not when any incident of the project does - which, in an incident storm,
 * is every few seconds.
 */

export interface UseLiveRefreshOptions {
  // The kinds of record whose changes are heard. None, nothing is heard.
  modelTypes: ReadonlyArray<{ new (): BaseModel }>;
  /*
   * The one record whose changes are heard - created, changed or deleted -
   * and no other of its kind. Absent, every record of the kinds in the
   * project is heard.
   */
  modelId?: ObjectID | undefined;
  // False hears nothing: there is nothing to read again yet.
  isEnabled: boolean;
  /*
   * The project whose changes are heard; none, nothing is heard. Asked only
   * when something can be heard - a kind the server announces, on the app's
   * live connection - and on every render then, so a part drawn for another
   * project listens to that one.
   */
  getTenantId: () => ObjectID | null | undefined;
  // Reads again, keeping what is on show while it does.
  refresh: () => Promise<void>;
  /*
   * Whether a change is one to read again for, asked as it arrives - before
   * it waits for a hidden tab or the interval. A change it turns away reads
   * nothing. Unset, every change heard is read for.
   */
  isRelevant?: ((change: LiveRefreshChange) => boolean) | undefined;
  /*
   * How close together two reads may come: LIVE_ROWS_MIN_INTERVAL_IN_MS,
   * unless the part asks for a calmer pace, as Home's summary does (#12439).
   */
  minIntervalInMs?: number | undefined;
}

// A change the server announced, as isRelevant is told it.
export interface LiveRefreshChange {
  // The kind of record.
  modelType: { new (): BaseModel };
  /*
   * Created, changed or deleted. Null for one record's own room (modelId),
   * which hears every change of the record without saying which.
   */
  eventType: ModelEventType | null;
  // The record, as its id reads: lower case, "" when the event named none.
  modelId: string;
}

interface AnnouncedTable {
  modelType: { new (): BaseModel };
  tableName: string;
  eventTypes: Array<ModelEventType>;
}

const isPageHidden: () => boolean = (): boolean => {
  return (
    typeof document !== "undefined" && document.visibilityState === "hidden"
  );
};

// The tables of `modelTypes` the server announces changes of, each once.
export const getAnnouncedTables: (
  modelTypes: ReadonlyArray<{ new (): BaseModel }>,
) => Array<AnnouncedTable> = (
  modelTypes: ReadonlyArray<{ new (): BaseModel }>,
): Array<AnnouncedTable> => {
  const tables: Array<AnnouncedTable> = [];

  for (const modelType of modelTypes) {
    const model: BaseModel = new modelType();
    const tableName: string = model.tableName || "";
    const eventTypes: Array<ModelEventType> = getLiveRowEventTypes(model);

    if (
      eventTypes.length === 0 ||
      tables.some((table: AnnouncedTable): boolean => {
        return table.tableName === tableName;
      })
    ) {
      continue;
    }

    tables.push({
      modelType: modelType,
      tableName: tableName,
      eventTypes: eventTypes,
    });
  }

  return tables;
};

const useLiveRefresh: (options: UseLiveRefreshOptions) => void = (
  options: UseLiveRefreshOptions,
): void => {
  // The read of the moment: a change heard later reads what is asked then.
  const refreshRef: MutableRefObject<() => Promise<void>> = useRef<
    () => Promise<void>
  >(options.refresh);
  refreshRef.current = options.refresh;

  // And which changes are read for, as the caller weighs them then.
  const isRelevantRef: MutableRefObject<
    ((change: LiveRefreshChange) => boolean) | undefined
  > = useRef<((change: LiveRefreshChange) => boolean) | undefined>(
    options.isRelevant,
  );
  isRelevantRef.current = options.isRelevant;

  // The app's live connection, once it has opened one.
  const realtime: typeof Realtime | null = options.isEnabled
    ? getOpenLiveConnection()
    : null;

  /*
   * The kinds by name: a caller that builds its list again on every render
   * hears the same, and nothing is worked out again. A kind's name is its
   * table's, which the server knows it by; a class's own name is what the
   * bundler left of it (#12419).
   */
  const kinds: string = realtime
    ? options.modelTypes
        .map((modelType: { new (): BaseModel }): string => {
          return new modelType().tableName || "";
        })
        .join(",")
    : "";

  // What the server announces for those kinds: read once per list of kinds.
  const announced: Array<AnnouncedTable> = useMemo(() => {
    return kinds ? getAnnouncedTables(options.modelTypes) : [];
  }, [kinds]);

  const tenantId: string =
    announced.length > 0 ? options.getTenantId()?.toString() || "" : "";

  const recordId: string = options.modelId?.toString() || "";

  // What the subscriptions are for: they start over only when this changes.
  const subscriptionKey: string =
    announced.length > 0 && tenantId
      ? `${tenantId}|${recordId}|${announced
          .map((table: AnnouncedTable): string => {
            return `${table.tableName}:${table.eventTypes.join(",")}`;
          })
          .join("|")}`
      : "";

  const minIntervalInMs: number =
    options.minIntervalInMs ?? LIVE_ROWS_MIN_INTERVAL_IN_MS;

  useEffect(() => {
    if (!subscriptionKey || !realtime || announced.length === 0) {
      return undefined;
    }

    let isStopped: boolean = false;
    // A change was heard while the tab was hidden.
    let isPending: boolean = false;

    const refresh: CoalescedRefresh = new CoalescedRefresh({
      refresh: (): Promise<void> => {
        return refreshRef.current();
      },
      minIntervalInMs: minIntervalInMs,
    });

    const onChange: () => void = (): void => {
      if (isStopped) {
        return;
      }

      if (isPageHidden()) {
        isPending = true;
        return;
      }

      isPending = false;
      refresh.request();
    };

    // A change heard: read for it, unless the caller turns it away.
    const onHeard: (change: LiveRefreshChange) => void = (
      change: LiveRefreshChange,
    ): void => {
      if (isStopped) {
        return;
      }

      const isRelevant: ((change: LiveRefreshChange) => boolean) | undefined =
        isRelevantRef.current;

      if (isRelevant && !isRelevant(change)) {
        return;
      }

      onChange();
    };

    const onVisibilityChange: () => void = (): void => {
      if (isPending && !isPageHidden()) {
        onChange();
      }
    };

    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibilityChange);
    }

    const stopListening: Array<() => void> = [];

    for (const table of announced) {
      if (recordId) {
        /*
         * The record's own room hears every change of it, whatever kind is
         * asked for: one subscription for the table, asked as a change.
         */
        stopListening.push(
          realtime.listenToModelEvent<BaseModel>(
            {
              modelType: table.modelType,
              eventType: table.eventTypes.includes(ModelEventType.Update)
                ? ModelEventType.Update
                : table.eventTypes[0]!,
              tenantId: new ObjectID(tenantId),
              modelId: new ObjectID(recordId),
            },
            (modelId: unknown): void => {
              onHeard({
                modelType: table.modelType,
                eventType: null,
                modelId: getRecordIdText(modelId).toLowerCase(),
              });
            },
          ),
        );

        continue;
      }

      for (const eventType of table.eventTypes) {
        stopListening.push(
          realtime.listenToModelEvent<BaseModel>(
            {
              modelType: table.modelType,
              eventType: eventType,
              tenantId: new ObjectID(tenantId),
            },
            (modelId: unknown): void => {
              onHeard({
                modelType: table.modelType,
                eventType: eventType,
                modelId: getRecordIdText(modelId).toLowerCase(),
              });
            },
          ),
        );
      }
    }

    return (): void => {
      isStopped = true;
      refresh.stop();

      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }

      for (const stop of stopListening) {
        stop();
      }
    };
  }, [subscriptionKey, minIntervalInMs]);
};

export default useLiveRefresh;
