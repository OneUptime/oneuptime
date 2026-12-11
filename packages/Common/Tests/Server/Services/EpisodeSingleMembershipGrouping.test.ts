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
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentGroupingRuleService from "../../../Server/Services/IncidentGroupingRuleService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentSeverityService from "../../../Server/Services/IncidentSeverityService";
import { RecordInAnotherEpisodeException } from "../../../Server/Utils/Episode/EpisodeSingleMembershipCheck";
import { EpisodeOpenState } from "../../../Server/Utils/Episode/EpisodeMembershipLock";
import EpisodeMembersAddedPost from "../../../Server/Utils/Episode/EpisodeMembersAddedPost";
import OnCallPoliciesStart, {
  OnCallPoliciesStarted,
  OnCallPoliciesStartRecord,
} from "../../../Server/Utils/OnCall/OnCallPoliciesStart";
import WaitingRunsOnRecordChange from "../../../Server/Utils/OnCall/WaitingRunsOnRecordChange";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import FindBy from "../../../Server/Types/Database/FindBy";
import FindOneBy from "../../../Server/Types/Database/FindOneBy";
import FindOneByID from "../../../Server/Types/Database/FindOneByID";
import UpdateByID from "../../../Server/Types/Database/UpdateByID";
import UpdateOneBy from "../../../Server/Types/Database/UpdateOneBy";
import Alert from "../../../Models/DatabaseModels/Alert";
import { AlertEpisodeMemberAddedBy } from "../../../Models/DatabaseModels/AlertEpisodeMember";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember, {
  IncidentEpisodeMemberAddedBy,
} from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Monitor from "../../../Models/DatabaseModels/Monitor";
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
import { FindOperator } from "typeorm";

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

/*
 * AN EPISODE A RULE OPENS ONCE ENOUGH INCIDENTS WAITED IS NAMED AFTER, AND
 * AS SEVERE AS, THE INCIDENTS THAT JOINED IT (#13624).
 *
 * A rule that waits for more incidents opens its episode with the oldest
 * one that waited: its title, description and severity. In a project that
 * allows an incident in only one episode, that incident can be put in
 * another episode - by a person or a workflow - between the rule's read of
 * the incidents that waited and its add, which then skips it. The episode
 * is then named after the oldest incident that did join it, in its title
 * and description and in the templates they are written again from as
 * incidents join, and is as severe as the most severe of them - never the
 * skipped one's, though the adds only raise it - set as it starts, with no
 * "severity changed" entry. That is done holding its membership lock, so
 * its paging, which runs beside the rule, reads it so. An episode fewer
 * incidents joined than the rule waits for stays open with them. One the
 * oldest waiting incident joined is opened as before.
 *
 * The engine runs as written down to the rows of the episode and its
 * members, which a database in memory holds, with locks that exclude as
 * Valkey's do. The alert engine's is in
 * AlertGroupingFlappingAndSuppression.test.ts.
 */
