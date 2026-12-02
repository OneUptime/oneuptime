import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Semaphore from "../../../Server/Infrastructure/Semaphore";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertMeasurementValueService from "../../../Server/Services/AlertMeasurementValueService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import IncidentAlertService from "../../../Server/Services/IncidentAlertService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentMeasurementValueService from "../../../Server/Services/IncidentMeasurementValueService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import IncidentStateTimelineService from "../../../Server/Services/IncidentStateTimelineService";
import AIIncidentPostmortemRunner from "../../../Server/Utils/AI/SRE/IncidentPostmortemRunner";
import InvestigationGrader from "../../../Server/Utils/AI/SRE/InvestigationGrader";
import FormFollowUp, {
  FormFollowUpStateChange,
} from "../../../Server/Utils/Form/FormFollowUp";
import URL from "../../../Types/API/URL";
import FormTargetType from "../../../Types/Form/FormTargetType";
import ObjectID from "../../../Types/ObjectID";
import {
  ALERT_STATE_IDS,
  INCIDENT_STATE_IDS,
  mockProjectStates,
} from "../TestingUtils/Services/ProjectStatesHelper";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";

jest.mock("../../../Server/Utils/Logger");

/*
 * A RECORD'S MOVE INTO ANOTHER STATE TELLS THE PEOPLE FOLLOWING ITS REQUEST.
 *
 * Somebody who sent a form with follow-ups on is emailed whenever the
 * incident, alert or maintenance event the form created moves into another
 * state (FormFollowUp.tellOfStateChange) - from the state timeline services,
 * in the background, for exactly the moves the record's chat announcement
 * is refreshed for:
 *
 *   - a move of the record's current state: never the state it is created
 *     in, which the email that came with the submission already covers;
 *   - never a row filled in back in its timeline - a correction, which ends
 *     where the row after it starts, and is no state the record is in.
 *
 * The database is stubbed; FormFollowUp is watched, not run - its own suite
 * (Utils/Form/FormFollowUp) says whom it tells and when it tells nobody.
 * The maintenance event's moves are run in its own harness
 * (ScheduledMaintenanceStateChangeByPlace).
 */

type Hook = (...args: Array<unknown>) => Promise<unknown>;

function hookOf(service: unknown, name: string): Hook {
  return (service as Record<string, Hook>)[name]!.bind(service);
}

const PROJECT_ID: ObjectID = ObjectID.generate();
const INCIDENT_ID: ObjectID = ObjectID.generate();
const ALERT_ID: ObjectID = ObjectID.generate();
const STARTS_AT: Date = new Date("2026-11-28T10:00:00.000Z");
const NEXT_STARTS_AT: Date = new Date("2026-11-28T11:00:00.000Z");

let told: Array<FormFollowUpStateChange>;

