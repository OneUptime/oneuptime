import { createHash } from "crypto";
import CloudAccount from "../../../Models/DatabaseModels/CloudAccount";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { CloudResourceIndex } from "../../../Types/Cloud/CloudResourceIndex";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  CHANGE_MADE_BY_CLOUD_CONNECTION,
  ChangeEventAttribute,
  ChangeEventSource,
  ChangeEventStatus,
  ChangeEventType,
} from "../../../Utils/Telemetry/ChangeEventFields";
import { getCloudChangeTitle } from "../../../Utils/Telemetry/CloudChangeTitle";
import GlobalCache from "../../Infrastructure/GlobalCache";
import CloudAccountService from "../../Services/CloudAccountService";
import ChangeEventService from "../../Services/ChangeEventService";
import CloudResourceService from "../../Services/CloudResourceService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import {
  DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
  MAX_CHANGE_EVENT_DESCRIPTION_LENGTH,
  MAX_CHANGE_EVENT_TITLE_LENGTH,
  ParsedChangeEventEntry,
  buildChangeEventDbRow,
} from "../Telemetry/ChangeEventRow";
import TelemetryFanInWriter from "../Telemetry/TelemetryFanInWriter";
import CloudAiChangeAttributionReader, {
  CloudAiChangeAttribution,
  CloudAiChangeMatch,
} from "./CloudAiChangeAttribution";
import { CloudChange } from "./CloudConnectorTypes";
import OneUptimeAwsSessions, {
  OneUptimeAwsSessionKey,
} from "./Aws/OneUptimeAwsSessions";

/*
 * A CLOUD'S CHANGES AND HEALTH EVENTS, KEPT AS CHANGE EVENTS.
 *
 * What a cloud account's activity log recorded, and what its provider
 * published about its health, becomes a change event like a deploy - the
 * row investigations read for "what changed just before this incident":
 *
 *   - project-wide (no telemetry service): a change names a resource, not a
 *     service, and the deploy checks that judge a service's own telemetry
 *     have nothing to judge it by;
 *   - tied to the Cloud Resource it changed (oneuptime.resource.type and
 *     .id), when the connection holds it - which is how an investigation
 *     of an incident linked to that resource counts it as linked;
 *   - tied to its Cloud Account (oneuptime.cloud_account.id), for the
 *     account's Changes page;
 *   - marked as OneUptime AI's when the account's Cloud AI agent made it
 *     (oneuptime.change.made_by), with the fix it belongs to: the agent's
 *     job, the fix, its AI run and the incident or alert it fixed
 *     (CloudAiChangeAttribution) - and as OneUptime's own when it was made
 *     in the session OneUptime signs in to a connection's role with, Data
 *     Security's responses (oneuptime-cloud-connection, OneUptimeAwsSessions);
 *   - for a change of who may restore a snapshot, whether it added anyone
 *     (oneuptime.cloud.grants_access): a yes or no, never the accounts;
 *   - written once per provider event id, and never failing a read: a
 *     change that cannot be written is logged.
 *
 * The words are the provider's - an operation's name, a principal, a
 * health event's own title - clamped to the change event's limits; they
 * are data, never instructions, wherever they are read. An operation's
 * title is English ("Failed: DeleteLoadBalancer on web-alb"), for the API
 * and OneUptime AI; the facts it is worded from are kept beside it - the
 * operation, whether it failed and the resource's name - so a page words
 * it in its reader's language (Utils/Telemetry/CloudChangeTitle).
 */

// Change events written in one insert at most.
const WRITE_BATCH_SIZE: number = 200;

const SCALING_WORDS: ReadonlyArray<string> = [
  "setdesiredcapacity",
  "updateautoscalinggroup",
  "putscalingpolicy",
  "executepolicy",
  "scale",
  "resize",
  "setinstancehealth",
];

const DEPLOY_WORDS: ReadonlyArray<string> = [
  "updatefunctioncode",
  "publishversion",
  "createdeployment",
  "registertaskdefinition",
  "updateservice",
  "deploy",
  "/deployments/write",
  "createrevision",
  "replaceservice",
];

const ROLLBACK_WORDS: ReadonlyArray<string> = ["rollback", "revert"];

/*
 * What kind of change an operation is: a health event is the provider's;
 * scaling and deploys by their verbs; everything else a change of
 * configuration.
 */
