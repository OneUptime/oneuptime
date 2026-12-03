import Redis from "../../../../Server/Infrastructure/Redis";
import WorkspaceNotificationRuleService from "../../../../Server/Services/WorkspaceNotificationRuleService";
import logger from "../../../../Server/Utils/Logger";
import WorkspaceCreatedMessageFirst from "../../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import type WorkspaceCreatedMessageLineType from "../../../../Server/Utils/Workspace/WorkspaceCreatedMessageLine";
import WorkspaceRuleOwnersOnCreate from "../../../../Server/Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../../Types/JSON";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import API from "../../../../Utils/API";
import CreatedRecordWorld, {
  EXISTING_CHANNEL,
  ON_CALL_POLICY_ID,
  PLATFORM_TEAM,
} from "../../Services/WorkspaceRules/CreatedRecordWorld";
import {
  COMMANDER,
  INCIDENT_ID,
  makeRule,
  OWNER,
  RULE_USER,
  SCHEDULED_MAINTENANCE_ID,
} from "../../Services/WorkspaceRules/WorkspaceRuleWorld";
import PendingInviteeProfiles from "../../../../Server/Utils/TeamMember/PendingInviteeProfiles";
import { jest } from "@jest/globals";

/*
 * ONE APP SERVER OF SEVERAL, AS A PROCESS OF ITS OWN (#11198).
 *
 * Started by WorkspaceCreatedMessageFirstReplicas.test.ts through
 * ReplicaProcess.js, as many times as it needs servers. Each is a project
 * with Slack connected and one rule - every incident posted to the existing
 * channel #platform-alerts, or every maintenance event or on-call policy
 * (#11223, #11224) - driven through the real services (CreatedRecordWorld:
 * the real IncidentService, ScheduledMaintenanceService and
 * OnCallDutyPolicyService create chains, the real Incident Commander role,
 * the real owner services, rule matching and posting), with the database in
 * this process's memory, as each App server has its own connections. The
 * hold every server shares is the real one, in the Valkey the test names
 * (VALKEY_HOST, VALKEY_PORT), as App servers share it. And each one posts
 * the messages of a server that was killed before posting them, from what
 * that server stored in Valkey, as App/Index.ts starts every App server to
 * (#11235).
 *
 * Every message posted to Slack is told to the test as it is posted, and
 * answered once the test has it, so the test hears the posts of all its
 * servers in the order Slack would (ReplicaSlackPost).
 *
 * Asked over the IPC channel (ReplicaCommand), it answers each command once
 * it is done (ReplicaAnswer).
 *
 * ONE SERVER, TEST AFTER TEST (#11584). Loading Common's services takes a
 * server seconds, so the test starts each server once and sets it up again
 * for each test (setUp): with the times every App server runs with, then
 * the test's own, a new world, and its look after the lines started again
 * with those times. Once a test is over, `reset` says whether the server is
 * as it started - holding no record and no line, no message of its own
 * waiting in one, no create chain paused, no post waiting for the test - and
 * the test starts a new server in place of one that is not, as it does for
 * one it killed or froze.
 */

export interface ReplicaCommand {
  id: number;
  command:
    | "setUp"
    | "createIncident"
    | "createScheduledMaintenance"
    | "createOnCallPolicy"
    | "resume"
    | "assignCommander"
    | "postAboutIncident"
    | "addOwner"
    | "drained"
    | "reset"
    | "shutDown";
  args?: JSONObject | undefined;
}

/*
 * The kinds of record these servers create besides incidents: a
 * maintenance event (SM-5), whose owner lines are posted since #11223, and
 * an on-call policy (Platform on-call), announced once its create has
 * returned since #11224.
 */
export type ReplicaRecordKind = "scheduledMaintenance" | "onCallPolicy";

/*
 * The record each kind's line in Valkey is keyed by. Not exported: the test
 * imports this module's types only, so it never loads the services.
 */
