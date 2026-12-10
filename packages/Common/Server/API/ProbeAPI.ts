import MasterAdminAuthorization from "../Middleware/MasterAdminAuthorization";
import UserMiddleware, {
  RequestSession,
} from "../Middleware/UserAuthorization";
import ProbeService, {
  Service as ProbeServiceType,
} from "../Services/ProbeService";
import Query from "../Types/Database/Query";
import Select from "../Types/Database/Select";
import Sort from "../Types/Database/Sort";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BaseAPI from "./BaseAPI";
import MultiSearch from "../../Types/BaseDatabase/MultiSearch";
import {
  DEFAULT_LIMIT,
  LIMIT_PER_PROJECT,
} from "../../Types/Database/LimitMax";
import Dictionary from "../../Types/Dictionary";
import BadDataException from "../../Types/Exception/BadDataException";
import BadRequestException from "../../Types/Exception/BadRequestException";
import { JSONObject, JSONValue } from "../../Types/JSON";
import JSONFunctions from "../../Types/JSONFunctions";
import PositiveNumber from "../../Types/PositiveNumber";
import Probe from "../../Models/DatabaseModels/Probe";
import SnmpTrapReceiverUtil, {
  SnmpTrapReceiverReport,
} from "../../Types/Probe/SnmpTrapReceiver";
import ProbeWorkRefusalsUtil, {
  ProbeWorkRefusals,
  ProbeWorkStatus,
} from "../../Types/Probe/ProbeWorkRefusals";
import OneUptimeDate from "../../Types/Date";
import ProbeSchedulingFleetMetrics from "../Utils/Probe/ProbeSchedulingFleetMetrics";
import ProbeDevicePollCapacityReader from "../Utils/Probe/ProbeDevicePollCapacityReader";
import GlobalProbeMonitorMove from "../Utils/Probe/GlobalProbeMonitorMove";
import GlobalProbeMonitorMoveUtil, {
  GLOBAL_PROBE_MOVE_MONITORS_ROUTE,
  GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD,
  GlobalProbeMonitorMoveResult,
} from "../../Types/Probe/GlobalProbeMonitorMove";
import GlobalProbeAddToMonitors from "../Utils/Probe/GlobalProbeAddToMonitors";
import GlobalProbeAddToMonitorsUtil, {
  GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE,
  GlobalProbeAddToMonitorsPreview,
  GlobalProbeAddToMonitorsResult,
} from "../../Types/Probe/GlobalProbeAddToMonitors";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "../../Types/Probe/ProbeDevicePollCapacity";
import NetworkDevice from "../../Models/DatabaseModels/NetworkDevice";
import ObjectID from "../../Types/ObjectID";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CommonAPI from "./CommonAPI";
import ProbeReplicaDiagnosticsStore from "../Utils/Probe/ProbeReplicaDiagnosticsStore";
import ProbeAgreementStore from "../Utils/Probe/ProbeAgreementStore";
import { ProbeDisagreement } from "../../Types/Probe/ProbeDisagreement";
import { ProbeReplicaDiagnostics } from "../../Types/Probe/ProbeReplicaDiagnostics";
import ProbeSelfChecksUtil, {
  PROBE_SELF_CHECKS_ROUTE,
} from "../../Types/Probe/ProbeSelfChecks";
import ProbeKeyRefusals from "../Utils/Probe/ProbeKeyRefusals";
import ProbeKeyRefusalUtil, {
  PROBE_KEY_REFUSAL_ROUTE,
  ProbeKeyRefusal,
} from "../../Types/Probe/ProbeKeyRefusal";
import ProbeRecentProblemsStore from "../Utils/Probe/ProbeRecentProblemsStore";
import ProbeRecentProblemsUtil, {
  GLOBAL_PROBE_RECENT_PROBLEMS_ROUTE,
  PROBE_RECENT_PROBLEMS_ROUTE,
  ProbeRecentProblems,
} from "../../Types/Probe/ProbeRecentProblems";
import Permission from "../../Types/Permission";

