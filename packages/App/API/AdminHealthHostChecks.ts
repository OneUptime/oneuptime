import HostChecksStore from "Common/Server/Utils/InstanceHealth/HostChecksStore";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import HostChecksUtil, {
  HOST_CHECKS_EVERY_MINUTES,
  HostChecksReport,
  HostChecksSource,
} from "Common/Types/InstallationHealth/HostChecks";
import { JSONObject } from "Common/Types/JSON";

/*
 * THE SCHEDULED DOCTOR REPORTS WHAT THE HOST AND THE CLUSTER SEE (#12820).
 *
 *   POST /api/admin/health/host-checks  { everyMinutes, report }
 *                                        { stopped: true, tool }
 *
 * `npm run doctor -- --report` on the Docker Compose server, which npm
 * start schedules as DOCTOR_SCHEDULE says, and the Helm chart's doctor
 * CronJob, which runs diagnose.sh --scheduled, each post the report of their
 * run (Scripts/Install/DoctorReport.schema.json) and how often they run.
 * The server keeps the last report of each (HostChecksStore), with when it
 * came, and OneUptime Health lists what it found under "Seen from the host"
 * or "Seen from the cluster", and says when the reports stop. npm start
 * says { stopped: true, tool: "npm-run-doctor" } when DOCTOR_SCHEDULE is
 * turned off, so the host's reports are no longer awaited.
 *
 * The cluster key only, as /backup-run takes it: only the server's
 * operator holds it, so no session, project member or outsider can say what
 * the host or the cluster saw (the router hands the route
 * ClusterKeyAuthorization's check, which refuses a missing, wrong or
 * shipped key, and the key in a URL). Only the doctor's own findings to fix
 * or worth a look are kept, with their ids, words and fixes - never their
 * details, which hold log lines, nor where the doctor ran
 * (HostChecksUtil.readPost).
 *
 * An older server answers the newer doctor with a 404, which it says and
 * lets be.
 */

// What the route answers a doctor's body, or a BadDataException for a body that is neither.
export async function answerHostChecks(body: unknown): Promise<JSONObject> {
  const stopped: HostChecksSource | null = HostChecksUtil.readStopped(body);

  if (stopped) {
    return {
      source: stopped,
      forgotten: await HostChecksStore.forget(stopped),
    };
  }

  const report: HostChecksReport | null = HostChecksUtil.readPost(
    body,
    OneUptimeDate.getCurrentDate(),
  );

  if (!report) {
    throw new BadDataException(
      `Send the doctor's report as { everyMinutes, report }: report is what npm run doctor -- --json or diagnose.sh --json prints (schemaVersion 1), and everyMinutes how often it runs (${HOST_CHECKS_EVERY_MINUTES.join(", ")}), or null for a run by hand. Or say { stopped: true, tool } when its schedule was turned off.`,
    );
  }

  await HostChecksStore.record(report);

  return {
    received: true,
    source: report.source,
    receivedAt: report.receivedAt,
    findings: report.findings.length,
  };
}
