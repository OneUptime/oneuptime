import { SQL, Statement } from "../Utils/AnalyticsDatabase/Statement";
import {
  AGGREGATION_SCAN_MAX_THREADS,
  AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_IN_BYTES,
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import ProfileSampleDatabaseService from "./ProfileSampleService";
import ProfileDatabaseService from "./ProfileService";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Includes from "../../Types/BaseDatabase/Includes";
import Query from "../../Types/BaseDatabase/Query";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import OneUptimeDate from "../../Types/Date";
import Profile from "../../Models/AnalyticsModels/Profile";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import TelemetryReadScopeUtil from "../Utils/Telemetry/TelemetryReadScope";
import { DbJSONResponse, Results } from "./AnalyticsDatabaseService";
import {
  ParsedProfileFrame,
  getProfileFunctionKey,
  isOwnProfileFrame,
  parseProfileFrame,
} from "../../Utils/Profiles/ProfileFrames";
import {
  ProfileFunctionChange,
  compareProfileWindows,
  isComparisonFooted,
  limitProfileComparison,
} from "../../Utils/Profiles/ProfileComparison";
import {
  ProfileCategory,
  ProfileCategoryAvailability,
  ProfileTypeActivity,
  getAvailableProfileCategories,
  getQueryProfileTypes,
} from "../../Utils/Profiles/ProfileTypes";
import { PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES } from "../../Types/Telemetry/ProfileServiceHotSpotsApi";
import BadDataException from "../../Types/Exception/BadDataException";
import {
  PROFILE_FUNCTIONS_MAX_BLOCK_SIZE,
  ProfileFunctionSort,
  buildProfileFunctionsStatement,
  getProfileFunctionsShown,
} from "../Utils/Profile/ProfileFunctionsStatement";

// --- Interfaces ---

export interface ProfileFlamegraphNode {
  functionName: string;
  fileName: string;
  lineNumber: number;
  selfValue: number;
  totalValue: number;
  children: ProfileFlamegraphNode[];
  frameType: string;
}

export interface FlamegraphRequest {
  projectId: ObjectID;
  profileId?: string;
  startTime?: Date;
  endTime?: Date;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  /**
   * Single profile type to filter on. Kept for backwards compat. When
   * `profileTypes` is also supplied, `profileTypes` wins.
   */
  profileType?: string;
  /**
   * Multiple raw profile-type strings to OR together. The UI maps a
   * user-facing category (e.g. "CPU") to all the raw type strings real
   * agents actually emit (e.g. ["cpu", "samples"]).
   */
  profileTypes?: Array<string>;
  /**
   * Restricts to samples correlated with one trace
   * (ProfileSample.traceId, bloom-indexed).
   */
  traceId?: string;
  /**
   * Restricts to samples correlated with specific spans
   * (ProfileSample.spanId, bloom-indexed). Usually combined with
   * `traceId`, but span ids are random enough to stand alone.
   */
  spanIds?: Array<string>;
  /*
   * With a profileId: when that profile's samples were taken
   * (getProfileSampleTime). A read of one profile sets it itself before
   * it reads (#12260), so the read opens only the days the profile ran.
   * It narrows the samples read and nothing else: the window
   * (startTime, endTime) and a trace's window stay as the caller gave
   * them.
   */
  profileSampleTime?: ProfileSampleTime | undefined;
}

/*
 * When one profile's samples were taken: its rows' time, widened by
 * SAMPLE_TIME_SLACK_IN_MINUTES (getProfileSampleTime).
 */
export interface ProfileSampleTime {
  startTime: Date;
  endTime: Date;
}

export interface ProfileSampleTimeRequest {
  projectId: ObjectID;
  profileId: string;
  // The read's own scope: the profile's rows the read could match.
  serviceIds?: Array<ObjectID> | undefined;
  excludedServiceIds?: Array<ObjectID> | undefined;
}

export interface FlamegraphResult {
  flamegraph: ProfileFlamegraphNode;
  /**
   * True when the unique-stack LIMIT was hit, i.e. the smallest stacks in
   * the window were dropped and the tree undercounts the true totals.
   */
  truncated: boolean;
}

export interface FunctionListItem {
  functionName: string;
  fileName: string;
  /*
   * The line of the heaviest stack the function was seen in - where a link
   * to its source should land. 0 when the profiler recorded no line.
   */
  lineNumber: number;
  selfValue: number;
  totalValue: number;
  sampleCount: number;
  frameType: string;
  /*
   * For a function of the application's own code: the time a change to it
   * can win back - its own code, and the library, runtime and system code
   * it calls down to the next function of the application's own. Each
   * stack counts toward the own function nearest its leaf. 0 for code that
   * is not the application's own.
   */
  ownValue: number;
}

/*
 * How many of the application's own functions with the most own-code time
 * a function list always holds, whatever it is sorted by: a parser whose
 * time all goes to JSON.parse has no self time, and would otherwise fall
 * off a list ranked by self time.
 */
export const FUNCTION_LIST_OWN_CODE_LEADERS: number = 10;

export interface FunctionListRequest {
  projectId: ObjectID;
  /**
   * When present, restricts the list to the samples of a single ingested
   * profile so the per-profile detail view and the windowed view share
   * one code path.
   */
  profileId?: string;
  /**
   * Optional when profileId is given: a single profile's samples are
   * already bounded, and forcing a window here would silently drop any
   * profile captured before the window started.
   */
  startTime?: Date;
  endTime?: Date;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  profileType?: string;
  profileTypes?: Array<string>;
  /** See FlamegraphRequest.traceId. */
  traceId?: string;
  /** See FlamegraphRequest.spanIds. */
  spanIds?: Array<string>;
  limit?: number;
  sortBy?: "selfValue" | "totalValue" | "sampleCount" | "ownValue";
}

export interface FunctionListResult {
  functions: Array<FunctionListItem>;
  /**
   * Sum of `value` across ALL sample rows matching the filters (computed
   * pre-limit, same unit as the per-function values). Lets the UI render
   * accurate "% of total" figures even when the list is truncated.
   */
  windowTotal: number;
  /*
   * How many sample rows matched the filters (pre-limit): how much the
   * shares stand on.
   */
  windowSampleCount: number;
  /**
   * True when the unique-stack LIMIT was hit, i.e. the smallest stacks in
   * the window were dropped and per-function values undercount.
   */
  truncated: boolean;
}

/*
 * The services whose hot spots the Profiles overview's services card shows
 * (#12259): a window, and at most PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES
 * services.
 */
export interface ServiceHotSpotsRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  serviceIds: Array<ObjectID>;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  profileType?: string | undefined;
  profileTypes?: Array<string> | undefined;
}

/*
 * One service's answer: what getFunctionList answers for that service
 * alone, sorted by self time and limited to one function.
 */
export interface ServiceHotSpotsItem extends FunctionListResult {
  serviceId: string;
}

export interface ServiceActivityRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  /**
   * Single profile type to filter on. Kept for backwards compat. When
   * `profileTypes` is also supplied, `profileTypes` wins.
   */
  profileType?: string;
  /**
   * Multiple raw profile-type strings to OR together. The UI maps a
   * user-facing category (e.g. "CPU") to all the raw type strings real
   * agents actually emit (e.g. ["cpu", "samples"]).
   */
  profileTypes?: Array<string>;
  // The services the caller may read (TelemetryReadScope).
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
}

export interface ServiceActivityItem {
  primaryEntityId: string;
  /*
   * What kind of resource primaryEntityId names (Service, Host, ...): the
   * Profiler names it with that type's own lookup.
   */
  primaryEntityType: string;
  sampleCount: number;
  profileCount: number;
  totalValue: number;
}

export interface ProfileTypeActivityRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  /*
   * False for a monitor check's window, which leaves out its end
   * (TelemetryCheckWindow): a profile that started on it is the next
   * window's. True, or not given, holds both ends.
   */
  includesEnd?: boolean | undefined;
  // The services the caller may read and picked (TelemetryReadScope).
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
}

export interface DiffFlamegraphRequest {
  projectId: ObjectID;
  baselineStartTime: Date;
  baselineEndTime: Date;
  comparisonStartTime: Date;
  comparisonEndTime: Date;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  profileType?: string;
  profileTypes?: Array<string>;
}

export interface DiffFlamegraphNode {
  functionName: string;
  fileName: string;
  lineNumber: number;
  baselineValue: number;
  comparisonValue: number;
  delta: number;
  deltaPercent: number;
  selfBaselineValue: number;
  selfComparisonValue: number;
  selfDelta: number;
  children: DiffFlamegraphNode[];
  frameType: string;
}

export interface DiffFlamegraphResult {
  diffFlamegraph: DiffFlamegraphNode;
  /**
   * True when EITHER window's unique-stack LIMIT was hit. A truncated
   * side undercounts its totals, which would otherwise masquerade as a
   * regression/improvement in the delta — the UI must caveat the diff.
   */
  truncated: boolean;
}

export interface FunctionComparisonRequest {
  projectId: ObjectID;
  beforeStartTime: Date;
  beforeEndTime: Date;
  afterStartTime: Date;
  afterEndTime: Date;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  profileType?: string;
  profileTypes?: Array<string>;
  // How many changed functions to return (default 50, at most 200).
  limit?: number;
}

export interface FunctionComparisonWindow {
  windowTotal: number;
  windowSampleCount: number;
  truncated: boolean;
}

export interface FunctionComparisonResult {
  // The functions lined up across both windows, biggest change first.
  changes: Array<ProfileFunctionChange>;
  before: FunctionComparisonWindow;
  after: FunctionComparisonWindow;
  /*
   * Whether both windows hold enough samples for their shares to be
   * compared (ProfileComparison.isComparisonFooted).
   */
  isFooted: boolean;
}

export interface FunctionFocusRequest {
  projectId: ObjectID;
  functionName: string;
  /**
   * May be the empty string: bare frames (folded/collapsed uploads and
   * address-only frames) carry no file information, and the empty
   * fileName is part of the function's identity for matching.
   */
  fileName: string;
  profileId?: string;
  startTime?: Date;
  endTime?: Date;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  profileType?: string;
  profileTypes?: Array<string>;
  /** See FlamegraphRequest.traceId. */
  traceId?: string;
  /** See FlamegraphRequest.spanIds. */
  spanIds?: Array<string>;
}

export interface FunctionFocusResult {
  functionName: string;
  fileName: string;
  /*
   * The line of the heaviest stack through the function; 0 when the
   * profiler recorded none.
   */
  lineNumber: number;
  /**
   * Sum of `value` over every matching stack, counted once per stack
   * even when the function recurses. Equals callers.totalValue and
   * callees.totalValue (both trees are rooted at the focused function).
   */
  totalValue: number;
  /** Sum of `value` over stacks where the focused function is the leaf. */
  selfValue: number;
  sampleCount: number;
  /**
   * Sum of `value` over ALL rows matching the non-function filters, so
   * the UI can show "% of window" figures for the focused function.
   */
  windowTotal: number;
  // How many sample rows matched the non-function filters.
  windowSampleCount: number;
  /**
   * Root = the focused function; children = DIRECT callers, grandchildren
   * = callers-of-callers. Node weights are the value flowing through that
   * caller chain into the function.
   */
  callers: ProfileFlamegraphNode;
  /**
   * Root = the focused function; children = direct callees (frames toward
   * the leaf), and so on.
   */
  callees: ProfileFlamegraphNode;
  truncated: boolean;
}

export interface TracePresenceRequest {
  projectId: ObjectID;
  traceId: string;
  spanIds?: Array<string>;
  /** Optional trace start time to prune ClickHouse time partitions. */
  startTime?: Date | undefined;
  /** Optional trace end time to prune ClickHouse time partitions. */
  endTime?: Date | undefined;
  // The services the caller may read (TelemetryReadScope).
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
}

