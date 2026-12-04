import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { Green500 } from "../../../Types/BrandColors";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import IncidentEpisodeRoleMember from "../../../Models/DatabaseModels/IncidentEpisodeRoleMember";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import IncidentEpisodeRoleMemberService from "../../Services/IncidentEpisodeRoleMemberService";
import IncidentEpisodeFeedService from "../../Services/IncidentEpisodeFeedService";
import AlertEpisodeFeedService from "../../Services/AlertEpisodeFeedService";
import TeamMemberService from "../../Services/TeamMemberService";
import logger, { LogAttributes } from "../Logger";

/*
 * WHAT A GROUPING RULE ADDS TO THE EPISODE IT OPENS, HANDED OVER WITH THE
 * CREATE (#12693).
 *
 * A grouping rule that opens an episode gives it more than its row holds:
 * its Episode Owners, an incident rule's member role assignments, and the
 * "Episode Created by grouping rule" entry on its feed, naming the rule,
 * its grouping key and how it groups. The engines used to add them once
 * the create had returned. A server that stopped right then - a deploy, an
 * OOM - lost them for good: the episode's follow-up job (RecordCreatedFollowUp,
 * #12531) takes over only the steps its create named, so the episode paged
 * and opened its channels with no owners from its rule, and a notification
 * rule asking who owns it never matched.
 *
 * Now the create carries them, as a monitor's additions ride with an
 * incident's create (MonitorCreateAdditions, #12533), and the episode's own
 * first steps add them (IncidentEpisodeService, AlertEpisodeService), in
 * the server that made it or in its follow-up job when that server stops
 * first:
 *
 *   - the owners go in with the create's own owners, notified
 *     (HandedOverOwners: miscDataProps ownerUsers, ownerTeams and
 *     notifyOwners);
 *   - the member roles and the entry are one first step of their own
 *     (EpisodeCreatedStep.GroupingRuleAdditions), right after those owners,
 *     as the engine added them. Once it is done, the job is told, so a job
 *     that takes over does not add them again. Each part can also run again:
 *     a role the episode already gives that user, or the entry it already
 *     has, is not added a second time.
 *
 * Only OneUptime's own create carries these (props.isRoot): a request's
 * miscDataProps is whatever its body says, and these name no person who
 * asked for them.
 */

export const GROUPING_RULE_ADDITIONS_KEY: string = "groupingRuleAdditions";

// One of an incident rule's member role assignments: the role, and who gets it.
export interface GroupingRuleEpisodeMemberRole {
  userId: string;
  roleId: string;
}

// The rule's "Episode Created by grouping rule" feed entry, as the engine wrote it.
export interface GroupingRuleEpisodeCreatedEntry {
  feedInfoInMarkdown: string;
  moreInformationInMarkdown: string;
}

export interface GroupingRuleEpisodeAdditions {
  // An incident grouping rule's only: alert grouping rules give no roles.
  memberRoles?: Array<GroupingRuleEpisodeMemberRole> | undefined;
  createdEntry?: GroupingRuleEpisodeCreatedEntry | undefined;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function idOrNull(value: unknown): string | null {
  return typeof value === "string" && ObjectID.isValidUUID(value)
    ? value
    : null;
}

export default class GroupingRuleEpisodeAdditionsUtil {
  /*
   * The create's miscDataProps that carry them, as they are read back
   * (read): what would not read back is not carried. Nothing when there is
   * nothing to carry.
   */
  public static toMiscDataProps(
    additions: GroupingRuleEpisodeAdditions,
  ): JSONObject {
    const carried: GroupingRuleEpisodeAdditions | null =
      GroupingRuleEpisodeAdditionsUtil.read(additions);

    if (!carried) {
      return {};
    }

    return {
      [GROUPING_RULE_ADDITIONS_KEY]: carried as unknown as JSONObject,
    };
  }

