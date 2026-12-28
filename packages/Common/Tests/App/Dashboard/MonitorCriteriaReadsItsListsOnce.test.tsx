import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, configure, render, screen } from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import CappedListServer from "./CappedListServer";
import MonitorStepsView from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSteps/MonitorSteps";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import IncidentRole from "../../../Models/DatabaseModels/IncidentRole";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../../Models/DatabaseModels/Label";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";

/*
 * #12706: A MONITOR'S CRITERIA PAGE READS THE PROJECT'S STATUSES, SEVERITIES
 * AND INCIDENT ROLES ONCE A MINUTE, NOT ONCE A MONITOR.
 *
 * The read-only view of a monitor's steps (MonitorSteps) read four whole
 * lists each time it was drawn - the project's monitor statuses, incident
 * severities, alert severities and incident roles, every one, uncached -
 * and one after another. Now it reads them through ModelListCache, all
 * together with what the criteria hold by their ids (#10646):
 *
 *   - a second monitor's criteria, opened within the minute, read none of
 *     the four; what its own criteria hold, by id, is still its own;
 *   - each one's settings page drops its list when it changes one (the
 *     Incident Roles page as well, now), and the next view reads it again;
 *   - the lists are still the whole project's, archived values too: a
 *     criteria may name one archived since.
 *
 * ModelAPI answers from a project faked whole (CappedListServer).
 */

configure({ asyncUtilTimeout: 10000 });
jest.setTimeout(60000);

const PROJECT_ID: string = "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";

const OPERATIONAL_ID: string = "a0000000-0000-4000-8000-000000000001";
const OFFLINE_ID: string = "a0000000-0000-4000-8000-000000000002";
const INCIDENT_SEVERITY_ID: string = "a0000000-0000-4000-8000-000000000003";
const ALERT_SEVERITY_ID: string = "a0000000-0000-4000-8000-000000000004";
const POLICY_ID: string = "e0000000-0000-4000-8000-0000000000aa";

// The four lists the view reads whole.
const WHOLE_LISTS: Array<{
  new (): MonitorStatus | IncidentSeverity | AlertSeverity | IncidentRole;
}> = [MonitorStatus, IncidentSeverity, AlertSeverity, IncidentRole];

let server: CappedListServer;

beforeAll(() => {
  server = new CappedListServer();

  server.add(MonitorStatus, [
    {
      _id: OPERATIONAL_ID,
      name: "Operational",
      isOperationalState: true,
      priority: 1,
    },
    { _id: OFFLINE_ID, name: "Offline", isOfflineState: true, priority: 2 },
  ]);
  server.add(IncidentSeverity, [
    { _id: INCIDENT_SEVERITY_ID, name: "Critical", order: 1 },
  ]);
  server.add(AlertSeverity, [
    { _id: ALERT_SEVERITY_ID, name: "High", order: 1 },
  ]);
  server.add(IncidentRole, [
    {
      _id: "f0000000-0000-4000-8000-000000000001",
      name: "Incident Commander",
    },
  ]);
  server.add(OnCallDutyPolicy, [
    { _id: POLICY_ID, name: "Payments Escalation", isArchived: false },
  ]);
});

beforeEach(() => {
  server.calls.length = 0;
  server.install();
  ModelListCache.invalidateAll();
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  ModelListCache.invalidateAll();
});

// A Website monitor's steps, its incidents paging the policy.
function steps(): MonitorSteps {
  const monitorSteps: MonitorSteps = MonitorSteps.getDefaultMonitorSteps({
    monitorType: MonitorType.Website,
    monitorName: "Kiosk",
    defaultMonitorStatusId: new ObjectID(OPERATIONAL_ID),
    onlineMonitorStatusId: new ObjectID(OPERATIONAL_ID),
    offlineMonitorStatusId: new ObjectID(OFFLINE_ID),
    defaultIncidentSeverityId: new ObjectID(INCIDENT_SEVERITY_ID),
    defaultAlertSeverityId: new ObjectID(ALERT_SEVERITY_ID),
  });

  for (const step of monitorSteps.data?.monitorStepsInstanceArray || []) {
    for (const instance of step.data?.monitorCriteria.data
      ?.monitorCriteriaInstanceArray || []) {
      for (const incident of instance.data?.incidents || []) {
        incident.onCallPolicyIds = [new ObjectID(POLICY_ID)];
      }
    }
  }

  return monitorSteps;
}

// A monitor's criteria, drawn once what they read has landed.
async function showCriteria(): Promise<void> {
  render(
    <MemoryRouter>
      <MonitorStepsView
        monitorType={MonitorType.Website}
        monitorSteps={steps()}
      />
    </MemoryRouter>,
  );

  expect(
    (await screen.findAllByText("Payments Escalation")).length,
  ).toBeGreaterThan(0);
}

function readsOf(modelType: { new (): unknown }): number {
  return server.callsFor(modelType as unknown as { new (): MonitorStatus })
    .length;
}

describe("a monitor's criteria page", () => {
  test("reads each whole list once, every value the project has", async () => {
    await showCriteria();

    for (const modelType of WHOLE_LISTS) {
      expect({ list: modelType.name, reads: readsOf(modelType) }).toEqual({
        list: modelType.name,
        reads: 1,
      });

      // The whole project's: no filter on the archive switch.
      const query: Record<string, unknown> = server.callsFor(
        modelType as unknown as { new (): MonitorStatus },
      )[0]!.query;

      expect(query["isArchived"]).toBeUndefined();
    }

    // The default status, named from the statuses read.
    expect(
      screen.getByTestId("monitor-default-status-summary"),
    ).toHaveTextContent("Operational");
  });

  test("a second monitor's criteria, opened within the minute, read none of the four", async () => {
    await showCriteria();
    cleanup();

    await showCriteria();

    for (const modelType of WHOLE_LISTS) {
      expect({ list: modelType.name, reads: readsOf(modelType) }).toEqual({
        list: modelType.name,
        reads: 1,
      });
    }

    // What its own criteria hold, by their ids, is its own to read.
    expect(readsOf(OnCallDutyPolicy)).toBe(2);
    expect(readsOf(Label)).toBe(0);
  });

  test.each(
    WHOLE_LISTS.map(
      (modelType: {
        new (): MonitorStatus | IncidentSeverity | AlertSeverity | IncidentRole;
      }): [
        string,
        {
          new ():
            | MonitorStatus
            | IncidentSeverity
            | AlertSeverity
            | IncidentRole;
        },
      ] => {
        return [modelType.name, modelType];
      },
    ),
  )(
    "a change on the %s settings page, which drops its list, is read at the next view",
    async (
      _name: string,
      modelType: {
        new (): MonitorStatus | IncidentSeverity | AlertSeverity | IncidentRole;
      },
    ) => {
      await showCriteria();
      cleanup();

      ModelListCache.invalidate(modelType);

      await showCriteria();

      for (const each of WHOLE_LISTS) {
        expect({ list: each.name, reads: readsOf(each) }).toEqual({
          list: each.name,
          reads: each === modelType ? 2 : 1,
        });
      }
    },
  );
});
