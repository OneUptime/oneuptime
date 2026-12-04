import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import OneUptimeDate from "Common/Types/Date";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorRecommendationCreateUtil from "../MonitorRecommendationCreateUtil";
import {
  CloudAlertTemplate,
  getCloudAlertStreamedMetrics,
  getCloudAlertTemplatesFor,
  getCloudAlertTemplatesForType,
  getCloudAlertWindow,
  getCloudConnectionsThreshold,
  getCloudMonitoringServiceName,
  isCloudAlertTemplateOfOpsAgent,
  readAllocatedStorageGiB,
  readCloudTelemetryAttributes,
} from "Common/Types/Monitor/CloudAlertTemplates";
import {
  CloudConnectionDefinition,
  READ_INTERVAL_FIELD_KEY,
  getCloudConnectionDefinition,
  getCloudConnectionReadIntervalInMinutes,
} from "Common/Types/CloudConnection/CloudConnectionCatalog";
import { readCloudResourceReadings } from "Common/Types/Cloud/CloudResourceHealth";
import { AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE } from "Common/Types/Cloud/CloudMonitoredResource";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  RDS_CONNECTION_ENGINE_NAMES,
  RDS_DB_INSTANCE_TYPE,
  RdsConnectionLimitGap,
  RdsConnectionLimitReading,
  readRdsConnectionLimit,
} from "Common/Types/Cloud/RdsConnectionLimits";
import { getCloudResourceTypeDisplayName } from "Common/Types/Cloud/CloudResourceCatalog";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import {
  Translator,
  getGlobalTranslator,
  translateTemplate,
} from "Common/UI/Utils/TranslateTemplate";
import ObjectID from "Common/Types/ObjectID";
import {
  RecommendationResourceDefinition,
  joinCloudRecommendationNotes,
} from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type CloudResource for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

// Whether a cloud resource is an RDS DB instance: the one type with a connection limit.
function isRdsDbInstance(provider: unknown, resourceType: unknown): boolean {
  return (
    typeof provider === "string" &&
    typeof resourceType === "string" &&
    provider.trim().toLowerCase() === CloudProvider.AWS &&
    resourceType.trim().toLowerCase() === RDS_DB_INSTANCE_TYPE.toLowerCase()
  );
}

/*
 * What a cloud resource's row says that decides its recommendations
 * (getCloudAlertTemplatesFor): its cloud and type, the attributes its
 * metrics are stored with, its readings (an Azure metric's stored name)
 * and, for an RDS instance, its allocated storage and its connection limit
 * (from its class, engine and parameter group). Shared by a resource's
 * Recommendations tab and its account's, which read every resource the
 * same way.
 */
export function readCloudResourceRecommendationContext(
  record: Record<string, unknown>,
): MonitorRecommendationContext {
  const provider: unknown = record["cloudProvider"];
  const resourceType: unknown = record["cloudResourceType"];
  const connectionId: unknown = record["cloudConnectionId"];
  const name: unknown = record["name"];

  return {
    cloudProvider: typeof provider === "string" ? provider : null,
    cloudResourceType: typeof resourceType === "string" ? resourceType : null,
    // What a Compute Engine VM's first command names it by.
    cloudResourceName: typeof name === "string" && name.trim() ? name : null,
    cloudTelemetryAttributes: readCloudTelemetryAttributes(
      record["telemetryAttributes"],
    ),
    cloudReadings: readCloudResourceReadings(record["cloudReadings"]),
    cloudAllocatedStorageGiB: readAllocatedStorageGiB(
      record["cloudProperties"],
    ),
    // Only an RDS instance's: no other resource's templates read one.
    ...(isRdsDbInstance(provider, resourceType)
      ? {
          cloudConnectionLimit: readRdsConnectionLimit(
            record["cloudProperties"],
          ),
        }
      : {}),
    // An ObjectID on a read row, a string in a plain record.
    cloudReadByConnection: Boolean(connectionId && String(connectionId).trim()),
  };
}

// A cloud connection as a resource's recommendations read it.
export interface CloudRecommendationConnection {
  provider?: unknown;
  config?: unknown;
  streamSummary?: unknown;
}

/*
 * What a cloud resource's connection says of how its metrics come
 * (#10028): how often it reads them, and which of them its account's
 * stream writes instead - each recommended monitor's window follows both
 * (getCloudAlertWindow). The resource's row says its account and Region,
 * which its stream is read by. No connection: the context as it was, and
 * the windows its cloud's default interval reads.
 */