  /*
   * An incident rule's member role assignments, as the create carries them.
   * One that names no role or no user is left out, as it always was.
   */
  public static memberRolesOf(
    assignments:
      | Array<{
          userId?: ObjectID | string | null | undefined;
          incidentRoleId?: ObjectID | string | null | undefined;
        }>
      | null
      | undefined,
  ): Array<GroupingRuleEpisodeMemberRole> {
    const memberRoles: Array<GroupingRuleEpisodeMemberRole> = [];

    for (const assignment of assignments || []) {
      if (!assignment || !assignment.userId || !assignment.incidentRoleId) {
        continue;
      }

      memberRoles.push({
        userId: assignment.userId.toString(),
        roleId: assignment.incidentRoleId.toString(),
      });
    }

    return memberRoles;
  }

  /*
   * What a create carries, from its miscDataProps: OneUptime's own create's
   * only. Null when it carries nothing.
   */
  public static fromCreate(data: {
    miscDataProps?: JSONObject | null | undefined;
    props: DatabaseCommonInteractionProps;
  }): GroupingRuleEpisodeAdditions | null {
    if (data.props.isRoot !== true || !data.miscDataProps) {
      return null;
    }

    return GroupingRuleEpisodeAdditionsUtil.read(
      data.miscDataProps[GROUPING_RULE_ADDITIONS_KEY],
    );
  }

  /*
   * What was carried, read back from JSON - the create's, or its follow-up
   * job's, where it was written - keeping only what reads as it was written.
   * Null when nothing is left.
   */
  public static read(value: unknown): GroupingRuleEpisodeAdditions | null {
    if (!isObject(value)) {
      return null;
    }

    const additions: GroupingRuleEpisodeAdditions = {};

    const memberRoles: Array<GroupingRuleEpisodeMemberRole> = (
      Array.isArray(value["memberRoles"]) ? value["memberRoles"] : []
    )
      .map((role: unknown): GroupingRuleEpisodeMemberRole | null => {
        if (!isObject(role)) {
          return null;
        }

        const userId: string | null = idOrNull(role["userId"]);
        const roleId: string | null = idOrNull(role["roleId"]);

        return userId && roleId ? { userId, roleId } : null;
      })
      .filter(
        (
          role: GroupingRuleEpisodeMemberRole | null,
        ): role is GroupingRuleEpisodeMemberRole => {
          return role !== null;
        },
      );

    if (memberRoles.length > 0) {
      additions.memberRoles = memberRoles;
    }

    const entry: unknown = value["createdEntry"];

    if (
      isObject(entry) &&
      typeof entry["feedInfoInMarkdown"] === "string" &&
      entry["feedInfoInMarkdown"] &&
      typeof entry["moreInformationInMarkdown"] === "string"
    ) {
      additions.createdEntry = {
        feedInfoInMarkdown: entry["feedInfoInMarkdown"],
        moreInformationInMarkdown: entry["moreInformationInMarkdown"],
      };
    }

    return additions.memberRoles || additions.createdEntry ? additions : null;
  }

