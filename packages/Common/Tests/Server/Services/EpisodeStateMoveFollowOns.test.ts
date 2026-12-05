import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import AlertEpisodeStateTimeline from "../../../Models/DatabaseModels/AlertEpisodeStateTimeline";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentEpisodeStateTimeline from "../../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService, {
  MemberAlertsMoved,
} from "../../../Server/Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../../Server/Services/AlertEpisodeStateTimelineService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService, {
  MemberIncidentsMoved,
} from "../../../Server/Services/IncidentEpisodeService";
import { LinkedAlertsMoved } from "../../../Server/Services/IncidentAlertService";
import IncidentEpisodeStateTimelineService from "../../../Server/Services/IncidentEpisodeStateTimelineService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import AlertStatesChange, {
  AlertMovedTogether,
  AlertStatesChangeResult,
} from "../../../Server/Utils/Alert/AlertStatesChange";
import IncidentStatesChange, {
  IncidentMovedTogether,
  IncidentStatesChangeResult,
} from "../../../Server/Utils/Incident/IncidentStatesChange";
import ProjectScopedReferenceValidator from "../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import logger from "../../../Server/Utils/Logger";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../Types/ObjectID";
import { STATE_CHANGED_BY_EPISODE } from "../../../Utils/Monitor/StatusChangeNotes";
import { getJestSpyOn } from "../../Spy";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";

// Every refusal below is deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../Server/Utils/Logger");

/*
 * WHAT FOLLOWS AN EPISODE'S STATE CHANGE, BY THE ONE STATE MOVE RULE
 * (Common/Utils/StateMove):
 *
 *   - the cascade to its members: each incident or alert is moved only where
 *     its own timeline would take it - one in that state already, or past it
 *     (resolved on its own, or in a state of the project's own after
 *     Resolved), is left where it is. The report this pins: a resolved
 *     episode moved back up its list cascaded the move to its members as
 *     OneUptime. Every member is moved, a page of them at a time - not the
 *     newest 10,000 only - and an alert episode's alerts are moved together,
 *     a page at a time (AlertStatesChange, #12329);
 *   - the grouping rule's reopen goes through the timeline's own reopen
 *     (createReopen), and is the only change that does;
 *   - an update that writes an episode's state is held to the rule before
 *     anything is written, and an incident episode's is then recorded on its
 *     timeline like an alert episode's;
 *   - deleting a row of an episode's timeline - how a state set by mistake
 *     is put right, as for an incident or an alert - leaves the episode
 *     where its latest row puts it, resolvedAt with it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "7f000000-0000-4000-8000-000000000001",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "7f000000-0000-4000-8000-000000000002",
);

interface States {
  created: ObjectID;
  acknowledged: ObjectID;
  resolved: ObjectID;
  closed: ObjectID;
  all: Array<IncidentState | AlertState>;
}

// The alerts a move took together, as what is said of their move names them (#12717).
function alertsMovedTogether(
  alertIds: Array<ObjectID>,
): Array<AlertMovedTogether> {
  return alertIds.map((alertId: ObjectID): AlertMovedTogether => {
    return {
      alertId: alertId,
      previousStateId: alertId,
      numberDisplay: `#${alertId.toString().slice(-4)}`,
      link: `https://oneuptime.test/alerts/${alertId.toString()}`,
    };
  });
}

// The incidents a move took together, as what is said of their move names them (#12717).
function incidentsMovedTogether(
  incidentIds: Array<ObjectID>,
): Array<IncidentMovedTogether> {
  return incidentIds.map((incidentId: ObjectID): IncidentMovedTogether => {
    return {
      incidentId: incidentId,
      previousStateId: incidentId,
      numberDisplay: `#${incidentId.toString().slice(-4)}`,
      link: `https://oneuptime.test/incidents/${incidentId.toString()}`,
    };
  });
}

function statesOf<T extends IncidentState | AlertState>(
  makeState: () => T,
  prefix: string,
): States {
  const make: (index: number, name: string, resolved: boolean) => T = (
    index: number,
    name: string,
    resolved: boolean,
  ): T => {
    const state: T = makeState();
    state._id = `7f000000-0000-4000-8000-${prefix}${String(index).padStart(2, "0")}`;
    state.projectId = PROJECT_ID;
    state.name = name;
    state.order = index;
    state.isResolvedState = resolved;
    return state;
  };

  const all: Array<T> = [
    make(1, "Created", false),
    make(2, "Acknowledged", false),
    make(3, "Resolved", true),
    // A state of the project's own after Resolved.
    make(4, "Closed", false),
  ];

  return {
    created: new ObjectID(all[0]!._id!),
    acknowledged: new ObjectID(all[1]!._id!),
    resolved: new ObjectID(all[2]!._id!),
    closed: new ObjectID(all[3]!._id!),
    all: all,
  };
}

// A FindOperator's one value: what QueryHelper.any or greaterThan was given.
function valueOf(operator: FindOperator<unknown>): unknown {
  return Object.values(operator.objectLiteralParameters || {})[0];
}

/*
 * The members' reads, as the database answers a read a page at a time
 * (forEachBatchByKeyset): in the order of their ids, past the last one read.
 */
function stubMemberPages(service: unknown, members: Array<BaseModel>): void {
  getJestSpyOn(service, "findBy").mockImplementation((async (args: {
    query: Record<string, unknown>;
    limit?: number;
  }): Promise<Array<BaseModel>> => {
    const past: unknown = args.query["_id"];
    const after: string | null =
      past instanceof FindOperator ? String(valueOf(past)).toLowerCase() : null;

    return members
      .filter((member: BaseModel): boolean => {
        return after === null || member._id!.toString() > after;
      })
      .slice(0, args.limit ?? members.length);
  }) as never);
}

