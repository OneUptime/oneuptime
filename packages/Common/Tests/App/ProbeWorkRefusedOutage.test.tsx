import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import ProbeChecksElement from "../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeChecks";
import { forgetProbeWorkStatus } from "../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeWorkStatus";
import ProbeAPI from "../../Server/API/ProbeAPI";
import GlobalProbesBehind from "../../Server/Utils/Probe/GlobalProbesBehind";
import ProbeSchedulingFleetMetrics from "../../Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import Response from "../../Server/Utils/Response";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../Server/Utils/Express";
import Probe, {
  ProbeConnectionStatus,
} from "../../Models/DatabaseModels/Probe";
import HTTPResponse from "../../Types/API/HTTPResponse";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
} from "../../Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "../../Types/JSON";
import ProbeBehindUtil, {
  ProbeLateChecks,
} from "../../Types/Probe/ProbeBehind";
import { ProbeWorkRefusals } from "../../Types/Probe/ProbeWorkRefusals";
import ServerAlertsUtil, {
  ServerAlertCondition,
  ServerAlertMessage,
  ServerAlertPlan,
  ServerAlertSettings,
  ServerAlertState,
  ServerAlertSubject,
} from "../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../Types/ServerSending/ServerSendingStatus";
import API from "../../UI/Utils/API/API";
import { mockRouter } from "../Server/API/Helpers";
import {
  DASHBOARD_LANGUAGES,
  readDashboardLocale,
} from "../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../Helpers/IsolateMarks";
import {
  MINUTE_MS,
  MinuteOfAnswers,
  ProbeAnswer,
  SimulatedOutage,
  SimulatedAppReplica,
} from "../Helpers/ProbeWorkRefusedOutage";

/*
 * THE 27 NOVEMBER 2026 OUTAGE, AND WHAT EACH READER SAID OF IT (OneUptime
 * issues #11322, #11323, #11543).
 *
 * Two App replicas whose probe scheduling limits lose their slots at 04:10
 * and are restarted at 16:24, five probes asking for their work through
 * the middleware every probe scheduling route runs and answered with
 * /monitor/list's empty list, the replicas' views in (an in-memory) Valkey,
 * and a reader of every view (Helpers/ProbeWorkRefusedOutage). Each minute
 * Probe:UpdateBehind's rule reads the first probe's oldest waiting check,
 * and every five minutes the master admins' job looks. In that outage:
 *
 *   - the probe's page told its owner to raise PROBE_MONITORING_WORKERS on a
 *     probe that was fine; now it says OneUptime is not handing it its
 *     work, since when, and that nothing on the probe needs to change;
 *   - the master admins were told nothing; now once, as it began, naming
 *     both replicas, and once as it ended;
 *   - OneUptime Health said the global probe was "behind: since 04:10", as
 *     of one a minute late, with the fix of resizing it; now it says how
 *     far behind, names the replicas as the thing to fix, and says nothing
 *     on the probe needs to change.
 *
 * A replica that flaps for three hours is told of once. A probe that cannot
 * keep up while the replicas hand out their work is still told to resize it.
 */

jest.mock("../../Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../Server/Utils/Logger");

const REPLICAS: Array<string> = [
  "oneuptime-app-7f9c5d8b4-x2kqp:1",
  "oneuptime-app-7f9c5d8b4-hm2zs:1",
];

const LOST_AT: number = Date.parse("2026-11-27T04:10:00.000Z");
const RESTARTED_AT: number = Date.parse("2026-11-27T16:24:00.000Z");

const EVERYWHERE: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
};

function sendingAnswer(): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((channel: ServerSendingChannel): ServerChannelStatus => {
      return {
        channel,
        state: ServerSendingState.Working,
      } as ServerChannelStatus;
    }),
    globalProbes: { total: 1, reporting: 1 },
  };
}

interface Told {
  at: number;
  message: ServerAlertMessage;
  text: { title: string; body: string };
}