// What a caller that asks for no fields in particular gets back.
const DEFAULT_GLOBAL_PROBE_SELECT: Select<Probe> = {
  name: true,
  description: true,
  lastAlive: true,
  iconFileId: true,
  connectionStatus: true,
  // The monitor create form pre-selects the auto-enabled probes.
  shouldAutoEnableProbeOnNewMonitors: true,
};

/*
 * Global probes are not project rows, so this endpoint has to read them as
 * root - which means none of the usual per-column permission checks run.
 * Every field a caller may select, filter or sort on is therefore listed
 * here, and nothing else is reachable: `key` in particular is a probe's
 * shared secret, and a root-privileged query on it would be an oracle for
 * reading it back one character at a time.
 */
const GLOBAL_PROBE_FIELDS: Array<string> = [
  ...Object.keys(DEFAULT_GLOBAL_PROBE_SELECT),
  "_id",
  /*
   * Readable, but not something a caller can steer: the query below pins it
   * to true whatever the caller sent.
   */
  "isGlobalProbe",
  /*
   * Whether the probe is behind, since when and by how much
   * (Types/Probe/ProbeBehind), for Settings > Probes to say so: times
   * OneUptime keeps, read as the probe's status is. Not in the default
   * select: the probe pickers need none of them.
   */
  "checksLateSince",
  "checksLastLateAt",
  "checksLastLateDueAt",
  "devicePollsLateSince",
  "devicePollsLastLateAt",
  "devicePollsLastLateDueAt",
];

/*
 * Fields a caller may read but never filter or sort on. A global probe's
 * SNMP trap receiver report says whether its receiver is on, its port and
 * its SNMPv3 engine ID, which a device sending it informs needs (#11173);
 * it is handed back as only that (SnmpTrapReceiverUtil.toSharedReport),
 * whatever the row holds, so no project reads another's refused traps.
 * reportedVersion is the release the probe last said it runs, which
 * monitor forms read to warn when a global probe is too old for a monitor
 * feature such as one-time codes or non-object request bodies (#13123);
 * kept select-only so it is never filtered or sorted on.
 */
const GLOBAL_PROBE_SELECT_ONLY_FIELDS: Array<string> = [
  "snmpTrapReceiver",
  "reportedVersion",
];

// Where a probe's page asks whether OneUptime hands the probes their work.
export const PROBE_WORK_STATUS_ROUTE: string = "/work-status";

/*
 * Where a probe's page asks, after the probe's id, what the probe needs to
 * keep up with its network devices.
 */
export const PROBE_DEVICE_POLL_CAPACITY_ROUTE: string = "/device-poll-capacity";

export default class ProbeAPI extends BaseAPI<Probe, ProbeServiceType> {
  public constructor() {
    super(Probe, ProbeService);

    /*
     * The shared global probes a monitor can run on, as the probe pickers
     * list them: read as OneUptime, the fields above only, for anyone signed
     * in. The probe table itself is read by a project's own members only.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/global-probes`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const body: JSONObject = (req.body as JSONObject) || {};

          const skip: PositiveNumber = new PositiveNumber(
            ProbeAPI.getPaginationValue(req, "skip", 0),
          );

          const limit: PositiveNumber = new PositiveNumber(
            ProbeAPI.getPaginationValue(req, "limit", DEFAULT_LIMIT),
          );

          if (limit.toNumber() > LIMIT_PER_PROJECT) {
            throw new BadRequestException(
              "Limit should be less than " + LIMIT_PER_PROJECT,
            );
          }

          if (skip.toNumber() < 0) {
            throw new BadRequestException(
              "Skip should be greater than or equal to 0",
            );
          }

          if (limit.toNumber() <= 0) {
            throw new BadRequestException("Limit should be greater than 0");
          }

          const query: Query<Probe> = {
            ...ProbeAPI.getQuery(body["query"] as JSONObject),
            /*
             * Last, so a caller cannot widen the read past the global probes
             * by sending isGlobalProbe themselves.
             */
            isGlobalProbe: true,
          };