// The records a read asks for by their ids (QueryHelper.any).
function stubRecordsById(service: unknown, records: Array<BaseModel>): void {
  getJestSpyOn(service, "findBy").mockImplementation((async (args: {
    query: Record<string, unknown>;
  }): Promise<Array<BaseModel>> => {
    const ids: unknown = args.query["_id"];
    const wanted: Set<string> = new Set<string>(
      ((ids instanceof FindOperator ? valueOf(ids) : []) as Array<unknown>).map(
        (id: unknown): string => {
          return String(id).toLowerCase();
        },
      ),
    );

    return records.filter((record: BaseModel): boolean => {
      return wanted.has(record._id!.toString());
    });
  }) as never);
}

// Ids in the order a read by id returns them.
function idsInOrder(count: number): Array<ObjectID> {
  return Array.from({ length: count }, (): ObjectID => {
    return ObjectID.generate();
  }).sort((a: ObjectID, b: ObjectID): number => {
    return a.toString().localeCompare(b.toString());
  });
}

interface EpisodeKind {
  name: string;
  states: () => States;
  stubProjectStates: (states: States) => void;
  // The members, each in a state, in the order of their ids: stubs their reads.
  stubMembers: (states: Array<ObjectID | undefined>) => Array<ObjectID>;
  /*
   * Records each member move the cascade makes: for an alert episode, a
   * page of its alerts moved together. A move whose members `failOn` says
   * fails throws.
   */
  stubMemberMoves: (
    failOn?: (memberIds: Array<string>) => boolean,
  ) => Array<{ memberId: string; stateId: string }>;
  // Settles once the members are moved: an alert episode's with how many moved.
  cascade: (stateId: ObjectID) => Promise<unknown>;
  episodeService: unknown;
  timelineService: unknown;
  changeEpisodeState: (data: {
    stateId: ObjectID;
    isGroupingRuleReopen?: boolean;
  }) => Promise<void>;
  stateKey: string;
  stateRelation: string;
  makeEpisode: (stateId: ObjectID) => BaseModel;
  makeTimeline: (stateId: ObjectID, startsAt: Date) => BaseModel;
  stubIsResolved: (states: States) => void;
}

const INCIDENT_EPISODE: EpisodeKind = {
  name: "an incident episode",
  states: (): States => {
    return statesOf((): IncidentState => {
      return new IncidentState();
    }, "0000000001");
  },
  stubProjectStates: (states: States): void => {
    getJestSpyOn(
      IncidentStateService,
      "getAllIncidentStates",
    ).mockResolvedValue(states.all);
  },
  stubMembers: (memberStates: Array<ObjectID | undefined>): Array<ObjectID> => {
    const ids: Array<ObjectID> = idsInOrder(memberStates.length);

    stubMemberPages(
      IncidentEpisodeMemberService,
      ids.map((id: ObjectID): IncidentEpisodeMember => {
        const member: IncidentEpisodeMember = new IncidentEpisodeMember();
        member._id = id.toString();
        member.incidentId = id;
        return member;
      }),
    );
    stubRecordsById(
      IncidentService,
      ids.map((id: ObjectID, index: number): Incident => {
        const incident: Incident = new Incident();
        incident._id = id.toString();
        incident.projectId = PROJECT_ID;

        if (memberStates[index]) {
          incident.currentIncidentStateId = memberStates[index];
        }

        return incident;
      }),
    );

    return ids;
  },
  stubMemberMoves: (
    failOn?: (memberIds: Array<string>) => boolean,
  ): Array<{ memberId: string; stateId: string }> => {
    const moves: Array<{ memberId: string; stateId: string }> = [];

    getJestSpyOn(IncidentStatesChange, "change").mockImplementation(
      (async (data: {
        incidentIds: Array<ObjectID>;
        incidentStateId: ObjectID;
      }): Promise<IncidentStatesChangeResult> => {
        const memberIds: Array<string> = data.incidentIds.map(
          (incidentId: ObjectID): string => {
            return incidentId.toString();
          },
        );

        if (failOn?.(memberIds)) {
          throw new Error("The database went away.");
        }

        for (const memberId of memberIds) {
          moves.push({
            memberId: memberId,
            stateId: data.incidentStateId.toString(),
          });
        }

        return {
          movedIncidentIds: data.incidentIds,
          movedIncidents: incidentsMovedTogether(data.incidentIds),
          movedAloneIncidentIds: [],
          failedIncidentIds: [],
          followUp: Promise.resolve(),
          linkedAlertsMoved: Promise.resolve([]),
        };
      }) as never,
    );

    return moves;
  },
  cascade: async (stateId: ObjectID): Promise<number> => {
    return (
      await IncidentEpisodeService.cascadeStateToMemberIncidents({
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        incidentStateId: stateId,
      })
    ).count;
  },
  episodeService: IncidentEpisodeService,
  timelineService: IncidentEpisodeStateTimelineService,
  changeEpisodeState: (data: {
    stateId: ObjectID;
    isGroupingRuleReopen?: boolean;
  }): Promise<void> => {
    return IncidentEpisodeService.changeEpisodeState({
      projectId: PROJECT_ID,
      episodeId: EPISODE_ID,
      incidentStateId: data.stateId,
      notifyOwners: true,
      rootCause: undefined,
      props: { isRoot: true },
      isGroupingRuleReopen: data.isGroupingRuleReopen,
    });
  },
  stateKey: "currentIncidentStateId",
  stateRelation: "currentIncidentState",
  makeEpisode: (stateId: ObjectID): BaseModel => {
    const episode: IncidentEpisode = new IncidentEpisode();
    episode._id = EPISODE_ID.toString();
    episode.projectId = PROJECT_ID;
    episode.currentIncidentStateId = stateId;
    return episode;
  },
  makeTimeline: (stateId: ObjectID, startsAt: Date): BaseModel => {
    const row: IncidentEpisodeStateTimeline =
      new IncidentEpisodeStateTimeline();
    row._id = ObjectID.generate().toString();
    row.projectId = PROJECT_ID;
    row.incidentEpisodeId = EPISODE_ID;
    row.incidentStateId = stateId;
    row.startsAt = startsAt;
    return row;
  },
  stubIsResolved: (states: States): void => {
    getJestSpyOn(
      IncidentStateService,
      "isResolvedIncidentState",
    ).mockImplementation((async (data: {
      incidentStateId: ObjectID;
    }): Promise<boolean> => {
      return (
        data.incidentStateId.toString() === states.resolved.toString() ||
        data.incidentStateId.toString() === states.closed.toString()
      );
    }) as never);
  },
};