/*
 * The master admins' job looking, as TellMasterAdmins does: what it reads
 * of the replicas, the plan, and each message sent through every channel.
 */
class MasterAdminsJob {
  public state: ServerAlertState = {
    [ServerAlertSubject.ProbeWorkRefused]: {
      told: ServerAlertCondition.Working,
      toldAt: null,
      triedAt: null,
    },
  };
  public readonly told: Array<Told> = [];

  public look(refusals: ProbeWorkRefusals | null): void {
    const now: Date = new Date(Date.now());
    const answer: ServerSendingStatusAnswer = sendingAnswer();
    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer,
      state: this.state,
      settings: EVERYWHERE,
      now: now,
      globalProbesBehind: [],
      probeWorkRefusals: refusals,
    });

    this.state = plan.state;

    for (const message of plan.messages) {
      if (message.subject !== ServerAlertSubject.ProbeWorkRefused) {
        continue;
      }

      this.told.push({
        at: now.getTime(),
        message: message,
        text: ServerAlertsUtil.getText({
          message: message,
          serverName: "oneuptime.com",
          probes: answer.globalProbes,
          probeWorkRefusals: refusals,
          now: now,
        }),
      });
      this.state = ServerAlertsUtil.afterSending({
        state: this.state,
        message: message,
        sentThrough: message.channels,
        now: now,
      });
    }
  }
}

/*
 * Probe:UpdateBehind's readings of one probe, once a minute, by the rule it
 * reads (ProbeBehindUtil): a probe handed its work in a minute checks what
 * was due; one handed nothing has its checks wait from the first minute it
 * got nothing.
 */
class BehindReadings {
  public state: ProbeLateChecks = ProbeBehindUtil.cleared();
  private waitingSince: number | null = null;

  public read(data: { handedWork: boolean; minuteStart: number }): void {
    if (data.handedWork) {
      this.waitingSince = null;
    } else if (this.waitingSince === null) {
      this.waitingSince = data.minuteStart;
    }

    const now: Date = new Date(Date.now());
    const oldestDueAt: Date | null =
      this.waitingSince === null ? null : new Date(this.waitingSince);

    this.state = ProbeBehindUtil.next({
      state: this.state,
      isLate: ProbeBehindUtil.isCheckLate({ oldestDueAt, now }),
      now: now,
      oldestDueAt: oldestDueAt,
    });
  }

  public probe(data: { isGlobal: boolean }): Probe {
    const probe: Probe = new Probe();
    probe._id = "11111111-1111-4111-8111-111111111111";
    probe.name = data.isGlobal ? "US" : "Office probe";
    probe.isGlobalProbe = data.isGlobal;
    probe.connectionStatus = ProbeConnectionStatus.Connected;

    // What the job keeps, as the probe's row holds it: nothing while cleared.
    if (this.state.checksLateSince) {
      probe.checksLateSince = this.state.checksLateSince;
    }

    if (this.state.checksLastLateAt) {
      probe.checksLastLateAt = this.state.checksLastLateAt;
    }

    if (this.state.checksLastLateDueAt) {
      probe.checksLastLateDueAt = this.state.checksLastLateDueAt;
    }

    return probe;
  }
}

// What OneUptime Health finds, with the replicas and the global probe read.
function healthFindings(data: {
  refusals: ProbeWorkRefusals | null;
  probe: Probe;
}): Array<InstallationHealthFinding> {
  const facts: InstallationHealthFacts = {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    globalProbesBehind: GlobalProbesBehind.fromProbes([data.probe]),
    probeWorkRefusals: data.refusals,
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };

  return InstallationHealthUtil.evaluate(facts);
}

/*
 * What a probe's page is told, through GET /probe/work-status as the API
 * serves it, with the replicas' views as the outage left them.
 */
