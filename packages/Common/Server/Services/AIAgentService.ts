import { buildNotificationSms } from "../../Utils/Sms/NotificationSms";
import User from "../../Models/DatabaseModels/User";
import CreateBy from "../Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import ProjectReferencesService from "./ProjectReferencesService";
import ObjectID from "../../Types/ObjectID";
import Version from "../../Types/Version";
import Model, {
  AIAgentConnectionStatus,
} from "../../Models/DatabaseModels/AIAgent";
import AIAgentOwnerUser from "../../Models/DatabaseModels/AIAgentOwnerUser";
import AIAgentOwnerUserService from "./AIAgentOwnerUserService";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import AIAgentOwnerTeam from "../../Models/DatabaseModels/AIAgentOwnerTeam";
import AIAgentOwnerTeamService from "./AIAgentOwnerTeamService";
import TeamMemberService from "./TeamMemberService";
import BadDataException from "../../Types/Exception/BadDataException";
import ProjectService from "./ProjectService";
import FileService from "./FileService";
import Dictionary from "../../Types/Dictionary";
import OneUptimeDate from "../../Types/Date";
import UserNotificationSettingService from "./UserNotificationSettingService";
import SharedReads from "../Utils/SharedReads";
import NotificationSettingEventType from "../../Types/NotificationSetting/NotificationSettingEventType";
import logger, { LogAttributes } from "../Utils/Logger";
import { CallRequestMessage } from "../../Types/Call/CallRequest";
import { SMSMessage } from "../../Types/SMS/SMS";
import { EmailEnvelope } from "../../Types/Email/EmailMessage";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import DatabaseConfig from "../DatabaseConfig";
import URL from "../../Types/API/URL";
import UpdateBy from "../Types/Database/UpdateBy";
import PushNotificationMessage from "../../Types/PushNotification/PushNotificationMessage";
import PushNotificationUtil from "../Utils/PushNotificationUtil";
import { createWhatsAppMessageFromTemplate } from "../Utils/WhatsAppTemplateUtil";
import { WhatsAppMessagePayload } from "../../Types/WhatsApp/WhatsAppMessage";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { IsBillingEnabled } from "../EnvironmentConfig";
import GlobalCache from "../Infrastructure/GlobalCache";
import ProjectDefaultRow from "../Utils/Database/ProjectDefaultRow";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import ComponentKeyWrite from "../Utils/ComponentKeyWrite";

/*
 * A heartbeat writes lastAlive to the database at most this often: the
 * time of the last write is kept in the cache, and one within this many
 * seconds skips the database.
 */
const AI_AGENT_LAST_ALIVE_THROTTLE_SECONDS: number = 30;

/*
 * How long that time is kept. Only shouldSaveLastAlive reads it, and only
 * to ask whether the throttle has passed, so any expiry longer than the
 * throttle behaves the same: a time that has run out was older than the
 * throttle anyway. Five minutes, not the 30 days a write that named no
 * expiry got (#12180), so an agent that is gone leaves nothing behind.
 */
