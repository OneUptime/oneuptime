import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";
import React from "react";
import Log from "../../../Models/AnalyticsModels/Log";
import Host from "../../../Models/DatabaseModels/Host";
import Service from "../../../Models/DatabaseModels/Service";
import Route from "../../../Types/API/Route";
import Color from "../../../Types/Color";
import LogSeverity from "../../../Types/Log/LogSeverity";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import LogDetailsPanel from "../../../UI/Components/LogsViewer/components/LogDetailsPanel";
import LogsTable from "../../../UI/Components/LogsViewer/components/LogsTable";
import { getLogEntityType } from "../../../UI/Components/LogsViewer/LogsEntityNames";

const SERVICE_ID: string = "11111111-1111-4111-8111-111111111111";
const HOST_ID: string = "22222222-2222-4222-8222-222222222222";
const RUM_ID: string = "33333333-3333-4333-8333-333333333333";

function makeService(): Service {
  const service: Service = new Service();
  service._id = SERVICE_ID;
  service.name = "checkout-api";
  service.serviceColor = new Color("#4f46e5");
  return service;
}

function makeHost(): Host {
  const host: Host = new Host();
  host._id = HOST_ID;
  host.name = "prod-node-1";
  return host;
}

function makeLog(data: {
  primaryEntityId: string;
  primaryEntityType?: ServiceType;
}): Log {
  const log: Log = new Log();
  log._id = new ObjectID("44444444-4444-4444-8444-444444444444");
  log.primaryEntityId = new ObjectID(data.primaryEntityId);
  if (data.primaryEntityType) {
    log.primaryEntityType = data.primaryEntityType;
  }
  log.body = "Order payment completed";
  log.severityText = LogSeverity.Information;
  return log;
}

afterEach(() => {
  cleanup();
});

describe("getLogEntityType (#11891)", () => {
  test("resolves Service, preloaded resource maps, generic entityNameMap, and explicit row fallback", () => {
    const serviceMap: Record<string, Service> = {
      [SERVICE_ID]: makeService(),
    };
    const hostMap: Record<string, Host> = {
      [HOST_ID]: makeHost(),
    };

    expect(
      getLogEntityType({
        primaryEntityId: SERVICE_ID,
        serviceMap,
      }),
    ).toBe(ServiceType.OpenTelemetry);

    expect(
      getLogEntityType({
        primaryEntityId: HOST_ID,
        serviceMap,
        resourceMaps: { hostMap },
      }),
    ).toBe(ServiceType.Host);

    expect(
      getLogEntityType({
        primaryEntityId: RUM_ID,
        serviceMap,
        entityNameMap: {
          [RUM_ID]: {
            id: RUM_ID,
            name: "checkout-web",
            entityType: ServiceType.RealUserMonitor,
            typeLabel: "RUM Application",
          },
        },
      }),
    ).toBe(ServiceType.RealUserMonitor);

    expect(
      getLogEntityType({
        primaryEntityId: RUM_ID,
        primaryEntityType: ServiceType.DatabaseServer,
        serviceMap: {},
      }),
    ).toBe(ServiceType.DatabaseServer);

    expect(
      getLogEntityType({
        primaryEntityId: "",
        serviceMap,
      }),
    ).toBeUndefined();
  });
});

describe("Clickable entity links in LogsTable and LogDetailsPanel (#11891)", () => {
  test("LogsTable links the emitting entity and stops row expansion when clicked", () => {
    const onRowClick: Mock<(log: Log, rowId: string) => void> =
      jest.fn<(log: Log, rowId: string) => void>();
    const getEntityRoute: Mock<
      (log: Log, resolvedEntityType?: ServiceType) => Route | undefined
    > = jest.fn(
      (log: Log, resolvedEntityType?: ServiceType): Route | undefined => {
        if (resolvedEntityType === ServiceType.OpenTelemetry) {
          return new Route(`/dashboard/p1/services/${log.primaryEntityId}`);
        }
        return undefined;
      },
    );

    const log: Log = makeLog({ primaryEntityId: SERVICE_ID });

    render(
      <LogsTable
        logs={[log]}
        serviceMap={{ [SERVICE_ID]: makeService() }}
        isLoading={false}
        onRowClick={onRowClick}
        getEntityRoute={getEntityRoute}
      />,
    );

    const link: HTMLElement = screen.getByTestId("logs-table-entity-link");
    expect(link.tagName).toBe("A");
    expect(link).toHaveTextContent("checkout-api");
    expect(link).toHaveAttribute(
      "href",
      `/dashboard/p1/services/${SERVICE_ID}`,
    );
    expect(getEntityRoute).toHaveBeenCalledWith(log, ServiceType.OpenTelemetry);

    fireEvent.click(link);
    expect(onRowClick).not.toHaveBeenCalled();
  });

  test("LogDetailsPanel links the header entity name when getEntityRoute returns a route", () => {
    const log: Log = makeLog({ primaryEntityId: HOST_ID });

    render(
      <LogDetailsPanel
        log={log}
        serviceMap={{}}
        resourceEntityMaps={{ hostMap: { [HOST_ID]: makeHost() } }}
        getEntityRoute={(_log: Log, resolvedEntityType?: ServiceType) => {
          return resolvedEntityType === ServiceType.Host
            ? new Route(`/dashboard/p1/hosts/${HOST_ID}`)
            : undefined;
        }}
      />,
    );

    const link: HTMLElement = screen.getByTestId("log-details-entity-link");
    expect(link.tagName).toBe("A");
    expect(link).toHaveTextContent("prod-node-1");
    expect(link).toHaveAttribute("href", `/dashboard/p1/hosts/${HOST_ID}`);
  });

  test("LogDetailsPanel renders plain text when getEntityRoute returns undefined", () => {
    const log: Log = makeLog({ primaryEntityId: SERVICE_ID });

    render(
      <LogDetailsPanel
        log={log}
        serviceMap={{ [SERVICE_ID]: makeService() }}
        getEntityRoute={() => {
          return undefined;
        }}
      />,
    );

    expect(
      screen.queryByTestId("log-details-entity-link"),
    ).not.toBeInTheDocument();
    expect(screen.getByText("checkout-api")).toBeInTheDocument();
  });
});