describe("the incident grouping engine names the episode it opens once enough incidents waited after, and as severe as, the incidents that joined it (#13624)", () => {
  // Another episode: a person's, or a workflow's.
  const OTHER_EPISODE_ID: ObjectID = new ObjectID(
    "0194e9a1-6a0e-4b00-8000-000000013624",
  );
  const POLICY_ID: ObjectID = new ObjectID(
    "0194e9a1-6a0e-4b00-8000-0000000136f2",
  );
  // Where a stand-in stops an episode's paging, once it was claimed.
  const STOPPED_AT_ITS_PAGES: string = "Stopped at its pages";

  const engine: Record<string, AnyFunction> =
    IncidentGroupingEngineService as unknown as Record<string, AnyFunction>;

  interface Severity {
    id: ObjectID;
    name: string;
    // Lower is more severe, as Incidents > Settings > Incident Severity lists them.
    order: number;
  }

  const CRITICAL: Severity = {
    id: new ObjectID("0194e9a1-6a0e-4b00-8000-0000000136a1"),
    name: "Critical",
    order: 1,
  };
  const MAJOR: Severity = {
    id: new ObjectID("0194e9a1-6a0e-4b00-8000-0000000136a2"),
    name: "Major",
    order: 2,
  };
  const MINOR: Severity = {
    id: new ObjectID("0194e9a1-6a0e-4b00-8000-0000000136a3"),
    name: "Minor",
    order: 3,
  };
  const SEVERITIES: Array<Severity> = [CRITICAL, MAJOR, MINOR];

  // An incident of the group, as the rule reads one that waited.
  interface IncidentShape {
    id: ObjectID;
    title: string;
    description: string;
    monitorName: string;
    severity: Severity;
    isPrivate?: boolean | undefined;
  }

  // The oldest that waited: the incident the episode is opened with.
  const OLDEST: IncidentShape = {
    id: new ObjectID("0194e9a1-6a0e-4b00-8000-0000000136b1"),
    title: "Checkout is down",
    description: "Checkout answers 503",
    monitorName: "checkout-api",
    severity: CRITICAL,
  };
  const OLDER: IncidentShape = {
    id: new ObjectID("0194e9a1-6a0e-4b00-8000-0000000136b2"),
    title: "Checkout is slow",
    description: "Checkout answers in 9 s",
    monitorName: "checkout-web",
    severity: MINOR,
  };
  // The incident being grouped: the one that makes the count.
  const NEWEST: IncidentShape = {
    id: RECORD_ID,
    title: "Checkout is flaky",
    description: "Checkout fails one request in ten",
    monitorName: "checkout-worker",
    severity: MAJOR,
  };
  // One that joins the episode once it is open.
  const LATER: IncidentShape = {
    id: new ObjectID("0194e9a1-6a0e-4b00-8000-0000000136b3"),
    title: "Checkout is still flaky",
    description: "Checkout fails one request in twenty",
    monitorName: "checkout-worker",
    severity: MINOR,
  };
  // One a person puts in the new episode on its own as the rule fills it.
  const PUT_IN_BY_HAND: IncidentShape = {
    id: new ObjectID("0194e9a1-6a0e-4b00-8000-0000000136b4"),
    title: "Orders are not saved",
    description: "No order written for 20 minutes",
    monitorName: "orders-api",
    severity: CRITICAL,
  };
  const INCIDENTS: Array<IncidentShape> = [
    OLDEST,
    OLDER,
    NEWEST,
    LATER,
    PUT_IN_BY_HAND,
  ];

  const TITLE_TEMPLATE: string =
    "{{incidentTitle}} on {{monitorName}} (incidents: {{incidentCount}})";
  const DESCRIPTION_TEMPLATE: string =
    "{{incidentDescription}} - {{incidentSeverity}}";

  // An episode as the stand-in database holds it.
  interface StoredEpisode {
    incidentIds: Set<string>;
    title: string;
    description: string | null;
    titleTemplate: string | null;
    descriptionTemplate: string | null;
    incidentSeverityId: string | null;
    incidentCount: number;
    /*
     * Its version, which every write through its service moves on: a raise
     * is written only at the version it read (EpisodeSeverityRaise, #13647).
     */
    version: number;
  }

  // What an episode is named, and how severe it is.
  interface EpisodeName {
    title: string;
    description: string | null;
    titleTemplate: string | null;
    descriptionTemplate: string | null;
    severity: string | null;
  }

  interface PagingRead extends EpisodeName {
    episodeId: string;
  }

  // The project's episodes, by id.
  let episodes: Map<string, StoredEpisode> = new Map();
  // The episodes grouping opened, in the order it opened them.
  let openedEpisodeIds: Array<string> = [];
  // Each episode as its paging read it back, under its membership lock.
  let pagingReads: Array<PagingRead> = [];
  // The episodes whose on-call policies paged: their start was claimed.
  let pagedEpisodeIds: Array<string> = [];
  // The paging of each episode opened, as its create's chain runs it.
  let pagings: Array<Promise<void>> = [];
  // The incidents marked as waiting, or no longer: "<incident>:<its group's key>".
  let waitMarks: Array<string> = [];
  // The entries written to the episodes' feeds, as their markdown.
  let episodeFeedEntries: Array<string> = [];
  // The rule's open episode, as the next incident of its group finds it.
  let openEpisodeId: ObjectID | null = null;

  function severityById(severityId: string | null): Severity | undefined {
    return SEVERITIES.find((severity: Severity): boolean => {
      return severity.id.toString() === severityId;
    });
  }

  function asSeverity(severity: Severity): IncidentSeverity {
    const model: IncidentSeverity = new IncidentSeverity(severity.id);
    model.name = severity.name;
    model.order = severity.order;
    return model;
  }

  // An incident as the rule reads it: with its monitor's and severity's names.
  function newIncident(shape: IncidentShape): Incident {
    const incident: Incident = new Incident(shape.id);
    incident.projectId = PROJECT_ID;
    incident.title = shape.title;
    incident.description = shape.description;
    incident.isPrivate = shape.isPrivate === true;
    incident.incidentSeverityId = shape.severity.id;
    incident.incidentSeverity = asSeverity(shape.severity);

    const monitor: Monitor = new Monitor();
    monitor.name = shape.monitorName;
    incident.monitors = [monitor];

    return incident;
  }

  // The rule: it waits for `count` incidents, named as its templates say.
  function newRule(data: {
    count: number;
    hasTemplates: boolean;
    descriptionTemplate?: string | undefined;
  }): IncidentGroupingRule {
    const rule: IncidentGroupingRule = new IncidentGroupingRule(RULE_ID);
    rule.name = "Checkout incidents";
    rule.enableMinimumIncidentCount = true;
    rule.minimumIncidentCount = data.count;

    if (data.hasTemplates) {
      rule.episodeTitleTemplate = TITLE_TEMPLATE;
      rule.episodeDescriptionTemplate =
        data.descriptionTemplate ?? DESCRIPTION_TEMPLATE;
    }

    return rule;
  }

  // The ids a read asks for (QueryHelper.any).
  function idsIn(condition: unknown): Set<string> {
    return new Set<string>(
      Object.values(
        (condition as FindOperator<unknown>).objectLiteralParameters || {},
      )
        .flat()
        .map((id: unknown): string => {
          return String(id);
        }),
    );
  }

  function nameOf(stored: StoredEpisode): EpisodeName {
    return {
      title: stored.title,
      description: stored.description,
      titleTemplate: stored.titleTemplate,
      descriptionTemplate: stored.descriptionTemplate,
      severity: severityById(stored.incidentSeverityId)?.name || null,
    };
  }

  // The one episode grouping opened.
  function openedEpisode(): StoredEpisode {
    expect(openedEpisodeIds).toHaveLength(1);
    return episodes.get(openedEpisodeIds[0]!)!;
  }

  function incidentIdsOf(...shapes: Array<IncidentShape>): Array<string> {
    return shapes.map((shape: IncidentShape): string => {
      return shape.id.toString();
    });
  }

  // An episode as a read gives it: an empty column is null.
  function asRead(episodeId: string, stored: StoredEpisode): IncidentEpisode {
    const episode: IncidentEpisode = new IncidentEpisode(
      new ObjectID(episodeId),
    );
    episode.projectId = PROJECT_ID;
    episode.incidentGroupingRuleId = RULE_ID;
    episode.title = stored.title;
    episode.description = stored.description as string;
    episode.titleTemplate = stored.titleTemplate as string;
    episode.descriptionTemplate = stored.descriptionTemplate as string;
    episode.incidentCount = stored.incidentCount;
    episode.version = stored.version;

    const severity: Severity | undefined = severityById(
      stored.incidentSeverityId,
    );

    if (severity) {
      episode.incidentSeverityId = severity.id;
      episode.incidentSeverity = asSeverity(severity);
    }

    episode.onCallDutyPolicies = [new OnCallDutyPolicy(POLICY_ID)];

    return episode;
  }

  // An empty column, as the database stores one: null.
  function storedText(value: unknown): string | null {
    return value === null || value === undefined ? null : String(value);
  }

  // The columns a write gives an episode, as the database stores them.
  function write(stored: StoredEpisode, data: Record<string, unknown>): void {
    for (const [column, value] of Object.entries(data)) {
      if (column === "title") {
        stored.title = String(value);
      } else if (column === "description") {
        stored.description = storedText(value);
      } else if (column === "titleTemplate") {
        stored.titleTemplate = storedText(value);
      } else if (column === "descriptionTemplate") {
        stored.descriptionTemplate = storedText(value);
      } else if (column === "incidentSeverityId") {
        stored.incidentSeverityId = storedText(value);
      }
    }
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
   * The engine, its reads and writes of the episode and its members stood
   * in by a database in memory, with locks that exclude as Valkey's do. The
   * project's one rule matches every incident and waits for `rule`'s count;
   * `waiting` waited for it, oldest first, and `takenMeanwhile` were put in
   * another episode after the rule read them. `addedOnItsOwn` is put in the
   * new episode on its own as the rule adds the incident being grouped, its
   * own create counting it and raising the episode's severity to its own
   * when that is the more severe (#13623); `addedOnItsOwnAsNamed` likewise,
   * once the rename has read the incidents the episode holds, as its write
   * lands (#13647). The member's create answers as
   * its hook does in a project that allows an incident in only one
   * episode, and a new episode's on-call policies page, as its create's
   * chain pages them, beside the rule that opened it.
   */
  function standInWorld(data: {
    rule: IncidentGroupingRule;
    waiting: Array<IncidentShape>;
    takenMeanwhile: Array<IncidentShape>;
    addedOnItsOwn?: IncidentShape | undefined;
    addedOnItsOwnAsNamed?: IncidentShape | Array<IncidentShape> | undefined;
    addedOnItsOwnAsRefreshed?: IncidentShape | undefined;
  }): void {
    episodes = new Map();
    openedEpisodeIds = [];
    pagingReads = [];
    pagedEpisodeIds = [];
    pagings = [];
    waitMarks = [];
    episodeFeedEntries = [];
    openEpisodeId = null;

    new InMemoryLocks().install();

    /*
     * The follow-ons of an incident's own create, once it is in the episode:
     * it is counted, and raises the episode's severity to its own when that
     * is the more severe (#13623).
     */
    async function addOnItsOwn(
      episodeId: ObjectID,
      shape: IncidentShape,
    ): Promise<void> {
      await IncidentEpisodeService.countIncidentsAdded({
        episodeId: episodeId,
        added: 1,
      });
      await IncidentEpisodeService.updateEpisodeSeverity(
        episodeId,
        shape.severity.id,
        true, // onlyIfHigher
      );
    }

    if (data.takenMeanwhile.length > 0) {
      episodes.set(OTHER_EPISODE_ID.toString(), {
        incidentIds: new Set<string>(incidentIdsOf(...data.takenMeanwhile)),
        title: "Another episode",
        description: null,
        titleTemplate: null,
        descriptionTemplate: null,
        incidentSeverityId: null,
        incidentCount: data.takenMeanwhile.length,
        version: 1,
      });
    }

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([data.rule] as never);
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
      .mockImplementation((async (): Promise<IncidentEpisode | null> => {
        return openEpisodeId ? new IncidentEpisode(openEpisodeId) : null;
      }) as never);
    jest.spyOn(engine, "readEpisodeOpenState").mockImplementation((async (
      _projectId: ObjectID,
      episodeId: ObjectID,
    ): Promise<EpisodeOpenState> => {
      return episodes.has(episodeId.toString())
        ? EpisodeOpenState.Open
        : EpisodeOpenState.Missing;
    }) as never);
    // The ones that waited, newest first, as the rule reads them.
    jest
      .spyOn(engine, "findIncidentsWaitingForEpisode")
      .mockImplementation((async (): Promise<Array<Incident>> => {
        return [...data.waiting].reverse().map(newIncident);
      }) as never);
    jest.spyOn(engine, "waitForEpisode").mockImplementation((async (
      incident: Incident,
      groupingWaitKey: string | null,
    ): Promise<void> => {
      waitMarks.push(`${incident.id?.toString()}:${groupingWaitKey}`);
    }) as never);
    jest.spyOn(EpisodeMembersAddedPost, "queue").mockResolvedValue(true);
    jest
      .spyOn(WaitingRunsOnRecordChange, "startForIncidentEpisode")
      .mockResolvedValue(0);
    jest
      .spyOn(IncidentEpisodeFeedService, "createIncidentEpisodeFeedItem")
      .mockImplementation(
        async (entry: { feedInfoInMarkdown: string }): Promise<void> => {
          episodeFeedEntries.push(entry.feedInfoInMarkdown);
        },
      );

    // A new episode, as its create writes it, paged by its create's chain.
    jest
      .spyOn(IncidentEpisodeService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<IncidentEpisode>,
        ): Promise<IncidentEpisode> => {
          const episode: IncidentEpisode = createBy.data;
          const episodeId: string = episode.id!.toString();

          episodes.set(episodeId, {
            incidentIds: new Set<string>(),
            title: episode.title!,
            description: storedText(episode.description),
            titleTemplate: storedText(episode.titleTemplate),
            descriptionTemplate: storedText(episode.descriptionTemplate),
            incidentSeverityId: storedText(episode.incidentSeverityId),
            incidentCount: 0,
            version: 1,
          });
          openedEpisodeIds.push(episodeId);
          pagings.push(pageAsItsCreateDoes(episode.id!));

          return episode;
        },
      );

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

          const episodeId: ObjectID = createBy.data.incidentEpisodeId!;

          /*
           * Put in it on its own as the rule adds the incident being
           * grouped: its own create counts it and raises the episode's
           * severity to its own, when that is the more severe (#13623).
           */
          if (
            data.addedOnItsOwn &&
            incidentId === NEWEST.id.toString() &&
            openedEpisodeIds.includes(episodeId.toString())
          ) {
            episode.incidentIds.add(data.addedOnItsOwn.id.toString());
            await addOnItsOwn(episodeId, data.addedOnItsOwn);
          }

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

    // The incidents an episode holds, as its member rows say.
    jest
      .spyOn(IncidentEpisodeMemberService, "findBy")
      .mockImplementation(
        async (
          read: FindBy<IncidentEpisodeMember>,
        ): Promise<Array<IncidentEpisodeMember>> => {
          const episode: StoredEpisode | undefined = episodes.get(
            String((read.query as JSONObject)["incidentEpisodeId"]),
          );

          return [...(episode?.incidentIds || [])].map(
            (incidentId: string): IncidentEpisodeMember => {
              const member: IncidentEpisodeMember = new IncidentEpisodeMember();
              member.incidentId = new ObjectID(incidentId);
              return member;
            },
          );
        },
      );

    jest
      .spyOn(IncidentEpisodeService, "deleteOneById")
      .mockImplementation(
        async (deleteBy: { id: ObjectID }): Promise<number> => {
          return episodes.delete(deleteBy.id.toString()) ? 1 : 0;
        },
      );

    // An episode read: by its paging, under its membership lock, or by a write.
    jest
      .spyOn(IncidentEpisodeService, "findOneById")
      .mockImplementation(
        async (
          read: FindOneByID<IncidentEpisode>,
        ): Promise<IncidentEpisode | null> => {
          const episodeId: string = read.id.toString();
          const stored: StoredEpisode | undefined = episodes.get(episodeId);

          if (!stored) {
            return null;
          }

          if ((read.select as JSONObject | undefined)?.["onCallDutyPolicies"]) {
            pagingReads.push({ episodeId: episodeId, ...nameOf(stored) });
          }

          return asRead(episodeId, stored);
        },
      );

    /*
     * A write by id: the rename's. `addedOnItsOwnAsNamed` is put in the new
     * episode on its own as it lands - once the rename has read the
     * incidents the episode holds - and its own create counts it and
     * raises the episode's severity to its own, should its own be more
     * severe than the one the rename is about to replace (#13647).
     */
    let isAddedAsNamed: boolean = false;

    jest
      .spyOn(IncidentEpisodeService, "updateOneById")
      .mockImplementation(
        async (update: UpdateByID<IncidentEpisode>): Promise<number> => {
          const stored: StoredEpisode | undefined = episodes.get(
            update.id.toString(),
          );

          if (!stored) {
            return 0;
          }

          if (
            data.addedOnItsOwnAsNamed &&
            !isAddedAsNamed &&
            Object.prototype.hasOwnProperty.call(update.data, "title")
          ) {
            isAddedAsNamed = true;
            const shapes: Array<IncidentShape> = Array.isArray(
              data.addedOnItsOwnAsNamed,
            )
              ? data.addedOnItsOwnAsNamed
              : [data.addedOnItsOwnAsNamed];

            for (const shape of shapes) {
              stored.incidentIds.add(shape.id.toString());
              await addOnItsOwn(update.id, shape);
            }
          }

          write(stored, update.data as Record<string, unknown>);
          stored.version++;
          return 1;
        },
      );

    // A write by query: a raise's, held to the version it read (#13647).
    jest
      .spyOn(IncidentEpisodeService, "updateOneBy")
      .mockImplementation(
        async (update: UpdateOneBy<IncidentEpisode>): Promise<number> => {
          const query: JSONObject = update.query as JSONObject;
          const stored: StoredEpisode | undefined = episodes.get(
            String(query["_id"]),
          );

          if (
            !stored ||
            (typeof query["version"] === "number" &&
              query["version"] !== stored.version)
          ) {
            return 0;
          }

          write(stored, update.data as Record<string, unknown>);
          stored.version++;
          return 1;
        },
      );

    // Its count, up by as many as were added (countIncidentsAdded).
    jest
      .spyOn(
        IncidentEpisodeService,
        "atomicAddToColumnsByIdAndGetValuesWithoutHooks",
      )
      .mockImplementation((async (input: {
        id: ObjectID;
        add: { incidentCount?: number };
      }): Promise<{ incidentCount: number } | null> => {
        const stored: StoredEpisode | undefined = episodes.get(
          input.id.toString(),
        );

        if (!stored) {
          return null;
        }

        stored.incidentCount += input.add.incidentCount || 0;
        return { incidentCount: stored.incidentCount };
      }) as never);

    // Its title and description, written again while its count and templates hold.
    let isAddedAsRefreshed: boolean = false;

    jest
      .spyOn(IncidentEpisodeService, "compareAndSetColumnsByIdWithoutHooks")
      .mockImplementation((async (input: {
        id: ObjectID;
        data: Record<string, unknown>;
        expectedData: Record<string, unknown>;
      }): Promise<boolean> => {
        const stored: StoredEpisode | undefined = episodes.get(
          input.id.toString(),
        );

        if (!stored) {
          return false;
        }

        if (
          data.addedOnItsOwnAsRefreshed &&
          isAddedAsNamed &&
          !isAddedAsRefreshed &&
          typeof input.expectedData["titleTemplate"] === "string" &&
          input.expectedData["titleTemplate"].includes(OLDER.title)
        ) {
          isAddedAsRefreshed = true;
          stored.incidentIds.add(data.addedOnItsOwnAsRefreshed.id.toString());
          await addOnItsOwn(input.id, data.addedOnItsOwnAsRefreshed);
        }

        for (const [column, expected] of Object.entries(input.expectedData)) {
          if (
            ((stored as unknown as Record<string, unknown>)[column] ?? null) !==
            (expected ?? null)
          ) {
            return false;
          }
        }

        write(stored, input.data);
        return true;
      }) as never);

    // The incidents added, with their severities, for the most severe of them.
    jest
      .spyOn(IncidentService, "findBy")
      .mockImplementation(
        async (read: FindBy<Incident>): Promise<Array<Incident>> => {
          const ids: Set<string> = idsIn((read.query as JSONObject)["_id"]);

          return INCIDENTS.filter((shape: IncidentShape): boolean => {
            return ids.has(shape.id.toString());
          }).map(newIncident);
        },
      );
    jest
      .spyOn(IncidentSeverityService, "findBy")
      .mockImplementation(
        async (
          read: FindBy<IncidentSeverity>,
        ): Promise<Array<IncidentSeverity>> => {
          const ids: Set<string> = idsIn((read.query as JSONObject)["_id"]);

          return SEVERITIES.filter((severity: Severity): boolean => {
            return ids.has(severity.id.toString());
          }).map(asSeverity);
        },
      );
    jest
      .spyOn(IncidentSeverityService, "findOneById")
      .mockImplementation(
        async (
          read: FindOneByID<IncidentSeverity>,
        ): Promise<IncidentSeverity | null> => {
          const severity: Severity | undefined = severityById(
            read.id.toString(),
          );

          return severity ? asSeverity(severity) : null;
        },
      );

    // An episode's pages start once their start is claimed: counted there.
    jest
      .spyOn(OnCallPoliciesStart, "claim")
      .mockImplementation(
        async (claim: {
          record: OnCallPoliciesStartRecord;
        }): Promise<OnCallPoliciesStarted> => {
          pagedEpisodeIds.push(
            String(
              (claim.record as { triggeredByIncidentEpisodeId: ObjectID })
                .triggeredByIncidentEpisodeId,
            ),
          );

          throw new Error(STOPPED_AT_ITS_PAGES);
        },
      );
  }

  // The result grouping hands back for an incident.
  interface Grouped {
    grouped: boolean;
    episodeId?: ObjectID;
    isNewEpisode?: boolean;
    isWaitingForMore?: boolean;
  }

  // The incident grouped as its create groups it, and the episodes it opened paged.
  async function group(shape: IncidentShape): Promise<Grouped> {
    const result: Grouped = await IncidentGroupingEngineService.processIncident(
      newIncident(shape),
    );

    await Promise.all(pagings);

    return result;
  }

  // The rule waits for 3, and the oldest that waited went into another episode.
  function standInOldestTaken(
    older: IncidentShape = OLDER,
    hasTemplates: boolean = true,
  ): void {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: hasTemplates }),
      waiting: [OLDEST, older],
      takenMeanwhile: [OLDEST],
    });
  }

  // Named after the incident that waited after the oldest; as severe as NEWEST.
  const NAMED_AFTER_OLDER: EpisodeName = {
    title: "Checkout is slow on checkout-web (incidents: 2)",
    description: "Checkout answers in 9 s - Minor",
    titleTemplate:
      "Checkout is slow on checkout-web (incidents: {{incidentCount}})",
    descriptionTemplate: "Checkout answers in 9 s - Minor",
    severity: "Major",
  };

  test("REGRESSION: the oldest incident that waited went into another episode meanwhile: the episode is named after the oldest that joined, and is as severe as the most severe of them - set as it starts, not announced as a change", async () => {
    standInOldestTaken();

    const result: Grouped = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.incidentIds]).toEqual(incidentIdsOf(OLDER, NEWEST));
    // Neither "Checkout is down on checkout-api" nor Critical: OLDEST is not in it.
    expect(nameOf(episode)).toEqual(NAMED_AFTER_OLDER);
    expect(episodeFeedEntries).toEqual([]);
  });

  test("REGRESSION: its paging, which runs beside the rule, reads it named after, and as severe as, the incidents that joined it", async () => {
    standInOldestTaken();

    await group(NEWEST);

    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...NAMED_AFTER_OLDER },
    ]);
    expect(pagedEpisodeIds).toEqual(openedEpisodeIds);
  });

  test("REGRESSION: it keeps that name as more incidents join it, and its severity rises only for them", async () => {
    standInOldestTaken();

    await group(NEWEST);

    openEpisodeId = new ObjectID(openedEpisodeIds[0]!);

    const joined: Grouped = await group(LATER);

    expect(joined).toMatchObject({
      grouped: true,
      isNewEpisode: false,
      episodeId: openEpisodeId,
    });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.incidentIds]).toEqual(
      incidentIdsOf(OLDER, NEWEST, LATER),
    );
    expect(nameOf(episode)).toEqual({
      ...NAMED_AFTER_OLDER,
      title: "Checkout is slow on checkout-web (incidents: 3)",
    });
  });

  test("REGRESSION: the first incident that joined is private: the episode reads 'Private incident' where its title and description would be", async () => {
    standInOldestTaken({ ...OLDER, isPrivate: true });

    await group(NEWEST);

    expect(nameOf(openedEpisode())).toEqual({
      title: "Private incident on checkout-web (incidents: 2)",
      description: "Private incident - Minor",
      titleTemplate:
        "Private incident on checkout-web (incidents: {{incidentCount}})",
      descriptionTemplate: "Private incident - Minor",
      severity: "Major",
    });
  });

  test("REGRESSION: a rule with no templates: the episode is named after the monitor of the first incident that joined, and has no description", async () => {
    standInOldestTaken(OLDER, false);

    await group(NEWEST);

    expect(nameOf(openedEpisode())).toEqual({
      title: "checkout-web",
      description: null,
      titleTemplate: null,
      descriptionTemplate: null,
      severity: "Major",
    });
  });

  /*
   * FEWER JOINED THAN THE RULE WAITS FOR: IT STAYS OPEN WITH THEM (#13624).
   * The count was met when the rule looked, by incidents that are all still
   * ongoing; the ones put elsewhere are in another episode, not over. The
   * episode is not taken out again - only one that holds no incident is
   * (#13596) - and the incidents in it do not go back to waiting.
   */
  test("REGRESSION: fewer incidents joined than the rule waits for - the others went into another episode meanwhile: the episode stays open with them, named after the first, and as severe as theirs", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST, OLDER],
    });

    const result: Grouped = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });
    expect(result.isWaitingForMore).toBeUndefined();

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.incidentIds]).toEqual(incidentIdsOf(NEWEST));
    expect(nameOf(episode)).toEqual({
      title: "Checkout is flaky on checkout-worker (incidents: 1)",
      description: "Checkout fails one request in ten - Major",
      titleTemplate:
        "Checkout is flaky on checkout-worker (incidents: {{incidentCount}})",
      descriptionTemplate: "Checkout fails one request in ten - Major",
      severity: "Major",
    });

    // Nothing goes back to waiting, and it pages, once.
    expect(waitMarks).toEqual([]);
    expect(pagedEpisodeIds).toEqual(openedEpisodeIds);
  });

  /*
   * AN INCIDENT PUT IN THE NEW EPISODE ON ITS OWN MEANWHILE KEEPS THE
   * SEVERITY ITS ADD RAISED IT TO (#13623, #13624). A person puts an
   * incident in the episode the rule just opened, through the API or a
   * workflow, as the rule fills it, and its own create raises the episode to
   * its severity. The episode is named after the first incident the rule
   * added, and its severity is the most severe of all the incidents it
   * holds: never lowered below one in it.
   */
  test("REGRESSION: an incident put in the new episode on its own as the rule filled it keeps the severity its add raised it to, and the episode is named after the first incident the rule added", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwn: PUT_IN_BY_HAND,
    });

    const result: Grouped = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.incidentIds]).toEqual(
      incidentIdsOf(OLDER, NEWEST, PUT_IN_BY_HAND),
    );
    // Critical for the incident put in it, though OLDEST - also Critical - is not.
    expect(nameOf(episode)).toEqual({
      ...NAMED_AFTER_OLDER,
      title: "Checkout is slow on checkout-web (incidents: 3)",
      severity: "Critical",
    });
    // Never changed: it was opened Critical, and stays so.
    expect(episodeFeedEntries).toEqual([]);
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  /*
   * AN INCIDENT PUT IN THE NEW EPISODE ON ITS OWN AS THE RULE NAMES IT IS
   * NOT LOWERED BELOW (#13647). The rename reads the incidents the episode
   * holds, then writes the most severe of their severities: Major, lower
   * than the Critical it was opened with. A person puts an incident in it on
   * its own in between, Critical: its own raise finds the episode Critical
   * already and writes nothing. The rename's write would leave the episode
   * at Major, holding a Critical incident; once it is in, the episode is
   * raised again to the incidents it holds, before its paging reads it - a
   * raise, which its feed says, as it says any.
   */
  test("REGRESSION: an incident put in the new episode on its own once the rename read the incidents it holds, as severe as the severity the rename replaces, is not lowered below", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: PUT_IN_BY_HAND,
    });

    const result: Grouped = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.incidentIds]).toEqual(
      incidentIdsOf(OLDER, NEWEST, PUT_IN_BY_HAND),
    );
    expect(episode.incidentCount).toBe(3);
    // Critical, for the incident in it, and title at 3 - not 2 as the rename read it (#13647, #13665).
    expect(nameOf(episode)).toEqual({
      ...NAMED_AFTER_OLDER,
      title: "Checkout is slow on checkout-web (incidents: 3)",
      severity: "Critical",
    });
    expect(episodeFeedEntries).toEqual([
      "Episode severity changed to **Critical**",
    ]);
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  test("REGRESSION (#13665): a same-severity incident joining on its own as the rename writes still updates the title to the real count before paging reads it", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: LATER,
    });

    const result: Grouped = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.incidentIds]).toEqual(
      incidentIdsOf(OLDER, NEWEST, LATER),
    );
    expect(episode.incidentCount).toBe(3);
    expect(nameOf(episode)).toEqual({
      ...NAMED_AFTER_OLDER,
      title: "Checkout is slow on checkout-web (incidents: 3)",
      severity: "Major",
    });
    expect(episodeFeedEntries).toEqual([]);
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  test("REGRESSION (#13665): a description template with {{incidentCount}} is also refreshed at the real count when an incident joins mid-rename", async () => {
    standInWorld({
      rule: newRule({
        count: 3,
        hasTemplates: true,
        descriptionTemplate:
          "{{incidentDescription}} - {{incidentSeverity}} ({{incidentCount}})",
      }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: LATER,
    });

    await group(NEWEST);

    const episode: StoredEpisode = openedEpisode();

    expect(episode.incidentCount).toBe(3);
    expect(nameOf(episode)).toEqual({
      title: "Checkout is slow on checkout-web (incidents: 3)",
      description: "Checkout answers in 9 s - Minor (3)",
      titleTemplate:
        "Checkout is slow on checkout-web (incidents: {{incidentCount}})",
      descriptionTemplate:
        "Checkout answers in 9 s - Minor ({{incidentCount}})",
      severity: "Major",
    });
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  test("REGRESSION (#13665): multiple concurrent standalone joins mid-rename and mid-refresh retry CAS and settle on the exact count", async () => {
    standInWorld({
      rule: newRule({
        count: 3,
        hasTemplates: true,
        descriptionTemplate:
          "{{incidentDescription}} - {{incidentSeverity}} ({{incidentCount}})",
      }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: LATER,
      addedOnItsOwnAsRefreshed: PUT_IN_BY_HAND,
    });

    await group(NEWEST);

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.incidentIds]).toEqual(
      incidentIdsOf(OLDER, NEWEST, LATER, PUT_IN_BY_HAND),
    );
    expect(episode.incidentCount).toBe(4);
    expect(nameOf(episode)).toEqual({
      title: "Checkout is slow on checkout-web (incidents: 4)",
      description: "Checkout answers in 9 s - Minor (4)",
      titleTemplate:
        "Checkout is slow on checkout-web (incidents: {{incidentCount}})",
      descriptionTemplate:
        "Checkout answers in 9 s - Minor ({{incidentCount}})",
      severity: "Critical",
    });
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  test("REGRESSION (#13665): an in-flight countIncidentsAdded that read the opening incident's template before the rename cannot overwrite the renamed title after the rename lands", async () => {
    standInOldestTaken();

    // Pause a standalone countIncidentsAdded right after it reads the old template, until rename completes.
    let releaseStaleCas: (() => void) | null = null;
    const staleCasReached: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        const realCas: (...args: Array<any>) => Promise<boolean> = jest
          .mocked(IncidentEpisodeService.compareAndSetColumnsByIdWithoutHooks)
          .getMockImplementation() as (...args: Array<any>) => Promise<boolean>;

        let isHoldingStale: boolean = false;
        jest
          .mocked(IncidentEpisodeService.compareAndSetColumnsByIdWithoutHooks)
          .mockImplementation((async (input: {
            id: ObjectID;
            data: Record<string, unknown>;
            expectedData: Record<string, unknown>;
          }): Promise<boolean> => {
            if (
              !isHoldingStale &&
              input.expectedData["incidentCount"] === 3 &&
              typeof input.expectedData["titleTemplate"] === "string" &&
              input.expectedData["titleTemplate"].includes(OLDEST.title)
            ) {
              isHoldingStale = true;
              resolve();
              await new Promise<void>((resume: () => void) => {
                releaseStaleCas = resume;
              });
            }

            return await realCas(input);
          }) as never);
      },
    );

    const realUpdateById: (...args: Array<any>) => Promise<number> = jest
      .mocked(IncidentEpisodeService.updateOneById)
      .getMockImplementation() as (...args: Array<any>) => Promise<number>;
    const staleAdd: { promise?: Promise<void> } = {};

    jest
      .mocked(IncidentEpisodeService.updateOneById)
      .mockImplementation(
        async (update: UpdateByID<IncidentEpisode>): Promise<number> => {
          if (
            !staleAdd.promise &&
            Object.prototype.hasOwnProperty.call(update.data, "title")
          ) {
            const stored: StoredEpisode = episodes.get(update.id.toString())!;
            stored.incidentIds.add(LATER.id.toString());
            // Start standalone countIncidentsAdded; wait until it has incremented count & read OLDEST's template.
            staleAdd.promise = IncidentEpisodeService.countIncidentsAdded({
              episodeId: update.id,
              added: 1,
            });
            await staleCasReached;
          }

          return await realUpdateById(update);
        },
      );

    await group(NEWEST);

    // Release the paused old-template CAS write now that the rename and refresh have completed.
    expect(releaseStaleCas).not.toBeNull();
    releaseStaleCas!();
    expect(staleAdd.promise).toBeDefined();
    await staleAdd.promise!;

    const episode: StoredEpisode = openedEpisode();
    expect(episode.incidentCount).toBe(3);
    expect(episode.title).toBe(
      "Checkout is slow on checkout-web (incidents: 3)",
    );
  });

  test("REGRESSION (#13665): when no incident joined mid-rename, the post-rename refresh makes no redundant compare-and-set write", async () => {
    standInOldestTaken();

    await group(NEWEST);

    const casCalls: Array<unknown> = jest
      .mocked(IncidentEpisodeService.compareAndSetColumnsByIdWithoutHooks)
      .mock.calls.map((call: [unknown]): unknown => {
        return call[0];
      });

    // Only the initial addWaitingIncidentsToNewEpisode countIncidentsAdded wrote via CAS (count 2, opening template).
    expect(casCalls).toHaveLength(1);
    expect(openedEpisode().title).toBe(NAMED_AFTER_OLDER.title);
  });

  test("REGRESSION (#13665): a post-rename text refresh that fails is logged and never fails grouping or blocks the severity raise", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: PUT_IN_BY_HAND,
    });

    jest
      .spyOn(IncidentEpisodeService, "syncTextsToIncidentCount")
      .mockRejectedValue(new Error("refresh read failed"));
    jest.mocked(logger.error).mockClear();

    const result: Grouped = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });
    // Severity raise still ran despite refresh error.
    expect(nameOf(openedEpisode()).severity).toBe("Critical");
    expect(
      jest
        .mocked(logger.error)
        .mock.calls.map((call: Parameters<typeof logger.error>): string => {
          return String(call[0]);
        }),
    ).toContain(
      `Error refreshing title and description of episode ${openedEpisodeIds[0]} for its incident count, once it was named after the incidents that joined it: Error: refresh read failed`,
    );
  });

  interface OpenedAsBefore {
    name: string;
    waiting: Array<IncidentShape>;
    takenMeanwhile: Array<IncidentShape>;
    incidentIds: Array<string>;
    title: string;
    severity: string;
    // The episode's feed, as the adds' raise writes it.
    feed: Array<string>;
  }

  /*
   * THE OLDEST THAT WAITED JOINED: THE EPISODE IS OPENED AS BEFORE. Named
   * after it, and as severe as the most severe of those that joined - the
   * adds raise it when one is more severe, and its feed says so - and
   * nothing else writes it.
   */
  const OPENED_AS_BEFORE: Array<OpenedAsBefore> = [
    {
      name: "every one that waited joined",
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [],
      incidentIds: incidentIdsOf(OLDEST, OLDER, NEWEST),
      title: "Checkout is down on checkout-api (incidents: 3)",
      severity: "Critical",
      feed: [],
    },
    {
      name: "one that waited after it went into another episode",
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDER],
      incidentIds: incidentIdsOf(OLDEST, NEWEST),
      title: "Checkout is down on checkout-api (incidents: 2)",
      severity: "Critical",
      feed: [],
    },
    {
      name: "a more severe incident joined it, and raised it",
      waiting: [OLDER],
      takenMeanwhile: [],
      incidentIds: incidentIdsOf(OLDER, NEWEST),
      title: "Checkout is slow on checkout-web (incidents: 2)",
      severity: "Major",
      feed: ["Episode severity changed to **Major**"],
    },
  ];

  test.each(OPENED_AS_BEFORE)(
    "the oldest incident that waited joined - $name: the episode is opened as before",
    async (opened: OpenedAsBefore) => {
      standInWorld({
        rule: newRule({
          count: opened.waiting.length + 1,
          hasTemplates: true,
        }),
        waiting: opened.waiting,
        takenMeanwhile: opened.takenMeanwhile,
      });

      const result: Grouped = await group(NEWEST);

      expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

      const episode: StoredEpisode = openedEpisode();

      expect([...episode.incidentIds]).toEqual(opened.incidentIds);
      expect(episode.title).toBe(opened.title);
      expect(nameOf(episode).severity).toBe(opened.severity);
      expect(episodeFeedEntries).toEqual(opened.feed);
      expect(pagingReads).toEqual([
        { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
      ]);

      // Only a raise writes it again: nothing names it anew.
      for (const written of [
        ...jest
          .mocked(IncidentEpisodeService.updateOneById)
          .mock.calls.map((call: [UpdateByID<IncidentEpisode>]) => {
            return call[0].data;
          }),
        ...jest
          .mocked(IncidentEpisodeService.updateOneBy)
          .mock.calls.map((call: [UpdateOneBy<IncidentEpisode>]) => {
            return call[0].data;
          }),
      ]) {
        expect(Object.keys(written)).toEqual(["incidentSeverityId"]);
      }
    },
  );

  test("a name that cannot be written again is logged, and grouping goes on: the episode keeps the name it was opened with, and pages", async () => {
    standInOldestTaken();
    jest
      .mocked(IncidentEpisodeService.updateOneById)
      .mockRejectedValue(new Error("The database is gone"));
    jest.mocked(logger.error).mockClear();

    const result: Grouped = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });
    expect(openedEpisode().title).toBe(
      "Checkout is down on checkout-api (incidents: 2)",
    );
    expect(pagedEpisodeIds).toEqual(openedEpisodeIds);
    expect(
      jest
        .mocked(logger.error)
        .mock.calls.map((call: Parameters<typeof logger.error>): string => {
          return String(call[0]);
        }),
    ).toContain(
      `Error naming episode ${openedEpisodeIds[0]} after the incidents that joined it, rather than incident ${OLDEST.id.toString()}, which went into another episode: Error: The database is gone`,
    );
  });
});
