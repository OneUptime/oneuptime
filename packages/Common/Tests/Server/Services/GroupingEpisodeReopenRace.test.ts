import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import AlertGroupingRuleService from "../../../Server/Services/AlertGroupingRuleService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentGroupingRuleService from "../../../Server/Services/IncidentGroupingRuleService";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
  EpisodeOpenState,
} from "../../../Server/Utils/Episode/EpisodeMembershipLock";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * A NEW INCIDENT (ALERT) THAT REOPENS OR JOINS AN EPISODE IS NEVER RESOLVED
 * WITH IT BY THE EPISODE'S AUTO-RESOLVE (#13294).
 *
 * The grouping engine reopened a resolved episode, then added the new
 * incident to it in a second step. IncidentEpisode:AutoResolve, running
 * between the two, found an open episode whose incidents were all resolved
 * and resolved it - and the episode's resolve moves every incident in it,
 * the new one included by then, to resolved: the incident was resolved
 * seconds after it was created, its monitor still failing. Or the episode
 * ended resolved with the new incident open in it.
 *
 * Now the engine reopens the episode and adds the incident holding the
 * episode's membership lock (EpisodeMembershipLock), and joins an open
 * episode only once it reads it open again under that lock; the jobs count
 * the members again, and resolve, holding the same lock
 * (EpisodeAutoResolve). These run the engines against an in-memory episode
 * and a lock that really excludes, with the job's resolve made to run in the
 * middle of the engine's steps:
 *
 *   - a reopen: the job, run while the episode is being reopened, waits,
 *     then finds the new member open and leaves the episode open;
 *   - a join: an episode the job resolved since the engine found it open is
 *     not joined - it is reopened, if the rule reopens episodes, or a new
 *     one is opened;
 *   - the episode read again under the lock: reopened another way already
 *     (joined, not reopened again), or deleted (a new episode is opened).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-5a7e-4abc-8def-000000000001",
);
const RECORD_ID: ObjectID = new ObjectID(
  "0193c0de-5a7e-4abc-8def-0000000000d1",
);
const RULE_ID: ObjectID = new ObjectID("0193c0de-5a7e-4abc-8def-0000000000c1");
const EPISODE_ID: ObjectID = new ObjectID(
  "0193c0de-5a7e-4abc-8def-0000000000e1",
);
const NEW_EPISODE_ID: ObjectID = new ObjectID(
  "0193c0de-5a7e-4abc-8def-0000000000e3",
);
const OLD_MEMBER_ID: string = "old-member";

type AnyFunction = (...args: Array<unknown>) => unknown;

interface GroupingResult {
  grouped: boolean;
  episodeId?: ObjectID;
  wasReopened?: boolean;
  isNewEpisode?: boolean;
}

interface Engine {
  name: string;
  lockKind: EpisodeMembershipLockKind;
  engine: Record<string, AnyFunction>;
  ruleService: unknown;
  episodeService: unknown;
  matchMethod: string;
  addMethod: string;
  newRecord: () => Incident | Alert;
  newRule: (reopenWindow: boolean) => IncidentGroupingRule | AlertGroupingRule;
  group: (record: Incident | Alert) => Promise<GroupingResult>;
}

const ENGINES: Array<Engine> = [
  {
    name: "an incident",
    lockKind: EpisodeMembershipLockKind.Incident,
    engine: IncidentGroupingEngineService as unknown as Record<
      string,
      AnyFunction
    >,
    ruleService: IncidentGroupingRuleService,
    episodeService: IncidentEpisodeService,
    matchMethod: "doesIncidentMatchRule",
    addMethod: "addIncidentToEpisode",
    newRecord: (): Incident => {
      const incident: Incident = new Incident();
      incident._id = RECORD_ID.toString();
      incident.projectId = PROJECT_ID;
      return incident;
    },
    newRule: (reopenWindow: boolean): IncidentGroupingRule => {
      const rule: IncidentGroupingRule = new IncidentGroupingRule();
      rule._id = RULE_ID.toString();
      rule.enableReopenWindow = reopenWindow;
      rule.reopenWindowMinutes = 30;
      return rule;
    },
    group: (record: Incident | Alert): Promise<GroupingResult> => {
      return IncidentGroupingEngineService.processIncident(
        record as Incident,
      ) as Promise<GroupingResult>;
    },
  },
  {
    name: "an alert",
    lockKind: EpisodeMembershipLockKind.Alert,
    engine: AlertGroupingEngineService as unknown as Record<
      string,
      AnyFunction
    >,
    ruleService: AlertGroupingRuleService,
    episodeService: AlertEpisodeService,
    matchMethod: "doesAlertMatchRule",
    addMethod: "addAlertToEpisode",
    newRecord: (): Alert => {
      const alert: Alert = new Alert();
      alert._id = RECORD_ID.toString();
      alert.projectId = PROJECT_ID;
      return alert;
    },
    newRule: (reopenWindow: boolean): AlertGroupingRule => {
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule._id = RULE_ID.toString();
      rule.enableReopenWindow = reopenWindow;
      rule.reopenWindowMinutes = 30;
      return rule;
    },
    group: (record: Incident | Alert): Promise<GroupingResult> => {
      return AlertGroupingEngineService.processAlert(
        record as Alert,
      ) as Promise<GroupingResult>;
    },
  },
];