export function readCloudConnectionRecommendationContext(data: {
  context: MonitorRecommendationContext;
  record: Record<string, unknown>;
  connection: CloudRecommendationConnection | null | undefined;
  now: Date;
}): MonitorRecommendationContext {
  const provider: string = String(
    data.connection?.provider || data.context.cloudProvider || "",
  )
    .trim()
    .toLowerCase();
  const definition: CloudConnectionDefinition | undefined =
    getCloudConnectionDefinition(provider);

  if (!data.connection || !definition) {
    return data.context;
  }

  const config: Record<string, unknown> =
    data.connection.config &&
    typeof data.connection.config === "object" &&
    !Array.isArray(data.connection.config)
      ? (data.connection.config as Record<string, unknown>)
      : {};

  return {
    ...data.context,
    cloudReadIntervalInMinutes: getCloudConnectionReadIntervalInMinutes(
      definition,
      config[READ_INTERVAL_FIELD_KEY],
    ),
    cloudStreamedMetrics: getCloudAlertStreamedMetrics({
      provider,
      resourceType: data.context.cloudResourceType,
      accountId: data.record["cloudAccountId"],
      region: data.record["cloudRegion"],
      streamSummary: data.connection.streamSummary,
      now: data.now,
    }),
  };
}

// What a cloud resource's connection's row is read with.
export const CLOUD_RECOMMENDATION_CONNECTION_SELECT: {
  provider: true;
  config: true;
  streamSummary: true;
} = { provider: true, config: true, streamSummary: true };

/*
 * A cloud resource's row, completed with what its connection says
 * (readCloudConnectionRecommendationContext). The connection is read with
 * the person's own rights; a read that fails keeps the row's context
 * (RecommendationResourceRegistry.loadContext): its windows are then its
 * cloud's default interval's.
 */
export async function loadCloudResourceRecommendationContext(data: {
  model: BaseModel;
  context: MonitorRecommendationContext;
}): Promise<MonitorRecommendationContext> {
  const record: Record<string, unknown> = data.model as unknown as Record<
    string,
    unknown
  >;
  const connectionId: string = String(record["cloudConnectionId"] || "").trim();

  if (!connectionId) {
    return data.context;
  }

  // Imported here: its client reads the browser's config as it loads.
  const modelApi: typeof import("Common/UI/Utils/ModelAPI/ModelAPI") =
    await import("Common/UI/Utils/ModelAPI/ModelAPI");

  const connection: CloudConnection | null = await modelApi.default.getItem({
    modelType: CloudConnection,
    id: new ObjectID(connectionId),
    select: CLOUD_RECOMMENDATION_CONNECTION_SELECT,
  });

  return readCloudConnectionRecommendationContext({
    context: data.context,
    record,
    connection,
    now: OneUptimeDate.getCurrentDate(),
  });
}

/*
 * Whether a resource read every `readIntervalInMinutes` reads one of
 * `templates` a longer window than its template's (getCloudAlertWindow,
 * #10028): its connection is read less often than its cloud's default.
 */
export function isCloudAlertWindowWidened(data: {
  templates: Array<CloudAlertTemplate>;
  readIntervalInMinutes: number | null | undefined;
  streamedMetrics?: Array<string> | null | undefined;
}): boolean {
  return data.templates.some((template: CloudAlertTemplate): boolean => {
    return (
      getCloudAlertWindow({
        template,
        readIntervalInMinutes: data.readIntervalInMinutes,
        streamedMetrics: data.streamedMetrics,
      }) !== template.rollingTime
    );
  });
}

/*
 * What reading a connection less often than its cloud's default costs the
 * recommended monitors whose window it widens (isCloudAlertWindowWidened):
 * an alert can come up to a read after what it watches, and each monitor
 * reads a longer window, to judge every reading a read brings - with how
 * to alert sooner. Of a resource, or of its account's resources.
 */
export function describeCloudReadIntervalCost(data: {
  readIntervalInMinutes: number;
  isAccount?: boolean | undefined;
}): string {
  const minutes: number = data.readIntervalInMinutes;
  const translator: Translator = getGlobalTranslator();

  return data.isAccount
    ? translator.translateTemplate(
        "This account's connection reads metrics every {{minutes}} minutes, so an alert can come that long after a problem, and these monitors read longer windows to miss no reading. To alert sooner, read more often in Cloud > Connect.",
        { minutes: translator.formatNumber(minutes) },
      )
    : translator.translateTemplate(
        "Its connection reads metrics every {{minutes}} minutes, so an alert can come that long after a problem, and these monitors read longer windows to miss no reading. To alert sooner, read more often in Cloud > Connect.",
        { minutes: translator.formatNumber(minutes) },
      );
}

/*
 * What an RDS instance's page says of its Connections Near the Limit: why
 * it waits or is not offered, or - when its parameter group is one of the
 * team's own, which may set max_connections - the line it alerts at and the
 * limit that line is a share of, so they can check it before they add it.
 * Nothing when the class's default is the limit (an engine's default group)
 * or nothing is known of the group: the monitor's criteria say its line.
 *
 * The line comes first, in connections: it is the number the monitor will
 * alert at, and the one to compare with the group's max_connections.
 */