const ALERT_EPISODE: EpisodeKind = {
  name: "an alert episode",
  states: (): States => {
    return statesOf((): AlertState => {
      return new AlertState();
    }, "0000000002");
  },
  stubProjectStates: (states: States): void => {
    getJestSpyOn(AlertStateService, "getAllAlertStates").mockResolvedValue(
      states.all,
    );
  },
  stubMembers: (memberStates: Array<ObjectID | undefined>): Array<ObjectID> => {
    const ids: Array<ObjectID> = idsInOrder(memberStates.length);

    stubMemberPages(
      AlertEpisodeMemberService,
      ids.map((id: ObjectID): AlertEpisodeMember => {
        const member: AlertEpisodeMember = new AlertEpisodeMember();
        member._id = id.toString();
        member.alertId = id;
        return member;
      }),
    );
    stubRecordsById(
      AlertService,
      ids.map((id: ObjectID, index: number): Alert => {
        const alert: Alert = new Alert();
        alert._id = id.toString();
        alert.projectId = PROJECT_ID;

        if (memberStates[index]) {
          alert.currentAlertStateId = memberStates[index];
        }

        return alert;
      }),
    );

    return ids;
  },
  stubMemberMoves: (
    failOn?: (memberIds: Array<string>) => boolean,
  ): Array<{ memberId: string; stateId: string }> => {
    const moves: Array<{ memberId: string; stateId: string }> = [];

    getJestSpyOn(AlertStatesChange, "change").mockImplementation((async (data: {
      alertIds: Array<ObjectID>;
      alertStateId: ObjectID;
    }): Promise<AlertStatesChangeResult> => {
      const memberIds: Array<string> = data.alertIds.map(
        (alertId: ObjectID): string => {
          return alertId.toString();
        },
      );

      if (failOn?.(memberIds)) {
        throw new Error("The database went away.");
      }

      for (const memberId of memberIds) {
        moves.push({
          memberId: memberId,
          stateId: data.alertStateId.toString(),
        });
      }

      return {
        movedAlertIds: data.alertIds,
        movedAlerts: alertsMovedTogether(data.alertIds),
        movedAloneAlertIds: [],
        failedAlertIds: [],
        followUp: Promise.resolve(),
      };
    }) as never);

    return moves;
  },
  cascade: async (stateId: ObjectID): Promise<number> => {
    return (
      await AlertEpisodeService.cascadeStateToMemberAlerts({
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        alertStateId: stateId,
      })
    ).count;
  },
  episodeService: AlertEpisodeService,
  timelineService: AlertEpisodeStateTimelineService,
  changeEpisodeState: (data: {
    stateId: ObjectID;
    isGroupingRuleReopen?: boolean;
  }): Promise<void> => {
    return AlertEpisodeService.changeEpisodeState({
      projectId: PROJECT_ID,
      episodeId: EPISODE_ID,
      alertStateId: data.stateId,
      notifyOwners: true,
      rootCause: undefined,
      props: { isRoot: true },
      isGroupingRuleReopen: data.isGroupingRuleReopen,
    });
  },
  stateKey: "currentAlertStateId",
  stateRelation: "currentAlertState",
  makeEpisode: (stateId: ObjectID): BaseModel => {
    const episode: AlertEpisode = new AlertEpisode();
    episode._id = EPISODE_ID.toString();
    episode.projectId = PROJECT_ID;
    episode.currentAlertStateId = stateId;
    return episode;
  },
  makeTimeline: (stateId: ObjectID, startsAt: Date): BaseModel => {
    const row: AlertEpisodeStateTimeline = new AlertEpisodeStateTimeline();
    row._id = ObjectID.generate().toString();
    row.projectId = PROJECT_ID;
    row.alertEpisodeId = EPISODE_ID;
    row.alertStateId = stateId;
    row.startsAt = startsAt;
    return row;
  },
  stubIsResolved: (states: States): void => {
    getJestSpyOn(AlertStateService, "isResolvedAlertState").mockImplementation(
      (async (data: { alertStateId: ObjectID }): Promise<boolean> => {
        return (
          data.alertStateId.toString() === states.resolved.toString() ||
          data.alertStateId.toString() === states.closed.toString()
        );
      }) as never,
    );
  },
};