/*
 * The episode, in memory: whether it is resolved (or gone), and its members,
 * each resolved or not.
 */
interface FakeEpisode {
  state: EpisodeOpenState;
  // Member id -> resolved.
  members: Map<string, boolean>;
}

let episode: FakeEpisode;
let events: Array<string>;
let newEpisodesOpened: number;

/*
 * A lock that really excludes, as Valkey's does: one holder at a time for
 * each namespace and key, the others waiting in turn.
 */
function useExclusiveLocks(): void {
  const tails: Map<string, Promise<void>> = new Map();

  jest.spyOn(Semaphore, "lock").mockImplementation((async (data: {
    key: string;
    namespace: string;
  }): Promise<SemaphoreMutex> => {
    const name: string = `${data.namespace}-${data.key}`;
    const before: Promise<void> = tails.get(name) || Promise.resolve();
    let giveBack: () => void = () => {};
    tails.set(
      name,
      new Promise<void>((resolve: () => void) => {
        giveBack = resolve;
      }),
    );
    await before;
    return { name, giveBack } as unknown as SemaphoreMutex;
  }) as never);

  jest.spyOn(Semaphore, "release").mockImplementation((async (
    mutex: SemaphoreMutex,
  ): Promise<void> => {
    (mutex as unknown as { giveBack: () => void }).giveBack();
  }) as never);
}

/*
 * The auto-resolve job's step, as EpisodeAutoResolve takes it: holding the
 * episode's membership lock, it counts the episode's unresolved members
 * and, with none, resolves the episode - and the episode's resolve moves
 * every member in it to resolved, as its state timeline's cascade does.
 */
function runAutoResolve(engine: Engine): Promise<void> {
  return EpisodeMembershipLock.run({
    kind: engine.lockKind,
    episodeId: EPISODE_ID,
    work: async (): Promise<void> => {
      if (episode.state !== EpisodeOpenState.Open) {
        events.push("job: episode not open");
        return;
      }

      const unresolved: number = [...episode.members.values()].filter(
        (resolved: boolean) => {
          return !resolved;
        },
      ).length;

      if (unresolved > 0) {
        events.push(`job: ${unresolved} unresolved, left open`);
        return;
      }

      events.push("job: resolved the episode");
      episode.state = EpisodeOpenState.Resolved;

      for (const member of episode.members.keys()) {
        episode.members.set(member, true);
      }
    },
  });
}

function stubEngine(
  engine: Engine,
  setup: {
    reopenWindow: boolean;
    // Called when the engine looks for an open episode, before it returns.
    onFindOpen?: () => Promise<void>;
    // Called while the engine reopens the episode.
    onReopen?: () => void;
  },
): void {
  jest
    .spyOn(IncidentEpisodeMemberService, "findHoldingEpisodeId")
    .mockResolvedValue(null);
  jest
    .spyOn(AlertEpisodeMemberService, "findHoldingEpisodeId")
    .mockResolvedValue(null);
  jest
    .spyOn(engine.ruleService as Record<string, AnyFunction>, "findBy")
    .mockResolvedValue([engine.newRule(setup.reopenWindow)] as never);
  jest
    .spyOn(engine.engine, engine.matchMethod)
    .mockResolvedValue(true as never);
  jest
    .spyOn(engine.engine, "buildGroupingKey")
    .mockResolvedValue("checkout" as never);

  jest
    .spyOn(engine.engine, "findMatchingActiveEpisode")
    .mockImplementation((async () => {
      const found: boolean = episode.state === EpisodeOpenState.Open;
      if (setup.onFindOpen) {
        await setup.onFindOpen();
      }
      return found ? { id: EPISODE_ID } : null;
    }) as never);
  jest
    .spyOn(engine.engine, "findRecentlyResolvedEpisode")
    .mockImplementation((async () => {
      return episode.state === EpisodeOpenState.Resolved
        ? { id: EPISODE_ID }
        : null;
    }) as never);
  jest
    .spyOn(engine.engine, "readEpisodeOpenState")
    .mockImplementation((async () => {
      events.push(`engine: read episode ${episode.state}`);
      return episode.state;
    }) as never);
  jest
    .spyOn(engine.engine, "createNewEpisode")
    .mockImplementation((async () => {
      newEpisodesOpened++;
      events.push("engine: opened a new episode");
      return { id: NEW_EPISODE_ID };
    }) as never);
  jest.spyOn(engine.engine, engine.addMethod).mockImplementation((async (
    _record: unknown,
    episodeId: unknown,
  ): Promise<boolean> => {
    events.push(`engine: added to ${String(episodeId)}`);
    if (String(episodeId) === EPISODE_ID.toString()) {
      episode.members.set(RECORD_ID.toString(), false);
    }
    // It joined: the rule put it in the episode (#13596).
    return true;
  }) as never);
  jest
    .spyOn(
      engine.episodeService as Record<string, AnyFunction>,
      "reopenEpisode",
    )
    .mockImplementation((async () => {
      events.push("engine: reopened the episode");
      episode.state = EpisodeOpenState.Open;
      if (setup.onReopen) {
        setup.onReopen();
      }
      // The reopen's own steps take a moment: the job tries meanwhile.
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 20);
      });
    }) as never);
}