const REPLICA_RECORD_KEYS: Record<ReplicaRecordKind | "incident", string> = {
  incident: `incidentId:${INCIDENT_ID.toString().toLowerCase()}`,
  scheduledMaintenance: `scheduledMaintenanceId:${SCHEDULED_MAINTENANCE_ID.toString().toLowerCase()}`,
  onCallPolicy: `onCallDutyPolicyId:${ON_CALL_POLICY_ID.toString().toLowerCase()}`,
};

export interface ReplicaAnswer {
  id: number;
  ok: boolean;
  result?: JSONObject | undefined;
  error?: string | undefined;
}

export interface ReplicaSlackPost {
  event: "slack";
  replica: string;
  // The test this server was set up for when it posted (setUp's testNumber).
  testNumber: number;
  seq: number;
  channel: string;
  text: string;
}

/*
 * What `reset` answers: what keeps the server from being as it started,
 * none when it is.
 */
export interface ReplicaResetResult {
  problems: Array<string>;
}

export interface ReplicaPaused {
  event: "paused";
  replica: string;
}

export interface ReplicaReady {
  event: "ready";
  replica: string;
}

export interface ReplicaAck {
  ack: number;
}

const NAME: string = process.env["REPLICA_NAME"] || "replica";

/*
 * Each server runs every step of a record's create itself, as an App
 * server does without the follow-up job (RECORD_CREATED_FOLLOW_UP_IN_QUEUE,
 * #12323): these servers run no queue workers. The job's hand-over of the
 * held messages is tested in WorkspaceCreatedMessageFirstValkey.test.ts.
 */
process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"] = "false";

/*
 * The line every server shares (#11198), when the code has it. These
 * servers run the code from before it too - to show what it fixed - where
 * the hold is each server's own and there is nothing to tune or wait for.
 */
function sharedLine(): typeof WorkspaceCreatedMessageLineType | null {
  try {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    return require("../../../../Server/Utils/Workspace/WorkspaceCreatedMessageLine")
      .default;
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  } catch {
    return null;
  }
}

// What the code before the shared line had of the hold: no shutdown of its own.
interface HoldOnShutdown {
  postEverythingHeldHere?: (() => Promise<void>) | undefined;
}

/*
 * What the code before #11235 had of the hold: no server posted another's
 * messages. These servers run that code too, to show what it fixed.
 */
interface HoldTakingOver {
  takeOverForStoppedServers?:
    | ((post: (stored: JSONObject) => Promise<void>) => void)
    | undefined;
}

// What a stored message is posted with on this server, when the code has it.
interface StoredMessagePoster {
  postStoredWorkspaceMarkdownNotification?:
    | ((stored: JSONObject) => Promise<void>)
    | undefined;
}

/*
 * What a server is put back with between tests (reset), when the code has
 * it: the lines it holds and looks after, since #11235 and #11314.
 */
interface LineAtRest {
  stopLookingAfterStoppedServers?: (() => void) | undefined;
  lookAfterLines?: (() => Promise<void>) | undefined;
  keepHeld?: (() => Promise<void>) | undefined;
  isAnyWaitingHere?: (() => boolean) | undefined;
  linesHeldHere?: (() => number) | undefined;
}

/*
 * The times of the hold a test tunes (setUp's `tune`), as this process
 * loaded them: the ones every App server runs with. Each setUp starts from
 * them (#11584), so no test runs with what an earlier one set here.
 */
const FIRST_TIMES: ReadonlyArray<string> = [
  "HELD_FOR_AT_MOST_MS",
  "SHUTDOWN_WAITS_AT_MOST_MS",
];
const LINE_TIMES: ReadonlyArray<string> = [
  "RELEASED_FOR_AT_MOST_MS",
  "STALLED_AFTER_MS",
  "ASKED_EVERY_MS",
  "KEPT_EVERY_MS",
  "LOOKED_AFTER_EVERY_MS",
  "KEY_PREFIX",
];

function readStatics(
  target: unknown,
  names: ReadonlyArray<string>,
): Record<string, unknown> {
  const values: Record<string, unknown> = {};

  for (const name of names) {
    values[name] = (target as Record<string, unknown>)[name];
  }

  return values;
}

