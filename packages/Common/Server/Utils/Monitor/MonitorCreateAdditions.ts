import Alert from "../../../Models/DatabaseModels/Alert";
import IncidentMember from "../../../Models/DatabaseModels/IncidentMember";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import AlertService from "../../Services/AlertService";
import DataAlertService from "../../Services/DataAlertService";
import IncidentMemberService from "../../Services/IncidentMemberService";
import TeamMemberService from "../../Services/TeamMemberService";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DataAlertCause from "../DataObservability/DataAlertCause";
import IncidentRoleFeedText from "../Incident/IncidentRoleFeedText";
import { OpenStackReachedProject } from "../../../Types/OpenStack/OpenStackScopedRule";
import logger, { LogAttributes } from "../Logger";
import OpenStackProjectNotices, {
  OpenStackIncidentNoticeTold,
  OpenStackIncidentNotices,
} from "../OpenStack/OpenStackProjectNotices";
import OpenStackScopedRules, {
  OpenStackScopedRuleOwners,
  OpenStackScopedRulesMatch,
} from "../OpenStack/OpenStackScopedRules";

/*
 * WHAT A MONITOR ADDS TO THE INCIDENT OR ALERT IT OPENS, HANDED OVER WITH THE
 * CREATE (#12533).
 *
 * A monitor that opens an incident or an alert adds more to it than its row
 * holds: the owners its criteria name and those of the network device it
 * watches, the criteria's incident member roles, what the rules on an
 * OpenStack project or domain add, who asked to hear of such a project, and
 * what a data alert is about. It used to add them itself once the create had
 * returned, outside the record's own steps. A server that stopped right after
 * the create lost them for good: the ingest job's retry found the record open
 * and created nothing, the "Created" notification went out late and to fewer
 * people, and the roles and notices were never written.
 *
 * Now the create carries them, as an incident form's owners are carried, and
 * the record's first steps add them (IncidentService, AlertService). Those
 * run in the server that made the record, or in its follow-up job when that
 * server stops first (RecordCreatedFollowUp), so a stop loses none of it:
 *
 *   - the owners go in with the create's own owners (miscDataProps
 *     ownerUsers, ownerTeams and notifyOwners);
 *   - the rest, read here, is one first step of its own
 *     (MONITOR_ADDITIONS_STEP), ahead of those owners as the monitor added
 *     them. Once it is done here, the job is told (CreatedFollowUpSteps), so a
 *     job that takes over does not add it a second time. Each part can also
 *     be run again: the part under way when a server stopped is.
 *
 * Only OneUptime's own create carries these (props.isRoot): a request's
 * miscDataProps is whatever its body says.
 */

export const MONITOR_CREATE_ADDITIONS_KEY: string = "monitorCreateAdditions";

// The first step that adds them, by the name the follow-up job knows it by.
export const MONITOR_ADDITIONS_STEP: string = "monitor additions";

// One of the criteria's incident member roles: the role, and who gets it.
export interface MonitorCreateMemberRole {
  userId: string;
  roleId: string;
}

// What a data alert is about, and the alert that caused it (DataAlertCause).
export interface MonitorCreateDataAlert {
  dataAssetId: string | null;
  dataPipelineId: string | null;
  dataStoreId: string | null;
  causeAlertId: string | null;
}

export interface MonitorCreateAdditions {
  // Whom an incident's feed names as giving a role: "Monitor API Health".
  monitorName?: string | undefined;
  memberRoles?: Array<MonitorCreateMemberRole> | undefined;
  // What the rules on an OpenStack project or domain add (OpenStackScopedRules).
  openStackRules?: OpenStackScopedRulesMatch | undefined;
  // Who is to be told of an incident on an OpenStack part.
  openStackNotices?: OpenStackIncidentNotices | undefined;
  dataAlert?: MonitorCreateDataAlert | undefined;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function idOrNull(value: unknown): string | null {
  return typeof value === "string" && ObjectID.isValidUUID(value)
    ? value
    : null;
}

function strings(value: unknown): Array<string> {
  return Array.isArray(value)
    ? value.filter((item: unknown): item is string => {
        return typeof item === "string";
      })
    : [];
}

function ids(value: unknown): Array<string> {
  return strings(value).filter((id: string): boolean => {
    return ObjectID.isValidUUID(id);
  });
}

// Which project brought a rule's owners in (OpenStackScopedRulesMatch).
type OwnersProject = { ruleName: string; project: OpenStackReachedProject };

export default class MonitorCreateAdditionsUtil {
  /*
   * The create's miscDataProps that carry them, as they are read back
   * (read): what would not read back is not carried. Nothing when there is
   * nothing to carry.
   */
  public static toMiscDataProps(additions: MonitorCreateAdditions): JSONObject {
    const carried: MonitorCreateAdditions | null =
      MonitorCreateAdditionsUtil.read(additions);

    if (!carried) {
      return {};
    }

    return {
      [MONITOR_CREATE_ADDITIONS_KEY]: carried as unknown as JSONObject,
    };
  }