export function classifyCloudChange(change: CloudChange): ChangeEventType {
  if (change.kind === "health") {
    return ChangeEventType.ProviderEvent;
  }

  const operation: string = change.operation.toLowerCase();

  if (
    ROLLBACK_WORDS.some((word: string): boolean => {
      return operation.includes(word);
    })
  ) {
    return ChangeEventType.Rollback;
  }

  if (
    SCALING_WORDS.some((word: string): boolean => {
      return operation.includes(word);
    })
  ) {
    return ChangeEventType.Scaling;
  }

  if (
    DEPLOY_WORDS.some((word: string): boolean => {
      return operation.includes(word);
    })
  ) {
    return ChangeEventType.Deployment;
  }

  return ChangeEventType.ConfigChange;
}

function clamp(text: string, maxLength: number): string {
  const trimmed: string = text.trim();
  return trimmed.length <= maxLength
    ? trimmed
    : `${trimmed.slice(0, maxLength - 1).trimEnd()}…`;
}

// The resources a change event keeps the ids of at most, and their length.
export const CLOUD_CHANGE_RESOURCE_IDS_KEPT: number = 20;
const CLOUD_CHANGE_RESOURCE_ID_MAX_LENGTH: number = 300;

/*
 * Every resource a change names, as one attribute: each id in lower case,
 * once, one a line, the first CLOUD_CHANGE_RESOURCE_IDS_KEPT of them.
 */
export function getCloudChangeResourceIds(change: CloudChange): string {
  const ids: Array<string> = [];

  for (const resource of change.resources) {
    const id: string = (resource.id || "")
      .trim()
      .toLowerCase()
      .replace(/[\r\n]+/g, " ")
      .slice(0, CLOUD_CHANGE_RESOURCE_ID_MAX_LENGTH);

    if (id && !ids.includes(id)) {
      ids.push(id);
    }

    if (ids.length >= CLOUD_CHANGE_RESOURCE_IDS_KEPT) {
      break;
    }
  }

  return ids.join("\n");
}

// What a change is about: the resource's name when held, else its id.
function subjectOf(
  change: CloudChange,
  resource: { name: string } | null,
): string {
  if (resource?.name) {
    return resource.name;
  }

  return change.resources[0]?.id || "";
}

/*
 * One change as a change event entry. `resource` is the Cloud Resource it
 * changed, when the connection holds it; `account` the Cloud Account row;
 * `madeByOneUptimeAi` the job of the account's Cloud AI agent that made
 * it, when the agent did; `madeInOwnSession` the connection whose session
 * OneUptime made it in - Data Security's responses - when it did, as only
 * a call signed with a key AWS handed OneUptime is (OneUptimeAwsSessions).
 */