beforeEach(() => {
  episode = {
    state: EpisodeOpenState.Resolved,
    members: new Map([[OLD_MEMBER_ID, true]]),
  };
  events = [];
  newEpisodesOpened = 0;
  useExclusiveLocks();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(ENGINES)("$name that reopens an episode", (engine: Engine) => {
  test("the auto-resolve job, run while the episode is being reopened, waits and leaves the new member open (#13294)", async () => {
    const jobs: Array<Promise<void>> = [];

    stubEngine(engine, {
      reopenWindow: true,
      onReopen: () => {
        // The job reads the episode open, its old members all resolved.
        jobs.push(runAutoResolve(engine));
      },
    });

    const result: GroupingResult = await engine.group(engine.newRecord());
    await Promise.all(jobs);

    expect(result.grouped).toBe(true);
    expect(String(result.episodeId)).toBe(EPISODE_ID.toString());
    expect(result.wasReopened).toBe(true);

    // The new member is open, and so is the episode that holds it.
    expect(episode.members.get(RECORD_ID.toString())).toBe(false);
    expect(episode.state).toBe(EpisodeOpenState.Open);

    /*
     * The job ran only once the member was in: never in between. The member
     * goes in first, and the episode is reopened once it is in (#13596).
     */
    expect(events).toEqual([
      "engine: read episode resolved",
      `engine: added to ${EPISODE_ID.toString()}`,
      "engine: reopened the episode",
      "job: 1 unresolved, left open",
    ]);
  });

  test("REGRESSION: its add refused - the record put in another episode meanwhile - reopens nothing, and the episode stays resolved (#13596)", async () => {
    stubEngine(engine, { reopenWindow: true });

    jest.spyOn(engine.engine, engine.addMethod).mockImplementation((async (
      _record: unknown,
      episodeId: unknown,
    ): Promise<boolean> => {
      events.push(`engine: refused by ${String(episodeId)}`);
      return false;
    }) as never);

    const result: GroupingResult = await engine.group(engine.newRecord());

    expect(result.grouped).toBe(false);
    expect(episode.state).toBe(EpisodeOpenState.Resolved);
    expect(
      (engine.episodeService as Record<string, AnyFunction>)["reopenEpisode"],
    ).not.toHaveBeenCalled();
    expect(events).toEqual([
      "engine: read episode resolved",
      `engine: refused by ${EPISODE_ID.toString()}`,
    ]);
  });

  test("an episode reopened another way since it was found is joined, not reopened again", async () => {
    stubEngine(engine, { reopenWindow: true });

    // Found resolved, then reopened (by someone) before the engine's lock.
    jest
      .spyOn(engine.engine, "readEpisodeOpenState")
      .mockImplementation((async () => {
        episode.state = EpisodeOpenState.Open;
        return EpisodeOpenState.Open;
      }) as never);

    const result: GroupingResult = await engine.group(engine.newRecord());

    expect(result.grouped).toBe(true);
    expect(String(result.episodeId)).toBe(EPISODE_ID.toString());
    expect(result.wasReopened).toBe(false);
    expect(
      (engine.episodeService as Record<string, AnyFunction>)["reopenEpisode"],
    ).not.toHaveBeenCalled();
    expect(episode.members.get(RECORD_ID.toString())).toBe(false);
  });

  test("an episode deleted since it was found is neither reopened nor joined: a new one is opened", async () => {
    stubEngine(engine, { reopenWindow: true });

    jest
      .spyOn(engine.engine, "readEpisodeOpenState")
      .mockResolvedValue(EpisodeOpenState.Missing as never);

    const result: GroupingResult = await engine.group(engine.newRecord());

    expect(result.grouped).toBe(true);
    expect(String(result.episodeId)).toBe(NEW_EPISODE_ID.toString());
    expect(result.isNewEpisode).toBe(true);
    expect(newEpisodesOpened).toBe(1);
    expect(
      (engine.episodeService as Record<string, AnyFunction>)["reopenEpisode"],
    ).not.toHaveBeenCalled();
    expect(episode.members.has(RECORD_ID.toString())).toBe(false);
  });
});

describe.each(ENGINES)("$name that joins an open episode", (engine: Engine) => {
  beforeEach(() => {
    // Open, its old members all resolved: the job is about to resolve it.
    episode.state = EpisodeOpenState.Open;
  });

  test("joins it, and the job that runs after leaves it open with the new member", async () => {
    stubEngine(engine, { reopenWindow: false });

    const result: GroupingResult = await engine.group(engine.newRecord());
    await runAutoResolve(engine);

    expect(result.grouped).toBe(true);
    expect(String(result.episodeId)).toBe(EPISODE_ID.toString());
    expect(result.isNewEpisode).toBe(false);
    expect(episode.members.get(RECORD_ID.toString())).toBe(false);
    expect(episode.state).toBe(EpisodeOpenState.Open);
    expect(events).toEqual([
      "engine: read episode open",
      `engine: added to ${EPISODE_ID.toString()}`,
      "job: 1 unresolved, left open",
    ]);
  });

  test("an episode the job resolved since it was found open is not joined: the rule reopens it, with the new member in it", async () => {
    stubEngine(engine, {
      reopenWindow: true,
      // The job resolves the episode after the engine found it open.
      onFindOpen: async () => {
        await runAutoResolve(engine);
      },
    });

    const result: GroupingResult = await engine.group(engine.newRecord());

    expect(result.grouped).toBe(true);
    expect(String(result.episodeId)).toBe(EPISODE_ID.toString());
    expect(result.wasReopened).toBe(true);
    expect(episode.members.get(RECORD_ID.toString())).toBe(false);
    expect(episode.state).toBe(EpisodeOpenState.Open);
    expect(events).toEqual([
      "job: resolved the episode",
      "engine: read episode resolved",
      "engine: read episode resolved",
      `engine: added to ${EPISODE_ID.toString()}`,
      "engine: reopened the episode",
    ]);
  });

  test("an episode the job resolved since it was found open, of a rule that does not reopen episodes, is left resolved: a new episode is opened", async () => {
    stubEngine(engine, {
      reopenWindow: false,
      onFindOpen: async () => {
        await runAutoResolve(engine);
      },
    });

    const result: GroupingResult = await engine.group(engine.newRecord());

    expect(result.grouped).toBe(true);
    expect(String(result.episodeId)).toBe(NEW_EPISODE_ID.toString());
    expect(result.isNewEpisode).toBe(true);
    // Never added to the resolved episode, to sit open in it.
    expect(episode.members.has(RECORD_ID.toString())).toBe(false);
    expect(episode.state).toBe(EpisodeOpenState.Resolved);
    expect(events).toEqual([
      "job: resolved the episode",
      "engine: read episode resolved",
      "engine: opened a new episode",
      `engine: added to ${NEW_EPISODE_ID.toString()}`,
    ]);
  });

  test("a job that holds the episode's lock as the engine joins makes the engine wait: never a member added mid-resolve", async () => {
    let jobMayEnd: () => void = () => {};
    const jobGate: Promise<void> = new Promise<void>((resolve: () => void) => {
      jobMayEnd = resolve;
    });

    // The job holds the lock, part way through its resolve.
    const job: Promise<void> = EpisodeMembershipLock.run({
      kind: engine.lockKind,
      episodeId: EPISODE_ID,
      work: async (): Promise<void> => {
        events.push("job: counted 0 unresolved");
        await jobGate;
        episode.state = EpisodeOpenState.Resolved;
        events.push("job: resolved the episode");
      },
    });

    stubEngine(engine, { reopenWindow: false });

    const grouping: Promise<GroupingResult> = engine.group(engine.newRecord());

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });
    // The engine found the episode open, and waits for the job's lock.
    expect(events).toEqual(["job: counted 0 unresolved"]);

    jobMayEnd();
    await job;
    const result: GroupingResult = await grouping;

    expect(episode.members.has(RECORD_ID.toString())).toBe(false);
    expect(String(result.episodeId)).toBe(NEW_EPISODE_ID.toString());
  });
});