const KINDS: Array<EpisodeKind> = [INCIDENT_EPISODE, ALERT_EPISODE];

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(KINDS)("$name", (kind: EpisodeKind) => {
  let states: States;

  beforeEach(() => {
    states = kind.states();
    kind.stubProjectStates(states);
  });

  describe("moves its members only where their own timelines take them", () => {
    test("into Acknowledged: the open member moves, the acknowledged, resolved and closed ones stay", async () => {
      const [open, acknowledged, resolved, closed] = kind.stubMembers([
        states.created,
        states.acknowledged,
        states.resolved,
        states.closed,
      ]) as [ObjectID, ObjectID, ObjectID, ObjectID];
      const moves: Array<{ memberId: string; stateId: string }> =
        kind.stubMemberMoves();

      await kind.cascade(states.acknowledged);

      expect(moves).toEqual([
        { memberId: open.toString(), stateId: states.acknowledged.toString() },
      ]);
      for (const untouched of [acknowledged, resolved, closed]) {
        expect(
          moves.find((move: { memberId: string }) => {
            return move.memberId === untouched.toString();
          }),
        ).toBeUndefined();
      }
    });

    test("into Resolved: every member not resolved yet moves; one in a state after Resolved stays", async () => {
      const [open, acknowledged] = kind.stubMembers([
        states.created,
        states.acknowledged,
        states.resolved,
        states.closed,
      ]) as [ObjectID, ObjectID, ObjectID, ObjectID];
      const moves: Array<{ memberId: string; stateId: string }> =
        kind.stubMemberMoves();

      await kind.cascade(states.resolved);

      expect(moves).toEqual([
        { memberId: open.toString(), stateId: states.resolved.toString() },
        {
          memberId: acknowledged.toString(),
          stateId: states.resolved.toString(),
        },
      ]);
    });

    test("back up the list - the grouping rule's reopen - no member is moved back", async () => {
      kind.stubMembers([states.acknowledged, states.resolved, states.closed]);
      const moves: Array<{ memberId: string; stateId: string }> =
        kind.stubMemberMoves();

      await kind.cascade(states.created);

      expect(moves).toEqual([]);
    });

    test("a member with no state yet, or in a state the list does not hold, is moved", async () => {
      const [stateless, unlisted] = kind.stubMembers([
        undefined,
        ObjectID.generate(),
      ]) as [ObjectID, ObjectID];
      const moves: Array<{ memberId: string; stateId: string }> =
        kind.stubMemberMoves();

      await kind.cascade(states.resolved);

      expect(
        moves.map((move: { memberId: string }) => {
          return move.memberId;
        }),
      ).toEqual([stateless.toString(), unlisted.toString()]);
    });

    test("a move that still fails is logged, and the other members go on", async () => {
      // Two pages of members: an alert episode moves each page together.
      const ids: Array<ObjectID> = kind.stubMembers(
        Array.from({ length: 1001 }, (): ObjectID => {
          return states.created;
        }),
      );
      const first: string = ids[0]!.toString();
      const moves: Array<{ memberId: string; stateId: string }> =
        kind.stubMemberMoves((memberIds: Array<string>): boolean => {
          return memberIds.includes(first);
        });

      // Settles rather than throws: an alert episode's says how many moved.
      await kind.cascade(states.acknowledged);

      const moved: Array<string> = moves.map((move: { memberId: string }) => {
        return move.memberId;
      });
      expect(moved).not.toContain(first);
      // The member on the second page.
      expect(moved).toContain(ids[1000]!.toString());
      expect(logger.error).toHaveBeenCalled();
    });

    test("every member is moved, however many: not the newest 10,000 only", async () => {
      const ids: Array<ObjectID> = kind.stubMembers(
        Array.from({ length: 10_001 }, (): ObjectID => {
          return states.created;
        }),
      );
      const moves: Array<{ memberId: string; stateId: string }> =
        kind.stubMemberMoves();

      await kind.cascade(states.resolved);

      expect(
        moves.map((move: { memberId: string }) => {
          return move.memberId;
        }),
      ).toEqual(
        ids.map((id: ObjectID): string => {
          return id.toString();
        }),
      );
    });
  });

  describe("changes its state through its timeline", () => {
    function stubTimelineWrites(lastStateId: ObjectID): {
      creates: ReturnType<typeof getJestSpyOn>;
      reopens: ReturnType<typeof getJestSpyOn>;
    } {
      getJestSpyOn(kind.timelineService, "findOneBy").mockResolvedValue(
        kind.makeTimeline(lastStateId, new Date("2026-10-11T08:00:00.000Z")),
      );

      return {
        creates: getJestSpyOn(kind.timelineService, "create").mockResolvedValue(
          undefined as never,
        ),
        reopens: getJestSpyOn(
          kind.timelineService,
          "createReopen",
        ).mockResolvedValue(undefined as never),
      };
    }

    test("a change is a plain create of a timeline row, held to the rule", async () => {
      const writes: ReturnType<typeof stubTimelineWrites> = stubTimelineWrites(
        states.created,
      );

      await kind.changeEpisodeState({ stateId: states.resolved });

      expect(writes.creates).toHaveBeenCalledTimes(1);
      expect(writes.reopens).not.toHaveBeenCalled();
    });

    test("the grouping rule's reopen goes through the timeline's reopen", async () => {
      const writes: ReturnType<typeof stubTimelineWrites> = stubTimelineWrites(
        states.resolved,
      );

      await kind.changeEpisodeState({
        stateId: states.created,
        isGroupingRuleReopen: true,
      });

      expect(writes.reopens).toHaveBeenCalledTimes(1);
      expect(writes.creates).not.toHaveBeenCalled();
    });

    test("the state it is in already is no change: nothing is written", async () => {
      const writes: ReturnType<typeof stubTimelineWrites> = stubTimelineWrites(
        states.resolved,
      );

      await kind.changeEpisodeState({ stateId: states.resolved });

      expect(writes.creates).not.toHaveBeenCalled();
      expect(writes.reopens).not.toHaveBeenCalled();
    });
  });

  describe("an update that writes its state", () => {
    const MEMBER_PROPS: DatabaseCommonInteractionProps = {
      userId: ObjectID.generate(),
      tenantId: PROJECT_ID,
    };

    function beforeUpdate(
      data: Record<string, unknown>,
      props: DatabaseCommonInteractionProps = MEMBER_PROPS,
    ): Promise<unknown> {
      return (
        kind.episodeService as {
          onBeforeUpdate: (updateBy: UpdateBy<BaseModel>) => Promise<unknown>;
        }
      ).onBeforeUpdate({
        query: { _id: EPISODE_ID.toString() },
        data: data,
        props: props,
      } as unknown as UpdateBy<BaseModel>);
    }

    function stubEpisodeIn(stateId: ObjectID): ReturnType<typeof getJestSpyOn> {
      // The state and severity the update names are the project's.
      stubProjectDirectory({});
      getJestSpyOn(
        ProjectScopedReferenceValidator,
        "validateUpdateReferences",
      ).mockResolvedValue(undefined as never);

      return getJestSpyOn(
        kind.episodeService,
        "findRowsAndHoldUpdateToThem",
      ).mockResolvedValue([kind.makeEpisode(stateId)] as never);
    }

    test("back up the list is refused before anything is written, with the timeline's sentence", async () => {
      stubEpisodeIn(states.resolved);

      await expect(
        beforeUpdate({ [kind.stateKey]: states.acknowledged }),
      ).rejects.toThrow(
        `Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of ${kind === INCIDENT_EPISODE ? "incident" : "alert"} states.`,
      );
    });

    test("from a state of the project's own after Resolved, back to Resolved, is refused", async () => {
      stubEpisodeIn(states.closed);

      await expect(
        beforeUpdate({
          [kind.stateRelation]: { _id: states.resolved.toString() },
        }),
      ).rejects.toThrow(
        "Episode cannot transition to Resolved state from Closed state",
      );
    });

    test("down the list is taken", async () => {
      stubEpisodeIn(states.acknowledged);

      await beforeUpdate({ [kind.stateKey]: states.resolved });
    });

    test("an update that writes no state is not read for it", async () => {
      const rowsRead: ReturnType<typeof getJestSpyOn> = stubEpisodeIn(
        states.resolved,
      );

      await beforeUpdate({ title: "Checkout is slow" });

      expect(rowsRead).not.toHaveBeenCalled();
    });

    test("OneUptime's own writes of its state, carried over from the timeline, are not held to it again", async () => {
      stubEpisodeIn(states.resolved);
      const statesRead: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
        kind === INCIDENT_EPISODE ? IncidentStateService : AlertStateService,
        kind === INCIDENT_EPISODE
          ? "getAllIncidentStates"
          : "getAllAlertStates",
      ).mockResolvedValue(states.all as never);

      // Back up the list, as a grouping rule's reopen carries it over: taken.
      await beforeUpdate({ [kind.stateKey]: states.created }, { isRoot: true });

      expect(statesRead).not.toHaveBeenCalled();
    });

    test("once saved, the state is recorded on its timeline, as OneUptime, for each episode written", async () => {
      const changes: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
        kind.episodeService,
        "changeEpisodeState",
      ).mockResolvedValue(undefined as never);

      await (
        kind.episodeService as {
          onUpdateSuccess: (
            onUpdate: { updateBy: UpdateBy<BaseModel>; carryForward: unknown },
            ids: Array<ObjectID>,
          ) => Promise<unknown>;
        }
      ).onUpdateSuccess(
        {
          updateBy: {
            query: {},
            data: { [kind.stateKey]: states.resolved },
            props: MEMBER_PROPS,
          } as unknown as UpdateBy<BaseModel>,
          carryForward: null,
        },
        [EPISODE_ID],
      );

      expect(changes).toHaveBeenCalledTimes(1);
      const change: Record<string, unknown> = changes.mock.calls[0]![0];
      expect(String(change["episodeId"])).toBe(EPISODE_ID.toString());
      expect(
        String(
          change[
            kind === INCIDENT_EPISODE ? "incidentStateId" : "alertStateId"
          ],
        ),
      ).toBe(states.resolved.toString());
      expect(change["props"]).toEqual({ isRoot: true });
      expect(change["isGroupingRuleReopen"]).toBeUndefined();
    });

    test("OneUptime's own carried-over write records nothing more", async () => {
      const changes: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
        kind.episodeService,
        "changeEpisodeState",
      ).mockResolvedValue(undefined as never);

      await (
        kind.episodeService as {
          onUpdateSuccess: (
            onUpdate: { updateBy: UpdateBy<BaseModel>; carryForward: unknown },
            ids: Array<ObjectID>,
          ) => Promise<unknown>;
        }
      ).onUpdateSuccess(
        {
          updateBy: {
            query: {},
            data: { [kind.stateKey]: states.resolved },
            props: { isRoot: true },
          } as unknown as UpdateBy<BaseModel>,
          carryForward: null,
        },
        [EPISODE_ID],
      );

      expect(changes).not.toHaveBeenCalled();
    });
  });

  describe("deleting a row of its timeline puts it where its latest row is", () => {
    async function deleteSettlesOn(data: {
      latestStateId: ObjectID;
      resolvedAt: Date | null;
    }): Promise<Record<string, unknown>> {
      const latestAt: Date = new Date("2026-10-11T07:30:00.000Z");
      kind.stubIsResolved(states);

      getJestSpyOn(kind.timelineService, "findOneBy").mockResolvedValue(
        kind.makeTimeline(data.latestStateId, latestAt),
      );
      getJestSpyOn(kind.episodeService, "findOneById").mockResolvedValue({
        resolvedAt: data.resolvedAt,
      } as never);
      const writes: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
        kind.episodeService,
        "updateOneBy",
      ).mockResolvedValue(1 as never);

      await (
        kind.timelineService as {
          onDeleteSuccess: (
            onDelete: { deleteBy: unknown; carryForward: unknown },
            ids: Array<ObjectID>,
          ) => Promise<unknown>;
        }
      ).onDeleteSuccess({ deleteBy: {}, carryForward: EPISODE_ID }, []);

      expect(writes).toHaveBeenCalledTimes(1);
      const write: {
        query: Record<string, unknown>;
        data: Record<string, unknown>;
        props: DatabaseCommonInteractionProps;
      } = writes.mock.calls[0]![0];
      expect(write.query).toEqual({ _id: EPISODE_ID.toString() });
      expect(write.props).toEqual({ isRoot: true });

      return { ...write.data, latestAt };
    }

    test("the row that resolved it deleted: it is open again, and resolvedAt is cleared", async () => {
      const written: Record<string, unknown> = await deleteSettlesOn({
        latestStateId: states.acknowledged,
        resolvedAt: new Date("2026-10-11T09:00:00.000Z"),
      });

      expect(String(written[kind.stateKey])).toBe(
        states.acknowledged.toString(),
      );
      expect(written["resolvedAt"]).toBeNull();
    });

    test("still resolved: it keeps the time it was resolved at", async () => {
      const written: Record<string, unknown> = await deleteSettlesOn({
        latestStateId: states.resolved,
        resolvedAt: new Date("2026-10-11T09:00:00.000Z"),
      });

      expect(String(written[kind.stateKey])).toBe(states.resolved.toString());
      expect("resolvedAt" in written).toBe(false);
    });

    test("resolved again by the delete - its reopen undone - it takes the time its latest row started", async () => {
      const written: Record<string, unknown> = await deleteSettlesOn({
        latestStateId: states.closed,
        resolvedAt: null,
      });

      expect(String(written[kind.stateKey])).toBe(states.closed.toString());
      expect(written["resolvedAt"]).toEqual(written["latestAt"]);
    });
  });
});

