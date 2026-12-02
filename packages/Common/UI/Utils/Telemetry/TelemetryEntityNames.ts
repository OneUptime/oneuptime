import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Includes from "../../../Types/BaseDatabase/Includes";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import Query from "../../../Types/BaseDatabase/Query";
import Select from "../../../Types/BaseDatabase/Select";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { ARCHIVED_COLUMN } from "../../../Utils/ArchivableValues";
import ArchiveSwitchSelect from "../ArchiveSwitchSelect";
import ModelAPI from "../ModelAPI/ModelAPI";
import { UNKNOWN_SERVICE_NAME } from "../TelemetryService";
import {
  ResolvedTelemetryEntity,
  TELEMETRY_ENTITY_RESOLUTION_ORDER,
  TELEMETRY_ENTITY_TYPES,
  TelemetryEntityNameMap,
  TelemetryEntityTypeConfig,
} from "./TelemetryEntityDisplay";

/*
 * Resolve telemetry entity ids to human-readable names.
 *
 * A telemetry row's `primaryEntityId` is polymorphic: `primaryEntityType`
 * (ServiceType) says which Postgres table it points at. Most rows carry a
 * Service id, but a RUM application's telemetry carries the RumApplication
 * id, agent-ingested host telemetry the Host id, and so on (see
 * OtelIngestBaseService.resolveTelemetryResource for the ingest side).
 *
 * Every viewer used to resolve that id against the Service table only, so
 * a scope chip on a RUM application page read "Service: 84858d6c-…". This
 * module and TelemetryEntityDisplay are the one place that knows every
 * table an id can live in, what the entity is called, and how to label its
 * type — so chips, table columns and legends can show "RUM Application:
 * checkout-web" instead. This module reads the names
 * (TelemetryEntityNameResolver); TelemetryEntityDisplay says what they are
 * called and how a chip is drawn, and reads nothing.
 *
 * Filtering still uses the stable id. This is display only.
 */

/*
 * The display half lives in TelemetryEntityDisplay (#11576), which loads
 * without the resolver, ModelAPI and PermissionGate: a chip helper takes
 * it from there. Every name it had here is still read from here too.
 */
export {
  DEFAULT_TELEMETRY_ENTITY_LABEL,
  TELEMETRY_ENTITY_RESOLUTION_ORDER,
  TELEMETRY_ENTITY_TYPES,
  getTelemetryEntityChipMarks,
  getTelemetryEntityDisplay,
  getTelemetryEntityTypeLabel,
  withTelemetryEntityChipMarks,
} from "./TelemetryEntityDisplay";
export type {
  ResolvedTelemetryEntity,
  TelemetryEntityChipMarks,
  TelemetryEntityNameMap,
  TelemetryEntityTypeConfig,
} from "./TelemetryEntityDisplay";

const readNameFromModel: (
  model: BaseModel,
  nameFields: Array<string>,
) => string | undefined = (
  model: BaseModel,
  nameFields: Array<string>,
): string | undefined => {
  const record: JSONObject = model as unknown as JSONObject;
  for (const field of nameFields) {
    const value: unknown = record[field];
    const text: string =
      value === undefined || value === null ? "" : `${value}`;
    if (text.trim()) {
      return text.trim();
    }
  }
  return undefined;
};

/*
 * A table's records are read with their archive switch when they can be
 * archived and the reader may read it (ArchiveSwitchSelect): the server
 * refuses a whole read that selects a column its reader may not read, and
 * then not one of the table's records would be named (#10921, #11561).
 */

const CACHE_TTL_IN_MS: number = 60 * 1000;
export const MISS_CACHE_TTL_IN_MS: number = 20 * 1000;

interface CacheEntry {
  entity: ResolvedTelemetryEntity;
  expiresAt: number;
}

/*
 * An id looked up and not found: until when the miss is kept, and whether
 * every table it was looked up in answered (settled) - one whose table
 * failed (a role that may not read hosts) may still be in that table, so
 * it is never said to be gone.
 */
interface MissEntry {
  expiresAt: number;
  isSettled: boolean;
}

// What a lookup found: the names, and the ids that name nothing it may read.
export interface TelemetryEntityLookupResult {
  names: TelemetryEntityNameMap;
  /*
   * The ids every table they were looked up in answered without - deleted,
   * or out of the reader's reach (#11213). An id a failed read left
   * unanswered is in neither list.
   */
  notFound: Array<string>;
}

