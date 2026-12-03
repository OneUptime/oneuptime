import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentSla from "Common/Models/DatabaseModels/IncidentSla";
import IncidentSlaRule from "Common/Models/DatabaseModels/IncidentSlaRule";
import IncidentSlaDue, {
  IncidentSlaNoteKind,
} from "Common/Server/Utils/Incident/IncidentSlaDue";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import OneUptimeDate from "Common/Types/Date";
import IncidentSlaStatus from "Common/Types/Incident/IncidentSlaStatus";
import ObjectID from "Common/Types/ObjectID";

/*
 * THE SLA JOBS REACH EVERY SLA WITH SOMETHING DUE (#12331).
 *
 * IncidentSla:CheckSlaBreaches and IncidentSla:SendNoteReminders read, each
 * minute, a page of the ids of the open SLAs with something due, each page
 * after the last id of the one before, and then the SLAs of the page, and
 * decide each as they always did. They used to read up to 10,000 open SLAs,
 * newest first, so past that many the oldest were never checked or
 * reminded.
 *
 * Through a tick of each real job, with the service's reads answered from a
 * list of due SLAs as Postgres would answer them:
 *
 *   - every due SLA is reached, 1,234 of them, a page of 500 at a time;
 *   - the run reads what is due at one moment, the one it started at;
 *   - nothing due reads no SLA;
 *   - the job's deadline stops it between two SLAs, and the rest wait for
 *     the next run;
 *   - an SLA named but not due by the JavaScript is left as it is;
 *   - one SLA that fails, or one kind of reminder that fails, stops nothing
 *     else, as before;
 *   - with 20,000 open SLAs, the breach of the oldest, and its reminder,
 *     come in the first run. The service answers those from a world of
 *     SLAs, the read the jobs made before #12331 included - the newest
 *     10,000 open SLAs - and through that read the jobs never reached it.
 *
 * The jobs register through RunCron at import time, so the Cron util is
 * mocked to capture their handlers (as the other App/Tests/Workers/Jobs
 * suites do).
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentSlaService", () => {
  return {
    __esModule: true,
    default: {
      findIdsDueForBreachCheck: jest.fn(),
      getSlasNeedingBreachCheck: jest.fn(),
      findIdsDueForNoteReminder: jest.fn(),
      getIncidentsNeedingInternalNoteReminder: jest.fn(),
      getIncidentsNeedingPublicNoteReminder: jest.fn(),
      updateOneById: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      findOwners: jest.fn(),
      getIncidentLinkInDashboard: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      getOwners: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/UserNotificationSettingService", () => {
  return {
    __esModule: true,
    default: {
      sendUserNotification: jest.fn(),
      addIncidentSlaBreachedNotificationSettings: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentInternalNoteService", () => {
  return {
    __esModule: true,
    default: {
      create: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentPublicNoteService", () => {
  return {
    __esModule: true,
    default: {
      create: jest.fn(),
    },
  };
});

import IncidentInternalNoteService from "Common/Server/Services/IncidentInternalNoteService";
import IncidentPublicNoteService from "Common/Server/Services/IncidentPublicNoteService";
import IncidentService from "Common/Server/Services/IncidentService";
import IncidentSlaService from "Common/Server/Services/IncidentSlaService";
import ProjectService from "Common/Server/Services/ProjectService";
import logger from "Common/Server/Utils/Logger";
import "../../../../FeatureSet/Workers/Jobs/IncidentSla/CheckSlaBreaches";
import "../../../../FeatureSet/Workers/Jobs/IncidentSla/SendNoteReminders";

const CHECK_SLA_BREACHES: string = "IncidentSla:CheckSlaBreaches";
const SEND_NOTE_REMINDERS: string = "IncidentSla:SendNoteReminders";

const PROJECT_ID: ObjectID = new ObjectID(
  "12331000-0000-4000-8000-0000000000ff",
);

// The moment a run starts at: the clock moves on a second each time it is read after.
const START: Date = new Date("2026-12-03T10:00:00.000Z");
const MINUTE: number = 60 * 1000;

function at(offsetInMs: number): Date {
  return new Date(START.getTime() + offsetInMs);
}

// Ids in _id order: the order Postgres hands them out in.
function dueIds(count: number, from: number = 0): Array<ObjectID> {
  return Array.from({ length: count }, (_value: unknown, index: number) => {
    return new ObjectID(
      `12331000-0000-4000-8000-${(from + index).toString().padStart(12, "0")}`,
    );
  });
}

function stringsOf(ids: Array<ObjectID>): Array<string> {
  return ids.map((id: ObjectID): string => {
    return id.toString();
  });
}

// The ids after `afterId`, `limit` of them: the page Postgres would give.
function pageOf(
  ids: Array<ObjectID>,
  afterId: ObjectID | null,
  limit: number,
): Array<ObjectID> {
  return ids
    .filter((id: ObjectID): boolean => {
      return afterId === null || id.toString() > afterId.toString();
    })
    .slice(0, limit);
}

interface PageRead {
  kind?: IncidentSlaNoteKind;
  now: Date;
  afterId: string | null;
  limit: number;
}

const slaService: {
  findIdsDueForBreachCheck: jest.Mock;
  getSlasNeedingBreachCheck: jest.Mock;
  findIdsDueForNoteReminder: jest.Mock;
  getIncidentsNeedingInternalNoteReminder: jest.Mock;
  getIncidentsNeedingPublicNoteReminder: jest.Mock;
  updateOneById: jest.Mock;
} = IncidentSlaService as unknown as {
  findIdsDueForBreachCheck: jest.Mock;
  getSlasNeedingBreachCheck: jest.Mock;
  findIdsDueForNoteReminder: jest.Mock;
  getIncidentsNeedingInternalNoteReminder: jest.Mock;
  getIncidentsNeedingPublicNoteReminder: jest.Mock;
  updateOneById: jest.Mock;
};

// Every page of ids read, in order.
let pageReads: Array<PageRead> = [];
// The ids of the SLAs written, in order.
let written: Array<string> = [];

function recordPageRead(data: {
  kind?: IncidentSlaNoteKind;
  now: Date;
  afterId: ObjectID | null;
  limit: number;
}): void {
  pageReads.push({
    ...(data.kind ? { kind: data.kind } : {}),
    now: data.now,
    afterId: data.afterId ? data.afterId.toString() : null,
    limit: data.limit,
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  pageReads = [];
  written = [];

  let clockReads: number = 0;
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return at(1000 * clockReads++);
  });

  slaService.updateOneById.mockImplementation(
    async (data: { id: ObjectID }): Promise<void> => {
      written.push(data.id.toString());
    },
  );

  (IncidentService.findOneById as jest.Mock).mockImplementation(
    async (): Promise<Incident> => {
      const incident: Incident = new Incident();
      incident._id = ObjectID.generate().toString();
      incident.title = "Checkout is down";
      incident.incidentNumber = 7;
      incident.incidentNumberWithPrefix = "INC-7";
      incident.isPrivate = false;
      return incident;
    },
  );
  (IncidentInternalNoteService.create as jest.Mock).mockResolvedValue({});
  (IncidentPublicNoteService.create as jest.Mock).mockResolvedValue({});

  // Nobody to tell of a breach: a breach is written, and its notice ends there.
  (IncidentService.findOwners as jest.Mock).mockResolvedValue([]);
  (ProjectService.getOwners as jest.Mock).mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function slaOf(data: {
  id: ObjectID;
  startedAt: Date;
  resolutionDeadline?: Date;
  lastInternalNoteReminderSentAt?: Date;
  lastPublicNoteReminderSentAt?: Date;
}): IncidentSla {
  const rule: IncidentSlaRule = new IncidentSlaRule();
  rule.name = "Critical incidents";
  rule.atRiskThresholdInPercentage = 80;
  rule.internalNoteReminderIntervalInMinutes = 30;
  rule.internalNoteReminderTemplate = "Internal update for {{incidentTitle}}";
  rule.publicNoteReminderIntervalInMinutes = 60;
  rule.publicNoteReminderTemplate = "Public update for {{incidentTitle}}";

  const sla: IncidentSla = new IncidentSla();
  sla._id = data.id.toString();
  sla.projectId = PROJECT_ID;
  sla.incidentId = new ObjectID(
    `12331000-0000-4000-9000-${data.id.toString().slice(-12)}`,
  );
  sla.status = IncidentSlaStatus.OnTrack;
  sla.slaStartedAt = data.startedAt;

  if (data.resolutionDeadline) {
    sla.resolutionDeadline = data.resolutionDeadline;
  }

  if (data.lastInternalNoteReminderSentAt) {
    sla.lastInternalNoteReminderSentAt = data.lastInternalNoteReminderSentAt;
  }

  if (data.lastPublicNoteReminderSentAt) {
    sla.lastPublicNoteReminderSentAt = data.lastPublicNoteReminderSentAt;
  }

  sla.incidentSlaRule = rule;

  return sla;
}

describe("IncidentSla:CheckSlaBreaches", () => {
  /*
   * The due SLAs, as Postgres names them. Each is 80% through its time to
   * resolve at the start - so it goes At Risk - unless it is one the SQL
   * names a minute early, which the JavaScript leaves as it is.
   */
  function answerBreachChecks(data: {
    due: Array<ObjectID>;
    aMinuteEarly?: Set<string>;
  }): void {
    slaService.findIdsDueForBreachCheck.mockImplementation(
      async (read: {
        now: Date;
        afterId: ObjectID | null;
        limit: number;
      }): Promise<Array<ObjectID>> => {
        recordPageRead(read);
        return pageOf(data.due, read.afterId, read.limit);
      },
    );

    slaService.getSlasNeedingBreachCheck.mockImplementation(
      async (read: { ids: Array<ObjectID> }): Promise<Array<IncidentSla>> => {
        return read.ids.map((id: ObjectID): IncidentSla => {
          const early: boolean = Boolean(data.aMinuteEarly?.has(id.toString()));

          return slaOf({
            id: id,
            startedAt: at((early ? -79 : -80) * MINUTE),
            resolutionDeadline: at((early ? 21 : 20) * MINUTE),
          });
        });
      },
    );
  }

  function tick(deadline?: JobDeadline): Promise<void> {
    return mockCapturedJobs[CHECK_SLA_BREACHES]!(deadline);
  }

  test("1,234 SLAs due: every one is checked, a page of 500 at a time, each page after the last id of the one before", async () => {
    const due: Array<ObjectID> = dueIds(1234);
    answerBreachChecks({ due: due });

    await tick();

    expect(pageReads).toEqual([
      { now: START, afterId: null, limit: 500 },
      { now: START, afterId: due[499]!.toString(), limit: 500 },
      { now: START, afterId: due[999]!.toString(), limit: 500 },
    ]);
    expect(
      slaService.getSlasNeedingBreachCheck.mock.calls.map(
        (call: Array<{ ids: Array<ObjectID> }>): number => {
          return call[0]!.ids.length;
        },
      ),
    ).toEqual([500, 500, 234]);

    // Every one went At Risk, the oldest included, each once.
    expect(written).toEqual(stringsOf(due));
    for (const call of slaService.updateOneById.mock.calls) {
      expect(call[0].data).toEqual({ status: IncidentSlaStatus.AtRisk });
    }
  });

  test("a last page of exactly 500 is followed by one empty read", async () => {
    const due: Array<ObjectID> = dueIds(500);
    answerBreachChecks({ due: due });

    await tick();

    expect(pageReads).toEqual([
      { now: START, afterId: null, limit: 500 },
      { now: START, afterId: due[499]!.toString(), limit: 500 },
    ]);
    expect(slaService.getSlasNeedingBreachCheck).toHaveBeenCalledTimes(1);
    expect(written).toHaveLength(500);
  });

  test("nothing due: one read of ids, and no SLA read", async () => {
    answerBreachChecks({ due: [] });

    await tick();

    expect(pageReads).toEqual([{ now: START, afterId: null, limit: 500 }]);
    expect(slaService.getSlasNeedingBreachCheck).not.toHaveBeenCalled();
    expect(slaService.updateOneById).not.toHaveBeenCalled();
  });

  test("an SLA named a minute early is left as it is, and checked again the next run", async () => {
    const due: Array<ObjectID> = dueIds(10);
    answerBreachChecks({
      due: due,
      aMinuteEarly: new Set(stringsOf(due.slice(0, 4))),
    });

    await tick();

    expect(written).toEqual(stringsOf(due.slice(4)));
  });

  test("the run's deadline stops it between two SLAs: no more are checked, and no more pages read", async () => {
    const due: Array<ObjectID> = dueIds(1234);
    answerBreachChecks({ due: due });

    const deadline: JobDeadline = new JobDeadline();
    slaService.updateOneById.mockImplementation(
      async (data: { id: ObjectID }): Promise<void> => {
        written.push(data.id.toString());

        if (written.length === 600) {
          deadline.end();
        }
      },
    );

    await tick(deadline);

    expect(written).toEqual(stringsOf(due.slice(0, 600)));
    expect(pageReads).toHaveLength(2);
  });

  test("an SLA that fails is logged, and the rest are checked", async () => {
    const due: Array<ObjectID> = dueIds(3);
    answerBreachChecks({ due: due });

    slaService.updateOneById.mockImplementation(
      async (data: { id: ObjectID }): Promise<void> => {
        if (data.id.toString() === due[1]!.toString()) {
          throw new Error("connection reset");
        }

        written.push(data.id.toString());
      },
    );

    await tick();

    expect(written).toEqual([due[0]!.toString(), due[2]!.toString()]);
    expect(logger.error).toHaveBeenCalledWith(
      `Error checking SLA breach for ${due[1]!.toString()}: Error: connection reset`,
      expect.anything(),
    );
  });
});

