import AnalyticsBaseModel from "./AnalyticsBaseModel/AnalyticsBaseModel";
import Route from "../../Types/API/Route";
import AnalyticsTableEngine from "../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import { retentionTtlRoundedUpToEventDay } from "../../Types/AnalyticsDatabase/RetentionTtl";
import { attributeValuesSkipIndex } from "../../Types/AnalyticsDatabase/AttributeValueIndex";
import { attributeMapKeysSkipIndex } from "../../Types/AnalyticsDatabase/AttributeMapKeysIndex";
import { arrivalSecondsSkipIndex } from "../../Types/AnalyticsDatabase/ArrivalIndex";
import AnalyticsTableColumn, {
  SkipIndexType,
} from "../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { mapKeysDefaultExpression } from "../../Types/AnalyticsDatabase/MapKeysColumn";
import OperationalResource from "../../Types/Database/AccessControl/OperationalResource";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import Service from "../DatabaseModels/Service";
import ServiceType from "../../Types/Telemetry/ServiceType";
import { IS_ENTRY_SPAN_DEFAULT_EXPRESSION } from "../../Utils/Telemetry/EntrySpan";

export enum SpanKind {
  Server = "SPAN_KIND_SERVER",
  Client = "SPAN_KIND_CLIENT",
  Producer = "SPAN_KIND_PRODUCER",
  Consumer = "SPAN_KIND_CONSUMER",
  Internal = "SPAN_KIND_INTERNAL",
}

export enum SpanEventType {
  Exception = "exception",
  /*
   * A failure that is deliberately NOT an Issue: invalid input we rejected, a
   * credential we refused, a plan limit we enforced. Emitted by
   * Telemetry.recordExceptionOnSpan for the user-error and expected-denial
   * fault domains.
   *
   * The name is the whole mechanism. Trace ingest builds an ExceptionInstance
   * row and a TelemetryException group for every event named "exception" and
   * nothing else, so an event under this name is still stored in the span's
   * `events` column and still rendered in the Traces UI — it simply never
   * becomes an Issue. Its attributes are `error.*`, never `exception.*`, so
   * the log-derived exception path cannot resurrect it either.
   */
  Fault = "fault",
  Event = "event",
}

export enum SpanStatus {
  Unset = 0,
  Ok = 1,
  Error = 2,
}

export interface SpanEvent {
  name: string;
  time: Date;
  timeUnixNano: number;
  attributes: JSONObject;
}

export interface SpanLink {
  traceId: string;
  spanId: string;
  attributes?: JSONObject;
}

