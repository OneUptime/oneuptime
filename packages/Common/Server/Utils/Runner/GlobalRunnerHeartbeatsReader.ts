import RunnerService from "../../Services/RunnerService";
import ServerProducts from "../ServerProducts/ServerProducts";
import ReceivingCoverage from "../Telemetry/ReceivingCoverage";
import Runner from "../../../Models/DatabaseModels/Runner";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import {
  GlobalRunnerHeartbeat,
  GlobalRunnerHeartbeats,
} from "../../../Types/Runner/GlobalRunnerHeartbeats";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "../../../Types/Runner/RunnerLiveStatus";

// A time as ISO; null when there is none, or it does not read.
const toTime: (value: Date | undefined) => string | null = (
  value: Date | undefined,
): string | null => {
  if (!value) {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? null : date.toISOString();
};

/*
 * The global Runners as they stand, for the master admins (#12963,
 * Types/Runner/GlobalRunnerHeartbeats): each one's last heartbeat and the
 * mark Workers Runner:UpdateLiveStatus keeps on it, and when silence starts
 * - the alive window, in the time OneUptime was receiving, so a Runner is
 * not held silent for the minutes OneUptime itself was down.
 *
 * While Runbooks and Code are both switched off on the server, no work runs
 * on a Runner: none is listed, so none is said to be missed. Throws when
 * PostgreSQL cannot be read; each caller then says nothing of them.
 */
export default class GlobalRunnerHeartbeatsReader {
  public static async read(): Promise<GlobalRunnerHeartbeats> {
    const silentBefore: Date = await ReceivingCoverage.getSilenceCutoff({
      silenceInMinutes: RUNNER_ALIVE_WINDOW_IN_MINUTES,
    });

    if (await ServerProducts.getOffProductOfServerWorkTable("Runner")) {
      return { runners: [], silentBefore: silentBefore.toISOString() };
    }

    const runners: Array<Runner> = await RunnerService.findBy({
      query: {
        isGlobalRunner: true,
      },
      select: {
        _id: true,
        name: true,
        lastAlive: true,
        markedOfflineAt: true,
      },
      sort: {
        name: SortOrder.Ascending,
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    return {
      runners: runners.map((runner: Runner): GlobalRunnerHeartbeat => {
        return {
          id: runner.id?.toString() || "",
          name: runner.name?.toString() || "",
          lastAlive: toTime(runner.lastAlive),
          markedOfflineAt: toTime(runner.markedOfflineAt),
        };
      }),
      silentBefore: silentBefore.toISOString(),
    };
  }
}
