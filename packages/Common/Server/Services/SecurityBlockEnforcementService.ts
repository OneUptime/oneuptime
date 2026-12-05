import DatabaseService from "./DatabaseService";
import ProjectReferencesService from "./ProjectReferencesService";
import Model from "../../Models/DatabaseModels/SecurityBlockEnforcement";
import { OnFind } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ObjectID from "../../Types/ObjectID";
import {
  SecurityBlockDestinationProvider,
  SecurityBlockEnforcementState,
  getSecurityBlockEnforcementConfirmedAt,
} from "../../Types/SecurityBlocklist/SecurityBlockEnforcement";

/*
 * Where each block is enforced (#10338): one row per block and destination,
 * written by the reconciler alone (SecurityBlocklistReconciler) and read by
 * whoever reads the blocklist. Nobody else writes one - the model gives no
 * role a write - so nothing here checks a person's write.
 *
 * When a destination was last read back is kept once for the destination
 * (#12499), in SecurityBlockDestinationConfirmation, which only this
 * service reads and writes: a read-back that changes nothing renews that
 * one row, not a row per block. Every row read here is given the
 * confirmation that comes to (getSecurityBlockEnforcementConfirmedAt).
 */

// The most rows one read of a project's enforcement returns.
export const SECURITY_BLOCK_ENFORCEMENT_READ_LIMIT: number = 20000;

// Each destination's last read-back (#12499).
const CONFIRMATION_TABLE: string = '"SecurityBlockDestinationConfirmation"';

const ENFORCEMENT_SELECT: {
  _id: true;
  projectId: true;
  securityBlockId: true;
  destinationKey: true;
  destinationName: true;
  provider: true;
  connectionId: true;
  state: true;
  appliedAt: true;
  lastConfirmedAt: true;
  providerRef: true;
  error: true;
  errorReason: true;
  failedAttempts: true;
  retryAt: true;
} = {
  _id: true,
  projectId: true,
  securityBlockId: true,
  destinationKey: true,
  destinationName: true,
  provider: true,
  connectionId: true,
  state: true,
  appliedAt: true,
  lastConfirmedAt: true,
  providerRef: true,
  error: true,
  errorReason: true,
  failedAttempts: true,
  retryAt: true,
};

