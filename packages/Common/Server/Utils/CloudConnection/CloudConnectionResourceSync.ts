import { createHash } from "crypto";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import { readCloudTags } from "../../../Types/Cloud/CloudInventory";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import {
  CloudMonitoredResource,
  buildCloudMonitoredResourceIdentifier,
} from "../../../Types/Cloud/CloudMonitoredResource";
import {
  CloudConnectionRegionCount,
  CloudConnectionTypeCount,
  sumCloudConnectionValues,
} from "../../../Types/CloudConnection/CloudConnectionTest";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import CloudResourceService, {
  CloudMonitoredResourceFindOrCreateResult,
  CloudResourceInventoryColumns,
} from "../../Services/CloudResourceService";
import CloudResourceLabelRuleEngineService from "../../Services/CloudResourceLabelRuleEngineService";
import CloudResourceOwnerRuleEngineService from "../../Services/CloudResourceOwnerRuleEngineService";
import QueryHelper from "../../Types/Database/QueryHelper";
import Select from "../../Types/Database/Select";
import logger from "../Logger";
import {
  CloudCompleteListing,
  CloudDiscoveredResource,
  CloudInventoryItem,
  CloudKnownResource,
} from "./CloudConnectorTypes";

/*
 * THE RESOURCES A CONNECTION HOLDS, KEPT IN STEP WITH WHAT ITS READS FIND.
 *
 * Every resource a read sees becomes a Cloud Resource - the same row the
 * metrics ingest files that resource's metrics under, found or created by
 * CloudResourceService.findOrCreateMonitoredResource with the identity the
 * ingest's resolver gives it - and is linked to the connection
 * (CloudResource.cloudConnectionId):
 *
 *   - a new one is created before its metrics are written, under the name
 *     the cloud gives it (an EC2 instance's Name tag) rather than its id;
 *     a row that exists keeps its name, which a person may have changed;
 *   - a row is linked only while it is linked to no other connection: two
 *     connections reading one account do not take its rows from each other,
 *     and a row another connection holds is left to it altogether - its
 *     own reads keep it (#12341);
 *   - a resource an account listed in full no longer has (an Azure
 *     subscription read to its last page) is gone from the cloud and is
 *     archived the way the silence sweep archives one - it comes back by
 *     itself if it reports again;
 *   - a resource an account listed is seen: listed is alive, so a resource
 *     with no metrics OneUptime reads does not go "not reporting".
 *
 * Resources found only from their metrics (AWS, Google Cloud) are never
 * archived here: a quiet resource is not a deleted one, and the silence
 * sweep archives those after a week.
 *
 * One read links or creates MAX_NEW_RESOURCES_PER_READ resources at most,
 * and says it has more to add - the next read comes within a minute - only
 * while that limit is what stopped it and it is getting somewhere. Until
 * #12341 any resource it did not hold counted as one to add: a project at
 * its resource budget, an account a second connection reads, or a
 * connection past 10,000 rows (only the newest 10,000 were read) left more
 * than 500 "to add" for good, and the connection was read - and its whole
 * inventory listed - back to back, every minute, for ever.
 *
 * What a read costs the database (#12360): the connection's live rows are
 * read once, without the tags and the listing's hash only an inventory
 * compares (loadHeld), and what the connection holds after it is counted
 * by the database - a row per type and Region, however many resources
 * (countHeld). An inventory reads the rows it compares in full, once.
 */

// New rows created in one read at most; the rest are created by the next.
export const MAX_NEW_RESOURCES_PER_READ: number = 500;

/*
 * Said on a read whose new resources the project's budget refused: a read
 * at the budget is a success, read again on the connection's interval.
 */
export function getResourceBudgetWarning(): string {
  const budget: number =
    CloudResourceService.getMonitoredResourceAutoCreateBudget();

  if (budget <= 0) {
    return "New cloud resources are not added: resource discovery is turned off (CLOUD_RESOURCE_AUTO_CREATE_BUDGET is 0).";
  }

  return `New cloud resources are not added: the project holds its budget of ${budget} live resources (CLOUD_RESOURCE_AUTO_CREATE_BUDGET). They are added once some are archived.`;
}

// A connection's live rows read at a time, by id (loadLinked).
export const LINKED_ROWS_PER_PAGE: number = 2000;

// The identifiers looked up in one statement (findExisting).
export const IDENTIFIERS_PER_LOOKUP: number = 1000;