/*
 * One table's answer: the entities it named, the ids of every row it held
 * (one with no name is there all the same), and whether it failed.
 */
interface TableAnswer {
  entities: Array<ResolvedTelemetryEntity>;
  presentIds: Array<string>;
  isFailed: boolean;
}

export default class TelemetryEntityNameResolver {
  /*
   * Hits, keyed by project + id. Ids are globally unique UUIDs, so a hit is
   * valid whichever types the next caller asks about (it is still filtered
   * by the requested types). An expired hit is kept around so its refresh
   * can go straight to the table it was found in.
   */
  private static cache: Record<string, CacheEntry> = {};
  /*
   * Misses, keyed by project + id + the tables that were searched, with a
   * short TTL. Without it, an id that resolves nowhere (a deleted service
   * still in retention, a table the role cannot read) would be searched
   * across every table again each time a live view's id set changes. The
   * TTL is short so a resource created a moment ago still shows up soon.
   */
  private static missCache: Record<string, MissEntry> = {};
  private static inFlight: Record<
    string,
    Promise<TelemetryEntityLookupResult>
  > = {};

  public static clearCache(): void {
    TelemetryEntityNameResolver.cache = {};
    TelemetryEntityNameResolver.missCache = {};
    TelemetryEntityNameResolver.inFlight = {};
  }

  /*
   * Resolve `ids` to names.
   *
   * - `typeHints` (id -> ServiceType) sends an id straight to its table,
   *   e.g. a RUM page knows its scope id is a RumApplication. A hinted id
   *   that does not resolve there falls through to the general pass.
   * - `entityTypes` restricts which tables are consulted at all. Pass
   *   [ServiceType.OpenTelemetry] when only real service names are wanted.
   * - An id equal to the projectId is the "Unknown Service" bucket.
   *
   * Each table is queried independently and a failure (e.g. the user's
   * role cannot read Hosts) only leaves that table's ids unresolved.
   */
  public static async resolve(data: {
    ids: Array<ObjectID | string | null | undefined>;
    projectId: ObjectID | string | null | undefined;
    typeHints?: Record<string, ServiceType | undefined> | undefined;
    entityTypes?: Array<ServiceType> | undefined;
  }): Promise<TelemetryEntityNameMap> {
    return (await TelemetryEntityNameResolver.lookup(data)).names;
  }

  /*
   * resolve(), and the ids it settled as naming nothing (#11213): every
   * table each was looked up in answered, and none named it.
   */
  public static async lookup(data: {
    ids: Array<ObjectID | string | null | undefined>;
    projectId: ObjectID | string | null | undefined;
    typeHints?: Record<string, ServiceType | undefined> | undefined;
    entityTypes?: Array<ServiceType> | undefined;
  }): Promise<TelemetryEntityLookupResult> {
    const projectId: string = data.projectId ? data.projectId.toString() : "";
    if (!projectId) {
      return { names: {}, notFound: [] };
    }

    const uniqueIds: Array<string> = Array.from(
      new Set(
        data.ids
          .map((id: ObjectID | string | null | undefined): string => {
            return id ? id.toString().trim() : "";
          })
          .filter((id: string): boolean => {
            /*
             * Only UUIDs can name a row. Postgres rejects a malformed value
             * in `_id IN (...)`, which would fail the whole batch and leave
             * every valid id beside it unresolved.
             */
            return (
              id.length > 0 && (id === projectId || ObjectID.isValidUUID(id))
            );
          }),
      ),
    ).sort();

    if (uniqueIds.length === 0) {
      return { names: {}, notFound: [] };
    }

    const allowedTypes: Array<ServiceType> = (
      data.entityTypes && data.entityTypes.length > 0
        ? TELEMETRY_ENTITY_RESOLUTION_ORDER.filter((type: ServiceType) => {
            return data.entityTypes!.includes(type);
          })
        : TELEMETRY_ENTITY_RESOLUTION_ORDER
    ).slice();

    const allowUnknown: boolean =
      !data.entityTypes ||
      data.entityTypes.length === 0 ||
      data.entityTypes.includes(ServiceType.Unknown) ||
      data.entityTypes.includes(ServiceType.OpenTelemetry);

    const hints: Record<string, ServiceType> = {};
    for (const id of uniqueIds) {
      const hint: ServiceType | undefined = data.typeHints?.[id];
      if (hint && allowedTypes.includes(hint)) {
        hints[id] = hint;
      }
    }

    const requestKey: string = JSON.stringify({
      projectId,
      ids: uniqueIds,
      types: allowedTypes,
      allowUnknown,
      hints,
    });

    const pending: Promise<TelemetryEntityLookupResult> | undefined =
      TelemetryEntityNameResolver.inFlight[requestKey];
    if (pending) {
      return pending;
    }

    const promise: Promise<TelemetryEntityLookupResult> =
      TelemetryEntityNameResolver.resolveUncached({
        projectId,
        ids: uniqueIds,
        allowedTypes,
        allowUnknown,
        hints,
      }).finally(() => {
        /*
         * Only clear our own entry: a clearCache() while this was pending
         * may have let a newer identical request take the slot.
         */
        if (TelemetryEntityNameResolver.inFlight[requestKey] === promise) {
          delete TelemetryEntityNameResolver.inFlight[requestKey];
        }
      });

    TelemetryEntityNameResolver.inFlight[requestKey] = promise;
    return promise;
  }

