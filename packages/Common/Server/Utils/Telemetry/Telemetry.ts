import { JSONArray, JSONObject, JSONValue } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import CaptureSpan from "./CaptureSpan";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import MetricTypeService from "../../Services/MetricTypeService";
import Service from "../../../Models/DatabaseModels/Service";
import Dictionary from "../../../Types/Dictionary";
import GlobalCache, {
  CacheStringEntry,
} from "../../Infrastructure/GlobalCache";
import InMemoryTTLCache from "../../Infrastructure/InMemoryTTLCache";
import logger from "../Logger";
import ContainerStatsPercentUnit from "../../../Utils/Metrics/ContainerStatsPercentUnit";
import { writeOwnValue } from "../../../Utils/LookupTable";
import crypto from "crypto";

export type AttributeType = string | number | boolean | null;

/*
 * Shares the namespace used by the OTLP maintenance fences so the metric
 * catalog is throttled by the same machinery, with the same TTL, as every
 * other per-batch reconcile on the ingest path.
 */
const METRIC_TYPE_FENCE_NAMESPACE: string = "otel-maintenance-fence";
const METRIC_TYPE_FENCE_TTL_SECONDS: number = 5 * 60; // 5 minutes
const METRIC_TYPE_FENCE_L1_MAX_ENTRIES: number = 50_000;
/*
 * Per-process L1 memo in front of Valkey's metric-type fence. A single OTLP
 * hostmetrics/K8s batch emits 50-500 distinct metric names; without L1, every
 * batch issued 50-500 sequential Valkey EVAL round-trips just to confirm the
 * fingerprint had not changed. L1 collapses steady-state Valkey calls by >99%.
 */
const metricTypeFenceL1Cache: InMemoryTTLCache<string> =
  new InMemoryTTLCache<string>(METRIC_TYPE_FENCE_L1_MAX_ENTRIES);

