import RunCron from "../../Utils/Cron";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import SelfHeartbeat, {
  SELF_HEARTBEAT_TIMEOUT_MS,
} from "Common/Server/Utils/InstanceHealth/SelfHeartbeat";
import { EVERY_MINUTE } from "Common/Utils/CronTime";

/*
 * THE HEARTBEAT SOMEONE OUTSIDE ONEUPTIME WATCHES (#12784).
 *
 * Every minute, with SELF_HEARTBEAT_URL set, a POST to that URL while
 * PostgreSQL, ClickHouse and Valkey answer and a server takes the jobs of
 * paging, notifications and the scheduled jobs (SelfHeartbeat). On the
 * WorkerCritical queue, with on-call paging: when no server takes paging's
 * jobs, no heartbeat goes either. With the setting empty, nothing is called.
 */
export const SELF_HEARTBEAT_JOB_NAME: string = "SelfHeartbeat:Send";

RunCron(
  SELF_HEARTBEAT_JOB_NAME,
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
    queueName: QueueName.WorkerCritical,
    // The datastores' checks, then the call: never longer than a minute.
    timeoutInMS: SELF_HEARTBEAT_TIMEOUT_MS + 30 * 1000,
  },
  async () => {
    await SelfHeartbeat.send();
  },
);