  /*
   * The create's miscDataProps that hand its owners over, notified: the
   * people the record is meant to reach. The record's first steps add them
   * with the owners any create hands over (IncidentService, AlertService),
   * which notify them only for OneUptime's own create. Nothing when there is
   * nobody.
   */
  public static ownersToMiscDataProps(data: {
    userIds: Array<ObjectID>;
    teamIds: Array<ObjectID>;
  }): JSONObject {
    if (data.userIds.length === 0 && data.teamIds.length === 0) {
      return {};
    }

    return {
      ownerUsers: data.userIds,
      ownerTeams: data.teamIds,
      notifyOwners: true,
    };
  }

  /*
   * The criteria's incident member roles, as the create carries them. One
   * that names no role or no user is left out, as it always was.
   */
  public static memberRolesOf(
    assignments:
      | Array<{
          roleId?: ObjectID | string | null | undefined;
          userId?: ObjectID | string | null | undefined;
        }>
      | null
      | undefined,
  ): Array<MonitorCreateMemberRole> {
    const memberRoles: Array<MonitorCreateMemberRole> = [];

    for (const assignment of assignments || []) {
      if (!assignment || !assignment.roleId || !assignment.userId) {
        continue;
      }

      memberRoles.push({
        userId: assignment.userId.toString(),
        roleId: assignment.roleId.toString(),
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
  }): MonitorCreateAdditions | null {
    if (data.props.isRoot !== true || !data.miscDataProps) {
      return null;
    }

    return MonitorCreateAdditionsUtil.read(
      data.miscDataProps[MONITOR_CREATE_ADDITIONS_KEY],
    );
  }

  /*
   * What was carried, read back from JSON - the create's, or its follow-up
   * job's, where it was written - keeping only what reads as it was written.
   * Null when nothing is left.
   */
  public static read(value: unknown): MonitorCreateAdditions | null {
    if (!isObject(value)) {
      return null;
    }

    const additions: MonitorCreateAdditions = {};

    if (typeof value["monitorName"] === "string" && value["monitorName"]) {
      additions.monitorName = value["monitorName"];
    }

    const memberRoles: Array<MonitorCreateMemberRole> = (
      Array.isArray(value["memberRoles"]) ? value["memberRoles"] : []
    )
      .map((role: unknown): MonitorCreateMemberRole | null => {
        if (!isObject(role)) {
          return null;
        }

        const userId: string | null = idOrNull(role["userId"]);
        const roleId: string | null = idOrNull(role["roleId"]);

        return userId && roleId ? { userId, roleId } : null;
      })
      .filter(
        (
          role: MonitorCreateMemberRole | null,
        ): role is MonitorCreateMemberRole => {
          return role !== null;
        },
      );

    if (memberRoles.length > 0) {
      additions.memberRoles = memberRoles;
    }

    const openStackRules: OpenStackScopedRulesMatch | null =
      MonitorCreateAdditionsUtil.readOpenStackRules(value["openStackRules"]);

    if (openStackRules) {
      additions.openStackRules = openStackRules;
    }

    const openStackNotices: OpenStackIncidentNotices | null =
      MonitorCreateAdditionsUtil.readOpenStackNotices(
        value["openStackNotices"],
      );

    if (openStackNotices) {
      additions.openStackNotices = openStackNotices;
    }

    if (isObject(value["dataAlert"])) {
      const dataAlert: MonitorCreateDataAlert = {
        dataAssetId: idOrNull(value["dataAlert"]["dataAssetId"]),
        dataPipelineId: idOrNull(value["dataAlert"]["dataPipelineId"]),
        dataStoreId: idOrNull(value["dataAlert"]["dataStoreId"]),
        causeAlertId: idOrNull(value["dataAlert"]["causeAlertId"]),
      };

      if (
        dataAlert.dataAssetId ||
        dataAlert.dataPipelineId ||
        dataAlert.dataStoreId
      ) {
        additions.dataAlert = dataAlert;
      }
    }

    return MonitorCreateAdditionsUtil.hasAny(additions) ? additions : null;
  }

  public static hasAny(additions: MonitorCreateAdditions): boolean {
    return Boolean(
      (additions.memberRoles && additions.memberRoles.length > 0) ||
        additions.openStackRules ||
        additions.openStackNotices ||
        additions.dataAlert,
    );
  }

  /*
   * Adds them to the incident: what the OpenStack rules add, then who is to
   * be told, then the member roles. Never throws: each part logs its own
   * failure, and the rest still go in.
   */
  public static async applyToIncident(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    additions: MonitorCreateAdditions;
  }): Promise<void> {
    const { projectId, incidentId, additions } = data;

    if (additions.openStackRules) {
      await OpenStackScopedRules.finishIncident({
        projectId,
        incidentId,
        match: additions.openStackRules,
      });
    }

    if (additions.openStackNotices) {
      await OpenStackProjectNotices.recordPreparedForIncident({
        projectId,
        incidentId,
        notices: additions.openStackNotices,
      });
    }

    if (additions.memberRoles && additions.memberRoles.length > 0) {
      await MonitorCreateAdditionsUtil.addMemberRoles({
        projectId,
        incidentId,
        memberRoles: additions.memberRoles,
        monitorName: additions.monitorName,
      });
    }
  }

  /*
   * Adds them to the alert: what the OpenStack rules add, then what a data
   * alert is about. Never throws: each part logs its own failure.
   */
  public static async applyToAlert(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    additions: MonitorCreateAdditions;
  }): Promise<void> {
    const { projectId, alertId, additions } = data;

    if (additions.openStackRules) {
      await OpenStackScopedRules.finishAlert({
        projectId,
        alertId,
        match: additions.openStackRules,
      });
    }

    if (additions.dataAlert) {
      await MonitorCreateAdditionsUtil.recordDataAlert({
        projectId,
        alertId,
        dataAlert: additions.dataAlert,
      });
    }
  }