describe("IncidentSla:SendNoteReminders", () => {
  // The SLAs due each kind of reminder, as Postgres names them; each is due by the JavaScript too.
  function answerReminders(data: {
    internal: Array<ObjectID>;
    public: Array<ObjectID>;
  }): void {
    slaService.findIdsDueForNoteReminder.mockImplementation(
      async (read: {
        kind: IncidentSlaNoteKind;
        now: Date;
        afterId: ObjectID | null;
        limit: number;
      }): Promise<Array<ObjectID>> => {
        recordPageRead(read);
        return pageOf(data[read.kind], read.afterId, read.limit);
      },
    );

    const slasOf: (read: {
      ids: Array<ObjectID>;
      now: Date;
    }) => Promise<Array<IncidentSla>> = async (read: {
      ids: Array<ObjectID>;
      now: Date;
    }): Promise<Array<IncidentSla>> => {
      return read.ids.map((id: ObjectID): IncidentSla => {
        return slaOf({ id: id, startedAt: at(-2 * 60 * MINUTE) });
      });
    };

    slaService.getIncidentsNeedingInternalNoteReminder.mockImplementation(
      slasOf,
    );
    slaService.getIncidentsNeedingPublicNoteReminder.mockImplementation(slasOf);
  }

  function tick(deadline?: JobDeadline): Promise<void> {
    return mockCapturedJobs[SEND_NOTE_REMINDERS]!(deadline);
  }

  function notedSlas(service: { create: jest.Mock }): Array<string> {
    return service.create.mock.calls.map(
      (call: Array<{ data: { incidentId: ObjectID } }>): string => {
        return call[0]!.data.incidentId.toString().slice(-12);
      },
    );
  }

  test("1,234 SLAs due an internal reminder and 700 a public one: each gets its note, the internal ones first, a page of 500 at a time", async () => {
    const internal: Array<ObjectID> = dueIds(1234);
    const published: Array<ObjectID> = dueIds(700, 5000);
    answerReminders({ internal: internal, public: published });

    await tick();

    expect(pageReads).toEqual([
      { kind: "internal", now: START, afterId: null, limit: 500 },
      {
        kind: "internal",
        now: START,
        afterId: internal[499]!.toString(),
        limit: 500,
      },
      {
        kind: "internal",
        now: START,
        afterId: internal[999]!.toString(),
        limit: 500,
      },
      { kind: "public", now: START, afterId: null, limit: 500 },
      {
        kind: "public",
        now: START,
        afterId: published[499]!.toString(),
        limit: 500,
      },
    ]);

    // The page's SLAs, read at the run's moment.
    expect(
      slaService.getIncidentsNeedingInternalNoteReminder.mock.calls.map(
        (call: Array<{ ids: Array<ObjectID>; now: Date }>) => {
          return [call[0]!.ids.length, call[0]!.now];
        },
      ),
    ).toEqual([
      [500, START],
      [500, START],
      [234, START],
    ]);
    expect(
      slaService.getIncidentsNeedingPublicNoteReminder.mock.calls.map(
        (call: Array<{ ids: Array<ObjectID>; now: Date }>) => {
          return [call[0]!.ids.length, call[0]!.now];
        },
      ),
    ).toEqual([
      [500, START],
      [200, START],
    ]);

    const tailsOf: (ids: Array<ObjectID>) => Array<string> = (
      ids: Array<ObjectID>,
    ): Array<string> => {
      return ids.map((id: ObjectID): string => {
        return id.toString().slice(-12);
      });
    };

    expect(
      notedSlas(
        IncidentInternalNoteService as unknown as { create: jest.Mock },
      ),
    ).toEqual(tailsOf(internal));
    expect(
      notedSlas(IncidentPublicNoteService as unknown as { create: jest.Mock }),
    ).toEqual(tailsOf(published));
    expect(written).toEqual([...stringsOf(internal), ...stringsOf(published)]);
  });

  test("nothing due: one read of ids of each kind, and no SLA read", async () => {
    answerReminders({ internal: [], public: [] });

    await tick();

    expect(pageReads).toEqual([
      { kind: "internal", now: START, afterId: null, limit: 500 },
      { kind: "public", now: START, afterId: null, limit: 500 },
    ]);
    expect(
      slaService.getIncidentsNeedingInternalNoteReminder,
    ).not.toHaveBeenCalled();
    expect(
      slaService.getIncidentsNeedingPublicNoteReminder,
    ).not.toHaveBeenCalled();
    expect(IncidentInternalNoteService.create).not.toHaveBeenCalled();
    expect(IncidentPublicNoteService.create).not.toHaveBeenCalled();
  });

  test("the run's deadline stops it between two reminders, and the public ones wait for the next run", async () => {
    const internal: Array<ObjectID> = dueIds(1234);
    answerReminders({ internal: internal, public: dueIds(10, 5000) });

    const deadline: JobDeadline = new JobDeadline();
    slaService.updateOneById.mockImplementation(
      async (data: { id: ObjectID }): Promise<void> => {
        written.push(data.id.toString());

        if (written.length === 600) {
          deadline.end();
        }
      },
    );

    await tick(deadline);

    expect(written).toEqual(stringsOf(internal.slice(0, 600)));
    expect(
      pageReads.map((read: PageRead): IncidentSlaNoteKind | undefined => {
        return read.kind;
      }),
    ).toEqual(["internal", "internal"]);
    expect(IncidentPublicNoteService.create).not.toHaveBeenCalled();
  });

  test("when the internal reminders fail to read, the public ones are still sent, as before", async () => {
    const published: Array<ObjectID> = dueIds(3, 5000);
    answerReminders({ internal: dueIds(3), public: published });

    slaService.findIdsDueForNoteReminder.mockImplementation(
      async (read: {
        kind: IncidentSlaNoteKind;
        afterId: ObjectID | null;
        limit: number;
      }): Promise<Array<ObjectID>> => {
        if (read.kind === "internal") {
          throw new Error("connection reset");
        }

        return pageOf(published, read.afterId, read.limit);
      },
    );

    await tick();

    expect(logger.error).toHaveBeenCalledWith(
      "Error processing internal note reminders: Error: connection reset",
    );
    expect(IncidentInternalNoteService.create).not.toHaveBeenCalled();
    expect(IncidentPublicNoteService.create).toHaveBeenCalledTimes(3);
  });

  test("a reminder that fails is logged, and the rest are sent", async () => {
    const internal: Array<ObjectID> = dueIds(3);
    answerReminders({ internal: internal, public: [] });

    (IncidentInternalNoteService.create as jest.Mock)
      .mockResolvedValueOnce({})
      .mockRejectedValueOnce(new Error("connection reset"))
      .mockResolvedValueOnce({});

    await tick();

    expect(written).toEqual([internal[0]!.toString(), internal[2]!.toString()]);
    expect(logger.error).toHaveBeenCalledWith(
      `Error sending internal note reminder for SLA ${internal[1]!.toString()}: Error: connection reset`,
      expect.anything(),
    );
  });
});

