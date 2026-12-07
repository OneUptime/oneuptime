import IncidentSla from "../../../Models/DatabaseModels/IncidentSla";
import IncidentSlaRule from "../../../Models/DatabaseModels/IncidentSlaRule";
import IncidentSlaService from "../../../Server/Services/IncidentSlaService";
import IncidentSlaDue, {
  IncidentSlaDueStatement,
  IncidentSlaNoteKind,
} from "../../../Server/Utils/Incident/IncidentSlaDue";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import IncidentSlaStatus from "../../../Types/Incident/IncidentSlaStatus";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { FindOperator } from "typeorm";

jest.mock("../../../Server/Utils/Logger");

/*
 * THE SLA JOBS' READS (#12331).
 *
 * A job reads a page of the ids of the open SLAs with something due -
 * Postgres works them out by IncidentSlaDue's statements - and then the
 * SLAs of that page, with what it reads of each: the same columns as
 * before, now only those SLAs, in _id order. The note reminder reads keep
 * the SLAs a reminder is due for at the run's moment, as they always did.
 *
 * Whether the statements name the right SLAs is shown on Postgres
 * (IncidentSlaDuePostgres.test.ts). Here: what the service sends, and what
 * it makes of the answers.
 */

// The run's moment: years from the clock, so a read that looked at the clock would show it.
const NOW: Date = new Date("2020-01-01T10:00:00.000Z");
const MINUTE: number = 60 * 1000;
const DAY_IN_MS: number = 24 * 60 * MINUTE;

function at(offsetInMs: number): Date {
  return new Date(NOW.getTime() + offsetInMs);
}

