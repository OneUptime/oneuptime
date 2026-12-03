import ProbeAuthorization from "../../Middleware/ProbeAuthorization";
import { ProbeExpressRequest } from "../../Types/Request";
import Express, {
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import SnmpTrapReceiverReplicaReports from "Common/Server/Utils/Monitor/SnmpTrapReceiverReplicaReports";
import SnmpTrapReceiverReports from "Common/Server/Utils/Monitor/SnmpTrapReceiverReports";
import SnmpTrapReceiverUsers from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsers";
import SnmpTrapReceiverUsersGeneration from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import Response from "Common/Server/Utils/Response";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SnmpTrapReceiverUtil, {
  SnmpTrapReceiverReport,
  SnmpTrapReceiverUser,
} from "Common/Types/Probe/SnmpTrapReceiver";
import ProbeConnectionRefusals from "Common/Types/Probe/ProbeConnectionRefusals";

/*
 * A probe's SNMP trap receiver, every thirty seconds (OneUptime issue
 * #11005; Types/Probe/SnmpTrapReceiver):
 *
 *   POST /probe/snmp-trap/receiver
 *     { snmpTrapReceiver: SnmpTrapReceiverReport, probeInstanceId?: string }
 *   -> { users: Array<SnmpTrapReceiverUser>, isReportKept: boolean }
 *
 * The probe says how its receiver is - its engine ID, how many SNMPv3 users
 * it has, the SNMPv3 traps it refused - and is handed back the SNMPv3 users
 * it may take traps from, which replace the ones it had: those of the
 * devices assigned to it, and the default credential profiles of the sites
 * whose Default Probe it is (SnmpTrapReceiverUsers). The probe is the
 * AUTHENTICATED one, never one named in the body: a probe only ever hears
 * its own devices' and sites' users, and only ever writes its own report.
 *
 * A probe is handed the same users until one of the records they are read
 * from changes, so they are read once for every request for that probe in
 * this process until a write starts a new generation of them
 * (SnmpTrapReceiverUsersGeneration) or the read's time runs out, keyed by
 * the authenticated probe (getSharedUsersForProbe,
 * SnmpTrapReceiverUsersCache, #12308); with no generation to trust, for
 * twenty seconds, which all of a probe's replicas asking at once share. A
 * read that fails fails the requests waiting for it, and the next request
 * reads again. And a report that says what the probe's last one did, read
 * against the same users, writes nothing (recordUnlessUnchanged): a probe
 * whose receiver and users did not change costs no statement.
 *
 * Each replica sees only the traps that reach it, and says which replica it
 * is (probeInstanceId): what is kept for the probe is its replicas' latest
 * reports together (SnmpTrapReceiverReplicaReports), not whichever replica
 * reported last.
 *
 * A receiver that is off is handed no users. A project's own probe keeps
 * its report whole; a global probe keeps on itself only what belongs to no
 * project, and each project's refused traps are kept for that project alone
 * (SnmpTrapReceiverReports, #11173).
 */

const router: ExpressRouter = Express.getRouter();

export const INVALID_REPORT_MESSAGE: string =
  "snmpTrapReceiver must be an object with isEnabled true or false";

function readBody(req: ProbeExpressRequest): JSONObject {
  return req.body && typeof req.body === "object" && !Array.isArray(req.body)
    ? (req.body as JSONObject)
    : {};
}

router.post(
  "/probe/snmp-trap/receiver",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const probeId: ObjectID | null = req.probe?.id || null;

      if (!probeId) {
        // What every probe route says when its key check named no probe.
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const body: JSONObject = readBody(req);
      const report: SnmpTrapReceiverReport | null =
        SnmpTrapReceiverUtil.sanitizeReport(body["snmpTrapReceiver"]);

      if (!report) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(INVALID_REPORT_MESSAGE),
        );
      }

      // This replica's report, with the probe's other replicas' latest.
      const probeReport: SnmpTrapReceiverReport =
        await SnmpTrapReceiverReplicaReports.combine({
          probeId: probeId,
          instanceId: SnmpTrapReceiverUtil.sanitizeInstanceId(
            body["probeInstanceId"],
          ),
          report: report,
        });

      /*
       * Which generation of the probe's users the report is read against,
       * before the users themselves: a change made meanwhile writes the
       * report again at the next ask.
       */
      const usersGeneration: string | null =
        await SnmpTrapReceiverUsersGeneration.get(probeId);

      /*
       * The users first: a global probe's refusals are split by project
       * against the user names each project handed it (#11173). Shared
       * with the probe's other replicas and asks, and frozen. Read while
       * any of the probe's receivers is on, and handed only to a replica
       * whose own is.
       */
      const users: ReadonlyArray<SnmpTrapReceiverUser> = probeReport.isEnabled
        ? await SnmpTrapReceiverUsers.getSharedUsersForProbe(probeId)
        : [];

      const isReportKept: boolean =
        await SnmpTrapReceiverReports.recordUnlessUnchanged({
          probeId: probeId,
          report: probeReport,
          users: users,
          usersGeneration: usersGeneration,
        });

      return Response.sendJsonObjectResponse(req, res, {
        users: (report.isEnabled ? users : []) as unknown as JSONArray,
        isReportKept: isReportKept,
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