  private static async resolveUncached(data: {
    projectId: string;
    ids: Array<string>;
    allowedTypes: Array<ServiceType>;
    allowUnknown: boolean;
    hints: Record<string, ServiceType>;
  }): Promise<TelemetryEntityLookupResult> {
    const result: TelemetryEntityNameMap = {};
    const now: number = Date.now();
    let unresolved: Array<string> = [];
    // Local copy: expired hits add implicit hints below.
    const hints: Record<string, ServiceType> = { ...data.hints };
    const missKeyFor: (id: string) => string = (id: string): string => {
      return `${data.projectId}:${id}:${data.allowedTypes.join("|")}`;
    };
    // Ids a recent lookup settled as naming nothing: gone, still.
    const knownMissing: Array<string> = [];
    // Ids a table that failed to answer was asked about.
    const unanswered: Set<string> = new Set<string>();

    for (const id of data.ids) {
      if (data.allowUnknown && id === data.projectId) {
        result[id] = {
          id,
          name: UNKNOWN_SERVICE_NAME,
          entityType: ServiceType.Unknown,
          typeLabel: TELEMETRY_ENTITY_TYPES[ServiceType.Unknown].label,
        };
        continue;
      }

      const cached: CacheEntry | undefined =
        TelemetryEntityNameResolver.cache[`${data.projectId}:${id}`];
      if (cached && data.allowedTypes.includes(cached.entity.entityType)) {
        if (cached.expiresAt > now) {
          result[id] = cached.entity;
          continue;
        }
        /*
         * Expired: refresh it from the table it was found in (one request)
         * rather than probing Services and then every other table.
         */
        if (!hints[id]) {
          hints[id] = cached.entity.entityType;
        }
      }

      const miss: MissEntry | undefined =
        TelemetryEntityNameResolver.missCache[missKeyFor(id)];
      if (miss !== undefined && miss.expiresAt > now) {
        if (miss.isSettled) {
          knownMissing.push(id);
        }
        continue;
      }

      unresolved.push(id);
    }

    // Ids a table answered with a row that has no name: there, unnamed.
    const present: Set<string> = new Set<string>();

    const queryType: (
      entityType: ServiceType,
      ids: Array<string>,
    ) => Promise<Array<ResolvedTelemetryEntity>> = async (
      entityType: ServiceType,
      ids: Array<string>,
    ): Promise<Array<ResolvedTelemetryEntity>> => {
      const answer: TableAnswer = await TelemetryEntityNameResolver.queryType({
        entityType,
        ids,
        projectId: data.projectId,
      });

      if (answer.isFailed) {
        for (const id of ids) {
          unanswered.add(id);
        }
      }

      for (const id of answer.presentIds) {
        present.add(id);
      }

      return answer.entities;
    };

    // What the lookup settled: every id asked that no table named or failed on.
    const settle: () => TelemetryEntityLookupResult =
      (): TelemetryEntityLookupResult => {
        const expiresAt: number = Date.now() + MISS_CACHE_TTL_IN_MS;
        const notFound: Array<string> = [...knownMissing];
        // A lookup that asked no table settles nothing.
        const asksATable: boolean = data.allowedTypes.length > 0;

        for (const id of unresolved) {
          const isSettled: boolean =
            asksATable && !unanswered.has(id) && !present.has(id);

          TelemetryEntityNameResolver.missCache[missKeyFor(id)] = {
            expiresAt,
            isSettled,
          };

          if (isSettled) {
            notFound.push(id);
          }
        }

        return { names: result, notFound: notFound.sort() };
      };

    const absorb: (entities: Array<ResolvedTelemetryEntity>) => void = (
      entities: Array<ResolvedTelemetryEntity>,
    ): void => {
      for (const entity of entities) {
        result[entity.id] = entity;
        TelemetryEntityNameResolver.cache[`${data.projectId}:${entity.id}`] = {
          entity,
          expiresAt: Date.now() + CACHE_TTL_IN_MS,
        };
        delete TelemetryEntityNameResolver.missCache[missKeyFor(entity.id)];
      }
      unresolved = unresolved.filter((id: string): boolean => {
        return !result[id];
      });
    };

    // 1. Hinted ids go straight to their own table.
    const hintedByType: Map<ServiceType, Array<string>> = new Map();
    for (const id of unresolved) {
      const hint: ServiceType | undefined = hints[id];
      if (!hint) {
        continue;
      }
      hintedByType.set(hint, [...(hintedByType.get(hint) || []), id]);
    }
    if (hintedByType.size > 0) {
      const hinted: Array<Array<ResolvedTelemetryEntity>> = await Promise.all(
        Array.from(hintedByType.entries()).map(
          ([entityType, ids]: [ServiceType, Array<string>]) => {
            return queryType(entityType, ids);
          },
        ),
      );
      absorb(hinted.flat());
    }

    if (unresolved.length === 0) {
      return settle();
    }

    if (data.allowedTypes.length === 0) {
      return settle();
    }

    /*
     * A hinted id that missed has already been looked up in its hinted
     * table; don't ask that table about it again.
     */
    const idsNotHintedTo: (entityType: ServiceType) => Array<string> = (
      entityType: ServiceType,
    ): Array<string> => {
      return unresolved.filter((id: string): boolean => {
        return hints[id] !== entityType;
      });
    };

    // 2. Service first — the common case resolves in a single request.
    const [firstType, ...otherTypes] = data.allowedTypes;
    if (firstType) {
      absorb(await queryType(firstType, idsNotHintedTo(firstType)));
    }

    if (unresolved.length === 0) {
      return settle();
    }

    if (otherTypes.length === 0) {
      return settle();
    }

    // 3. Everything else in parallel for what is still unresolved.
    const rest: Array<Array<ResolvedTelemetryEntity>> = await Promise.all(
      otherTypes.map((entityType: ServiceType) => {
        return queryType(entityType, idsNotHintedTo(entityType));
      }),
    );
    absorb(rest.flat());

    return settle();
  }