function describeCloudConnectionLimit(
  reading: RdsConnectionLimitReading | null | undefined,
): string | undefined {
  if (!reading) {
    return undefined;
  }

  /*
   * Its class, engine and group are names as AWS writes them, set apart in
   * a sentence read right to left, so their dots never move the words.
   */
  const translator: Translator = getGlobalTranslator();

  if (reading.limit) {
    if (!reading.limit.isOwnParameterGroup) {
      return undefined;
    }

    return translator.translateTemplate(
      "Connections Near the Limit alerts at {{threshold}} connections: 90% of {{limit}}, the default limit of a {{instanceClass}} instance running {{engine}}. If its parameter group, {{parameterGroup}}, sets max_connections, change the monitor's threshold to 90% of that.",
      {
        threshold: translator.formatNumber(
          getCloudConnectionsThreshold(reading.limit.limit),
        ),
        limit: translator.formatNumber(reading.limit.limit),
        instanceClass: reading.limit.instanceClass,
        engine: RDS_CONNECTION_ENGINE_NAMES[reading.limit.engine],
        parameterGroup: reading.limit.parameterGroup || "",
      },
      { setsValuesApart: true },
    );
  }

  /*
   * What to do instead is said as every other recommendation note says it
   * ("You can still alert on it: open a metric on its Metrics tab ..."). An
   * engine the class does not limit is not named: the inventory writes it
   * as AWS's identifier ("sqlserver-se"), which reads as code in a sentence,
   * and the instance's page names its engine already.
   */
  switch (reading.gap) {
    case RdsConnectionLimitGap.NotListed:
      return translator.translateTemplate(
        "Connections Near the Limit is offered once the account's inventory lists the instance's class and engine.",
      );
    case RdsConnectionLimitGap.UnknownClass:
      return translator.translateTemplate(
        "Connections Near the Limit is not offered: OneUptime does not know the connection limit of a {{instanceClass}} instance yet. You can still alert on its connections: open DatabaseConnections on its Metrics tab and create a monitor from the view.",
        { instanceClass: reading.instanceClass || "" },
        { setsValuesApart: true },
      );
    case RdsConnectionLimitGap.NoClassLimit:
      return translator.translateText(
        "Connections Near the Limit is for MySQL, MariaDB, PostgreSQL and Aurora, whose connection limit follows their class. You can still alert on this instance's connections: open DatabaseConnections on its Metrics tab and create a monitor from the view.",
      );
    default:
      return undefined;
  }
}

/*
 * Why a cloud resource is offered fewer recommendations than its type has,
 * or none - said only then: a resource offered all of them needs no note -
 * and what its connection's interval costs them when it reads them longer
 * windows (describeCloudReadIntervalCost).
 */