const FIRST_AS_LOADED: Record<string, unknown> = readStatics(
  WorkspaceCreatedMessageFirst,
  FIRST_TIMES,
);
const LINE_AS_LOADED: Record<string, unknown> = readStatics(
  sharedLine() || {},
  LINE_TIMES,
);

// Every time of the hold back as this process loaded it.
function putTimesBackAsLoaded(): void {
  const line: typeof WorkspaceCreatedMessageLineType | null = sharedLine();

  for (const [name, value] of Object.entries(FIRST_AS_LOADED)) {
    (WorkspaceCreatedMessageFirst as unknown as Record<string, unknown>)[name] =
      value;
  }

  if (line) {
    for (const [name, value] of Object.entries(LINE_AS_LOADED)) {
      (line as unknown as Record<string, unknown>)[name] = value;
    }
  }
}

let world: CreatedRecordWorld | null = null;

// The test this server is set up for (setUp), which each post names.
let testNumber: number = 0;

// The create chain paused at its first state, and what lets it go on.
let resumeChain: (() => void) | null = null;

let slackPosts: number = 0;
const waitingForTheTest: Map<number, () => void> = new Map<
  number,
  () => void
>();

function send(
  message: ReplicaAnswer | ReplicaSlackPost | ReplicaPaused | ReplicaReady,
): void {
  process.send?.(message);
}

type SlackPost = (data: {
  url: { toString: () => string };
  data: JSONObject;
}) => Promise<HTTPResponse<JSONObject> | HTTPErrorResponse>;

// Each Slack post, told to the test before Slack answers it.
function tellTheTestOfEachPost(): void {
  const answer: SlackPost = (
    API.post as unknown as { getMockImplementation: () => SlackPost }
  ).getMockImplementation();

  jest.spyOn(API, "post").mockImplementation((async (data: {
    url: { toString: () => string };
    data: JSONObject;
  }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
    const method: string = data.url.toString().split("/api/")[1] || "";

    if (method === "chat.postMessage") {
      slackPosts += 1;
      const seq: number = slackPosts;

      await new Promise<void>((resolve: () => void) => {
        waitingForTheTest.set(seq, resolve);
        send({
          event: "slack",
          replica: NAME,
          testNumber: testNumber,
          seq: seq,
          channel: String(data.data["channel"] || ""),
          text: JSON.stringify(data.data["blocks"] || data.data["text"] || ""),
        });
      });
    }

    return await answer(data);
  }) as never);
}

// A time of the hold, set for the test (a static of its class).
function tune(target: unknown, name: string, value: unknown): void {
  if (value !== undefined && value !== null) {
    (target as Record<string, unknown>)[name] = value;
  }
}

// What this server logs goes to the test, which shows it should a test fail.
function logToTheTest(): void {
  for (const level of ["error", "warn"] as const) {
    jest.spyOn(logger, level).mockImplementation(((
      ...args: Array<unknown>
    ): void => {
      process.stderr.write(
        `[${NAME}] ${level}: ${args.map(String).join(" ")}\n`,
      );
    }) as never);
  }

  for (const level of ["info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      // quiet
    }) as never);
  }
}