export interface CloudConnectionSyncResult {
  // Live resources the connection holds after the read.
  resourceCount: number;
  resourceTypes: Array<CloudConnectionTypeCount>;
  regions: Array<CloudConnectionRegionCount>;
  newResources: number;
  archivedResources: number;
  /*
   * More were found than one read adds, and it added some: the next read,
   * within a minute, adds the rest.
   */
  hasMore: boolean;
  /*
   * The project holds as many resources as discovery creates
   * (CLOUD_RESOURCE_AUTO_CREATE_BUDGET): new ones wait until some are
   * archived, read on the connection's own interval meanwhile.
   */
  budgetReached?: boolean | undefined;
}

// A row as a read knows it: what and where the resource is (loadHeld).
interface HeldRow {
  id: ObjectID;
  resourceIdentifier: string;
  providerResourceId: string;
  cloudResourceType: string;
  name: string;
  cloudRegion: string;
  cloudAccountId: string;
  cloudResourceGroup: string;
  isArchived: boolean;
}

// And as an inventory or a cost compares it, with what it was listed with (loadLinked).
interface LinkedRow extends HeldRow {
  // The tags the row holds, for telling whether a listing changed them.
  cloudTags: Record<string, string>;
  // What the last listing said of it, hashed (getInventoryFingerprint).
  cloudInventoryFingerprint: string;
}

// The connection's live rows of one type in one Region, counted by the database (countHeld).
interface HeldCount {
  cloudResourceType: string;
  cloudRegion: string;
  count: number;
}

// A row of the project that has an identifier a read found, and who holds it.
interface ExistingRow extends LinkedRow {
  cloudConnectionId: string | null;
}

/*
 * What a read or a listing found that the connection's live rows lack, in
 * the order it is added: rows no connection holds first - linked, they
 * take nothing from the project's budget - then new ones, created.
 */
interface ToAdd<T> {
  value: T;
  existing?: ExistingRow | undefined;
}

// The columns a held row is read with.
const HELD_ROW_SELECT: Select<CloudResource> = {
  _id: true,
  resourceIdentifier: true,
  providerResourceId: true,
  cloudResourceType: true,
  name: true,
  cloudRegion: true,
  cloudAccountId: true,
  cloudResourceGroup: true,
  isArchived: true,
};

// The columns a linked row is read with: a held row's, and the tags and the listing's hash.
const LINKED_ROW_SELECT: Select<CloudResource> = {
  ...HELD_ROW_SELECT,
  cloudTags: true,
  cloudInventoryFingerprint: true,
};

// Sorted keys, all the way down: two objects that say the same hash the same.
function canonical(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(canonical);
  }

  if (value && typeof value === "object") {
    const sorted: Record<string, unknown> = {};

    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      sorted[key] = canonical((value as Record<string, unknown>)[key]);
    }

    return sorted;
  }

  return value;
}

/*
 * What a listing says of a resource, as one hash: its identity's columns
 * and the four the inventory keeps. Lists are hashed in a fixed order - a
 * cloud may list the same tags or endpoints in another order next time -
 * so only a real change changes it.
 */
export function getInventoryFingerprint(item: CloudInventoryItem): string {
  const sortedTexts: (values: Array<string>) => Array<string> = (
    values: Array<string>,
  ): Array<string> => {
    return [...values].sort();
  };

  return createHash("sha256")
    .update(
      JSON.stringify(
        canonical({
          provider: item.resource.provider,
          resourceType: item.resource.resourceType,
          providerResourceId: item.resource.providerResourceId,
          accountId: item.resource.accountId,
          region: item.resource.region,
          resourceGroup: item.resource.resourceGroup,
          tags: item.tags,
          properties: item.properties,
          relationships: sortedTexts(
            item.relationships.map(
              (relationship: CloudInventoryItem["relationships"][number]) => {
                return `${relationship.kind}|${relationship.target}|${relationship.targetType || ""}`;
              },
            ),
          ),
          endpoints: sortedTexts(item.endpoints),
        }),
      ),
      "utf8",
    )
    .digest("hex")
    .slice(0, 64);
}

/*
 * Whether a held row is gone, by what the listing read in full: a row of
 * one of an account's types listed to the last page - in the Region it is
 * in, when the listing names Regions - that the listing does not have.
 */