export function describeCloudResourceRecommendationContext(
  context: MonitorRecommendationContext,
): string | undefined {
  const forType: Array<CloudAlertTemplate> = getCloudAlertTemplatesForType({
    provider: context.cloudProvider,
    resourceType: context.cloudResourceType,
  });

  if (forType.length === 0) {
    return translateTemplate(
      "OneUptime has no recommended monitors for {{type}} yet. You can still alert on it: open a metric on its Metrics tab and create a monitor from the view.",
      {
        type: getCloudResourceTypeDisplayName(
          context.cloudProvider,
          context.cloudResourceType,
        ),
      },
    );
  }

  const attributes: Record<string, string> = readCloudTelemetryAttributes(
    context.cloudTelemetryAttributes,
  );

  if (Object.keys(attributes).length === 0) {
    return translateTemplate(
      "Its metrics have not arrived yet, and every recommended monitor reads them, so none is offered until its connection reads them.",
    );
  }

  const offered: Array<CloudAlertTemplate> = getCloudAlertTemplatesFor({
    provider: context.cloudProvider,
    resourceType: context.cloudResourceType,
    telemetryAttributes: attributes,
    allocatedStorageGiB: context.cloudAllocatedStorageGiB,
    connectionLimit: context.cloudConnectionLimit?.limit?.limit,
    readings: context.cloudReadings,
    isReadByConnection: context.cloudReadByConnection === true,
  });

  /*
   * An Azure resource its connection read before readings kept the names
   * its metrics are stored under: its templates wait for the next read
   * (getCloudAlertTemplatesFor), a few minutes away.
   */
  if (
    (context.cloudProvider || "").toLowerCase() === CloudProvider.Azure &&
    context.cloudReadByConnection === true &&
    offered.length === 0
  ) {
    return translateTemplate(
      "Its recommended monitors are offered once its connection reads its metrics again, within a few minutes.",
    );
  }

  if (
    (context.cloudProvider || "").toLowerCase() === CloudProvider.AWS &&
    offered.length === 0
  ) {
    const namespace: string | undefined =
      attributes[AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE];

    return namespace
      ? translateTemplate(
          "OneUptime has no recommended monitors for the metrics this resource reports ({{namespace}}) yet. You can still alert on it: open a metric on its Metrics tab and create a monitor from the view.",
          { namespace: namespace },
        )
      : translateTemplate(
          "Its metrics arrive in CloudWatch's JSON stream format, which these monitors do not read. Stream the account through Cloud > Connect, and they are offered here.",
        );
  }

  const isStorageWaiting: boolean =
    forType.some((template: CloudAlertTemplate): boolean => {
      return Boolean(template.requiresAllocatedStorage);
    }) &&
    !offered.some((template: CloudAlertTemplate): boolean => {
      return Boolean(template.requiresAllocatedStorage);
    });
  const connectionNote: string | undefined = forType.some(
    (template: CloudAlertTemplate): boolean => {
      return Boolean(template.requiresConnectionLimit);
    },
  )
    ? describeCloudConnectionLimit(context.cloudConnectionLimit)
    : undefined;

  // An instance the inventory has not listed: both wait for it, said once.
  if (
    isStorageWaiting &&
    context.cloudConnectionLimit?.gap === RdsConnectionLimitGap.NotListed
  ) {
    return translateTemplate(
      "Low Free Storage and Connections Near the Limit are offered once the account's inventory lists the instance.",
    );
  }

  const notes: Array<string> = [];

  /*
   * A Compute Engine VM whose Ops Agent reports nothing is offered no
   * memory or disk monitor (#9741): what would offer them, as its Overview
   * says it needs the agent.
   */
  if (
    forType.some(isCloudAlertTemplateOfOpsAgent) &&
    !offered.some(isCloudAlertTemplateOfOpsAgent)
  ) {
    notes.push(
      translateTemplate(
        "Memory and disk monitors are offered once the Ops Agent runs on the VM and reports them.",
      ),
    );
  }

  if (isStorageWaiting) {
    notes.push(
      translateTemplate(
        "Low Free Storage is offered once the account's inventory lists the instance's allocated storage.",
      ),
    );
  }

  if (connectionNote) {
    notes.push(connectionNote);
  }

  // What its connection's interval costs the monitors it is offered (#10028).
  if (
    context.cloudReadIntervalInMinutes &&
    isCloudAlertWindowWidened({
      templates: offered,
      readIntervalInMinutes: context.cloudReadIntervalInMinutes,
      streamedMetrics: context.cloudStreamedMetrics,
    })
  ) {
    notes.push(
      describeCloudReadIntervalCost({
        readIntervalInMinutes: context.cloudReadIntervalInMinutes,
      }),
    );
  }

  return joinCloudRecommendationNotes(notes);
}

/*
 * A cloud resource: every template reads the key metrics its connection
 * reads, filtered on the attributes its metrics are stored with, and
 * names the resource's row in its queries' event scope - so `_id` is the
 * identifier, as for a database. Each context column is readable by
 * exactly the roles that read `name`.
 */
const cloudResourceRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.CloudResource,
    modelType: CloudResource,
    identifierFieldName: "_id",
    displayNameFieldName: "name",
    contextFieldNames: [
      "cloudProvider",
      "cloudResourceType",
      "telemetryAttributes",
      "cloudReadings",
      "cloudProperties",
      "cloudConnectionId",
      // What its account's stream is read by (loadContext).
      "cloudAccountId",
      "cloudRegion",
    ],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      return readCloudResourceRecommendationContext(
        model as unknown as Record<string, unknown>,
      );
    },
    // Its connection's interval and stream, which its windows follow.
    loadContext: loadCloudResourceRecommendationContext,
    describeContext: describeCloudResourceRecommendationContext,
    getCardDescription: (
      context: MonitorRecommendationContext,
    ): string | undefined => {
      const source: string | undefined = getCloudMonitoringServiceName(
        context.cloudProvider,
      );

      return source
        ? translateTemplate(
            "Monitors OneUptime recommends for this resource, from the metrics {{source}} reports about it. Pick the ones you want and create them in one step.",
            { source: source },
          )
        : undefined;
    },
    linkCreatedMonitor: (data: {
      monitor: Monitor;
      resourceId: ObjectID;
      context: MonitorRecommendationContext;
    }): void => {
      MonitorRecommendationCreateUtil.linkToCloudResource({
        monitor: data.monitor,
        cloudResourceId: data.resourceId,
      });
    },
  });

export default cloudResourceRecommendationResource;
