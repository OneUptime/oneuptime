import AggregateBy from "../../Types/BaseDatabase/AggregateBy";
import UserMiddleware from "../Middleware/UserAuthorization";
import AnalyticsDatabaseService from "../Services/AnalyticsDatabaseService";
import CreateBy from "../Types/AnalyticsDatabase/CreateBy";
import GroupBy from "../Types/AnalyticsDatabase/GroupBy";
import ModelPermission, {
  CheckReadPermissionType,
} from "../Types/AnalyticsDatabase/ModelPermission";
import Query from "../Types/AnalyticsDatabase/Query";
import Select from "../Types/AnalyticsDatabase/Select";
import Sort from "../Types/AnalyticsDatabase/Sort";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  OneUptimeRequest,
} from "../Utils/Express";
import Response from "../Utils/Response";
import CommonAPI from "./CommonAPI";
import AnalyticsDataModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  DEFAULT_LIMIT,
  LIMIT_PER_PROJECT,
} from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import BadRequestException from "../../Types/Exception/BadRequestException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import DatabaseRequestType from "../Types/BaseDatabase/DatabaseRequestType";
import { JSONObject, JSONValue } from "../../Types/JSON";
import JSONFunctions from "../../Types/JSONFunctions";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import AggregatedResult from "../../Types/BaseDatabase/AggregatedResult";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import GlobalCache from "../Infrastructure/GlobalCache";
import logger from "../Utils/Logger";
import SingleFlight from "../Utils/SingleFlight";
import SnappedWindowCache, {
  SnappedWindowBucket,
} from "../Utils/Telemetry/SnappedWindowCache";
import { getWatchlistNamesInQuery } from "../../Types/SecurityEvent/SecurityWatchlistFilter";
import ServerProducts from "../Utils/ServerProducts/ServerProducts";

/*
 * Aggregate cache TTL. Dashboards typically auto-refresh every 30s+,
 * so an 8s window collapses bursts of identical requests (e.g. 12
 * widgets loading on the same page) onto a single ClickHouse query
 * while still looking real-time to humans.
 *
 * A cache hit never reaches the service, which is where the read
 * check lives, so getAggregateCacheKey runs that check itself and
 * keys the slot on the permission-scoped query — see there.
 */
const ANALYTICS_AGGREGATE_CACHE_TTL_SECONDS: number = 8;

export default class BaseAnalyticsAPI<
  TAnalyticsDataModel extends AnalyticsDataModel,
  TBaseService extends AnalyticsDatabaseService<AnalyticsDataModel>,
