import ProjectService from "../../Services/ProjectService";
import WorkspaceNotificationRuleService from "../../Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../Services/WorkspaceProjectAuthTokenService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspaceBrokenNotice, {
  WorkspaceBrokenEmail,
} from "./WorkspaceBrokenNotice";
import { WorkspaceSendMessageResponse } from "./WorkspaceBase";
import WorkspacePostRefusalUtil, {
  WorkspacePostRefusal,
  WorkspacePostRefusalScope,
} from "./WorkspacePostRefusal";
import WorkspaceAppOutcomes from "./WorkspaceAppOutcomes";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import PartialEntity from "../../../Types/Database/PartialEntity";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import WorkspaceMessagePayload, {
  WorkspacePayloadRule,
} from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";

/*
 * A SLACK, MICROSOFT TEAMS OR MATTERMOST CONNECTION, OR A RULE'S CHANNEL,
 * THAT STOPPED TAKING POSTS, WRITTEN DOWN (#12939; Mattermost's, #13055).
 *
 * A connection counted as connected for as long as its row existed: an
 * uninstalled app, a revoked token, an archived channel made every post
 * fail while the project's pages said Connected, and nobody was told. Now
 * how each post went (WorkspacePostRefusal reads the workspace's answer)
 * is written where it belongs:
 *
 *   - the connection's refusal on the project's connection
 *     (WorkspaceProjectAuthToken.brokenSince, brokenReason), and the
 *     project's owners and admins are emailed once, by whichever server
 *     marks it first (one statement claims the mark);
 *   - a channel's on the rules that post in it
 *     (WorkspaceNotificationRule.brokenSince, brokenReason);
 *   - a post that goes out clears both, as connecting again clears the
 *     connection's (WorkspaceProjectAuthTokenService.refreshAuthToken);
 *   - the Bot Framework refusing the server's own Teams bot - a 401,
 *     BotNotRegistered - on neither: every project posts as that bot, so
 *     it is told to OneUptime Health (WorkspaceAppOutcomes, #13054), and a
 *     Teams post that goes out tells it the bot is taken again.
 *
 * A message is judged whole, once all its posts are made: a rule that
 * names two channels, one archived, stays marked while the other takes
 * its posts, and a connection one post was refused with is marked
 * whatever another said.
 *
 * Only what changes is written: the post path knows the connection's
 * state from the row it reads to post, and each rule's from the rules it
 * matched (WorkspacePayloadRule), so a post that goes out as before reads
 * and writes nothing more. Slack not answering now - a rate limit, an
 * outage - marks nothing.
 *
 * Never throws: how a post went is bookkeeping, and the post itself, and
 * the other destinations of the message, carry on whatever happens here.
 */

// The longest reason kept: the columns hold 500 characters.
const MAX_REASON_LENGTH: number = 500;

// One post of a message: what the workspace answered, or what it threw.
export interface WorkspacePostOutcome {
  workspaceType: WorkspaceType;
  // The connection it was posted with, as read to post.
  connection: Pick<WorkspaceProjectAuthToken, "id" | "brokenSince">;
  payload: WorkspaceMessagePayload;
  response?: WorkspaceSendMessageResponse | undefined;
  thrown?: unknown;
}

// A refusal read from a post, with the destination it was for.
interface PostRefusal {
  refusal: WorkspacePostRefusal;
  // The channel or chat it was refused for, as people name it: "#incidents".
  destination: string;
}

// How a connection's posts of one message went.
interface ConnectionOutcome {
  workspaceType: WorkspaceType;
  connectionId: ObjectID;
  wasBroken: boolean;
  refusal: PostRefusal | null;
  isPosted: boolean;
}

// How the posts to a rule's channels of one message went.
interface RuleOutcome {
  rule: WorkspacePayloadRule;
  refusal: PostRefusal | null;
  isPosted: boolean;
}

const cut: (text: string) => string = (text: string): string => {
  return text.length > MAX_REASON_LENGTH
    ? text.substring(0, MAX_REASON_LENGTH)
    : text;
};