export function buildCloudChangeEntry(data: {
  change: CloudChange;
  resource: { id: ObjectID; name: string } | null;
  accountRecordId: ObjectID | null;
  madeByOneUptimeAi?: CloudAiChangeMatch | null | undefined;
  madeInOwnSession?: OneUptimeAwsSessionKey | null | undefined;
}): ParsedChangeEventEntry {
  const { change, resource } = data;
  const subject: string = subjectOf(change, resource);
  const where: string = change.region
    ? `${change.accountId} (${change.region})`
    : change.accountId;

  const title: string =
    change.kind === "health"
      ? change.title || change.operation
      : getCloudChangeTitle({
          operation: change.operation,
          resource: subject,
          failed: change.failed,
        });

  const description: string =
    change.kind === "health"
      ? change.description ||
        `${change.operation}, published by the cloud provider for account ${where}.`
      : `${change.actor || "Someone"} ${
          change.failed ? "tried to run" : "ran"
        } ${change.operation} in account ${where}${
          change.resources.length > 0
            ? `, on ${change.resources
                .slice(0, 5)
                .map((entry: { id: string }): string => {
                  return entry.id;
                })
                .join(", ")}`
            : ""
        }.`;

  const attributes: Dictionary<string> = {
    [ChangeEventAttribute.Source]:
      change.kind === "health"
        ? ChangeEventSource.CloudHealth
        : ChangeEventSource.Cloud,
    [ChangeEventAttribute.CloudProvider]: change.provider,
    [ChangeEventAttribute.CloudAccountId]: change.accountId,
    [ChangeEventAttribute.CloudOperation]: clamp(change.operation, 300),
    [ChangeEventAttribute.CloudEventId]: clamp(change.eventId, 300),
  };

  if (change.kind === "change") {
    attributes[ChangeEventAttribute.Status] = change.failed
      ? ChangeEventStatus.Failed
      : ChangeEventStatus.Succeeded;
  }

  if (change.region) {
    attributes[ChangeEventAttribute.CloudRegion] = change.region;
  }

  if (change.actor) {
    attributes[ChangeEventAttribute.CloudActor] = clamp(change.actor, 300);
  }

  if (change.resources[0]?.id) {
    attributes[ChangeEventAttribute.CloudResourceId] = clamp(
      change.resources[0].id,
      1000,
    );
  }

  /*
   * Every resource it names, not only the first: who created a resource is
   * read from the create call that names it, wherever in the list it is
   * (#11012).
   */
  const resourceIds: string = getCloudChangeResourceIds(change);

  if (resourceIds) {
    attributes[ChangeEventAttribute.CloudResourceIds] = resourceIds;
  }

  /*
   * Which way a change of who may restore a snapshot went: a yes or no,
   * never the accounts, so Data Security can tell a share from its own
   * fix that undid one (#10428).
   */
  if (change.kind === "change" && change.grantsAccess !== undefined) {
    attributes[ChangeEventAttribute.CloudGrantsAccess] = change.grantsAccess
      ? "true"
      : "false";
  }

  /*
   * Whether a DynamoDB UpdateTable changed what Data Security reads of the
   * table: a yes or no, never the settings, so the throughput auto scaling
   * moves all day makes no read of the account due (#12357).
   */
  if (change.kind === "change" && change.changesPosture !== undefined) {
    attributes[ChangeEventAttribute.CloudChangesPosture] = change.changesPosture
      ? "true"
      : "false";
  }

  if (resource) {
    attributes[ChangeEventAttribute.ResourceType] = "CloudResource";
    attributes[ChangeEventAttribute.ResourceId] = resource.id.toString();

    /*
     * The name its title gives the resource, so the title is worded from
     * it in the reader's language; a change the account names no held
     * resource for is titled by the cloud's id (cloud.resource_id).
     */
    if (change.kind === "change" && resource.name) {
      attributes[ChangeEventAttribute.CloudResourceName] = clamp(
        resource.name,
        300,
      );
    }
  }

  if (data.accountRecordId) {
    attributes[ChangeEventAttribute.CloudAccountRecordId] =
      data.accountRecordId.toString();
  }

  /*
   * OneUptime AI made it, through the account's Cloud AI agent: said so,
   * with the fix it belongs to when its job is known.
   */
  if (change.kind === "change" && data.madeByOneUptimeAi) {
    attributes[ChangeEventAttribute.MadeBy] = ChangeEventSource.OneUptimeAi;

    const job: CloudAiChangeMatch["job"] = data.madeByOneUptimeAi.job;

    if (job) {
      attributes[ChangeEventAttribute.RunnerJobId] = job.jobId.toString();
      attributes[ChangeEventAttribute.AiStep] = job.step;

      if (job.suggestionId) {
        attributes[ChangeEventAttribute.AutoRemediationSuggestionId] =
          job.suggestionId.toString();
      }

      if (job.aiRunId) {
        attributes[ChangeEventAttribute.AiRunId] = job.aiRunId.toString();
      }

      if (job.incidentId) {
        attributes[ChangeEventAttribute.IncidentId] = job.incidentId.toString();
      } else if (job.alertId) {
        attributes[ChangeEventAttribute.AlertId] = job.alertId.toString();
      }
    }
  } else if (change.kind === "change" && data.madeInOwnSession) {
    /*
     * OneUptime made it, in the session it signs in to a connection's role
     * with - Data Security's responses: said so, as OneUptime AI's are.
     */
    attributes[ChangeEventAttribute.MadeBy] = CHANGE_MADE_BY_CLOUD_CONNECTION;
  }

  return {
    time: change.time,
    eventType: classifyCloudChange(change),
    title: clamp(title, MAX_CHANGE_EVENT_TITLE_LENGTH),
    description: clamp(description, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH),
    attributes,
  };
}

/*
 * The insert's dedup token: the same changes written twice - a retried
 * insert - are dropped by ClickHouse; a batch that differs by one change is
 * a different batch.
 */