/*
 * 20,000 OPEN SLAs, THE OLDEST ONE DUE.
 *
 * The oldest was opened 30 days ago: its resolution deadline passed a
 * minute ago, and its internal reminder is due. The other 19,999, opened
 * one a second since, have nothing due. The service answers from them as
 * Postgres would: the ids of the SLAs due (the ones the JavaScript acts on,
 * which the SQL names), a page's SLAs by id - and the read the jobs made
 * before #12331, the newest 10,000 open SLAs, as its default sort gave them.
 */
describe("with 20,000 open SLAs", () => {
  const OPEN: number = 20_000;

  interface WorldSla {
    id: ObjectID;
    createdAt: Date;
    startedAt: Date;
    resolutionDeadline: Date;
    lastInternalNoteReminderSentAt: Date;
    lastPublicNoteReminderSentAt: Date;
  }

  // In _id order; the oldest is the last of them.
  const world: Array<WorldSla> = dueIds(OPEN).map(
    (id: ObjectID, index: number): WorldSla => {
      if (index === OPEN - 1) {
        return {
          id: id,
          createdAt: at(-30 * 24 * 60 * MINUTE),
          startedAt: at(-30 * 24 * 60 * MINUTE),
          resolutionDeadline: at(-MINUTE),
          lastInternalNoteReminderSentAt: at(-31 * MINUTE),
          lastPublicNoteReminderSentAt: at(-MINUTE),
        };
      }

      return {
        id: id,
        createdAt: at(-(index + 1) * 1000),
        startedAt: at(-10 * MINUTE),
        resolutionDeadline: at(8 * 60 * MINUTE),
        lastInternalNoteReminderSentAt: at(-MINUTE),
        lastPublicNoteReminderSentAt: at(-MINUTE),
      };
    },
  );
  const oldest: WorldSla = world[OPEN - 1]!;

  // Each SLA's model, made once: the jobs only read them.
  const models: Map<string, IncidentSla> = new Map();

  const slaOfWorld: (record: WorldSla) => IncidentSla = (
    record: WorldSla,
  ): IncidentSla => {
    let sla: IncidentSla | undefined = models.get(record.id.toString());

    if (!sla) {
      sla = slaOf({
        id: record.id,
        startedAt: record.startedAt,
        resolutionDeadline: record.resolutionDeadline,
        lastInternalNoteReminderSentAt: record.lastInternalNoteReminderSentAt,
        lastPublicNoteReminderSentAt: record.lastPublicNoteReminderSentAt,
      });
      models.set(record.id.toString(), sla);
    }

    return sla;
  };

  // The read before #12331: the newest 10,000 open SLAs.
  const newestTenThousand: () => Array<WorldSla> = (): Array<WorldSla> => {
    return [...world]
      .sort((left: WorldSla, right: WorldSla): number => {
        return right.createdAt.getTime() - left.createdAt.getTime();
      })
      .slice(0, 10_000);
  };

  const recordsOf: (ids: Array<ObjectID>) => Array<WorldSla> = (
    ids: Array<ObjectID>,
  ): Array<WorldSla> => {
    const wanted: Set<string> = new Set(stringsOf(ids));

    return world.filter((record: WorldSla): boolean => {
      return wanted.has(record.id.toString());
    });
  };

  const isReminderDue: (data: {
    sla: IncidentSla;
    kind: IncidentSlaNoteKind;
    now: Date;
  }) => boolean = (data: {
    sla: IncidentSla;
    kind: IncidentSlaNoteKind;
    now: Date;
  }): boolean => {
    const internal: boolean = data.kind === "internal";

    return IncidentSlaDue.isNoteReminderDue({
      intervalInMinutes: internal
        ? data.sla.incidentSlaRule?.internalNoteReminderIntervalInMinutes
        : data.sla.incidentSlaRule?.publicNoteReminderIntervalInMinutes,
      lastSentAt: internal
        ? data.sla.lastInternalNoteReminderSentAt
        : data.sla.lastPublicNoteReminderSentAt,
      slaStartedAt: data.sla.slaStartedAt,
      now: data.now,
    });
  };

  beforeEach(() => {
    slaService.findIdsDueForBreachCheck.mockImplementation(
      async (read: {
        now: Date;
        afterId: ObjectID | null;
        limit: number;
      }): Promise<Array<ObjectID>> => {
        const due: Array<ObjectID> = world
          .filter((record: WorldSla): boolean => {
            return (
              IncidentSlaDue.getBreachCheck({
                sla: slaOfWorld(record),
                now: read.now,
              }) !== null
            );
          })
          .map((record: WorldSla): ObjectID => {
            return record.id;
          });

        return pageOf(due, read.afterId, read.limit);
      },
    );

    slaService.getSlasNeedingBreachCheck.mockImplementation(
      async (read?: { ids: Array<ObjectID> }): Promise<Array<IncidentSla>> => {
        return (read ? recordsOf(read.ids) : newestTenThousand()).map(
          slaOfWorld,
        );
      },
    );

    slaService.findIdsDueForNoteReminder.mockImplementation(
      async (read: {
        kind: IncidentSlaNoteKind;
        now: Date;
        afterId: ObjectID | null;
        limit: number;
      }): Promise<Array<ObjectID>> => {
        const due: Array<ObjectID> = world
          .filter((record: WorldSla): boolean => {
            return isReminderDue({
              sla: slaOfWorld(record),
              kind: read.kind,
              now: read.now,
            });
          })
          .map((record: WorldSla): ObjectID => {
            return record.id;
          });

        return pageOf(due, read.afterId, read.limit);
      },
    );

    for (const kind of ["internal", "public"] as Array<IncidentSlaNoteKind>) {
      const read: jest.Mock =
        kind === "internal"
          ? slaService.getIncidentsNeedingInternalNoteReminder
          : slaService.getIncidentsNeedingPublicNoteReminder;

      read.mockImplementation(
        async (page?: {
          ids: Array<ObjectID>;
          now: Date;
        }): Promise<Array<IncidentSla>> => {
          const now: Date = page ? page.now : OneUptimeDate.getCurrentDate();

          return (page ? recordsOf(page.ids) : newestTenThousand())
            .map(slaOfWorld)
            .filter((sla: IncidentSla): boolean => {
              return isReminderDue({ sla: sla, kind: kind, now: now });
            });
        },
      );
    }
  });

  test("the breach of the oldest is caught in the first run, and nothing else is written", async () => {
    // Not among the SLAs the read before took.
    expect(
      stringsOf(
        newestTenThousand().map((record: WorldSla): ObjectID => {
          return record.id;
        }),
      ),
    ).not.toContain(oldest.id.toString());

    await mockCapturedJobs[CHECK_SLA_BREACHES]!();

    expect(slaService.updateOneById.mock.calls).toEqual([
      [
        {
          id: oldest.id,
          data: {
            status: IncidentSlaStatus.ResolutionBreached,
            breachNotificationSentAt: START,
          },
          props: { isRoot: true },
        },
      ],
    ]);
  }, 60_000);

  test("the oldest gets its internal reminder in the first run, and nobody else a note", async () => {
    await mockCapturedJobs[SEND_NOTE_REMINDERS]!();

    expect(written).toEqual([oldest.id.toString()]);
    expect(
      (IncidentInternalNoteService.create as jest.Mock).mock.calls.map(
        (call: Array<{ data: { incidentId: ObjectID } }>): string => {
          return call[0]!.data.incidentId.toString();
        },
      ),
    ).toEqual([slaOfWorld(oldest).incidentId!.toString()]);
    expect(IncidentPublicNoteService.create).not.toHaveBeenCalled();
  }, 60_000);
});
