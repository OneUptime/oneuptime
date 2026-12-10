import Semaphore from "../../../Server/Infrastructure/Semaphore";
import InMemoryLocks from "../TestingUtils/InMemoryLocks";
import readEpisodesAgainAsFound from "../TestingUtils/EpisodeReadAgainAsFound";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import AlertGroupingRuleService from "../../../Server/Services/AlertGroupingRuleService";
import IncidentEpisodeMemberService, {
  INCIDENT_ALREADY_IN_EPISODE_MESSAGE,
} from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentGroupingRuleService from "../../../Server/Services/IncidentGroupingRuleService";
import { RecordInAnotherEpisodeException } from "../../../Server/Utils/Episode/EpisodeSingleMembershipCheck";
import { EpisodeOpenState } from "../../../Server/Utils/Episode/EpisodeMembershipLock";
import EpisodeMembersAddedPost from "../../../Server/Utils/Episode/EpisodeMembersAddedPost";
import OnCallPoliciesStart, {
  OnCallPoliciesStarted,
  OnCallPoliciesStartRecord,
} from "../../../Server/Utils/OnCall/OnCallPoliciesStart";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import FindOneBy from "../../../Server/Types/Database/FindOneBy";
import FindOneByID from "../../../Server/Types/Database/FindOneByID";
import Alert from "../../../Models/DatabaseModels/Alert";
import { AlertEpisodeMemberAddedBy } from "../../../Models/DatabaseModels/AlertEpisodeMember";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember, {
  IncidentEpisodeMemberAddedBy,
} from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import logger from "../../../Server/Utils/Logger";
import ObjectID from "../../../Types/ObjectID";
import { StartingStage } from "../../../Utils/StartingStage";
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
 * THE GROUPING RULES AND ONE EPISODE PER RECORD (EpisodeSingleMembership).
 *
 * A grouping rule groups a new incident (or alert) as it is created, and
 * never one that already names an episode. Between its creation and its
 * grouping, though, a workflow or a person can put it in an episode. In a
 * project that allows a record in only one episode, the rule then leaves it
 * where it is: the engine asks, under its rule's lock and before it looks
 * for an episode, whether one holds the record - so no episode is reopened,
 * and none is opened (with its on-call policies paging people), for a
 * record that could not join it. And should the record still be put in
 * another episode between that question and the add, the member's create
 * refuses it (RecordInAnotherEpisodeException), which the engine takes as
 * it takes "already a member": the record stays where it is, and the rule
 * groups it into none - the episode it found is left as it was (#13596).
 *
 * The engines' own reads and writes are stand-ins; the decisions are
 * theirs.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0194e9a1-6a0e-4b00-8000-000000000001",
);
const RECORD_ID: ObjectID = new ObjectID(
  "0194e9a1-6a0e-4b00-8000-0000000000d1",
);
const RULE_ID: ObjectID = new ObjectID("0194e9a1-6a0e-4b00-8000-0000000000c1");
const HOLDING_EPISODE_ID: ObjectID = new ObjectID(
  "0194e9a1-6a0e-4b00-8000-0000000000e9",
);
const OPEN_EPISODE_ID: ObjectID = new ObjectID(
  "0194e9a1-6a0e-4b00-8000-0000000000e1",
);
const RESOLVED_EPISODE_ID: ObjectID = new ObjectID(
  "0194e9a1-6a0e-4b00-8000-0000000000e2",
);
const NEW_EPISODE_ID: ObjectID = new ObjectID(
  "0194e9a1-6a0e-4b00-8000-0000000000e3",
);

type AnyFunction = (...args: Array<unknown>) => unknown;

interface Engine {
  name: string;
  engine: Record<string, AnyFunction>;
  memberService: Record<string, AnyFunction>;
  ruleService: unknown;
  episodeService: unknown;
  matchMethod: string;
  addMethod: string;
  recordIdKey: "incidentId" | "alertId";
  addedByRule: string;
  /*
   * What its add answers for a record that stays where it is: false - its
   * rule did not put the record there, so it groups it into none, and
   * leaves the episode as it was (#13554, #13596).
   */
  addRefused: boolean;
  newRecord: () => Incident | Alert;
  newRule: () => IncidentGroupingRule | AlertGroupingRule;
  group: (
    record: Incident | Alert,
  ) => Promise<{ grouped: boolean; episodeId?: ObjectID }>;
}

