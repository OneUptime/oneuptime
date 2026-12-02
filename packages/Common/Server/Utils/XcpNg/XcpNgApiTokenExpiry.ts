import DatabaseConfig from "../../DatabaseConfig";
import ProjectService from "../../Services/ProjectService";
import Select from "../../Types/Database/Select";
import TeamMemberService from "../../Services/TeamMemberService";
import UserNotificationSettingService from "../../Services/UserNotificationSettingService";
import XcpNgConnectionService from "../../Services/XcpNgConnectionService";
import XcpNgPoolFeedService from "../../Services/XcpNgPoolFeedService";
import XcpNgPoolOwnerTeamService from "../../Services/XcpNgPoolOwnerTeamService";
import XcpNgPoolOwnerUserService from "../../Services/XcpNgPoolOwnerUserService";
import XcpNgPoolService from "../../Services/XcpNgPoolService";
import logger from "../Logger";
import OwnerNotificationDeliveries, {
  OwnerNotificationDelivery,
} from "../Notification/OwnerNotificationDeliveries";
import XcpNgApiTokenExpiryNotice, {
  XcpNgApiTokenExpiryNoticeContent,
  XcpNgApiTokenExpiryNoticeFacts,
  XcpNgApiTokenExpiryStep,
} from "./XcpNgApiTokenExpiryNotice";
import User from "../../../Models/DatabaseModels/User";
import XcpNgConnection from "../../../Models/DatabaseModels/XcpNgConnection";
import XcpNgPool from "../../../Models/DatabaseModels/XcpNgPool";
import { XcpNgPoolFeedEventType } from "../../../Models/DatabaseModels/XcpNgPoolFeed";
import XcpNgPoolOwnerTeam from "../../../Models/DatabaseModels/XcpNgPoolOwnerTeam";
import XcpNgPoolOwnerUser from "../../../Models/DatabaseModels/XcpNgPoolOwnerUser";
import URL from "../../../Types/API/URL";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { Red500, Yellow500 } from "../../../Types/BrandColors";
import LIMIT_MAX, { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import { OwnerNotificationKind } from "../../../Types/Notification/OwnerNotificationDelivery";
import ObjectID from "../../../Types/ObjectID";
import XcpNgCollectionMethod from "../../../Types/XcpNg/XcpNgCollectionMethod";
import {
  XCP_NG_EDIT_CONNECTION_QUERY_NAME,
  XCP_NG_EDIT_CONNECTION_QUERY_VALUE,
} from "../../../Types/XcpNg/XcpNgEditConnectionLink";
import { XCP_NG_API_TOKEN_WARNING_DAYS } from "../../../Utils/XcpNg/XcpNgCollectionSettings";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";

/*
 * AN XEN ORCHESTRA API TOKEN'S LIFE (#10996, #11316).
 *
 * Xen Orchestra's tokens expire - after 30 days unless they were made for
 * longer - and an expired one is simply forgotten, so the first sign would
 * be alarms and backups going quiet. OneUptime reads each saved token's
 * expiry (XenOrchestraClient.readApiToken, at most once an hour), and tells
 * of it at two steps:
 *
 *   - two weeks before it expires (XCP_NG_API_TOKEN_WARNING_DAYS), and
 *   - on its last day: less than 24 hours to go.
 *
 * At each step, once, the feed of every pool read through the connection
 * says so, and the owners of those pools are told - by email, and by SMS,
 * a call or push as their notification setting has it - with the expiry in
 * their own zone and on their own clock, and a link that opens Edit
 * Connection (XcpNgApiTokenExpiryNotice). The project's owners are told in
 * their place when the pools have none, as every owner notification does.
 *
 * Once per step, never on every hourly check: what was told is kept on the
 * connection (apiTokenExpiryWarnedAt, the moment the last step was told),
 * and a step is told only when it comes after it. The step is taken by a
 * compare-and-set on that moment and on the expiry as read, so of two runs
 * at once only one tells, and a token replaced since it was read is not
 * told of. Whom it is to tell is written first (OwnerNotificationDeliveries),
 * so a run that stops part way leaves its people to the next, which tells
 * them first - unless the token was replaced or renewed meanwhile, which
 * gives them up.
 *
 * A new token stops it at once: saving one forgets the expiry and what was
 * told (XcpNgConnectionRules.afterWrite), and a token renewed in Xen
 * Orchestra - a later expiry - forgets what was told
 * (XcpNgProbeCollectionStore). Either is told of afresh when its own time
 * comes. A token past its expiry is not told of: its checks say so on the
 * connection's page.
 */

const MINUTE_IN_MS: number = 60 * 1000;
const DAY_IN_MS: number = 24 * 60 * MINUTE_IN_MS;

export const XCP_NG_API_TOKEN_NOTICE_KIND: OwnerNotificationKind =
  OwnerNotificationKind.XcpNgApiTokenExpiring;

// Days from now to `date`, rounded up: "in 3 days" on the 3rd day before.
export function getDaysUntil(date: Date, now: Date): number {
  return Math.max(
    0,
    Math.ceil((date.getTime() - now.getTime()) / (24 * 60 * 60 * 1000)),
  );
}

/*
 * The step a token's expiry calls for now: its last day, then the two weeks
 * before it; null outside both - further off, or expired.
 */
export function getDueApiTokenStep(data: {
  expiresAt: Date;
  now: Date;
}): XcpNgApiTokenExpiryStep | null {
  const left: number = data.expiresAt.getTime() - data.now.getTime();

  if (!Number.isFinite(left) || left <= 0) {
    return null;
  }

  if (left <= DAY_IN_MS) {
    return XcpNgApiTokenExpiryStep.LastDay;
  }

  if (left <= XCP_NG_API_TOKEN_WARNING_DAYS * DAY_IN_MS) {
    return XcpNgApiTokenExpiryStep.TwoWeeks;
  }

  return null;
}

/*
 * The step its people were last told of, read from when they were: on its
 * last day, the last step; before it, the two weeks; null when never.
 */
export function getToldApiTokenStep(data: {
  expiresAt: Date;
  warnedAt: Date | null | undefined;
}): XcpNgApiTokenExpiryStep | null {
  if (!data.warnedAt) {
    return null;
  }

  const told: number = new Date(data.warnedAt).getTime();

  if (!Number.isFinite(told)) {
    return null;
  }

  return told >= data.expiresAt.getTime() - DAY_IN_MS
    ? XcpNgApiTokenExpiryStep.LastDay
    : XcpNgApiTokenExpiryStep.TwoWeeks;
}

// The step to tell of now, or null: one is due, and comes after the last told.
export function getApiTokenStepToTell(data: {
  expiresAt: Date;
  warnedAt: Date | null | undefined;
  now: Date;
}): XcpNgApiTokenExpiryStep | null {
  const due: XcpNgApiTokenExpiryStep | null = getDueApiTokenStep(data);

  if (due === null) {
    return null;
  }

  const told: XcpNgApiTokenExpiryStep | null = getToldApiTokenStep(data);

  return told !== null && told >= due ? null : due;
}

/*
 * A step of a token, as its notice's occurrence: the minute it expires and
 * the step - 29,916,000 and 2 are 299160002. A token renewed or replaced is
 * a notice of its own; so is each step.
 */
export function getApiTokenNoticeOccurrence(data: {
  expiresAt: Date;
  step: XcpNgApiTokenExpiryStep;
}): number {
  return Math.floor(data.expiresAt.getTime() / MINUTE_IN_MS) * 10 + data.step;
}

export function readApiTokenNoticeOccurrence(occurrence: number): {
  expiresAtMinute: number;
  step: XcpNgApiTokenExpiryStep;
} {
  return {
    expiresAtMinute: Math.floor(occurrence / 10),
    step:
      occurrence % 10 === XcpNgApiTokenExpiryStep.LastDay
        ? XcpNgApiTokenExpiryStep.LastDay
        : XcpNgApiTokenExpiryStep.TwoWeeks,
  };
}

// Whether a token's expiry is the one an occurrence is of.
export function isSameApiTokenExpiry(
  expiresAt: Date | null | undefined,
  occurrence: number,
): boolean {
  return (
    Boolean(expiresAt) &&
    Math.floor(new Date(expiresAt!).getTime() / MINUTE_IN_MS) ===
      readApiTokenNoticeOccurrence(occurrence).expiresAtMinute
  );
}

export function getApiTokenExpiryFeedLine(data: {
  connectionName: string;
  expiresAt: Date;
  now: Date;
}): { feedInfo: MarkdownText; moreInformation: MarkdownText } {
  const days: number = getDaysUntil(data.expiresAt, data.now);
  const date: string = data.expiresAt.toISOString().substring(0, 10);
  const isLastDay: boolean =
    data.expiresAt.getTime() - data.now.getTime() <= DAY_IN_MS;

  return {
    feedInfo: isLastDay
      ? mdText`⏳ The Xen Orchestra API token of ${FeedMarkdown.code(
          data.connectionName,
        )} expires within a day, on ${date}. Metrics keep coming without it; alarms and backups need it.`
      : // More than a day left is two days or more: never "in 1 day".
        mdText`⏳ The Xen Orchestra API token of ${FeedMarkdown.code(
          data.connectionName,
        )} expires on ${date}, in ${String(days)} days. Metrics keep coming without it; alarms and backups need it.`,
    moreInformation: mdText`Create a new token for the read-only user in Xen Orchestra - in its user settings, or with ${FeedMarkdown.code(
      "xo-cli create-token",
    )} - and paste it into API Token with Edit Connection on the connection's page in OneUptime (XCP-ng, then Connections).`,
  };
}

// The connection's page in the Dashboard, opening Edit Connection as it loads.
export async function getEditConnectionLink(data: {
  projectId: ObjectID;
  xcpNgConnectionId: ObjectID;
}): Promise<string> {
  const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

  return URL.fromString(dashboardUrl.toString())
    .addRoute(
      `/${data.projectId.toString()}/xcp-ng/connections/${data.xcpNgConnectionId.toString()}`,
    )
    .addQueryParam(
      XCP_NG_EDIT_CONNECTION_QUERY_NAME,
      XCP_NG_EDIT_CONNECTION_QUERY_VALUE,
    )
    .toString();
}

/*
 * The pools a connection reads now - a probe reads them through it - by
 * name, as the notice lists them.
 */
export async function findPoolsReadByConnection(data: {
  projectId: ObjectID;
  xcpNgConnectionId: ObjectID;
}): Promise<Array<XcpNgPool>> {
  return await XcpNgPoolService.findBy({
    query: {
      projectId: data.projectId,
      xcpNgConnectionId: data.xcpNgConnectionId,
      collectionMethod: XcpNgCollectionMethod.Probe,
    },
    select: {
      _id: true,
      name: true,
    },
    sort: {
      name: SortOrder.Ascending,
    },
    limit: LIMIT_MAX,
    skip: 0,
    props: {
      isRoot: true,
    },
  });
}

/*
 * The owners of the pools: their owner users, and the members of their
 * owner teams, each once - read with their zone and their clock, which
 * their times are written in.
 */
export async function findOwnersOfPools(data: {
  projectId: ObjectID;
  xcpNgPoolIds: Array<ObjectID>;
}): Promise<Array<User>> {
  if (data.xcpNgPoolIds.length === 0) {
    return [];
  }

  const ownerUsers: Array<XcpNgPoolOwnerUser> =
    await XcpNgPoolOwnerUserService.findBy({
      query: {
        projectId: data.projectId,
        xcpNgPoolId: new Includes(data.xcpNgPoolIds),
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
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

  const ownerTeams: Array<XcpNgPoolOwnerTeam> =
    await XcpNgPoolOwnerTeamService.findBy({
      query: {
        projectId: data.projectId,
        xcpNgPoolId: new Includes(data.xcpNgPoolIds),
      },
      select: {
        _id: true,
        teamId: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

  const users: Map<string, User> = new Map();

  for (const owner of ownerUsers) {
    if (owner.user?.id) {
      users.set(owner.user.id.toString(), owner.user);
    }
  }

  const teamIds: Array<ObjectID> = [];

  for (const team of ownerTeams) {
    if (
      team.teamId &&
      !teamIds.some((teamId: ObjectID): boolean => {
        return teamId.toString() === team.teamId!.toString();
      })
    ) {
      teamIds.push(team.teamId);
    }
  }

  if (teamIds.length > 0) {
    for (const member of await TeamMemberService.getUsersInTeams(teamIds)) {
      if (member.id && !users.has(member.id.toString())) {
        users.set(member.id.toString(), member);
      }
    }
  }

  return Array.from(users.values());
}

// What one run reads once: each project's owners and name.
class RunReads {
  private projectOwners: Map<string, Promise<Array<User>>> = new Map();

  public getProjectOwners(projectId: ObjectID): Promise<Array<User>> {
    const key: string = projectId.toString();
    let owners: Promise<Array<User>> | undefined = this.projectOwners.get(key);

    if (!owners) {
      owners = ProjectService.getOwners(projectId);
      // A failed read is not kept: the next connection of the project reads again.
      owners.catch((): void => {
        this.projectOwners.delete(key);
      });
      this.projectOwners.set(key, owners);
    }

    return owners;
  }
}

// A connection as the job reads it.
export const API_TOKEN_CONNECTION_SELECT: Select<XcpNgConnection> = {
  _id: true,
  projectId: true,
  name: true,
  isApiTokenSet: true,
  apiTokenExpiresAt: true,
  apiTokenExpiryWarnedAt: true,
  project: {
    name: true,
  },
};

// What one run did.
export interface XcpNgApiTokenExpiryRun {
  // Connections whose token expires within the warning window.
  read: number;
  // Connections whose step this run took and told.
  told: number;
}

export default class XcpNgApiTokenExpiry {
  /*
   * One run, every hour: what a stopped run left untold first, then every
   * token whose next step is due, each told once. Exported for tests, with
   * the time a test gives.
   */
  public static async warnExpiringTokens(options?: {
    now?: Date | undefined;
  }): Promise<XcpNgApiTokenExpiryRun> {
    const now: Date = options?.now || OneUptimeDate.getCurrentDate();
    const reads: RunReads = new RunReads();
    const run: XcpNgApiTokenExpiryRun = { read: 0, told: 0 };

    await XcpNgApiTokenExpiry.resume({ now, reads });

    const connections: Array<XcpNgConnection> =
      await XcpNgConnectionService.findApiTokensExpiringSoon({ now });

    for (const connection of connections) {
      run.read++;

      if (
        !connection.id ||
        !connection.projectId ||
        !connection.apiTokenExpiresAt
      ) {
        continue;
      }

      try {
        if (await XcpNgApiTokenExpiry.warnOne({ connection, now, reads })) {
          run.told++;
        }
      } catch (error) {
        // One connection that fails costs only itself: it is read again next hour.
        logger.error(
          `Could not warn about the API token of XCP-ng connection ${connection.id.toString()}: ${
            error instanceof Error ? error.message : String(error)
          }`,
          { projectId: connection.projectId.toString() },
        );
      }
    }

    return run;
  }

  /*
   * A connection whose next step may be due: told of when it is - its
   * people written down first, then the step taken, then the pools' feeds
   * and each person told. Whether this run told it.
   */
  private static async warnOne(data: {
    connection: XcpNgConnection;
    now: Date;
    reads: RunReads;
  }): Promise<boolean> {
    const connection: XcpNgConnection = data.connection;
    const expiresAt: Date = new Date(connection.apiTokenExpiresAt!);
    const step: XcpNgApiTokenExpiryStep | null = getApiTokenStepToTell({
      expiresAt: expiresAt,
      warnedAt: connection.apiTokenExpiryWarnedAt,
      now: data.now,
    });

    if (step === null) {
      return false;
    }

    const projectId: ObjectID = connection.projectId!;
    const pools: Array<XcpNgPool> = await findPoolsReadByConnection({
      projectId: projectId,
      xcpNgConnectionId: connection.id!,
    });

    const delivery: OwnerNotificationDelivery =
      await OwnerNotificationDeliveries.planForOwnersOf({
        notification: {
          kind: XCP_NG_API_TOKEN_NOTICE_KIND,
          projectId: projectId,
          resourceId: connection.id!,
          eventId: connection.id!,
          occurrence: getApiTokenNoticeOccurrence({ expiresAt, step }),
        },
        findOwners: (): Promise<Array<User>> => {
          return findOwnersOfPools({
            projectId: projectId,
            xcpNgPoolIds: pools
              .map((pool: XcpNgPool): ObjectID | null => {
                return pool.id;
              })
              .filter((id: ObjectID | null): id is ObjectID => {
                return id !== null;
              }),
          });
        },
        findProjectOwners: (): Promise<Array<User>> => {
          return data.reads.getProjectOwners(projectId);
        },
        writesFeedItem: false,
      });

    // Taken: this run tells it, the token is the one read, and it is not told twice.
    const isTaken: boolean =
      await XcpNgConnectionService.compareAndSetColumnsByIdWithoutHooks({
        id: connection.id!,
        data: {
          apiTokenExpiryWarnedAt: data.now,
        } as never,
        expectedData: {
          isApiTokenSet: true,
          apiTokenExpiresAt: expiresAt,
          apiTokenExpiryWarnedAt: connection.apiTokenExpiryWarnedAt
            ? new Date(connection.apiTokenExpiryWarnedAt)
            : null,
        } as never,
        skipUpdateDateColumn: true,
      });

    if (!isTaken) {
      return false;
    }

    await XcpNgApiTokenExpiry.writeFeedLines({
      projectId: projectId,
      connectionName: connection.name || "",
      expiresAt: expiresAt,
      now: data.now,
      pools: pools,
    });

    await XcpNgApiTokenExpiry.tell({
      delivery: delivery,
      facts: await XcpNgApiTokenExpiry.getFacts({
        connection: connection,
        expiresAt: expiresAt,
        step: step,
        now: data.now,
        pools: pools,
      }),
    });

    return true;
  }

  private static async getFacts(data: {
    connection: XcpNgConnection;
    expiresAt: Date;
    step: XcpNgApiTokenExpiryStep;
    now: Date;
    pools: Array<XcpNgPool>;
  }): Promise<XcpNgApiTokenExpiryNoticeFacts> {
    return {
      connectionName: data.connection.name || "XCP-ng connection",
      projectName: data.connection.project?.name || "Project",
      expiresAt: data.expiresAt,
      step: data.step,
      now: data.now,
      poolNames: data.pools
        .map((pool: XcpNgPool): string => {
          return pool.name || "";
        })
        .filter((name: string): boolean => {
          return name.length > 0;
        }),
      editConnectionLink: await getEditConnectionLink({
        projectId: data.connection.projectId!,
        xcpNgConnectionId: data.connection.id!,
      }),
    };
  }

  // The line on the feed of every pool read through the connection.
  private static async writeFeedLines(data: {
    projectId: ObjectID;
    connectionName: string;
    expiresAt: Date;
    now: Date;
    pools: Array<XcpNgPool>;
  }): Promise<void> {
    const line: { feedInfo: MarkdownText; moreInformation: MarkdownText } =
      getApiTokenExpiryFeedLine({
        connectionName: data.connectionName,
        expiresAt: data.expiresAt,
        now: data.now,
      });
    const isLastDay: boolean =
      getDueApiTokenStep({ expiresAt: data.expiresAt, now: data.now }) ===
      XcpNgApiTokenExpiryStep.LastDay;

    for (const pool of data.pools) {
      if (!pool.id) {
        continue;
      }

      await XcpNgPoolFeedService.createXcpNgPoolFeedItem({
        xcpNgPoolId: pool.id,
        projectId: data.projectId,
        xcpNgPoolFeedEventType: XcpNgPoolFeedEventType.XcpNgPoolUpdated,
        displayColor: isLastDay ? Red500 : Yellow500,
        feedInfoInMarkdown: line.feedInfo.toString(),
        moreInformationInMarkdown: line.moreInformation.toString(),
      });
    }
  }

  /*
   * Tells a delivery's people of the step, each once
   * (OwnerNotificationDelivery.tell): their setting seeded first for one
   * who joined before it existed, then sent on every channel it has on,
   * written for each in their own zone and on their own clock.
   */
  private static async tell(data: {
    delivery: OwnerNotificationDelivery;
    facts: XcpNgApiTokenExpiryNoticeFacts;
  }): Promise<void> {
    if (!data.delivery.hasWorkToDo) {
      return;
    }

    const projectId: ObjectID = data.delivery.notification.projectId;
    const eventType: typeof XcpNgApiTokenExpiryNotice.EVENT_TYPE =
      XcpNgApiTokenExpiryNotice.EVENT_TYPE;

    for (const user of data.delivery.owners) {
      await data.delivery.tell(user, async (): Promise<void> => {
        await UserNotificationSettingService.ensureSettingExistsForUser({
          userId: user.id!,
          projectId: projectId,
          eventType: eventType,
        });

        const content: XcpNgApiTokenExpiryNoticeContent =
          XcpNgApiTokenExpiryNotice.buildContent({
            facts: data.facts,
            recipient: {
              timezone: user.timezone,
              clockFormat: user.clockFormat,
              isOwner: !data.delivery.isProjectOwners,
            },
          });

        await UserNotificationSettingService.sendUserNotification({
          userId: user.id!,
          projectId: projectId,
          eventType: eventType,
          emailEnvelope: content.emailEnvelope,
          smsMessage: content.smsMessage,
          callRequestMessage: content.callRequestMessage,
          pushNotificationMessage: content.pushNotificationMessage,
        });
      });
    }
  }

  /*
   * The people a stopped run left untold, told first, exactly them: their
   * connection read again, and its step told with what it says now. One
   * whose token was replaced, renewed, removed or let expire since is given
   * up: a new token stops the notices at once.
   */
  private static async resume(data: {
    now: Date;
    reads: RunReads;
  }): Promise<void> {
    await OwnerNotificationDeliveries.resume({
      kinds: [XCP_NG_API_TOKEN_NOTICE_KIND],
      notify: async (delivery: OwnerNotificationDelivery): Promise<void> => {
        const connection: XcpNgConnection | null =
          await XcpNgConnectionService.findOneById({
            id: delivery.notification.resourceId,
            select: API_TOKEN_CONNECTION_SELECT,
            props: {
              isRoot: true,
            },
          });

        if (
          !connection ||
          !connection.id ||
          !connection.projectId ||
          !connection.isApiTokenSet ||
          !isSameApiTokenExpiry(
            connection.apiTokenExpiresAt,
            delivery.notification.occurrence,
          )
        ) {
          await delivery.giveUp(
            "the connection is gone, or its API token was replaced, renewed or removed",
          );
          return;
        }

        const expiresAt: Date = new Date(connection.apiTokenExpiresAt!);

        if (expiresAt.getTime() <= data.now.getTime()) {
          await delivery.giveUp("the API token has expired");
          return;
        }

        const pools: Array<XcpNgPool> = await findPoolsReadByConnection({
          projectId: connection.projectId,
          xcpNgConnectionId: connection.id,
        });

        await XcpNgApiTokenExpiry.tell({
          delivery: delivery,
          facts: await XcpNgApiTokenExpiry.getFacts({
            connection: connection,
            expiresAt: expiresAt,
            step: readApiTokenNoticeOccurrence(delivery.notification.occurrence)
              .step,
            now: data.now,
            pools: pools,
          }),
        });
      },
    });
  }
}
