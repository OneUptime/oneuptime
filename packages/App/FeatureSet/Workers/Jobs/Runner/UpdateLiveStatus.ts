import RunCron from "../../Utils/Cron";
import { forEachKeysetPage } from "../../Utils/BatchedWork";
import ProbeConnectionDowntimeGrace from "../../Utils/ProbeConnectionDowntimeGrace";
import { getRecordLinkInDashboard } from "../../Utils/ResourceOwnersAdded";
import Runner, {
  RunnerConnectionStatus,
} from "Common/Models/DatabaseModels/Runner";
import RunnerOwnerTeam from "Common/Models/DatabaseModels/RunnerOwnerTeam";
import RunnerOwnerUser from "Common/Models/DatabaseModels/RunnerOwnerUser";
import User from "Common/Models/DatabaseModels/User";
import ProjectService from "Common/Server/Services/ProjectService";
import RunnerOwnerTeamService from "Common/Server/Services/RunnerOwnerTeamService";
import RunnerOwnerUserService from "Common/Server/Services/RunnerOwnerUserService";
import RunnerService from "Common/Server/Services/RunnerService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Select from "Common/Server/Types/Database/Select";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import RunnerConnectionNotification, {
  RunnerConnectionChange,
  RunnerConnectionNotificationContent,
} from "Common/Server/Utils/Runner/RunnerConnectionNotification";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";
import SharedReads from "Common/Server/Utils/SharedReads";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "Common/Types/Runner/RunnerLiveStatus";
import RunnerOfflineEpisodeUtil, {
  RunnerOfflineEpisodeAction,
} from "Common/Types/Runner/RunnerOfflineEpisode";
import { EVERY_MINUTE } from "Common/Utils/CronTime";

/*
 * TELLING A RUNNER'S OWNERS WHEN IT GOES OFFLINE, AND WHEN IT IS BACK
 * (OneUptime issue #12963). Every minute:
 *
 *   1. Runner.connectionStatus is written Disconnected for each Runner still
 *      marked Connected whose last heartbeat is older than the alive window
 *      (RUNNER_ALIVE_WINDOW_IN_MINUTES) of the time OneUptime was receiving,
 *      so Fleet, Setup Health and a cluster's AI access read the truth.
 *      Only Disconnected is written: a heartbeat writes Connected, and a
 *      Runner that signed off (RunnerService.markDisconnected) stays signed
 *      off until its next heartbeat says otherwise.
 *   2. Each Runner is read by the rules of Types/Runner/RunnerOfflineEpisode,
 *      and where it stands is kept in Runner.markedOfflineAt: a project
 *      Runner's owners - its owner users and the members of its owner
 *      teams, or the project's owners when it has none, as a probe's are
 *      (ProbeService.notifyOwnersOnStatusChange) - are told once that it
 *      went offline, and once that it is back, however often it drops out
 *      and comes back in between. A global Runner has no owners: it is
 *      marked as one is, and the master admins' Outage Notifications read
 *      the mark (Types/Runner/GlobalRunnerHeartbeats).
 *
 * Nothing is marked offline in the grace after OneUptime's own downtime
 * (ProbeConnectionDowntimeGrace, with the Runners' own keys and the alive
 * window as its length), when every Runner's last heartbeat is old for a
 * reason that is not the Runner's; silence is measured in the time
 * OneUptime was receiving (ReceivingCoverage) for the same reason. While
 * both Runbooks and Code are switched off on the server, no Runner work
 * runs, and nobody is told.
 *
 * Each move is a compare-and-set on what was read, so of two runs at once
 * only one tells. As a probe's status change is, a notice is sent once at
 * most: a worker stopped between the mark and the sends leaves those owners
 * not told of that change.
 */

export const RUNNER_LIVE_STATUS_JOB_NAME: string = "Runner:UpdateLiveStatus";

// How many Runners a page reads.
export const RUNNER_LIVE_STATUS_PAGE_SIZE: number = 500;

// The cache keys of this job's own downtime grace (ProbeConnectionDowntimeGrace).
export const RUNNER_DOWNTIME_GRACE_NAMESPACE: string =
  "runner-connection-status";

const downtimeGrace: ProbeConnectionDowntimeGrace =
  new ProbeConnectionDowntimeGrace(
    RUNNER_ALIVE_WINDOW_IN_MINUTES,
    RUNNER_DOWNTIME_GRACE_NAMESPACE,
  );

// What a Runner is read with: where it stands, and what its notice names.
const RUNNER_SELECT: Select<Runner> = {
  _id: true,
  name: true,
  description: true,
  projectId: true,
  project: {
    name: true,
  },
  isGlobalRunner: true,
  lastAlive: true,
  markedOfflineAt: true,
};