  private static async queryType(data: {
    entityType: ServiceType;
    ids: Array<string>;
    projectId: string;
  }): Promise<TableAnswer> {
    const config: TelemetryEntityTypeConfig =
      TELEMETRY_ENTITY_TYPES[data.entityType];
    if (!config.modelType || data.ids.length === 0) {
      return { entities: [], presentIds: [], isFailed: false };
    }

    const select: Record<string, true> = { _id: true };
    for (const field of config.nameFields) {
      select[field] = true;
    }

    // An archived record's chip says so (#11213), to a reader who may know.
    const readsArchived: boolean = ArchiveSwitchSelect.isReadable(
      config.modelType,
    );

    if (readsArchived) {
      select[ARCHIVED_COLUMN] = true;
    }

    try {
      const list: ListResult<BaseModel> = await ModelAPI.getList<BaseModel>({
        modelType: config.modelType,
        query: {
          projectId: new ObjectID(data.projectId),
          _id: new Includes(data.ids),
        } as Query<BaseModel>,
        limit: data.ids.length,
        skip: 0,
        select: select as Select<BaseModel>,
        sort: {},
      });

      const requested: Set<string> = new Set(data.ids);
      const entities: Array<ResolvedTelemetryEntity> = [];
      const presentIds: Array<string> = [];
      for (const model of list.data || []) {
        const id: string | undefined = model.id?.toString();
        if (!id || !requested.has(id)) {
          continue;
        }
        presentIds.push(id);
        const name: string | undefined = readNameFromModel(
          model,
          config.nameFields,
        );
        if (!name) {
          continue;
        }
        entities.push({
          id,
          name,
          entityType: data.entityType,
          typeLabel: config.label,
          ...(readsArchived &&
          (model as unknown as Record<string, unknown>)[ARCHIVED_COLUMN] ===
            true
            ? { isArchived: true }
            : {}),
        });
      }
      return { entities, presentIds, isFailed: false };
    } catch {
      // Non-critical: e.g. no read permission on this table.
      return { entities: [], presentIds: [], isFailed: true };
    }
  }
}