export interface TracePresenceResult {
  /**
   * Number of ProfileSample rows correlated with the trace (optionally
   * narrowed to `spanIds`). Zero means the trace has no profiling data
   * and the UI should not offer a Profile tab.
   */
  sampleCount: number;
}

export interface BreakdownRequest {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  /**
   * "service" groups by primaryEntityId; any other value is treated as a
   * Profile attribute key and groups by that attribute's value.
   */
  breakdownBy: string;
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  profileType?: string;
  profileTypes?: Array<string>;
  limit?: number;
}

export interface BreakdownItem {
  /**
   * The group value: a primaryEntityId string for breakdownBy="service"
   * (the UI resolves display names), otherwise the raw attribute value.
   */
  value: string;
  sampleCount: number;
  profileCount: number;
  /** 0-100 percentage of totalSampleCount. */
  share: number;
}

export interface BreakdownResult {
  items: Array<BreakdownItem>;
  /**
   * Sum of sampleCount across ALL groups (computed pre-limit), so shares
   * stay accurate even when only the top-N items are returned.
   */
  totalSampleCount: number;
}

/*
 * How much of a window's time ran through code whose frame matches some
 * text: the Profiles monitor's "Function share" check.
 */
export interface StackShareRequest {
  projectId: ObjectID;
  /*
   * The text a frame must contain (function name or file, any case). A
   * stack counts once however many of its frames match.
   */
  frameText: string;
  /*
   * The profiles to read, as the monitor counts them (its services,
   * entities, attributes, profile types and window): samples are kept
   * when they belong to a profile this query matches.
   */
  profileQuery: Query<Profile>;
  startTime: Date;
  endTime: Date;
}

export interface StackShareResult {
  // Sum of the matching stacks' values.
  matchedValue: number;
  // Sum of every sample value in the window.
  windowTotal: number;
  windowSampleCount: number;
  // 0-100: matchedValue as a share of windowTotal (0 for an empty window).
  sharePercent: number;
}

// --- Service ---

export class ProfileAggregationService {
  private static readonly TABLE_NAME: string = AnalyticsTableName.ProfileSample;
  /*
   * Each stack's frames, stored once a project (#12234): a sample written
   * without its frames is read with its stack's from here.
   */
  private static readonly STACK_TABLE_NAME: string =
    AnalyticsTableName.ProfileStack;
  private static readonly PROFILE_TABLE_NAME: string =
    AnalyticsTableName.Profile;
  private static readonly SPAN_TABLE_NAME: string = AnalyticsTableName.Span;
  private static readonly DEFAULT_FUNCTION_LIST_LIMIT: number = 50;
  private static readonly DEFAULT_BREAKDOWN_LIMIT: number = 10;
  private static readonly DEFAULT_COMPARISON_LIMIT: number = 50;
  private static readonly MAX_COMPARISON_LIMIT: number = 200;
  /*
   * How many functions of each window a comparison reads: enough that the
   * long tail beyond them holds no change worth naming.
   */
  private static readonly COMPARISON_FUNCTION_FETCH: number = 500;
  /*
   * A profile covers a short collection window (10 to 60 seconds for every
   * profiler OneUptime knows); a sample of a profile that started in a
   * window is read up to this much later, and a read of one profile reads
   * its samples from this much before its start to this much after its end
   * (getProfileSampleTime).
   */
  private static readonly SAMPLE_TIME_SLACK_IN_MINUTES: number = 10;
  public static readonly TRACE_TIME_SLACK_IN_MINUTES: number = 5;
  public static readonly DEFAULT_TRACE_LOOKBACK_DAYS: number = 7;
  /**
   * Cap on unique groups fetched by a breakdown query. Groups are ordered
   * by summed sampleCount, so hitting the cap drops the quietest groups
   * first — totals over the fetched groups stay representative even for
   * pathological high-cardinality attribute keys.
   */
  private static readonly MAX_BREAKDOWN_GROUP_FETCH: number = 10000;
  /**
   * Cap on unique (stacktrace, frameTypes) groups fetched per query.
   * Sample reads GROUP BY stack identity and ORDER BY summed value, so
   * hitting this cap drops the *smallest* stacks first — truncation is
   * deterministic and barely visible in a flamegraph, unlike a LIMIT over
   * raw unordered sample rows.
   */
  private static readonly MAX_STACK_FETCH: number = 10000;

  /*
   * When one profile's samples were taken (#12260): from the first start
   * to the last end of the profile's rows, SAMPLE_TIME_SLACK_IN_MINUTES
   * before and after. null when no row of it is found.
   *
   * ProfileSample is partitioned by the day of its time and sorted by
   * project and time; its profileId has only a bloom filter. A read by
   * profileId alone opened every day of the retention, and tested the
   * filter of each of the project's granules in all of them. A profile's
   * samples are taken while it runs - each at its own time, or at the
   * profile's start when it has none - so a read over the profile's own
   * time opens the day it ran, or two across a midnight.
   *
   * The rows are read from Profile, a row a profile, by the same bloom
   * filter: a small read beside the samples. The time covers every row of
   * the id, as the read by id alone did: a profile sent twice, an id an
   * agent gives several profiles, both ends of a row whose end is before
   * its start. Rows past their retention count too: they can only widen
   * the time, and their samples are left out by the samples' own
   * retention filter. The read keeps to the services the samples' read
   * does, so a profile the caller may not read is not found here either.
   */
  @CaptureSpan()
  public static async getProfileSampleTime(
    request: ProfileSampleTimeRequest,
  ): Promise<ProfileSampleTime | null> {
    const dbResult: Results = await ProfileDatabaseService.executeQuery(
      ProfileAggregationService.buildProfileSampleTimeQuery(request),
    );
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();
    const row: JSONObject | undefined = (response.data || [])[0];

    if (!row || Number(row["profileRows"] || 0) <= 0) {
      return null;
    }

    const firstMs: number = Number(row["firstMs"]);
    const lastMs: number = Number(row["lastMs"]);

    if (!Number.isFinite(firstMs) || !Number.isFinite(lastMs)) {
      return null;
    }

    const slack: number =
      ProfileAggregationService.SAMPLE_TIME_SLACK_IN_MINUTES;

    return {
      startTime: OneUptimeDate.addRemoveMinutes(new Date(firstMs), -slack),
      endTime: OneUptimeDate.addRemoveMinutes(new Date(lastMs), slack),
    };
  }

  /*
   * A read of one profile, with when its samples were taken
   * (getProfileSampleTime). A read of no one profile, one with both ends
   * of its window given, or one that already has the time goes as it
   * came; so does one whose profile is not found, read as it always was.
   */
  private static async withProfileSampleTime(
    request: FlamegraphRequest,
  ): Promise<FlamegraphRequest> {
    if (
      !request.profileId ||
      request.profileSampleTime ||
      (request.startTime && request.endTime)
    ) {
      return request;
    }

    const profileSampleTime: ProfileSampleTime | null =
      await ProfileAggregationService.getProfileSampleTime({
        projectId: request.projectId,
        profileId: request.profileId,
        serviceIds: request.serviceIds,
        excludedServiceIds: request.excludedServiceIds,
      });

    if (!profileSampleTime) {
      return request;
    }

    return { ...request, profileSampleTime };
  }

  /*
   * The time of one profile's rows (getProfileSampleTime), in
   * milliseconds: the earliest of their starts and ends, the latest of
   * them, and how many rows there are (none: not found).
   */
  private static buildProfileSampleTimeQuery(
    request: ProfileSampleTimeRequest,
  ): Statement {
    const statement: Statement = SQL`
      SELECT
        count() AS profileRows,
        toUnixTimestamp64Milli(min(least(startTime, endTime))) AS firstMs,
        toUnixTimestamp64Milli(max(greatest(startTime, endTime))) AS lastMs
      FROM ${ProfileAggregationService.PROFILE_TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND profileId = ${{
          type: TableColumnType.Text,
          value: request.profileId,
        }}`;

    TelemetryReadScopeUtil.appendServiceFilter(statement, request);

    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  /**
   * Build a flamegraph tree from ProfileSample records.
   *
   * Each sample has a `stacktrace` array where each element follows the
   * format "functionName@fileName:lineNumber".  The array is ordered
   * LEAF-FIRST (index 0 = leaf, last index = root) — the pprof
   * Sample.location_id and OTLP Stack.location_indices conventions both
   * store the innermost frame first, and ingestion preserves wire order.
   *
   * Samples are pre-aggregated in ClickHouse by stack identity, then
   * stacks sharing common prefixes are merged into a tree of
   * ProfileFlamegraphNode objects. Frames merge on function and file: a
   * function sampled at two lines of the same caller is one frame, as a
   * person reads a flame graph - its line is the one of the heaviest
   * stack through it (rows arrive heaviest first).
   */
  @CaptureSpan()
  public static async getFlamegraph(
    request: FlamegraphRequest,
  ): Promise<FlamegraphResult> {
    const statement: Statement =
      ProfileAggregationService.buildGroupedStackQuery(
        await ProfileAggregationService.withProfileSampleTime(request),
      );

    const dbResult: Results =
      await ProfileSampleDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];
    const truncated: boolean =
      rows.length >= ProfileAggregationService.MAX_STACK_FETCH;

    return {
      flamegraph: ProfileAggregationService.buildFlamegraphTree(rows),
      truncated,
    };
  }

  /*
   * The tree of grouped stack rows (stacktrace, frameTypes, totalValue),
   * heaviest row first. Pure: the flame graph read and its tests share it.
   */
  public static buildFlamegraphTree(
    rows: Array<JSONObject>,
  ): ProfileFlamegraphNode {
    const root: ProfileFlamegraphNode = {
      functionName: "(root)",
      fileName: "",
      lineNumber: 0,
      selfValue: 0,
      totalValue: 0,
      children: [],
      frameType: "",
    };

    /*
     * Per-node child index so frame lookup is O(1) instead of a linear
     * children.find() — wide fan-out (thousands of siblings under root)
     * made the scan quadratic. Kept outside the nodes so the serialized
     * tree shape is unchanged.
     */
    const childIndex: WeakMap<
      ProfileFlamegraphNode,
      Map<string, ProfileFlamegraphNode>
    > = new WeakMap();

    for (const row of rows) {
      const stacktrace: Array<string> =
        (row["stacktrace"] as Array<string>) || [];
      const frameTypes: Array<string> =
        (row["frameTypes"] as Array<string>) || [];
      const value: number = Number(row["totalValue"] || 0);

      if (stacktrace.length === 0) {
        continue;
      }

      /*
       * Walk down the tree, creating nodes as needed. Stored stacks are
       * leaf-first, so iterate from the END of the array (root) toward
       * index 0 (leaf) to build the tree root-to-leaf.
       */
      let currentNode: ProfileFlamegraphNode = root;
      currentNode.totalValue += value;

      for (let i: number = stacktrace.length - 1; i >= 0; i--) {
        const frame: ParsedProfileFrame = parseProfileFrame(stacktrace[i]!);
        const frameType: string = frameTypes[i] || "";
        const frameKey: string = getProfileFunctionKey(
          frame.functionName,
          frame.fileName,
        );

        let index: Map<string, ProfileFlamegraphNode> | undefined =
          childIndex.get(currentNode);

        if (!index) {
          index = new Map<string, ProfileFlamegraphNode>();
          childIndex.set(currentNode, index);
        }

        let childNode: ProfileFlamegraphNode | undefined = index.get(frameKey);

        if (!childNode) {
          childNode = {
            functionName: frame.functionName,
            fileName: frame.fileName,
            lineNumber: frame.lineNumber,
            selfValue: 0,
            totalValue: 0,
            children: [],
            frameType: frameType,
          };
          currentNode.children.push(childNode);
          index.set(frameKey, childNode);
        }

        childNode.totalValue += value;

        // Index 0 is the leaf frame in leaf-first storage — it gets selfValue
        if (i === 0) {
          childNode.selfValue += value;
        }

        currentNode = childNode;
      }
    }

    return root;
  }

