import DatabaseService from "./DatabaseService";
import ProjectReferencesService from "./ProjectReferencesService";
import Model from "../../Models/DatabaseModels/SecurityBlockEnforcement";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ObjectID from "../../Types/ObjectID";
import {
  SecurityBlockDestinationProvider,
  SecurityBlockEnforcementState,
} from "../../Types/SecurityBlocklist/SecurityBlockEnforcement";

/*
 * Where each block is enforced (#10338): one row per block and destination,
 * written by the reconciler alone (SecurityBlocklistReconciler) and read by
 * whoever reads the blocklist. Nobody else writes one - the model gives no
 * role a write - so nothing here checks a person's write.
 */

// The most rows one read of a project's enforcement returns.
export const SECURITY_BLOCK_ENFORCEMENT_READ_LIMIT: number = 20000;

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
   * The rows the reconciler works on for a project: every row not yet
   * removed, and every row of the blocks in force (a destination that comes
   * back after it was gone has its rows of them brought back).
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
          props: { isRoot: true },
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
              props: { isRoot: true },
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
   * Each is what the reconciler's pass of what is due brings up to date
   * (SecurityBlocklistReconciler's isRowDue), so a project is not found
   * again the next minute for the same row. One read of the rows, joined
   * to their feeds.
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
                        OR "enforcement"."lastConfirmedAt" <= $5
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
                        OR "enforcement"."lastConfirmedAt" <= "feed"."servedConfirmedAt" - ($9::double precision * INTERVAL '1 millisecond')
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
   * Rows confirmed again, all at once (#12366): what a pass over blocks
   * that did not change writes - one statement for a destination's rows,
   * not one per row. Only a row still Applied is confirmed, and never back
   * in time. Not a change to the row: its updatedAt stays when it last
   * changed.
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