function readDate(value: unknown): Date | null {
  if (!(value instanceof Date) && typeof value !== "string") {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isFinite(date.getTime()) ? date : null;
}

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * The reconciler's rows name only blocks it read itself: refusing one
   * would lose what a destination holds.
   */
  protected override checksServerWrites(): boolean {
    return false;
  }

  /*
   * Every row read is given its confirmation as a reader is to know it
   * (#12499): an Applied row whose own lastConfirmedAt is set reads its
   * destination's last read-back when that is later, all of them in one
   * read. So the Blocklist page, a case's steps, a playbook, an automatic
   * response and the API all read when a destination last confirmed the
   * block, though a read-back that changes nothing renews only its
   * destination's row. The reconciler reads each row's own instead
   * (findForReconcile): what it compares and writes.
   *
   * In the read rather than on the way out of the API
   * (BaseAPI.onBeforeSendRecords), as the server reads the rows too. A
   * hook after the query costs a table realtime's shortcut for readers of
   * every record (readsEveryRecordInProject), and this one sends no live
   * updates.
   */
  protected override async onFindSuccess(
    onFind: OnFind<Model>,
    items: Array<Model>,
  ): Promise<OnFind<Model>> {
    await this.addDestinationConfirmations(items);

    return { ...onFind, carryForward: items };
  }

  private async addDestinationConfirmations(
    items: Array<Model>,
  ): Promise<void> {
    const byId: Map<string, Array<Model>> = new Map();

    for (const item of items) {
      const id: string = item._id?.toString() || "";

      if (!item.lastConfirmedAt || !ObjectID.isValidUUID(id)) {
        continue;
      }

      const ofId: Array<Model> = byId.get(id) || [];
      ofId.push(item);
      byId.set(id, ofId);
    }

    if (byId.size === 0) {
      return;
    }

    const rows: unknown = await this.getRepository().manager.query(
      `SELECT "enforcement"."_id" AS "id", "confirmation"."confirmedAt" AS "confirmedAt"
        FROM "SecurityBlockEnforcement" AS "enforcement"
        INNER JOIN ${CONFIRMATION_TABLE} AS "confirmation"
          ON "confirmation"."projectId" = "enforcement"."projectId"
          AND "confirmation"."destinationKey" = "enforcement"."destinationKey"
        WHERE "enforcement"."_id" = ANY($1::uuid[])
          AND "enforcement"."state" = $2
          AND "enforcement"."lastConfirmedAt" IS NOT NULL`,
      [Array.from(byId.keys()), SecurityBlockEnforcementState.Applied],
    );

    for (const row of Array.isArray(rows) ? rows : []) {
      const record: Record<string, unknown> =
        row && typeof row === "object" ? (row as Record<string, unknown>) : {};
      const destinationConfirmedAt: Date | null = readDate(
        record["confirmedAt"],
      );

      for (const item of byId.get(String(record["id"] || "")) || []) {
        const confirmedAt: Date | null = getSecurityBlockEnforcementConfirmedAt(
          {
            state: SecurityBlockEnforcementState.Applied,
            lastConfirmedAt: item.lastConfirmedAt,
            destinationConfirmedAt,
          },
        );

        if (confirmedAt) {
          item.lastConfirmedAt = confirmedAt;
        }
      }
    }
  }

  /*
   * The rows the reconciler works on for a project: every row not yet
   * removed, and every row of the blocks in force (a destination that comes
   * back after it was gone has its rows of them brought back). Each with
   * its own confirmation, not its destination's (#12499): the reconciler
   * compares what it writes with what the row holds.
   */
  @CaptureSpan()
  public async findForReconcile(data: {
    projectId: ObjectID;
    activeBlockIds: Array<ObjectID>;
  }): Promise<Array<Model>> {
    const [unsettled, ofActive]: [Array<Model>, Array<Model>] =
      await Promise.all([
        this.findBy({
          query: {
            projectId: data.projectId,
            state: QueryHelper.notEquals(SecurityBlockEnforcementState.Removed),
          },
          select: ENFORCEMENT_SELECT,
          skip: 0,
          limit: SECURITY_BLOCK_ENFORCEMENT_READ_LIMIT,
          props: { isRoot: true, ignoreHooks: true },
        }),
        data.activeBlockIds.length === 0
          ? Promise.resolve([])
          : this.findBy({
              query: {
                projectId: data.projectId,
                securityBlockId: QueryHelper.any(data.activeBlockIds),
                state: SecurityBlockEnforcementState.Removed,
              },
              select: ENFORCEMENT_SELECT,
              skip: 0,
              limit: SECURITY_BLOCK_ENFORCEMENT_READ_LIMIT,
              props: { isRoot: true, ignoreHooks: true },
            }),
      ]);

    return [...unsettled, ...ofActive];
  }

  // A block's rows, as a page or a step reads where it is enforced.
  @CaptureSpan()
  public async findForBlocks(data: {
    projectId: ObjectID;
    securityBlockIds: Array<ObjectID>;
  }): Promise<Array<Model>> {
    if (data.securityBlockIds.length === 0) {
      return [];
    }

    return await this.findBy({
      query: {
        projectId: data.projectId,
        securityBlockId: QueryHelper.any(data.securityBlockIds),
      },
      select: ENFORCEMENT_SELECT,
      skip: 0,
      limit: SECURITY_BLOCK_ENFORCEMENT_READ_LIMIT,
      props: { isRoot: true },
    });
  }

  /*
   * The projects with a row due (#12162), for the reconciler's
   * every-minute pass: a page of them in id order, the first `limit` after
   * `after`, so reading page after page reaches them all (#12379). A row not
   * yet removed is due when:
   *
   *   - its retry is due;
   *   - with no retry waiting, at a destination that asks a provider: it is
   *     Applied and was confirmed at readBackBefore or earlier (or never),
   *     or it is Pending or Removing and changed after pendingSince;
   *   - with no retry waiting, at a feed: its firewall fetched the feed
   *     feedConfirmationLagInMs or more after the row was last confirmed,
   *     or, Pending or Removing and changed after pendingSince, fetched it
   *     since the row last changed.
   *
   * A row's confirmation is the later of its own and its destination's
   * (getSecurityBlockEnforcementConfirmedAt, #12499), as the reconciler's
   * pass of what is due reads it (SecurityBlocklistReconciler's isRowDue),
   * so a project is not found again the next minute for the same row. One
   * read of the rows, joined to their feeds and their destinations' last
   * read-backs.
   */
  @CaptureSpan()
  public async findProjectIdsDue(data: {
    now: Date;
    readBackBefore: Date;
    pendingSince: Date;
    feedConfirmationLagInMs: number;
    after: ObjectID | null;
    limit: number;
  }): Promise<Array<ObjectID>> {
    const parameters: Array<unknown> = [
      SecurityBlockEnforcementState.Removed,
      data.now,
      SecurityBlockDestinationProvider.Feed,
      SecurityBlockEnforcementState.Applied,
      data.readBackBefore,
      SecurityBlockEnforcementState.Pending,
      SecurityBlockEnforcementState.Removing,
      data.pendingSince,
      Math.max(0, Math.round(data.feedConfirmationLagInMs)),
      data.limit,
    ];

    if (data.after) {
      parameters.push(data.after.toString());
    }

    const rows: unknown = await this.getRepository().manager.query(
      `SELECT DISTINCT "enforcement"."projectId"
        FROM "SecurityBlockEnforcement" AS "enforcement"
        LEFT JOIN "SecurityBlocklistFeed" AS "feed"
          ON "enforcement"."provider" = $3
          AND "feed"."_id" = "enforcement"."connectionId"
          AND "feed"."deletedAt" IS NULL
        LEFT JOIN ${CONFIRMATION_TABLE} AS "confirmation"
          ON "confirmation"."projectId" = "enforcement"."projectId"
          AND "confirmation"."destinationKey" = "enforcement"."destinationKey"
        WHERE "enforcement"."deletedAt" IS NULL
          AND "enforcement"."state" <> $1
          ${data.after ? `AND "enforcement"."projectId" > $11` : ""}
          AND (
            "enforcement"."retryAt" <= $2
            OR (
              "enforcement"."retryAt" IS NULL
              AND (
                (
                  "enforcement"."provider" <> $3
                  AND (
                    (
                      "enforcement"."state" = $4
                      AND (
                        "enforcement"."lastConfirmedAt" IS NULL
                        OR GREATEST("enforcement"."lastConfirmedAt", "confirmation"."confirmedAt") <= $5
                      )
                    )
                    OR (
                      "enforcement"."state" IN ($6, $7)
                      AND "enforcement"."updatedAt" > $8
                    )
                  )
                )
                OR (
                  "feed"."servedConfirmedAt" IS NOT NULL
                  AND (
                    (
                      "enforcement"."state" = $4
                      AND (
                        "enforcement"."lastConfirmedAt" IS NULL
                        OR GREATEST("enforcement"."lastConfirmedAt", "confirmation"."confirmedAt") <= "feed"."servedConfirmedAt" - ($9::double precision * INTERVAL '1 millisecond')
                      )
                    )
                    OR (
                      "enforcement"."state" IN ($6, $7)
                      AND "enforcement"."updatedAt" > $8
                      AND "enforcement"."updatedAt" < "feed"."servedConfirmedAt"
                    )
                  )
                )
              )
            )
          )
        ORDER BY "enforcement"."projectId"
        LIMIT $10`,
      parameters,
    );

    return (Array.isArray(rows) ? rows : [])
      .map((row: unknown): string => {
        return String(
          (row && typeof row === "object"
            ? (row as Record<string, unknown>)["projectId"]
            : "") || "",
        );
      })
      .filter((id: string): boolean => {
        return ObjectID.isValidUUID(id);
      })
      .map((id: string): ObjectID => {
        return new ObjectID(id);
      });
  }

  /*
   * When each of a project's destinations was last read back and found to
   * hold its blocks (#12499), by destination key: what the reconciler
   * works out a row's confirmation with.
   */
  @CaptureSpan()
  public async findDestinationConfirmations(
    projectId: ObjectID,
  ): Promise<Map<string, Date>> {
    const rows: unknown = await this.getRepository().manager.query(
      `SELECT "destinationKey", "confirmedAt"
        FROM ${CONFIRMATION_TABLE}
        WHERE "projectId" = $1`,
      [projectId.toString()],
    );
    const confirmations: Map<string, Date> = new Map();

    for (const row of Array.isArray(rows) ? rows : []) {
      const record: Record<string, unknown> =
        row && typeof row === "object" ? (row as Record<string, unknown>) : {};
      const confirmedAt: Date | null = readDate(record["confirmedAt"]);

      if (typeof record["destinationKey"] === "string" && confirmedAt) {
        confirmations.set(record["destinationKey"], confirmedAt);
      }
    }

    return confirmations;
  }

  /*
   * A destination read back and found to hold its blocks (#12499): what a
   * reconciler pass writes in place of every row it confirmed, in two
   * statements.
   *
   * First, every other Applied row of the destination with a confirmation
   * of its own has it cleared: a row this read-back did not find - its
   * block gone, or past what one pass reads - is not confirmed by it, and
   * reads unconfirmed until a read-back finds it. A pass that finds every
   * block clears no row. Then the destination's confirmation moves to
   * confirmedAt, when that is refreshInMs or more after the one kept: a
   * pass a minute after the last writes nothing. Never back in time.
   */
  @CaptureSpan()
  public async confirmDestination(data: {
    projectId: ObjectID;
    destinationKey: string;
    // The rows the read-back found, each left Applied.
    confirmedIds: Array<ObjectID>;
    confirmedAt: Date;
    refreshInMs: number;
  }): Promise<void> {
    const confirmedIds: Array<string> = Array.from(
      new Set(
        data.confirmedIds
          .map((id: ObjectID): string => {
            return id.toString();
          })
          .filter((id: string): boolean => {
            return ObjectID.isValidUUID(id);
          }),
      ),
    );

    await this.getRepository().manager.query(
      `UPDATE "SecurityBlockEnforcement"
        SET "lastConfirmedAt" = NULL
        WHERE "projectId" = $1
          AND "destinationKey" = $2
          AND "state" = $3
          AND "deletedAt" IS NULL
          AND "lastConfirmedAt" IS NOT NULL
          AND NOT ("_id" = ANY($4::uuid[]))`,
      [
        data.projectId.toString(),
        data.destinationKey,
        SecurityBlockEnforcementState.Applied,
        confirmedIds,
      ],
    );

    await this.getRepository().manager.query(
      `INSERT INTO ${CONFIRMATION_TABLE} ("projectId", "destinationKey", "confirmedAt", "version")
        VALUES ($1, $2, $3, 1)
        ON CONFLICT ("projectId", "destinationKey") DO UPDATE
          SET "confirmedAt" = EXCLUDED."confirmedAt",
            "updatedAt" = now(),
            "version" = ${CONFIRMATION_TABLE}."version" + 1
          WHERE ${CONFIRMATION_TABLE}."confirmedAt" <= EXCLUDED."confirmedAt" - ($4::double precision * INTERVAL '1 millisecond')`,
      [
        data.projectId.toString(),
        data.destinationKey,
        data.confirmedAt,
        Math.max(0, Math.round(data.refreshInMs)),
      ],
    );
  }

  /*
   * Rows confirmed by a read-back that had no confirmation of their own
   * (#12366, #12499) - one whose own a read-back that did not find it
   * cleared - all at once: one statement for a destination's rows, not one
   * per row. A row with one of its own is confirmed by its destination's
   * (confirmDestination). Only a row still Applied is confirmed, and never
   * back in time. Not a change to the row: its updatedAt stays when it
   * last changed.
   */
  @CaptureSpan()
  public async confirmByIds(data: {
    ids: Array<ObjectID>;
    confirmedAt: Date;
  }): Promise<void> {
    const ids: Array<string> = Array.from(
      new Set(
        data.ids
          .map((id: ObjectID): string => {
            return id.toString();
          })
          .filter((id: string): boolean => {
            return ObjectID.isValidUUID(id);
          }),
      ),
    );

    for (
      let start: number = 0;
      start < ids.length;
      start += DatabaseService.SET_UPDATE_CHUNK_SIZE
    ) {
      await this.getRepository().manager.query(
        `UPDATE "SecurityBlockEnforcement"
          SET "lastConfirmedAt" = $1
          WHERE "_id" = ANY($2::uuid[])
            AND "state" = $3
            AND "deletedAt" IS NULL
            AND ("lastConfirmedAt" IS NULL OR "lastConfirmedAt" < $1)`,
        [
          data.confirmedAt,
          ids.slice(start, start + DatabaseService.SET_UPDATE_CHUNK_SIZE),
          SecurityBlockEnforcementState.Applied,
        ],
      );
    }
  }
}

export default new Service();