function idOf(index: number): ObjectID {
  return new ObjectID(
    `12331000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
  );
}

function stringsOf(ids: Array<ObjectID>): Array<string> {
  return ids.map((id: ObjectID): string => {
    return id.toString();
  });
}

function parametersOf(operator: unknown): JSONObject {
  return ((operator as FindOperator<unknown>).objectLiteralParameters ||
    {}) as JSONObject;
}

function sqlOf(operator: unknown): string {
  const getSql: ((alias: string) => string) | undefined = (
    operator as FindOperator<unknown>
  ).getSql;

  return getSql ? getSql("column") : "";
}

// The values a condition sends.
function valuesOf(operator: unknown): Array<unknown> {
  return Object.values(parametersOf(operator)).flat();
}

interface FindByCall {
  query: JSONObject;
  select: JSONObject;
  sort: JSONObject;
  limit: number;
  skip: number;
  props: JSONObject;
}

/*
 * A kind of note reminder: its read, and the columns it reads. A type, not
 * an interface: describe.each's table rows must be Record<string, unknown>.
 */
type NoteReminderCase = {
  kind: IncidentSlaNoteKind;
  read: (data: {
    ids: Array<ObjectID>;
    now: Date;
  }) => Promise<Array<IncidentSla>>;
  interval:
    | "internalNoteReminderIntervalInMinutes"
    | "publicNoteReminderIntervalInMinutes";
  template: "internalNoteReminderTemplate" | "publicNoteReminderTemplate";
  lastSentAt: "lastInternalNoteReminderSentAt" | "lastPublicNoteReminderSentAt";
};

type QueryFunction = (
  sql: string,
  parameters: Array<unknown>,
) => Promise<unknown>;
type FindByFunction = (findBy: FindByCall) => Promise<Array<IncidentSla>>;

let query: Mock<QueryFunction>;
let findBy: Mock<FindByFunction>;

beforeEach(() => {
  query = jest.fn<QueryFunction>(async (): Promise<unknown> => {
    return [];
  });
  findBy = jest.fn<FindByFunction>(async (): Promise<Array<IncidentSla>> => {
    return [];
  });

  jest.spyOn(IncidentSlaService, "getRepository").mockReturnValue({
    manager: { query: query },
  } as never);
  jest.spyOn(IncidentSlaService, "findBy").mockImplementation(findBy as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function onlyFindBy(): FindByCall {
  expect(findBy).toHaveBeenCalledTimes(1);

  return findBy.mock.calls[0]![0];
}

describe("the ids of the open SLAs with something due", () => {
  test("a breach check's page: the statement IncidentSlaDue writes, sent with its parameters", async () => {
    const statement: IncidentSlaDueStatement =
      IncidentSlaDue.getBreachCheckStatement({
        now: NOW,
        afterId: idOf(7),
        limit: 500,
      });
    query.mockResolvedValue([{ _id: idOf(8).toString() }]);

    const ids: Array<ObjectID> =
      await IncidentSlaService.findIdsDueForBreachCheck({
        now: NOW,
        afterId: idOf(7),
        limit: 500,
      });

    expect(query).toHaveBeenCalledTimes(1);
    expect(query).toHaveBeenCalledWith(statement.sql, statement.parameters);
    expect(stringsOf(ids)).toEqual([idOf(8).toString()]);
  });

  test.each(["internal", "public"] as Array<IncidentSlaNoteKind>)(
    "a %s note reminder's page: the statement of that kind",
    async (kind: IncidentSlaNoteKind) => {
      const statement: IncidentSlaDueStatement =
        IncidentSlaDue.getNoteReminderStatement({
          kind: kind,
          now: NOW,
          afterId: null,
          limit: 250,
        });
      query.mockResolvedValue([
        { _id: idOf(1).toString() },
        { _id: idOf(2).toString() },
      ]);

      const ids: Array<ObjectID> =
        await IncidentSlaService.findIdsDueForNoteReminder({
          kind: kind,
          now: NOW,
          afterId: null,
          limit: 250,
        });

      expect(query).toHaveBeenCalledTimes(1);
      expect(query).toHaveBeenCalledWith(statement.sql, statement.parameters);
      expect(stringsOf(ids)).toEqual([idOf(1).toString(), idOf(2).toString()]);
    },
  );

  test("the ids come back in the order Postgres gives them, a row with no id left out", async () => {
    query.mockResolvedValue([
      { _id: idOf(3).toString() },
      { _id: null },
      {},
      { _id: idOf(9).toString() },
    ]);

    expect(
      stringsOf(
        await IncidentSlaService.findIdsDueForBreachCheck({
          now: NOW,
          afterId: null,
          limit: 500,
        }),
      ),
    ).toEqual([idOf(3).toString(), idOf(9).toString()]);
  });

  test("nothing due: no ids", async () => {
    expect(
      await IncidentSlaService.findIdsDueForNoteReminder({
        kind: "internal",
        now: NOW,
        afterId: null,
        limit: 500,
      }),
    ).toEqual([]);
  });
});

describe("the SLAs of a page", () => {
  const PAGE: Array<ObjectID> = [idOf(1), idOf(2), idOf(3)];

  test("an empty page reads nothing", async () => {
    expect(
      await IncidentSlaService.getSlasNeedingBreachCheck({ ids: [] }),
    ).toEqual([]);
    expect(
      await IncidentSlaService.getIncidentsNeedingInternalNoteReminder({
        ids: [],
        now: NOW,
      }),
    ).toEqual([]);
    expect(
      await IncidentSlaService.getIncidentsNeedingPublicNoteReminder({
        ids: [],
        now: NOW,
      }),
    ).toEqual([]);
    expect(findBy).not.toHaveBeenCalled();
  });

  test("a breach check reads the page's SLAs still open and On Track or At Risk, with what it read before, in _id order", async () => {
    const sla: IncidentSla = new IncidentSla();
    sla._id = idOf(2).toString();
    findBy.mockResolvedValue([sla]);

    expect(
      await IncidentSlaService.getSlasNeedingBreachCheck({ ids: PAGE }),
    ).toEqual([sla]);

    const call: FindByCall = onlyFindBy();

    // One parameter for the page's ids, however many.
    expect(sqlOf(call.query["_id"])).toContain("= ANY(CAST(");
    expect(valuesOf(call.query["_id"])).toEqual(stringsOf(PAGE));
    expect(sqlOf(call.query["resolvedAt"])).toBe("(column IS NULL)");
    expect(valuesOf(call.query["status"])).toEqual([
      IncidentSlaStatus.OnTrack,
      IncidentSlaStatus.AtRisk,
    ]);
    expect(Object.keys(call.query).sort()).toEqual([
      "_id",
      "resolvedAt",
      "status",
    ]);
    expect(call.select).toEqual({
      _id: true,
      incidentId: true,
      projectId: true,
      incidentSlaRuleId: true,
      incidentSlaRule: {
        atRiskThresholdInPercentage: true,
        name: true,
      },
      slaStartedAt: true,
      responseDeadline: true,
      resolutionDeadline: true,
      respondedAt: true,
      status: true,
      breachNotificationSentAt: true,
    });
    expect(call.sort).toEqual({ _id: SortOrder.Ascending });
    expect(call.limit).toBe(3);
    expect(call.skip).toBe(0);
    expect(call.props).toEqual({ isRoot: true });
  });

  describe.each<NoteReminderCase>([
    {
      kind: "internal" as IncidentSlaNoteKind,
      read: (data: {
        ids: Array<ObjectID>;
        now: Date;
      }): Promise<Array<IncidentSla>> => {
        return IncidentSlaService.getIncidentsNeedingInternalNoteReminder(data);
      },
      interval: "internalNoteReminderIntervalInMinutes" as const,
      template: "internalNoteReminderTemplate" as const,
      lastSentAt: "lastInternalNoteReminderSentAt" as const,
    },
    {
      kind: "public" as IncidentSlaNoteKind,
      read: (data: {
        ids: Array<ObjectID>;
        now: Date;
      }): Promise<Array<IncidentSla>> => {
        return IncidentSlaService.getIncidentsNeedingPublicNoteReminder(data);
      },
      interval: "publicNoteReminderIntervalInMinutes" as const,
      template: "publicNoteReminderTemplate" as const,
      lastSentAt: "lastPublicNoteReminderSentAt" as const,
    },
  ])("a $kind note reminder", (noteCase: NoteReminderCase) => {
    function slaOf(data: {
      index: number;
      intervalInMinutes: number | undefined;
      lastSentAt?: Date;
      startedAt?: Date;
    }): IncidentSla {
      const sla: IncidentSla = new IncidentSla();
      sla._id = idOf(data.index).toString();
      sla.slaStartedAt = data.startedAt || at(-DAY_IN_MS);

      if (data.lastSentAt) {
        sla[noteCase.lastSentAt] = data.lastSentAt;
      }

      const rule: IncidentSlaRule = new IncidentSlaRule();

      if (data.intervalInMinutes !== undefined) {
        rule[noteCase.interval] = data.intervalInMinutes;
      }

      sla.incidentSlaRule = rule;

      return sla;
    }

    test("reads the page's SLAs still open, with what it read before, in _id order", async () => {
      await noteCase.read({ ids: PAGE, now: NOW });

      const call: FindByCall = onlyFindBy();

      expect(sqlOf(call.query["_id"])).toContain("= ANY(CAST(");
      expect(valuesOf(call.query["_id"])).toEqual(stringsOf(PAGE));
      expect(sqlOf(call.query["resolvedAt"])).toBe("(column IS NULL)");
      expect(Object.keys(call.query).sort()).toEqual(["_id", "resolvedAt"]);
      expect(call.select).toEqual({
        _id: true,
        incidentId: true,
        projectId: true,
        incidentSlaRuleId: true,
        incidentSlaRule: {
          [noteCase.interval]: true,
          [noteCase.template]: true,
        },
        slaStartedAt: true,
        responseDeadline: true,
        resolutionDeadline: true,
        status: true,
        [noteCase.lastSentAt]: true,
      });
      expect(call.sort).toEqual({ _id: SortOrder.Ascending });
      expect(call.limit).toBe(3);
      expect(call.skip).toBe(0);
      expect(call.props).toEqual({ isRoot: true });
    });

    test("keeps the SLAs a reminder is due for at the run's moment", async () => {
      const due: IncidentSla = slaOf({
        index: 1,
        intervalInMinutes: 60,
        lastSentAt: at(-60 * MINUTE),
      });
      const firstDue: IncidentSla = slaOf({
        index: 2,
        intervalInMinutes: 30,
        startedAt: at(-30 * MINUTE),
      });
      const notYet: IncidentSla = slaOf({
        index: 3,
        intervalInMinutes: 60,
        lastSentAt: at(-59 * MINUTE),
      });
      const firstNotYet: IncidentSla = slaOf({
        index: 4,
        intervalInMinutes: 30,
        startedAt: at(-29 * MINUTE),
      });
      const noReminders: IncidentSla = slaOf({
        index: 5,
        intervalInMinutes: 0,
      });
      const noInterval: IncidentSla = slaOf({
        index: 6,
        intervalInMinutes: undefined,
      });
      findBy.mockResolvedValue([
        due,
        firstDue,
        notYet,
        firstNotYet,
        noReminders,
        noInterval,
      ]);

      expect(
        await noteCase.read({
          ids: [idOf(1), idOf(2), idOf(3), idOf(4), idOf(5), idOf(6)],
          now: NOW,
        }),
      ).toEqual([due, firstDue]);
    });
  });
});
