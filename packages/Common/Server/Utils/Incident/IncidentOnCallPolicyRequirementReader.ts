import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../Models/DatabaseModels/Project";
import BadDataException from "../../../Types/Exception/BadDataException";
import IncidentDeclaredByHandStart from "../../../Types/Incident/IncidentDeclaredByHandStart";
import IncidentOnCallPolicyRequirement, {
  INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES,
  REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN,
} from "../../../Types/Incident/IncidentOnCallPolicyRequirement";
import ObjectID from "../../../Types/ObjectID";
import StartingStageUtil, { StartingStage } from "../../../Utils/StartingStage";
import OnCallDutyPolicyService from "../../Services/OnCallDutyPolicyService";
import ProjectService from "../../Services/ProjectService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import logger from "../Logger";

/*
 * THE SERVER'S SIDE OF "REQUIRE AN ON-CALL POLICY WHEN DECLARING AN INCIDENT"
 * (#11488, Common/Types/Incident/IncidentOnCallPolicyRequirement).
 *
 * Three server hooks ask it:
 *
 *   1. IncidentService.onBeforeCreate: when an incident is declared by hand
 *      (miscDataProps[declaredByHand]) and starts open (pages on-call), and
 *      holds no on-call policy (none picked, none from its template), refuses
 *      the create while the project's switch is on. Runs before
 *      IncidentDeclaredByHandStartReader and before the incident counter
 *      increments, so a refused declare never starts acknowledged instead and
 *      never burns an incident number.
 *   2. ProjectService.onBeforeUpdate: refuses turning the switch on for a
 *      project that has no active (unarchived) on-call policy, so turning it
 *      on can never lock the project out of declaring incidents.
 *   3. OnCallDutyPolicyService (onBeforeDelete and onBeforeUpdate when
 *      archiving): refuses deleting or archiving the last active on-call
 *      policy of a project whose switch is on.
 */

export interface ProjectDeclareByHandSettings {
  isDeclaredByHandAcknowledged: boolean;
  isOnCallPolicyRequired: boolean;
}

export default class IncidentOnCallPolicyRequirementReader {
  /*
   * Whether the project requires an on-call policy when declaring an incident
   * by hand. Read as OneUptime: the project's choice decides it, whoever
   * declares. A project that cannot be read keeps it optional so a transient
   * error never blocks declaring an incident during an outage.
   */
  @CaptureSpan()
  public static async isOn(projectId: ObjectID): Promise<boolean> {
    try {
      const project: Project | null = await ProjectService.findOneById({
        id: projectId,
        select: {
          [REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN]: true,
        },
        props: {
          isRoot: true,
        },
      });

      return IncidentOnCallPolicyRequirement.isOn(project);
    } catch (err) {
      logger.warn(
        "Could not read whether the project requires an on-call policy when declaring an incident; leaving it optional.",
        {
          projectId: projectId.toString(),
        },
      );
      logger.warn(err, { projectId: projectId.toString() });
      return false;
    }
  }

  /*
   * Both declare-by-hand settings of a project in one read, for Slack's and
   * Microsoft Teams' Declare Incident forms. Off when the project cannot be
   * read so opening a form never fails over it.
   */
  @CaptureSpan()
  public static async readDeclareByHandSettings(
    projectId: ObjectID,
  ): Promise<ProjectDeclareByHandSettings> {
    try {
      const project: Project | null = await ProjectService.findOneById({
        id: projectId,
        select: {
          startIncidentsDeclaredByHandAcknowledged: true,
          [REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN]: true,
        },
        props: {
          isRoot: true,
        },
      });

      return {
        isDeclaredByHandAcknowledged: IncidentDeclaredByHandStart.isOn(project),
        isOnCallPolicyRequired: IncidentOnCallPolicyRequirement.isOn(project),
      };
    } catch (err) {
      logger.warn(
        "Could not read declare-by-hand incident settings for project; falling back to defaults.",
        {
          projectId: projectId.toString(),
        },
      );
      logger.warn(err, { projectId: projectId.toString() });
      return {
        isDeclaredByHandAcknowledged: false,
        isOnCallPolicyRequired: false,
      };
    }
  }

  /*
   * Enforces the requirement for an incident declared by hand. Does not touch
   * the database when the incident starts acknowledged/resolved or already
   * names at least one on-call policy.
   */
  @CaptureSpan()
  public static async assertOnCallPolicyIfRequired(data: {
    projectId: ObjectID;
    startingStage: StartingStage;
    onCallPolicies: unknown;
  }): Promise<void> {
    if (!StartingStageUtil.pagesOnCall(data.startingStage)) {
      return;
    }

    const onCallPolicyCount: number =
      IncidentOnCallPolicyRequirement.countOnCallPolicies(data.onCallPolicies);

    if (onCallPolicyCount > 0) {
      return;
    }

    const isSwitchOn: boolean = await this.isOn(data.projectId);

    if (
      !IncidentOnCallPolicyRequirement.isSatisfied({
        isSwitchOn: isSwitchOn,
        startingStage: data.startingStage,
        onCallPolicyCount: onCallPolicyCount,
      })
    ) {
      throw new BadDataException(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.missingOnCallPolicy,
      );
    }
  }

  /*
   * Turning the switch on requires at least one active (unarchived) on-call
   * policy in each project being updated.
   */
  @CaptureSpan()
  public static async assertCanTurnOn(data: {
    projectIds: ReadonlyArray<ObjectID>;
    written: Partial<
      Record<
        typeof REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN,
        unknown
      >
    >;
  }): Promise<void> {
    if (
      data.written[REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN] !==
      true
    ) {
      return;
    }

    for (const projectId of data.projectIds) {
      const activePolicyCount: number = (
        await OnCallDutyPolicyService.countBy({
          query: {
            projectId: projectId,
            isArchived: false,
          },
          props: {
            isRoot: true,
          },
        })
      ).toNumber();

      if (activePolicyCount === 0) {
        throw new BadDataException(
          INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.noActivePolicyToTurnOn,
        );
      }
    }
  }

  /*
   * While a project requires an on-call policy when declaring an incident,
   * deleting or archiving its last active on-call policy is refused. Queries
   * at most |excluded| + 1 active rows: by the pigeonhole principle, at least
   * one returned row lies outside `excluded` if and only if an active policy
   * remains.
   */
  @CaptureSpan()
  public static async assertActivePoliciesRemain(data: {
    projectId: ObjectID;
    excludedPolicyIds: ReadonlyArray<string>;
  }): Promise<void> {
    const excluded: Set<string> = new Set<string>(
      data.excludedPolicyIds
        .map((id: string): string => {
          return id.trim().toLowerCase();
        })
        .filter(Boolean),
    );

    if (excluded.size === 0) {
      return;
    }

    const project: Project | null = await ProjectService.findOneById({
      id: data.projectId,
      select: {
        [REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN]: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!IncidentOnCallPolicyRequirement.isOn(project)) {
      return;
    }

    const activePolicies: Array<OnCallDutyPolicy> =
      await OnCallDutyPolicyService.findBy({
        query: {
          projectId: data.projectId,
          isArchived: false,
        },
        select: {
          _id: true,
        },
        limit: excluded.size + 1,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const hasRemainingActivePolicy: boolean = activePolicies.some(
      (policy: OnCallDutyPolicy): boolean => {
        const id: string = (policy.id || policy._id || "")
          .toString()
          .trim()
          .toLowerCase();
        return Boolean(id) && !excluded.has(id);
      },
    );

    if (!hasRemainingActivePolicy) {
      throw new BadDataException(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.lastActivePolicyWhileOn,
      );
    }
  }
}