async function setUp(args: JSONObject): Promise<JSONObject> {
  jest.restoreAllMocks();
  logToTheTest();

  testNumber = Number(args["testNumber"]) || 0;
  // So the logs the test shows on a failure say which test each line is of.
  process.stderr.write(`[${NAME}] set up for test ${testNumber}\n`);

  // Every App server's times, then the test's: none of an earlier test's.
  putTimesBackAsLoaded();

  /*
   * One rule: every record of the kind the test names - an incident unless
   * it says otherwise - posted to the existing channel #platform-alerts.
   */
  const eventType: NotificationRuleEventType =
    (args["eventType"] as NotificationRuleEventType | undefined) ||
    NotificationRuleEventType.Incident;

  world = new CreatedRecordWorld();
  world.install();
  world.addSlackChannel(EXISTING_CHANNEL);
  world.rules = [
    makeRule({
      name: `Every ${eventType}`,
      eventType: eventType,
      createsChannel: false,
      existingChannels: EXISTING_CHANNEL.name,
    }),
  ];

  // Nobody here is only invited: an owner is named by their name.
  jest
    .spyOn(PendingInviteeProfiles, "readWithheldProfilesInProject")
    .mockResolvedValue(new Map() as never);

  tellTheTestOfEachPost();

  tune(
    WorkspaceCreatedMessageFirst,
    "HELD_FOR_AT_MOST_MS",
    args["heldForAtMostMs"],
  );
  tune(WorkspaceCreatedMessageFirst, "SHUTDOWN_WAITS_AT_MOST_MS", 200);
  const line: typeof WorkspaceCreatedMessageLineType | null = sharedLine();

  if (line) {
    tune(line, "RELEASED_FOR_AT_MOST_MS", args["releasedForAtMostMs"]);
    tune(line, "STALLED_AFTER_MS", args["stalledAfterMs"]);

    /*
     * How often a server asks, says it still posts or holds, and looks
     * after the lines: quick here, unless the test asks for the times
     * every App server runs with (realTimes, #11314).
     */
    if (!args["realTimes"]) {
      tune(line, "ASKED_EVERY_MS", 20);
      tune(line, "KEPT_EVERY_MS", 300);
      tune(line, "LOOKED_AFTER_EVERY_MS", 200);
    }

    tune(line, "KEY_PREFIX", args["keyPrefix"]);
  }

  if (!Redis.isConnected()) {
    await Redis.connect();
  }

  /*
   * As App/Index.ts starts every App server: posting the messages of a
   * server that was killed before posting them (#11235), when the code has
   * it.
   */
  const takingOver: HoldTakingOver =
    WorkspaceCreatedMessageFirst as unknown as HoldTakingOver;
  const poster: StoredMessagePoster =
    WorkspaceNotificationRuleService as unknown as StoredMessagePoster;

  if (
    takingOver.takeOverForStoppedServers &&
    poster.postStoredWorkspaceMarkdownNotification
  ) {
    /*
     * A server set up for an earlier test has its next look scheduled with
     * that test's times: it starts again with this one's (#11584).
     */
    (line as LineAtRest | null)?.stopLookingAfterStoppedServers?.();

    takingOver.takeOverForStoppedServers(
      (stored: JSONObject): Promise<void> => {
        return poster.postStoredWorkspaceMarkdownNotification!.call(
          WorkspaceNotificationRuleService,
          stored,
        );
      },
    );
  }

  return {
    replica: NAME,
    takesOver: Boolean(takingOver.takeOverForStoppedServers),
    // The times this server runs with, as set up.
    times: line
      ? {
          heldForAtMostMs: WorkspaceCreatedMessageFirst.HELD_FOR_AT_MOST_MS,
          stalledAfterMs: line.STALLED_AFTER_MS,
          keptEveryMs: line.KEPT_EVERY_MS,
          lookedAfterEveryMs: line.LOOKED_AFTER_EVERY_MS,
          askedEveryMs: line.ASKED_EVERY_MS,
        }
      : null,
  };
}

/*
 * Where a create chain pauses, as the test asks: at its first state
 * (pauseAtFirstState), or once it has added the owners it adds itself and
 * waits for those added outside it (pauseBeforeCreated) - before its Created
 * message either way - until the test tells it to go on.
 */
function pauseWhereAsked(current: CreatedRecordWorld, args: JSONObject): void {
  current.onFirstState = args["pauseAtFirstState"]
    ? async (): Promise<void> => {
        await new Promise<void>((resolve: () => void) => {
          resumeChain = resolve;
          send({ event: "paused", replica: NAME });
        });
      }
    : null;

  if (args["pauseBeforeCreated"]) {
    /*
     * The chain has added the owners picked on create - "Added team
     * Platform to the Incident as the owner" waits in the line - and waits
     * for the owners added outside it: it pauses there, before "Incident
     * Created", until it is told to go on.
     */
    jest
      .spyOn(WorkspaceRuleOwnersOnCreate, "waitForOwnersOfCreate")
      .mockImplementation((async (): Promise<void> => {
        await new Promise<void>((resolve: () => void) => {
          resumeChain = resolve;
          send({ event: "paused", replica: NAME });
        });
      }) as never);
  }
}