/*
 * AN ALERT EPISODE'S ALERTS ARE MOVED TOGETHER (AlertStatesChange, #12329):
 * a page of them at a time, as OneUptime, with the episode named as the
 * cause - not one by one, each a row of its timeline written on its own and
 * a post to Slack and Microsoft Teams.
 */
describe("an alert episode's alerts are moved together", () => {
  let states: States;
  let change: ReturnType<typeof getJestSpyOn>;

  beforeEach(() => {
    states = ALERT_EPISODE.states();
    ALERT_EPISODE.stubProjectStates(states);
    change = getJestSpyOn(AlertStatesChange, "change").mockResolvedValue({
      movedAlertIds: [],
      movedAlerts: alertsMovedTogether([]),
      movedAloneAlertIds: [],
      failedAlertIds: [],
      followUp: Promise.resolve(),
    } as never);
  });

  test("a page of them at a time, as OneUptime, with the episode as the cause", async () => {
    const ids: Array<ObjectID> = ALERT_EPISODE.stubMembers(
      Array.from({ length: 2500 }, (): ObjectID => {
        return states.created;
      }),
    );

    await ALERT_EPISODE.cascade(states.resolved);

    expect(
      change.mock.calls.map((call: Array<{ alertIds: Array<ObjectID> }>) => {
        return call[0]!.alertIds.length;
      }),
    ).toEqual([1000, 1000, 500]);
    expect(change.mock.calls[0]![0]).toEqual({
      projectId: PROJECT_ID,
      alertStateId: states.resolved,
      alertIds: ids.slice(0, 1000),
      rootCause: STATE_CHANGED_BY_EPISODE,
    });
  });

  test("an alert there already, or past it, is not handed on", async () => {
    const [open] = ALERT_EPISODE.stubMembers([
      states.created,
      states.resolved,
      states.closed,
    ]) as [ObjectID, ObjectID, ObjectID];

    await ALERT_EPISODE.cascade(states.resolved);

    expect(change).toHaveBeenCalledTimes(1);
    expect(change.mock.calls[0]![0].alertIds).toEqual([open]);
  });

  test("a page of alerts that are all there already hands on nothing", async () => {
    ALERT_EPISODE.stubMembers([states.resolved, states.closed]);

    await ALERT_EPISODE.cascade(states.resolved);

    expect(change).not.toHaveBeenCalled();
  });

  test("the project's states are read once, however many pages", async () => {
    ALERT_EPISODE.stubMembers(
      Array.from({ length: 2001 }, (): ObjectID => {
        return states.created;
      }),
    );

    await ALERT_EPISODE.cascade(states.resolved);

    expect(change).toHaveBeenCalledTimes(3);
    expect(AlertStateService.getAllAlertStates).toHaveBeenCalledTimes(1);
  });

  test("an episode with no alerts reads no states and moves nothing", async () => {
    ALERT_EPISODE.stubMembers([]);

    await ALERT_EPISODE.cascade(states.resolved);

    expect(AlertStateService.getAllAlertStates).not.toHaveBeenCalled();
    expect(change).not.toHaveBeenCalled();
  });

  /*
   * How many moved, for the episode's own change to say once, wherever it
   * is posted (#12682): each alert's move is posted to its own channels only.
   */
  describe("says how many of its alerts moved", () => {
    async function cascadeCounting(stateId: ObjectID): Promise<number> {
      return (
        await AlertEpisodeService.cascadeStateToMemberAlerts({
          projectId: PROJECT_ID,
          episodeId: EPISODE_ID,
          alertStateId: stateId,
        })
      ).count;
    }

    test("together and on their own, every page of them; not those that failed", async () => {
      ALERT_EPISODE.stubMembers(
        Array.from({ length: 2500 }, (): ObjectID => {
          return states.created;
        }),
      );

      // Of each page: one moved on its own, one failed, the rest together.
      change.mockImplementation((async (data: {
        alertIds: Array<ObjectID>;
      }): Promise<AlertStatesChangeResult> => {
        return {
          movedAlertIds: data.alertIds.slice(2),
          movedAlerts: alertsMovedTogether(data.alertIds.slice(2)),
          movedAloneAlertIds: data.alertIds.slice(0, 1),
          failedAlertIds: data.alertIds.slice(1, 2),
          followUp: Promise.resolve(),
        };
      }) as never);

      await expect(cascadeCounting(states.resolved)).resolves.toBe(2500 - 3);
    });

    test("those there already are not counted: they did not move", async () => {
      ALERT_EPISODE.stubMembers([
        states.created,
        states.acknowledged,
        states.resolved,
        states.closed,
      ]);
      change.mockImplementation((async (data: {
        alertIds: Array<ObjectID>;
      }): Promise<AlertStatesChangeResult> => {
        return {
          movedAlertIds: data.alertIds,
          movedAlerts: alertsMovedTogether(data.alertIds),
          movedAloneAlertIds: [],
          failedAlertIds: [],
          followUp: Promise.resolve(),
        };
      }) as never);

      await expect(cascadeCounting(states.resolved)).resolves.toBe(2);
    });

    test("a page that cannot be moved counts none, and the next page is still moved and counted", async () => {
      ALERT_EPISODE.stubMembers(
        Array.from({ length: 1500 }, (): ObjectID => {
          return states.created;
        }),
      );

      let pages: number = 0;

      change.mockImplementation((async (data: {
        alertIds: Array<ObjectID>;
      }): Promise<AlertStatesChangeResult> => {
        pages += 1;

        if (pages === 1) {
          throw new Error("The database went away.");
        }

        return {
          movedAlertIds: data.alertIds,
          movedAlerts: alertsMovedTogether(data.alertIds),
          movedAloneAlertIds: [],
          failedAlertIds: [],
          followUp: Promise.resolve(),
        };
      }) as never);

      await expect(cascadeCounting(states.resolved)).resolves.toBe(500);
      expect(logger.error).toHaveBeenCalled();
    });

    test("an episode with no alerts moved none", async () => {
      ALERT_EPISODE.stubMembers([]);

      await expect(cascadeCounting(states.resolved)).resolves.toBe(0);
    });

    test("hands back the alerts moved together, every page of them, for the channels that hear of them (#12717)", async () => {
      ALERT_EPISODE.stubMembers(
        Array.from({ length: 2500 }, (): ObjectID => {
          return states.created;
        }),
      );

      // Of each page: one moved on its own, one failed, the rest together.
      change.mockImplementation((async (data: {
        alertIds: Array<ObjectID>;
      }): Promise<AlertStatesChangeResult> => {
        return {
          movedAlertIds: data.alertIds.slice(2),
          movedAlerts: alertsMovedTogether(data.alertIds.slice(2)),
          movedAloneAlertIds: data.alertIds.slice(0, 1),
          failedAlertIds: data.alertIds.slice(1, 2),
          followUp: Promise.resolve(),
        };
      }) as never);

      const moved: MemberAlertsMoved =
        await AlertEpisodeService.cascadeStateToMemberAlerts({
          projectId: PROJECT_ID,
          episodeId: EPISODE_ID,
          alertStateId: states.resolved,
        });

      expect(moved.count).toBe(2500 - 3);

      /*
       * Those moved together, three pages of them: one moved on its own
       * told its channels itself, and one that failed did not move.
       */
      expect(moved.together).toHaveLength(2500 - 6);
      expect(
        new Set(
          moved.together.map((alert: AlertMovedTogether): string => {
            return alert.alertId.toString();
          }),
        ).size,
      ).toBe(2500 - 6);
    });
  });
});