const ENGINES: Array<Engine> = [
  {
    name: "incident",
    engine: IncidentGroupingEngineService as unknown as Record<
      string,
      AnyFunction
    >,
    memberService: IncidentEpisodeMemberService as unknown as Record<
      string,
      AnyFunction
    >,
    ruleService: IncidentGroupingRuleService,
    episodeService: IncidentEpisodeService,
    matchMethod: "doesIncidentMatchRule",
    addMethod: "addIncidentToEpisode",
    recordIdKey: "incidentId",
    addedByRule: IncidentEpisodeMemberAddedBy.Rule,
    addRefused: false,
    newRecord: (): Incident => {
      const incident: Incident = new Incident();
      incident._id = RECORD_ID.toString();
      incident.projectId = PROJECT_ID;
      return incident;
    },
    newRule: (): IncidentGroupingRule => {
      const rule: IncidentGroupingRule = new IncidentGroupingRule();
      rule._id = RULE_ID.toString();
      rule.enableReopenWindow = true;
      rule.reopenWindowMinutes = 30;
      return rule;
    },
    group: (
      record: Incident | Alert,
    ): Promise<{ grouped: boolean; episodeId?: ObjectID }> => {
      return IncidentGroupingEngineService.processIncident(record as Incident);
    },
  },
  {
    name: "alert",
    engine: AlertGroupingEngineService as unknown as Record<
      string,
      AnyFunction
    >,
    memberService: AlertEpisodeMemberService as unknown as Record<
      string,
      AnyFunction
    >,
    ruleService: AlertGroupingRuleService,
    episodeService: AlertEpisodeService,
    matchMethod: "doesAlertMatchRule",
    addMethod: "addAlertToEpisode",
    recordIdKey: "alertId",
    addedByRule: AlertEpisodeMemberAddedBy.Rule,
    addRefused: false,
    newRecord: (): Alert => {
      const alert: Alert = new Alert();
      alert._id = RECORD_ID.toString();
      alert.projectId = PROJECT_ID;
      return alert;
    },
    newRule: (): AlertGroupingRule => {
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule._id = RULE_ID.toString();
      rule.enableReopenWindow = true;
      rule.reopenWindowMinutes = 30;
      return rule;
    },
    group: (
      record: Incident | Alert,
    ): Promise<{ grouped: boolean; episodeId?: ObjectID }> => {
      return AlertGroupingEngineService.processAlert(record as Alert);
    },
  },
];

// The order things happened in, as the stand-ins saw them.
let steps: Array<string>;

/*
 * The project has one rule. `episodes` says whether an episode of it is
 * open, recently resolved, both or neither; `holding` which episode holds
 * the record - null when none does, or when the project allows several.
 */
function stubEngine(
  engine: Engine,
  data: {
    matches?: boolean;
    holding: ObjectID | null;
    episodes: { open: boolean; recentlyResolved: boolean };
  },
): void {
  readEpisodesAgainAsFound(engine.engine);
  jest
    .spyOn(engine.ruleService as Record<string, AnyFunction>, "findBy")
    .mockResolvedValue([engine.newRule()] as never);
  jest
    .spyOn(engine.engine, engine.matchMethod)
    .mockResolvedValue((data.matches !== false) as never);
  jest
    .spyOn(engine.engine, "buildGroupingKey")
    .mockResolvedValue("checkout" as never);
  jest.spyOn(Semaphore, "lock").mockImplementation((async () => {
    steps.push("lock");
    return { key: "checkout" };
  }) as never);
  jest.spyOn(Semaphore, "release").mockImplementation((async () => {
    steps.push("release");
  }) as never);

  jest
    .spyOn(engine.memberService, "findHoldingEpisodeId")
    .mockImplementation((async () => {
      steps.push("holding");
      return data.holding;
    }) as never);

  jest
    .spyOn(engine.engine, "findMatchingActiveEpisode")
    .mockImplementation((async () => {
      steps.push("find open");
      return data.episodes.open ? { id: OPEN_EPISODE_ID } : null;
    }) as never);
  jest
    .spyOn(engine.engine, "findRecentlyResolvedEpisode")
    .mockImplementation((async () => {
      steps.push("find resolved");
      return data.episodes.recentlyResolved
        ? { id: RESOLVED_EPISODE_ID }
        : null;
    }) as never);
  jest
    .spyOn(engine.engine, "createNewEpisode")
    .mockImplementation((async () => {
      steps.push("open");
      return { id: NEW_EPISODE_ID };
    }) as never);
  jest.spyOn(engine.engine, engine.addMethod).mockImplementation((async (
    _record: unknown,
    episodeId: unknown,
  ): Promise<boolean> => {
    steps.push(`join ${String(episodeId)}`);
    // It joined: the rule put it in the episode (#13596).
    return true;
  }) as never);
  jest
    .spyOn(
      engine.episodeService as Record<string, AnyFunction>,
      "reopenEpisode",
    )
    .mockImplementation((async () => {
      steps.push("reopen");
    }) as never);
  jest
    .spyOn(
      engine.episodeService as Record<string, AnyFunction>,
      "updateEpisodeSeverity",
    )
    .mockResolvedValue(undefined as never);
}