  /*
   * Adds them to the incident episode: the member roles, then the entry.
   * Never throws: each part logs its own failure, and the rest still go in.
   */
  public static async applyToIncidentEpisode(data: {
    projectId: ObjectID;
    incidentEpisodeId: ObjectID;
    additions: GroupingRuleEpisodeAdditions;
  }): Promise<void> {
    const logAttributes: LogAttributes = {
      projectId: data.projectId.toString(),
      incidentEpisodeId: data.incidentEpisodeId.toString(),
    };

    for (const role of data.additions.memberRoles || []) {
      await GroupingRuleEpisodeAdditionsUtil.addMemberRole({
        projectId: data.projectId,
        incidentEpisodeId: data.incidentEpisodeId,
        role: role,
        logAttributes: logAttributes,
      });
    }

    const entry: GroupingRuleEpisodeCreatedEntry | undefined =
      data.additions.createdEntry;

    if (!entry) {
      return;
    }

    try {
      // Written once: a run that takes this step over finds it there.
      const written: PositiveNumber = await IncidentEpisodeFeedService.countBy({
        query: {
          incidentEpisodeId: data.incidentEpisodeId,
          incidentEpisodeFeedEventType:
            IncidentEpisodeFeedEventType.EpisodeCreated,
          feedInfoInMarkdown: entry.feedInfoInMarkdown,
        },
        props: { isRoot: true },
      });

      if (written.toNumber() > 0) {
        return;
      }

      await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
        incidentEpisodeId: data.incidentEpisodeId,
        projectId: data.projectId,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.EpisodeCreated,
        displayColor: Green500,
        feedInfoInMarkdown: entry.feedInfoInMarkdown,
        moreInformationInMarkdown: entry.moreInformationInMarkdown,
      });
    } catch (error) {
      logger.error(
        `Error creating episode feed for episode creation: ${error}`,
        logAttributes,
      );
    }
  }

  /*
   * Adds them to the alert episode: the entry. Never throws: a failure is
   * logged.
   */
  public static async applyToAlertEpisode(data: {
    projectId: ObjectID;
    alertEpisodeId: ObjectID;
    additions: GroupingRuleEpisodeAdditions;
  }): Promise<void> {
    const entry: GroupingRuleEpisodeCreatedEntry | undefined =
      data.additions.createdEntry;

    if (!entry) {
      return;
    }

    try {
      // Written once: a run that takes this step over finds it there.
      const written: PositiveNumber = await AlertEpisodeFeedService.countBy({
        query: {
          alertEpisodeId: data.alertEpisodeId,
          alertEpisodeFeedEventType: AlertEpisodeFeedEventType.EpisodeCreated,
          feedInfoInMarkdown: entry.feedInfoInMarkdown,
        },
        props: { isRoot: true },
      });

      if (written.toNumber() > 0) {
        return;
      }

      await AlertEpisodeFeedService.createAlertEpisodeFeedItem({
        alertEpisodeId: data.alertEpisodeId,
        projectId: data.projectId,
        alertEpisodeFeedEventType: AlertEpisodeFeedEventType.EpisodeCreated,
        displayColor: Green500,
        feedInfoInMarkdown: entry.feedInfoInMarkdown,
        moreInformationInMarkdown: entry.moreInformationInMarkdown,
      });
    } catch (error) {
      logger.error(
        `Error creating episode feed for episode creation: ${error}`,
        {
          projectId: data.projectId.toString(),
          alertEpisodeId: data.alertEpisodeId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * One of the rule's member roles. A user who has left the project gets
   * none, and a role the episode already gives that user is not given
   * twice. Never throws.
   */
  private static async addMemberRole(data: {
    projectId: ObjectID;
    incidentEpisodeId: ObjectID;
    role: GroupingRuleEpisodeMemberRole;
    logAttributes: LogAttributes;
  }): Promise<void> {
    try {
      const userId: ObjectID = new ObjectID(data.role.userId);
      const roleId: ObjectID = new ObjectID(data.role.roleId);

      // The rule can name a user who has since left the project.
      if (
        !(await TeamMemberService.isUserMemberOfProject({
          projectId: data.projectId,
          userId: userId,
        }))
      ) {
        return;
      }

      const given: PositiveNumber =
        await IncidentEpisodeRoleMemberService.countBy({
          query: {
            incidentEpisodeId: data.incidentEpisodeId,
            userId: userId,
            incidentRoleId: roleId,
          },
          props: { isRoot: true },
        });

      if (given.toNumber() > 0) {
        return;
      }

      const roleMember: IncidentEpisodeRoleMember =
        new IncidentEpisodeRoleMember();
      roleMember.projectId = data.projectId;
      roleMember.incidentEpisodeId = data.incidentEpisodeId;
      roleMember.userId = userId;
      roleMember.incidentRoleId = roleId;

      await IncidentEpisodeRoleMemberService.create({
        data: roleMember,
        props: {
          isRoot: true,
        },
      });
    } catch (error) {
      logger.error(
        `Error adding member role assignment to episode: ${error}`,
        data.logAttributes,
      );
    }
  }
}
