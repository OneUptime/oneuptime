import ProjectReferencesService from "./ProjectReferencesService";
import HostService from "./HostService";
import Model from "../../Models/DatabaseModels/HostLogSession";
import Host from "../../Models/DatabaseModels/Host";
import CreateBy from "../Types/Database/CreateBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import BadDataException from "../../Types/Exception/BadDataException";
import HostLogSessionUtil, {
  HOST_LOG_SESSION_ACTIVE_STATUSES,
  HOST_LOG_SESSION_CANCEL_NOTICE_MINUTES,
  HOST_LOG_SESSION_DEFAULT_DURATION_MINUTES,
  HOST_LOG_SESSION_DURATIONS,
  HOST_LOG_SESSION_REQUEST_VALID_MINUTES,
  HostLogSessionLevel,
  HostLogSessionStatus,
} from "../../Types/Host/HostLogSession";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../Types/JSON";
import QueryDeepPartialEntity from "../../Types/Database/PartialEntity";
import HostOperatingSystem from "../../Utils/Host/HostOperatingSystem";
import AndroidAgentLogSessions, {
  CANCELLED_MESSAGE,
  DeviceLogSession,
  DeviceLogSessionChange,
  DeviceLogSessionReport,
  DeviceLogSessionRequest,
} from "../../Utils/Host/AndroidAgentLogSessions";
import { canonicalizeEntityValue } from "../../Utils/Telemetry/EntityKey";
import logger from "../Utils/Logger";
import InProcessMemo from "../Utils/InProcessMemo";
import SingleFlight from "../Utils/SingleFlight";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import HostLogSessionNote, {
  HostLogSessionNoteResult,
} from "../../Utils/Host/HostLogSessionNote";

export const NOT_AN_ANDROID_DEVICE_MESSAGE: string =
  "Log sessions are for Android devices that run the OneUptime Android agent. This host is not one.";

export const SESSION_ALREADY_OPEN_MESSAGE: string =
  "This device already has a log session waiting or running. Cancel it, or wait for it to end, before you ask for another.";

export const ONLY_CANCEL_MESSAGE: string =
  "A log session can only be cancelled. The device moves it on by itself.";

export const SESSION_OVER_MESSAGE: string =
  "This log session is already over, so there is nothing to cancel.";

export const DURATION_NOT_OFFERED_MESSAGE: string = `A log session runs for ${HOST_LOG_SESSION_DURATIONS.join(", ")} minutes. Pick one of those.`;

export const LEVEL_NOT_OFFERED_MESSAGE: string =
  "A log session sends info, debug or verbose lines and above. Pick one of those.";

// The most sessions a device is told about at once.
const MAX_SESSIONS_FOR_DEVICE: number = 10;

/*
 * THE DEVICES THAT HAVE A SESSION TO BE TOLD OF (#12292).
 *
 * Every device the Android agent runs on asks every minute
 * (exchangeWithDevice), and there is almost never anything for it: a
 * person asks for a log session, for one device, now and then. Each ask
 * was three Postgres queries all the same - the host by its name, its
 * sessions the clock may have ended, the sessions it is told - so a fleet
 * of 50,000 devices was about 2,500 queries a second that found nothing.
 *
 * So each process keeps, for each project that has devices asking, the
 * devices with a session to be told of: one waiting or running (one the
 * clock has ended too, which the device's exchange ends in its row), or
 * one cancelled within the hour a cancel is told
 * (HOST_LOG_SESSION_CANCEL_NOTICE_MINUTES). They are kept by host
 * identifier, folded as the exchange's host lookup folds the name a device
 * sends (QueryHelper.findWithSameText). A device that is not one of them,
 * and reports nothing, is answered with no sessions without a query: what
 * the three queries would have answered it.
 *
 * A device that reports a session is exchanged as it always was. So is
 * every device of a project whose devices cannot be known exactly: a host
 * identifier that is not ASCII (Postgres' LOWER and JavaScript's may fold
 * it differently), a session whose host was not read, more sessions than
 * are read at once, or a read that failed.
 *
 * Kept for HOSTS_WITH_SESSIONS_TTL_IN_MS. A session asked for in this
 * process forgets its project's devices at once (onCreateSuccess), and the
 * device is told at its next exchange, as before. One asked for in another
 * process is told once this one reads them again: at most half a minute
 * later.
 */
export const HOSTS_WITH_SESSIONS_TTL_IN_MS: number = 30 * 1000;

const HOSTS_WITH_SESSIONS_MAX_PROJECTS: number = 10_000;

// The most sessions of each kind read at once for a project's devices.
export const HOSTS_WITH_SESSIONS_MAX_SESSIONS: number = 5000;