export const AI_AGENT_LAST_ALIVE_CACHE_TTL_SECONDS: number = 5 * 60;

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  public async saveLastAliveInCache(
    aiAgentId: ObjectID,
    lastAlive: Date,
  ): Promise<void> {
    if (!aiAgentId) {
      throw new BadDataException("aiAgentId is required");
    }

    try {
      await GlobalCache.setString(
        "ai-agent-last-alive",
        aiAgentId.toString(),
        OneUptimeDate.toString(lastAlive),
        { expiresInSeconds: AI_AGENT_LAST_ALIVE_CACHE_TTL_SECONDS },
      );
    } catch (err) {
      logger.error("Error in saving last alive in cache", {
        aiAgentId: aiAgentId?.toString(),
      } as LogAttributes);
      logger.error(err, { aiAgentId: aiAgentId?.toString() } as LogAttributes);
    }
  }

  public async shouldSaveLastAlive(aiAgentId: ObjectID): Promise<boolean> {
    const now: Date = OneUptimeDate.getCurrentDate();

    try {
      // before we hit the database, we need to check if the lastAlive was updated in Global Cache.
      const previousLastAliveCheck: string | null = await GlobalCache.getString(
        "ai-agent-last-alive",
        aiAgentId.toString(),
      );

      if (!previousLastAliveCheck) {
        await this.saveLastAliveInCache(aiAgentId, now);
        return true;
      }

      const previousLastAliveCheckDate: Date | null = OneUptimeDate.fromString(
        previousLastAliveCheck,
      );

      // A write within the throttle: the database already has it.
      if (previousLastAliveCheckDate) {
        const diff: number = OneUptimeDate.getDifferenceInSeconds(
          now,
          previousLastAliveCheckDate,
        );

        if (diff < AI_AGENT_LAST_ALIVE_THROTTLE_SECONDS) {
          return false;
        }
      }

      await this.saveLastAliveInCache(aiAgentId, now);
    } catch (err) {
      // failed to hit the cache, so we will hit the database
      logger.error("Error in getting last alive from cache", {
        aiAgentId: aiAgentId?.toString(),
      } as LogAttributes);
      logger.error(err, { aiAgentId: aiAgentId?.toString() } as LogAttributes);
    }

    return true;
  }

  public async updateLastAlive(aiAgentId: ObjectID): Promise<void> {
    if (!aiAgentId) {
      throw new BadDataException("aiAgentId is required");
    }

    const shouldSaveLastAlive: boolean =
      await this.shouldSaveLastAlive(aiAgentId);

    if (!shouldSaveLastAlive) {
      return;
    }

    const now: Date = OneUptimeDate.getCurrentDate();

    /*
     * Heartbeat write: a single-statement UPDATE with no hooks and no
     * `version` bump. Fires on every AI-agent ingest/alive request, so it
     * must not head the hot-row Postgres lock convoy the full updateOneById
     * pipeline causes. A lastAlive-only write never sets connectionStatus,
     * so the connection-status-change hooks are inert here. See
     * ServiceService.updateLastSeen.
     */
    await this.updateColumnsByIdWithoutHooks({
      id: aiAgentId,
      data: {
        lastAlive: now,
      },
    });
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    if (!createBy.data.key) {
      createBy.data.key = ObjectID.generate().toString();
    }

    // Never a value this repository ships, whoever writes it (ComponentKeyWrite).
    ComponentKeyWrite.assertCreatedKey(createBy.data.key, "an AI agent");

    if (!createBy.data.aiAgentVersion) {
      createBy.data.aiAgentVersion = new Version("1.0.0");
    }

    // When creating a new AI Agent, set it as default by default
    if (createBy.data.isDefault === undefined) {
      createBy.data.isDefault = true;
    }

    return { createBy: createBy, carryForward: [] };
  }

  /*
   * An AI agent icon is rendered by the id-based image route, which
   * serves only public files. The file picker uploads it private, so
   * attaching it to an agent is the point at which it becomes public - when
   * it is a file of the agent's own project (FileService.makeRecordFilePublic).
   *
   * An agent saved as its project's default takes the default from the
   * project's other agents - only now that it exists, so a create that is
   * refused or fails leaves the project's default where it was.
   */
  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    /*
     * The icon is read back from the saved row, like an update's: whichever
     * name the create sent it under, that is the one stored.
     */
    if (createdItem.id) {
      await FileService.makeStoredIconsPublic({
        service: this,
        recordIds: [createdItem.id],
      });
    }

    await ProjectDefaultRow.afterCreate({
      service: this,
      defaultColumn: "isDefault",
      createdItem: createdItem,
    });

    return createdItem;
  }

  @CaptureSpan()
  public async getOwners(aiAgentId: ObjectID): Promise<Array<User>> {
    if (!aiAgentId) {
      throw new BadDataException("aiAgentId is required");
    }

    const ownerUsers: Array<AIAgentOwnerUser> =
      await AIAgentOwnerUserService.findBy({
        query: {
          aiAgentId: aiAgentId,
        },
        select: {
          _id: true,
          user: {
            _id: true,
            email: true,
            name: true,
            timezone: true,
            clockFormat: true,
          },
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    const ownerTeams: Array<AIAgentOwnerTeam> =
      await AIAgentOwnerTeamService.findBy({
        query: {
          aiAgentId: aiAgentId,
        },
        select: {
          _id: true,
          teamId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const users: Array<User> =
      ownerUsers.map((ownerUser: AIAgentOwnerUser) => {
        return ownerUser.user!;
      }) || [];

    if (ownerTeams.length > 0) {
      const teamIds: Array<ObjectID> =
        ownerTeams.map((ownerTeam: AIAgentOwnerTeam) => {
          return ownerTeam.teamId!;
        }) || [];

      const teamUsers: Array<User> =
        await TeamMemberService.getUsersInTeams(teamIds);

      for (const teamUser of teamUsers) {
        //check if the user is already added.
        const isUserAlreadyAdded: User | undefined = users.find(
          (user: User) => {
            return user.id!.toString() === teamUser.id!.toString();
          },
        );

        if (!isUserAlreadyAdded) {
          users.push(teamUser);
        }
      }
    }

    return users;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    // A key it writes is never a value this repository ships (ComponentKeyWrite).
    ComponentKeyWrite.assertUpdatedKey(updateBy.data, "an AI agent");

    const carryForward: any = {
      aiAgentsToNotifyOwners: [],
    };

    if (updateBy.data.connectionStatus) {
      const aiAgents: Array<Model> = await this.findRowsAndHoldUpdateToThem(
        updateBy,
        {
          _id: true,
          connectionStatus: true,
        },
      );

      const aiAgentsToNotifyOwners: Array<Model> = aiAgents.filter(
        (aiAgent: Model) => {
          return (
            aiAgent.connectionStatus &&
            aiAgent.connectionStatus !== updateBy.data.connectionStatus
          );
        },
      );

      carryForward.aiAgentsToNotifyOwners = aiAgentsToNotifyOwners;
    }

    return { updateBy: updateBy, carryForward };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    if (
      RelationIdUtil.isWritten(Object.keys(onUpdate.updateBy.data), [
        "iconFileId",
        "iconFile",
      ])
    ) {
      await FileService.makeStoredIconsPublic({
        service: this,
        recordIds: updatedItemIds,
      });
    }

    // An agent this update made the default takes it from the others.
    await ProjectDefaultRow.afterUpdate({
      service: this,
      defaultColumn: "isDefault",
      updatedData: onUpdate.updateBy.data,
      updatedItemIds: updatedItemIds,
    });

    if (
      onUpdate.carryForward &&
      onUpdate.carryForward.aiAgentsToNotifyOwners.length > 0
    ) {
      const updatedIds: Set<string> = new Set(
        updatedItemIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      );

      // Only agents the update actually changed have a new status to tell.
      for (const aiAgent of onUpdate.carryForward.aiAgentsToNotifyOwners) {
        if (!aiAgent.id || !updatedIds.has(aiAgent.id.toString())) {
          continue;
        }

        await this.notifyOwnersOnStatusChange({
          aiAgentId: aiAgent.id,
        });
      }
    }

    return Promise.resolve(onUpdate);
  }

  @CaptureSpan()
  public async notifyOwnersOnStatusChange(data: {
    aiAgentId: ObjectID;
  }): Promise<void> {
    const aiAgent: Model | null = await this.findOneById({
      id: data.aiAgentId,
      props: {
        isRoot: true,
      },
      select: {
        _id: true,
        lastAlive: true,
        connectionStatus: true,
        isGlobalAIAgent: true,
        name: true,
        description: true,
        projectId: true,
        project: {
          name: true,
        },
      },
    });

    if (!aiAgent || !aiAgent.id) {
      throw new BadDataException("AI Agent not found");
    }

    if (!aiAgent.projectId) {
      return; // might be global AI agent. Do not notify.
    }

    if (aiAgent.isGlobalAIAgent && IsBillingEnabled) {
      return; // do not notify for global AI agents.
    }

    // notify the AI agent owner
    let owners: Array<User> = await this.getOwners(aiAgent.id!);

    let doesResourceHasOwners: boolean = true;

    if (owners.length === 0) {
      doesResourceHasOwners = false;

      // find project owners.
      owners = await ProjectService.getOwners(aiAgent.projectId!);
    }

    if (owners.length === 0) {
      return; // no owners to notify.
    }

    const connectionStatus: string =
      aiAgent.connectionStatus === AIAgentConnectionStatus.Connected
        ? "Connected"
        : "Disconnected";

    /*
     * One pass that names everybody told here: what their notifications
     * read of each of them - their setting for the event, their verified
     * emails and numbers, their chat accounts - is read once for all of
     * them (SharedReads, #12603), each handed what a read of their own
     * finds.
     */
    await SharedReads.newPass({
      people: owners.map((user: User): ObjectID | null => {
        return user.id;
      }),
    }).run(async (): Promise<void> => {
      for (const user of owners) {
        try {
          const vars: Dictionary<string> = {
            title: `${aiAgent.name} is ${connectionStatus}`,
            aiAgentName: aiAgent.name || "AI Agent",
            aiAgentDescription:
              aiAgent.description || "No description provided",
            projectName: aiAgent.project?.name || "Project",
            aiAgentStatus: connectionStatus || "Unknown",
            lastAlive: OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
              date: aiAgent.lastAlive || OneUptimeDate.getCurrentDate(),
              timezones: user.timezone ? [user.timezone] : [],
              use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(user),
            }),
            viewAIAgentsLink: (
              await this.getLinkInDashboard(aiAgent.projectId!)
            ).toString(),
          };

          if (doesResourceHasOwners === true) {
            vars["isOwner"] = "true";
          }

          const emailMessage: EmailEnvelope = {
            templateType: EmailTemplateType.AIAgentConnectionStatusChange,
            vars: vars,
            subject: `[AI Agent ${connectionStatus}] ${aiAgent.name}`,
            isSubjectLiteral: true,
          };

          const sms: SMSMessage = {
            message: buildNotificationSms(
              `AI Agent ${aiAgent.name} is ${connectionStatus}.`,
            ),
          };

          const callMessage: CallRequestMessage = {
            data: [
              {
                sayMessage: `This is a message from OneUptime. AI Agent ${aiAgent.name} is ${connectionStatus}. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.`,
              },
            ],
          };

          const pushMessageParams: {
            aiAgentName: string;
            projectName: string;
            connectionStatus: string;
            clickAction?: string;
          } = {
            aiAgentName: aiAgent.name!,
            projectName: aiAgent.project?.name || "Project",
            connectionStatus: connectionStatus,
          };

          if (vars["viewAIAgentsLink"]) {
            pushMessageParams.clickAction = vars["viewAIAgentsLink"];
          }

          const pushMessage: PushNotificationMessage =
            PushNotificationUtil.createAIAgentStatusChangedNotification(
              pushMessageParams,
            );

          const eventType: NotificationSettingEventType =
            NotificationSettingEventType.SEND_AI_AGENT_STATUS_CHANGED_OWNER_NOTIFICATION;

          const whatsAppMessage: WhatsAppMessagePayload =
            createWhatsAppMessageFromTemplate({
              eventType,
              templateVariables: {
                ai_agent_name: aiAgent.name!,
                ai_agent_status: connectionStatus,
                ai_agent_link: vars["viewAIAgentsLink"] || "",
              },
            });

          await UserNotificationSettingService.sendUserNotification({
            userId: user.id!,
            projectId: aiAgent.projectId!,
            emailEnvelope: emailMessage,
            smsMessage: sms,
            callRequestMessage: callMessage,
            pushNotificationMessage: pushMessage,
            whatsAppMessage,
            eventType,
          });
        } catch (e) {
          logger.error(
            "Error in sending AI agent status changed resource notification",
            { projectId: aiAgent.projectId?.toString() } as LogAttributes,
          );
          logger.error(e, {
            projectId: aiAgent.projectId?.toString(),
          } as LogAttributes);
        }
      }
    });
  }

  /*
   * Where an AI agent's emails, pushes and messages send its owners: the
   * project's Code page, where a repository's request box says whether an
   * agent is online.
   * They linked to an AI Agents page under Project Settings, which was
   * retired when Runners replaced the agent container, so the link opened
   * nothing.
   */
  @CaptureSpan()
  public async getLinkInDashboard(projectId: ObjectID): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/code`,
    );
  }

  /*
   * Whether an AI agent with this id exists. Asked only for a key that did
   * not match it, so that a wrong key is counted only for an agent there is
   * (WrongComponentKeyLimit): an id no agent has can never be let in,
   * whatever key comes with it.
   */
  @CaptureSpan()
  public async hasAIAgentWithId(aiAgentId: ObjectID): Promise<boolean> {
    const aiAgent: Model | null = await this.findOneBy({
      query: {
        _id: aiAgentId.toString(),
      },
      select: {
        _id: true,
      },
      props: {
        isRoot: true,
      },
    });

    return Boolean(aiAgent);
  }

  /*
   * An AI agent of the project's own - from before Runners, when a project
   * created its agent itself - that is alive now, or null. It serves the
   * project's repositories that pick no Runner, as it always did.
   */
  @CaptureSpan()
  public async getOnlineProjectAIAgent(
    projectId: ObjectID,
  ): Promise<Model | null> {
    const agents: Array<Model> = await this.findBy({
      query: {
        projectId: projectId,
      },
      select: {
        _id: true,
        name: true,
        lastAlive: true,
        connectionStatus: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return (
      agents.find((agent: Model): boolean => {
        return this.isAgentAlive(agent);
      }) || null
    );
  }

  public isAgentAlive(agent: Model): boolean {
    if (agent.connectionStatus === AIAgentConnectionStatus.Connected) {
      return true;
    }

    if (!agent.lastAlive) {
      return false;
    }

    const fiveMinutesAgo: Date = OneUptimeDate.getSomeMinutesAgo(5);
    return OneUptimeDate.isAfter(agent.lastAlive, fiveMinutesAgo);
  }
}

export default new Service();