beforeEach(() => {
  steps = [];
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(ENGINES)("the $name grouping engine", (engine: Engine) => {
  test("a record an episode holds already is left in it: nothing is found, reopened or opened for it", async () => {
    stubEngine(engine, {
      holding: HOLDING_EPISODE_ID,
      episodes: { open: true, recentlyResolved: true },
    });

    const result: { grouped: boolean; episodeId?: ObjectID } =
      await engine.group(engine.newRecord());

    expect(result.grouped).toBe(true);
    expect(String(result.episodeId)).toBe(HOLDING_EPISODE_ID.toString());
    // Asked under the rule's lock, which is let go again.
    expect(steps).toEqual(["lock", "holding", "release"]);
  });

  test("it asks about the record itself, in its own project", async () => {
    stubEngine(engine, {
      holding: HOLDING_EPISODE_ID,
      episodes: { open: true, recentlyResolved: false },
    });

    await engine.group(engine.newRecord());

    const asked: Record<string, unknown> = jest.mocked(
      engine.memberService["findHoldingEpisodeId"]!,
    ).mock.calls[0]![0] as Record<string, unknown>;

    expect(String(asked["projectId"])).toBe(PROJECT_ID.toString());
    expect(String(asked[engine.recordIdKey])).toBe(RECORD_ID.toString());
  });

  test("a record no episode holds joins its rule's open episode, as before", async () => {
    stubEngine(engine, {
      holding: null,
      episodes: { open: true, recentlyResolved: true },
    });

    const result: { grouped: boolean; episodeId?: ObjectID } =
      await engine.group(engine.newRecord());

    expect(String(result.episodeId)).toBe(OPEN_EPISODE_ID.toString());
    expect(steps).toEqual([
      "lock",
      "holding",
      "find open",
      // The episode's membership lock, held to join it (#13294).
      "lock",
      `join ${OPEN_EPISODE_ID.toString()}`,
      "release",
      "release",
    ]);
  });

  test("a record no episode holds reopens a recently resolved episode, as before", async () => {
    stubEngine(engine, {
      holding: null,
      episodes: { open: false, recentlyResolved: true },
    });

    await engine.group(engine.newRecord());

    expect(steps).toContain("reopen");
    expect(steps).toContain(`join ${RESOLVED_EPISODE_ID.toString()}`);
  });

  test("a record no episode holds opens a new episode, as before", async () => {
    stubEngine(engine, {
      holding: null,
      episodes: { open: false, recentlyResolved: false },
    });

    const result: { grouped: boolean; episodeId?: ObjectID } =
      await engine.group(engine.newRecord());

    expect(String(result.episodeId)).toBe(NEW_EPISODE_ID.toString());
    expect(steps).toContain("open");
  });

  test("a record no rule matches is not asked about at all", async () => {
    stubEngine(engine, {
      matches: false,
      holding: HOLDING_EPISODE_ID,
      episodes: { open: true, recentlyResolved: true },
    });

    const result: { grouped: boolean } = await engine.group(engine.newRecord());

    expect(result.grouped).toBe(false);
    expect(steps).toEqual([]);
  });
});

describe.each(ENGINES)(
  "the $name grouping engine adding a record to an episode",
  (engine: Engine) => {
    function addToEpisode(): Promise<unknown> {
      return (
        engine.engine[engine.addMethod] as unknown as (
          ...args: Array<unknown>
        ) => Promise<unknown>
      ).call(
        engine.engine,
        engine.newRecord(),
        OPEN_EPISODE_ID,
        engine.addedByRule,
        RULE_ID,
      );
    }

    test("one put in another episode a moment ago stays there: no error", async () => {
      jest
        .spyOn(engine.memberService, "create")
        .mockRejectedValue(
          new RecordInAnotherEpisodeException("in another episode") as never,
        );

      await expect(addToEpisode()).resolves.toBe(engine.addRefused);
    });

    test("one in the episode already stays as it is: no error, as before", async () => {
      jest
        .spyOn(engine.memberService, "create")
        .mockRejectedValue(
          new Error("Incident is already a member of this episode") as never,
        );

      await expect(addToEpisode()).resolves.toBe(engine.addRefused);
    });

    test("any other failure is still a failure", async () => {
      jest
        .spyOn(engine.memberService, "create")
        .mockRejectedValue(new Error("database hiccup") as never);

      await expect(addToEpisode()).rejects.toThrow("database hiccup");
    });

    test("the member is the rule's, made as OneUptime", async () => {
      jest.spyOn(engine.memberService, "create").mockResolvedValue({} as never);

      await addToEpisode();

      const createBy: Record<string, unknown> = jest.mocked(
        engine.memberService["create"]!,
      ).mock.calls[0]![0] as Record<string, unknown>;
      const data: Record<string, unknown> = createBy["data"] as Record<
        string,
        unknown
      >;

      expect(createBy["props"]).toEqual({ isRoot: true });
      expect(data["addedBy"]).toBe(engine.addedByRule);
      expect(String(data[engine.recordIdKey])).toBe(RECORD_ID.toString());
    });
  },
);

/*
 * THE INCIDENT GROUPING ENGINE GROUPS AN INCIDENT ONLY WHEN IT PUTS THE
 * INCIDENT IN THE EPISODE ITSELF (#13596).
 *
 * Grouping puts an incident in the episode its rule finds for it: the
 * rule's open episode, its resolved one reopened, or a new one, opened with
 * the incidents that waited for it or alone. The incident's add can be
 * refused: it is in that episode already, put there by a person, an API key
 * or a workflow, or, in a project that allows an incident in only one
 * episode, in another. The rule grouped it into none then (grouped: false),
 * and changes nothing for it: the episode is not raised to its severity, a
 * resolved one is not reopened, and a new one no incident joined is taken
 * out again before its create's paging reads it - which waits for the rule,
 * holding the episode's membership lock - so no empty episode is left, and
 * none pages its on-call policies. One that holds an incident pages.
 *
 * The alert engine's, with its flapping and its rule's notifications, is in
 * AlertGroupingFlappingAndSuppression.test.ts.
 */
describe("the incident grouping engine, its add refused (#13596)", () => {
  const WAITING_INCIDENT_ID: ObjectID = new ObjectID(
    "0194e9a1-6a0e-4b00-8000-0000000000d2",
  );
  // An incident in the rule's episode before this one.
  const EARLIER_INCIDENT_ID: ObjectID = new ObjectID(
    "0194e9a1-6a0e-4b00-8000-0000000000d3",
  );
  const SEVERITY_ID: ObjectID = new ObjectID(
    "0194e9a1-6a0e-4b00-8000-0000000000f1",
  );
  const POLICY_ID: ObjectID = new ObjectID(
    "0194e9a1-6a0e-4b00-8000-0000000000f2",
  );
  // Where a stand-in stops an episode's paging, once it was claimed.
  const STOPPED_AT_ITS_PAGES: string = "Stopped at its pages";

  const engine: Record<string, AnyFunction> =
    IncidentGroupingEngineService as unknown as Record<string, AnyFunction>;

  type EpisodeFound =
    | "its open episode"
    | "its resolved episode, reopened"
    | "a new episode"
    | "a new episode, with the incidents that waited for one";

  /*
   * What the member's create answers for the incident. "fails" is not a
   * refusal: the add throws - the database, say (#13596).
   */
  type AddAnswer =
    | "added"
    | "in that episode already"
    | "in another episode"
    | "fails";

  // The error an add that fails throws.
  const ADD_FAILURE: string = "The database is gone";

  const WAITED: EpisodeFound =
    "a new episode, with the incidents that waited for one";

  // What grouping did, and what it left behind.
  interface Outcome {
    // The rule grouped the incident (GroupingResult.grouped).
    grouped: boolean;
    // The episode raised to the incident's severity.
    severityRaised: boolean;
    // The resolved episode reopened.
    reopened: boolean;
    // Episodes left with no incident in them.
    emptyEpisodesLeft: number;
    // Episodes grouping opened whose on-call policies paged.
    episodesPaged: number;
  }

  // The rule put the incident in the episode it found, which took it as ever.
  const JOINED: Outcome = {
    grouped: true,
    severityRaised: true,
    reopened: false,
    emptyEpisodesLeft: 0,
    episodesPaged: 0,
  };

  // Its add refused: the rule grouped it into none, and changed nothing.
  const LEFT_AS_IT_WAS: Outcome = {
    grouped: false,
    severityRaised: false,
    reopened: false,
    emptyEpisodesLeft: 0,
    episodesPaged: 0,
  };

  interface GroupingCase {
    found: EpisodeFound;
    answer: AddAnswer;
    expected: Outcome;
  }

  const CASES: Array<GroupingCase> = [
    { found: "its open episode", answer: "added", expected: JOINED },
    {
      found: "its open episode",
      answer: "in that episode already",
      expected: LEFT_AS_IT_WAS,
    },
    {
      found: "its open episode",
      answer: "in another episode",
      expected: LEFT_AS_IT_WAS,
    },
    {
      found: "its resolved episode, reopened",
      answer: "added",
      expected: { ...JOINED, reopened: true },
    },
    // Left resolved: the rule did not put the incident in it.
    {
      found: "its resolved episode, reopened",
      answer: "in that episode already",
      expected: LEFT_AS_IT_WAS,
    },
    {
      found: "its resolved episode, reopened",
      answer: "in another episode",
      expected: LEFT_AS_IT_WAS,
    },
    // Opened for it alone, with its severity: nothing to raise.
    {
      found: "a new episode",
      answer: "added",
      expected: { ...JOINED, severityRaised: false, episodesPaged: 1 },
    },
    // Put in it by hand the moment it was opened: it holds the incident.
    {
      found: "a new episode",
      answer: "in that episode already",
      expected: { ...LEFT_AS_IT_WAS, episodesPaged: 1 },
    },
    // No incident joined it: taken out again, and it never paged.
    {
      found: "a new episode",
      answer: "in another episode",
      expected: LEFT_AS_IT_WAS,
    },
    {
      found: WAITED,
      answer: "added",
      expected: { ...JOINED, episodesPaged: 1 },
    },
    // The incidents that waited are in it: it pages.
    {
      found: WAITED,
      answer: "in that episode already",
      expected: { ...LEFT_AS_IT_WAS, episodesPaged: 1 },
    },
    {
      found: WAITED,
      answer: "in another episode",
      expected: { ...LEFT_AS_IT_WAS, episodesPaged: 1 },
    },
  ];

  // An episode as the stand-in database holds it.
  interface StoredEpisode {
    incidentIds: Set<string>;
    isResolved: boolean;
  }

  // The project's episodes, by id.
  let episodes: Map<string, StoredEpisode> = new Map();
  // The episodes whose on-call policies paged: their start was claimed.
  let pagedEpisodeIds: Array<string> = [];
  // The paging of each episode opened, as its create's chain runs it.
  let pagings: Array<Promise<void>> = [];

  function store(
    episodeId: ObjectID,
    data: { incidentIds: Array<ObjectID>; isResolved: boolean },
  ): void {
    episodes.set(episodeId.toString(), {
      incidentIds: new Set<string>(
        data.incidentIds.map((incidentId: ObjectID): string => {
          return incidentId.toString();
        }),
      ),
      isResolved: data.isResolved,
    });
  }

  function incidentToGroup(): Incident {
    const incident: Incident = new Incident(RECORD_ID);
    incident.projectId = PROJECT_ID;
    incident.incidentSeverityId = SEVERITY_ID;
    return incident;
  }

  /*
   * A new episode's on-call policies, paged as its create's chain pages
   * them, beside the rule that opened it: nothing waits for it. Stopped once
   * their start is claimed (below).
   */
  function pageAsItsCreateDoes(episodeId: ObjectID): Promise<void> {
    const episode: IncidentEpisode = new IncidentEpisode(episodeId);
    episode.projectId = PROJECT_ID;
    episode.incidentGroupingRuleId = RULE_ID;

    return (
      IncidentEpisodeService as unknown as {
        executeEpisodeOnCallDutyPoliciesAsync: (
          episode: IncidentEpisode,
          stage: StartingStage,
        ) => Promise<void>;
      }
    )
      .executeEpisodeOnCallDutyPoliciesAsync(episode, StartingStage.Open)
      .catch((error: Error): void => {
        expect(error.message).toBe(STOPPED_AT_ITS_PAGES);
      });
  }

  /*
   * The engine, its reads and writes stood in by a database in memory, with
   * locks that exclude as Valkey's do. The project's one rule matches every
   * incident and reopens episodes; no episode holds the incident as
   * grouping starts, and the episode its rule finds is `found`. The
   * member's create answers as its hook does - for this incident, `answer`
   * - and a new episode's on-call policies page, as its create's chain
   * pages them, beside the rule that opened it.
   */
  function standInEngine(found: EpisodeFound, answer: AddAnswer): void {
    episodes = new Map();
    pagedEpisodeIds = [];
    pagings = [];

    new InMemoryLocks().install();

    const rule: IncidentGroupingRule = new IncidentGroupingRule(RULE_ID);
    rule.enableReopenWindow = true;
    rule.reopenWindowMinutes = 30;

    if (found === WAITED) {
      rule.enableMinimumIncidentCount = true;
      rule.minimumIncidentCount = 2;
    }

    // The rule's own episode, open or resolved a moment ago.
    if (
      found === "its open episode" ||
      found === "its resolved episode, reopened"
    ) {
      store(OPEN_EPISODE_ID, {
        incidentIds:
          answer === "in that episode already"
            ? [EARLIER_INCIDENT_ID, RECORD_ID]
            : [EARLIER_INCIDENT_ID],
        isResolved: found === "its resolved episode, reopened",
      });
    }

    // Put in another episode as grouping went on.
    if (answer === "in another episode") {
      store(HOLDING_EPISODE_ID, {
        incidentIds: [RECORD_ID],
        isResolved: false,
      });
    }

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([rule] as never);
    jest
      .spyOn(engine, "doesIncidentMatchRule")
      .mockResolvedValue(true as never);
    jest
      .spyOn(engine, "buildGroupingKey")
      .mockResolvedValue("checkout" as never);
    jest
      .spyOn(IncidentEpisodeMemberService, "findHoldingEpisodeId")
      .mockResolvedValue(null);
    jest
      .spyOn(engine, "findMatchingActiveEpisode")
      .mockResolvedValue(
        (found === "its open episode"
          ? new IncidentEpisode(OPEN_EPISODE_ID)
          : null) as never,
      );
    jest
      .spyOn(engine, "findRecentlyResolvedEpisode")
      .mockResolvedValue(
        (found === "its resolved episode, reopened"
          ? new IncidentEpisode(OPEN_EPISODE_ID)
          : null) as never,
      );
    jest.spyOn(engine, "readEpisodeOpenState").mockImplementation((async (
      _projectId: ObjectID,
      episodeId: ObjectID,
    ): Promise<EpisodeOpenState> => {
      const episode: StoredEpisode | undefined = episodes.get(
        episodeId.toString(),
      );

      if (!episode) {
        return EpisodeOpenState.Missing;
      }

      return episode.isResolved
        ? EpisodeOpenState.Resolved
        : EpisodeOpenState.Open;
    }) as never);
    jest
      .spyOn(IncidentEpisodeService, "reopenEpisode")
      .mockImplementation(async (episodeId: ObjectID): Promise<void> => {
        episodes.get(episodeId.toString())!.isResolved = false;
      });
    jest
      .spyOn(IncidentEpisodeService, "updateEpisodeSeverity")
      .mockResolvedValue(undefined);
    jest
      .spyOn(IncidentEpisodeMemberService, "updateEpisodeAfterAddingTogether")
      .mockResolvedValue(undefined);
    jest.spyOn(EpisodeMembersAddedPost, "queue").mockResolvedValue(true);
    jest
      .spyOn(engine, "findIncidentsWaitingForEpisode")
      .mockImplementation((async (): Promise<Array<Incident>> => {
        if (found !== WAITED) {
          return [];
        }

        const waiting: Incident = new Incident(WAITING_INCIDENT_ID);
        waiting.projectId = PROJECT_ID;
        return [waiting];
      }) as never);
    jest.spyOn(engine, "waitForEpisode").mockResolvedValue(undefined as never);

    /*
     * A new episode: opened with the id the engine picked for it - put in it
     * by hand the moment it exists, when this incident's add says so - and
     * paged by its create's chain.
     */
    jest.spyOn(engine, "createNewEpisode").mockImplementation((async (
      ...args: Array<unknown>
    ): Promise<IncidentEpisode> => {
      const episodeId: ObjectID =
        (args[3] as ObjectID | undefined) || NEW_EPISODE_ID;

      store(episodeId, {
        incidentIds: answer === "in that episode already" ? [RECORD_ID] : [],
        isResolved: false,
      });
      pagings.push(pageAsItsCreateDoes(episodeId));

      return new IncidentEpisode(episodeId);
    }) as never);

    /*
     * A membership created as the member's hook lets one be: not of an
     * episode the incident is in already, nor - in a project that allows an
     * incident in only one - of any other episode once it is in one.
     */
    jest
      .spyOn(IncidentEpisodeMemberService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<IncidentEpisodeMember>,
        ): Promise<IncidentEpisodeMember> => {
          const incidentId: string = createBy.data.incidentId!.toString();
          const episode: StoredEpisode | undefined = episodes.get(
            createBy.data.incidentEpisodeId!.toString(),
          );

          if (!episode) {
            throw new Error("The episode is gone.");
          }

          if (answer === "fails" && incidentId === RECORD_ID.toString()) {
            throw new Error(ADD_FAILURE);
          }

          if (episode.incidentIds.has(incidentId)) {
            throw new BadDataException(INCIDENT_ALREADY_IN_EPISODE_MESSAGE);
          }

          for (const other of episodes.values()) {
            if (other.incidentIds.has(incidentId)) {
              throw new RecordInAnotherEpisodeException(
                "This incident is in another episode already.",
              );
            }
          }

          episode.incidentIds.add(incidentId);

          return createBy.data;
        },
      );

    // Whether an episode holds any incident, as one read of its members says.
    jest
      .spyOn(IncidentEpisodeMemberService, "findOneBy")
      .mockImplementation(
        async (
          read: FindOneBy<IncidentEpisodeMember>,
        ): Promise<IncidentEpisodeMember | null> => {
          const episode: StoredEpisode | undefined = episodes.get(
            String((read.query as JSONObject)["incidentEpisodeId"]),
          );

          return episode && episode.incidentIds.size > 0
            ? new IncidentEpisodeMember()
            : null;
        },
      );

    jest
      .spyOn(IncidentEpisodeService, "deleteOneById")
      .mockImplementation(
        async (deleteBy: { id: ObjectID }): Promise<number> => {
          return episodes.delete(deleteBy.id.toString()) ? 1 : 0;
        },
      );

    // An episode as its paging reads it back: with its rule's policy, or gone.
    jest
      .spyOn(IncidentEpisodeService, "findOneById")
      .mockImplementation(
        async (
          read: FindOneByID<IncidentEpisode>,
        ): Promise<IncidentEpisode | null> => {
          if (!episodes.has(read.id.toString())) {
            return null;
          }

          const episode: IncidentEpisode = new IncidentEpisode(
            new ObjectID(read.id.toString()),
          );
          episode.onCallDutyPolicies = [new OnCallDutyPolicy(POLICY_ID)];
          return episode;
        },
      );

    // An episode's pages start once their start is claimed: counted there.
    jest
      .spyOn(OnCallPoliciesStart, "claim")
      .mockImplementation(
        async (data: {
          record: OnCallPoliciesStartRecord;
        }): Promise<OnCallPoliciesStarted> => {
          pagedEpisodeIds.push(
            String(
              (data.record as { triggeredByIncidentEpisodeId: ObjectID })
                .triggeredByIncidentEpisodeId,
            ),
          );

          throw new Error(STOPPED_AT_ITS_PAGES);
        },
      );
  }

  function outcomeOf(result: { grouped: boolean }): Outcome {
    const raisedForIt: boolean = jest
      .mocked(IncidentEpisodeService.updateEpisodeSeverity)
      .mock.calls.some(
        (
          call: Parameters<typeof IncidentEpisodeService.updateEpisodeSeverity>,
        ): boolean => {
          return call[1].toString() === SEVERITY_ID.toString();
        },
      );

    const raisedWithOthers: boolean = jest
      .mocked(IncidentEpisodeMemberService.updateEpisodeAfterAddingTogether)
      .mock.calls.some(
        (
          call: Parameters<
            typeof IncidentEpisodeMemberService.updateEpisodeAfterAddingTogether
          >,
        ): boolean => {
          return (
            call[0].raiseSeverity &&
            call[0].addedIncidentIds.some((incidentId: ObjectID): boolean => {
              return incidentId.toString() === RECORD_ID.toString();
            })
          );
        },
      );

    return {
      grouped: result.grouped,
      severityRaised: raisedForIt || raisedWithOthers,
      reopened:
        jest.mocked(IncidentEpisodeService.reopenEpisode).mock.calls.length > 0,
      emptyEpisodesLeft: [...episodes.values()].filter(
        (episode: StoredEpisode): boolean => {
          return episode.incidentIds.size === 0;
        },
      ).length,
      episodesPaged: pagedEpisodeIds.length,
    };
  }

  test.each(CASES)(
    "grouping finds $found, and the incident's add answers $answer: grouped - $expected.grouped, and the episode is left as the rule's adds leave it",
    async (groupingCase: GroupingCase) => {
      standInEngine(groupingCase.found, groupingCase.answer);

      const result: { grouped: boolean } =
        await IncidentGroupingEngineService.processIncident(incidentToGroup());

      // The pages of the episodes it opened, as far as they went.
      await Promise.all(pagings);

      expect(outcomeOf(result)).toEqual(groupingCase.expected);
    },
  );

  /*
   * AN ADD THAT FAILS, RATHER THAN BEING REFUSED (#13596). The member's
   * create throws - the database, say. The error reaches processIncident,
   * which logs it and leaves the incident ungrouped, as it always did. The
   * episode the rule found is left as it was all the same: a new one no
   * incident is in is taken out again before its paging reads it, and a
   * resolved one is not reopened.
   */
  const TAKE_OUT_FAILURE: string = "The database is still gone";

  // The errors logged while the incident was grouped, in order.
  function errorsLogged(): Array<string> {
    return jest
      .mocked(logger.error)
      .mock.calls.map((call: Parameters<typeof logger.error>): string => {
        return String(call[0]);
      });
  }

  test("REGRESSION: an add that fails on the new episode the rule opened for it leaves no empty episode, pages nobody, and its error reaches processIncident's log", async () => {
    standInEngine("a new episode", "fails");
    jest.mocked(logger.error).mockClear();

    const result: { grouped: boolean } =
      await IncidentGroupingEngineService.processIncident(incidentToGroup());

    await Promise.all(pagings);

    expect(outcomeOf(result)).toEqual(LEFT_AS_IT_WAS);
    expect(errorsLogged()).toContain(
      `Error processing incident for grouping: Error: ${ADD_FAILURE}`,
    );
  });

  test("REGRESSION: an add that fails on its resolved episode reopens nothing", async () => {
    standInEngine("its resolved episode, reopened", "fails");

    const result: { grouped: boolean } =
      await IncidentGroupingEngineService.processIncident(incidentToGroup());

    expect(outcomeOf(result)).toEqual(LEFT_AS_IT_WAS);
    expect(episodes.get(OPEN_EPISODE_ID.toString())!.isResolved).toBe(true);
  });

  test("REGRESSION: an add that fails on a new episode that cannot be taken out either: both failures are logged, and the episode stays, as one nothing took out", async () => {
    standInEngine("a new episode", "fails");
    jest
      .spyOn(IncidentEpisodeService, "deleteOneById")
      .mockRejectedValue(new Error(TAKE_OUT_FAILURE));
    jest.mocked(logger.error).mockClear();

    const result: { grouped: boolean } =
      await IncidentGroupingEngineService.processIncident(incidentToGroup());

    await Promise.all(pagings);

    // It stays, empty, and pages, as every such episode did before #13596.
    expect(outcomeOf(result)).toEqual({
      ...LEFT_AS_IT_WAS,
      emptyEpisodesLeft: 1,
      episodesPaged: 1,
    });

    const errors: Array<string> = errorsLogged();
    const tookOut: number = errors.findIndex((error: string): boolean => {
      return error.includes(
        `which no incident joined: Error: ${TAKE_OUT_FAILURE}`,
      );
    });
    const grouped: number = errors.indexOf(
      `Error processing incident for grouping: Error: ${ADD_FAILURE}`,
    );

    // The take-out is tried, and logged, before the add's error goes on.
    expect(tookOut).toBeGreaterThanOrEqual(0);
    expect(grouped).toBeGreaterThan(tookOut);
  });
});