// What one run did.
export interface RunnerLiveStatusRun {
  // Whether this run could mark a Runner offline: false in the grace.
  canMarkOffline: boolean;
  // Whether no Runner work runs: Runbooks and Code are both off.
  isRunnerWorkOff: boolean;
  // Runners whose connectionStatus this run wrote Disconnected.
  markedDisconnected: number;
  wentOffline: number;
  stillOffline: number;
  backOnline: number;
}

// The Runner's owners: its owner users, and the members of its owner teams, each once.
export async function getRunnerOwners(
  runnerId: ObjectID,
): Promise<Array<User>> {
  const ownerUsers: Array<RunnerOwnerUser> =
    await RunnerOwnerUserService.findBy({
      query: {
        runnerId: runnerId,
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
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: {
        isRoot: true,
      },
    });

  const ownerTeams: Array<RunnerOwnerTeam> =
    await RunnerOwnerTeamService.findBy({
      query: {
        runnerId: runnerId,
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

  const owners: Map<string, User> = new Map<string, User>();

  for (const ownerUser of ownerUsers) {
    if (ownerUser.user?.id) {
      owners.set(ownerUser.user.id.toString(), ownerUser.user);
    }
  }

  const teamIds: Array<ObjectID> = ownerTeams
    .map((ownerTeam: RunnerOwnerTeam): ObjectID | undefined => {
      return ownerTeam.teamId;
    })
    .filter((teamId: ObjectID | undefined): teamId is ObjectID => {
      return Boolean(teamId);
    });

  if (teamIds.length > 0) {
    for (const teamUser of await TeamMemberService.getUsersInTeams(teamIds)) {
      if (teamUser.id && !owners.has(teamUser.id.toString())) {
        owners.set(teamUser.id.toString(), teamUser);
      }
    }
  }

  return Array.from(owners.values());
}

// What one run reads once: each project's owners.
class RunReads {
  private projectOwners: Map<string, Promise<Array<User>>> = new Map();

  public getProjectOwners(projectId: ObjectID): Promise<Array<User>> {
    const key: string = projectId.toString();
    let owners: Promise<Array<User>> | undefined = this.projectOwners.get(key);

    if (!owners) {
      owners = ProjectService.getOwners(projectId);
      // A failed read is not kept: the next Runner of the project reads again.
      owners.catch((): void => {
        this.projectOwners.delete(key);
      });
      this.projectOwners.set(key, owners);
    }

    return owners;
  }
}

/*
 * Tells a project Runner's owners - or the project's, when it has none -
 * that it went offline or is back, each on every channel their "Runner
 * status changed" setting has on: seeded first for one who joined before
 * the setting existed. One whose notice fails is logged; the rest are told
 * all the same.
 */
async function tellRunnerOwners(data: {
  runner: Runner;
  change: RunnerConnectionChange;
  reads: RunReads;
}): Promise<number> {
  const runner: Runner = data.runner;
  const projectId: ObjectID | undefined = runner.projectId;

  if (!runner.id || !projectId || runner.isGlobalRunner || !runner.lastAlive) {
    return 0;
  }

  const reads: RunReads = data.reads;
  let owners: Array<User> = await getRunnerOwners(runner.id);
  const isOwner: boolean = owners.length > 0;

  if (!isOwner) {
    owners = await reads.getProjectOwners(projectId);
  }

  if (owners.length === 0) {
    return 0;
  }

  const viewRunnerLink: string = (
    await getRecordLinkInDashboard(
      projectId,
      `runbooks/runners/${runner.id.toString()}`,
    )
  ).toString();
  const eventType: typeof RunnerConnectionNotification.EVENT_TYPE =
    RunnerConnectionNotification.EVENT_TYPE;
  let told: number = 0;

  /*
   * One pass that names everybody told here, so what their notifications
   * read of each of them is read once for all of them (SharedReads).
   */
  await SharedReads.newPass({
    people: owners.map((user: User): ObjectID | null => {
      return user.id;
    }),
  }).run(async (): Promise<void> => {
    for (const user of owners) {
      if (!user.id) {
        continue;
      }

      try {
        await UserNotificationSettingService.ensureSettingExistsForUser({
          userId: user.id,
          projectId: projectId,
          eventType: eventType,
        });

        const content: RunnerConnectionNotificationContent =
          RunnerConnectionNotification.buildContent({
            change: data.change,
            runnerId: runner.id!.toString(),
            runnerName: runner.name || "Runner",
            runnerDescription: runner.description,
            projectName: runner.project?.name || "Project",
            lastHeartbeat: runner.lastAlive!,
            timezones: user.timezone ? [user.timezone] : [],
            use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(user),
            viewRunnerLink: viewRunnerLink,
            isOwner: isOwner,
          });

        await UserNotificationSettingService.sendUserNotification({
          userId: user.id,
          projectId: projectId,
          eventType: eventType,
          emailEnvelope: content.emailEnvelope,
          smsMessage: content.smsMessage,
          callRequestMessage: content.callRequestMessage,
          pushNotificationMessage: content.pushNotificationMessage,
        });

        told++;
      } catch (error) {
        logger.error(
          `${RUNNER_LIVE_STATUS_JOB_NAME}: could not tell user ${user.id.toString()} that Runner ${runner.id!.toString()} ${data.change === RunnerConnectionChange.WentOffline ? "went offline" : "is back online"}: ${error}`,
          { projectId: projectId.toString() },
        );
      }
    }
  });

  return told;
}

// Every Runner a query finds, a page at a time.
async function forEachRunner(data: {
  query: Query<Runner>;
  select: Select<Runner>;
  deadline?: JobDeadline | undefined;
  onRunner: (runner: Runner) => Promise<void>;
}): Promise<void> {
  await forEachKeysetPage<Runner>({
    jobName: RUNNER_LIVE_STATUS_JOB_NAME,
    pageSize: RUNNER_LIVE_STATUS_PAGE_SIZE,
    deadline: data.deadline,
    readPage: (afterId: ObjectID | null): Promise<Array<Runner>> => {
      return RunnerService.findBy({
        query: {
          ...data.query,
          ...(afterId ? { _id: QueryHelper.greaterThan(afterId) } : {}),
        },
        select: data.select,
        sort: {
          _id: SortOrder.Ascending,
        },
        skip: 0,
        limit: RUNNER_LIVE_STATUS_PAGE_SIZE,
        props: {
          isRoot: true,
        },
      });
    },
    getId: (runner: Runner): ObjectID | null => {
      return runner.id;
    },
    onPage: async (runners: Array<Runner>): Promise<void> => {
      for (const runner of runners) {
        if (data.deadline?.hasPassed()) {
          return;
        }

        try {
          await data.onRunner(runner);
        } catch (error) {
          // One Runner that fails costs only itself: it is read again next minute.
          logger.error(
            `${RUNNER_LIVE_STATUS_JOB_NAME}: could not update Runner ${runner.id?.toString()}: ${error}`,
            runner.projectId ? { projectId: runner.projectId.toString() } : {},
          );
        }
      }
    },
  });
}

/*
 * Writes Disconnected on a Runner still marked Connected, only if it is
 * still what was read: a heartbeat that landed since keeps it Connected.
 */
async function markRunnerDisconnected(runner: Runner): Promise<boolean> {
  return await RunnerService.compareAndSetColumnsByIdWithoutHooks({
    id: runner.id!,
    data: {
      connectionStatus: RunnerConnectionStatus.Disconnected,
    },
    expectedData: {
      connectionStatus: RunnerConnectionStatus.Connected,
      lastAlive: runner.lastAlive!,
    },
    skipUpdateDateColumn: true,
  });
}

// Marks the Runner offline now, only if it still stands as it was read.
async function markRunnerOffline(data: {
  runner: Runner;
  now: Date;
}): Promise<boolean> {
  return await RunnerService.compareAndSetColumnsByIdWithoutHooks({
    id: data.runner.id!,
    data: {
      markedOfflineAt: data.now,
    },
    expectedData: {
      markedOfflineAt: (data.runner.markedOfflineAt || null) as unknown as Date,
      lastAlive: data.runner.lastAlive!,
    },
    skipUpdateDateColumn: true,
  });
}

// Takes the mark away: the Runner is back. Only if it is still the mark read.
async function clearRunnerOffline(runner: Runner): Promise<boolean> {
  return await RunnerService.compareAndSetColumnsByIdWithoutHooks({
    id: runner.id!,
    data: {
      markedOfflineAt: null as unknown as Date,
    },
    expectedData: {
      markedOfflineAt: runner.markedOfflineAt!,
    },
    skipUpdateDateColumn: true,
  });
}

/*
 * One run: every Runner aged out, then every Runner read by its episode.
 * Exported for tests, with the time a test gives in place of now.
 */
export async function updateRunnerLiveStatus(options?: {
  now?: Date | undefined;
  deadline?: JobDeadline | undefined;
}): Promise<RunnerLiveStatusRun> {
  const now: Date = options?.now || OneUptimeDate.getCurrentDate();
  const deadline: JobDeadline | undefined = options?.deadline;

  // Once each tick: it is what records that the ticks are running.
  const canMarkOffline: boolean =
    await downtimeGrace.canMarkProbesDisconnected();

  const run: RunnerLiveStatusRun = {
    canMarkOffline: canMarkOffline,
    isRunnerWorkOff: false,
    markedDisconnected: 0,
    wentOffline: 0,
    stillOffline: 0,
    backOnline: 0,
  };

  if (!canMarkOffline) {
    logger.debug(
      `${RUNNER_LIVE_STATUS_JOB_NAME} is in its grace after OneUptime's own downtime: no Runner is marked offline yet.`,
    );
  }

  // The alive window of the time OneUptime was receiving: with no gap, five minutes ago.
  const silentBefore: Date = await ReceivingCoverage.getSilenceCutoff({
    silenceInMinutes: RUNNER_ALIVE_WINDOW_IN_MINUTES,
    now: now,
  });

  if (canMarkOffline) {
    await forEachRunner({
      query: {
        connectionStatus: RunnerConnectionStatus.Connected,
        lastAlive: QueryHelper.lessThanEqualTo(silentBefore),
      },
      select: {
        _id: true,
        projectId: true,
        lastAlive: true,
      },
      deadline: deadline,
      onRunner: async (runner: Runner): Promise<void> => {
        if (
          runner.id &&
          runner.lastAlive &&
          (await markRunnerDisconnected(runner))
        ) {
          run.markedDisconnected++;
        }
      },
    });
  }

  if (await ServerProducts.getOffProductOfServerWorkTable("Runner")) {
    run.isRunnerWorkOff = true;
    return run;
  }

  const reads: RunReads = new RunReads();

  const onRunner: (runner: Runner) => Promise<void> = async (
    runner: Runner,
  ): Promise<void> => {
    if (!runner.id) {
      return;
    }

    const action: RunnerOfflineEpisodeAction | null =
      RunnerOfflineEpisodeUtil.decide(
        {
          isGlobalRunner: runner.isGlobalRunner,
          lastAlive: runner.lastAlive,
          markedOfflineAt: runner.markedOfflineAt,
        },
        {
          now: now,
          silentBefore: silentBefore,
          canMarkOffline: canMarkOffline,
        },
      );

    if (action === RunnerOfflineEpisodeAction.WentOffline) {
      if (await markRunnerOffline({ runner, now })) {
        run.wentOffline++;
        await tellRunnerOwners({
          runner: runner,
          change: RunnerConnectionChange.WentOffline,
          reads: reads,
        });
      }
    } else if (action === RunnerOfflineEpisodeAction.StillOffline) {
      if (await markRunnerOffline({ runner, now })) {
        run.stillOffline++;
      }
    } else if (action === RunnerOfflineEpisodeAction.BackOnline) {
      if (await clearRunnerOffline(runner)) {
        run.backOnline++;
        await tellRunnerOwners({
          runner: runner,
          change: RunnerConnectionChange.BackOnline,
          reads: reads,
        });
      }
    }
  };

  const lookbackStart: Date = RunnerOfflineEpisodeUtil.getLookbackStart(now);

  if (canMarkOffline) {
    // Global Runners silent and not marked yet: however long ago they went silent.
    await forEachRunner({
      query: {
        isGlobalRunner: true,
        markedOfflineAt: QueryHelper.isNull(),
        lastAlive: QueryHelper.lessThanEqualTo(silentBefore),
      },
      select: RUNNER_SELECT,
      deadline: deadline,
      onRunner: onRunner,
    });

    // Project Runners silent and not marked yet, that went silent within the lookback.
    await forEachRunner({
      query: {
        isGlobalRunner: false,
        markedOfflineAt: QueryHelper.isNull(),
        lastAlive: QueryHelper.inBetween(lookbackStart, silentBefore),
      },
      select: RUNNER_SELECT,
      deadline: deadline,
      onRunner: onRunner,
    });
  }

  /*
   * Runners marked offline that heartbeated within the lookback: back now,
   * or back for a while and silent again. One marked that has not
   * heartbeated since is left alone - it stays marked until it does.
   */
  await forEachRunner({
    query: {
      markedOfflineAt: QueryHelper.notNull(),
      lastAlive: QueryHelper.greaterThan(lookbackStart),
    },
    select: RUNNER_SELECT,
    deadline: deadline,
    onRunner: onRunner,
  });

  return run;
}

RunCron(
  RUNNER_LIVE_STATUS_JOB_NAME,
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    const run: RunnerLiveStatusRun = await updateRunnerLiveStatus({
      deadline,
    });

    if (
      run.markedDisconnected +
        run.wentOffline +
        run.stillOffline +
        run.backOnline >
      0
    ) {
      logger.debug(
        `${RUNNER_LIVE_STATUS_JOB_NAME}: ${run.markedDisconnected} marked Disconnected, ${run.wentOffline} went offline, ${run.stillOffline} still offline, ${run.backOnline} back online.`,
      );
    }
  },
);