@OperationalResource()
@OwnedThrough("primaryEntityId", Service, { includeProjectScope: true })
export default class Span extends AnalyticsBaseModel {
  public constructor() {
    const projectIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "projectId",
      title: "Project ID",
      description: "ID of project",
      required: true,
      type: TableColumnType.ObjectID,
      isTenantId: true,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const primaryEntityIdColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "primaryEntityId",
        title: "Service ID",
        description:
          "ID of the resource the span belongs to (Service / Host / DockerHost / KubernetesCluster / Monitor — disambiguated by primaryEntityType)",
        required: true,
        type: TableColumnType.ObjectID,
        accessControl: {
          read: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.Viewer,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.TelemetryViewer,
            Permission.ReadTelemetryServiceTraces,
          ],
          create: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.CreateTelemetryServiceTraces,
          ],
          update: [],
        },
      });

    const primaryEntityTypeColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "primaryEntityType",
        isLowCardinality: true,
        title: "Service Type",
        description:
          "Discriminator for primaryEntityId — tells the read side which resource table to dispatch to",
        required: false,
        type: TableColumnType.Text,
        skipIndex: {
          name: "idx_service_type",
          type: SkipIndexType.Set,
          params: [10],
          granularity: 4,
        },
        accessControl: {
          read: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.Viewer,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.TelemetryViewer,
            Permission.ReadTelemetryServiceTraces,
          ],
          create: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.CreateTelemetryServiceTraces,
          ],
          update: [],
        },
      });

    const startTimeColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "startTime",
      codec: [{ codec: "DoubleDelta" }, { codec: "ZSTD", level: 1 }],
      title: "Start Time",
      description: "When did the span start?",
      required: true,
      type: TableColumnType.DateTime64,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const endTimeColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "endTime",
      /*
       * Plain ZSTD, deliberately NOT DoubleDelta: rows sort by startTime,
       * so consecutive endTime deltas jump with span duration and the
       * double-delta transform inflates instead of shrinking (measured
       * ~2.9x vs ~4-6x for plain ZSTD on endTimeUnixNano, same data).
       */
      codec: { codec: "ZSTD", level: 1 },
      title: "End Time",
      description: "When did the span end?",
      required: true,
      type: TableColumnType.DateTime64,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const startTimeUnixNanoColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "startTimeUnixNano",
        title: "Start Time in Unix Nano",
        description: "When did the span start?",
        required: true,
        type: TableColumnType.UInt64,
        codec: [{ codec: "DoubleDelta" }, { codec: "ZSTD", level: 1 }],
        accessControl: {
          read: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.Viewer,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.TelemetryViewer,
            Permission.ReadTelemetryServiceTraces,
          ],
          create: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.CreateTelemetryServiceTraces,
          ],
          update: [],
        },
      });

    const durationUnixNanoColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "durationUnixNano",
        title: "Duration in Unix Nano",
        description: "How long did the span last?",
        required: true,
        /*
         * Kept as LongNumber (Int128): it is aggregated as
         * AggregateFunction(avg, Int128) in proj_agg_by_service, which
         * ClickHouse cannot convert to UInt64 in place.
         */
        type: TableColumnType.LongNumber,
        codec: { codec: "ZSTD", level: 1 },
        accessControl: {
          read: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.Viewer,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.TelemetryViewer,
            Permission.ReadTelemetryServiceTraces,
          ],
          create: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.CreateTelemetryServiceTraces,
          ],
          update: [],
        },
      });

    const endTimeUnixNanoColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "endTimeUnixNano",
        title: "End Time",
        description: "When did the span end?",
        required: true,
        type: TableColumnType.UInt64,
        /*
         * Plain ZSTD, deliberately NOT DoubleDelta: rows sort by
         * startTime, so endTime deltas jump with span duration and
         * double-delta inflates (measured compression ratio ~2.9 with
         * DoubleDelta vs ~4-6x plain ZSTD).
         */
        codec: { codec: "ZSTD", level: 1 },
        accessControl: {
          read: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.Viewer,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.TelemetryViewer,
            Permission.ReadTelemetryServiceTraces,
          ],
          create: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.ProjectMember,
            Permission.TelemetryAdmin,
            Permission.TelemetryMember,
            Permission.CreateTelemetryServiceTraces,
          ],
          update: [],
        },
      });

    const traceIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "traceId",
      title: "Trace ID",
      description: "ID of the trace",
      required: true,
      type: TableColumnType.Text,
      codec: { codec: "ZSTD", level: 1 },
      skipIndex: {
        name: "idx_trace_id",
        type: SkipIndexType.BloomFilter,
        params: [0.01],
        granularity: 1,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const spanIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "spanId",
      title: "Span ID",
      description: "ID of the span",
      required: true,
      type: TableColumnType.Text,
      codec: { codec: "ZSTD", level: 1 },
      skipIndex: {
        name: "idx_span_id",
        type: SkipIndexType.BloomFilter,
        params: [0.01],
        granularity: 1,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    /*
     * Session replay correlation key. Holds the RumSession `sessionId`
     * that produced this span, or '' when the span came from a backend
     * with no browser session in context.
     *
     * Non-Nullable String with a '' type default, exactly like the scalar
     * entity-key columns below: spans written before this column existed
     * read '' and there is deliberately no backfill. Nullable is not an
     * option because StatementGenerator has to assumeNotNull-wrap Nullable
     * columns for skip indexes, and a column added by reconciliation can
     * never join the sort key anyway, so the bloom filter is the only
     * pruning this predicate will ever get.
     */
    const sessionIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "sessionId",
      title: "Session ID",
      description:
        "Session replay session ID that produced this span; '' when the span has no browser session in context.",
      required: true,
      defaultValue: "",
      type: TableColumnType.Text,
      codec: { codec: "ZSTD", level: 1 },
      skipIndex: {
        name: "idx_session_id",
        type: SkipIndexType.BloomFilter,
        params: [0.01],
        granularity: 1,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const parentSpanIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "parentSpanId",
      title: "Parent Span ID",
      description: "ID of the parent span",
      required: false,
      type: TableColumnType.Text,
      codec: { codec: "ZSTD", level: 1 },
      skipIndex: {
        name: "idx_parent_span_id",
        type: SkipIndexType.BloomFilter,
        params: [0.01],
        granularity: 1,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const traceStateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "traceState",
      title: "Trace State",
      description: "Trace State",
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const attributesColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "attributes",
      codec: { codec: "ZSTD", level: 3 },
      title: "Attributes",
      description: "Attributes",
      required: true,
      defaultValue: {},
      type: TableColumnType.MapStringString,
      mapKeysColumn: "attributeKeys",
      /*
       * A bloom filter over every attribute VALUE, for the same reason as
       * Log's: a trace search for one value (`@http.route:/orders`, a
       * clicked facet chip) skips the granules that hold no such value
       * instead of decompressing the whole map for every span in the time
       * range. See AttributeValueIndex.
       */
      skipIndex: attributeValuesSkipIndex(),
      /*
       * A bloom filter over the map's own keys, beside idx_attribute_keys
       * until attributeKeys is dropped (AttributeMapKeysIndex, #12623).
       */
      additionalSkipIndexes: [attributeMapKeysSkipIndex()],
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const attributeKeysColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "attributeKeys",
      codec: { codec: "ZSTD", level: 3 },
      title: "Attribute Keys",
      description: "Attribute keys extracted from attributes",
      required: true,
      defaultValue: [],
      defaultExpression: mapKeysDefaultExpression("attributes"),
      type: TableColumnType.ArrayText,
      skipIndex: {
        name: "idx_attribute_keys",
        type: SkipIndexType.BloomFilter,
        params: [0.01],
        granularity: 1,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const entityKeysColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "entityKeys",
      codec: { codec: "ZSTD", level: 3 },
      title: "Entity Keys",
      description:
        "Stable keys of every OpenTelemetry entity (service, host, k8s.pod, container, ...) this signal belongs to. A superset that includes the primary entity. Enables cross-cutting membership queries via has(entityKeys, :key).",
      required: true,
      defaultValue: [],
      type: TableColumnType.ArrayText,
      skipIndex: {
        name: "idx_entity_keys",
        type: SkipIndexType.BloomFilter,
        params: [0.01],
        granularity: 1,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    /*
     * Scalar per-entity-type key columns — denormalized single-value
     * siblings of `entityKeys`. Each holds the 16-hex key (see
     * Common/Utils/Telemetry/EntityKey) of the row's entity of that type,
     * or '' when the resource carries no such entity (non-Nullable String,
     * so old rows read the type default ''). Unlike the array column, a
     * scalar equality predicate is usable as an MV/sort key and gets a
     * cheaper bloom-filter probe; only the high-traffic keys
     * (service/host/k8s.pod) carry skip indexes. Stamped at ingest by the
     * same extractor that fills `entityKeys`; never part of identity.
     */
    const scalarEntityKeyColumns: Array<AnalyticsTableColumn> = [
      {
        key: "serviceEntityKey",
        title: "Service Entity Key",
        indexName: "idx_service_entity_key",
      },
      {
        key: "hostEntityKey",
        title: "Host Entity Key",
        indexName: "idx_host_entity_key",
      },
      {
        key: "k8sPodEntityKey",
        title: "Kubernetes Pod Entity Key",
        indexName: "idx_k8s_pod_entity_key",
      },
      { key: "k8sNodeEntityKey", title: "Kubernetes Node Entity Key" },
      { key: "k8sClusterEntityKey", title: "Kubernetes Cluster Entity Key" },
      { key: "containerEntityKey", title: "Container Entity Key" },
    ].map(
      (def: {
        key: string;
        title: string;
        indexName?: string | undefined;
      }): AnalyticsTableColumn => {
        return new AnalyticsTableColumn({
          key: def.key,
          title: def.title,
          description:
            "Scalar entity key for this entity type (see entityKeys); '' when the resource has no entity of this type.",
          required: true,
          defaultValue: "",
          type: TableColumnType.Text,
          codec: { codec: "ZSTD", level: 1 },
          skipIndex: def.indexName
            ? {
                name: def.indexName,
                type: SkipIndexType.BloomFilter,
                params: [0.01],
                granularity: 1,
              }
            : undefined,
          accessControl: entityKeysColumn.accessControl,
        });
      },
    );

    const eventsColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "events",
      title: "Events",
      description: "Span Events",
      required: true,
      defaultValue: [],
      type: TableColumnType.JSONArray,
      codec: { codec: "ZSTD", level: 3 },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const linksColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "links",
      title: "Links",
      description: "Span Links",
      required: true,
      defaultValue: [],
      type: TableColumnType.JSON,
      codec: { codec: "ZSTD", level: 3 },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const statusCodeColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "statusCode",
      title: "Status Code",
      description: "Status Code",
      required: false,
      type: TableColumnType.Number,
      skipIndex: {
        name: "idx_status_code",
        type: SkipIndexType.Set,
        params: [5],
        granularity: 4,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const statusMessageColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "statusMessage",
      title: "Status Message",
      description: "Status Message",
      required: false,
      type: TableColumnType.Text,
      codec: { codec: "ZSTD", level: 1 },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const nameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "name",
      codec: { codec: "ZSTD", level: 3 },
      title: "Name",
      description: "Name of the span",
      required: false,
      type: TableColumnType.Text,
      skipIndex: {
        name: "idx_name",
        type: SkipIndexType.TokenBF,
        params: [10240, 3, 0],
        granularity: 4,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const kindColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "kind",
      isLowCardinality: true,
      title: "Kind",
      description: "Kind of the span",
      required: false,
      type: TableColumnType.Text,
      skipIndex: {
        name: "idx_kind",
        type: SkipIndexType.Set,
        params: [5],
        granularity: 4,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const hasExceptionColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "hasException",
      title: "Has Exception",
      description:
        "Whether this span contains an exception event, populated at ingest time for fast error filtering",
      required: true,
      defaultValue: false,
      type: TableColumnType.Boolean,
      skipIndex: {
        name: "idx_has_exception",
        type: SkipIndexType.Set,
        params: [2],
        granularity: 4,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    const isRootSpanColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "isRootSpan",
      title: "Is Root Span",
      description:
        "Whether this span is a root span (has no parent), populated at ingest time for fast root-only filtering",
      required: true,
      defaultValue: false,
      type: TableColumnType.Boolean,
      skipIndex: {
        name: "idx_is_root_span",
        type: SkipIndexType.Set,
        params: [2],
        granularity: 4,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    /*
     * Where work enters a service: a root span, or a SERVER or CONSUMER span
     * whatever its parent (Utils/Telemetry/EntrySpan says why). The traces
     * explorer lists these by default - a downstream service behind a gateway
     * or a queue never owns a trace root, so a root-only list would hide all
     * of its requests, while every span buries them under database calls and
     * internal steps.
     *
     * Written at ingest. Rows stored before the column existed read its
     * DEFAULT expression, computed from their own isRootSpan and kind, so
     * they filter the same with no backfill.
     */
    const isEntrySpanColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "isEntrySpan",
      title: "Is Entry Span",
      description:
        "Whether work enters a service at this span (a root span, or a SERVER or CONSUMER span), populated at ingest time for fast entry-span filtering",
      required: true,
      defaultValue: false,
      defaultExpression: IS_ENTRY_SPAN_DEFAULT_EXPRESSION,
      type: TableColumnType.Boolean,
      skipIndex: {
        name: "idx_is_entry_span",
        type: SkipIndexType.Set,
        params: [2],
        granularity: 4,
      },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [],
      },
    });

    /*
     * First-class LLM / GenAI / AI-agent columns. Denormalized at ingest from
     * gen_ai.* (and OpenLLMetry/OpenInference) span attributes so LLM calls can
     * be listed, filtered, and aggregated (tokens/cost/latency) cheaply without
     * scanning the attributes map. See Common/Server/Utils/Telemetry/LlmSpan.ts.
     */
    const llmColumnAccessControl: {
      read: Array<Permission>;
      create: Array<Permission>;
      update: Array<Permission>;
    } = {
      read: [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.ProjectMember,
        Permission.Viewer,
        Permission.TelemetryAdmin,
        Permission.TelemetryMember,
        Permission.TelemetryViewer,
        Permission.ReadTelemetryServiceTraces,
      ],
      create: [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.ProjectMember,
        Permission.TelemetryAdmin,
        Permission.TelemetryMember,
        Permission.CreateTelemetryServiceTraces,
      ],
      update: [],
    };

    const isLlmSpanColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "isLlmSpan",
      title: "Is LLM Span",
      description:
        "Whether this span is an LLM / GenAI / AI-agent operation, populated at ingest time for fast filtering of AI calls",
      required: true,
      defaultValue: false,
      type: TableColumnType.Boolean,
      skipIndex: {
        name: "idx_is_llm_span",
        type: SkipIndexType.Set,
        params: [2],
        granularity: 4,
      },
      accessControl: llmColumnAccessControl,
    });

    const llmSystemColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmSystem",
      isLowCardinality: true,
      title: "LLM System",
      description:
        "GenAI provider / system, e.g. openai, anthropic, aws.bedrock (gen_ai.system)",
      required: false,
      type: TableColumnType.Text,
      skipIndex: {
        name: "idx_llm_system",
        type: SkipIndexType.Set,
        params: [100],
        granularity: 4,
      },
      accessControl: llmColumnAccessControl,
    });

    const llmOperationColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmOperation",
      isLowCardinality: true,
      title: "LLM Operation",
      description:
        "GenAI operation, e.g. chat, embeddings, execute_tool, invoke_agent (gen_ai.operation.name)",
      required: false,
      type: TableColumnType.Text,
      skipIndex: {
        name: "idx_llm_operation",
        type: SkipIndexType.Set,
        params: [100],
        granularity: 4,
      },
      accessControl: llmColumnAccessControl,
    });

    const llmRequestModelColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "llmRequestModel",
        isLowCardinality: true,
        title: "LLM Request Model",
        description: "Model requested by the caller (gen_ai.request.model)",
        required: false,
        type: TableColumnType.Text,
        skipIndex: {
          name: "idx_llm_request_model",
          type: SkipIndexType.Set,
          params: [1000],
          granularity: 4,
        },
        accessControl: llmColumnAccessControl,
      });

    const llmResponseModelColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "llmResponseModel",
        isLowCardinality: true,
        title: "LLM Response Model",
        description:
          "Model the provider actually served (gen_ai.response.model)",
        required: false,
        type: TableColumnType.Text,
        accessControl: llmColumnAccessControl,
      });

    const llmAgentNameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmAgentName",
      codec: { codec: "ZSTD", level: 1 },
      title: "LLM Agent Name",
      description:
        "Name of the agent for agent-framework spans (gen_ai.agent.name)",
      required: false,
      type: TableColumnType.Text,
      accessControl: llmColumnAccessControl,
    });

    const llmToolNameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmToolName",
      codec: { codec: "ZSTD", level: 1 },
      title: "LLM Tool Name",
      description:
        "Name of the tool invoked for tool-call spans (gen_ai.tool.name)",
      required: false,
      type: TableColumnType.Text,
      accessControl: llmColumnAccessControl,
    });

    const llmInputTokensColumn: AnalyticsTableColumn = new AnalyticsTableColumn(
      {
        key: "llmInputTokens",
        title: "LLM Input Tokens",
        description: "Input/prompt token count (gen_ai.usage.input_tokens)",
        required: true,
        defaultValue: 0,
        type: TableColumnType.Number,
        accessControl: llmColumnAccessControl,
      },
    );

    const llmOutputTokensColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "llmOutputTokens",
        title: "LLM Output Tokens",
        description:
          "Output/completion token count (gen_ai.usage.output_tokens)",
        required: true,
        defaultValue: 0,
        type: TableColumnType.Number,
        accessControl: llmColumnAccessControl,
      });

    const llmTotalTokensColumn: AnalyticsTableColumn = new AnalyticsTableColumn(
      {
        key: "llmTotalTokens",
        title: "LLM Total Tokens",
        description:
          "Total token count (gen_ai.usage.total_tokens, or input + output)",
        required: true,
        defaultValue: 0,
        type: TableColumnType.Number,
        accessControl: llmColumnAccessControl,
      },
    );

    const llmCostColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmCost",
      title: "LLM Cost (USD)",
      description:
        "Cost of this LLM call in USD. The instrumentation-reported cost (gen_ai.usage.cost) when present; otherwise estimated at ingest from token counts and the built-in model price catalog (Common/Types/Telemetry/LlmCostCatalog.ts). 0 when neither is available.",
      required: true,
      defaultValue: 0,
      /*
       * Decimal (ClickHouse Double) — cost is fractional; an Int column would
       * reject the fractional JSONEachRow value and poison the whole batch.
       */
      type: TableColumnType.Decimal,
      accessControl: llmColumnAccessControl,
    });

    const llmConversationIdColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "llmConversationId",
        title: "LLM Conversation ID",
        description:
          "Conversation / session id that groups the LLM calls of one user interaction across traces (gen_ai.conversation.id, session.id); '' when the instrumentation reports none.",
        required: true,
        defaultValue: "",
        type: TableColumnType.Text,
        codec: { codec: "ZSTD", level: 1 },
        skipIndex: {
          name: "idx_llm_conversation_id",
          type: SkipIndexType.BloomFilter,
          params: [0.01],
          granularity: 1,
        },
        accessControl: llmColumnAccessControl,
      });

    /*
     * Employee identity columns. Denormalized at ingest from the OTel general
     * semantic-convention identity attributes (user.id / user.email / team.id)
     * and the gateway + coding-agent fallbacks — see
     * LlmUserIdAttributeKeys in Common/Types/Telemetry/LlmConventions.ts.
     *
     * These answer the question the trace-only LLM feature could not: which
     * PERSON, and which cost centre, does this spend belong to. They are
     * populated only on LLM spans (the extractor gates them on isLlmSpan), so
     * the RUM and HTTP fleet — which also carries user.id — pays nothing for
     * them.
     *
     * They hold real identifying data, so TraceScrubRuleService.scrubSpan
     * applies the project's Attributes-scoped scrub rules to them just as it
     * does to the attribute they were derived from.
     */
    const llmUserIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmUserId",
      isLowCardinality: true,
      title: "LLM User ID",
      description:
        "Id of the employee / internal actor who made this LLM call (user.id, enduser.id, or the gateway / coding-agent equivalent). NOT the caller's own downstream customer — that identity is deliberately never mapped here. '' when the instrumentation reports none.",
      required: false,
      type: TableColumnType.Text,
      /*
       * Set index sized like idx_llm_request_model: a project's employee
       * roster is in the hundreds-to-low-thousands, so 1000 distinct values
       * per granule keeps the index useful for the "one person's spend"
       * query without degenerating into a per-granule scan.
       */
      skipIndex: {
        name: "idx_llm_user_id",
        type: SkipIndexType.Set,
        params: [1000],
        granularity: 4,
      },
      accessControl: llmColumnAccessControl,
    });

    const llmUserEmailColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmUserEmail",
      isLowCardinality: true,
      title: "LLM User Email",
      description:
        "Email of the employee / internal actor who made this LLM call (user.email, emitted natively by Claude Code, Gemini CLI and Codex). Subject to the project's Attributes-scoped trace scrub rules. '' when the instrumentation reports none.",
      required: false,
      type: TableColumnType.Text,
      // Same sizing rationale as idx_llm_user_id — one row per employee.
      skipIndex: {
        name: "idx_llm_user_email",
        type: SkipIndexType.Set,
        params: [1000],
        granularity: 4,
      },
      accessControl: llmColumnAccessControl,
    });

    const llmTeamColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmTeam",
      isLowCardinality: true,
      title: "LLM Team",
      description:
        "Team / cost centre the LLM spend charges to (team.id, cost_center, department — conventionally set via OTEL_RESOURCE_ATTRIBUTES). '' when none is reported.",
      required: false,
      type: TableColumnType.Text,
      /*
       * No skip index, mirroring llmResponseModel. Teams number in the tens:
       * a Set index would match nearly every granule and cost more to read
       * than the filter it saves, and the LowCardinality dictionary already
       * makes the column cheap to scan.
       */
      accessControl: llmColumnAccessControl,
    });

    /*
     * What the call did and what went wrong with its answer, decided once at
     * ingest (Common/Types/Telemetry/LlmCallKind.ts and LlmAnswerIssue.ts) so
     * the conversation list, the AI / LLM monitor and the calls list filter
     * on a column instead of re-reading the content of every call. Spans
     * ingested before these columns existed read "" and [] - their failures
     * still show through statusCode.
     */
    const llmCallKindColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmCallKind",
      isLowCardinality: true,
      title: "LLM Call Kind",
      description:
        "What the AI call did: answer (a model generating a response), agent, tool, embedding, retrieval or other. '' on calls ingested before this column existed.",
      required: true,
      defaultValue: "",
      type: TableColumnType.Text,
      accessControl: llmColumnAccessControl,
    });

    const llmIssuesColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "llmIssues",
      title: "LLM Answer Issues",
      description:
        "What went wrong with the AI call's answer: failed, refused, cut_off, empty or flagged (by an evaluation the app sent). Empty when nothing did.",
      required: true,
      defaultValue: [],
      type: TableColumnType.ArrayText,
      codec: { codec: "ZSTD", level: 1 },
      accessControl: llmColumnAccessControl,
    });

    /*
     * The person's newest message in the call, cut short. It is content, so
     * it is written AFTER the project's scrub rules and pipelines ran over
     * the attributes it is read from (OtelTracesIngestService) and carries
     * their redactions; it is read under the same permissions as the
     * attributes themselves.
     */
    const llmUserMessagePreviewColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "llmUserMessagePreview",
        title: "LLM User Message Preview",
        description:
          "The first 300 characters of the newest message the person sent in this AI call, read after the project's scrub rules, so conversations can be listed under and searched by what was asked. '' when the prompt was not recorded.",
        required: true,
        defaultValue: "",
        type: TableColumnType.Text,
        codec: { codec: "ZSTD", level: 3 },
        accessControl: llmColumnAccessControl,
      });

    const retentionDateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "retentionDate",
      codec: [{ codec: "DoubleDelta" }, { codec: "ZSTD", level: 1 }],
      title: "Retention Date",
      description:
        "Date after which this row is eligible for TTL deletion: when the row was written (createdAt) plus the retention its resource keeps traces of its status for. Set by the server, on ingest and on create.",
      required: true,
      type: TableColumnType.Date,
      defaultValue: undefined,
    });

    super({
      tableName: AnalyticsTableName.Span,
      tableEngine: AnalyticsTableEngine.MergeTree,
      singularName: "Span",
      pluralName: "Spans",
      crudApiPath: new Route("/span"),
      enableMCP: true,
      enableDocumentation: true,
      tableDescription:
        "OpenTelemetry distributed-tracing spans. Each span is one operation within a trace; query and aggregate them to analyze latency and errors.",
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.Viewer,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadTelemetryServiceTraces,
        ],
        create: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.CreateTelemetryServiceTraces,
        ],
        update: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.EditTelemetryServiceTraces,
        ],
        delete: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.DeleteTelemetryServiceTraces,
        ],
      },
      tableColumns: [
        projectIdColumn,
        primaryEntityIdColumn,
        primaryEntityTypeColumn,
        startTimeColumn,
        endTimeColumn,
        startTimeUnixNanoColumn,
        durationUnixNanoColumn,
        endTimeUnixNanoColumn,
        traceIdColumn,
        spanIdColumn,
        sessionIdColumn,
        parentSpanIdColumn,
        traceStateColumn,
        attributesColumn,
        attributeKeysColumn,
        entityKeysColumn,
        ...scalarEntityKeyColumns,
        eventsColumn,
        linksColumn,
        statusCodeColumn,
        statusMessageColumn,
        nameColumn,
        kindColumn,
        hasExceptionColumn,
        isRootSpanColumn,
        isEntrySpanColumn,
        isLlmSpanColumn,
        llmSystemColumn,
        llmOperationColumn,
        llmRequestModelColumn,
        llmResponseModelColumn,
        llmAgentNameColumn,
        llmToolNameColumn,
        llmInputTokensColumn,
        llmOutputTokensColumn,
        llmTotalTokensColumn,
        llmCostColumn,
        llmConversationIdColumn,
        llmUserIdColumn,
        llmUserEmailColumn,
        llmTeamColumn,
        llmCallKindColumn,
        llmIssuesColumn,
        llmUserMessagePreviewColumn,
        retentionDateColumn,
      ],
      projections: [
        {
          name: "proj_agg_by_service",
          query:
            "SELECT projectId, primaryEntityId, toStartOfMinute(startTime) AS minute, count() AS cnt, avg(durationUnixNano) AS avg_duration, quantile(0.99)(durationUnixNano) AS p99_duration GROUP BY projectId, primaryEntityId, minute",
        },
        /*
         * No proj_trace_by_id (#12231): no read of a trace could use it, as
         * each reads more than its 10 columns and is held to retentionDate.
         * A trace's spans are found through idx_trace_id.
         * DropTraceByIdAndExceptionGroupProjections drops it where it was built.
         */
        {
          /*
           * v2 adds `isEntrySpan` and `hasException` to the minute histogram
           * projection so the default Traces Explorer load (`entryOnly: true`),
           * the "Has Exception" sidebar facet, and projection-backed explorer
           * counts are served from the pre-aggregated projection instead of
           * full-scanning raw SpanItemV3 rows. Named `_v2` because boot
           * schema-sync (TableManegement.reconcileProjections) checks
           * projection existence by name only: a new name self-heals onto
           * existing upgraded clusters via ADD PROJECTION + async MATERIALIZE.
           */
          name: "proj_hist_by_minute_v2",
          query:
            "SELECT projectId, toStartOfMinute(startTime) AS minute, primaryEntityId, statusCode, isRootSpan, isEntrySpan, hasException, count() AS cnt GROUP BY projectId, minute, primaryEntityId, statusCode, isRootSpan, isEntrySpan, hasException",
        },
      ],
      sortKeys: ["projectId", "startTime", "primaryEntityId", "traceId"],
      primaryKeys: ["projectId", "startTime", "primaryEntityId", "traceId"],
      partitionKey: "toYYYYMMDD(startTime)",
      /*
       * Shard by traceId: high-cardinality so a big project spreads evenly, and
       * it keeps every span of a trace on one shard for a fast single-trace view.
       */
      shardingKey: "cityHash64(traceId)",
      /*
       * No ttl_only_drop_parts, as on Log and Metric: a day of spans mixes
       * retentions. Each span's retentionDate is stamped at ingest from its
       * service's retention and, on top of that, its status's
       * (`traces.byStatus`), and one day holds every project's spans. With
       * the setting a part goes only once EVERY row in it has expired, so
       * one service kept 90 days, or errors kept longer than the rest, held
       * every span of the day on disk for as long (#12219).
       */
      tableSettings: "non_replicated_deduplication_window = 10000",
      /*
       * Rows expire one at a time, rounded up to the midnight after their
       * retentionDate and lined up with their partition's day
       * (`startTime`): a day's spans of one retention go together, the last
       * ones as a free part drop. See RetentionTtl.
       */
      ttlExpression: retentionTtlRoundedUpToEventDay("startTime"),
      defaultSortColumn: "startTime",
      /*
       * The seconds each granule's spans arrived in (ArrivalIndex): the
       * trace scan of "Your OneUptime data" reads, every minute, the spans
       * that arrived since its last turn, whenever they started (#12358).
       */
      createdAtSkipIndex: arrivalSecondsSkipIndex(),
    });
  }

  public get startTimeUnixNano(): number | undefined {
    return this.getColumnValue("startTimeUnixNano") as number | undefined;
  }

  public set startTimeUnixNano(v: number | undefined) {
    this.setColumnValue("startTimeUnixNano", v);
  }

  public get durationUnixNano(): number | undefined {
    return this.getColumnValue("durationUnixNano") as number | undefined;
  }

  public set durationUnixNano(v: number | undefined) {
    this.setColumnValue("durationUnixNano", v);
  }

  public get endTimeUnixNano(): number | undefined {
    return this.getColumnValue("endTimeUnixNano") as number | undefined;
  }

  public set endTimeUnixNano(v: number | undefined) {
    this.setColumnValue("endTimeUnixNano", v);
  }

  public get name(): string | undefined {
    return this.getColumnValue("name") as string | undefined;
  }

  public set name(v: string | undefined) {
    this.setColumnValue("name", v);
  }

  public get kind(): SpanKind | undefined {
    return this.getColumnValue("kind") as SpanKind | undefined;
  }

  public set kind(v: SpanKind | undefined) {
    this.setColumnValue("kind", v);
  }

  public get projectId(): ObjectID | undefined {
    return this.getColumnValue("projectId") as ObjectID | undefined;
  }

  public set projectId(v: ObjectID | undefined) {
    this.setColumnValue("projectId", v);
  }

  public get primaryEntityId(): ObjectID | undefined {
    return this.getColumnValue("primaryEntityId") as ObjectID | undefined;
  }

  public set primaryEntityId(v: ObjectID | undefined) {
    this.setColumnValue("primaryEntityId", v);
  }

  public get primaryEntityType(): ServiceType | undefined {
    return this.getColumnValue("primaryEntityType") as ServiceType | undefined;
  }

  public set primaryEntityType(v: ServiceType | undefined) {
    this.setColumnValue("primaryEntityType", v);
  }

  public get startTime(): Date | undefined {
    return this.getColumnValue("startTime") as Date | undefined;
  }

  public set startTime(v: Date | undefined) {
    this.setColumnValue("startTime", v);
  }

  public get endTime(): Date | undefined {
    return this.getColumnValue("endTime") as Date | undefined;
  }

  public set endTime(v: Date | undefined) {
    this.setColumnValue("endTime", v);
  }

  public get traceId(): string | undefined {
    return this.getColumnValue("traceId") as string | undefined;
  }

  public set traceId(v: string | undefined) {
    this.setColumnValue("traceId", v);
  }

  public get spanId(): string | undefined {
    return this.getColumnValue("spanId") as string | undefined;
  }

  public set spanId(v: string | undefined) {
    this.setColumnValue("spanId", v);
  }

  public get sessionId(): string | undefined {
    return this.getColumnValue("sessionId") as string | undefined;
  }

  public set sessionId(v: string | undefined) {
    this.setColumnValue("sessionId", v);
  }

  public get parentSpanId(): string | undefined {
    return this.getColumnValue("parentSpanId") as string | undefined;
  }

  public set parentSpanId(v: string | undefined) {
    this.setColumnValue("parentSpanId", v);
  }

  public get traceState(): string | undefined {
    return this.getColumnValue("traceState") as string | undefined;
  }

  public set traceState(v: string | undefined) {
    this.setColumnValue("traceState", v);
  }

  public get attributes(): JSONObject | undefined {
    return this.getColumnValue("attributes") as JSONObject | undefined;
  }

  public set attributes(v: JSONObject | undefined) {
    this.setColumnValue("attributes", v);
  }

  public get attributeKeys(): Array<string> | undefined {
    return this.getColumnValue("attributeKeys") as Array<string> | undefined;
  }

  public set attributeKeys(v: Array<string> | undefined) {
    this.setColumnValue("attributeKeys", v);
  }

  public get entityKeys(): Array<string> | undefined {
    return this.getColumnValue("entityKeys") as Array<string> | undefined;
  }

  public set entityKeys(v: Array<string> | undefined) {
    this.setColumnValue("entityKeys", v);
  }

  // The span's Kubernetes pod key; '' when it ran outside a pod.
  public get k8sPodEntityKey(): string | undefined {
    return this.getColumnValue("k8sPodEntityKey") as string | undefined;
  }

  public set k8sPodEntityKey(v: string | undefined) {
    this.setColumnValue("k8sPodEntityKey", v);
  }

  public get events(): Array<SpanEvent> | undefined {
    return this.getColumnValue("events") as Array<SpanEvent> | undefined;
  }

  public set events(v: Array<SpanEvent> | undefined) {
    this.setColumnValue("events", v as Array<JSONObject> | undefined);
  }

  public get links(): Array<SpanLink> | undefined {
    return this.getColumnValue("links") as Array<SpanLink> | undefined;
  }

  public set links(v: Array<SpanLink> | undefined) {
    this.setColumnValue("links", v as Array<JSONObject> | undefined);
  }

  public get statusCode(): SpanStatus | undefined {
    return this.getColumnValue("statusCode") as SpanStatus | undefined;
  }

  public set statusCode(v: SpanStatus | undefined) {
    this.setColumnValue("statusCode", v);
  }

  public get statusMessage(): string | undefined {
    return this.getColumnValue("statusMessage") as string | undefined;
  }

  public set statusMessage(v: string | undefined) {
    this.setColumnValue("statusMessage", v);
  }

  public get hasException(): boolean | undefined {
    return this.getColumnValue("hasException") as boolean | undefined;
  }

  public set hasException(v: boolean | undefined) {
    this.setColumnValue("hasException", v);
  }

  public get isRootSpan(): boolean | undefined {
    return this.getColumnValue("isRootSpan") as boolean | undefined;
  }

  public set isRootSpan(v: boolean | undefined) {
    this.setColumnValue("isRootSpan", v);
  }

  public get isEntrySpan(): boolean | undefined {
    return this.getColumnValue("isEntrySpan") as boolean | undefined;
  }

  public set isEntrySpan(v: boolean | undefined) {
    this.setColumnValue("isEntrySpan", v);
  }

  public get retentionDate(): Date | undefined {
    return this.getColumnValue("retentionDate") as Date | undefined;
  }

  public set retentionDate(v: Date | undefined) {
    this.setColumnValue("retentionDate", v);
  }

  public get isLlmSpan(): boolean | undefined {
    return this.getColumnValue("isLlmSpan") as boolean | undefined;
  }

  public set isLlmSpan(v: boolean | undefined) {
    this.setColumnValue("isLlmSpan", v);
  }

  public get llmSystem(): string | undefined {
    return this.getColumnValue("llmSystem") as string | undefined;
  }

  public set llmSystem(v: string | undefined) {
    this.setColumnValue("llmSystem", v);
  }

  public get llmOperation(): string | undefined {
    return this.getColumnValue("llmOperation") as string | undefined;
  }

  public set llmOperation(v: string | undefined) {
    this.setColumnValue("llmOperation", v);
  }

  public get llmRequestModel(): string | undefined {
    return this.getColumnValue("llmRequestModel") as string | undefined;
  }

  public set llmRequestModel(v: string | undefined) {
    this.setColumnValue("llmRequestModel", v);
  }

  public get llmResponseModel(): string | undefined {
    return this.getColumnValue("llmResponseModel") as string | undefined;
  }

  public set llmResponseModel(v: string | undefined) {
    this.setColumnValue("llmResponseModel", v);
  }

  public get llmAgentName(): string | undefined {
    return this.getColumnValue("llmAgentName") as string | undefined;
  }

  public set llmAgentName(v: string | undefined) {
    this.setColumnValue("llmAgentName", v);
  }

  public get llmToolName(): string | undefined {
    return this.getColumnValue("llmToolName") as string | undefined;
  }

  public set llmToolName(v: string | undefined) {
    this.setColumnValue("llmToolName", v);
  }

  public get llmInputTokens(): number | undefined {
    return this.getColumnValue("llmInputTokens") as number | undefined;
  }

  public set llmInputTokens(v: number | undefined) {
    this.setColumnValue("llmInputTokens", v);
  }

  public get llmOutputTokens(): number | undefined {
    return this.getColumnValue("llmOutputTokens") as number | undefined;
  }

  public set llmOutputTokens(v: number | undefined) {
    this.setColumnValue("llmOutputTokens", v);
  }

  public get llmTotalTokens(): number | undefined {
    return this.getColumnValue("llmTotalTokens") as number | undefined;
  }

  public set llmTotalTokens(v: number | undefined) {
    this.setColumnValue("llmTotalTokens", v);
  }

  public get llmCost(): number | undefined {
    return this.getColumnValue("llmCost") as number | undefined;
  }

  public set llmCost(v: number | undefined) {
    this.setColumnValue("llmCost", v);
  }

  public get llmConversationId(): string | undefined {
    return this.getColumnValue("llmConversationId") as string | undefined;
  }

  public set llmConversationId(v: string | undefined) {
    this.setColumnValue("llmConversationId", v);
  }

  public get llmUserId(): string | undefined {
    return this.getColumnValue("llmUserId") as string | undefined;
  }

  public set llmUserId(v: string | undefined) {
    this.setColumnValue("llmUserId", v);
  }

  public get llmUserEmail(): string | undefined {
    return this.getColumnValue("llmUserEmail") as string | undefined;
  }

  public set llmUserEmail(v: string | undefined) {
    this.setColumnValue("llmUserEmail", v);
  }

  public get llmTeam(): string | undefined {
    return this.getColumnValue("llmTeam") as string | undefined;
  }

  public set llmTeam(v: string | undefined) {
    this.setColumnValue("llmTeam", v);
  }

  public get llmCallKind(): string | undefined {
    return this.getColumnValue("llmCallKind") as string | undefined;
  }

  public set llmCallKind(v: string | undefined) {
    this.setColumnValue("llmCallKind", v);
  }

  public get llmIssues(): Array<string> | undefined {
    return this.getColumnValue("llmIssues") as Array<string> | undefined;
  }

  public set llmIssues(v: Array<string> | undefined) {
    this.setColumnValue("llmIssues", v);
  }

  public get llmUserMessagePreview(): string | undefined {
    return this.getColumnValue("llmUserMessagePreview") as string | undefined;
  }

  public set llmUserMessagePreview(v: string | undefined) {
    this.setColumnValue("llmUserMessagePreview", v);
  }
}