beforeEach(() => {
  told = [];

  jest
    .spyOn(FormFollowUp, "tellOfStateChangeInBackground")
    .mockImplementation((change: FormFollowUpStateChange): void => {
      told.push(change);
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("IncidentStateTimelineService: the people following the incident's request", () => {
  beforeEach(() => {
    mockProjectStates();

    jest.spyOn(IncidentService, "updateOneBy").mockResolvedValue(1 as never);
    jest
      .spyOn(IncidentStateTimelineService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentStateService, "findOneBy")
      .mockImplementation((async (data: {
        query: { _id: string };
      }): Promise<IncidentState> => {
        const state: IncidentState = new IncidentState();
        state._id = data.query._id;
        state.name =
          data.query._id === INCIDENT_STATE_IDS.created.toString()
            ? "Identified"
            : "Acknowledged";
        state.isCreatedState =
          data.query._id === INCIDENT_STATE_IDS.created.toString();
        return state;
      }) as never);
    jest.spyOn(IncidentService, "getIncidentNumber").mockResolvedValue({
      number: 42,
      numberWithPrefix: "INC-42",
    } as never);
    jest
      .spyOn(IncidentService, "getIncidentLinkInDashboard")
      .mockResolvedValue(URL.fromString("https://oneuptime.test/inc-42"));
    jest
      .spyOn(IncidentService, "refreshIncidentMetrics")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentMeasurementValueService, "recomputeForIncident")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentAlertService, "cascadeIncidentStateToLinkedAlerts")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);

    // What a resolve does besides: the incident holds no monitors here.
    jest.spyOn(IncidentService, "findOneBy").mockResolvedValue(null as never);
    jest
      .spyOn(AIIncidentPostmortemRunner, "draftPostmortemOnResolve")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(InvestigationGrader, "gradeInvestigationOnResolve")
      .mockResolvedValue(undefined as never);

    const timelineService: Record<string, () => Promise<unknown>> =
      IncidentStateTimelineService as unknown as Record<
        string,
        () => Promise<unknown>
      >;
    jest
      .spyOn(timelineService, "isLastIncidentState")
      .mockResolvedValue(false as never);
    jest
      .spyOn(timelineService, "autoAssignIncidentCommander")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(timelineService, "trackSlaStateChange")
      .mockResolvedValue(undefined as never);
  });

  function row(stateId: ObjectID): IncidentStateTimeline {
    const timeline: IncidentStateTimeline = new IncidentStateTimeline();
    timeline._id = ObjectID.generate().toString();
    timeline.projectId = PROJECT_ID;
    timeline.incidentId = INCIDENT_ID;
    timeline.incidentStateId = stateId;
    timeline.startsAt = STARTS_AT;
    return timeline;
  }

  async function change(data: {
    to: ObjectID;
    before: IncidentStateTimeline | null;
    after: IncidentStateTimeline | null;
  }): Promise<void> {
    const created: IncidentStateTimeline = row(data.to);

    // A row with a row after it ends where that one starts: filled in back.
    if (data.after) {
      created.endsAt = NEXT_STARTS_AT;
    }

    await hookOf(IncidentStateTimelineService, "onCreateSuccess")(
      {
        createBy: { data: created, props: { isRoot: true } },
        carryForward: {
          statusTimelineBeforeThisStatus: data.before,
          statusTimelineAfterThisStatus: data.after,
          mutex: null,
        },
      },
      created,
    );
  }

  test("are told when the incident moves into another state, of that state", async () => {
    await change({
      to: INCIDENT_STATE_IDS.acknowledged,
      before: row(INCIDENT_STATE_IDS.created),
      after: null,
    });

    expect(told).toEqual([
      {
        recordType: FormTargetType.Incident,
        recordId: INCIDENT_ID,
        projectId: PROJECT_ID,
        stateId: INCIDENT_STATE_IDS.acknowledged,
      },
    ]);
  });

  test("are told when it is resolved, and when it is reopened", async () => {
    await change({
      to: INCIDENT_STATE_IDS.resolved,
      before: row(INCIDENT_STATE_IDS.acknowledged),
      after: null,
    });
    await change({
      to: INCIDENT_STATE_IDS.acknowledged,
      before: row(INCIDENT_STATE_IDS.resolved),
      after: null,
    });

    expect(
      told.map((move: FormFollowUpStateChange): string => {
        return move.stateId.toString();
      }),
    ).toEqual([
      INCIDENT_STATE_IDS.resolved.toString(),
      INCIDENT_STATE_IDS.acknowledged.toString(),
    ]);
  });

  test("are not told of the state the incident is created in: the email that came with their request covers it", async () => {
    await change({ to: INCIDENT_STATE_IDS.created, before: null, after: null });

    expect(told).toEqual([]);
  });

  test("are not told of a state filled in back in the timeline, between two others", async () => {
    await change({
      to: INCIDENT_STATE_IDS.acknowledged,
      before: row(INCIDENT_STATE_IDS.created),
      after: row(INCIDENT_STATE_IDS.resolved),
    });

    expect(told).toEqual([]);
  });

  test("are not told of a state written before the first one", async () => {
    await change({
      to: INCIDENT_STATE_IDS.acknowledged,
      before: null,
      after: row(INCIDENT_STATE_IDS.created),
    });

    expect(told).toEqual([]);
  });
});

describe("AlertStateTimelineService: the people following the alert's request", () => {
  beforeEach(() => {
    mockProjectStates();

    jest.spyOn(AlertService, "updateOneBy").mockResolvedValue(1 as never);
    jest
      .spyOn(AlertStateTimelineService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertStateService, "findOneBy")
      .mockImplementation((async (data: {
        query: { _id: string };
      }): Promise<AlertState> => {
        const state: AlertState = new AlertState();
        state._id = data.query._id;
        state.name = "Acknowledged";
        return state;
      }) as never);
    jest
      .spyOn(AlertStateService, "isResolvedAlertState")
      .mockResolvedValue(false);
    jest
      .spyOn(AlertStateService, "isAcknowledgedAlertState")
      .mockResolvedValue(false);
    jest.spyOn(AlertService, "getAlertNumber").mockResolvedValue({
      number: 12,
      numberWithPrefix: "AL-12",
    } as never);
    jest
      .spyOn(AlertService, "getAlertLinkInDashboard")
      .mockResolvedValue(URL.fromString("https://oneuptime.test/al-12"));
    jest
      .spyOn(AlertService, "refreshAlertMetrics")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertMeasurementValueService, "recomputeForAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined as never);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);

    jest
      .spyOn(
        AlertStateTimelineService as unknown as Record<
          string,
          () => Promise<unknown>
        >,
        "isLastAlertState",
      )
      .mockResolvedValue(false as never);
  });

  function row(stateId: ObjectID): AlertStateTimeline {
    const timeline: AlertStateTimeline = new AlertStateTimeline();
    timeline._id = ObjectID.generate().toString();
    timeline.projectId = PROJECT_ID;
    timeline.alertId = ALERT_ID;
    timeline.alertStateId = stateId;
    timeline.startsAt = STARTS_AT;
    return timeline;
  }

  async function change(data: {
    to: ObjectID;
    before: AlertStateTimeline | null;
    after: AlertStateTimeline | null;
  }): Promise<void> {
    const created: AlertStateTimeline = row(data.to);

    if (data.after) {
      created.endsAt = NEXT_STARTS_AT;
    }

    await hookOf(AlertStateTimelineService, "onCreateSuccess")(
      {
        createBy: { data: created, props: { isRoot: true } },
        carryForward: {
          statusTimelineBeforeThisStatus: data.before,
          statusTimelineAfterThisStatus: data.after,
          mutex: null,
        },
      },
      created,
    );
  }

  test("are told when the alert moves into another state, of that state", async () => {
    await change({
      to: ALERT_STATE_IDS.acknowledged,
      before: row(ALERT_STATE_IDS.created),
      after: null,
    });

    expect(told).toEqual([
      {
        recordType: FormTargetType.Alert,
        recordId: ALERT_ID,
        projectId: PROJECT_ID,
        stateId: ALERT_STATE_IDS.acknowledged,
      },
    ]);
  });

  test("are not told of the state the alert is created in", async () => {
    await change({ to: ALERT_STATE_IDS.created, before: null, after: null });

    expect(told).toEqual([]);
  });

  test("are not told of a state filled in back in the timeline", async () => {
    await change({
      to: ALERT_STATE_IDS.acknowledged,
      before: row(ALERT_STATE_IDS.created),
      after: row(ALERT_STATE_IDS.resolved),
    });

    expect(told).toEqual([]);
  });
});

// White space, which formatting may move: the guard reads the code without it.
const WHITE_SPACE: RegExp = /\s+/g;

describe("every state timeline a form's record has tells the people following its request", () => {
  const SERVICES_DIR: string = path.resolve(
    __dirname,
    "../../../Server/Services",
  );

  test.each([
    [
      "IncidentStateTimelineService.ts",
      "FormTargetType.Incident",
      "createdItem.incidentId",
      "createdItem.incidentStateId",
    ],
    [
      "AlertStateTimelineService.ts",
      "FormTargetType.Alert",
      "createdItem.alertId",
      "createdItem.alertStateId",
    ],
    [
      "ScheduledMaintenanceStateTimelineService.ts",
      "FormTargetType.ScheduledMaintenance",
      "createdItem.scheduledMaintenanceId",
      "createdItem.scheduledMaintenanceStateId",
    ],
  ])(
    "%s tells them for the moves its chat announcement is refreshed for, and no other",
    (file: string, recordType: string, recordId: string, stateId: string) => {
      const source: string = fs.readFileSync(
        path.join(SERVICES_DIR, file),
        "utf8",
      );

      const calls: Array<number> = [];
      let at: number = source.indexOf("FormFollowUp.tellOfStateChange");

      while (at > -1) {
        calls.push(at);
        at = source.indexOf("FormFollowUp.tellOfStateChange", at + 1);
      }

      // Once, in the background: the change never waits for an email.
      expect(calls).toHaveLength(1);

      const call: string = source
        .slice(calls[0], source.indexOf("});", calls[0]))
        .replace(WHITE_SPACE, "");

      expect(call).toContain("FormFollowUp.tellOfStateChangeInBackground({");
      expect(call).toContain(`recordType:${recordType},`);
      expect(call).toContain(`recordId:${recordId},`);
      expect(call).toContain("projectId:createdItem.projectId,");
      expect(call).toContain(`stateId:${stateId}`);

      /*
       * In the block that refreshes the record's chat announcement: the
       * nearest `if` before the call guards both, and it asks for a move of
       * the current state that is not the record's first.
       */
      const before: string = source.slice(0, calls[0]);
      const guard: string = before
        .slice(before.lastIndexOf("if ("))
        .replace(WHITE_SPACE, "");

      expect(guard).toContain(
        "onCreate.carryForward.statusTimelineBeforeThisStatus&&",
      );
      expect(
        guard.includes("!createdItem.endsAt&&") ||
          guard.startsWith("if(isCurrentState&&"),
      ).toBe(true);
      expect(guard).toContain(
        "WorkspaceRecordAnnouncementCard.refreshInBackground(",
      );
    },
  );
});