          const select: Select<Probe> = ProbeAPI.getSelect(
            body["select"] as JSONObject,
          );

          const sort: Sort<Probe> = ProbeAPI.getSort(
            body["sort"] as JSONObject,
          );

          const probes: Array<Probe> = (
            await ProbeService.findBy({
              query,
              select,
              sort,
              props: {
                isRoot: true,
              },
              skip,
              limit,
            })
          ).map((probe: Probe): Probe => {
            return ProbeAPI.withSharedSnmpTrapReceiver(probe);
          });

          const count: PositiveNumber = await ProbeService.countBy({
            query,
            props: {
              isRoot: true,
            },
          });

          return Response.sendEntityArrayResponse(
            req,
            res,
            probes,
            count,
            Probe,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Whether OneUptime hands the probes their work (#11322), for a behind
     * probe's page to say what is wrong: OneUptime not handing it its work,
     * or the probe not keeping up. On 27 November 2026 every App replica
     * answered every probe's request for work busy for twelve hours, and
     * every probe's page told its owner to update the probe or raise
     * PROBE_MONITORING_WORKERS. Read from the view every replica writes to
     * Valkey (ProbeSchedulingFleetMetrics.readWorkRefusals), for anyone
     * signed in: since when, never which replica, nor any count - a fact
     * about OneUptime, as a status page's would be.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}${PROBE_WORK_STATUS_ROUTE}`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const refusals: ProbeWorkRefusals | null =
            await ProbeSchedulingFleetMetrics.readWorkRefusals();
          const status: ProbeWorkStatus = ProbeWorkRefusalsUtil.getWorkStatus(
            refusals,
            OneUptimeDate.getCurrentDate(),
          );

          return Response.sendJsonObjectResponse(req, res, {
            isKnown: status.isKnown,
            refusedSince: status.refusedSince,
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * What a probe behind on its network devices needs to keep up (#11880):
     * how many devices it polls a minute, how many polls they ask for, and
     * what to set PROBE_NETWORK_DEVICE_POLL_CONCURRENCY to on how many
     * copies (ProbeDevicePollCapacityReader). For the members of the
     * probe's own project who can read its probe and its devices; the probe
     * is read as they would read it, so a global probe - no project's row -
     * is not answered for. Unknown when there is nothing to say.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id${PROBE_DEVICE_POLL_CAPACITY_ROUTE}`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanReadTable({
            modelType: Probe,
            props,
            errorMessage:
              "What a probe needs to keep up takes a role that can read probes.",
          });

          CommonAPI.assertCanReadTable({
            modelType: NetworkDevice,
            props,
            errorMessage:
              "What a probe needs to keep up takes a role that can read network devices.",
          });

          const idParam: string = String(req.params["id"] || "").trim();

          if (!ObjectID.isValidUUID(idParam)) {
            throw new BadDataException("Probe ID is not valid.");
          }

          const probeId: ObjectID = new ObjectID(idParam);

          const probe: Probe | null = await ProbeService.findOneById({
            id: probeId,
            select: {
              projectId: true,
              connectionStatus: true,
              devicePollsLateSince: true,
              devicePollsLastLateAt: true,
              devicePollsLastLateDueAt: true,
            },
            props,
          });

          CommonAPI.assertResourceBelongsToProject({
            resourceProjectId: probe?.projectId,
            projectId,
          });

          const capacity: ProbeDevicePollCapacity | null =
            await ProbeDevicePollCapacityReader.read({
              probeId,
              probe: probe as Probe,
              now: OneUptimeDate.getCurrentDate(),
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            ProbeDevicePollCapacityUtil.toJSON(
              capacity || UNKNOWN_DEVICE_POLL_CAPACITY,
            ),
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * What a custom probe's own self-checks found (#12955,
     * Types/Probe/ProbeSelfChecks): whether each of its replicas can send
     * ICMP pings - or checks ping monitors over TCP port 80, and why - and
     * run the synthetic browser, with /dev/shm's free space, and how far
     * its clock was off OneUptime's when it checked in (#12967). For the
     * members of the probe's own project who can read its probes; the
     * probe is read as they would read it, so another project's probe, or
     * a global probe - no project's row - is not answered for, and its
     * diagnostics are never read for them. No replica when none reported
     * in the last five minutes, or Valkey could not be read.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id${PROBE_SELF_CHECKS_ROUTE}`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanReadTable({
            modelType: Probe,
            props,
            errorMessage:
              "A probe's self-checks take a role that can read probes.",
          });

          const idParam: string = String(req.params["id"] || "").trim();

          if (!ObjectID.isValidUUID(idParam)) {
            throw new BadDataException("Probe ID is not valid.");
          }

          const probeId: ObjectID = new ObjectID(idParam);

          const probe: Probe | null = await ProbeService.findOneById({
            id: probeId,
            select: {
              projectId: true,
            },
            props,
          });

          CommonAPI.assertResourceBelongsToProject({
            resourceProjectId: probe?.projectId,
            projectId,
          });

          const replicas: Array<ProbeReplicaDiagnostics> =
            await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(
              probeId,
            );
          // Whether it fails what the other probes pass (#12957).
          const disagreement: ProbeDisagreement | null =
            await ProbeAgreementStore.getDisagreement(probeId.toString());

          return Response.sendJsonObjectResponse(
            req,
            res,
            ProbeSelfChecksUtil.toJSON(
              ProbeSelfChecksUtil.fromReplicaDiagnostics(
                replicas,
                disagreement,
              ),
            ),
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * The last time a custom probe was refused for a wrong key (#12958,
     * Types/Probe/ProbeKeyRefusal): when, from which address, the release
     * it said it runs, and whether it sent the key from before its key was
     * reset - kept for 24 hours (ProbeKeyRefusals). For the members of the
     * probe's own project who can read its probes; the probe is read as
     * they would read it, so another project's probe, or a global probe, is
     * not answered for. { refusal: null } when it was not refused, or
     * Valkey could not be read.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id${PROBE_KEY_REFUSAL_ROUTE}`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanReadTable({
            modelType: Probe,
            props,
            errorMessage:
              "Why a probe was refused takes a role that can read probes.",
          });

          const idParam: string = String(req.params["id"] || "").trim();

          if (!ObjectID.isValidUUID(idParam)) {
            throw new BadDataException("Probe ID is not valid.");
          }

          const probeId: ObjectID = new ObjectID(idParam);

          const probe: Probe | null = await ProbeService.findOneById({
            id: probeId,
            select: {
              projectId: true,
            },
            props,
          });

          CommonAPI.assertResourceBelongsToProject({
            resourceProjectId: probe?.projectId,
            projectId,
          });

          const refusal: ProbeKeyRefusal | null =
            await ProbeKeyRefusals.readRefusal(probeId);

          return Response.sendJsonObjectResponse(
            req,
            res,
            ProbeKeyRefusalUtil.toAnswer(refusal),
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * What went wrong on a custom probe in the last 24 hours, as its
     * replicas sent it with their check-ins (#12964, Types/Probe/
     * ProbeRecentProblems): its warnings and errors, the times it could not
     * reach OneUptime and where its requests stalled, and the settings it
     * started with. Its log lines can name what its monitors check, so only
     * the project's owners and admins read them; the probe is read as they
     * would read it, so another project's probe, or a global probe, is not
     * answered for. No replica when none sent anything, or Valkey could not
     * be read.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id${PROBE_RECENT_PROBLEMS_ROUTE}`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertPermittedInProject({
            databaseProps: props,
            allowedPermissions: [
              Permission.ProjectOwner,
              Permission.ProjectAdmin,
            ],
            errorMessage:
              "A probe's recent problems and startup settings take a Project Owner or Project Admin.",
          });

          const idParam: string = String(req.params["id"] || "").trim();

          if (!ObjectID.isValidUUID(idParam)) {
            throw new BadDataException("Probe ID is not valid.");
          }

          const probeId: ObjectID = new ObjectID(idParam);

          const probe: Probe | null = await ProbeService.findOneById({
            id: probeId,
            select: {
              projectId: true,
            },
            props,
          });

          CommonAPI.assertResourceBelongsToProject({
            resourceProjectId: probe?.projectId,
            projectId,
          });

          const problems: ProbeRecentProblems =
            await ProbeRecentProblemsStore.read(probeId);

          return Response.sendJsonObjectResponse(
            req,
            res,
            ProbeRecentProblemsUtil.toAnswer(problems),
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * The same of a global probe, for a master admin on Health > Global
     * Probes (#12964): its log lines can name the monitors of every
     * project. A master admin's session only, never the master API key.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id${GLOBAL_PROBE_RECENT_PROBLEMS_ROUTE}`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const idParam: string = String(req.params["id"] || "").trim();

          if (!ObjectID.isValidUUID(idParam)) {
            throw new BadDataException("Probe ID is not valid.");
          }

          const probeId: ObjectID = new ObjectID(idParam);

          const probe: Probe | null = await ProbeService.findOneById({
            id: probeId,
            select: {
              isGlobalProbe: true,
              projectId: true,
            },
            props: {
              isRoot: true,
            },
          });

          if (!probe || !probe.isGlobalProbe || probe.projectId) {
            throw new BadDataException("This is not a global probe.");
          }

          const problems: ProbeRecentProblems =
            await ProbeRecentProblemsStore.read(probeId);

          return Response.sendJsonObjectResponse(
            req,
            res,
            ProbeRecentProblemsUtil.toAnswer(problems),
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Move Monitors (#12952, Types/Probe/GlobalProbeMonitorMove): every
     * monitor of one global probe moved to another global probe, for a
     * master admin on Settings > Global Probes - a probe that came back
     * under a new key left its monitors on its old row. A master admin's
     * session only, never the master API key: it changes the monitors of
     * every project.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id${GLOBAL_PROBE_MOVE_MONITORS_ROUTE}`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const fromProbeId: string = String(req.params["id"] || "").trim();
          const toProbeId: string = String(
            ((req.body as JSONObject) || {})[
              GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD
            ] || "",
          ).trim();

          if (!ObjectID.isValidUUID(fromProbeId)) {
            throw new BadDataException("Probe ID is not valid.");
          }

          if (!ObjectID.isValidUUID(toProbeId)) {
            throw new BadDataException(
              "Pick the global probe to move the monitors to.",
            );
          }

          const session: RequestSession =
            await UserMiddleware.readRequestSession(req);

          const result: GlobalProbeMonitorMoveResult =
            await GlobalProbeMonitorMove.move({
              fromProbeId: new ObjectID(fromProbeId),
              toProbeId: new ObjectID(toProbeId),
              movedByUserId:
                session.kind === "user" && session.session.userId
                  ? new ObjectID(session.session.userId.toString())
                  : undefined,
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            GlobalProbeMonitorMoveUtil.toJSON(result),
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Add to Existing Monitors (#12954, Types/Probe/GlobalProbeAddToMonitors):
     * how many monitors a global probe would be added to, for the question
     * the dialog on Settings > Global Probes asks first, then the adding.
     * A master admin's session only, as Move Monitors: it changes the
     * monitors of every project.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id${GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE}`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const probeId: string = String(req.params["id"] || "").trim();

          if (!ObjectID.isValidUUID(probeId)) {
            throw new BadDataException("Probe ID is not valid.");
          }

          const preview: GlobalProbeAddToMonitorsPreview =
            await GlobalProbeAddToMonitors.count({
              probeId: new ObjectID(probeId),
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            GlobalProbeAddToMonitorsUtil.previewToJSON(preview),
          );
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id${GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE}`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const probeId: string = String(req.params["id"] || "").trim();

          if (!ObjectID.isValidUUID(probeId)) {
            throw new BadDataException("Probe ID is not valid.");
          }

          const session: RequestSession =
            await UserMiddleware.readRequestSession(req);

          const result: GlobalProbeAddToMonitorsResult =
            await GlobalProbeAddToMonitors.add({
              probeId: new ObjectID(probeId),
              addedByUserId:
                session.kind === "user" && session.session.userId
                  ? new ObjectID(session.session.userId.toString())
                  : undefined,
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            GlobalProbeAddToMonitorsUtil.resultToJSON(result),
          );
        } catch (err) {
          next(err);
        }
      },
    );
  }

  /*
   * skip/limit arrive as query params from ModelAPI.getList and in the body
   * from anything hand-rolled, so both are read - same precedence as
   * BaseAPI.getList.
   */
  private static getPaginationValue(
    req: ExpressRequest,
    key: "skip" | "limit",
    defaultValue: number,
  ): number {
    if (req.query && req.query[key]) {
      return parseInt(req.query[key] as string, 10) || defaultValue;
    }

    if (req.body && (req.body as JSONObject)[key] !== undefined) {
      return (
        parseInt((req.body as JSONObject)[key] as string, 10) || defaultValue
      );
    }

    return defaultValue;
  }

  private static getQuery(query: JSONObject | undefined): Query<Probe> {
    const deserialized: JSONObject = JSONFunctions.deserialize(
      query as JSONObject,
    );

    for (const key in deserialized) {
      const value: JSONValue = deserialized[key] as JSONValue;

      /*
       * MultiSearch is the free-text search operator. Its key is synthetic -
       * the columns it reads are the ones it carries - so those are what get
       * checked against the allow-list.
       */
      if (value instanceof MultiSearch) {
        for (const field of value.fields) {
          if (!GLOBAL_PROBE_FIELDS.includes(field)) {
            throw new BadDataException(
              `Global probes cannot be searched on ${field}.`,
            );
          }
        }

        continue;
      }

      if (!GLOBAL_PROBE_FIELDS.includes(key)) {
        throw new BadDataException(
          `Global probes cannot be filtered on ${key}.`,
        );
      }
    }

    return deserialized as Query<Probe>;
  }

  private static getSelect(select: JSONObject | undefined): Select<Probe> {
    const requested: Dictionary<boolean> = {};

    for (const key in select) {
      if (
        (!GLOBAL_PROBE_FIELDS.includes(key) &&
          !GLOBAL_PROBE_SELECT_ONLY_FIELDS.includes(key)) ||
        !select[key]
      ) {
        continue;
      }

      /*
       * Coerced rather than copied: every selectable field here is a scalar,
       * so a nested (relation) select on one of them is not something the
       * caller gets to ask for.
       */
      requested[key] = true;
    }

    /*
     * A caller that asks for nothing gets what this endpoint returned before
     * it honoured select at all.
     */
    if (Object.keys(requested).length === 0) {
      return { ...DEFAULT_GLOBAL_PROBE_SELECT };
    }

    return requested as Select<Probe>;
  }

  /*
   * A global probe's SNMP trap receiver report as any project may read it:
   * what belongs to no project, and nothing else.
   */
  private static withSharedSnmpTrapReceiver(probe: Probe): Probe {
    if (probe.snmpTrapReceiver === undefined) {
      return probe;
    }

    const report: SnmpTrapReceiverReport | null =
      SnmpTrapReceiverUtil.parseReport(probe.snmpTrapReceiver);

    if (report) {
      probe.snmpTrapReceiver = SnmpTrapReceiverUtil.toSharedReport(report);
    } else {
      delete probe.snmpTrapReceiver;
    }

    return probe;
  }

  private static getSort(sort: JSONObject | undefined): Sort<Probe> {
    const deserialized: JSONObject = JSONFunctions.deserialize(
      sort as JSONObject,
    );

    for (const key in deserialized) {
      if (!GLOBAL_PROBE_FIELDS.includes(key)) {
        throw new BadDataException(`Global probes cannot be sorted on ${key}.`);
      }
    }

    return deserialized as Sort<Probe>;
  }
}
