// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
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
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import i18next from "i18next";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import SnmpInterfacesView from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/SnmpInterfacesView";
import TransceiverHealthCard from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/TransceiverHealthCard";
import * as EntityDetailApi from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/EntityDetailApi";
import { VMwareHostNetworkAdaptersCard } from "../../../../App/FeatureSet/Dashboard/src/Components/VMware/Host/VMwareHostDeviceTables";
import ServiceViewDependencies from "../../../../App/FeatureSet/Dashboard/src/Pages/Service/View/Dependencies";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import Project from "../../../Models/DatabaseModels/Project";
import Service from "../../../Models/DatabaseModels/Service";
import Route from "../../../Types/API/Route";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import {
  NetworkDeviceTransceiver,
  TransceiverHealth,
} from "../../../Types/Monitor/SnmpMonitor/SnmpTransceiver";
import ObjectID from "../../../Types/ObjectID";
import EntityType from "../../../Types/Telemetry/EntityType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * THE INFRASTRUCTURE PAGES' FIGURES WHERE A PAGE DRAWS THEM (#22160).
 *
 * ProductFiguresInThePagesLanguage holds the helpers; this holds the figures
 * that stand in a sentence or in a cell of their own, on the real pages with
 * the shipped locale files: a transceiver's best day and its drop, a
 * service's error rate, an SNMP monitor's interface. Each read "2.50",
 * "4.2%" and "1.25 Gbps" in every language.
 */

const ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");

type Language = "en" | "de" | "fa";

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readDashboardLocale("en") },
      de: { translation: readDashboardLocale("de") },
      fa: { translation: readDashboardLocale("fa") },
    },
    keySeparator: false,
    nsSeparator: false,
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  standInForGlobalConfig();
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(ID);
  jest.spyOn(Navigation, "getLastParamAsObjectID").mockReturnValue(ID);
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  setDateDisplayLanguage("en");
  await i18next.changeLanguage("en");
});

async function speak(language: Language): Promise<void> {
  setDateDisplayLanguage(language);
  await i18next.changeLanguage(language);
}

// What an element says, without the marks around a value or a sign.
function read(element: HTMLElement): string {
  return withoutIsolateMarks(element.textContent || "")
    .replace(/[\u200E\u200F]/g, "")
    .replace(/\s+/g, " ");
}

const FADING_OPTIC: NetworkDeviceTransceiver = {
  interfaceIndex: 1,
  interfaceName: "Te1/1/1",
  isPresent: true,
  measurements: { rxPower: { readings: [{ value: -6.3 }] } },
  health: TransceiverHealth.Healthy,
  lastSeenAt: new Date(Date.now() - 5 * 60 * 1000).toISOString(),
  rxPowerHistory: {
    firstDay: "2026-09-14",
    dailyAverageDbm: [-3.8, -3.9, -4.4, -5.1, -5.8, -6.3],
    lastDaySamples: 40,
  },
};

describe("a transceiver's best day and its drop", () => {
  test.each<[Language, string, Array<string>, string]>([
    [
      "en",
      "2.5 dB below its best day",
      ["Best day -3.80 dBm on", "Now -6.30 dBm, 2.50 dB below it."],
      "-3.80 dBm on 2026-09-14, -6.30 dBm on",
    ],
    [
      "de",
      "2,5 dB unter dem besten Tag",
      ["Bester Tag -3,80 dBm am", "Jetzt -6,30 dBm, 2,50 dB darunter."],
      "-3,80 dBm",
    ],
    [
      "fa",
      "۲٫۵ dB پایین‌تر از بهترین روزش",
      ["بهترین روز −۳٫۸۰ dBm", "اکنون −۶٫۳۰ dBm، ۲٫۵۰ dB پایین‌تر از آن."],
      "−۳٫۸۰ dBm",
    ],
  ])(
    "in %s",
    async (
      language: Language,
      row: string,
      details: Array<string>,
      sparkline: string,
    ) => {
      const device: NetworkDevice = new NetworkDevice();
      device.transceiverSnapshot = [FADING_OPTIC];
      jest.spyOn(ModelAPI, "getItem").mockResolvedValue(device as never);
      await speak(language);

      render(<TransceiverHealthCard networkDeviceId={ID} />);

      const rowElement: HTMLElement =
        await screen.findByTestId("transceiver-row-1");
      expect(read(rowElement)).toContain(row);

      fireEvent.click(rowElement);
      const drawer: HTMLElement = await screen.findByTestId(
        "transceiver-details",
      );
      for (const sentence of details) {
        expect(read(drawer)).toContain(sentence);
      }

      // The line's own words, for a reader who cannot see it.
      expect(
        withoutIsolateMarks(
          screen
            .getAllByTestId("transceiver-rx-sparkline")[0]!
            .getAttribute("aria-label") || "",
        )
          .replace(/[\u200E\u200F]/g, "")
          .replace(/\s+/g, " "),
      ).toContain(sparkline);
    },
  );
});

