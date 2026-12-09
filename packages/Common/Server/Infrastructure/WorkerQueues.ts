import { QueueName } from "./Queue";
import Dictionary from "../../Types/Dictionary";
import {
  WorkerQueuesSetting,
  readCriticalWorkerQueues,
  readWorkerQueues,
} from "../../Types/Queue/WorkerQueues";

/*
 * THE QUEUES THIS PROCESS TAKES JOBS FROM (WORKER_QUEUES, #12914).
 *
 * What WORKER_QUEUES and APP_ROLE say (Types/Queue/WorkerQueues), read
 * once. QueueWorker builds a worker only for these queues, and RunCron
 * registers the schedules of these queues' jobs alone, so a process given
 * WORKER_QUEUES=-critical takes no job of the critical workers' queues, and
 * a critical worker none of the telemetry's.
 */
export default class WorkerQueues {
  private static setting: WorkerQueuesSetting | null = null;

  // Every queue there is, in QueueName's order.
  public static getAllQueues(): Array<QueueName> {
    return Object.values(QueueName);
  }

  public static read(
    env: Dictionary<string | undefined> = process.env,
  ): WorkerQueuesSetting {
    return readWorkerQueues({
      value: env["WORKER_QUEUES"],
      role: env["APP_ROLE"],
      allQueues: WorkerQueues.getAllQueues(),
    });
  }

  // This process's setting, read the first time it is asked for.
  public static get(): WorkerQueuesSetting {
    if (!WorkerQueues.setting) {
      WorkerQueues.setting = WorkerQueues.read();
    }

    return WorkerQueues.setting;
  }

  // The queues this process takes jobs from, when it runs queue workers.
  public static getQueues(): Array<QueueName> {
    return WorkerQueues.get().queues as Array<QueueName>;
  }

  /*
   * Whether this process takes the queue's jobs: every queue's, as before
   * WORKER_QUEUES, while it leaves none out.
   */
  public static isWorkedHere(queueName: QueueName): boolean {
    const setting: WorkerQueuesSetting = WorkerQueues.get();

    return setting.leftOut.length === 0 || setting.queues.includes(queueName);
  }

  /*
   * The critical queues this install leaves to critical workers, as this
   * process's settings tell (readCriticalWorkerQueues): OneUptime Health
   * names the critical workers' settings for them.
   */
  public static getCriticalWorkerQueues(
    env: Dictionary<string | undefined> = process.env,
  ): Array<string> {
    return readCriticalWorkerQueues({
      value: env["WORKER_QUEUES"],
      role: env["APP_ROLE"],
      allQueues: WorkerQueues.getAllQueues(),
    });
  }

  /*
   * What the process says of its queues as it starts: which it takes and
   * which it leaves to others, when the setting or its role leaves any
   * out; and the entries that name no queue. Null when it takes every
   * queue and the setting names nothing unknown: as before.
   */
  public static getStartupWords(
    setting: WorkerQueuesSetting = WorkerQueues.get(),
  ): { info: string | null; warning: string | null } {
    const info: string | null =
      setting.leftOut.length > 0
        ? setting.queues.length > 0
          ? `This process takes jobs from these queues alone: ${setting.queues.join(", ")}. It leaves ${setting.leftOut.join(", ")} to other processes (WORKER_QUEUES, APP_ROLE).`
          : `This process takes jobs from no queue: WORKER_QUEUES leaves out every one (${setting.leftOut.join(", ")}).`
        : null;

    const warning: string | null =
      setting.unknown.length > 0
        ? `WORKER_QUEUES names what is no queue: ${setting.unknown.join(", ")}. It is left out. Name queues as these: ${WorkerQueues.getAllQueues().join(", ")}, or "all", or "critical", each with a "-" before it to leave it out.`
        : null;

    return { info, warning };
  }

  // For tests: read the setting again the next time it is asked for.
  public static reset(): void {
    WorkerQueues.setting = null;
  }
}