  /**
   * Return the top functions aggregated across samples, sorted by the
   * requested metric (selfValue, totalValue, or sampleCount), along with
   * the pre-limit window total so callers can show "% of total" figures.
   */
  @CaptureSpan()
  public static async getFunctionList(
    request: FunctionListRequest,
  ): Promise<FunctionListResult> {
    const filters: FlamegraphRequest =
      await ProfileAggregationService.withProfileSampleTime({
        projectId: request.projectId,
        ...(request.startTime !== undefined && {
          startTime: request.startTime,
        }),
        ...(request.endTime !== undefined && { endTime: request.endTime }),
        ...(request.profileId !== undefined && {
          profileId: request.profileId,
        }),
        ...(request.serviceIds !== undefined && {
          serviceIds: request.serviceIds,
        }),
        ...(request.excludedServiceIds !== undefined && {
          excludedServiceIds: request.excludedServiceIds,
        }),
        ...(request.profileType !== undefined && {
          profileType: request.profileType,
        }),
        ...(request.profileTypes !== undefined && {
          profileTypes: request.profileTypes,
        }),
        ...(request.traceId !== undefined && { traceId: request.traceId }),
        ...(request.spanIds !== undefined && { spanIds: request.spanIds }),
      });

    const shown: number = getProfileFunctionsShown(
      request.limit ?? ProfileAggregationService.DEFAULT_FUNCTION_LIST_LIMIT,
    );

    /*
     * The window's heaviest stacks, counted into functions in ClickHouse
     * (#12518): only the functions the list shows cross the wire. Both
     * statements read the same samples: the profile is looked up once.
     */
    const statement: Statement =
      ProfileAggregationService.buildFunctionListQuery(
        filters,
        ProfileAggregationService.toFunctionSort(request.sortBy),
        shown,
      );

    const windowTotalStatement: Statement =
      ProfileAggregationService.buildWindowTotalQuery(filters);

    /*
     * The window total must be computed over ALL matching rows (pre-limit),
     * so it cannot be derived from the capped grouped result. It is a
     * single cheap aggregate, so run both queries concurrently.
     */
    const [dbResult, windowTotalDbResult]: [Results, Results] =
      await Promise.all([
        ProfileSampleDatabaseService.executeQuery(statement),
        ProfileSampleDatabaseService.executeQuery(windowTotalStatement),
      ]);

    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();
    const windowTotalResponse: DbJSONResponse = await windowTotalDbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    const windowTotalRows: Array<JSONObject> = windowTotalResponse.data || [];
    const windowTotal: number = Number(
      windowTotalRows[0]?.["windowTotal"] || 0,
    );
    const windowSampleCount: number = Number(
      windowTotalRows[0]?.["windowSampleCount"] || 0,
    );

    return {
      functions: ProfileAggregationService.toShownFunctions(rows, shown),
      windowTotal,
      windowSampleCount,
      truncated: ProfileAggregationService.isTruncated(rows),
    };
  }

  /*
   * The function list's sort, as it reads the request's: anything but
   * total value, samples or own-code time sorts by self time.
   */
  private static toFunctionSort(
    sortBy: string | undefined,
  ): ProfileFunctionSort {
    if (
      sortBy === "totalValue" ||
      sortBy === "sampleCount" ||
      sortBy === "ownValue"
    ) {
      return sortBy;
    }

    return "selfValue";
  }

  /*
   * The settings of a read that counts the heaviest stacks into functions
   * (ProfileFunctionsStatement): runtime capped below the client's 58s
   * request_timeout (INTERACTIVE_READ_TIME_LIMIT), and the scan bounded as
   * boundScanMemory bounds it, in blocks of PROFILE_FUNCTIONS_MAX_BLOCK_SIZE
   * rows rather than its 8,192. They are written out, not laid over
   * boundScanMemory's: of a setting given twice, ClickHouse keeps the first.
   * Its answer is a few hundred functions, so its formatting needs nothing
   * of its own.
   */
  private static getFunctionsQuerySettings(): string {
    return getQuerySettings({
      ...INTERACTIVE_READ_TIME_LIMIT,
      tier: "interactive",
      additionalSettings: {
        max_block_size: PROFILE_FUNCTIONS_MAX_BLOCK_SIZE,
        preferred_block_size_bytes:
          AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_IN_BYTES,
        max_threads: AGGREGATION_SCAN_MAX_THREADS,
      },
    });
  }

  /*
   * A function list's statement: the window's heaviest stacks
   * (buildHeaviestStacksSelect) counted into functions
   * (ProfileFunctionsStatement), the first `shown` by the sort and the
   * own-code leaders.
   */
  private static buildFunctionListQuery(
    request: FlamegraphRequest,
    sortBy: ProfileFunctionSort,
    shown: number,
  ): Statement {
    const statement: Statement = buildProfileFunctionsStatement({
      stacks: ProfileAggregationService.buildHeaviestStacksSelect({
        request,
        // Every stack of the window.
        framesFilter: null,
        withHash: true,
      }),
      byService: false,
      sortBy,
      shown,
      leaders: FUNCTION_LIST_OWN_CODE_LEADERS,
    });

    statement.append(ProfileAggregationService.getFunctionsQuerySettings());

    return statement;
  }

  /*
   * The services' hot spots statement: each service's heaviest stacks
   * (buildServiceStacksSelect) counted into its own functions, its first by
   * self time and its own-code leaders, as its function list sorted by self
   * time and limited to one function would answer.
   */
  private static buildServiceHotSpotsQuery(
    request: FlamegraphRequest,
  ): Statement {
    const statement: Statement = buildProfileFunctionsStatement({
      stacks: ProfileAggregationService.buildServiceStacksSelect(request),
      byService: true,
      sortBy: "selfValue",
      shown: 1,
      leaders: FUNCTION_LIST_OWN_CODE_LEADERS,
    });

    statement.append(ProfileAggregationService.getFunctionsQuerySettings());

    return statement;
  }

  /*
   * The functions a list shows, from the rows of ProfileFunctionsStatement:
   * the first `shown` by the list's sort, then the own-code leaders the
   * sort left out, by own-code time (withOwnCodeLeaders).
   */
  private static toShownFunctions(
    rows: Array<JSONObject>,
    shown: number,
  ): Array<FunctionListItem> {
    const ranked: Array<{
      item: FunctionListItem;
      sortRank: number;
      ownRank: number;
    }> = rows.map(
      (
        row: JSONObject,
      ): { item: FunctionListItem; sortRank: number; ownRank: number } => {
        return {
          item: {
            functionName: String(row["functionName"] ?? ""),
            fileName: String(row["fileName"] ?? ""),
            lineNumber: Number(row["lineNumber"] || 0),
            selfValue: Number(row["selfValue"] || 0),
            totalValue: Number(row["totalValue"] || 0),
            sampleCount: Number(row["sampleCount"] || 0),
            frameType: String(row["frameType"] ?? ""),
            ownValue: Number(row["ownValue"] || 0),
          },
          sortRank: Number(row["sortRank"]),
          ownRank: Number(row["ownRank"]),
        };
      },
    );

    const bySortRank: (
      a: { sortRank: number },
      b: { sortRank: number },
    ) => number = (a: { sortRank: number }, b: { sortRank: number }) => {
      return a.sortRank - b.sortRank;
    };

    const first: Array<FunctionListItem> = ranked
      .filter((entry: { sortRank: number }): boolean => {
        return entry.sortRank <= shown;
      })
      .sort(bySortRank)
      .map((entry: { item: FunctionListItem }): FunctionListItem => {
        return entry.item;
      });

    const leaders: Array<FunctionListItem> = ranked
      .filter(
        (entry: {
          item: FunctionListItem;
          sortRank: number;
          ownRank: number;
        }): boolean => {
          return (
            entry.sortRank > shown &&
            entry.item.ownValue > 0 &&
            entry.ownRank <= FUNCTION_LIST_OWN_CODE_LEADERS
          );
        },
      )
      .sort((a: { ownRank: number }, b: { ownRank: number }): number => {
        return a.ownRank - b.ownRank;
      })
      .map((entry: { item: FunctionListItem }): FunctionListItem => {
        return entry.item;
      });

    return [...first, ...leaders];
  }

  /*
   * Whether the unique-stack LIMIT was hit: every row of
   * ProfileFunctionsStatement carries how many stacks its service kept.
   */
  private static isTruncated(rows: Array<JSONObject>): boolean {
    return (
      Number(rows[0]?.["keptStacks"] || 0) >=
      ProfileAggregationService.MAX_STACK_FETCH
    );
  }

  /*
   * Each service's answer to getFunctionList for that service alone,
   * sorted by self time and limited to one function: its busiest function
   * and its own functions with the most own-code time. The Profiles
   * overview reads each service's hot spot from it (#12259).
   *
   * The overview used to send one function list read per service, each two
   * statements over the same window. The samples are sorted by time before
   * service, so the services share granules, and each read decompressed
   * nearly all of the window's stacks again. Now every service is read at
   * once, in two statements whatever the number of services:
   *   - each service's heaviest MAX_STACK_FETCH stacks
   *     (buildServiceStacksSelect), the stacks its own read kept, counted
   *     into that service's functions in ClickHouse
   *     (ProfileFunctionsStatement, #12518): only the functions each
   *     service's answer holds cross the wire;
   *   - each service's window total (buildServiceWindowTotalsQuery).
   */
  @CaptureSpan()
  public static async getServiceHotSpots(
    request: ServiceHotSpotsRequest,
  ): Promise<Array<ServiceHotSpotsItem>> {
    /*
     * Each service once, in the order asked for. The filter itself is
     * written by appendSampleFilters, as every read's is.
     */
    const serviceIds: Array<string> = [];

    for (const serviceId of request.serviceIds) {
      if (!serviceIds.includes(serviceId.toString())) {
        serviceIds.push(serviceId.toString());
      }
    }

    if (serviceIds.length === 0) {
      return [];
    }

    if (serviceIds.length > PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES) {
      throw new BadDataException(
        `Ask for at most ${PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES} services' hot spots at once.`,
      );
    }

    const filters: FlamegraphRequest = {
      projectId: request.projectId,
      startTime: request.startTime,
      endTime: request.endTime,
      serviceIds: serviceIds.map((serviceId: string): ObjectID => {
        return new ObjectID(serviceId);
      }),
      ...(request.excludedServiceIds !== undefined && {
        excludedServiceIds: request.excludedServiceIds,
      }),
      ...(request.profileType !== undefined && {
        profileType: request.profileType,
      }),
      ...(request.profileTypes !== undefined && {
        profileTypes: request.profileTypes,
      }),
    };

    const [functionsResult, totalsResult]: [Results, Results] =
      await Promise.all([
        ProfileSampleDatabaseService.executeQuery(
          ProfileAggregationService.buildServiceHotSpotsQuery(filters),
        ),
        ProfileSampleDatabaseService.executeQuery(
          ProfileAggregationService.buildServiceWindowTotalsQuery(filters),
        ),
      ]);

    const functionsResponse: DbJSONResponse = await functionsResult.json<{
      data?: Array<JSONObject>;
    }>();
    const functionRows: Array<JSONObject> = functionsResponse.data || [];
    // Each service's rows: the read keeps to the services asked for.
    const rowsByService: Map<string, Array<JSONObject>> = new Map(
      serviceIds.map((serviceId: string): [string, Array<JSONObject>] => {
        return [serviceId, []];
      }),
    );

    for (const row of functionRows) {
      rowsByService.get(String(row["serviceId"] || ""))?.push(row);
    }

    const totalsResponse: DbJSONResponse = await totalsResult.json<{
      data?: Array<JSONObject>;
    }>();
    const totalsByService: Map<string, JSONObject> = new Map(
      (totalsResponse.data || []).map(
        (row: JSONObject): [string, JSONObject] => {
          return [String(row["serviceId"] || ""), row];
        },
      ),
    );

    return serviceIds.map((serviceId: string): ServiceHotSpotsItem => {
      const rows: Array<JSONObject> = rowsByService.get(serviceId)!;
      const totals: JSONObject | undefined = totalsByService.get(serviceId);

      return {
        serviceId: serviceId,
        functions: ProfileAggregationService.toShownFunctions(rows, 1),
        windowTotal: Number(totals?.["windowTotal"] || 0),
        windowSampleCount: Number(totals?.["windowSampleCount"] || 0),
        truncated: ProfileAggregationService.isTruncated(rows),
      };
    });
  }