export default class TelemetryUtil {
  /*
   * Reconcile the metric catalog: one MetricType row per (project, metric
   * name), carrying its description/unit/counter-semantics and the set of
   * services that emit it.
   *
   * This runs on the ingest hot path, once per distinct metric name per batch,
   * and it used to be the only per-batch Postgres writer with no fence, no
   * cache and no dedup of any kind. It had two separate defects that together
   * made it write on EVERY batch, forever:
   *
   *  1. Rows are created with `description || ""`, so the stored value is `""`
   *     whenever OTLP omits the field — but the INCOMING value is `undefined`
   *     for the same case (protobuf omits unset scalars). `"" !== undefined`
   *     is true, so the "has anything changed?" check answered yes on every
   *     batch for every metric without a description or unit. The counter
   *     semantics below already had the correct `!== undefined` guard;
   *     description and unit were simply left behind.
   *  2. The write shipped the whole `services` array, which routes through
   *     `save()` — a multi-round-trip transaction holding the row's write lock
   *     — and deletes any association not present in the current batch.
   *
   * Both are fixed here. Absent now means "unknown", not "clear", and the two
   * kinds of change are tracked separately so a scalar edit takes a single
   * auto-committed UPDATE and an association takes an additive insert.
   *
   * A fence in front of the whole thing removes the SELECT as well as the
   * write in the steady state. The fence key includes the batch's service set:
   * `servicesInMap` holds only the services in THIS batch, so keying on the
   * name alone would let a batch from service A satisfy the fence and suppress
   * the association that a concurrent batch from service B still needs.
   */
  @CaptureSpan()
  public static async indexMetricNameServiceNameMap(data: {
    projectId: ObjectID;
    metricNameServiceNameMap: Dictionary<MetricType>;
  }): Promise<void> {
    const metricNames: Array<string> = Object.keys(
      data.metricNameServiceNameMap,
    );

    if (metricNames.length === 0) {
      return;
    }

    interface MetricIndexCandidate {
      metricName: string;
      metricTypeInMap: MetricType;
      servicesInMap: Array<ObjectID>;
      fenceKey: string;
      fingerprint: string;
      ttlSeconds: number;
    }

    const l1Misses: Array<MetricIndexCandidate> = [];

    for (const metricName of metricNames) {
      const metricTypeInMap: MetricType =
        data.metricNameServiceNameMap[metricName]!;

      // check if services are same as the ones in the map
      const servicesInMap: Array<ObjectID> =
        metricTypeInMap?.services?.map((service: Service) => {
          return service.id!;
        }) || [];

      const fenceKey: string = TelemetryUtil.buildMetricTypeFenceKey({
        projectId: data.projectId,
        metricName: metricName,
        serviceIds: servicesInMap,
      });

      const fingerprint: string =
        TelemetryUtil.fingerprintMetricTypeScalars(metricTypeInMap);

      if (metricTypeFenceL1Cache.get(fenceKey) === fingerprint) {
        continue;
      }

      l1Misses.push({
        metricName,
        metricTypeInMap,
        servicesInMap,
        fenceKey,
        fingerprint,
        ttlSeconds: GlobalCache.withJitter(METRIC_TYPE_FENCE_TTL_SECONDS),
      });
    }

    if (l1Misses.length === 0) {
      return;
    }

    const changedFlags: Array<boolean> =
      await TelemetryUtil.shouldIndexMetricTypes(l1Misses);

    const failedFenceKeys: Array<string> = [];

    for (let index: number = 0; index < l1Misses.length; index++) {
      if (!changedFlags[index]) {
        continue;
      }

      const candidate: MetricIndexCandidate = l1Misses[index]!;

      try {
        await TelemetryUtil.reconcileMetricType({
          projectId: data.projectId,
          metricName: candidate.metricName,
          metricTypeInMap: candidate.metricTypeInMap,
          servicesInMap: candidate.servicesInMap,
        });
      } catch (err) {
        /*
         * Per-metric isolation. This loop used to let any failure escape and
         * abort indexing for every REMAINING metric name in the batch — and
         * the only caller just logs, so a single bad row silently stopped the
         * whole catalog from converging.
         */
        metricTypeFenceL1Cache.delete(candidate.fenceKey);
        failedFenceKeys.push(candidate.fenceKey);

        logger.warn(
          `TelemetryUtil.indexMetricNameServiceNameMap: failed to reconcile metric "${candidate.metricName}": ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      }
    }

    if (failedFenceKeys.length > 0) {
      await TelemetryUtil.clearMetricTypeFences(failedFenceKeys);
    }
  }

  private static async reconcileMetricType(data: {
    projectId: ObjectID;
    metricName: string;
    metricTypeInMap: MetricType;
    servicesInMap: Array<ObjectID>;
  }): Promise<void> {
    const { projectId, metricName, metricTypeInMap, servicesInMap } = data;

    /*
     * Scalars only. Selecting `services` here loaded every service that has
     * ever emitted the metric, on every pass through the fence — and the
     * fence keys on the batch's service set, so every new combination of
     * services re-opens it. Where services churn (a host that starts a
     * uniquely named container per cron run turns every run into a service)
     * that is tens of thousands of entities materialised per reconcile.
     * Membership is checked for the batch's own services in
     * updateExistingMetricType instead.
     */
    const metricType: MetricType | null = await MetricTypeService.findOneBy({
      query: {
        projectId: projectId,
        name: metricName,
      },
      select: {
        name: true,
        description: true,
        unit: true,
        isMonotonic: true,
        aggregationTemporality: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (metricType) {
      await TelemetryUtil.updateExistingMetricType({
        metricName,
        metricType,
        metricTypeInMap,
        servicesInMap,
      });
      return;
    }

    try {
      await TelemetryUtil.createMetricType({
        projectId,
        metricName,
        metricTypeInMap,
        servicesInMap,
      });
    } catch (err) {
      /*
       * Two workers can both find no row and both create the metric (two
       * services' batches naming a new metric at once). The create that
       * loses fails: at @UniqueColumnBy's count if the winner's row is in by
       * then, else at the unique index on ("projectId", "name") with
       * unique_violation (#12213). Re-find to disambiguate: a row now means
       * a concurrent worker won (harmless - reconcile against it); no row
       * means the insert itself was invalid and must surface.
       */
      const winner: MetricType | null = await MetricTypeService.findOneBy({
        query: { projectId: projectId, name: metricName },
        select: {
          name: true,
          description: true,
          unit: true,
          isMonotonic: true,
          aggregationTemporality: true,
        },
        props: { isRoot: true },
      });

      if (!winner) {
        throw err;
      }

      logger.debug(
        `TelemetryUtil: create raced for metric "${metricName}" (concurrent insert); reconciling against the winning row.`,
      );

      await TelemetryUtil.updateExistingMetricType({
        metricName,
        metricType: winner,
        metricTypeInMap,
        servicesInMap,
      });
    }
  }

  private static async updateExistingMetricType(data: {
    metricName: string;
    metricType: MetricType;
    metricTypeInMap: MetricType;
    servicesInMap: Array<ObjectID>;
  }): Promise<void> {
    const { metricName, metricType, metricTypeInMap, servicesInMap } = data;

    /*
     * Two flags, not one. A scalar edit and a new association need completely
     * different statements, and conflating them is what forced every scalar
     * edit through the relation-writing `save()` path.
     */
    let scalarsChanged: boolean = false;

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const scalarUpdate: any = {};

    /*
     * An absent incoming value means "this producer didn't say", not "clear
     * the stored value" — the same rule the counter-semantics block below has
     * always used. Without the truthiness guard, a stored `""` compared
     * against an incoming `undefined` reported a change on every single batch.
     */
    if (
      metricTypeInMap.description &&
      (metricType.description ?? "") !== metricTypeInMap.description
    ) {
      scalarsChanged = true;
      scalarUpdate.description = metricTypeInMap.description;
    }

    /*
     * One exception: a "%" a container stats receiver set for one of its
     * percents stays when another producer of the same name declares "1"
     * (OneUptime's Kubernetes agent sends container.cpu.utilization as
     * cores). Otherwise a project with both agents would flip the unit, and
     * write it, on every other batch: ContainerStatsPercentUnit.
     */
    if (
      metricTypeInMap.unit &&
      (metricType.unit ?? "") !== metricTypeInMap.unit &&
      !ContainerStatsPercentUnit.keepsStoredPercentUnit({
        metricName: metricName,
        storedUnit: metricType.unit,
        incomingUnit: metricTypeInMap.unit,
      })
    ) {
      scalarsChanged = true;
      scalarUpdate.unit = metricTypeInMap.unit;
    }

    /*
     * Counter semantics (isMonotonic / aggregationTemporality) are only
     * known on OTel metric ingest paths — other callers (monitor
     * metrics, heartbeat metrics) never set them, so an undefined
     * incoming value means "unknown", not "clear the stored value".
     */
    if (
      metricTypeInMap.isMonotonic !== undefined &&
      metricType.isMonotonic !== metricTypeInMap.isMonotonic
    ) {
      scalarsChanged = true;
      scalarUpdate.isMonotonic = metricTypeInMap.isMonotonic;
    }

    if (
      metricTypeInMap.aggregationTemporality !== undefined &&
      metricType.aggregationTemporality !==
        metricTypeInMap.aggregationTemporality
    ) {
      scalarsChanged = true;
      scalarUpdate.aggregationTemporality =
        metricTypeInMap.aggregationTemporality;
    }

    // THIS batch's services only — see findAttachedServiceIds.
    const attachedServiceIds: Set<string> =
      await MetricTypeService.findAttachedServiceIds({
        metricTypeId: metricType.id!,
        serviceIds: servicesInMap,
      });

    const servicesToAttach: Array<ObjectID> = servicesInMap.filter(
      (serviceId: ObjectID) => {
        return !attachedServiceIds.has(serviceId.toString());
      },
    );

    if (scalarsChanged) {
      /*
       * One auto-committed UPDATE. Deliberately NOT updateOneById: with
       * `services` absent from the payload that path still opens a transaction
       * and bumps `version`, and MetricType declares no update workflow, no
       * realtime events and no audit log, so the full pipeline buys nothing
       * here. Nothing in the codebase uses TypeORM optimistic locking, so the
       * skipped version bump has no consumer.
       */
      await MetricTypeService.updateColumnsByIdWithoutHooks({
        id: metricType.id!,
        data: scalarUpdate,
      });
    }

    if (servicesToAttach.length > 0) {
      await MetricTypeService.attachServices({
        metricTypeId: metricType.id!,
        serviceIds: servicesToAttach,
      });
    }
  }

  private static async createMetricType(data: {
    projectId: ObjectID;
    metricName: string;
    metricTypeInMap: MetricType;
    servicesInMap: Array<ObjectID>;
  }): Promise<void> {
    const metricType: MetricType = new MetricType();
    metricType.name = data.metricName;
    metricType.description = data.metricTypeInMap.description || "";
    metricType.unit = data.metricTypeInMap.unit || "";
    if (data.metricTypeInMap.isMonotonic !== undefined) {
      metricType.isMonotonic = data.metricTypeInMap.isMonotonic;
    }
    if (data.metricTypeInMap.aggregationTemporality !== undefined) {
      metricType.aggregationTemporality =
        data.metricTypeInMap.aggregationTemporality;
    }
    metricType.projectId = data.projectId;
    metricType.services = [];

    for (const serviceId of data.servicesInMap) {
      const service: Service = new Service();
      service.id = serviceId;
      metricType.services!.push(service);
    }

    /*
     * Creates stay on the ORM path: a raw INSERT would bypass tenant stamping,
     * slug generation and the uniqueness check. Creates are also rare — this
     * runs once per metric name in a project's lifetime.
     */
    await MetricTypeService.create({
      data: metricType,
      props: {
        isRoot: true,
      },
    });
  }

  private static buildMetricTypeFenceKey(data: {
    projectId: ObjectID;
    metricName: string;
    serviceIds: Array<ObjectID>;
  }): string {
    const services: string = data.serviceIds
      .map((serviceId: ObjectID) => {
        return serviceId.toString();
      })
      .sort()
      .join(",");

    return `metric-type:${data.projectId.toString()}:${
      data.metricName
    }:${crypto.createHash("sha1").update(services).digest("hex")}`;
  }

  private static fingerprintMetricTypeScalars(metricType: MetricType): string {
    return crypto
      .createHash("sha1")
      .update(
        JSON.stringify({
          description: metricType.description ?? null,
          unit: metricType.unit ?? null,
          isMonotonic: metricType.isMonotonic ?? null,
          aggregationTemporality: metricType.aggregationTemporality ?? null,
        }),
      )
      .digest("hex");
  }

  /*
   * Pipelined compare-and-claim across every L1 miss in the batch: a single
   * Valkey round trip instead of one EVAL per metric name. Atomic per key,
   * so concurrent workers cannot all pass the gate, and a metric whose
   * description or unit genuinely changed is written promptly rather than
   * waiting out the window.
   */
  private static async shouldIndexMetricTypes(
    candidates: Array<{
      fenceKey: string;
      fingerprint: string;
      ttlSeconds: number;
    }>,
  ): Promise<Array<boolean>> {
    const entries: Array<CacheStringEntry> = candidates.map(
      (candidate: {
        fenceKey: string;
        fingerprint: string;
        ttlSeconds: number;
      }): CacheStringEntry => {
        return {
          key: candidate.fenceKey,
          value: candidate.fingerprint,
          expiresInSeconds: candidate.ttlSeconds,
        };
      },
    );

    try {
      // Each entry carries its own jittered TTL; this one is never used.
      const changed: Array<boolean> = await GlobalCache.setStringsIfChanged(
        METRIC_TYPE_FENCE_NAMESPACE,
        entries,
        { expiresInSeconds: METRIC_TYPE_FENCE_TTL_SECONDS },
      );

      for (let index: number = 0; index < candidates.length; index++) {
        const candidate: {
          fenceKey: string;
          fingerprint: string;
          ttlSeconds: number;
        } = candidates[index]!;
        /*
         * One TTL for the memo, the shortest a fence is given (withJitter
         * only lengthens it), not each fence's own. The jitter keeps the
         * fences every worker shares from expiring together, which a memo
         * in one process does not need; and entries written with one TTL
         * expire in the order they are written, so the memo's sweep stops
         * at the first one still live instead of reading all of up to
         * 50,000 every second (InMemoryTTLCache, #12179).
         */
        metricTypeFenceL1Cache.set(
          candidate.fenceKey,
          candidate.fingerprint,
          METRIC_TYPE_FENCE_TTL_SECONDS * 1000,
        );
      }

      return changed;
    } catch {
      // If the cache is down, default to running the reconcile for every miss.
      return candidates.map((): boolean => {
        return true;
      });
    }
  }

  private static async clearMetricTypeFences(
    fenceKeys: Array<string>,
  ): Promise<void> {
    for (const fenceKey of fenceKeys) {
      metricTypeFenceL1Cache.delete(fenceKey);
    }

    try {
      await GlobalCache.deleteKeys(METRIC_TYPE_FENCE_NAMESPACE, fenceKeys);
    } catch {
      // Best effort — losing the release costs one window of staleness.
    }
  }

  // Test-only: clear L1 metric-type fence memo between test cases.
  public static clearMetricTypeFenceL1CacheForTests(): void {
    metricTypeFenceL1Cache.clear();
  }

  public static getAttributesForServiceIdAndServiceName(data: {
    serviceId: ObjectID;
    serviceName: string;
  }): Dictionary<AttributeType> {
    // get attributes for service id and service name
    return {
      "oneuptime.service.id": data.serviceId.toString(),
      "oneuptime.service.name": data.serviceName,
    };
  }

  /*
   * Cross-cutting resource stamps. Spread alongside the service stamp on
   * every analytics row so a single ClickHouse query can find "all
   * telemetry from host X" / "from docker host Y" / "from cluster Z"
   * regardless of which Service the row primarily belongs to. Without
   * these, host context would only be queryable as the raw OTel
   * `resource.host.name` string with no stable id link.
   */
  public static getAttributesForHostIdAndHostName(data: {
    hostId: ObjectID;
    hostName: string;
  }): Dictionary<AttributeType> {
    return {
      "oneuptime.host.id": data.hostId.toString(),
      "oneuptime.host.name": data.hostName,
    };
  }

  public static getAttributesForDockerHostIdAndHostName(data: {
    dockerHostId: ObjectID;
    hostName: string;
  }): Dictionary<AttributeType> {
    return {
      "oneuptime.docker.host.id": data.dockerHostId.toString(),
      "oneuptime.docker.host.name": data.hostName,
    };
  }

  public static getAttributesForPodmanHostIdAndHostName(data: {
    podmanHostId: ObjectID;
    hostName: string;
  }): Dictionary<AttributeType> {
    return {
      "oneuptime.podman.host.id": data.podmanHostId.toString(),
      "oneuptime.podman.host.name": data.hostName,
    };
  }

  public static getAttributesForKubernetesClusterIdAndName(data: {
    kubernetesClusterId: ObjectID;
    clusterName: string;
  }): Dictionary<AttributeType> {
    return {
      "oneuptime.kubernetes.cluster.id": data.kubernetesClusterId.toString(),
      "oneuptime.kubernetes.cluster.name": data.clusterName,
    };
  }

  /*
   * Stamped on rows from a database's own telemetry (collector / Database
   * Agent receiver batches), like oneuptime.host.id. A metric monitor
   * series grouped by oneuptime.database.server.id links the incident or
   * alert it opens to that database (see SeriesResourceLinker).
   */
  public static getAttributesForDatabaseServerIdAndName(data: {
    databaseServerId: ObjectID;
    databaseServerName: string;
  }): Dictionary<AttributeType> {
    return {
      "oneuptime.database.server.id": data.databaseServerId.toString(),
      "oneuptime.database.server.name": data.databaseServerName,
    };
  }

  public static getAttributes(data: {
    prefixKeysWithString: string;
    items: JSONArray;
  }): Dictionary<AttributeType | Array<AttributeType>> {
    const { items } = data;
    let { prefixKeysWithString } = data;

    if (prefixKeysWithString) {
      prefixKeysWithString = `${prefixKeysWithString}.`;
    }

    const finalObj: Dictionary<AttributeType | Array<AttributeType>> = {};
    const attributes: JSONArray = items;

    if (!attributes) {
      return finalObj;
    }

    /*
     * Each key is the sender's, so each is written as the map's own key
     * (writeOwnValue): an assignment drops a key named __proto__ - a
     * string under it is ignored, and an array under it became the map's
     * prototype. The ingest services merge these maps with assignOwnValues
     * for the same reason.
     */
    for (const attribute of attributes) {
      if (!attribute["key"] || typeof attribute["key"] !== "string") {
        continue;
      }

      const keyWithPrefix: string = `${prefixKeysWithString}${attribute["key"]}`;

      const value:
        | AttributeType
        | Dictionary<AttributeType | Array<AttributeType>>
        | Array<AttributeType>
        | null = this.getAttributeValues(keyWithPrefix, attribute["value"]);

      if (value === null) {
        writeOwnValue(finalObj, keyWithPrefix, null);
        continue;
      }

      if (Array.isArray(value)) {
        writeOwnValue<AttributeType | Array<AttributeType>>(
          finalObj,
          keyWithPrefix,
          value,
        );
        continue;
      }

      if (typeof value === "object") {
        for (const [nestedKey, nestedValue] of Object.entries(
          value as Dictionary<AttributeType | Array<AttributeType>>,
        )) {
          writeOwnValue(
            finalObj,
            nestedKey,
            nestedValue as AttributeType | Array<AttributeType>,
          );
        }

        continue;
      }

      writeOwnValue(finalObj, keyWithPrefix, value as AttributeType);
    }

    return finalObj;
  }

  public static getAttributeValues(
    prefixKeysWithString: string,
    value: JSONValue,
  ):
    | AttributeType
    | Dictionary<AttributeType | Array<AttributeType>>
    | Array<AttributeType>
    | null {
    let finalObj:
      | Dictionary<AttributeType | Array<AttributeType>>
      | AttributeType
      | Array<AttributeType>
      | null = null;
    const jsonValue: JSONObject = value as JSONObject;

    if (jsonValue && typeof jsonValue === "object") {
      // Handle both camelCase (JSON encoding) and snake_case (protobuf via protobufjs)
      if (
        Object.prototype.hasOwnProperty.call(jsonValue, "stringValue") ||
        Object.prototype.hasOwnProperty.call(jsonValue, "string_value")
      ) {
        const stringValue: JSONValue =
          jsonValue["stringValue"] ?? jsonValue["string_value"];
        finalObj =
          stringValue !== undefined && stringValue !== null
            ? (stringValue as string)
            : "";
      } else if (
        Object.prototype.hasOwnProperty.call(jsonValue, "intValue") ||
        Object.prototype.hasOwnProperty.call(jsonValue, "int_value")
      ) {
        const intValue: JSONValue =
          jsonValue["intValue"] ?? jsonValue["int_value"];
        if (intValue !== undefined && intValue !== null) {
          finalObj = intValue as number;
        }
      } else if (
        Object.prototype.hasOwnProperty.call(jsonValue, "doubleValue") ||
        Object.prototype.hasOwnProperty.call(jsonValue, "double_value")
      ) {
        const doubleValue: JSONValue =
          jsonValue["doubleValue"] ?? jsonValue["double_value"];
        if (doubleValue !== undefined && doubleValue !== null) {
          finalObj = doubleValue as number;
        }
      } else if (
        Object.prototype.hasOwnProperty.call(jsonValue, "boolValue") ||
        Object.prototype.hasOwnProperty.call(jsonValue, "bool_value")
      ) {
        finalObj = (jsonValue["boolValue"] ??
          jsonValue["bool_value"]) as boolean;
      } else if (
        (jsonValue["arrayValue"] &&
          (jsonValue["arrayValue"] as JSONObject)["values"]) ||
        (jsonValue["array_value"] &&
          (jsonValue["array_value"] as JSONObject)["values"])
      ) {
        const arrayVal: JSONObject = (jsonValue["arrayValue"] ||
          jsonValue["array_value"]) as JSONObject;
        const values: JSONArray = arrayVal["values"] as JSONArray;
        finalObj = values.map((v: JSONObject) => {
          return this.getAttributeValues(
            prefixKeysWithString,
            v,
          ) as AttributeType;
        }) as Array<AttributeType>;
      } else if (
        jsonValue["mapValue"] &&
        (jsonValue["mapValue"] as JSONObject)["fields"]
      ) {
        const fields: JSONObject = (jsonValue["mapValue"] as JSONObject)[
          "fields"
        ] as JSONObject;

        const flattenedFields: Dictionary<
          AttributeType | Array<AttributeType>
        > = {};
        for (const key in fields) {
          const nestedPrefix: string = `${prefixKeysWithString}.${key}`;
          const nestedValue:
            | AttributeType
            | Dictionary<AttributeType | Array<AttributeType>>
            | Array<AttributeType>
            | null = this.getAttributeValues(nestedPrefix, fields[key]);

          if (nestedValue === null) {
            flattenedFields[nestedPrefix] = null;
            continue;
          }

          if (Array.isArray(nestedValue)) {
            flattenedFields[nestedPrefix] = nestedValue;
            continue;
          }

          if (typeof nestedValue === "object") {
            for (const [nestedKey, nestedEntry] of Object.entries(
              nestedValue as Dictionary<AttributeType | Array<AttributeType>>,
            )) {
              flattenedFields[nestedKey] = nestedEntry as
                | AttributeType
                | Array<AttributeType>;
            }

            continue;
          }

          flattenedFields[nestedPrefix] = nestedValue as AttributeType;
        }

        finalObj = flattenedFields;
      } else if (
        (jsonValue["kvlistValue"] &&
          (jsonValue["kvlistValue"] as JSONObject)["values"]) ||
        (jsonValue["kvlist_value"] &&
          (jsonValue["kvlist_value"] as JSONObject)["values"])
      ) {
        const kvlistVal: JSONObject = (jsonValue["kvlistValue"] ||
          jsonValue["kvlist_value"]) as JSONObject;
        const values: JSONArray = kvlistVal["values"] as JSONArray;
        finalObj = this.getAttributes({
          prefixKeysWithString,
          items: values,
        });
      } else if ("nullValue" in jsonValue || "null_value" in jsonValue) {
        finalObj = null;
      }
    }

    return finalObj;
  }

  public static getAttributeKeys(
    attributes:
      | Dictionary<AttributeType | Array<AttributeType> | JSONObject>
      | JSONObject
      | undefined,
  ): Array<string> {
    if (!attributes || typeof attributes !== "object") {
      return [];
    }

    return Object.keys(attributes).sort();
  }

  /*
   * OTLP scope attributes, prefixed for row storage. The three OTel ingest
   * services stamp every key of the scope envelope onto the row's attribute
   * map under a `scope.` prefix. The scope object is invariant for every
   * record/span/datapoint inside its scopeLogs/scopeSpans/scopeMetrics
   * envelope, so callers build this map ONCE per scope and merge it per row
   * — instead of re-deriving the prefixed key strings for every row, which
   * was a visible per-record cost on large batches.
   *
   * A missing/empty scope returns an empty map, which merges to a no-op —
   * exactly what the previous inline `if (scope && keys.length > 0)` guard
   * produced.
   */
  public static getPrefixedScopeAttributes(
    scope: JSONObject | undefined | null,
  ): Dictionary<AttributeType | Array<AttributeType>> {
    const prefixedScopeAttributes: Dictionary<
      AttributeType | Array<AttributeType>
    > = {};

    if (!scope || typeof scope !== "object") {
      return prefixedScopeAttributes;
    }

    for (const key of Object.keys(scope)) {
      prefixedScopeAttributes[`scope.${key}`] = scope[key] as AttributeType;
    }

    return prefixedScopeAttributes;
  }

  /*
   * Sorted attribute-key union for rows whose attribute map is "large
   * invariant base + few per-row keys" (metric datapoints). Produces exactly
   * `Object.keys(mergedAttributes).sort()` — same elements, same order —
   * without re-sorting the full key set per row:
   *
   *   - `sortedBaseAttributeKeys` is the base map's key list, sorted once by
   *     the caller (per metric, not per datapoint);
   *   - `additionalAttributeKeys` is the per-row key list (typically 0-5
   *     keys), sorted here at its own tiny cost;
   *   - a linear two-pointer merge then yields the sorted, de-duplicated
   *     union.
   *
   * Order equivalence holds because Array.prototype.sort's default
   * comparator orders strings by UTF-16 code units, and the `<` / `>`
   * relational operators used in the merge apply the same code-unit
   * comparison — so merging two lists sorted by that comparator gives the
   * same sequence a full sort of the union would.
   *
   * Precondition: each input list is duplicate-free (both come from
   * Object.keys, whose output cannot repeat a key). Duplicates ACROSS the
   * two lists (a per-row key overriding a base key) collapse to one entry,
   * matching Object.keys on the merged map.
   */
  public static mergeAttributeKeysWithSortedBase(data: {
    sortedBaseAttributeKeys: Array<string>;
    additionalAttributeKeys: Array<string>;
  }): Array<string> {
    const { sortedBaseAttributeKeys, additionalAttributeKeys } = data;

    /*
     * Always return a fresh array: rows must never share an attributeKeys
     * reference, because downstream pipeline rules replace a row's key list
     * independently of its siblings.
     */
    if (additionalAttributeKeys.length === 0) {
      return sortedBaseAttributeKeys.slice();
    }

    const sortedAdditionalKeys: Array<string> = additionalAttributeKeys
      .slice()
      .sort();

    const mergedKeys: Array<string> = [];
    let baseIndex: number = 0;
    let additionalIndex: number = 0;

    while (
      baseIndex < sortedBaseAttributeKeys.length &&
      additionalIndex < sortedAdditionalKeys.length
    ) {
      const baseKey: string = sortedBaseAttributeKeys[baseIndex]!;
      const additionalKey: string = sortedAdditionalKeys[additionalIndex]!;

      if (baseKey < additionalKey) {
        mergedKeys.push(baseKey);
        baseIndex++;
      } else if (baseKey > additionalKey) {
        mergedKeys.push(additionalKey);
        additionalIndex++;
      } else {
        // Same key in base and per-row attributes — the map holds it once.
        mergedKeys.push(baseKey);
        baseIndex++;
        additionalIndex++;
      }
    }

    while (baseIndex < sortedBaseAttributeKeys.length) {
      mergedKeys.push(sortedBaseAttributeKeys[baseIndex]!);
      baseIndex++;
    }

    while (additionalIndex < sortedAdditionalKeys.length) {
      mergedKeys.push(sortedAdditionalKeys[additionalIndex]!);
      additionalIndex++;
    }

    return mergedKeys;
  }
}