/*
 * SM-5 is created here, with Platform picked as its owner on the form
 * (#11223): its owner line waits for "Scheduled Maintenance Created". Or
 * Platform on-call, with Ana as the person who creates it, made its owner
 * as the create returns (#11224): her line waits for "On-Call Policy
 * Created", which waits for her. Answers once the record's chain has run.
 */
async function createRecordOf(
  kind: ReplicaRecordKind,
  args: JSONObject,
): Promise<JSONObject> {
  const current: CreatedRecordWorld = world!;

  pauseWhereAsked(current, args);

  if (kind === "scheduledMaintenance") {
    await current.createScheduledMaintenance({
      ownersPicked: { teams: [PLATFORM_TEAM] },
    });
  } else {
    await current.createOnCallPolicy({ creator: OWNER });
  }

  return {
    held: WorkspaceCreatedMessageFirst.isHeld(
      kind === "scheduledMaintenance"
        ? { scheduledMaintenanceId: SCHEDULED_MAINTENANCE_ID }
        : { onCallDutyPolicyId: ON_CALL_POLICY_ID },
    ),
  };
}

async function createIncident(args: JSONObject): Promise<JSONObject> {
  const current: CreatedRecordWorld = world!;

  pauseWhereAsked(current, args);

  if (args["failBeforeCreated"]) {
    // The chain stops short of "Incident Created": its .catch lets the held messages go.
    jest
      .spyOn(WorkspaceRuleOwnersOnCreate, "waitForOwnersOfCreate")
      .mockRejectedValue(new Error("the database went away") as never);

    const created: Promise<void> = current.createIncident({
      ownersPicked: { teams: [PLATFORM_TEAM] },
    });

    // Its chain ends in its .catch: nothing tells createIncident it did.
    void created;

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 500);
    });

    return {
      held: WorkspaceCreatedMessageFirst.isHeld({ incidentId: INCIDENT_ID }),
    };
  }

  await current.createIncident({ ownersPicked: { teams: [PLATFORM_TEAM] } });

  return {
    held: WorkspaceCreatedMessageFirst.isHeld({ incidentId: INCIDENT_ID }),
  };
}

// The records these servers create, whose messages one may still hold.
const CREATED_RECORDS: ReadonlyArray<
  [string, Parameters<typeof WorkspaceCreatedMessageFirst.isHeld>[0]]
> = [
  ["incident", { incidentId: INCIDENT_ID }],
  ["maintenance event", { scheduledMaintenanceId: SCHEDULED_MAINTENANCE_ID }],
  ["on-call policy", { onCallDutyPolicyId: ON_CALL_POLICY_ID }],
];

// How long reset waits for the steps the world set off to finish.
const RESET_WAITS_AT_MOST_MS: number = 5000;

// Whether `work` settles within `ms`.
async function settlesWithin(
  work: Promise<unknown>,
  ms: number,
): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | null = null;

  const isSettled: boolean = await Promise.race([
    work.then(
      (): boolean => {
        return true;
      },
      (): boolean => {
        return true;
      },
    ),
    new Promise<boolean>((resolve: (isSettled: boolean) => void) => {
      timer = setTimeout(() => {
        resolve(false);
      }, ms);
    }),
  ]);

  if (timer) {
    clearTimeout(timer);
  }

  return isSettled;
}

/*
 * The test is over (#11584): this server stops looking after the lines -
 * a look under way is finished first, so what it takes over is posted -
 * lets the steps its world set off and the posts of its own lines finish,
 * and says what keeps it from being as it started, if anything. The test
 * sets it up for the next test only when nothing does, and starts a new
 * server in its place otherwise.
 */