/*
 * AN INCIDENT EPISODE'S INCIDENTS ARE MOVED TOGETHER TOO (#12683): a page of
 * them at a time (IncidentStatesChange), as OneUptime - as they always
 * were - with the episode as the cause, and how many moved said back for
 * the episode's own change to say.
 */
describe("an incident episode's incidents are moved together", () => {
  let states: States;
  let change: ReturnType<typeof getJestSpyOn>;

  beforeEach(() => {
    states = INCIDENT_EPISODE.states();
    INCIDENT_EPISODE.stubProjectStates(states);
    change = getJestSpyOn(IncidentStatesChange, "change").mockImplementation(
      (async (data: {
        incidentIds: Array<ObjectID>;
      }): Promise<IncidentStatesChangeResult> => {
        return {
          movedIncidentIds: data.incidentIds,
          movedIncidents: incidentsMovedTogether(data.incidentIds),
          movedAloneIncidentIds: [],
          failedIncidentIds: [],
          followUp: Promise.resolve(),
          linkedAlertsMoved: Promise.resolve([]),
        };
      }) as never,
    );
  });

  test("REGRESSION: a page of them at a time, as OneUptime, with the episode as the cause - not one change each", async () => {
    const ids: Array<ObjectID> = INCIDENT_EPISODE.stubMembers(
      Array.from({ length: 2500 }, (): ObjectID => {
        return states.created;
      }),
    );
    const eachOnItsOwn: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      IncidentService,
      "changeIncidentState",
    ).mockResolvedValue(undefined as never);

    await INCIDENT_EPISODE.cascade(states.resolved);

    expect(
      change.mock.calls.map((call: Array<{ incidentIds: Array<ObjectID> }>) => {
        return call[0]!.incidentIds.length;
      }),
    ).toEqual([1000, 1000, 500]);
    expect(change.mock.calls[0]![0]).toEqual({
      projectId: PROJECT_ID,
      incidentStateId: states.resolved,
      incidentIds: ids.slice(0, 1000),
      rootCause: STATE_CHANGED_BY_EPISODE,
    });
    expect(eachOnItsOwn).not.toHaveBeenCalled();
  });

  test("an incident there already, or past it, is not handed on; a page of them all there hands on nothing", async () => {
    const [open] = INCIDENT_EPISODE.stubMembers([
      states.created,
      states.resolved,
      states.closed,
    ]) as [ObjectID, ObjectID, ObjectID];

    await INCIDENT_EPISODE.cascade(states.resolved);

    expect(change).toHaveBeenCalledTimes(1);
    expect(change.mock.calls[0]![0].incidentIds).toEqual([open]);

    change.mockClear();
    INCIDENT_EPISODE.stubMembers([states.resolved, states.closed]);

    await INCIDENT_EPISODE.cascade(states.resolved);

    expect(change).not.toHaveBeenCalled();
  });

  test("says how many moved, together and on their own, every page of them; not those that failed", async () => {
    INCIDENT_EPISODE.stubMembers(
      Array.from({ length: 1500 }, (): ObjectID => {
        return states.created;
      }),
    );

    change.mockImplementation((async (data: {
      incidentIds: Array<ObjectID>;
    }): Promise<IncidentStatesChangeResult> => {
      return {
        movedIncidentIds: data.incidentIds.slice(2),
        movedIncidents: incidentsMovedTogether(data.incidentIds.slice(2)),
        movedAloneIncidentIds: data.incidentIds.slice(0, 1),
        failedIncidentIds: data.incidentIds.slice(1, 2),
        followUp: Promise.resolve(),
        linkedAlertsMoved: Promise.resolve([]),
      };
    }) as never);

    await expect(INCIDENT_EPISODE.cascade(states.resolved)).resolves.toBe(
      1500 - 2,
    );
  });

  test("hands back the alerts linked to the incidents moved together, every page's, once they have moved (#12738)", async () => {
    INCIDENT_EPISODE.stubMembers(
      Array.from({ length: 1500 }, (): ObjectID => {
        return states.created;
      }),
    );

    let page: number = 0;

    change.mockImplementation((async (data: {
      incidentIds: Array<ObjectID>;
    }): Promise<IncidentStatesChangeResult> => {
      page += 1;
      const linked: LinkedAlertsMoved = {
        alertState: new AlertState(),
        isResolving: true,
        moved: page,
        together: [],
      };

      return {
        movedIncidentIds: data.incidentIds,
        movedIncidents: incidentsMovedTogether(data.incidentIds),
        movedAloneIncidentIds: [],
        failedIncidentIds: [],
        followUp: Promise.resolve(),
        linkedAlertsMoved: Promise.resolve([linked]),
      };
    }) as never);

    const moved: MemberIncidentsMoved =
      await IncidentEpisodeService.cascadeStateToMemberIncidents({
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        incidentStateId: states.resolved,
      });

    // Two pages: each one's linked alerts, in the order they moved.
    expect(
      (await moved.linkedAlertsMoved).map(
        (entry: LinkedAlertsMoved): number => {
          return entry.moved;
        },
      ),
    ).toEqual([1, 2]);
  });

  test("hands back the incidents moved together, every page of them, for the channels that hear of them (#12717)", async () => {
    INCIDENT_EPISODE.stubMembers(
      Array.from({ length: 1500 }, (): ObjectID => {
        return states.created;
      }),
    );

    // Of each page: one moved on its own, one failed, the rest together.
    change.mockImplementation((async (data: {
      incidentIds: Array<ObjectID>;
    }): Promise<IncidentStatesChangeResult> => {
      return {
        movedIncidentIds: data.incidentIds.slice(2),
        movedIncidents: incidentsMovedTogether(data.incidentIds.slice(2)),
        movedAloneIncidentIds: data.incidentIds.slice(0, 1),
        failedIncidentIds: data.incidentIds.slice(1, 2),
        followUp: Promise.resolve(),
        linkedAlertsMoved: Promise.resolve([]),
      };
    }) as never);

    const moved: MemberIncidentsMoved =
      await IncidentEpisodeService.cascadeStateToMemberIncidents({
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        incidentStateId: states.resolved,
      });

    expect(moved.count).toBe(1500 - 2);

    // Those moved together, two pages of them.
    expect(moved.together).toHaveLength(1500 - 4);
    expect(
      new Set(
        moved.together.map((incident: IncidentMovedTogether): string => {
          return incident.incidentId.toString();
        }),
      ).size,
    ).toBe(1500 - 4);
  });

  test("a page that cannot be moved counts none, and the next page is still moved and counted", async () => {
    INCIDENT_EPISODE.stubMembers(
      Array.from({ length: 1500 }, (): ObjectID => {
        return states.created;
      }),
    );

    let pages: number = 0;

    change.mockImplementation((async (data: {
      incidentIds: Array<ObjectID>;
    }): Promise<IncidentStatesChangeResult> => {
      pages += 1;

      if (pages === 1) {
        throw new Error("The database went away.");
      }

      return {
        movedIncidentIds: data.incidentIds,
        movedIncidents: incidentsMovedTogether(data.incidentIds),
        movedAloneIncidentIds: [],
        failedIncidentIds: [],
        followUp: Promise.resolve(),
        linkedAlertsMoved: Promise.resolve([]),
      };
    }) as never);

    await expect(INCIDENT_EPISODE.cascade(states.resolved)).resolves.toBe(500);
    expect(logger.error).toHaveBeenCalled();
  });

  test("the project's states are read once, however many pages; an episode with no incidents reads none and moves none", async () => {
    INCIDENT_EPISODE.stubMembers(
      Array.from({ length: 2001 }, (): ObjectID => {
        return states.created;
      }),
    );

    await INCIDENT_EPISODE.cascade(states.resolved);

    expect(change).toHaveBeenCalledTimes(3);
    expect(IncidentStateService.getAllIncidentStates).toHaveBeenCalledTimes(1);

    jest.clearAllMocks();
    INCIDENT_EPISODE.stubMembers([]);

    await expect(INCIDENT_EPISODE.cascade(states.resolved)).resolves.toBe(0);
    expect(IncidentStateService.getAllIncidentStates).not.toHaveBeenCalled();
    expect(change).not.toHaveBeenCalled();
  });
});