const ASCII_ONLY: RegExp = /^[\x20-\x7e]*$/;

/*
 * A project's devices with a session to be told of, by folded host
 * identifier, or null when they cannot be known exactly.
 */
type HostsWithSessions = ReadonlySet<string> | null;

const hostsWithSessionsMemo: InProcessMemo<HostsWithSessions> =
  new InProcessMemo<HostsWithSessions>({
    ttlInMs: HOSTS_WITH_SESSIONS_TTL_IN_MS,
    maxEntries: HOSTS_WITH_SESSIONS_MAX_PROJECTS,
  });

/*
 * Moved on each time a session is asked for in this process: a read of a
 * project's devices begun before it is not kept, so it cannot hide the new
 * session for the time it would be kept.
 */
let hostsWithSessionsGeneration: number = 0;

/*
 * Log sessions (#9806, Types/Host/HostLogSession): asked for on an Android
 * device's host in OneUptime, moved on by the device through the Android
 * agent's route (exchangeWithDevice), and cancelled in OneUptime.
 */
export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * A person asks: on an Android device, for a duration and a level
   * OneUptime offers, while no other session of the device is waiting or
   * running. OneUptime sets everything else - Requested, and how long the
   * person at the device has to allow it - once they may ask
   * (onCreatePermitted).
   */
  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    const data: Model = createBy.data;
    const projectId: ObjectID | undefined =
      data.projectId || createBy.props.tenantId;

    /*
     * The device, by either name a write can give it - the Dashboard sends
     * hostId, an API caller may send the host - and refused when the two
     * disagree (ReferenceNamesReadTogether). It is left in hostId, so the
     * session is saved for the device checked here, and the hooks after
     * this one read it there.
     */
    const hostId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      data as unknown as Record<string, unknown>,
      ["hostId", "host"],
      "Host",
    );

    if (!projectId || !hostId) {
      throw new BadDataException(
        "Choose the Android device whose logs the session reads.",
      );
    }

    const host: Host | null = await HostService.findOneBy({
      query: { _id: hostId, projectId: projectId },
      select: { _id: true, osType: true },
      props: { isRoot: true },
    });

    if (!host) {
      throw new BadDataException(
        "The device this log session is for was not found in this project.",
      );
    }

    if (!HostOperatingSystem.isAndroid(host.osType)) {
      throw new BadDataException(NOT_AN_ANDROID_DEVICE_MESSAGE);
    }

    const durationMinutes: number =
      data.durationMinutes ?? HOST_LOG_SESSION_DEFAULT_DURATION_MINUTES;

    if (!HOST_LOG_SESSION_DURATIONS.includes(durationMinutes)) {
      throw new BadDataException(DURATION_NOT_OFFERED_MESSAGE);
    }

    const minimumLevel: HostLogSessionLevel =
      data.minimumLevel || HostLogSessionLevel.Info;

    if (!HostLogSessionUtil.isLevel(minimumLevel)) {
      throw new BadDataException(LEVEL_NOT_OFFERED_MESSAGE);
    }

    // Why the requester asks, as the device will show it (#9966).
    const note: HostLogSessionNoteResult = HostLogSessionNote.prepare(
      data.note,
    );

    if (note.error) {
      throw new BadDataException(note.error);
    }

    const now: Date = OneUptimeDate.getCurrentDate();

    /*
     * A session the device stopped telling OneUptime about does not hold the
     * device: one the clock has ended (AndroidAgentLogSessions.staleChange)
     * is not open. It is only read here - a hook before the create's
     * permission checks writes nothing a refused create would leave behind
     * (HookWritesAfterPermissionGuard) - and ended once the new session is
     * saved (onCreateSuccess).
     */
    const open: Array<Model> = await this.findOpenSessions({
      hostId: hostId,
      now: now,
    });

    if (open.length > 0) {
      throw new BadDataException(SESSION_ALREADY_OPEN_MESSAGE);
    }

    data.projectId = projectId;
    data.durationMinutes = durationMinutes;
    data.minimumLevel = minimumLevel;
    if (note.note) {
      data.note = note.note;
    } else {
      delete data.note;
    }

    return { createBy, carryForward: null };
  }

  /*
   * What OneUptime sets on a new session - Requested, and how long the
   * person at the device has to allow it - written once the request has
   * passed its permission checks: nobody may write either column, so
   * written before them it was held against the person and refused every
   * request (HookWritesCallersMayMake).
   */
  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    await super.onCreatePermitted(onCreate);

    const data: Model = onCreate.createBy.data;

    data.status = HostLogSessionStatus.Requested;
    data.expiresAt = OneUptimeDate.addRemoveMinutes(
      OneUptimeDate.getCurrentDate(),
      HOST_LOG_SESSION_REQUEST_VALID_MINUTES,
    );
  }

  /*
   * The new session is saved: the device's sessions the clock has ended,
   * which did not hold it up (onBeforeCreate), are ended in their rows too,
   * so its list reads Expired or Ended rather than still waiting. The
   * device's next exchange ends them as well (exchangeWithDevice), so a
   * failure here is logged and the request stands.
   */
  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    const created: Model = await super.onCreateSuccess(onCreate, createdItem);

    // Told at the device's next exchange (HOSTS_WITH_SESSIONS_TTL_IN_MS).
    this.forgetHostsWithSessions(
      createdItem.projectId || onCreate.createBy.data.projectId,
    );

    // The saved row's device: onBeforeCreate left it in hostId, under either name it came.
    const hostId: ObjectID | undefined = createdItem.hostId;

    if (hostId) {
      try {
        await this.settleStaleSessions({
          hostId: new ObjectID(hostId.toString()),
          now: OneUptimeDate.getCurrentDate(),
        });
      } catch (err) {
        logger.error(err);
      }
    }

    return created;
  }

  /*
   * A person's only change is to cancel a session that is waiting or
   * running; the device stops at its next exchange. OneUptime's own writes
   * (the device's reports, isRoot) go through as they are.
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    if (updateBy.props.isRoot) {
      return { updateBy, carryForward: null };
    }

    const data: Model = updateBy.data as unknown as Model;

    if (data.status !== HostLogSessionStatus.Cancelled) {
      throw new BadDataException(ONLY_CANCEL_MESSAGE);
    }

    /*
     * The sessions the cancel writes, read in its own query and window -
     * those the person may change - and the cancel held to them
     * (findRowsAndHoldUpdateToThem): a session judged still open is the
     * session cancelled.
     */
    const sessions: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      { _id: true, status: true },
    );

    for (const session of sessions) {
      if (!HostLogSessionUtil.isActive(session.status)) {
        throw new BadDataException(SESSION_OVER_MESSAGE);
      }
    }

    return { updateBy, carryForward: null };
  }

  /*
   * When a person's cancel ended the session, and why, in OneUptime's
   * words: written once the cancel has passed its permission checks, as
   * nobody may write either column (HookWritesCallersMayMake). OneUptime's
   * own writes (the device's reports) say what they write.
   */
  @CaptureSpan()
  protected override async onUpdatePermitted(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await super.onUpdatePermitted(updateBy);

    if (updateBy.props.isRoot) {
      return;
    }

    const data: Model = updateBy.data as unknown as Model;

    data.endedAt = OneUptimeDate.getCurrentDate();
    data.statusMessage = CANCELLED_MESSAGE;
  }

  /*
   * Ends what the device stopped telling OneUptime about: a request nobody
   * allowed well after it expired, a session well past its end with no word
   * from the device (AndroidAgentLogSessions.staleChange).
   */
  @CaptureSpan()
  public async settleStaleSessions(data: {
    hostId: ObjectID;
    now: Date;
  }): Promise<void> {
    const sessions: Array<Model> = await this.findActiveSessions(data.hostId);

    for (const session of sessions) {
      const change: DeviceLogSessionChange | null =
        AndroidAgentLogSessions.staleChange({ row: session, now: data.now });

      if (change && session._id) {
        await this.applyChange(new ObjectID(session._id.toString()), change);
      }
    }
  }

  /*
   * The device's sessions that still hold it: waiting or running, and not
   * ended by the clock (AndroidAgentLogSessions.staleChange). Only read.
   */
  private async findOpenSessions(data: {
    hostId: ObjectID;
    now: Date;
  }): Promise<Array<Model>> {
    const sessions: Array<Model> = await this.findActiveSessions(data.hostId);

    return sessions.filter((session: Model): boolean => {
      return !AndroidAgentLogSessions.staleChange({
        row: session,
        now: data.now,
      });
    });
  }

  /*
   * The device's sessions OneUptime still has as waiting or running, the
   * newest first, with what the clock rules read. A device has one at a
   * time (onBeforeCreate), and a few the device went quiet on at most.
   */
  private async findActiveSessions(hostId: ObjectID): Promise<Array<Model>> {
    return await this.findBy({
      query: {
        hostId: hostId,
        status: QueryHelper.any([...HOST_LOG_SESSION_ACTIVE_STATUSES]),
      },
      select: {
        _id: true,
        status: true,
        createdAt: true,
        expiresAt: true,
        startedAt: true,
        endsAt: true,
        durationMinutes: true,
      },
      sort: { createdAt: SortOrder.Descending },
      skip: 0,
      limit: MAX_SESSIONS_FOR_DEVICE,
      props: { isRoot: true },
    });
  }

  /*
   * Whether the device a name names may have a session to be told of:
   * false only when it surely has none (HOSTS_WITH_SESSIONS_TTL_IN_MS).
   */
  private async mayHaveSessions(data: {
    projectId: ObjectID;
    hostName: string;
  }): Promise<boolean> {
    const hosts: HostsWithSessions = await this.findHostsWithSessions(
      data.projectId,
    );

    return hosts === null || hosts.has(canonicalizeEntityValue(data.hostName));
  }

  /*
   * A project's devices with a session to be told of, as this process
   * keeps them: read when they are not kept, once however many devices ask
   * at the same time (SingleFlight).
   */
  private async findHostsWithSessions(
    projectId: ObjectID,
  ): Promise<HostsWithSessions> {
    const key: string = projectId.toString();
    const kept: HostsWithSessions | undefined = hostsWithSessionsMemo.get(key);

    if (kept !== undefined) {
      return kept;
    }

    try {
      return await SingleFlight.run(
        `HostLogSessionService.hostsWithSessions:${key}`,
        async (): Promise<HostsWithSessions> => {
          const generation: number = hostsWithSessionsGeneration;
          const hosts: HostsWithSessions =
            await this.readHostsWithSessions(projectId);

          if (generation === hostsWithSessionsGeneration) {
            hostsWithSessionsMemo.set(key, hosts);
          }

          return hosts;
        },
      );
    } catch (err) {
      /*
       * Not known, so the device is exchanged as it always was - which
       * reports a database that cannot be read in its own answer.
       */
      logger.debug(
        `Log sessions: could not read the devices of project ${key} with a session to be told of; exchanging in full.`,
      );
      logger.debug(err);
      return null;
    }
  }

  /*
   * The devices of a project with a session waiting or running, or
   * cancelled within the hour a cancel is told: the sessions the exchange
   * may tell (exchangeWithDevice), read with their host's identifier.
   */
  private async readHostsWithSessions(
    projectId: ObjectID,
  ): Promise<HostsWithSessions> {
    const now: Date = OneUptimeDate.getCurrentDate();

    const waitingOrRunning: Array<Model> = await this.findBy({
      query: {
        projectId: projectId,
        status: QueryHelper.any([...HOST_LOG_SESSION_ACTIVE_STATUSES]),
      },
      select: { _id: true, host: { hostIdentifier: true } },
      skip: 0,
      limit: HOSTS_WITH_SESSIONS_MAX_SESSIONS + 1,
      props: { isRoot: true },
    });

    const cancelled: Array<Model> = await this.findBy({
      query: {
        projectId: projectId,
        status: HostLogSessionStatus.Cancelled,
        endedAt: QueryHelper.greaterThanEqualTo(
          OneUptimeDate.addRemoveMinutes(
            now,
            -HOST_LOG_SESSION_CANCEL_NOTICE_MINUTES,
          ),
        ),
      },
      select: { _id: true, host: { hostIdentifier: true } },
      skip: 0,
      limit: HOSTS_WITH_SESSIONS_MAX_SESSIONS + 1,
      props: { isRoot: true },
    });

    if (
      waitingOrRunning.length > HOSTS_WITH_SESSIONS_MAX_SESSIONS ||
      cancelled.length > HOSTS_WITH_SESSIONS_MAX_SESSIONS
    ) {
      return null;
    }

    const hosts: Set<string> = new Set<string>();

    for (const session of [...waitingOrRunning, ...cancelled]) {
      const hostIdentifier: unknown = session.host?.hostIdentifier;

      if (
        typeof hostIdentifier !== "string" ||
        !ASCII_ONLY.test(hostIdentifier)
      ) {
        return null;
      }

      hosts.add(canonicalizeEntityValue(hostIdentifier));
    }

    return hosts;
  }

  /*
   * Forget the devices with a session kept for a project - for every
   * project without one - and any read of them begun before now.
   */
  public forgetHostsWithSessions(projectId?: ObjectID | undefined): void {
    hostsWithSessionsGeneration++;

    if (projectId) {
      hostsWithSessionsMemo.delete(projectId.toString());
    } else {
      hostsWithSessionsMemo.clear();
    }
  }

  /*
   * One exchange with a device's Android agent: what became of the
   * sessions it has, and the sessions open for it. The device is found by
   * its host.name in the key's project; a device OneUptime has not heard
   * from yet has none.
   */
  @CaptureSpan()
  public async exchangeWithDevice(data: {
    projectId: ObjectID;
    request: DeviceLogSessionRequest;
  }): Promise<JSONObject> {
    /*
     * A device with nothing to report and no session to be told of - every
     * device, nearly every minute - is answered without a query
     * (HOSTS_WITH_SESSIONS_TTL_IN_MS above).
     */
    if (
      data.request.reports.length === 0 &&
      !(await this.mayHaveSessions({
        projectId: data.projectId,
        hostName: data.request.hostName,
      }))
    ) {
      return AndroidAgentLogSessions.toAnswer([]);
    }

    const host: Host | null = await HostService.findOneBy({
      query: {
        projectId: data.projectId,
        hostIdentifier: QueryHelper.findWithSameText(
          canonicalizeEntityValue(data.request.hostName),
        ),
      },
      select: { _id: true },
      props: { isRoot: true },
    });

    if (!host?._id) {
      return AndroidAgentLogSessions.toAnswer([]);
    }

    const hostId: ObjectID = new ObjectID(host._id.toString());
    const now: Date = OneUptimeDate.getCurrentDate();

    for (const report of data.request.reports) {
      await this.applyReport({
        projectId: data.projectId,
        hostId: hostId,
        report: report,
        now: now,
      });
    }

    await this.settleStaleSessions({ hostId: hostId, now: now });

    const sessions: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        hostId: hostId,
        status: QueryHelper.any([
          ...HOST_LOG_SESSION_ACTIVE_STATUSES,
          HostLogSessionStatus.Cancelled,
        ]),
      },
      select: {
        _id: true,
        status: true,
        durationMinutes: true,
        minimumLevel: true,
        createdAt: true,
        expiresAt: true,
        endedAt: true,
        note: true,
        createdByUser: { name: true },
      },
      sort: { createdAt: SortOrder.Ascending },
      skip: 0,
      limit: MAX_SESSIONS_FOR_DEVICE,
      props: { isRoot: true },
    });

    const cancelNoticeSince: Date = OneUptimeDate.addRemoveMinutes(
      now,
      -HOST_LOG_SESSION_CANCEL_NOTICE_MINUTES,
    );

    const forDevice: Array<DeviceLogSession> = [];

    for (const session of sessions) {
      if (!session._id || !session.status) {
        continue;
      }

      // A cancelled session is told for an hour, so a device that has it stops.
      if (
        session.status === HostLogSessionStatus.Cancelled &&
        (!session.endedAt || session.endedAt < cancelNoticeSince)
      ) {
        continue;
      }

      forDevice.push({
        id: session._id.toString(),
        status: session.status,
        durationMinutes:
          session.durationMinutes || HOST_LOG_SESSION_DEFAULT_DURATION_MINUTES,
        minimumLevel: session.minimumLevel || HostLogSessionLevel.Info,
        requestedAt: session.createdAt,
        requestedByName:
          session.createdByUser?.name?.toString().trim() || undefined,
        note: session.note?.trim() || undefined,
        expiresAt: session.expiresAt,
      });
    }

    return AndroidAgentLogSessions.toAnswer(forDevice);
  }

  private async applyReport(data: {
    projectId: ObjectID;
    hostId: ObjectID;
    report: DeviceLogSessionReport;
    now: Date;
  }): Promise<void> {
    // Only a session of this device: a report naming another's is not believed.
    const session: Model | null = await this.findOneBy({
      query: {
        _id: data.report.id,
        projectId: data.projectId,
        hostId: data.hostId,
      },
      select: {
        _id: true,
        status: true,
        startedAt: true,
      },
      props: { isRoot: true },
    });

    if (!session) {
      return;
    }

    const change: DeviceLogSessionChange | null =
      AndroidAgentLogSessions.changeFromReport({
        row: session,
        report: data.report,
        now: data.now,
      });

    if (change) {
      await this.applyChange(data.report.id, change);
    }
  }

  private async applyChange(
    id: ObjectID,
    change: DeviceLogSessionChange,
  ): Promise<void> {
    const update: QueryDeepPartialEntity<Model> = { status: change.status };

    if (change.statusMessage !== undefined) {
      update.statusMessage = change.statusMessage;
    }

    if (change.startedAt) {
      update.startedAt = change.startedAt;
    }

    if (change.endsAt) {
      update.endsAt = change.endsAt;
    }

    if (change.endedAt) {
      update.endedAt = change.endedAt;
    }

    await this.updateOneById({
      id: id,
      data: update,
      props: { isRoot: true },
    });
  }
}

export default new Service();