export default class WorkspaceBrokenState {
  /*
   * How the posts of one message went - what the workspace answered each,
   * or what it threw - written on the project's connections and on the
   * rules whose channels they were.
   */
  @CaptureSpan()
  public static async recordPosts(data: {
    projectId: ObjectID;
    posts: Array<WorkspacePostOutcome>;
  }): Promise<void> {
    try {
      const connections: Map<string, ConnectionOutcome> = new Map<
        string,
        ConnectionOutcome
      >();
      const rules: Map<string, RuleOutcome> = new Map<string, RuleOutcome>();

      // How the server's own Teams bot fared in this message (#13054).
      let isTeamsBotPosted: boolean = false;
      let teamsBotRefusal: string | null = null;

      for (const post of data.posts) {
        if (!post.connection.id) {
          continue;
        }

        const refusals: Array<PostRefusal> =
          WorkspaceBrokenState.getRefusals(post);

        const isPosted: boolean = (post.response?.threads.length || 0) > 0;

        if (post.workspaceType === WorkspaceType.MicrosoftTeams) {
          isTeamsBotPosted = isTeamsBotPosted || isPosted;
          teamsBotRefusal =
            teamsBotRefusal ||
            refusals.find((refusal: PostRefusal): boolean => {
              return refusal.refusal.scope === WorkspacePostRefusalScope.App;
            })?.refusal.code ||
            null;
        }

        const connectionRefusal: PostRefusal | undefined = refusals.find(
          (refusal: PostRefusal): boolean => {
            return (
              refusal.refusal.scope === WorkspacePostRefusalScope.Connection
            );
          },
        );

        const channelRefusal: PostRefusal | undefined = refusals.find(
          (refusal: PostRefusal): boolean => {
            return refusal.refusal.scope === WorkspacePostRefusalScope.Channel;
          },
        );

        const connectionKey: string = post.connection.id.toString();

        const connection: ConnectionOutcome = connections.get(
          connectionKey,
        ) || {
          workspaceType: post.workspaceType,
          connectionId: post.connection.id,
          wasBroken: Boolean(post.connection.brokenSince),
          refusal: null,
          isPosted: false,
        };

        connection.refusal = connection.refusal || connectionRefusal || null;
        connection.isPosted = connection.isPosted || isPosted;
        connections.set(connectionKey, connection);

        // The connection refused for the rules: their channels said nothing.
        if (connectionRefusal) {
          continue;
        }

        for (const rule of post.payload.notificationRules || []) {
          if (!rule.id) {
            continue;
          }

          const outcome: RuleOutcome = rules.get(rule.id) || {
            rule: rule,
            refusal: null,
            isPosted: false,
          };

          outcome.refusal = outcome.refusal || channelRefusal || null;
          outcome.isPosted = outcome.isPosted || isPosted;
          rules.set(rule.id, outcome);
        }
      }

      /*
       * Told, never waited for: a post that went out says the Bot Framework
       * takes the bot, and clears a refusal OneUptime Health says; a
       * refusal of the bot itself says it does not, for every project.
       */
      if (isTeamsBotPosted) {
        void WorkspaceAppOutcomes.microsoftTeamsPost({ isPosted: true });
      } else if (teamsBotRefusal) {
        void WorkspaceAppOutcomes.microsoftTeamsPost({
          isPosted: false,
          refusal: teamsBotRefusal,
        });
      }

      for (const connection of connections.values()) {
        if (connection.refusal) {
          if (!connection.wasBroken) {
            await WorkspaceBrokenState.markConnectionBroken({
              projectId: data.projectId,
              workspaceType: connection.workspaceType,
              connectionId: connection.connectionId,
              reason: connection.refusal.refusal.code,
            });
          }

          continue;
        }

        if (connection.isPosted && connection.wasBroken) {
          await WorkspaceBrokenState.clearConnection(connection.connectionId);
        }
      }

      for (const outcome of rules.values()) {
        if (outcome.refusal) {
          if (!outcome.rule.isBroken) {
            await WorkspaceBrokenState.markRuleBroken({
              ruleId: new ObjectID(outcome.rule.id),
              reason: `${outcome.refusal.destination}: ${outcome.refusal.refusal.code}`,
            });
          }

          continue;
        }

        if (outcome.isPosted && outcome.rule.isBroken) {
          await WorkspaceBrokenState.clearRule(new ObjectID(outcome.rule.id));
        }
      }
    } catch (err) {
      logger.warn(
        `Could not write down how the posts of a message went for project ${data.projectId.toString()}.`,
      );
      logger.warn(err);
    }
  }

  /*
   * Slack said the app was uninstalled from a workspace, or its token
   * revoked (app_uninstalled, tokens_revoked): every project connected to
   * it is marked at once, before a post finds out. Never throws.
   */
  @CaptureSpan()
  public static async markConnectionsBroken(data: {
    workspaceType: WorkspaceType;
    connections: Array<Pick<WorkspaceProjectAuthToken, "id" | "projectId">>;
    reason: string;
  }): Promise<void> {
    for (const connection of data.connections) {
      if (!connection.id || !connection.projectId) {
        continue;
      }

      try {
        await WorkspaceBrokenState.markConnectionBroken({
          projectId: connection.projectId,
          workspaceType: data.workspaceType,
          connectionId: connection.id,
          reason: data.reason,
        });
      } catch (err) {
        logger.warn(
          `Could not mark project ${connection.projectId.toString()}'s ${data.workspaceType} connection as not working.`,
        );
        logger.warn(err);
      }
    }
  }

  // The refusals a post carries: per channel, or what the whole post threw.
  private static getRefusals(data: {
    workspaceType: WorkspaceType;
    payload: WorkspaceMessagePayload;
    response?: WorkspaceSendMessageResponse | undefined;
    thrown?: unknown;
  }): Array<PostRefusal> {
    const refusals: Array<PostRefusal> = [];

    if (data.thrown !== undefined) {
      const refusal: WorkspacePostRefusal | null = WorkspacePostRefusalUtil.of({
        workspaceType: data.workspaceType,
        error: data.thrown,
      });

      if (refusal) {
        refusals.push({
          refusal: refusal,
          destination: WorkspaceBrokenState.getDestination({
            workspaceType: data.workspaceType,
            name:
              data.payload.channelNames[0] ||
              data.payload.channelIds[0] ||
              (data.payload.chatIds || [])[0] ||
              "",
          }),
        });
      }
    }

    for (const error of data.response?.errors || []) {
      if (!error.refusal) {
        continue;
      }

      refusals.push({
        refusal: error.refusal,
        destination: WorkspaceBrokenState.getDestination({
          workspaceType: data.workspaceType,
          name: error.channel.name || error.channel.id,
        }),
      });
    }

    return refusals;
  }