/*
 * AN EPISODE'S CHANGE IS CARRIED OVER TO ITS MEMBERS ONCE (#12329): by its
 * timeline's own hook. changeEpisodeState no longer runs the cascade a
 * second time, which read every member again and moved none of them.
 */
describe.each(KINDS)(
  "$name's change is carried over to its members once",
  (kind: EpisodeKind) => {
    test("changeEpisodeState writes the row of its timeline, and moves no member itself", async () => {
      const states: States = kind.states();
      kind.stubProjectStates(states);

      getJestSpyOn(kind.timelineService, "findOneBy").mockResolvedValue(
        kind.makeTimeline(states.created, new Date("2026-10-11T08:00:00.000Z")),
      );
      const creates: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
        kind.timelineService,
        "create",
      ).mockResolvedValue(undefined as never);
      const cascades: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
        kind.episodeService,
        kind === INCIDENT_EPISODE
          ? "cascadeStateToMemberIncidents"
          : "cascadeStateToMemberAlerts",
      ).mockResolvedValue({ count: 0, together: [] } as never);

      await kind.changeEpisodeState({ stateId: states.resolved });

      expect(creates).toHaveBeenCalledTimes(1);
      // The timeline's hook carries it over; the create is stubbed here.
      expect(cascades).not.toHaveBeenCalled();
    });
  },
);