  /*
   * The criteria's member roles. A user who has since left the project gets
   * none, and a role the incident already gives that user is not given
   * twice. The incident's feed says the monitor gave it: "Monitor API Health
   * added Deane Looi as Responder" (IncidentRoleFeedText).
   */
  private static async addMemberRoles(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    memberRoles: Array<MonitorCreateMemberRole>;
    monitorName: string | undefined;
  }): Promise<void> {
    const logAttributes: LogAttributes = {
      projectId: data.projectId.toString(),
      incidentId: data.incidentId.toString(),
    } as LogAttributes;

    for (const role of data.memberRoles) {
      try {
        const userId: ObjectID = new ObjectID(role.userId);
        const roleId: ObjectID = new ObjectID(role.roleId);

        if (
          !(await TeamMemberService.isUserMemberOfProject({
            projectId: data.projectId,
            userId: userId,
          }))
        ) {
          logger.debug(
            `Skipped incident member role ${role.roleId} for user ${role.userId}: not a member of the project`,
            logAttributes,
          );
          continue;
        }

        const given: PositiveNumber = await IncidentMemberService.countBy({
          query: {
            incidentId: data.incidentId,
            userId: userId,
            incidentRoleId: roleId,
          },
          props: { isRoot: true },
        });

        if (given.toNumber() > 0) {
          continue;
        }

        const member: IncidentMember = new IncidentMember();
        member.incidentId = data.incidentId;
        member.projectId = data.projectId;
        member.userId = userId;
        member.incidentRoleId = roleId;

        await IncidentMemberService.create({
          data: member,
          ...(data.monitorName
            ? {
                miscDataProps: IncidentRoleFeedText.toMiscDataProps({
                  kind: "monitor",
                  monitorName: data.monitorName,
                }),
              }
            : {}),
          props: {
            isRoot: true,
          },
        });

        logger.debug(
          `Assigned incident member role ${role.roleId} to user ${role.userId}`,
          logAttributes,
        );
      } catch (error) {
        logger.error(
          `Failed to assign incident member role: ${error}`,
          logAttributes,
        );
      }
    }
  }