> {
  public entityType: { new (): TAnalyticsDataModel };

  public router: ExpressRouter;
  public service: TBaseService;

  public constructor(
    type: { new (): TAnalyticsDataModel },
    service: TBaseService,
  ) {
    this.entityType = type;
    const router: ExpressRouter = Express.getRouter();
    /*
     * BaseAnalyticsAPI only makes sense for models that expose CRUD over
     * HTTP. Internal-only tables (e.g. MV target tables) are constructed
     * with `crudApiPath: undefined` and must never be wired here — fail
     * fast if a caller tries.
     */
    const crudApiPath: string | undefined =
      new this.entityType().crudApiPath?.toString();
    if (!crudApiPath) {
      throw new Error(
        `BaseAnalyticsAPI cannot be constructed for ${type.name}: model has no crudApiPath.`,
      );
    }
    // Create
    router.post(
      `${crudApiPath}`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.createItem(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // List
    router.post(
      `${new this.entityType().crudApiPath?.toString()}/get-list`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getList(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // List
    router.get(
      `${new this.entityType().crudApiPath?.toString()}/get-list`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getList(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // Aggregate
    router.post(
      `${new this.entityType().crudApiPath?.toString()}/aggregate`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getAggregate(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // Aggregate
    router.get(
      `${new this.entityType().crudApiPath?.toString()}/aggregate`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getAggregate(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // count
    router.post(
      `${new this.entityType().crudApiPath?.toString()}/count`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.count(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // Get Item
    router.post(
      `${new this.entityType().crudApiPath?.toString()}/:id/get-item`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getItem(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // Get Item
    router.get(
      `${new this.entityType().crudApiPath?.toString()}/:id/get-item`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getItem(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // Update
    router.put(
      `${new this.entityType().crudApiPath?.toString()}/:id`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.updateItem(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // Delete
    router.delete(
      `${new this.entityType().crudApiPath?.toString()}/:id`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.deleteItem(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router = router;
    this.service = service;
  }

  public getTenantId(req: ExpressRequest): ObjectID | null {
    if ((req as OneUptimeRequest).tenantId) {
      return (req as OneUptimeRequest).tenantId as ObjectID;
    }

    return null;
  }

  @CaptureSpan()
  public async getList(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    await this.onBeforeList(req, res);

    const skip: PositiveNumber = req.query["skip"]
      ? new PositiveNumber(req.query["skip"] as string)
      : new PositiveNumber(0);

    const limit: PositiveNumber = req.query["limit"]
      ? new PositiveNumber(req.query["limit"] as string)
      : new PositiveNumber(DEFAULT_LIMIT);

    if (limit.toNumber() > LIMIT_PER_PROJECT) {
      throw new BadRequestException(
        "Limit should be less than " + LIMIT_PER_PROJECT,
      );
    }

    let query: Query<AnalyticsDataModel> = {};
    let select: Select<AnalyticsDataModel> = {};
    let sort: Sort<AnalyticsDataModel> = {};
    let groupBy: GroupBy<AnalyticsDataModel> = {};

    if (req.body) {
      query = JSONFunctions.deserialize(req.body["query"]) as Query<any>;

      select = JSONFunctions.deserialize(
        req.body["select"],
      ) as Select<AnalyticsDataModel>;

      sort = JSONFunctions.deserialize(
        req.body["sort"],
      ) as Sort<AnalyticsDataModel>;

      groupBy = JSONFunctions.deserialize(
        req.body["groupBy"],
      ) as GroupBy<AnalyticsDataModel>;
    }

    const databaseProps: DatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(req);

    /*
     * Skip the parallel countBy on analytics tables. countBy on Log /
     * Span / Metric over wide time ranges scans every matching block
     * (no LIMIT) and routinely dominates list-endpoint latency under
     * heavy ingest. Instead we over-fetch by one row and derive
     * `hasMore` from whether the extra row showed up. `count` is
     * emitted as a lower bound (`skip + data.length + hasMore`) so
     * older clients that read `count` keep rendering something
     * sensible while newer clients use `hasMore` for prev/next. That
     * last `+1` counts the probe row this response drops, so `count` is
     * one past the rows on the page — anything printing a row range has
     * to clamp it to the rows it actually rendered.
     */
    const overfetchLimit: PositiveNumber = new PositiveNumber(
      limit.toNumber() + 1,
    );

    const list: Array<AnalyticsDataModel> = await this.service.findBy({
      query,
      select,
      skip: skip,
      limit: overfetchLimit,
      sort: sort,
      groupBy: groupBy,
      props: databaseProps,
    });

    const hasMore: boolean = list.length > limit.toNumber();
    if (hasMore) {
      list.length = limit.toNumber();
    }

    const lowerBoundCount: PositiveNumber = new PositiveNumber(
      skip.toNumber() + list.length + (hasMore ? 1 : 0),
    );

    return Response.sendEntityArrayResponse(
      req,
      res,
      list,
      lowerBoundCount,
      this.entityType,
      { hasMore },
    );
  }

  /*
   * Whether a count request asked for the exact total (see CountBy.exact):
   * the telemetry explorers' "712,345 spans", which must match the list and
   * so must not come from a shortcut or a count cut short. Only the JSON
   * boolean `true` asks — a stringly-typed "true" is not a request this API
   * documents, and the default stays the cheap count every other caller
   * already gets.
   */
  public static isExactCountRequested(body: unknown): boolean {
    if (!body || typeof body !== "object") {
      return false;
    }

    return (body as JSONObject)["exact"] === true;
  }

  /*
   * Server-side clamp on the client-sent aggregate limit — nothing else
   * bounds it, so an arbitrary client could request limit=999999999
   * rows. Clamped to LIMIT_PER_PROJECT (never lower): grouped chart
   * queries legitimately use the full 10k (groups × buckets).
   * Non-numeric/absent limits are left untouched for the service layer's
   * own defaulting.
   */
  public static clampAggregateLimit(
    aggregateBy: AggregateBy<AnalyticsDataModel>,
  ): void {
    const requestedLimit: number = Number(aggregateBy.limit);
    if (Number.isFinite(requestedLimit) && requestedLimit > LIMIT_PER_PROJECT) {
      aggregateBy.limit = LIMIT_PER_PROJECT;
    }
  }

  @CaptureSpan()
  public async getAggregate(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    await this.onBeforeList(req, res);

    let aggregateBy: AggregateBy<AnalyticsDataModel> | null = null;

    if (req.body && req.body["aggregateBy"]) {
      aggregateBy = JSONFunctions.deserialize(
        req.body["aggregateBy"] as JSONObject,
      ) as any;
    }

    let groupBy: GroupBy<AnalyticsDataModel> | null =
      req.body["groupBy"] || null;

    if (groupBy && Object.keys(groupBy).length > 0) {
      groupBy = JSONFunctions.deserialize(groupBy as JSONObject) as any;
    }

    if (groupBy && Object.keys(groupBy).length === 0) {
      groupBy = null;
    }

    if (!aggregateBy) {
      throw new BadRequestException("AggregateBy is required");
    }

    /*
     * Applied before the cache key is computed so an over-limit request
     * shares the cache slot of its clamped equivalent.
     */
    BaseAnalyticsAPI.clampAggregateLimit(aggregateBy);

    const databaseProps: DatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(req);

    /*
     * Short-lived project-scoped cache with window-snapped keys + SingleFlight
     * coalescing. Rolling-window timestamps are quantized (15s for <=1h, 60s
     * for <=24h, 2m for <7d, 5m for >=7d) so concurrent viewers and refresh
     * bursts hit the same Redis slot instead of missing on exact milliseconds,
     * and SingleFlight collapses concurrent pod misses onto one ClickHouse
     * query. On cache outage (Redis down, parse error, …) we fall through to
     * a live query.
     */
    const cacheNamespace: string = `${this.getEntityName()}-aggregate`;
    const windowBucket: SnappedWindowBucket =
      SnappedWindowCache.getBucketForWindow(
        aggregateBy.startTimestamp,
        aggregateBy.endTimestamp,
      );
    const cacheKey: string | null = await this.getAggregateCacheKey(
      aggregateBy,
      databaseProps,
      windowBucket.bucketMs,
    );

    if (cacheKey) {
      try {
        const cached: JSONObject | null = await GlobalCache.getJSONObject(
          cacheNamespace,
          cacheKey,
        );
        if (cached) {
          return Response.sendJsonObjectResponse(req, res, cached);
        }
      } catch (err) {
        logger.debug(`${cacheNamespace} cache read failed`);
        logger.debug(err);
      }

      const ttlSeconds: number = Math.max(
        ANALYTICS_AGGREGATE_CACHE_TTL_SECONDS,
        windowBucket.ttlSeconds,
      );
      const responseBody: JSONObject = await SingleFlight.run<JSONObject>(
        `${cacheNamespace}:${cacheKey}`,
        async (): Promise<JSONObject> => {
          const aggregateResult: AggregatedResult =
            await this.service.aggregateBy({
              ...aggregateBy,
              props: databaseProps,
            });
          const body: JSONObject = { ...(aggregateResult as any) };
          try {
            await GlobalCache.setJSON(cacheNamespace, cacheKey, body, {
              expiresInSeconds: ttlSeconds,
            });
          } catch (err) {
            logger.debug(`${cacheNamespace} cache write failed`);
            logger.debug(err);
          }
          return body;
        },
      );

      return Response.sendJsonObjectResponse(req, res, responseBody);
    }

    const aggregateResult: AggregatedResult = await this.service.aggregateBy({
      ...aggregateBy,
      props: databaseProps,
    });

    const responseBody: JSONObject = { ...(aggregateResult as any) };

    return Response.sendJsonObjectResponse(req, res, responseBody);
  }

  /*
   * A cached aggregate is answered BEFORE service.aggregateBy runs, and
   * service.aggregateBy is where the read check lives. So a hit has to
   * clear that same check first — otherwise anyone who can name a project
   * in the `tenantid` header (getUserMiddleware accepts it even from an
   * anonymous caller) reads whatever someone else aggregated there in the
   * last few seconds.
   *
   * checkReadPermission runs here on a copy of the query, with the same
   * select the service passes, the columns it groups by among them. It
   * throws for an anonymous caller (401) and for one without read
   * permission on the model or the queried, aggregated or grouped columns
   * (422), and it returns the query the live path would send to
   * ClickHouse. That scoped query goes into the key because it carries
   * everything that makes one caller's result differ from another's: the
   * tenant, the Owned / label-restricted `IN (...)` filter on the owning
   * resource, and for a multi-tenant request the caller's own list of
   * projects.
   *
   * The caller's raw query stays in the key next to it. Scoping overwrites
   * projectId, but a service can still plan from the raw query —
   * MetricService picks point-type and rollup routing from the projectId
   * the caller sent, before its own check rewrites it — so two requests
   * that scope to the same query can still compute different results.
   * Callers share a slot only when both their request and their access
   * scope are identical.
   *
   * Returns null (skip the cache) without a tenant, and for a request the
   * service's own validation is about to reject, so that request gets the
   * service's error message rather than one from the check here. A service
   * whose answers are held to their reader beyond the scoped query - the
   * audit log's (#10642) - is never cached either: the next reader in the
   * slot may not read what the last one did.
   */
  protected async getAggregateCacheKey(
    aggregateBy: AggregateBy<AnalyticsDataModel>,
    props: DatabaseCommonInteractionProps,
    bucketMs?: number | undefined,
  ): Promise<string | null> {
    if (!props.tenantId || !this.service.sharesAggregatesAcrossReaders()) {
      return null;
    }

    /*
     * A query that reads a watchlist (a security event search's
     * `user:%vip_users%`) is read fresh every time: the list's values are
     * read with it, and whether the caller may read the list is asked by
     * the read (SecurityWatchlistQueryBinder) - a cached answer would skip
     * both.
     */
    if (getWatchlistNamesInQuery(aggregateBy.query).length > 0) {
      return null;
    }

    const aggregateColumnName: string | undefined =
      aggregateBy.aggregateColumnName?.toString();
    const timestampColumnName: string | undefined =
      aggregateBy.aggregationTimestampColumnName?.toString();
    const model: TAnalyticsDataModel = new this.entityType();

    if (
      !aggregateColumnName ||
      !timestampColumnName ||
      !model.getTableColumn(aggregateColumnName) ||
      !model.getTableColumn(timestampColumnName)
    ) {
      return null;
    }

    const scoped: CheckReadPermissionType<TAnalyticsDataModel> =
      await ModelPermission.checkReadPermission(
        this.entityType,
        { ...(aggregateBy.query || {}) } as Query<TAnalyticsDataModel>,
        ModelPermission.getSelectWithGroupBy(
          this.entityType,
          {
            [aggregateColumnName]: true,
            [timestampColumnName]: true,
          } as Select<TAnalyticsDataModel>,
          aggregateBy.groupBy as GroupBy<TAnalyticsDataModel> | undefined,
        ),
        props,
      );

    return `${props.tenantId.toString()}:${this.buildAggregateCacheKey(
      {
        ...aggregateBy,
        scopedQuery: scoped.query,
      } as AggregateBy<AnalyticsDataModel>,
      bucketMs,
    )}`;
  }

  /*
   * Stable serialization for the aggregate cache key. Date instances
   * are quantized to `bucketMs` (when provided) so rolling-window bursts
   * share cache slots, and object keys are sorted deterministically across
   * clients and V8 versions.
   */
  protected buildAggregateCacheKey(
    aggregateBy: AggregateBy<AnalyticsDataModel>,
    bucketMs?: number | undefined,
  ): string {
    return SnappedWindowCache.stableSerialize(aggregateBy, bucketMs);
  }

  @CaptureSpan()
  public async count(req: ExpressRequest, res: ExpressResponse): Promise<void> {
    let query: Query<AnalyticsDataModel> = {};

    await this.onBeforeCount(req, res);

    if (req.body) {
      query = JSONFunctions.deserialize(req.body["query"]) as Query<any>;
    }

    const databaseProps: DatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(req);

    const count: PositiveNumber = await this.service.countBy({
      query,
      props: databaseProps,
      exact: BaseAnalyticsAPI.isExactCountRequested(req.body),
    });

    return Response.sendJsonObjectResponse(req, res, {
      count: count.toNumber(),
    });
  }

  @CaptureSpan()
  public async getItem(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const objectId: ObjectID = new ObjectID(req.params["id"] as string);
    await this.onBeforeGet(req, res);
    let select: Select<AnalyticsDataModel> = {};

    if (req.body) {
      select = JSONFunctions.deserialize(
        req.body["select"],
      ) as Select<AnalyticsDataModel>;
    }

    const item: AnalyticsDataModel | null = await this.service.findOneById({
      id: objectId,
      select,
      props: await CommonAPI.getDatabaseCommonInteractionProps(req),
    });

    /*
     * A row that does not exist, is in another project or is one the caller
     * may not read is answered as missing - the same answer as a change or
     * a delete of it, and as the database models give (BaseAPI.getItem).
     */
    if (!item) {
      throw new NotFoundException(
        `${new this.entityType().singularName || "Record"} not found.`,
      );
    }

    return Response.sendEntityResponse(req, res, item, this.entityType);
  }

  @CaptureSpan()
  public async deleteItem(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    await this.assertProductIsOn();
    await this.onBeforeDelete(req, res);
    const objectId: ObjectID = new ObjectID(req.params["id"] as string);

    const props: DatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(req);

    const numberOfRowsDeleted: number = await this.service.deleteOneById({
      id: objectId,
      props: props,
    });

    /*
     * A delete that reached nothing says so, as on the database models: a
     * row the caller may not read is answered as missing (404), one they
     * may read but not delete is refused (422). See getUnwrittenByIdError.
     */
    if (numberOfRowsDeleted === 0) {
      throw await this.service.getUnwrittenByIdError({
        id: objectId,
        props: props,
        type: DatabaseRequestType.Delete,
      });
    }

    return Response.sendEmptySuccessResponse(req, res);
  }

  @CaptureSpan()
  public async updateItem(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    await this.assertProductIsOn();
    await this.onBeforeUpdate(req, res);
    const objectId: ObjectID = new ObjectID(req.params["id"] as string);
    const objectIdString: string = objectId.toString();
    const body: JSONObject = req.body;
    const dataInBody: JSONValue | undefined = body["data"];

    /*
     * Same contract as BaseAPI.updateItem: the payload has to be wrapped as
     * { "data": { ...columns... } }. Reject anything else here rather than
     * letting an empty model reach the service.
     */
    if (
      !dataInBody ||
      typeof dataInBody !== "object" ||
      Array.isArray(dataInBody)
    ) {
      throw new BadDataException(
        'Invalid request body. The update payload should be an object of the form { "data": { ...fields to update... } }.',
      );
    }

    /*
     * Count the fields on the raw payload, not on the model: an analytics
     * model instance always carries its own internal properties, so
     * Object.keys() on it is never empty.
     */
    const fieldsToUpdate: Array<string> = Object.keys(
      dataInBody as JSONObject,
    ).filter((key: string) => {
      return key !== "_id" && key !== "createdAt" && key !== "updatedAt";
    });

    if (fieldsToUpdate.length === 0) {
      throw new BadDataException(
        'No fields to update. Please include at least one field to update in the "data" object of the request body.',
      );
    }

    const item: TAnalyticsDataModel =
      AnalyticsDataModel.fromJSON<TAnalyticsDataModel>(
        dataInBody as JSONObject,
        this.entityType,
      ) as TAnalyticsDataModel;

    delete (item as any)["_id"];
    delete (item as any)["createdAt"];
    delete (item as any)["updatedAt"];

    const props: DatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(req);

    const numberOfRowsUpdated: number = await this.service.updateOneById({
      id: new ObjectID(objectIdString),
      data: item,
      props: props,
    });

    /*
     * An update that reached nothing says so: 404 for a row the caller may
     * not read, 422 for one they may read but not change. See
     * getUnwrittenByIdError.
     */
    if (numberOfRowsUpdated === 0) {
      throw await this.service.getUnwrittenByIdError({
        id: objectId,
        props: props,
        type: DatabaseRequestType.Update,
      });
    }

    return Response.sendEmptySuccessResponse(req, res);
  }

  @CaptureSpan()
  public async createItem(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    await this.assertProductIsOn();
    await this.onBeforeCreate(req, res);
    const body: JSONObject = req.body;

    const item: TAnalyticsDataModel =
      AnalyticsDataModel.fromJSON<TAnalyticsDataModel>(
        body["data"] as JSONObject,
        this.entityType,
      ) as TAnalyticsDataModel;

    const createBy: CreateBy<TAnalyticsDataModel> = {
      data: item,
      props: await CommonAPI.getDatabaseCommonInteractionProps(req),
    };

    const savedItem: AnalyticsDataModel = await this.service.create(createBy);

    return Response.sendEntityResponse(req, res, savedItem, this.entityType);
  }

  public getRouter(): ExpressRouter {
    return this.router;
  }

  /*
   * Refuses a create, change or delete of a record of a product switched
   * off on the server (#7479) - a log, a span, a security event - before a
   * hook runs, as BaseAPI does. Reads are never refused.
   */
  public async assertProductIsOn(): Promise<void> {
    await ServerProducts.assertRecordTableIsOn(new this.entityType().tableName);
  }

  public getEntityName(): string {
    return this.entityType.name;
  }

  protected async onBeforeList(
    _req: ExpressRequest,
    _res: ExpressResponse,
  ): Promise<any> {
    return Promise.resolve(true);
  }

  protected async onBeforeCreate(
    _req: ExpressRequest,
    _res: ExpressResponse,
  ): Promise<any> {
    return Promise.resolve(true);
  }

  protected async onBeforeGet(
    _req: ExpressRequest,
    _res: ExpressResponse,
  ): Promise<any> {
    return Promise.resolve(true);
  }

  protected async onBeforeUpdate(
    _req: ExpressRequest,
    _res: ExpressResponse,
  ): Promise<any> {
    return Promise.resolve(true);
  }

  protected async onBeforeDelete(
    _req: ExpressRequest,
    _res: ExpressResponse,
  ): Promise<any> {
    return Promise.resolve(true);
  }

  protected async onBeforeCount(
    _req: ExpressRequest,
    _res: ExpressResponse,
  ): Promise<any> {
    return Promise.resolve(true);
  }
}