  /*
   * The first `limit` functions of a sorted list, and after them the
   * application's own functions with the most own-code time that the limit
   * left out (FUNCTION_LIST_OWN_CODE_LEADERS), heaviest first. Pure.
   */
  public static withOwnCodeLeaders(
    sorted: Array<FunctionListItem>,
    limit: number,
  ): Array<FunctionListItem> {
    const shown: Array<FunctionListItem> = sorted.slice(0, Math.max(0, limit));
    const shownSet: Set<FunctionListItem> = new Set(shown);

    const leaders: Array<FunctionListItem> = sorted
      .filter((item: FunctionListItem): boolean => {
        return item.ownValue > 0;
      })
      .sort((a: FunctionListItem, b: FunctionListItem): number => {
        return b.ownValue - a.ownValue;
      })
      .slice(0, FUNCTION_LIST_OWN_CODE_LEADERS);

    for (const leader of leaders) {
      if (!shownSet.has(leader)) {
        shown.push(leader);
        shownSet.add(leader);
      }
    }

    return shown;
  }

  /*
   * Per-function figures from grouped stack rows, heaviest row first, in
   * the order the functions were met. A function is its name and its file:
   * sampled at two lines it is one function, and its line is the one of the
   * heaviest stack it was seen in. Pure. The function list reads count
   * their stacks in ClickHouse (ProfileFunctionsStatement, #12518); this is
   * what that statement is proven against, figure for figure
   * (App/Tests/Telemetry/ProfileFunctionsClickhouse.test.ts).
   */
  public static buildFunctionList(
    rows: Array<JSONObject>,
  ): Array<FunctionListItem> {
    const functionMap: Map<string, FunctionListItem> = new Map();

    for (const row of rows) {
      const stacktrace: Array<string> =
        (row["stacktrace"] as Array<string>) || [];
      const frameTypes: Array<string> =
        (row["frameTypes"] as Array<string>) || [];
      const value: number = Number(row["totalValue"] || 0);
      /*
       * Each grouped row stands in for `sampleCount` raw samples sharing
       * one stack, so per-function sample counts add the group size, not 1.
       */
      const groupSampleCount: number = Number(row["sampleCount"] || 0);

      if (stacktrace.length === 0) {
        continue;
      }

      const seenInThisSample: Set<string> = new Set();
      // The stack's own-code time goes to the own function nearest its leaf.
      let isOwnCodeCounted: boolean = false;

      for (let i: number = 0; i < stacktrace.length; i++) {
        const frame: ParsedProfileFrame = parseProfileFrame(stacktrace[i]!);
        const frameType: string = frameTypes[i] || "";
        const key: string = getProfileFunctionKey(
          frame.functionName,
          frame.fileName,
        );
        // Stacks are stored leaf-first, so index 0 is the leaf frame.
        const isLeaf: boolean = i === 0;

        let entry: FunctionListItem | undefined = functionMap.get(key);

        if (!entry) {
          entry = {
            functionName: frame.functionName,
            fileName: frame.fileName,
            lineNumber: frame.lineNumber,
            selfValue: 0,
            totalValue: 0,
            sampleCount: 0,
            frameType: frameType,
            ownValue: 0,
          };
          functionMap.set(key, entry);
        }

        if (
          !isOwnCodeCounted &&
          isOwnProfileFrame(frame.fileName, frame.functionName, frameType)
        ) {
          entry.ownValue += value;
          isOwnCodeCounted = true;
        }

        // totalValue: count the value once per unique function per stack
        if (!seenInThisSample.has(key)) {
          entry.totalValue += value;
          entry.sampleCount += groupSampleCount;
          seenInThisSample.add(key);
        }

        // selfValue: only the leaf frame
        if (isLeaf) {
          entry.selfValue += value;
        }
      }
    }

    return Array.from(functionMap.values());
  }

  /*
   * The same scope read in two windows, its functions lined up by name and
   * file and ranked by how much their share of the time changed
   * (Common/Utils/Profiles/ProfileComparison). Both reads run at once.
   */
  @CaptureSpan()
  public static async getFunctionComparison(
    request: FunctionComparisonRequest,
  ): Promise<FunctionComparisonResult> {
    const shared: Pick<
      FunctionListRequest,
      | "projectId"
      | "serviceIds"
      | "excludedServiceIds"
      | "profileType"
      | "profileTypes"
    > = {
      projectId: request.projectId,
      ...(request.serviceIds !== undefined && {
        serviceIds: request.serviceIds,
      }),
      ...(request.excludedServiceIds !== undefined && {
        excludedServiceIds: request.excludedServiceIds,
      }),
      ...(request.profileType !== undefined && {
        profileType: request.profileType,
      }),
      ...(request.profileTypes !== undefined && {
        profileTypes: request.profileTypes,
      }),
    };

    const [before, after]: [FunctionListResult, FunctionListResult] =
      await Promise.all([
        ProfileAggregationService.getFunctionList({
          ...shared,
          startTime: request.beforeStartTime,
          endTime: request.beforeEndTime,
          limit: ProfileAggregationService.COMPARISON_FUNCTION_FETCH,
          sortBy: "selfValue",
        }),
        ProfileAggregationService.getFunctionList({
          ...shared,
          startTime: request.afterStartTime,
          endTime: request.afterEndTime,
          limit: ProfileAggregationService.COMPARISON_FUNCTION_FETCH,
          sortBy: "selfValue",
        }),
      ]);

    const beforeWindow: {
      functions: Array<FunctionListItem>;
      windowTotal: number;
      windowSampleCount: number;
    } = {
      functions: before.functions,
      windowTotal: before.windowTotal,
      windowSampleCount: before.windowSampleCount,
    };
    const afterWindow: {
      functions: Array<FunctionListItem>;
      windowTotal: number;
      windowSampleCount: number;
    } = {
      functions: after.functions,
      windowTotal: after.windowTotal,
      windowSampleCount: after.windowSampleCount,
    };

    const limit: number = Math.min(
      ProfileAggregationService.MAX_COMPARISON_LIMIT,
      Math.max(
        1,
        Math.floor(
          request.limit ?? ProfileAggregationService.DEFAULT_COMPARISON_LIMIT,
        ),
      ),
    );

    return {
      changes: limitProfileComparison(
        compareProfileWindows(beforeWindow, afterWindow),
        limit,
      ),
      before: {
        windowTotal: before.windowTotal,
        windowSampleCount: before.windowSampleCount,
        truncated: before.truncated,
      },
      after: {
        windowTotal: after.windowTotal,
        windowSampleCount: after.windowSampleCount,
        truncated: after.truncated,
      },
      isFooted: isComparisonFooted(beforeWindow, afterWindow),
    };
  }

  /**
   * "Sandwich" aggregation for one function: every matching stack is
   * split at the focused function, the frames toward the root become the
   * callers tree and the frames toward the leaf become the callees tree.
   * Both trees are rooted at the focused function itself so the UI can
   * render them stacked around a single center row.
   *
   * Frames match on functionName + fileName only — line numbers shift on
   * every deploy (and with inlining), so including them would split one
   * logical function into many.
   */
  @CaptureSpan()
  public static async getFunctionFocus(
    request: FunctionFocusRequest,
  ): Promise<FunctionFocusResult> {
    const filters: FlamegraphRequest =
      await ProfileAggregationService.withProfileSampleTime({
        projectId: request.projectId,
        ...(request.profileId !== undefined && {
          profileId: request.profileId,
        }),
        ...(request.startTime !== undefined && {
          startTime: request.startTime,
        }),
        ...(request.endTime !== undefined && { endTime: request.endTime }),
        ...(request.serviceIds !== undefined && {
          serviceIds: request.serviceIds,
        }),
        ...(request.excludedServiceIds !== undefined && {
          excludedServiceIds: request.excludedServiceIds,
        }),
        ...(request.profileType !== undefined && {
          profileType: request.profileType,
        }),
        ...(request.profileTypes !== undefined && {
          profileTypes: request.profileTypes,
        }),
        ...(request.traceId !== undefined && { traceId: request.traceId }),
        ...(request.spanIds !== undefined && { spanIds: request.spanIds }),
      });

    // Both statements read the same samples: the profile is looked up once.
    const statement: Statement =
      ProfileAggregationService.buildFunctionStackQuery(
        filters,
        request.functionName,
        request.fileName,
      );
    const windowTotalStatement: Statement =
      ProfileAggregationService.buildWindowTotalQuery(filters);

    /*
     * windowTotal deliberately ignores the function prefilter — it is the
     * denominator for "% of window" figures, so it must cover every row
     * matching the non-function filters. Both reads are independent, so
     * run them concurrently.
     */
    const [dbResult, windowTotalDbResult]: [Results, Results] =
      await Promise.all([
        ProfileSampleDatabaseService.executeQuery(statement),
        ProfileSampleDatabaseService.executeQuery(windowTotalStatement),
      ]);

    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();
    const windowTotalResponse: DbJSONResponse = await windowTotalDbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];
    const truncated: boolean =
      rows.length >= ProfileAggregationService.MAX_STACK_FETCH;

    const windowTotalRows: Array<JSONObject> = windowTotalResponse.data || [];
    const windowTotal: number = Number(
      windowTotalRows[0]?.["windowTotal"] || 0,
    );
    const windowSampleCount: number = Number(
      windowTotalRows[0]?.["windowSampleCount"] || 0,
    );

    /*
     * Both trees are rooted at the focused function. lineNumber is 0
     * because the view aggregates across line numbers by design.
     */
    const callers: ProfileFlamegraphNode = {
      functionName: request.functionName,
      fileName: request.fileName,
      lineNumber: 0,
      selfValue: 0,
      totalValue: 0,
      children: [],
      frameType: "",
    };
    const callees: ProfileFlamegraphNode = {
      functionName: request.functionName,
      fileName: request.fileName,
      lineNumber: 0,
      selfValue: 0,
      totalValue: 0,
      children: [],
      frameType: "",
    };

    /*
     * Per-node child index for O(1) frame lookup, mirroring getFlamegraph.
     * One map serves both trees since it is keyed by parent node identity.
     */
    const childIndex: WeakMap<
      ProfileFlamegraphNode,
      Map<string, ProfileFlamegraphNode>
    > = new WeakMap();

    let totalValue: number = 0;
    let selfValue: number = 0;
    let sampleCount: number = 0;
    // The line of the heaviest stack through the function (rows arrive heaviest first).
    let lineNumber: number = 0;