  /*
   * What a data alert is about (DataAlertCause.record), read back by id: the
   * alert, and the alert that caused it when there is one. Once per alert.
   */
  private static async recordDataAlert(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    dataAlert: MonitorCreateDataAlert;
  }): Promise<void> {
    const logAttributes: LogAttributes = {
      projectId: data.projectId.toString(),
      alertId: data.alertId.toString(),
    } as LogAttributes;

    try {
      const recorded: PositiveNumber = await DataAlertService.countBy({
        query: { alertId: data.alertId },
        props: { isRoot: true },
      });

      if (recorded.toNumber() > 0) {
        return;
      }

      const alert: Alert | null = await AlertService.findOneById({
        id: data.alertId,
        select: { _id: true, projectId: true, alertSeverityId: true },
        props: { isRoot: true },
      });

      if (!alert) {
        return;
      }

      const cause: Alert | null = data.dataAlert.causeAlertId
        ? await AlertService.findOneById({
            id: new ObjectID(data.dataAlert.causeAlertId),
            select: {
              _id: true,
              projectId: true,
              title: true,
              alertNumberWithPrefix: true,
              isPrivate: true,
              alertEpisodeId: true,
            },
            props: { isRoot: true },
          })
        : null;

      await DataAlertCause.record({
        alert,
        subject: {
          dataAssetId: data.dataAlert.dataAssetId
            ? new ObjectID(data.dataAlert.dataAssetId)
            : null,
          dataPipelineId: data.dataAlert.dataPipelineId
            ? new ObjectID(data.dataAlert.dataPipelineId)
            : null,
          dataStoreId: data.dataAlert.dataStoreId
            ? new ObjectID(data.dataAlert.dataStoreId)
            : null,
        },
        cause,
      });
    } catch (error) {
      logger.error(
        `Could not record what a data alert is about: ${error}`,
        logAttributes,
      );
    }
  }

  private static readOpenStackRules(
    value: unknown,
  ): OpenStackScopedRulesMatch | null {
    if (!isObject(value)) {
      return null;
    }

    const owners: Array<OpenStackScopedRuleOwners> = (
      Array.isArray(value["owners"]) ? value["owners"] : []
    )
      .filter((set: unknown): set is Record<string, unknown> => {
        return isObject(set);
      })
      .map((set: Record<string, unknown>): OpenStackScopedRuleOwners => {
        return {
          notify: set["notify"] === true,
          userIds: ids(set["userIds"]),
          teamIds: ids(set["teamIds"]),
        };
      });

    const match: OpenStackScopedRulesMatch = {
      labelIds: ids(value["labelIds"]),
      labelRuleNames: strings(value["labelRuleNames"]),
      owners: owners,
      ownerRuleNames: strings(value["ownerRuleNames"]),
      ownersProjects: (Array.isArray(value["ownersProjects"])
        ? value["ownersProjects"]
        : []
      ).filter((one: unknown): one is OwnersProject => {
        return (
          isObject(one) &&
          typeof one["ruleName"] === "string" &&
          isObject(one["project"]) &&
          typeof one["project"]["projectId"] === "string"
        );
      }),
    };

    return match.labelIds.length > 0 || match.owners.length > 0 ? match : null;
  }

  private static readOpenStackNotices(
    value: unknown,
  ): OpenStackIncidentNotices | null {
    if (
      !isObject(value) ||
      !idOrNull(value["openStackCloudId"]) ||
      typeof value["partKey"] !== "string"
    ) {
      return null;
    }

    const told: Array<OpenStackIncidentNoticeTold> = (
      Array.isArray(value["told"]) ? value["told"] : []
    )
      .filter((one: unknown): one is Record<string, unknown> => {
        return (
          isObject(one) &&
          typeof one["openStackProjectNoticeId"] === "string" &&
          typeof one["openStackProjectId"] === "string" &&
          isObject(one["facts"])
        );
      })
      .map((one: Record<string, unknown>): OpenStackIncidentNoticeTold => {
        return {
          openStackProjectNoticeId: one["openStackProjectNoticeId"] as string,
          openStackProjectId: one["openStackProjectId"] as string,
          facts: one["facts"] as JSONObject,
        };
      });

    const line: string | null =
      typeof value["line"] === "string" && value["line"] ? value["line"] : null;

    if (told.length === 0 && !line) {
      return null;
    }

    return {
      openStackCloudId: value["openStackCloudId"] as string,
      partKey: value["partKey"],
      told,
      line,
    };
  }
}