  // A channel as people name it: Slack's with its #, Microsoft Teams' as it is.
  private static getDestination(data: {
    workspaceType: WorkspaceType;
    name: string;
  }): string {
    const name: string = data.name.trim();

    if (!name) {
      return "the channel";
    }

    if (data.workspaceType === WorkspaceType.Slack && !name.startsWith("#")) {
      return `#${name}`;
    }

    return name;
  }

  /*
   * Marks the connection as not working since now, once: the statement
   * that finds it working marks it, and only that server tells the
   * project's owners and admins.
   */
  private static async markConnectionBroken(data: {
    projectId: ObjectID;
    workspaceType: WorkspaceType;
    connectionId: ObjectID;
    reason: string;
  }): Promise<void> {
    const brokenSince: Date = OneUptimeDate.getCurrentDate();
    const reason: string = cut(data.reason);

    const isMarked: boolean =
      await WorkspaceProjectAuthTokenService.compareAndSetColumnsByIdWithoutHooks(
        {
          id: data.connectionId,
          data: {
            brokenSince: brokenSince,
            brokenReason: reason,
          },
          expectedData: {
            brokenSince: null,
          } as unknown as PartialEntity<WorkspaceProjectAuthToken>,
          skipUpdateDateColumn: true,
        },
      );

    if (!isMarked) {
      return;
    }

    logger.warn(
      `Project ${data.projectId.toString()}'s ${data.workspaceType} connection stopped taking posts: ${reason}.`,
    );

    await WorkspaceBrokenState.tellOwnersAndAdmins({
      projectId: data.projectId,
      workspaceType: data.workspaceType,
      brokenSince: brokenSince,
      reason: reason,
    });
  }

  private static async clearConnection(connectionId: ObjectID): Promise<void> {
    await WorkspaceProjectAuthTokenService.updateColumnsByIdWithoutHooks({
      id: connectionId,
      data: {
        brokenSince: null,
        brokenReason: null,
      } as unknown as PartialEntity<WorkspaceProjectAuthToken>,
      skipUpdateDateColumn: true,
    });
  }

  // Marks the rule, once: a rule marked already keeps the time it was first.
  private static async markRuleBroken(data: {
    ruleId: ObjectID;
    reason: string;
  }): Promise<void> {
    await WorkspaceNotificationRuleService.compareAndSetColumnsByIdWithoutHooks(
      {
        id: data.ruleId,
        data: {
          brokenSince: OneUptimeDate.getCurrentDate(),
          brokenReason: cut(data.reason),
        },
        expectedData: {
          brokenSince: null,
        } as unknown as PartialEntity<WorkspaceNotificationRule>,
        skipUpdateDateColumn: true,
      },
    );
  }

  private static async clearRule(ruleId: ObjectID): Promise<void> {
    await WorkspaceNotificationRuleService.updateColumnsByIdWithoutHooks({
      id: ruleId,
      data: {
        brokenSince: null,
        brokenReason: null,
      } as unknown as PartialEntity<WorkspaceNotificationRule>,
      skipUpdateDateColumn: true,
    });
  }

  /*
   * Emails the project's owners and admins that the connection stopped
   * taking posts. A failure to email is logged: the project's page and
   * Setup Health still say it.
   */
  private static async tellOwnersAndAdmins(data: {
    projectId: ObjectID;
    workspaceType: WorkspaceType;
    brokenSince: Date;
    reason: string;
  }): Promise<void> {
    try {
      const project: Project | null = await ProjectService.findOneById({
        id: data.projectId,
        select: { name: true },
        props: { isRoot: true },
      });

      const people: Array<User> = [];

      for (const permission of [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
      ]) {
        for (const user of await ProjectService.getUsersHolding(
          data.projectId,
          permission,
        )) {
          if (
            !people.some((known: User): boolean => {
              return known.id?.toString() === user.id?.toString();
            })
          ) {
            people.push(user);
          }
        }
      }

      if (people.length === 0) {
        return;
      }

      const email: WorkspaceBrokenEmail = WorkspaceBrokenNotice.getEmail({
        projectId: data.projectId,
        projectName: project?.name || "your project",
        workspaceType: data.workspaceType,
        brokenSince: data.brokenSince,
        reason: data.reason,
      });

      await ProjectService.sendEmailToOwnersAndWait({
        projectId: data.projectId,
        owners: people,
        subject: email.subject,
        message: email.html,
      });
    } catch (err) {
      logger.error(
        `Could not tell the Project Owners and Project Admins of project ${data.projectId.toString()} that its ${data.workspaceType} connection stopped taking posts.`,
      );
      logger.error(err);
    }
  }
}