    for (const row of rows) {
      const stacktrace: Array<string> =
        (row["stacktrace"] as Array<string>) || [];
      const frameTypes: Array<string> =
        (row["frameTypes"] as Array<string>) || [];
      const value: number = Number(row["totalValue"] || 0);
      const groupSampleCount: number = Number(row["sampleCount"] || 0);

      if (stacktrace.length === 0) {
        continue;
      }

      /*
       * Stacks are leaf-first, so scanning from the END finds the
       * occurrence CLOSEST TO THE ROOT first. For recursive functions
       * this attributes the whole recursive subtree (including nested
       * occurrences) to one split point, so each stack's value is
       * counted exactly once.
       */
      let occurrenceIndex: number = -1;
      let occurrenceLine: number = 0;

      for (let i: number = stacktrace.length - 1; i >= 0; i--) {
        const frame: ParsedProfileFrame = parseProfileFrame(stacktrace[i]!);
        if (
          frame.functionName === request.functionName &&
          frame.fileName === request.fileName
        ) {
          occurrenceIndex = i;
          occurrenceLine = frame.lineNumber;
          break;
        }
      }

      /*
       * The ClickHouse prefilter is a prefix match and can overmatch
       * when a fileName containing colons shares a prefix with another
       * (parseFrame splits on the LAST colon) — drop those rows here.
       */
      if (occurrenceIndex === -1) {
        continue;
      }

      if (!lineNumber && occurrenceLine > 0) {
        lineNumber = occurrenceLine;
      }

      totalValue += value;
      sampleCount += groupSampleCount;

      /*
       * Self time counts whenever the function is the EXECUTING (leaf)
       * frame — checked against index 0 directly rather than the split
       * point, because a recursive stack splits at the root-most
       * occurrence while the leaf may still be the same function
       * (standard sandwich-view semantics: self = "was on CPU").
       */
      const leafFrame: ParsedProfileFrame = parseProfileFrame(stacktrace[0]!);
      if (
        leafFrame.functionName === request.functionName &&
        leafFrame.fileName === request.fileName
      ) {
        selfValue += value;
      }

      const occurrenceFrameType: string = frameTypes[occurrenceIndex] || "";

      if (!callers.frameType) {
        callers.frameType = occurrenceFrameType;
      }
      if (!callees.frameType) {
        callees.frameType = occurrenceFrameType;
      }

      callers.totalValue += value;
      callees.totalValue += value;

      /*
       * Caller chain: frames ABOVE the occurrence (toward the root),
       * direct caller first so depth in the tree equals caller distance.
       */
      const callerIndices: Array<number> = [];
      for (let i: number = occurrenceIndex + 1; i < stacktrace.length; i++) {
        callerIndices.push(i);
      }

      /*
       * Callee chain: frames BELOW the occurrence (toward the leaf),
       * direct callee first.
       */
      const calleeIndices: Array<number> = [];
      for (let i: number = occurrenceIndex - 1; i >= 0; i--) {
        calleeIndices.push(i);
      }

      ProfileAggregationService.appendFocusChain({
        root: callers,
        stacktrace,
        frameTypes,
        frameIndices: callerIndices,
        value,
        childIndex,
      });

      ProfileAggregationService.appendFocusChain({
        root: callees,
        stacktrace,
        frameTypes,
        frameIndices: calleeIndices,
        value,
        childIndex,
      });
    }