export function getCloudChangeDedupToken(
  projectId: ObjectID,
  rows: Array<JSONObject>,
): string {
  const ids: string = rows
    .map((row: JSONObject): string => {
      return String(
        (row["attributes"] as JSONObject | undefined)?.[
          ChangeEventAttribute.CloudEventId
        ] || "",
      );
    })
    .join("\n");

  return `cloud-change:${projectId.toString()}:${createHash("sha256")
    .update(ids, "utf8")
    .digest("hex")}`;
}

// What one record() did: what it wrote, and what it could not.
export interface CloudChangeRecordOutcome {
  // Change events written.
  recorded: number;
  // Changes another read (or an investigation's look back) had written already.
  alreadyRecorded: number;
  /*
   * Changes that could not be written - the change store did not answer.
   * The read that brought them in is read again (restoreChangeWindow), and
   * writes them then.
   */
  unwritten: Array<CloudChange>;
}

// Where a change is claimed, so that whoever reads it first is the one who writes it.
export const CLOUD_CHANGE_CLAIM_NAMESPACE: string = "cloud-change-recorded";
// Longer than any read looks back: a claim outlives every read that may bring the change in.
export const CLOUD_CHANGE_CLAIM_SECONDS: number = 3 * 24 * 60 * 60;

export function getCloudChangeClaimKey(
  projectId: ObjectID,
  change: CloudChange,
): string {
  return `${projectId.toString()}:${change.provider}:${change.accountId.toLowerCase()}:${change.eventId}`;
}

export default class CloudChangeRecorder {
  /*
   * Writes the changes, each tied to the resource and the account the
   * connection holds for it, and each once: the regular reads, a read
   * running beside them and an investigation's look back can all bring the
   * same change in, and whoever claims it first (GlobalCache) writes it. A
   * cache that does not answer claims nothing, and everything is written:
   * a change written twice is better than one never written. Never throws:
   * what could not be written is said in the outcome, its claims let go.
   */
  public static async record(data: {
    projectId: ObjectID;
    provider: CloudProvider;
    changes: Array<CloudChange>;
  }): Promise<CloudChangeRecordOutcome> {
    const outcome: CloudChangeRecordOutcome = {
      recorded: 0,
      alreadyRecorded: 0,
      unwritten: [],
    };

    if (data.changes.length === 0) {
      return outcome;
    }

    // The changes this call claimed, so they can be let go if not written.
    const claimed: Set<CloudChange> = new Set<CloudChange>();
    const toWrite: Array<CloudChange> = [];

    for (const change of data.changes) {
      const claim: boolean | null = await CloudChangeRecorder.claim(
        data.projectId,
        change,
      );

      if (claim === false) {
        outcome.alreadyRecorded++;
        continue;
      }

      if (claim === true) {
        claimed.add(change);
      }

      toWrite.push(change);
    }

    let entries: Array<{ change: CloudChange; row: JSONObject }>;

    try {
      entries = await CloudChangeRecorder.buildRows({
        projectId: data.projectId,
        provider: data.provider,
        changes: toWrite,
      });
    } catch (error) {
      logger.error(
        `Cloud changes of project ${data.projectId.toString()} could not be recorded: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
      await CloudChangeRecorder.release(data.projectId, toWrite, claimed);
      outcome.unwritten.push(...toWrite);
      return outcome;
    }

    for (
      let start: number = 0;
      start < entries.length;
      start += WRITE_BATCH_SIZE
    ) {
      const batch: Array<{ change: CloudChange; row: JSONObject }> =
        entries.slice(start, start + WRITE_BATCH_SIZE);
      const rows: Array<JSONObject> = batch.map(
        (entry: { row: JSONObject }): JSONObject => {
          return entry.row;
        },
      );

      try {
        const submission: { flushed: Promise<void> } =
          await TelemetryFanInWriter.submit(ChangeEventService, rows, {
            dedupToken: getCloudChangeDedupToken(data.projectId, rows),
          });

        await submission.flushed;
        outcome.recorded += rows.length;
      } catch (error) {
        logger.error(
          `Cloud changes of project ${data.projectId.toString()} could not be recorded: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );

        // This batch and every one after it: read again, and written then.
        const rest: Array<CloudChange> = entries
          .slice(start)
          .map((entry: { change: CloudChange }): CloudChange => {
            return entry.change;
          });

        await CloudChangeRecorder.release(data.projectId, rest, claimed);
        outcome.unwritten.push(...rest);
        break;
      }
    }