describe("an SNMP monitor's interfaces", () => {
  test.each<[Language, Array<string>]>([
    ["en", ["1.25 Gbps", "12.35 Mbps", "512 bps", "12.3%", "0.0333"]],
    ["de", ["1,25 Gbps", "12,35 Mbps", "512 bps", "12,3 %", "0,0333"]],
    ["fa", ["۱٫۲۵ Gbps", "۱۲٫۳۵ Mbps", "۵۱۲ bps", "۱۲٫۳٪", "۰٫۰۳۳۳"]],
  ])("in %s", async (language: Language, cells: Array<string>) => {
    await speak(language);

    const { container } = render(
      <SnmpInterfacesView
        interfaces={[
          {
            interfaceIndex: 1,
            name: "eth0",
            isOperationallyUp: true,
            isAdministrativelyUp: true,
            speedInBitsPerSecond: 1_250_000_000,
            inBitsPerSecond: 12_345_678,
            outBitsPerSecond: 512.4,
            utilizationPercent: 12.3,
            errorsPerSecond: 0.0333,
          },
        ]}
      />,
    );

    const drawn: Array<string> = Array.from(
      container.querySelectorAll("tbody td"),
    ).map((cell: Element): string => {
      return read(cell as HTMLElement);
    });

    expect(drawn.slice(2)).toEqual(cells);
  });
});

describe("an ESXi host's network adapters", () => {
  test.each<[Language, Array<string>]>([
    ["en", ["13.9 MB/s", "6.47 MB/s", "2.6K/s", "0.4/s", "0/s"]],
    ["de", ["13,9 MB/s", "6,47 MB/s", "2,6K/s", "0,4/s", "0/s"]],
    ["fa", ["۱۳٫۹ MB/s", "۶٫۴۷ MB/s", "۲٫۶K/s", "۰٫۴/s", "۰/s"]],
  ])("in %s", async (language: Language, readings: Array<string>) => {
    await speak(language);

    render(
      <VMwareHostNetworkAdaptersCard
        adapters={[
          {
            name: "vmnic0",
            receivedBytesPerSecond: 13_900_000,
            sentBytesPerSecond: 6_470_000,
            packetsPerSecond: 2600,
            errorsPerSecond: 0.4,
            dropsPerSecond: 0,
          },
        ]}
      />,
    );

    /*
     * The table, and the list a narrow screen shows: each reading on a line
     * of its own, or "0/s" would read "s/0" from the right.
     */
    for (const adapter of [
      screen.getByTestId("vmware-host-network-adapter"),
      screen.getByTestId("vmware-host-network-adapter-list"),
    ]) {
      expect(
        Array.from(adapter.querySelectorAll("bdi")).map(
          (reading: Element): string => {
            return read(reading as HTMLElement);
          },
        ),
      ).toEqual(readings);
    }
  });
});

describe("a service's callers", () => {
  test.each<[Language, Array<string>]>([
    ["en", ["12000 calls", "4.2% errors", "avg 1042 ms"]],
    ["de", ["12.000 Aufrufe", "4,2 % Fehler", "Ø 1.042 ms"]],
    ["fa", ["۱۲٬۰۰۰ فراخوانی", "۴٫۲٪ خطا", "میانگین ۱٬۰۴۲ میلی‌ثانیه"]],
  ])("in %s", async (language: Language, sentences: Array<string>) => {
    const service: Service = new Service();
    service._id = ID.toString();
    service.name = "Checkout";
    service.telemetryServiceName = "checkout-api";
    const item: InventoryItem = new InventoryItem();
    item._id = "22222222-2222-4222-8222-222222222222";
    item.entityKey = "svc-checkout-key";

    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(service as never);
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [item],
      count: 1,
      skip: 0,
      limit: 1,
    } as never);
    const nothing: Record<string, unknown> = {
      rows: [],
      total: 0,
      unknownTotal: 0,
      nextOffset: null,
    };
    jest.spyOn(EntityDetailApi, "fetchEntityAllTime").mockResolvedValue({
      rangeStart: null,
      isScanLimited: false,
      entity: {
        id: item._id,
        key: "svc-checkout-key",
        entityKey: "svc-checkout-key",
        entityType: EntityType.Service,
        type: EntityType.Service,
        name: "checkout-api",
        source: "Telemetry",
        attributes: {},
      },
      sections: {
        calledBy: {
          ...nothing,
          rows: [
            {
              otherKey: "svc-gateway-key",
              otherKnown: true,
              otherId: "33333333-3333-4333-8333-333333333333",
              otherName: "api-gateway",
              otherType: EntityType.Service,
              relationshipType: "calls",
              direction: "in",
              callCount: 12_000,
              errorCount: 504,
              avgDurationMs: 1042.4,
            },
          ],
          total: 1,
        },
        calls: nothing,
        runsOn: nothing,
        related: nothing,
      },
    } as never);
    const project: Project = new Project();
    project.id = ID;
    await speak(language);

    render(
      <MemoryRouter>
        <ServiceViewDependencies
          pageRoute={new Route("/dashboard/service/dependencies")}
          currentProject={project}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    const map: HTMLElement = await screen.findByTestId(
      "service-dependencies-map",
    );
    for (const sentence of sentences) {
      expect(read(map)).toContain(sentence);
    }
  });
});