async function reset(): Promise<ReplicaResetResult> {
  const problems: Array<string> = [];
  const line: typeof WorkspaceCreatedMessageLineType | null = sharedLine();
  const atRest: LineAtRest | null = line as LineAtRest | null;

  atRest?.stopLookingAfterStoppedServers?.();
  await atRest?.lookAfterLines?.();

  if (world && !(await settlesWithin(world.settle(), RESET_WAITS_AT_MOST_MS))) {
    problems.push("a step its world set off is still running");
  }

  // A line's last post may be finishing as the test ends: it is let finish.
  if (line) {
    await settlesWithin(
      Promise.all(
        Object.values(REPLICA_RECORD_KEYS).map(
          (recordKey: string): Promise<void> => {
            return line.drained(recordKey);
          },
        ),
      ),
      RESET_WAITS_AT_MOST_MS,
    );
  }

  // A round of saying it still holds its lines writes to Valkey: one under way is finished too.
  await atRest?.keepHeld?.();

  if (resumeChain) {
    problems.push("a create chain is paused");
  }

  if (waitingForTheTest.size > 0) {
    problems.push(
      `${waitingForTheTest.size} of its posts wait for the test to hear them`,
    );
  }

  for (const [kind, record] of CREATED_RECORDS) {
    if (WorkspaceCreatedMessageFirst.isHeld(record)) {
      problems.push(`it holds the ${kind}'s messages`);
    }
  }

  if (atRest?.isAnyWaitingHere?.()) {
    problems.push("a message of its own waits in a line");
  }

  const linesHeld: number = atRest?.linesHeldHere?.() || 0;

  if (linesHeld > 0) {
    problems.push(`it holds ${linesHeld} line(s)`);
  }

  return { problems: problems };
}

async function run(command: ReplicaCommand): Promise<JSONObject> {
  const args: JSONObject = command.args || {};

  switch (command.command) {
    case "setUp":
      return await setUp(args);
    case "createIncident":
      return await createIncident(args);
    case "createScheduledMaintenance":
      return await createRecordOf("scheduledMaintenance", args);
    case "createOnCallPolicy":
      return await createRecordOf("onCallPolicy", args);
    case "addOwner": {
      /*
       * Someone makes Ravi an owner of the record on this server - the
       * Dashboard's Add Owner, as the record's page opens: his line is said
       * on this server, while the record may be created on another.
       */
      const kind: ReplicaRecordKind = args["kind"] as ReplicaRecordKind;
      await world!.addOwnersOf(kind, { users: [RULE_USER] });
      await world!.settle();
      return {};
    }
    case "resume": {
      const resume: (() => void) | null = resumeChain;
      resumeChain = null;
      resume?.();
      return { resumed: Boolean(resume) };
    }
    case "assignCommander":
      // The Dashboard gives the declarer the Incident Commander role as the page opens.
      await world!.assignCommander(COMMANDER);
      return {};
    case "postAboutIncident":
      await world!.postAboutIncident(String(args["markdown"] || ""));
      return {};
    case "drained":
      // The line of the record the test names: the incident's unless it says.
      await sharedLine()?.drained(
        REPLICA_RECORD_KEYS[
          (args["kind"] as ReplicaRecordKind | undefined) || "incident"
        ],
      );
      return {};
    case "reset":
      return (await reset()) as unknown as JSONObject;
    case "shutDown":
      // What a deploy's SIGTERM does (GracefulShutdown): what waits here goes out.
      await (
        WorkspaceCreatedMessageFirst as unknown as HoldOnShutdown
      ).postEverythingHeldHere?.();
      await Redis.disconnect();
      setTimeout(() => {
        process.exit(0);
      }, 50);
      return {};
  }
}

process.on("message", (message: ReplicaCommand | ReplicaAck): void => {
  if ("ack" in message) {
    const resolve: (() => void) | undefined = waitingForTheTest.get(
      message.ack,
    );
    waitingForTheTest.delete(message.ack);
    resolve?.();
    return;
  }

  run(message)
    .then((result: JSONObject) => {
      send({ id: message.id, ok: true, result: result });
    })
    .catch((error: unknown) => {
      send({
        id: message.id,
        ok: false,
        error:
          error instanceof Error ? error.stack || error.message : String(error),
      });
    });
});

logToTheTest();

send({ event: "ready", replica: NAME });