async function askTheRoute(outage: SimulatedOutage): Promise<JSONObject> {
  jest
    .spyOn(ProbeSchedulingFleetMetrics, "readWorkRefusals")
    .mockImplementation(async () => {
      return await outage.readWorkRefusals();
    });
  const sent: SpyInstance<typeof Response.sendJsonObjectResponse> = jest
    .spyOn(Response, "sendJsonObjectResponse")
    .mockImplementation((() => {
      return undefined;
    }) as never);

  new ProbeAPI();
  await mockRouter
    .match("get", "/probe/work-status")
    .handlerFunction(
      {} as ExpressRequest,
      {} as ExpressResponse,
      jest.fn() as unknown as NextFunction,
    );

  const answer: JSONObject = sent.mock.calls[0]![2] as JSONObject;

  sent.mockRestore();
  return answer;
}

// The probe's page, its answer the route's.
async function drawThePage(data: {
  probe: Probe;
  routeAnswer: JSONObject;
}): Promise<string> {
  forgetProbeWorkStatus();

  const get: ReturnType<typeof jest.spyOn> = jest
    .spyOn(API, "get")
    .mockResolvedValue(
      new HTTPResponse<JSONObject>(200, data.routeAnswer, {}) as never,
    );

  render(
    <MemoryRouter>
      <ProbeChecksElement probe={data.probe} />
    </MemoryRouter>,
  );

  for (let turn: number = 0; turn < 5; turn++) {
    await act(async () => {
      await Promise.resolve();
    });
  }

  get.mockRestore();

  return withoutIsolateMarks(
    screen.getByTestId("probe-checks-behind").textContent || "",
  );
}