export function isGoneFromListing(data: {
  row: {
    cloudAccountId: string;
    cloudResourceType: string;
    cloudRegion: string;
  };
  completelyListed: Array<CloudCompleteListing>;
}): boolean {
  const account: string = data.row.cloudAccountId.toLowerCase();
  const type: string = data.row.cloudResourceType.toLowerCase();
  const region: string = data.row.cloudRegion.toLowerCase();

  return data.completelyListed.some((entry: CloudCompleteListing): boolean => {
    return (
      entry.accountId.toLowerCase() === account &&
      entry.resourceTypes.some((listed: string): boolean => {
        return listed.toLowerCase() === type;
      }) &&
      (!entry.regions ||
        entry.regions.some((listed: string): boolean => {
          return listed.toLowerCase() === region;
        }))
    );
  });
}

function countReturnedRows(rows: unknown): number {
  if (!Array.isArray(rows)) {
    return 0;
  }

  // UPDATE ... RETURNING answers [rows, count] through TypeORM's query().
  if (
    rows.length === 2 &&
    Array.isArray(rows[0]) &&
    typeof rows[1] === "number"
  ) {
    return rows[1];
  }

  return rows.length;
}

export default class CloudConnectionResourceSync {
  /*
   * Every live resource row linked to the connection, a page of
   * LINKED_ROWS_PER_PAGE at a time by id - and with `withRecentlyArchived`,
   * the LIMIT_MAX it archived last as well, whose tags a cost of theirs
   * still takes (runCosts). An archived row is otherwise looked up only
   * when a read or a listing finds its resource again (sortUnknown):
   * archived rows are never purged, and a connection whose resources churn
   * holds ever more of them.
   *
   * Until #12341 this read the 10,000 rows created last, archived ones
   * among them, so past that a connection's oldest live rows were new to
   * every read.
   */
  public static async loadLinked(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    withRecentlyArchived?: boolean | undefined;
  }): Promise<Array<LinkedRow>> {
    const linked: Array<LinkedRow> = [];

    // First, so a live row's tags are the ones a cost of its resource takes.
    if (data.withRecentlyArchived) {
      const archived: Array<CloudResource> = await CloudResourceService.findBy({
        query: {
          projectId: data.projectId,
          cloudConnectionId: data.connectionId,
          cloudResourceKind: CloudResourceKind.Resource,
          isArchived: true,
        },
        select: LINKED_ROW_SELECT,
        sort: { archivedAt: SortOrder.Descending },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

      linked.push(...CloudConnectionResourceSync.toLinkedRows(archived));
    }

    await CloudResourceService.forEachBatchByKeyset({
      query: {
        projectId: data.projectId,
        cloudConnectionId: data.connectionId,
        cloudResourceKind: CloudResourceKind.Resource,
        isArchived: false,
      },
      select: LINKED_ROW_SELECT,
      batchSize: LINKED_ROWS_PER_PAGE,
      props: { isRoot: true },
      onBatch: (rows: Array<CloudResource>): void => {
        linked.push(...CloudConnectionResourceSync.toLinkedRows(rows));
      },
    });

    return linked;
  }

  /*
   * Every live resource row linked to the connection, as a read uses them
   * - what and where each resource is - a page of LINKED_ROWS_PER_PAGE at
   * a time by id. Not their tags nor the hash of what the inventory last
   * listed: the inventory compares those, with rows of its own
   * (loadLinked), and a read has no use for them (#12360).
   */
  public static async loadHeld(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
  }): Promise<Array<HeldRow>> {
    const held: Array<HeldRow> = [];

    await CloudResourceService.forEachBatchByKeyset({
      query: {
        projectId: data.projectId,
        cloudConnectionId: data.connectionId,
        cloudResourceKind: CloudResourceKind.Resource,
        isArchived: false,
      },
      select: HELD_ROW_SELECT,
      batchSize: LINKED_ROWS_PER_PAGE,
      props: { isRoot: true },
      onBatch: (rows: Array<CloudResource>): void => {
        held.push(...CloudConnectionResourceSync.toHeldRows(rows));
      },
    });

    return held;
  }

  /*
   * What the connection holds after a read or a listing, by type and
   * Region, counted by the database in one statement: a row per type and
   * Region, however many resources it holds (#12360). Until then every
   * live row was read back, a page at a time, to be counted here.
   */
  private static async countHeld(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
  }): Promise<Array<HeldCount>> {
    const rows: unknown =
      await CloudResourceService.getRepository().manager.query(
        `SELECT COALESCE("cloudResourceType", '') AS "cloudResourceType",
            COALESCE("cloudRegion", '') AS "cloudRegion",
            COUNT(*)::int AS "count"
          FROM "CloudResource"
          WHERE "projectId" = $1
            AND "cloudConnectionId" = $2
            AND "cloudResourceKind" = $3
            AND "isArchived" = false
            AND "deletedAt" IS NULL
          GROUP BY 1, 2`,
        [
          data.projectId.toString(),
          data.connectionId.toString(),
          CloudResourceKind.Resource,
        ],
      );

    return (Array.isArray(rows) ? rows : []).map((row: unknown): HeldCount => {
      const record: Record<string, unknown> =
        row && typeof row === "object" ? (row as Record<string, unknown>) : {};

      return {
        cloudResourceType: String(record["cloudResourceType"] || ""),
        cloudRegion: String(record["cloudRegion"] || ""),
        count: Number(record["count"]) || 0,
      };
    });
  }

  private static toHeldRows(rows: Array<CloudResource>): Array<HeldRow> {
    return rows
      .filter((row: CloudResource): boolean => {
        return Boolean(row.id);
      })
      .map((row: CloudResource): HeldRow => {
        return {
          id: row.id!,
          resourceIdentifier: row.resourceIdentifier || "",
          providerResourceId: row.providerResourceId || "",
          cloudResourceType: row.cloudResourceType || "",
          name: row.name || "",
          cloudRegion: row.cloudRegion || "",
          cloudAccountId: row.cloudAccountId || "",
          cloudResourceGroup: row.cloudResourceGroup || "",
          isArchived: Boolean(row.isArchived),
        };
      });
  }

  private static toLinkedRows(rows: Array<CloudResource>): Array<LinkedRow> {
    return rows
      .filter((row: CloudResource): boolean => {
        return Boolean(row.id);
      })
      .map((row: CloudResource): LinkedRow => {
        return {
          ...CloudConnectionResourceSync.toHeldRows([row])[0]!,
          cloudTags: readCloudTags(row.cloudTags),
          cloudInventoryFingerprint: row.cloudInventoryFingerprint || "",
        };
      });
  }

  /*
   * The rows of the project, not deleted, that have these identifiers -
   * whichever connection holds them, or none - in a statement per
   * IDENTIFIERS_PER_LOOKUP, on the project's (projectId,
   * resourceIdentifier) index. Keyed by the identifier, lower-cased.
   */
  public static async findExisting(data: {
    projectId: ObjectID;
    identifiers: Array<string>;
  }): Promise<Map<string, ExistingRow>> {
    const existing: Map<string, ExistingRow> = new Map();

    for (
      let start: number = 0;
      start < data.identifiers.length;
      start += IDENTIFIERS_PER_LOOKUP
    ) {
      const identifiers: Array<string> = data.identifiers.slice(
        start,
        start + IDENTIFIERS_PER_LOOKUP,
      );

      const rows: Array<CloudResource> = await CloudResourceService.findBy({
        query: {
          projectId: data.projectId,
          resourceIdentifier: QueryHelper.any(identifiers),
        },
        select: { ...LINKED_ROW_SELECT, cloudConnectionId: true },
        skip: 0,
        limit: identifiers.length,
        props: { isRoot: true },
      });

      for (const row of rows) {
        const linkedRow: LinkedRow | undefined =
          CloudConnectionResourceSync.toLinkedRows([row])[0];

        if (linkedRow) {
          existing.set(linkedRow.resourceIdentifier.toLowerCase(), {
            ...linkedRow,
            cloudConnectionId: row.cloudConnectionId
              ? row.cloudConnectionId.toString()
              : null,
          });
        }
      }
    }

    return existing;
  }

  /*
   * Sorts out what a read or a listing found that the connection's live
   * rows lack (`unknown`, by lower-cased identifier):
   *
   *   - a row of its own (archived, or linked since its rows were read) is
   *     held: added to `held`;
   *   - a row another connection holds is that connection's, and is left
   *     to it: not linked, not created, not written;
   *   - a row no connection holds is linked, before anything is created:
   *     it takes nothing from the project's budget;
   *   - and the rest are new.
   *
   * Answers what is left to add, in that order.
   */
  private static async sortUnknown<T>(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    unknown: Array<{
      identifier: string;
      resource: CloudMonitoredResource;
      value: T;
    }>;
    // A read's rows or an inventory's: a row it finds is a linked row, for either.
    held: Map<string, HeldRow> | Map<string, LinkedRow>;
  }): Promise<Array<ToAdd<T>>> {
    if (data.unknown.length === 0) {
      return [];
    }

    const existing: Map<string, ExistingRow> =
      await CloudConnectionResourceSync.findExisting({
        projectId: data.projectId,
        identifiers: data.unknown.map(
          (entry: { resource: CloudMonitoredResource }): string => {
            return buildCloudMonitoredResourceIdentifier(entry.resource);
          },
        ),
      });

    const connectionId: string = data.connectionId.toString().toLowerCase();
    const unheld: Array<ToAdd<T>> = [];
    const created: Array<ToAdd<T>> = [];

    for (const entry of data.unknown) {
      const row: ExistingRow | undefined = existing.get(entry.identifier);

      if (!row) {
        created.push({ value: entry.value });
      } else if (!row.cloudConnectionId) {
        unheld.push({ value: entry.value, existing: row });
      } else if (row.cloudConnectionId.toLowerCase() === connectionId) {
        data.held.set(entry.identifier, row);
      }
    }

    return [...unheld, ...created];
  }

  // The live rows as the connector reads them between two listings.
  public static toKnownResources(
    rows: Array<HeldRow>,
  ): Array<CloudKnownResource> {
    return rows
      .filter((row: HeldRow): boolean => {
        return !row.isArchived && Boolean(row.providerResourceId);
      })
      .map((row: HeldRow): CloudKnownResource => {
        return {
          providerResourceId: row.providerResourceId,
          resourceType: row.cloudResourceType,
          name: row.name,
          region: row.cloudRegion,
          accountId: row.cloudAccountId,
          resourceGroup: row.cloudResourceGroup,
        };
      });
  }

  public static async sync(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    // The connection's live rows as the read began (loadHeld).
    linked: Array<HeldRow>;
    discovered: Array<CloudDiscoveredResource>;
    completelyListedAccounts: Array<string>;
  }): Promise<CloudConnectionSyncResult> {
    const linkedByIdentifier: Map<string, HeldRow> = new Map();

    for (const row of data.linked) {
      linkedByIdentifier.set(row.resourceIdentifier.toLowerCase(), row);
    }

    const discoveredIdentifiers: Set<string> = new Set<string>();
    const unknown: Array<{
      identifier: string;
      resource: CloudMonitoredResource;
      value: CloudDiscoveredResource;
    }> = [];

    for (const entry of data.discovered) {
      const identifier: string = buildCloudMonitoredResourceIdentifier(
        entry.resource,
      ).toLowerCase();

      if (discoveredIdentifiers.has(identifier)) {
        continue;
      }

      discoveredIdentifiers.add(identifier);

      if (!linkedByIdentifier.has(identifier)) {
        unknown.push({ identifier, resource: entry.resource, value: entry });
      }
    }

    const toAdd: Array<ToAdd<CloudDiscoveredResource>> =
      await CloudConnectionResourceSync.sortUnknown({
        projectId: data.projectId,
        connectionId: data.connectionId,
        unknown,
        held: linkedByIdentifier,
      });

    // 1. New resources: rows no connection holds, then new ones created; then linked.
    const newIds: Array<ObjectID> = [];
    let budgetReached: boolean = false;

    for (const { value: entry, existing } of toAdd.slice(
      0,
      MAX_NEW_RESOURCES_PER_READ,
    )) {
      if (existing) {
        newIds.push(existing.id);
        continue;
      }

      const resource: CloudMonitoredResource = entry.displayName
        ? { ...entry.resource, name: entry.displayName }
        : entry.resource;

      try {
        const result: CloudMonitoredResourceFindOrCreateResult =
          await CloudResourceService.findOrCreateMonitoredResource({
            projectId: data.projectId,
            resource,
          });

        // The project's budget is spent: nothing more is created this read.
        if (result.isOverBudget) {
          budgetReached = true;
          break;
        }

        if (result.cloudResource?.id) {
          newIds.push(result.cloudResource.id);
        }
      } catch (error) {
        logger.error(
          `Cloud connection ${data.connectionId.toString()}: a resource could not be saved: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    const newResources: number = await CloudConnectionResourceSync.link({
      projectId: data.projectId,
      connectionId: data.connectionId,
      ids: newIds,
    });

    // 2. A listed resource is alive.
    if (data.completelyListedAccounts.length > 0) {
      const listedAccounts: Set<string> = new Set(
        data.completelyListedAccounts.map((account: string): string => {
          return account.toLowerCase();
        }),
      );

      for (const entry of data.discovered) {
        const row: HeldRow | undefined = linkedByIdentifier.get(
          buildCloudMonitoredResourceIdentifier(entry.resource).toLowerCase(),
        );

        if (row && listedAccounts.has(entry.resource.accountId.toLowerCase())) {
          await CloudResourceService.recordMonitoredResourceSighting({
            cloudResourceId: row.id,
            resource: entry.resource,
          }).catch((error: unknown) => {
            logger.error(
              `Cloud connection ${data.connectionId.toString()}: a resource's sighting could not be recorded: ${
                error instanceof Error ? error.message : String(error)
              }`,
            );
          });
        }
      }
    }

    // 3. A resource gone from an account listed in full is archived.
    const gone: Array<HeldRow> = data.linked.filter((row: HeldRow): boolean => {
      return (
        !row.isArchived &&
        data.completelyListedAccounts.some((account: string): boolean => {
          return account.toLowerCase() === row.cloudAccountId.toLowerCase();
        }) &&
        !discoveredIdentifiers.has(row.resourceIdentifier.toLowerCase())
      );
    });

    const archivedResources: number = await CloudConnectionResourceSync.archive(
      {
        projectId: data.projectId,
        ids: gone.map((row: HeldRow): ObjectID => {
          return row.id;
        }),
      },
    );

    // 4. What the connection holds now, counted: exact, whoever linked what.
    const counted: Array<HeldCount> =
      await CloudConnectionResourceSync.countHeld({
        projectId: data.projectId,
        connectionId: data.connectionId,
      });

    return CloudConnectionResourceSync.summarize({
      counted,
      newResources,
      archivedResources,
      hasMore: CloudConnectionResourceSync.hasMore({
        toAdd: toAdd.length,
        added: newResources,
        budgetReached,
      }),
      budgetReached,
    });
  }

  /*
   * Whether a read has more to add on the next one, within a minute: only
   * while MAX_NEW_RESOURCES_PER_READ is what stopped it, and it added some
   * - not while the budget refuses new ones, nor while nothing it tries is
   * taken. Those wait for the connection's next read on its interval.
   */
  public static hasMore(data: {
    toAdd: number;
    added: number;
    budgetReached: boolean;
  }): boolean {
    return (
      data.toAdd > MAX_NEW_RESOURCES_PER_READ &&
      data.added > 0 &&
      !data.budgetReached
    );
  }

  /*
   * What an inventory listed (CloudInventory), kept on the connection's
   * resources:
   *
   *   - a listed resource the connection holds gets what the inventory
   *     knows of it, and is alive (CloudResourceService.recordInventoryListing)
   *     - or, when the listing says what the last one said
   *     (getInventoryFingerprint), is only marked listed, together with
   *     every other such row, in one statement per thousand rows;
   *   - a listed resource it does not hold is found or created - with its
   *     tags already on it, so label and owner rules can match them - and
   *     linked, as a read's resources are; one another connection holds is
   *     that connection's to list, and is left to it;
   *   - a resource of a type the inventory listed in full for its account
   *     and Region (isGoneFromListing), which the listing no longer has, is
   *     gone from the cloud and is archived, the way a read archives an
   *     Azure resource. A type listed only in part, or a Region the listing
   *     did not read, says nothing about what is missing from it.
   */
  public static async syncInventory(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    items: Array<CloudInventoryItem>;
    completelyListed: Array<CloudCompleteListing>;
    listedAt: Date;
  }): Promise<CloudConnectionSyncResult> {
    const linked: Array<LinkedRow> =
      await CloudConnectionResourceSync.loadLinked({
        projectId: data.projectId,
        connectionId: data.connectionId,
      });
    const linkedByIdentifier: Map<string, LinkedRow> = new Map();

    for (const row of linked) {
      linkedByIdentifier.set(row.resourceIdentifier.toLowerCase(), row);
    }

    const listedIdentifiers: Set<string> = new Set<string>();
    const listed: Array<{ identifier: string; item: CloudInventoryItem }> = [];
    const unknown: Array<{
      identifier: string;
      resource: CloudMonitoredResource;
      value: CloudInventoryItem;
    }> = [];

    for (const item of data.items) {
      const identifier: string = buildCloudMonitoredResourceIdentifier(
        item.resource,
      ).toLowerCase();

      if (listedIdentifiers.has(identifier)) {
        continue;
      }

      listedIdentifiers.add(identifier);
      listed.push({ identifier, item });

      if (!linkedByIdentifier.has(identifier)) {
        unknown.push({ identifier, resource: item.resource, value: item });
      }
    }

    const toAdd: Array<ToAdd<CloudInventoryItem>> =
      await CloudConnectionResourceSync.sortUnknown({
        projectId: data.projectId,
        connectionId: data.connectionId,
        unknown,
        held: linkedByIdentifier,
      });

    const unchanged: Array<ObjectID> = [];

    for (const { identifier, item } of listed) {
      const row: LinkedRow | undefined = linkedByIdentifier.get(identifier);

      // Another connection's, or one to add (below).
      if (!row) {
        continue;
      }

      const inventory: CloudResourceInventoryColumns =
        CloudConnectionResourceSync.inventoryColumnsOf(item);

      // Said the same as last time: marked listed below, with the others.
      if (
        row.cloudInventoryFingerprint &&
        row.cloudInventoryFingerprint === inventory.cloudInventoryFingerprint
      ) {
        unchanged.push(row.id);
        continue;
      }

      try {
        await CloudResourceService.recordInventoryListing({
          cloudResourceId: row.id,
          resource: item.resource,
          inventory,
          listedAt: data.listedAt,
        });

        /*
         * A listing writes no feed and runs no hooks, so a resource whose
         * tags changed - or that a read found before the inventory gave it
         * any - has the label and owner rules run on it here: a rule on a
         * tag sees the tag.
         */
        if (
          Object.keys(item.tags).length > 0 &&
          !CloudConnectionResourceSync.sameTags(row.cloudTags, item.tags)
        ) {
          await CloudConnectionResourceSync.applyRules({
            projectId: data.projectId,
            cloudResourceId: row.id,
          });
        }
      } catch (error) {
        logger.error(
          `Cloud connection ${data.connectionId.toString()}: a resource's listing could not be recorded: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    if (unchanged.length > 0) {
      await CloudResourceService.markListedUnchanged({
        projectId: data.projectId,
        cloudResourceIds: unchanged,
        listedAt: data.listedAt,
      }).catch((error: unknown) => {
        logger.error(
          `Cloud connection ${data.connectionId.toString()}: its listed resources could not be marked listed: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      });
    }

    /*
     * 1. Listed resources the connection does not hold: rows no connection
     * holds, then new ones created; then linked.
     */
    const newIds: Array<ObjectID> = [];
    let budgetReached: boolean = false;

    for (const { value: item, existing } of toAdd.slice(
      0,
      MAX_NEW_RESOURCES_PER_READ,
    )) {
      const resource: CloudMonitoredResource = item.displayName
        ? { ...item.resource, name: item.displayName }
        : item.resource;

      try {
        // A row no connection holds (ingest's): linked, and given the listing.
        if (existing) {
          newIds.push(existing.id);

          await CloudResourceService.recordInventoryListing({
            cloudResourceId: existing.id,
            resource: item.resource,
            inventory: CloudConnectionResourceSync.inventoryColumnsOf(item),
            listedAt: data.listedAt,
          });

          continue;
        }

        const result: CloudMonitoredResourceFindOrCreateResult =
          await CloudResourceService.findOrCreateMonitoredResource({
            projectId: data.projectId,
            resource,
            inventory: CloudConnectionResourceSync.inventoryColumnsOf(item),
          });

        // The project's budget is spent: nothing more is created this listing.
        if (result.isOverBudget) {
          budgetReached = true;
          break;
        }

        if (result.cloudResource?.id) {
          newIds.push(result.cloudResource.id);

          // A row that was there already (made since it was looked up) gets the listing too.
          if (!result.created) {
            await CloudResourceService.recordInventoryListing({
              cloudResourceId: result.cloudResource.id,
              resource: item.resource,
              inventory: CloudConnectionResourceSync.inventoryColumnsOf(item),
              listedAt: data.listedAt,
            });
          }
        }
      } catch (error) {
        logger.error(
          `Cloud connection ${data.connectionId.toString()}: a listed resource could not be saved: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    const newResources: number = await CloudConnectionResourceSync.link({
      projectId: data.projectId,
      connectionId: data.connectionId,
      ids: newIds,
    });

    // 2. Gone: of a type listed in full for its account and Region, and not listed.
    const gone: Array<LinkedRow> = linked.filter((row: LinkedRow): boolean => {
      return (
        !row.isArchived &&
        !listedIdentifiers.has(row.resourceIdentifier.toLowerCase()) &&
        isGoneFromListing({ row, completelyListed: data.completelyListed })
      );
    });

    const archivedResources: number = await CloudConnectionResourceSync.archive(
      {
        projectId: data.projectId,
        ids: gone.map((row: LinkedRow): ObjectID => {
          return row.id;
        }),
      },
    );

    const counted: Array<HeldCount> =
      await CloudConnectionResourceSync.countHeld({
        projectId: data.projectId,
        connectionId: data.connectionId,
      });

    return CloudConnectionResourceSync.summarize({
      counted,
      newResources,
      archivedResources,
      hasMore: CloudConnectionResourceSync.hasMore({
        toAdd: toAdd.length,
        added: newResources,
        budgetReached,
      }),
      budgetReached,
    });
  }

  // Whether two tag maps say the same, whatever order their keys are in.
  public static sameTags(
    one: Record<string, string>,
    other: Record<string, string>,
  ): boolean {
    const oneKeys: Array<string> = Object.keys(one).sort();
    const otherKeys: Array<string> = Object.keys(other).sort();

    return (
      oneKeys.length === otherKeys.length &&
      oneKeys.every((key: string, index: number): boolean => {
        return key === otherKeys[index] && one[key] === other[key];
      })
    );
  }

  // The label rules, then the owner rules, as a create runs them.
  private static async applyRules(data: {
    projectId: ObjectID;
    cloudResourceId: ObjectID;
  }): Promise<void> {
    const resource: CloudResource = new CloudResource();
    resource.id = data.cloudResourceId;
    resource.projectId = data.projectId;

    await CloudResourceLabelRuleEngineService.applyRulesToCloudResource(
      resource,
    );
    await CloudResourceOwnerRuleEngineService.applyRulesToCloudResource(
      resource,
    );
  }

  public static inventoryColumnsOf(
    item: CloudInventoryItem,
  ): CloudResourceInventoryColumns {
    return {
      cloudTags: item.tags,
      cloudProperties: item.properties,
      cloudRelationships: item.relationships,
      cloudEndpoints: item.endpoints,
      cloudInventoryFingerprint: getInventoryFingerprint(item),
    };
  }

  // Links rows no connection holds to this one; how many it took.
  private static async link(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    ids: Array<ObjectID>;
  }): Promise<number> {
    if (data.ids.length === 0) {
      return 0;
    }

    const rows: unknown =
      await CloudResourceService.getRepository().manager.query(
        `UPDATE "CloudResource"
          SET "cloudConnectionId" = $1
          WHERE "projectId" = $2
            AND "_id" = ANY($3::uuid[])
            AND "cloudConnectionId" IS NULL
            AND "deletedAt" IS NULL
          RETURNING "_id"`,
        [
          data.connectionId.toString(),
          data.projectId.toString(),
          data.ids.map((id: ObjectID): string => {
            return id.toString();
          }),
        ],
      );

    return countReturnedRows(rows);
  }

  // Archives rows gone from the cloud, the way the silence sweep does; how many.
  private static async archive(data: {
    projectId: ObjectID;
    ids: Array<ObjectID>;
  }): Promise<number> {
    if (data.ids.length === 0) {
      return 0;
    }

    const rows: unknown =
      await CloudResourceService.getRepository().manager.query(
        `UPDATE "CloudResource"
          SET "isArchived" = true,
            "archivedAt" = $3,
            "autoArchivedAt" = $3,
            "archivedByUserId" = NULL,
            "otelCollectorStatus" = 'disconnected',
            "healthSeverity" = NULL,
            "updatedAt" = CURRENT_TIMESTAMP
          WHERE "projectId" = $1
            AND "_id" = ANY($2::uuid[])
            AND "isArchived" = false
            AND "deletedAt" IS NULL
          RETURNING "_id"`,
        [
          data.projectId.toString(),
          data.ids.map((id: ObjectID): string => {
            return id.toString();
          }),
          new Date(),
        ],
      );

    return countReturnedRows(rows);
  }

  private static summarize(data: {
    counted: Array<HeldCount>;
    newResources: number;
    archivedResources: number;
    hasMore: boolean;
    budgetReached: boolean;
  }): CloudConnectionSyncResult {
    const counted: Array<HeldCount> = data.counted;

    return {
      resourceCount: counted.reduce((total: number, entry: HeldCount) => {
        return total + entry.count;
      }, 0),
      resourceTypes: sumCloudConnectionValues(
        counted.map((entry: HeldCount): { value: string; count: number } => {
          return { value: entry.cloudResourceType, count: entry.count };
        }),
      ).map((entry: { value: string; count: number }) => {
        return { type: entry.value, count: entry.count };
      }),
      regions: sumCloudConnectionValues(
        counted.map((entry: HeldCount): { value: string; count: number } => {
          return { value: entry.cloudRegion, count: entry.count };
        }),
      ).map((entry: { value: string; count: number }) => {
        return { region: entry.value, count: entry.count };
      }),
      newResources: data.newResources,
      archivedResources: data.archivedResources,
      hasMore: data.hasMore,
      budgetReached: data.budgetReached,
    };
  }
}
