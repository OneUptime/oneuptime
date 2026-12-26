import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import { JSONObject } from "../../../Types/JSON";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * The commands beside an affected resource are the ones its incident's or alert's description
 * names (#18689). Which part of a cloud a series is, and which reading of a managed device,
 * is told by what the check read. The event itself keeps that (telemetryQuery), so one request
 * for the event is enough, for every reader of it.
 */

const mockGetItem: MockFunction = getJestMockFunction();
const mockGetList: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return mockGetList(...args);
      },
    },
  };
});

import IncidentAffectedResources from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/AffectedResources";
import AlertAffectedResources from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/View/AffectedResources";

interface Page {
  name: string;
  monitorKey: string;
  draw: (seriesLabels: JSONObject) => ReactElement;
  eventOf: (monitorType: MonitorType) => JSONObject;
}

const PAGES: Array<Page> = [
  {
    name: "an incident",
    monitorKey: "monitors",
    draw: (seriesLabels: JSONObject): ReactElement => {
      return (
        <IncidentAffectedResources
          incidentId={ObjectID.generate()}
          seriesLabels={seriesLabels}
        />
      );
    },
    eventOf: (monitorType: MonitorType): JSONObject => {
      return { monitors: [{ monitorType }] };
    },
  },
  {
    name: "an alert",
    monitorKey: "monitor",
    draw: (seriesLabels: JSONObject): ReactElement => {
      return (
        <AlertAffectedResources
          alertId={ObjectID.generate()}
          seriesLabels={seriesLabels}
        />
      );
    },
    eventOf: (monitorType: MonitorType): JSONObject => {
      return { monitor: { monitorType } };
    },
  },
];

// What an event keeps of a check that read one metric.
function keptOf(metricName: string): JSONObject {
  return {
    telemetryQuery: {
      telemetryType: "Metric",
      telemetryQuery: null,
      metricViewData: {
        startAndEndDate: null,
        queryConfigs: [
          { metricQueryData: { filterData: { metricName, attributes: {} } } },
        ],
        formulaConfigs: [],
      },
    },
  };
}

beforeEach(() => {
  mockGetItem.mockReset();
  mockGetList.mockReset();
});

afterEach(() => {
  cleanup();
});

describe("the commands beside an affected resource", () => {
  for (const page of PAGES) {
    describe(`on ${page.name}'s page`, () => {
      test("are those of the kind of part that the check read", async () => {
        mockGetItem.mockResolvedValue({
          ...page.eventOf(MonitorType.OpenStack),
          ...keptOf("openstack_container_infra_cluster_status"),
        } as never);

        render(page.draw({ uuid: "6a0f1c2e", name: "checkout" }));

        expect(
          await screen.findByText("openstack coe cluster show 6a0f1c2e"),
        ).toBeInTheDocument();
        expect(screen.queryByText(/openstack server show/)).toBeNull();
      });

      test("are read with the event, in one request", async () => {
        mockGetItem.mockResolvedValue({
          ...page.eventOf(MonitorType.Metrics),
          ...keptOf("oneuptime.managed_device.battery.level"),
        } as never);

        render(page.draw({ "oneuptime.managed_device.name": "tablet-7" }));

        expect(
          await screen.findByText(/oneuptime\.managed_device\.battery\.level/),
        ).toBeInTheDocument();
        // Of the device's other readings, none.
        expect(screen.queryByText(/check_in\.age/)).toBeNull();

        expect(mockGetItem).toHaveBeenCalledTimes(1);
        expect(mockGetList).not.toHaveBeenCalled();

        const { select } = mockGetItem.mock.calls[0]![0] as {
          select: JSONObject;
        };

        expect(Object.keys(select).sort()).toEqual(
          [page.monitorKey, "telemetryQuery"].sort(),
        );
      });

      test("are of the labels alone for an event that kept no check", async () => {
        mockGetItem.mockResolvedValue(
          page.eventOf(MonitorType.OpenStack) as never,
        );

        render(page.draw({ service: "heat-engine", hostname: "ctl-01" }));

        expect(
          await screen.findByText("openstack orchestration service list"),
        ).toBeInTheDocument();
      });
    });
  }
});