beforeAll(async () => {
  const resources: Record<string, { translation: Record<string, string> }> = {};

  for (const language of ["en", ...DASHBOARD_LANGUAGES]) {
    resources[language] = { translation: readDashboardLocale(language) };
  }

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: resources,
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  jest.useFakeTimers({
    doNotFake: ["nextTick", "setImmediate", "queueMicrotask", "performance"],
  });
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

afterAll(async () => {
  await i18next.changeLanguage("en");
});

// Minutes until `at`, run one by one, `each` after every minute.
async function runUntil(
  outage: SimulatedOutage,
  at: number,
  each: (minute: MinuteOfAnswers, minuteStart: number) => Promise<void> | void,
): Promise<void> {
  while (Date.now() < at) {
    const minuteStart: number = Date.now();
    const minute: MinuteOfAnswers = await outage.runMinute();

    await each(minute, minuteStart);
  }
}

describe("the outage: both App replicas lose their slots at 04:10, and are restarted at 16:24", () => {
  test("the probes are answered with empty lists; the page, the master admins and OneUptime Health each say OneUptime is not handing them work", async () => {
    jest.setSystemTime(Date.parse("2026-11-27T04:00:00.000Z"));

    const outage: SimulatedOutage = new SimulatedOutage({
      replicas: REPLICAS,
      probes: 5,
    });
    const job: MasterAdminsJob = new MasterAdminsJob();
    const readings: BehindReadings = new BehindReadings();
    const answered: Record<ProbeAnswer, number> = {
      [ProbeAnswer.HandedWork]: 0,
      [ProbeAnswer.EmptyList]: 0,
    };

    const minuteOf: (
      minute: MinuteOfAnswers,
      minuteStart: number,
    ) => Promise<void> = async (
      minute: MinuteOfAnswers,
      minuteStart: number,
    ): Promise<void> => {
      if (minuteStart >= LOST_AT && minuteStart < RESTARTED_AT) {
        answered[ProbeAnswer.HandedWork] +=
          minute.counts[ProbeAnswer.HandedWork];
        answered[ProbeAnswer.EmptyList] += minute.counts[ProbeAnswer.EmptyList];
      }

      readings.read({
        handedWork: minute.probesHandedWork.has(outage.probeIds[0]!.toString()),
        minuteStart: minuteStart,
      });

      if (Math.floor(Date.now() / MINUTE_MS) % 5 === 0) {
        job.look(await outage.readWorkRefusals());
      }
    };

    // Ten minutes of a server that hands out the work.
    await runUntil(outage, LOST_AT, minuteOf);

    for (const replica of outage.replicas) {
      await replica.loseItsSlots();
    }

    // Until 10:00.
    await runUntil(outage, Date.parse("2026-11-27T10:00:00.000Z"), minuteOf);

    // Every request was answered with the empty list: nothing was handed out.
    expect(answered[ProbeAnswer.HandedWork]).toBe(0);
    expect(answered[ProbeAnswer.EmptyList]).toBe(350 * 15);

    const refusals: ProbeWorkRefusals | null = await outage.readWorkRefusals();

    expect(
      refusals?.replicas.map((replica: { replica: string }): string => {
        return replica.replica;
      }),
    ).toEqual(REPLICAS);

    /*
     * The probe's page: OneUptime is not handing it its work, since when,
     * nothing to change - never "raise PROBE_MONITORING_WORKERS".
     */
    const routeAnswer: JSONObject = await askTheRoute(outage);

    expect(routeAnswer["isKnown"]).toBe(true);
    expect(
      Date.parse(String(routeAnswer["refusedSince"])),
    ).toBeGreaterThanOrEqual(LOST_AT);
    expect(JSON.stringify(routeAnswer)).not.toContain("x2kqp");

    const page: string = await drawThePage({
      probe: readings.probe({ isGlobal: false }),
      routeAnswer: routeAnswer,
    });

    expect(page).toMatch(/Behind by 5\shours/);
    expect(page).toContain("OneUptime is not handing this probe its work");
    expect(page).toContain("Nothing on the probe needs to change");
    expect(page).not.toContain("PROBE_MONITORING_WORKERS");

    // OneUptime Health: the replicas to fix, and the probe how far behind.
    const findings: Array<InstallationHealthFinding> = healthFindings({
      refusals: refusals,
      probe: readings.probe({ isGlobal: true }),
    });

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.sentence;
      }),
    ).toEqual([
      expect.stringMatching(
        /^Since 2026-11-27 04:10 UTC, most of the probes' requests for work have been answered busy by oneuptime-app-7f9c5d8b4-x2kqp:1, oneuptime-app-7f9c5d8b4-hm2zs:1, which refused 5 probes their work/,
      ),
      expect.stringMatching(
        /^US is behind by 5 hours: since 2026-11-27 04:1\d UTC/,
      ),
    ]);
    expect(findings[1]!.fixSentence).toMatch(
      /^Nothing on the probe needs to change/,
    );

    // The restart, and four more looks.
    await runUntil(outage, RESTARTED_AT, minuteOf);
    outage.restart(0, "oneuptime-app-6c2d1a9f7-pq4vb:1");
    outage.restart(1, "oneuptime-app-6c2d1a9f7-wz8lm:1");
    await runUntil(outage, Date.parse("2026-11-27T16:45:00.000Z"), minuteOf);

    // The master admins: once as it began, naming both, and once as it ended.
    expect(
      job.told.map((told: Told): string => {
        return `${new Date(told.at).toISOString()} ${told.message.condition}`;
      }),
    ).toEqual([
      "2026-11-27T04:15:00.000Z failing",
      "2026-11-27T16:25:00.000Z working",
    ]);
    expect(job.told[0]!.text.body).toBe(
      "2 App replicas of oneuptime.com have answered most probe requests for work busy for 4 minutes: oneuptime-app-7f9c5d8b4-x2kqp:1 and oneuptime-app-7f9c5d8b4-hm2zs:1. They refused at least 5 probes their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard.",
    );

    // After the restart, the probes are handed their work again.
    expect(readings.state.checksLateSince).toBeNull();
  }, 600000);
});