    return {
      functionName: request.functionName,
      fileName: request.fileName,
      lineNumber,
      totalValue,
      selfValue,
      sampleCount,
      windowTotal,
      windowSampleCount,
      callers,
      callees,
      truncated,
    };
  }

  /**
   * Walk one split half of a stack into a focus tree, merging frames on
   * functionName + fileName (line numbers aggregated away — same
   * deploy-stability rationale as the focused-function match itself).
   * The terminal node of the chain absorbs selfValue: in the callers
   * tree that is the stack root ("the chain starts here"), in the
   * callees tree the leaf ("the time bottoms out here"). An empty chain
   * terminates at the focused root itself.
   */
  private static appendFocusChain(data: {
    root: ProfileFlamegraphNode;
    stacktrace: Array<string>;
    frameTypes: Array<string>;
    frameIndices: Array<number>;
    value: number;
    childIndex: WeakMap<
      ProfileFlamegraphNode,
      Map<string, ProfileFlamegraphNode>
    >;
  }): void {
    let currentNode: ProfileFlamegraphNode = data.root;

    for (const frameIndex of data.frameIndices) {
      const frame: ParsedProfileFrame = parseProfileFrame(
        data.stacktrace[frameIndex]!,
      );
      const frameType: string = data.frameTypes[frameIndex] || "";
      const frameKey: string = getProfileFunctionKey(
        frame.functionName,
        frame.fileName,
      );

      let index: Map<string, ProfileFlamegraphNode> | undefined =
        data.childIndex.get(currentNode);

      if (!index) {
        index = new Map<string, ProfileFlamegraphNode>();
        data.childIndex.set(currentNode, index);
      }

      let childNode: ProfileFlamegraphNode | undefined = index.get(frameKey);

      if (!childNode) {
        childNode = {
          functionName: frame.functionName,
          fileName: frame.fileName,
          lineNumber: 0,
          selfValue: 0,
          totalValue: 0,
          children: [],
          frameType: frameType,
        };
        currentNode.children.push(childNode);
        index.set(frameKey, childNode);
      }

      childNode.totalValue += data.value;
      currentNode = childNode;
    }

    currentNode.selfValue += data.value;
  }

  /**
   * Build a diff flamegraph comparing two time ranges.
   * Returns a tree where each node has baseline/comparison values and
   * deltas, plus a truncation flag covering both source windows.
   */
  @CaptureSpan()
  public static async getDiffFlamegraph(
    request: DiffFlamegraphRequest,
  ): Promise<DiffFlamegraphResult> {
    /*
     * The two windows are independent reads, so fetch them concurrently —
     * sequential awaits doubled the latency of every diff request.
     */
    const [baselineResult, comparisonResult]: [
      FlamegraphResult,
      FlamegraphResult,
    ] = await Promise.all([
      ProfileAggregationService.getFlamegraph({
        projectId: request.projectId,
        startTime: request.baselineStartTime,
        endTime: request.baselineEndTime,
        ...(request.serviceIds !== undefined && {
          serviceIds: request.serviceIds,
        }),
        ...(request.excludedServiceIds !== undefined && {
          excludedServiceIds: request.excludedServiceIds,
        }),
        ...(request.profileType !== undefined && {
          profileType: request.profileType,
        }),
        ...(request.profileTypes !== undefined && {
          profileTypes: request.profileTypes,
        }),
      }),
      ProfileAggregationService.getFlamegraph({
        projectId: request.projectId,
        startTime: request.comparisonStartTime,
        endTime: request.comparisonEndTime,
        ...(request.serviceIds !== undefined && {
          serviceIds: request.serviceIds,
        }),
        ...(request.excludedServiceIds !== undefined && {
          excludedServiceIds: request.excludedServiceIds,
        }),
        ...(request.profileType !== undefined && {
          profileType: request.profileType,
        }),
        ...(request.profileTypes !== undefined && {
          profileTypes: request.profileTypes,
        }),
      }),
    ]);

    return {
      diffFlamegraph: ProfileAggregationService.mergeDiffTrees(
        baselineResult.flamegraph,
        comparisonResult.flamegraph,
      ),
      truncated: baselineResult.truncated || comparisonResult.truncated,
    };
  }

  private static mergeDiffTrees(
    baseline: ProfileFlamegraphNode | null,
    comparison: ProfileFlamegraphNode | null,
  ): DiffFlamegraphNode {
    const baselineValue: number = baseline?.totalValue || 0;
    const comparisonValue: number = comparison?.totalValue || 0;
    const delta: number = comparisonValue - baselineValue;
    const deltaPercent: number =
      baselineValue > 0
        ? (delta / baselineValue) * 100
        : comparisonValue > 0
          ? 100
          : 0;

    const node: DiffFlamegraphNode = {
      functionName:
        baseline?.functionName || comparison?.functionName || "(root)",
      fileName: baseline?.fileName || comparison?.fileName || "",
      lineNumber: comparison?.lineNumber || baseline?.lineNumber || 0,
      baselineValue,
      comparisonValue,
      delta,
      deltaPercent,
      selfBaselineValue: baseline?.selfValue || 0,
      selfComparisonValue: comparison?.selfValue || 0,
      selfDelta: (comparison?.selfValue || 0) - (baseline?.selfValue || 0),
      children: [],
      frameType: baseline?.frameType || comparison?.frameType || "",
    };

    /*
     * Merge children by function and file. Line numbers move with the very
     * change a comparison looks at (a deploy), so matching on them would
     * split one function into a "removed" and an "added" frame.
     */
    const baselineChildren: Map<string, ProfileFlamegraphNode> = new Map();
    const comparisonChildren: Map<string, ProfileFlamegraphNode> = new Map();

    if (baseline) {
      for (const child of baseline.children) {
        baselineChildren.set(
          getProfileFunctionKey(child.functionName, child.fileName),
          child,
        );
      }
    }

    if (comparison) {
      for (const child of comparison.children) {
        comparisonChildren.set(
          getProfileFunctionKey(child.functionName, child.fileName),
          child,
        );
      }
    }

    // All unique child keys
    const allKeys: Set<string> = new Set([
      ...baselineChildren.keys(),
      ...comparisonChildren.keys(),
    ]);

    for (const key of allKeys) {
      const baselineChild: ProfileFlamegraphNode | null =
        baselineChildren.get(key) || null;
      const comparisonChild: ProfileFlamegraphNode | null =
        comparisonChildren.get(key) || null;

      node.children.push(
        ProfileAggregationService.mergeDiffTrees(
          baselineChild,
          comparisonChild,
        ),
      );
    }

    // Sort children by comparison value descending
    node.children.sort((a: DiffFlamegraphNode, b: DiffFlamegraphNode) => {
      return b.comparisonValue - a.comparisonValue;
    });

    return node;
  }

  /**
   * Aggregate sample / profile counts per primaryEntityId for a time window.
   * Drives the "loudest services first" sort on the Profiles dashboard
   * so a developer opening the page lands on the workloads that are
   * actually doing work rather than scrolling past kernel-thread noise.
   *
   * Reads the small Profile table (one row per ingested profile, with a
   * denormalized sampleCount) instead of scanning every row of the huge
   * ProfileSample table for what is just a per-service ranking.
   */
  @CaptureSpan()
  public static async getServiceActivity(
    request: ServiceActivityRequest,
  ): Promise<Array<ServiceActivityItem>> {
    const statement: Statement =
      ProfileAggregationService.buildServiceActivityQuery(request);

    const dbResult: Results =
      await ProfileDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];
    const byEntity: Map<string, ServiceActivityItem> = new Map();
    for (const row of rows) {
      const primaryEntityId: string = String(row["entityId"] || "");
      if (!primaryEntityId) {
        continue;
      }

      const primaryEntityType: string = String(row["entityType"] || "");
      const existing: ServiceActivityItem | undefined =
        byEntity.get(primaryEntityId);

      /*
       * One resource reads as one row even if its profiles were stamped
       * with two discriminators over time (a re-typed resource): the counts
       * add up, and the type of the busier rows wins.
       */
      if (existing) {
        existing.sampleCount += Number(row["totalSampleCount"] || 0);
        existing.profileCount += Number(row["profileCount"] || 0);
        if (!existing.primaryEntityType && primaryEntityType) {
          existing.primaryEntityType = primaryEntityType;
        }
        continue;
      }

      byEntity.set(primaryEntityId, {
        primaryEntityId,
        primaryEntityType,
        sampleCount: Number(row["totalSampleCount"] || 0),
        profileCount: Number(row["profileCount"] || 0),
        /*
         * Profile rows do not carry a summed sample value, and no client
         * reads this field — it is kept at 0 purely so the response shape
         * stays stable for existing consumers.
         */
        totalValue: 0,
      });
    }

    return Array.from(byEntity.values()).sort(
      (a: ServiceActivityItem, b: ServiceActivityItem): number => {
        return b.sampleCount - a.sampleCount;
      },
    );
  }

  /*
   * Which raw profile types a scope has data for in a window, with their
   * unit and volume: what the Profiler offers to analyze (CPU time,
   * memory, ...) and how each is read (ProfileTypes.
   * getAvailableProfileCategories). Reads the small Profile table.
   */
  @CaptureSpan()
  public static async getProfileTypeActivity(
    request: ProfileTypeActivityRequest,
  ): Promise<Array<ProfileTypeActivity>> {
    const statement: Statement = SQL`
      SELECT
        profileType,
        any(unit) AS unit,
        toFloat64(sum(sampleCount)) AS totalSampleCount,
        uniq(profileId) AS profileCount
      FROM ${ProfileAggregationService.PROFILE_TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND startTime >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND startTime `;

    statement.append(request.includesEnd === false ? "<" : "<=");
    statement.append(
      SQL` ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }}`,
    );
    statement.append(" AND retentionDate >= now()");

    TelemetryReadScopeUtil.appendServiceFilter(statement, request);

    statement.append(
      SQL` GROUP BY profileType
           ORDER BY totalSampleCount DESC
           LIMIT 100`,
    );

    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    const dbResult: Results =
      await ProfileDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const activity: Array<ProfileTypeActivity> = [];
    const rows: Array<JSONObject> = response.data || [];

    for (const row of rows) {
      const profileType: string = String(row["profileType"] || "");

      if (!profileType) {
        continue;
      }

      activity.push({
        profileType,
        unit: String(row["unit"] || ""),
        sampleCount: Number(row["totalSampleCount"] || 0),
        profileCount: Number(row["profileCount"] || 0),
      });
    }

    return activity;
  }

  /*
   * The raw types to read a kind of profile as (CPU time, memory, ...) in a
   * scope: the ones with data there, in one unit. Falls back to every raw
   * name of the kind when the scope has none - the read then simply finds
   * nothing - and to the selection itself when it names one raw type.
   */
  @CaptureSpan()
  public static async resolveQueryProfileTypes(data: {
    request: ProfileTypeActivityRequest;
    selection: string;
  }): Promise<Array<string> | undefined> {
    const selection: string = (data.selection || "").trim();

    if (!selection) {
      return undefined;
    }

    const isCategory: boolean = (
      Object.values(ProfileCategory) as Array<string>
    ).includes(selection.toLowerCase());

    if (!isCategory) {
      return [selection];
    }

    const activity: Array<ProfileTypeActivity> =
      await ProfileAggregationService.getProfileTypeActivity(data.request);

    const available: ProfileCategoryAvailability | undefined =
      getAvailableProfileCategories(activity).find(
        (entry: ProfileCategoryAvailability): boolean => {
          return entry.category === selection.toLowerCase();
        },
      );

    return available
      ? available.queryTypes
      : getQueryProfileTypes(selection.toLowerCase());
  }

  /*
   * The share of a window's time that ran through code matching some text:
   * the stacks with a frame containing it (any case, function or file),
   * each counted once, against every stack of the window. The profiles read
   * are the ones `profileQuery` matches - the Profiles monitor's own
   * filters - so the share and the profile count of one monitor describe
   * the same profiles.
   */
  @CaptureSpan()
  public static async getStackShare(
    request: StackShareRequest,
  ): Promise<StackShareResult> {
    const statement: Statement =
      ProfileAggregationService.buildStackShareQuery(request);

    const dbResult: Results =
      await ProfileSampleDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const row: JSONObject | undefined = (response.data || [])[0];
    const matchedValue: number = Number(row?.["matchedValue"] || 0);
    const windowTotal: number = Number(row?.["windowTotal"] || 0);
    const windowSampleCount: number = Number(row?.["windowSampleCount"] || 0);

    return {
      matchedValue,
      windowTotal,
      windowSampleCount,
      sharePercent: windowTotal > 0 ? (matchedValue / windowTotal) * 100 : 0,
    };
  }

  /**
   * Group profiling volume by a dimension ("service" = primaryEntityId,
   * anything else = a Profile attribute key) over a time window.
   *
   * Reads the small Profile table (one row per ingested profile with a
   * denormalized sampleCount) — same reasoning as getServiceActivity: a
   * share-of-volume ranking never needs the huge ProfileSample table.
   *
   * totalSampleCount sums over ALL fetched groups before the limit is
   * applied, so item shares stay percentages of the real total rather
   * than of the visible top-N.
   */
  @CaptureSpan()
  public static async getBreakdown(
    request: BreakdownRequest,
  ): Promise<BreakdownResult> {
    const statement: Statement =
      ProfileAggregationService.buildBreakdownQuery(request);

    const dbResult: Results =
      await ProfileDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    // Rows arrive sorted by summed sampleCount descending (query ORDER BY).
    const allItems: Array<BreakdownItem> = [];
    let totalSampleCount: number = 0;

    for (const row of rows) {
      const value: string = String(row["breakdownValue"] || "");
      if (!value) {
        continue;
      }

      const groupSampleCount: number = Number(row["totalSampleCount"] || 0);
      totalSampleCount += groupSampleCount;

      allItems.push({
        value,
        sampleCount: groupSampleCount,
        profileCount: Number(row["profileCount"] || 0),
        share: 0,
      });
    }

    const limit: number =
      request.limit ?? ProfileAggregationService.DEFAULT_BREAKDOWN_LIMIT;
    const items: Array<BreakdownItem> = allItems.slice(0, limit);

    for (const item of items) {
      item.share =
        totalSampleCount > 0 ? (item.sampleCount / totalSampleCount) * 100 : 0;
    }

    return { items, totalSampleCount };
  }

  /**
   * Cheap presence probe: COUNT of ProfileSample rows correlated with a
   * trace (optionally narrowed to specific spans), so the UI can gate a
   * "Profile" tab before paying for a full flamegraph read. traceId and
   * spanId both carry bloom-filter skip indexes, so the count touches
   * only the granules the index cannot rule out.
   */
  @CaptureSpan()
  public static async getTracePresence(
    request: TracePresenceRequest,
  ): Promise<TracePresenceResult> {
    const statement: Statement =
      ProfileAggregationService.buildTracePresenceQuery(request);

    const dbResult: Results =
      await ProfileSampleDatabaseService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    return { sampleCount: Number(rows[0]?.["sampleCount"] || 0) };
  }

  // --- Query builders ---

  /**
   * Fetch samples pre-aggregated by stack identity. Collapsing identical
   * (stacktrace, frameTypes) pairs in ClickHouse shrinks tens of thousands
   * of raw sample rows to a few hundred unique stacks before they cross
   * the wire, and the ORDER BY makes the LIMIT drop the smallest stacks
   * first instead of an arbitrary subset.
   */
  private static buildGroupedStackQuery(request: FlamegraphRequest): Statement {
    // Every stack of the window.
    return ProfileAggregationService.buildHeaviestStacksQuery(request, null);
  }

  /*
   * The heaviest stacks (buildHeaviestStacksSelect), as the flame graph and
   * a function's focus read them: their frames, sent to the app.
   */
  private static buildHeaviestStacksQuery(
    request: FlamegraphRequest,
    framesFilter: Statement | null,
  ): Statement {
    const statement: Statement =
      ProfileAggregationService.buildHeaviestStacksSelect({
        request,
        framesFilter,
        withHash: false,
      });

    /*
     * Cap runtime below the client's 58s request_timeout rather than hold a
     * pool connection, and say so when it is reached
     * (INTERACTIVE_READ_TIME_LIMIT).
     *
     * The answer is up to MAX_STACK_FETCH stacks' frames as JSON, tens of
     * megabytes. When the server formats it in parallel, it holds the
     * formatted chunks as well as the rows: 90 MiB more at 10,000 stacks of
     * 40 frames, with no gain in speed, because the rows come out of one
     * sort. Once the stacks are ranked by their hash, that formatting is
     * the read's peak, so it is done in one thread.
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
        additionalSettings: { output_format_parallel_formatting: 0 },
      }),
    );

    return statement;
  }

  /*
   * The heaviest MAX_STACK_FETCH stacks of the samples the filters keep, as
   * rows of (stacktrace, frameTypes, totalValue, sampleCount), heaviest
   * first, and their stacktraceHash when withHash. These are the rows that
   * grouping the samples by (stacktrace, frameTypes) gives, read in two
   * passes (#12258). A SELECT with no SETTINGS: the reads add their own.
   *
   * Grouping by the frames themselves made ClickHouse hash two string arrays
   * for every sample. It also held every unique stack's frames (forty-odd
   * strings, kilobytes a stack) until the cut. An hour with line numbers in
   * its frames has hundreds of thousands of unique stacks: gigabytes held,
   * then spilled to disk. Every sample row carries its stack's
   * stacktraceHash (OtelProfilesIngestService: the SHA-256 of its frames),
   * 64 characters long, so the read runs in two passes:
   *   1. the first pass groups the samples by stacktraceHash and keeps the
   *      heaviest MAX_STACK_FETCH hashes, as one array
   *      (heaviestStackHashes), ranked once for the whole read;
   *   2. the second reads only those hashes' samples, grouped by
   *      (stacktraceHash, frameTypes). It takes a stack's frames from any
   *      one of its samples that carries them, since they all carry the
   *      same frames, or none.
   * Only about MAX_STACK_FETCH stacks' frames are ever held, however many
   * the window has. Measured on 100,000 unique 40-frame stacks in an hour:
   * a peak of 1.35 GiB before, 187 MiB now.
   *
   * A sample written once its stack was stored (#12234) carries no frames:
   * the stack's frames are read from ProfileStackV1, for the kept hashes
   * only, and a stack whose samples carry none takes them from there. A
   * sample written before, or before its stack was stored, carries its
   * frames as it always did, so the read answers the same over old and new
   * rows alike. The stored stacks are read by the same array the second
   * pass reads, so they are the stacks it keeps, whatever arrives
   * meanwhile. Those of 10,000 stacks are some 20 MB of frames, held once;
   * before, every sample of them carried theirs.
   *
   * A frame types array has one entry for each frame, so the groups and rows
   * are the same as grouping by (stacktrace, frameTypes). The ranking uses
   * the same toFloat64 sum, so the same stacks are kept. The one exception is
   * a stack sampled under two sets of frame types right at the cut.
   *
   * The second pass returns its groups unsorted, and the outer SELECT sorts
   * and cuts them once. Sorting them inside as well held each kept stack's
   * frames twice (80 MiB more at 10,000 stacks). The outer SELECT also
   * names the frames `stacktrace`, the name every reader uses. Inside, that
   * name would be an alias, and ClickHouse reads an alias before a column
   * of the same name, which would break the WHERE that reads the column.
   *
   * GLOBAL IN: the samples' table is Distributed and sharded by profile, so
   * one stack's samples are spread over the shards, and the stored stacks'
   * is sharded by stack. The hashes are ranked once, across all shards, and
   * the array is sent to each, as a set built on the server that runs the
   * read (`GLOBAL IN (SELECT arrayJoin(...))`: a plain IN of the array is
   * refused by ClickHouse's older analyzer as a double-distributed
   * subquery).
   *
   * `value` is stored as Int128 in ClickHouse, so the sum is wrapped in
   * toFloat64 to keep the JSON output numeric (toFloat64OrZero would fail
   * with "Illegal type Int128").
   *
   * Stacks of the same value are sorted by their hash, then their frame
   * types, in both passes (#12518), so the stacks kept at the cut, and the
   * order the app meets them in, are always the same: the function list
   * counted in ClickHouse (ProfileFunctionsStatement) meets them in that
   * order too. A (hash, frame types) pair is one group, so the order is
   * total.
   */
  private static buildHeaviestStacksSelect(data: {
    request: FlamegraphRequest;
    // Keeps only the stacks whose frames it holds (buildFunctionStackQuery); null keeps every stack.
    framesFilter: Statement | null;
    withHash: boolean;
  }): Statement {
    const request: FlamegraphRequest = data.request;

    /*
     * Both passes read the same samples, so the WHERE is built once and
     * written into each. Built twice, a trace read's default window would
     * read the clock twice, and could end a second later in one pass.
     */
    const where: Statement = SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: request.projectId,
    }}`;

    ProfileAggregationService.appendSampleFilters(where, request);

    // 1. The heaviest hashes, ranked once for the whole read.
    const statement: Statement = SQL`
      WITH (
        SELECT groupArray(stacktraceHash)
        FROM (
          SELECT stacktraceHash
          FROM ${ProfileAggregationService.TABLE_NAME}`;

    statement.append(where);

    /*
     * A stack's frames filter only the first pass: every sample of a kept
     * hash has its frames, carried or stored.
     */
    if (data.framesFilter) {
      statement.append(` AND `);
      ProfileAggregationService.appendFramesMatch({
        statement,
        projectId: request.projectId,
        samplesWhere: where,
        framesFilter: data.framesFilter,
      });
    }

    statement.append(SQL`
          GROUP BY stacktraceHash
          ORDER BY toFloat64(sum(value)) DESC, stacktraceHash ASC
          LIMIT ${{
            type: TableColumnType.Number,
            value: ProfileAggregationService.MAX_STACK_FETCH,
          }}
        )
      ) AS heaviestStackHashes
      SELECT
        if(empty(sampleStacks.stackFrames), storedStacks.storedFrames, sampleStacks.stackFrames) AS stacktrace,
        frameTypes,
        totalValue,
        sampleCount`);

    if (data.withHash) {
      statement.append(`,
        stacktraceHash`);
    }

    // 2. Those hashes' samples, and the frames stored for them.
    statement.append(SQL`
      FROM (
        SELECT
          stacktraceHash,
          anyIf(stacktrace, notEmpty(stacktrace)) AS stackFrames,
          frameTypes,
          toFloat64(sum(value)) AS totalValue,
          count() AS sampleCount
        FROM ${ProfileAggregationService.TABLE_NAME}`);

    statement.append(where);

    statement.append(
      ` AND stacktraceHash GLOBAL IN (SELECT arrayJoin(heaviestStackHashes))
        GROUP BY stacktraceHash, frameTypes
      ) AS sampleStacks
      LEFT JOIN (`,
    );

    statement.append(
      ProfileAggregationService.buildStoredFramesSelect({
        projectId: request.projectId,
        stacktraceHashes: `SELECT arrayJoin(heaviestStackHashes)`,
      }),
    );

    statement.append(
      SQL`) AS storedStacks USING (stacktraceHash)
      ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC
      LIMIT ${{
        type: TableColumnType.Number,
        value: ProfileAggregationService.MAX_STACK_FETCH,
      }}`,
    );

    return statement;
  }

  /*
   * The frames stored for the stacks a subquery of their hashes names
   * (ProfileStackV1, #12234), as rows of (stacktraceHash, storedFrames).
   * Any row of a hash: they all hold its frames. A row past its
   * retentionDate is read too, for the same reason; the samples' own
   * retention filter decides what a read returns.
   */
  private static buildStoredFramesSelect(data: {
    projectId: ObjectID;
    // A SELECT of hashes, which only ever names arrays the statement holds.
    stacktraceHashes: string;
  }): Statement {
    const statement: Statement = SQL`SELECT stacktraceHash, any(stacktrace) AS storedFrames FROM ${ProfileAggregationService.STACK_TABLE_NAME} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND stacktraceHash GLOBAL IN (`;

    statement.append(data.stacktraceHashes);
    statement.append(`) GROUP BY stacktraceHash`);

    return statement;
  }

  /*
   * Whether a sample's stack's frames match a filter on `stacktrace`
   * (framesFilter): its own frames, or, for a sample written without them
   * (#12234), its stack's stored frames. Those are read only for the
   * stacks of the samples `samplesWhere` keeps that carry no frames, so the
   * read grows with its window, as the rest of it does, not with all the
   * stacks the project has stored.
   */
  private static appendFramesMatch(data: {
    statement: Statement;
    projectId: ObjectID;
    samplesWhere: Statement;
    framesFilter: Statement;
  }): void {
    data.statement.append(`(`);
    data.statement.append(data.framesFilter);
    data.statement.append(
      SQL` OR (empty(stacktrace) AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM ${ProfileAggregationService.STACK_TABLE_NAME} WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM ${ProfileAggregationService.TABLE_NAME}`,
    );
    data.statement.append(data.samplesWhere);
    data.statement.append(
      ` AND empty(stacktrace) GROUP BY stacktraceHash) AND `,
    );
    data.statement.append(data.framesFilter);
    data.statement.append(` GROUP BY stacktraceHash)))`);
  }

  /**
   * Grouped-stack query restricted to stacks containing one function, so
   * a sandwich aggregation never pulls the full window's stacks over the
   * wire just to discard most of them.
   *
   * Stored frame strings are "functionName" + ("@fileName" when fileName
   * is non-empty) + (":lineNumber" when lineNumber > 0) — see
   * OtelProfilesIngestService.resolveStackFrames. Line numbers shift
   * across deploys, so the predicate matches the functionName+fileName
   * identity only:
   *   - non-empty fileName: exact "fn@file" (no line recorded) OR prefix
   *     "fn@file:" (line recorded);
   *   - empty fileName: the exact bare frame (folded uploads and
   *     address-only frames store just the name — parseFrame treats any
   *     '@'-less frame as all functionName, so equality is the full
   *     match).
   * The prefix form can overmatch when one colon-bearing fileName is a
   * prefix of another (parseFrame splits on the LAST colon), so callers
   * must re-check each frame in memory via parseFrame.
   */
  private static buildFunctionStackQuery(
    request: FlamegraphRequest,
    functionName: string,
    fileName: string,
  ): Statement {
    // The function's filter keeps the stacks the first pass ranks (buildHeaviestStacksSelect).
    const framesFilter: Statement = fileName
      ? SQL`arrayExists(x -> (x = ${{
          type: TableColumnType.Text,
          value: `${functionName}@${fileName}`,
        }} OR startsWith(x, ${{
          type: TableColumnType.Text,
          value: `${functionName}@${fileName}:`,
        }})), stacktrace)`
      : SQL`has(stacktrace, ${{
          type: TableColumnType.Text,
          value: functionName,
        }})`;

    return ProfileAggregationService.buildHeaviestStacksQuery(
      request,
      framesFilter,
    );
  }

  /**
   * Total of `value` across every sample row matching the filters — no
   * GROUP BY and no LIMIT, so it stays correct even when the grouped
   * stack query truncates — and how many rows that is.
   */
  private static buildWindowTotalQuery(request: FlamegraphRequest): Statement {
    const statement: Statement = SQL`
      SELECT
        toFloat64(sum(value)) AS windowTotal,
        count() AS windowSampleCount
      FROM ${ProfileAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
    `;

    ProfileAggregationService.appendSampleFilters(statement, request);

    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  /*
   * Each service's heaviest MAX_STACK_FETCH stacks of the samples the
   * filters keep, as rows of (serviceId, stacktrace, frameTypes, totalValue,
   * sampleCount, stacktraceHash), heaviest first (getServiceHotSpots). A
   * service's rows are the rows buildHeaviestStacksSelect reads for that
   * service alone, read in the same two passes, ranked per service:
   *   1. the first pass groups the samples by (primaryEntityId,
   *      stacktraceHash) and keeps each service's heaviest MAX_STACK_FETCH
   *      hashes (LIMIT ... BY primaryEntityId), as one array of (service,
   *      hash) pairs (heaviestServiceStacks);
   *   2. the second reads only those (service, hash) pairs' samples,
   *      grouped by (primaryEntityId, stacktraceHash, frameTypes), each
   *      stack's frames taken from any one of its samples that carries
   *      them, or else from those stored for it (#12234), read for the
   *      array's hashes.
   * The outer SELECT sorts once and keeps each service's MAX_STACK_FETCH
   * heaviest rows, as each service's own read cut them, ties sorted as that
   * read sorts them. It returns at most MAX_STACK_FETCH rows a service. A
   * SELECT with no SETTINGS: its functions are counted around it
   * (ProfileFunctionsStatement).
   *
   * The service column is named serviceId, a name no column of the table
   * has, so no alias is read in place of a column (see
   * buildHeaviestStacksSelect for the frames' name, the stored stacks and
   * GLOBAL IN). The array holds at most PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES
   * services' MAX_STACK_FETCH pairs, some 6 MB.
   */
  private static buildServiceStacksSelect(
    request: FlamegraphRequest,
  ): Statement {
    // Both passes read the same samples (buildHeaviestStacksSelect).
    const where: Statement = SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: request.projectId,
    }}`;

    ProfileAggregationService.appendSampleFilters(where, request);

    const statement: Statement = SQL`
      WITH (
        SELECT groupArray((primaryEntityId, stacktraceHash))
        FROM (
          SELECT primaryEntityId, stacktraceHash
          FROM ${ProfileAggregationService.TABLE_NAME}`;

    statement.append(where);

    statement.append(
      SQL`
          GROUP BY primaryEntityId, stacktraceHash
          ORDER BY toFloat64(sum(value)) DESC, stacktraceHash ASC
          LIMIT ${{
            type: TableColumnType.Number,
            value: ProfileAggregationService.MAX_STACK_FETCH,
          }} BY primaryEntityId
        )
      ) AS heaviestServiceStacks
      SELECT
        serviceId,
        if(empty(sampleStacks.stackFrames), storedStacks.storedFrames, sampleStacks.stackFrames) AS stacktrace,
        frameTypes,
        totalValue,
        sampleCount,
        stacktraceHash
      FROM (
        SELECT
          primaryEntityId AS serviceId,
          stacktraceHash,
          anyIf(stacktrace, notEmpty(stacktrace)) AS stackFrames,
          frameTypes,
          toFloat64(sum(value)) AS totalValue,
          count() AS sampleCount
        FROM ${ProfileAggregationService.TABLE_NAME}`,
    );

    statement.append(where);

    statement.append(
      ` AND (primaryEntityId, stacktraceHash) GLOBAL IN (SELECT tupleElement(heaviestServiceStack, 1), tupleElement(heaviestServiceStack, 2) FROM (SELECT arrayJoin(heaviestServiceStacks) AS heaviestServiceStack))
        GROUP BY primaryEntityId, stacktraceHash, frameTypes
      ) AS sampleStacks
      LEFT JOIN (`,
    );

    statement.append(
      ProfileAggregationService.buildStoredFramesSelect({
        projectId: request.projectId,
        stacktraceHashes: `SELECT tupleElement(arrayJoin(heaviestServiceStacks), 2)`,
      }),
    );

    statement.append(
      SQL`) AS storedStacks USING (stacktraceHash)
      ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC
      LIMIT ${{
        type: TableColumnType.Number,
        value: ProfileAggregationService.MAX_STACK_FETCH,
      }} BY serviceId`,
    );

    return statement;
  }

  /*
   * buildWindowTotalQuery for each service at once: the total of `value`
   * and the number of samples of each service the filters keep.
   */
  private static buildServiceWindowTotalsQuery(
    request: FlamegraphRequest,
  ): Statement {
    const statement: Statement = SQL`
      SELECT
        primaryEntityId AS serviceId,
        toFloat64(sum(value)) AS windowTotal,
        count() AS windowSampleCount
      FROM ${ProfileAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
    `;

    ProfileAggregationService.appendSampleFilters(statement, request);

    statement.append(` GROUP BY primaryEntityId`);

    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  /*
   * One pass over the window's samples: the value of the stacks with a
   * frame containing the text, and the value of all of them. The samples
   * read are those of the profiles the monitor's query matches (a GLOBAL IN
   * subquery on the Profile table: the two tables are Distributed and
   * shard on different keys), and only those taken around the window, so
   * the read stays on the window's partitions. A sample written without its
   * frames matches by its stack's stored frames (appendFramesMatch, #12234),
   * looked up for the stacks of the samples around the window that carry
   * none, whatever their profile.
   */
  private static buildStackShareQuery(request: StackShareRequest): Statement {
    // The samples taken around the window.
    const around: Statement = SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: request.projectId,
    }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: OneUptimeDate.addRemoveMinutes(
            request.startTime,
            -ProfileAggregationService.SAMPLE_TIME_SLACK_IN_MINUTES,
          ),
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: OneUptimeDate.addRemoveMinutes(
            request.endTime,
            ProfileAggregationService.SAMPLE_TIME_SLACK_IN_MINUTES,
          ),
        }}
        AND retentionDate >= now()`;

    const statement: Statement = SQL`
      SELECT
        toFloat64(sumIf(value, `;

    ProfileAggregationService.appendFramesMatch({
      statement,
      projectId: request.projectId,
      samplesWhere: around,
      framesFilter: SQL`arrayExists(x -> positionCaseInsensitiveUTF8(x, ${{
        type: TableColumnType.Text,
        value: request.frameText,
      }}) > 0, stacktrace)`,
    });

    statement.append(SQL`)) AS matchedValue,
        toFloat64(sum(value)) AS windowTotal,
        count() AS windowSampleCount
      FROM ${ProfileAggregationService.TABLE_NAME}`);

    statement.append(around);

    statement.append(
      SQL`
        AND profileId GLOBAL IN (SELECT profileId FROM ${ProfileAggregationService.PROFILE_TABLE_NAME} WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: request.projectId,
        }} AND retentionDate >= now() `,
    );

    statement.append(
      ProfileDatabaseService.statementGenerator.toWhereStatement(
        request.profileQuery,
      ),
    );

    statement.append(SQL`)`);

    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  private static resolveTraceTimeWindow(request: {
    startTime?: Date | undefined;
    endTime?: Date | undefined;
  }): { startTime: Date; endTime: Date } {
    const now: Date = OneUptimeDate.getCurrentDate();
    const slack: number = ProfileAggregationService.TRACE_TIME_SLACK_IN_MINUTES;

    const upperBound: Date = request.endTime
      ? OneUptimeDate.addRemoveMinutes(request.endTime, slack)
      : OneUptimeDate.addRemoveMinutes(now, slack);

    const lowerBound: Date = request.startTime
      ? OneUptimeDate.addRemoveMinutes(request.startTime, -slack)
      : OneUptimeDate.addRemoveDurationInDays(
          request.endTime || now,
          -ProfileAggregationService.DEFAULT_TRACE_LOOKBACK_DAYS,
        );

    return {
      startTime: lowerBound,
      endTime: upperBound,
    };
  }

  private static buildTracePresenceQuery(
    request: TracePresenceRequest,
  ): Statement {
    const traceWindow: { startTime: Date; endTime: Date } =
      ProfileAggregationService.resolveTraceTimeWindow(request);

    const statement: Statement = SQL`
      SELECT
        count() AS sampleCount
      FROM ${ProfileAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: traceWindow.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: traceWindow.endTime,
        }}
        AND traceId = ${{
          type: TableColumnType.Text,
          value: request.traceId,
        }}
    `;

    if (request.spanIds && request.spanIds.length > 0) {
      statement.append(
        SQL` AND spanId IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.spanIds),
        }})`,
      );
    } else {
      ProfileAggregationService.appendTraceSpansFilter(statement, {
        projectId: request.projectId,
        traceId: request.traceId,
        startTime: traceWindow.startTime,
        endTime: traceWindow.endTime,
      });
    }

    /*
     * Read-side retention filter: rows past their per-service retention
     * stay on disk until the midnight after it (RetentionTtl).
     */
    statement.append(" AND retentionDate >= now()");

    TelemetryReadScopeUtil.appendServiceFilter(statement, request);

    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  private static buildServiceActivityQuery(
    request: ServiceActivityRequest,
  ): Statement {
    /*
     * One Profile row per ingested profile with a denormalized sampleCount,
     * so the per-service ranking never has to touch the (orders of
     * magnitude larger) ProfileSample table. uniqExact tolerates duplicate
     * rows for the same profileId from re-ingestion.
     *
     * The resource is selected as entityId and entityType, never under the
     * columns' own names: the service filter (primaryEntityId IN ...) would
     * read the alias in place of the column (#12543).
     */
    const statement: Statement = SQL`
      SELECT
        toString(primaryEntityId) AS entityId,
        toString(primaryEntityType) AS entityType,
        toFloat64(sum(sampleCount)) AS totalSampleCount,
        uniq(profileId) AS profileCount
      FROM ${ProfileAggregationService.PROFILE_TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND startTime >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND startTime <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}
    `;

    statement.append(" AND retentionDate >= now()");

    ProfileAggregationService.appendCommonFilters(statement, request);

    statement.append(
      SQL` GROUP BY entityId, entityType
           ORDER BY totalSampleCount DESC
           LIMIT 10000`,
    );

    /*
     * Cap runtime below the client's 58s request_timeout rather than hold a
     * pool connection, and say so when it is reached
     * (INTERACTIVE_READ_TIME_LIMIT).
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  /**
   * Per-group volume aggregate over the Profile table for getBreakdown.
   *
   * The "service" dimension groups by primaryEntityId (mirroring
   * buildServiceActivityQuery); any other dimension is a Profile
   * attribute key, read via the parameter-bound Map subscript
   * `attributes[key]` — the same O(1) fast path the analytics query
   * generator uses for map equality. The subscript yields '' for missing
   * keys, so the != '' guard drops profiles without the attribute.
   */
  private static buildBreakdownQuery(request: BreakdownRequest): Statement {
    let statement: Statement;

    if (request.breakdownBy === "service") {
      statement = SQL`
        SELECT
          toString(primaryEntityId) AS breakdownValue,
          toFloat64(sum(sampleCount)) AS totalSampleCount,
          uniq(profileId) AS profileCount
        FROM ${ProfileAggregationService.PROFILE_TABLE_NAME}
        WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: request.projectId,
        }}
      `;
    } else {
      statement = SQL`
        SELECT
          attributes[${{
            type: TableColumnType.Text,
            value: request.breakdownBy,
          }}] AS breakdownValue,
          toFloat64(sum(sampleCount)) AS totalSampleCount,
          uniq(profileId) AS profileCount
        FROM ${ProfileAggregationService.PROFILE_TABLE_NAME}
        WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: request.projectId,
        }}
          AND attributes[${{
            type: TableColumnType.Text,
            value: request.breakdownBy,
          }}] != ''
      `;
    }

    statement.append(
      SQL` AND startTime >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND startTime <= ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }}`,
    );

    /*
     * Read-side retention filter: rows past their per-service retention
     * stay on disk until the midnight after it (RetentionTtl).
     */
    statement.append(" AND retentionDate >= now()");

    ProfileAggregationService.appendCommonFilters(statement, request);

    statement.append(
      SQL` GROUP BY breakdownValue
           ORDER BY totalSampleCount DESC
           LIMIT ${{
             type: TableColumnType.Number,
             value: ProfileAggregationService.MAX_BREAKDOWN_GROUP_FETCH,
           }}`,
    );

    /*
     * Cap runtime below the client's 58s request_timeout rather than hold a
     * pool connection, and say so when it is reached
     * (INTERACTIVE_READ_TIME_LIMIT).
     */
    statement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
      }),
    );

    return statement;
  }

  /**
   * Shared WHERE-clause tail for ProfileSample reads: optional profileId /
   * time-window filters, the read-side retention filter, and the common
   * service / profile-type filters.
   */
  private static appendSampleFilters(
    statement: Statement,
    request: FlamegraphRequest,
  ): void {
    if (request.profileId) {
      statement.append(
        SQL` AND profileId = ${{
          type: TableColumnType.Text,
          value: request.profileId,
        }}`,
      );

      // Only the days the profile ran (getProfileSampleTime, #12260).
      if (request.profileSampleTime) {
        statement.append(
          SQL` AND time >= ${{
            type: TableColumnType.Date,
            value: request.profileSampleTime.startTime,
          }} AND time <= ${{
            type: TableColumnType.Date,
            value: request.profileSampleTime.endTime,
          }}`,
        );
      }
    }

    if (request.startTime) {
      statement.append(
        SQL` AND time >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}`,
      );
    }

    if (request.endTime) {
      statement.append(
        SQL` AND time <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}`,
      );
    }

    const traceWindow: { startTime: Date; endTime: Date } | undefined =
      request.traceId
        ? ProfileAggregationService.resolveTraceTimeWindow(request)
        : undefined;

    if (
      request.traceId &&
      traceWindow &&
      !request.startTime &&
      !request.endTime &&
      !request.profileId
    ) {
      statement.append(
        SQL` AND time >= ${{
          type: TableColumnType.Date,
          value: traceWindow.startTime,
        }} AND time <= ${{
          type: TableColumnType.Date,
          value: traceWindow.endTime,
        }}`,
      );
    }

    if (request.traceId) {
      statement.append(
        SQL` AND traceId = ${{
          type: TableColumnType.Text,
          value: request.traceId,
        }}`,
      );
    }

    if (request.spanIds && request.spanIds.length > 0) {
      statement.append(
        SQL` AND spanId IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.spanIds),
        }})`,
      );
    } else if (request.traceId && traceWindow) {
      ProfileAggregationService.appendTraceSpansFilter(statement, {
        projectId: request.projectId,
        traceId: request.traceId,
        startTime: traceWindow.startTime,
        endTime: traceWindow.endTime,
      });
    }

    /*
     * Read-side retention filter: rows past their per-service retention
     * stay on disk until the midnight after it (RetentionTtl).
     */
    statement.append(" AND retentionDate >= now()");

    ProfileAggregationService.appendCommonFilters(statement, request);
  }

  /**
   * A trace-wide read (a traceId without spanIds) counts a sample only
   * when the sample names one of the trace's own spans, as a span-scoped
   * read already does. A sample's link is whatever span context the
   * profiler found for its thread, and OBI v0.14.0 can publish context for
   * threads of processes it does not instrument: such a caller of an
   * instrumented service keeps the context of its last call, under a span
   * of its own that was never exported, so all its later CPU would land in
   * this trace. Samples linked to spans dropped before storage (database
   * server spans, for instance) are left out as well.
   *
   * GLOBAL IN, not plain IN: both tables are Distributed and shard on
   * different keys (spans by traceId, samples by profileId), so a plain IN
   * is rejected on multi-shard clusters (Code 288).
   */
  private static appendTraceSpansFilter(
    statement: Statement,
    request: Pick<TracePresenceRequest, "projectId" | "traceId"> & {
      startTime: Date;
      endTime: Date;
    },
  ): void {
    statement.append(
      SQL` AND spanId GLOBAL IN (SELECT spanId FROM ${ProfileAggregationService.SPAN_TABLE_NAME} WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }} AND traceId = ${{
        type: TableColumnType.Text,
        value: request.traceId,
      }} AND startTime >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND startTime <= ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }} AND retentionDate >= now())`,
    );
  }

  private static appendCommonFilters(
    statement: Statement,
    request: Pick<
      FlamegraphRequest,
      "serviceIds" | "excludedServiceIds" | "profileType" | "profileTypes"
    >,
  ): void {
    TelemetryReadScopeUtil.appendServiceFilter(statement, request);

    /*
     * profileTypes (array) wins over profileType (single) so the UI can
     * OR together every raw type string in a category.
     */
    if (request.profileTypes && request.profileTypes.length > 0) {
      statement.append(
        SQL` AND profileType IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.profileTypes),
        }})`,
      );
    } else if (request.profileType) {
      statement.append(
        SQL` AND profileType = ${{
          type: TableColumnType.Text,
          value: request.profileType,
        }}`,
      );
    }
  }
}

export default ProfileAggregationService;
