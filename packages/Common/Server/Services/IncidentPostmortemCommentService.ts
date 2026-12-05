import ProjectReferencesService from "./ProjectReferencesService";
import TeamMemberService from "./TeamMemberService";
import Model from "../../Models/DatabaseModels/IncidentPostmortemComment";
import User from "../../Models/DatabaseModels/User";
import CountBy from "../Types/Database/CountBy";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import { applyIncidentRelatedRecordPrivacyFilter } from "../Utils/Incident/IncidentPrivacyFilter";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import CallerPermission from "../Utils/Permission/CallerPermission";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import PositiveNumber from "../../Types/PositiveNumber";

/*
 * THE COMMENTS ON AN INCIDENT'S POSTMORTEM (IncidentPostmortemComment,
 * #12073): a thread on words of the postmortem or on all of it, its
 * replies, and whether it is resolved.
 *
 *   - Read like the incident: a private incident's comments are its own
 *     team's (applyIncidentRelatedRecordPrivacyFilter on every read, count,
 *     update and delete, as its notes are).
 *   - A reply answers the comment that starts its thread, on the same
 *     incident; it quotes nothing and is never resolved on its own.
 *   - What a comment says, and whom it mentions, is changed by the person
 *     who wrote it alone, and a comment is deleted by them or by the
 *     project's owners and admins. Anyone who may edit comments resolves and
 *     reopens a thread: who resolved it, and when, are OneUptime's to write.
 *   - The people a comment mentions are kept only when they are members of
 *     the project, never the person who wrote it, and are told by the
 *     Workers within a minute (PostmortemMentionNotifications), each once
 *     however often the comment is edited.
 */

// The longest comment kept, in characters.
export const MAX_POSTMORTEM_COMMENT_LENGTH: number = 10000;

// The most people one comment mentions.
export const MAX_POSTMORTEM_COMMENT_MENTIONS: number = 25;

// The words a thread quotes, cut to what is kept.
export const MAX_POSTMORTEM_COMMENT_QUOTE_LENGTH: number = 2000;

// The roles that delete anyone's comment: the project's owners and admins.
const MODERATOR_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
];

const INCIDENT_KEYS: Array<string> = ["incidentId", "incident"];
const THREAD_KEYS: Array<string> = ["threadId", "thread"];
const RESOLVED_BY_USER_KEYS: Array<string> = [
  "resolvedByUserId",
  "resolvedByUser",
];

interface PendingCommentUpdateStamps {
  markEdited?: boolean | undefined;
  isMentionNotificationPending?: boolean | undefined;
  isResolved?: boolean | undefined;
}

export const normalizeCommentNote: (value: unknown) => string = (
  value: unknown,
): string => {
  const note: string = typeof value === "string" ? value.trim() : "";

  if (!note) {
    throw new BadDataException(
      "A comment needs some words. Write what you want to say, then post it.",
    );
  }

  if (note.length > MAX_POSTMORTEM_COMMENT_LENGTH) {
    throw new BadDataException(
      `This comment is longer than ${MAX_POSTMORTEM_COMMENT_LENGTH} characters. Shorten it, or split it into replies.`,
    );
  }

  return note;
};

export const normalizeQuotedText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const quote: string = value.trim();

  if (!quote) {
    return null;
  }

  return quote.length > MAX_POSTMORTEM_COMMENT_QUOTE_LENGTH
    ? `${quote.slice(0, MAX_POSTMORTEM_COMMENT_QUOTE_LENGTH - 1)}…`
    : quote;
};

// The ids a comment says it mentions: ids, each once, lower case.
export const readMentionedUserIds: (value: unknown) => Array<string> = (
  value: unknown,
): Array<string> => {
  if (value === null || value === undefined) {
    return [];
  }

  if (!Array.isArray(value)) {
    throw new BadDataException(
      "Mentioned User IDs must be a list of the IDs of the people the comment mentions.",
    );
  }

  const ids: Array<string> = [];

  for (const entry of value) {
    const id: string = String(
      entry && typeof entry === "object" && "_id" in entry
        ? (entry as { _id: unknown })._id
        : entry,
    )
      .trim()
      .toLowerCase();

    if (!ObjectID.isValidUUID(id)) {
      throw new BadDataException(
        "Mentioned User IDs must be a list of the IDs of the people the comment mentions.",
      );
    }

    if (!ids.includes(id)) {
      ids.push(id);
    }
  }

  if (ids.length > MAX_POSTMORTEM_COMMENT_MENTIONS) {
    throw new BadDataException(
      `A comment mentions at most ${MAX_POSTMORTEM_COMMENT_MENTIONS} people. Mention fewer, or post another comment.`,
    );
  }

  return ids;
};