    return outcome;
  }

  /*
   * Claims a change for this call: true when it did, false when someone
   * has already, null when the cache did not answer (claim nothing, write
   * it).
   */
  private static async claim(
    projectId: ObjectID,
    change: CloudChange,
  ): Promise<boolean | null> {
    if (!change.eventId) {
      return null;
    }

    try {
      return await GlobalCache.setStringIfNotExists(
        CLOUD_CHANGE_CLAIM_NAMESPACE,
        getCloudChangeClaimKey(projectId, change),
        "1",
        { expiresInSeconds: CLOUD_CHANGE_CLAIM_SECONDS },
      );
    } catch {
      return null;
    }
  }

  // Lets go of the claims of changes that were not written.
  private static async release(
    projectId: ObjectID,
    changes: Array<CloudChange>,
    claimed: Set<CloudChange>,
  ): Promise<void> {
    for (const change of changes) {
      if (!claimed.has(change)) {
        continue;
      }

      try {
        await GlobalCache.deleteKey(
          CLOUD_CHANGE_CLAIM_NAMESPACE,
          getCloudChangeClaimKey(projectId, change),
        );
      } catch {
        // The claim expires on its own; the change is read again before that.
      }
    }
  }

  // Each change as its change event row, tied to its resource and account.
  private static async buildRows(data: {
    projectId: ObjectID;
    provider: CloudProvider;
    changes: Array<CloudChange>;
  }): Promise<Array<{ change: CloudChange; row: JSONObject }>> {
    const accountIds: Array<string> = Array.from(
      new Set(
        data.changes.map((change: CloudChange): string => {
          return change.accountId;
        }),
      ),
    );
    const entries: Array<{ change: CloudChange; row: JSONObject }> = [];

    for (const accountId of accountIds) {
      const index: CloudResourceIndex = await CloudChangeRecorder.loadIndex({
        projectId: data.projectId,
        provider: data.provider,
        accountId,
      });
      const account: CloudAccount | null =
        await CloudAccountService.findAccount({
          projectId: data.projectId,
          provider: data.provider,
          accountId,
        });
      const accountChanges: Array<CloudChange> = data.changes.filter(
        (change: CloudChange): boolean => {
          return change.accountId === accountId;
        },
      );
      // Which of them OneUptime AI made, through the account's Cloud AI agent.
      const attribution: CloudAiChangeAttribution | null = account?.id
        ? await CloudAiChangeAttributionReader.read({
            projectId: data.projectId,
            provider: data.provider,
            accountRecordId: account.id,
            accountId,
            changes: accountChanges,
            index,
          })
        : null;
      // Which of them OneUptime made in its own sessions: Data Security's responses.
      const ownSessions: Map<CloudChange, OneUptimeAwsSessionKey> =
        data.provider === CloudProvider.AWS
          ? await OneUptimeAwsSessions.findOwnChanges({
              projectId: data.projectId.toString(),
              changes: accountChanges,
            })
          : new Map();

      for (const change of accountChanges) {
        let resource: { id: ObjectID; name: string } | null = null;

        for (const touched of change.resources) {
          resource = index.find(touched);

          if (resource) {
            break;
          }
        }

        entries.push({
          change,
          row: buildChangeEventDbRow({
            parsed: buildCloudChangeEntry({
              change,
              resource,
              accountRecordId: account?.id || null,
              madeByOneUptimeAi: attribution
                ? attribution.match({
                    change,
                    resourceRowId: resource ? resource.id.toString() : null,
                  })
                : null,
              madeInOwnSession: ownSessions.get(change) || null,
            }),
            projectId: data.projectId,
            serviceMetadata: null,
            retentionDays: DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
          }),
        });
      }
    }

    return entries;
  }

  private static async loadIndex(data: {
    projectId: ObjectID;
    provider: CloudProvider;
    accountId: string;
  }): Promise<CloudResourceIndex> {
    const rows: Array<CloudResource> = await CloudResourceService.findBy({
      query: {
        projectId: data.projectId,
        cloudProvider: data.provider,
        cloudAccountId: QueryHelper.findWithSameText(data.accountId),
      },
      select: {
        _id: true,
        name: true,
        providerResourceId: true,
        cloudResourceType: true,
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });

    return new CloudResourceIndex(
      rows
        .filter((row: CloudResource): boolean => {
          return Boolean(row.id && row.providerResourceId);
        })
        .map((row: CloudResource) => {
          return {
            id: row.id!,
            name: row.name || "",
            providerResourceId: row.providerResourceId || "",
            type: row.cloudResourceType || "",
          };
        }),
    );
  }
}