describe("a replica that flaps for three hours", () => {
  test("refusing four minutes in six is told of once, and once more half an hour after it settles", async () => {
    jest.setSystemTime(Date.parse("2026-11-27T04:00:00.000Z"));

    const outage: SimulatedOutage = new SimulatedOutage({
      replicas: REPLICAS,
      probes: 5,
    });
    const job: MasterAdminsJob = new MasterAdminsJob();
    const flapping: SimulatedAppReplica = outage.replicas[0]!;
    const settlesAt: number = Date.parse("2026-11-27T07:00:00.000Z");

    await runUntil(
      outage,
      Date.parse("2026-11-27T08:30:00.000Z"),
      async (_minute: MinuteOfAnswers, minuteStart: number): Promise<void> => {
        const minuteOfCycle: number = Math.floor(minuteStart / MINUTE_MS) % 6;

        // The next minute's slots: lost for four minutes in six, until it settles.
        if (
          Date.now() < settlesAt &&
          minuteOfCycle === 5 &&
          !flapping.isRefusing()
        ) {
          await flapping.loseItsSlots();
        } else if (minuteOfCycle === 3 && flapping.isRefusing()) {
          flapping.getsItsSlotsBack();
        }

        if (Math.floor(Date.now() / MINUTE_MS) % 5 === 0) {
          job.look(await outage.readWorkRefusals());
        }
      },
    );

    expect(
      job.told.map((told: Told): ServerAlertCondition => {
        return told.message.condition;
      }),
    ).toEqual([ServerAlertCondition.Failing, ServerAlertCondition.Working]);
    expect(job.told[0]!.text.title).toBe(
      "An App replica of oneuptime.com is not handing probes their work",
    );
    // Told of the end half an hour or more after its last refusal.
    expect(job.told[1]!.at - settlesAt).toBeGreaterThanOrEqual(30 * MINUTE_MS);
  }, 600000);
});

describe("a probe that cannot keep up while the replicas hand out their work", () => {
  test("is still told to update it or let it check more at once, and nothing is said of the replicas", async () => {
    jest.setSystemTime(Date.parse("2026-11-27T04:00:00.000Z"));

    const outage: SimulatedOutage = new SimulatedOutage({
      replicas: REPLICAS,
      probes: 5,
    });
    const job: MasterAdminsJob = new MasterAdminsJob();

    await runUntil(
      outage,
      Date.parse("2026-11-27T04:30:00.000Z"),
      async (minute: MinuteOfAnswers): Promise<void> => {
        expect(minute.counts[ProbeAnswer.EmptyList]).toBe(0);

        if (Math.floor(Date.now() / MINUTE_MS) % 5 === 0) {
          job.look(await outage.readWorkRefusals());
        }
      },
    );

    // Its own checks run late: its round is longer than a minute.
    const probe: Probe = new Probe();
    probe._id = "22222222-2222-4222-8222-222222222222";
    probe.name = "US";
    probe.isGlobalProbe = true;
    probe.connectionStatus = ProbeConnectionStatus.Connected;
    probe.checksLateSince = new Date(Date.now() - 20 * MINUTE_MS);
    probe.checksLastLateAt = new Date(Date.now());
    probe.checksLastLateDueAt = new Date(Date.now() - 3 * MINUTE_MS);

    const routeAnswer: JSONObject = await askTheRoute(outage);

    expect(routeAnswer).toEqual({ isKnown: true, refusedSince: null });

    const page: string = await drawThePage({
      probe: probe,
      routeAnswer: routeAnswer,
    });

    expect(page).toContain(
      "raise PROBE_MONITORING_WORKERS on the probe and restart it",
    );
    expect(page).not.toContain("OneUptime is not handing this probe its work");

    const findings: Array<InstallationHealthFinding> = healthFindings({
      refusals: await outage.readWorkRefusals(),
      probe: probe,
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]!.sentence).toMatch(/^US is behind by 3 minutes/);
    expect(findings[0]!.fixSentence).toMatch(
      /GLOBAL_PROBE_1_MONITORING_WORKERS/,
    );
    expect(job.told).toEqual([]);
  }, 600000);
});