const isSameId: (
  a: ObjectID | string | null | undefined,
  b: ObjectID | string | null | undefined,
) => boolean = (
  a: ObjectID | string | null | undefined,
  b: ObjectID | string | null | undefined,
): boolean => {
  return (
    Boolean(a) &&
    Boolean(b) &&
    a!.toString().toLowerCase() === b!.toString().toLowerCase()
  );
};

const isOneUptime: (props: DatabaseCommonInteractionProps) => boolean = (
  props: DatabaseCommonInteractionProps,
): boolean => {
  return Boolean(props.isRoot || props.isMasterAdmin);
};

export class Service extends ProjectReferencesService<Model> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  /*
   * Server-owned columns decided during onBeforeUpdate and written in
   * onUpdatePermitted once DatabaseService's column permission check has
   * passed (editedAt, isMentionNotificationPending, resolvedAt,
   * resolvedByUserId). Keyed by UpdateBy so concurrent updates never collide
   * and rejected updates are garbage-collected cleanly.
   */
  private readonly pendingUpdateStamps: WeakMap<
    UpdateBy<Model>,
    PendingCommentUpdateStamps
  > = new WeakMap<UpdateBy<Model>, PendingCommentUpdateStamps>();

  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = applyIncidentRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  /*
   * The read hook keeps a comment of a private incident to that incident's
   * owners, by the incident it names. See DatabaseService.
   */
  public override getColumnsReadHooksNarrowBy(): Array<string> {
    return ["incidentId"];
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyIncidentRelatedRecordPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  /*
   * The people mentioned who are members of the project, the author left
   * out: nobody is told about mentioning themselves.
   */
  private async keepMembersMentioned(data: {
    projectId: ObjectID | undefined;
    userIds: Array<string>;
    authorUserId: ObjectID | undefined;
  }): Promise<Array<string>> {
    const candidates: Array<string> = data.userIds.filter(
      (id: string): boolean => {
        return !isSameId(id, data.authorUserId);
      },
    );

    if (candidates.length === 0 || !data.projectId) {
      return [];
    }

    const members: Array<User> =
      await TeamMemberService.filterUsersToProjectMembers({
        projectId: data.projectId,
        users: candidates.map((id: string): User => {
          const user: User = new User();
          user.id = new ObjectID(id);
          return user;
        }),
      });

    const memberIds: Set<string> = new Set<string>(
      members.map((user: User): string => {
        return user.id!.toString().toLowerCase();
      }),
    );

    return candidates.filter((id: string): boolean => {
      return memberIds.has(id);
    });
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    const data: Record<string, unknown> = createBy.data as unknown as Record<
      string,
      unknown
    >;
    const projectId: ObjectID | undefined =
      createBy.data.projectId || createBy.props.tenantId;

    createBy.data.note = normalizeCommentNote(data["note"]);

    const incidentId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      data,
      INCIDENT_KEYS,
      "Incident",
    );
    const threadId: ObjectID | null = RelationIdUtil.readConsistent(
      data,
      THREAD_KEYS,
      "Thread",
    );

    if (threadId) {
      // A reply answers the first comment of a thread, on the same incident.
      const thread: Model | null = await this.findOneBy({
        query: {
          _id: threadId.toString(),
          ...(projectId ? { projectId: projectId } : {}),
        },
        select: { _id: true, incidentId: true, threadId: true },
        props: { isRoot: true },
      });

      if (!thread || thread.threadId) {
        throw new BadDataException(
          "This reply answers a comment that is not the start of a thread. Reply to the first comment of the thread.",
        );
      }

      if (!isSameId(thread.incidentId, incidentId)) {
        throw new BadDataException(
          "This reply is on another incident's postmortem than the comment it answers. Reply on the same postmortem.",
        );
      }

      RelationIdUtil.stamp(data, THREAD_KEYS, threadId);
      // A reply quotes nothing: its thread does.
      data["quotedText"] = null;
    } else {
      data["quotedText"] = normalizeQuotedText(data["quotedText"]);
    }

    // A thread is started open; it is resolved by an update.
    createBy.data.isResolved = false;

    const mentioned: Array<string> = await this.keepMembersMentioned({
      projectId: projectId,
      userIds: readMentionedUserIds(data["mentionedUserIds"]),
      authorUserId: createBy.props.userId,
    });

    createBy.data.mentionedUserIds = mentioned;
    createBy.data.notifiedUserIds = [];
    createBy.data.isMentionNotificationPending = mentioned.length > 0;

    return { createBy, carryForward: null };
  }

  // Whether the person moderates the project's comments: an owner or an admin.
  private isModerator(props: DatabaseCommonInteractionProps): boolean {
    if (isOneUptime(props)) {
      return true;
    }

    return CallerPermission.holdsAnyOf(props, MODERATOR_PERMISSIONS);
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    updateBy.query = applyIncidentRelatedRecordPrivacyFilter(
      updateBy.query,
      updateBy.props,
    );

    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;
    const changesWords: boolean =
      data["note"] !== undefined || data["mentionedUserIds"] !== undefined;
    const changesResolution: boolean = data["isResolved"] !== undefined;

    if (!changesWords && !changesResolution) {
      return { updateBy, carryForward: null };
    }

    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        projectId: true,
        threadId: true,
        createdByUserId: true,
        mentionedUserIds: true,
        notifiedUserIds: true,
      },
    );

    const pendingStamps: PendingCommentUpdateStamps = {};

    if (changesWords) {
      if (rows.length > 1) {
        throw new BadDataException(
          "Edit one comment at a time: what a comment says is its writer's.",
        );
      }

      const row: Model | undefined = rows[0];

      if (
        row &&
        !isOneUptime(updateBy.props) &&
        !isSameId(row.createdByUserId, updateBy.props.userId)
      ) {
        throw new NotAuthorizedException(
          "Only the person who wrote this comment can change what it says. Reply to it instead.",
        );
      }

      if (data["note"] !== undefined) {
        data["note"] = normalizeCommentNote(data["note"]);
        pendingStamps.markEdited = true;
      }

      if (data["mentionedUserIds"] !== undefined && row) {
        const mentioned: Array<string> = await this.keepMembersMentioned({
          projectId: row.projectId,
          userIds: readMentionedUserIds(data["mentionedUserIds"]),
          authorUserId: row.createdByUserId || updateBy.props.userId,
        });
        const told: Array<string> = (row.notifiedUserIds || []).map(
          (id: string): string => {
            return id.toLowerCase();
          },
        );

        data["mentionedUserIds"] = mentioned;
        // Someone mentioned now who was not told yet is told next.
        pendingStamps.isMentionNotificationPending = mentioned.some(
          (id: string): boolean => {
            return !told.includes(id);
          },
        );
      }
    }

    if (changesResolution) {
      if (
        rows.some((row: Model): boolean => {
          return Boolean(row.threadId);
        })
      ) {
        throw new BadDataException(
          "A reply is not resolved on its own. Resolve the thread from its first comment.",
        );
      }

      const isResolved: boolean = data["isResolved"] === true;
      data["isResolved"] = isResolved;
      pendingStamps.isResolved = isResolved;
    }

    if (
      pendingStamps.markEdited ||
      pendingStamps.isMentionNotificationPending !== undefined ||
      pendingStamps.isResolved !== undefined
    ) {
      this.pendingUpdateStamps.set(updateBy, pendingStamps);
    }

    return { updateBy, carryForward: null };
  }

  /*
   * Writes the server-owned bookkeeping columns (editedAt,
   * isMentionNotificationPending, resolvedAt, resolvedByUserId) once the
   * update has passed every permission check. Written here rather than in
   * onBeforeUpdate because these columns have update: [] (OneUptime-owned),
   * and DatabaseService checks column update permissions on what
   * onBeforeUpdate leaves in updateBy.data.
   */
  @CaptureSpan()
  protected override async onUpdatePermitted(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await super.onUpdatePermitted(updateBy);

    const pendingStamps: PendingCommentUpdateStamps | undefined =
      this.pendingUpdateStamps.get(updateBy);

    if (!pendingStamps) {
      return;
    }

    this.pendingUpdateStamps.delete(updateBy);

    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    if (pendingStamps.markEdited) {
      data["editedAt"] = OneUptimeDate.getCurrentDate();
    }

    if (pendingStamps.isMentionNotificationPending !== undefined) {
      data["isMentionNotificationPending"] =
        pendingStamps.isMentionNotificationPending;
    }

    if (pendingStamps.isResolved !== undefined) {
      const isResolved: boolean = pendingStamps.isResolved;
      data["resolvedAt"] = isResolved ? OneUptimeDate.getCurrentDate() : null;
      RelationIdUtil.stamp(
        data,
        RESOLVED_BY_USER_KEYS,
        isResolved ? updateBy.props.userId || null : null,
      );
    }
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    deleteBy.query = applyIncidentRelatedRecordPrivacyFilter(
      deleteBy.query,
      deleteBy.props,
    );

    if (!this.isModerator(deleteBy.props)) {
      const rows: Array<Model> = await this.findRowsAndHoldDeleteToThem(
        deleteBy,
        { _id: true, createdByUserId: true },
      );

      const isSomeoneElses: boolean = rows.some((row: Model): boolean => {
        return !isSameId(row.createdByUserId, deleteBy.props.userId);
      });

      if (isSomeoneElses) {
        throw new NotAuthorizedException(
          "Only the person who wrote this comment, or a Project Owner or Project Admin, can delete it. Resolve the thread instead.",
        );
      }
    }

    return { deleteBy, carryForward: null };
  }

  /*
   * The comments whose mentions are still to be told, the oldest first,
   * taken by one run alone: each is marked told - its mentions as they are
   * now - before anything is sent, so a send that fails is not sent again
   * every minute, and two runs never take the same one. Each comes back
   * with the people it had told before, so only the new mentions are told.
   */
  @CaptureSpan()
  public async takeCommentsWithMentionsToTell(data: {
    limit: number;
  }): Promise<Array<Model>> {
    const rows: Array<Record<string, unknown>> =
      await this.getRepository().manager.query(
        `WITH taken AS (
           SELECT "_id", COALESCE("notifiedUserIds", '[]'::jsonb) AS "toldBefore"
           FROM "IncidentPostmortemComment"
           WHERE "isMentionNotificationPending" = true AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $1
           FOR UPDATE SKIP LOCKED
         )
         UPDATE "IncidentPostmortemComment" AS comment
         SET "isMentionNotificationPending" = false,
             "notifiedUserIds" = (
               SELECT COALESCE(jsonb_agg(DISTINCT told.id), '[]'::jsonb)
               FROM jsonb_array_elements_text(COALESCE(comment."mentionedUserIds", '[]'::jsonb) || taken."toldBefore") AS told(id)
             ),
             "version" = comment."version" + 1
         FROM taken
         WHERE comment."_id" = taken."_id"
         RETURNING comment."_id", comment."projectId", comment."incidentId", comment."note", comment."createdByUserId", comment."mentionedUserIds", taken."toldBefore"`,
        [data.limit],
      );

    const returned: Array<Record<string, unknown>> = Array.isArray(rows[0])
      ? (rows[0] as Array<Record<string, unknown>>)
      : rows;

    return returned.map((row: Record<string, unknown>): Model => {
      const comment: Model = new Model();
      comment._id = String(row["_id"]);
      comment.id = new ObjectID(String(row["_id"]));
      comment.projectId = new ObjectID(String(row["projectId"]));
      comment.incidentId = new ObjectID(String(row["incidentId"]));
      comment.note = String(row["note"] || "");
      if (row["createdByUserId"]) {
        comment.createdByUserId = new ObjectID(String(row["createdByUserId"]));
      }
      comment.mentionedUserIds = Array.isArray(row["mentionedUserIds"])
        ? (row["mentionedUserIds"] as Array<string>)
        : [];
      comment.notifiedUserIds = Array.isArray(row["toldBefore"])
        ? (row["toldBefore"] as Array<string>)
        : [];
      return comment;
    });
  }
}

export default new Service();
