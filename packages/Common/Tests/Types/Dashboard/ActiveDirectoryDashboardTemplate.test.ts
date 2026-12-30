import { describe, expect, test } from "@jest/globals";
import Includes from "../../../Types/BaseDatabase/Includes";
import Wildcard from "../../../Types/BaseDatabase/Wildcard";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardTableComponent, {
  TableColumn,
  TableThresholdLevel,
} from "../../../Types/Dashboard/DashboardComponents/DashboardTableComponent";
import {
  DashboardTemplateType,
  getTemplateConfig,
} from "../../../Types/Dashboard/DashboardTemplates";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { parseDashboardWidgetSortChoice } from "../../../Types/Dashboard/DashboardWidgetSort";
import { queryStringToFilter } from "../../../Types/Log/LogQueryToFilter";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import {
  HOST_SERVICE_STATES,
  HostServiceKind,
} from "../../../Types/Monitor/HostServiceMonitors";
import {
  OcsfEventClassProps,
  OcsfEventClasses,
} from "../../../Types/SecurityEvent/OcsfEventClass";
import { getTableThresholdLevel } from "../../../Utils/Dashboard/TableThresholds";
import {
  WINDOWS_DIRECTORY_CHANNELS,
  WINDOWS_DIRECTORY_COUNTERS,
  WINDOWS_EVENT_CHANNEL_ATTRIBUTE,
} from "../../../Utils/HostCollector/HostCollectorDefaultConfig";

/*
 * What makes this template Active Directory's. The rules every template must
 * keep are in DashboardTemplateInvariants and its neighbours; here its names
 * are held to what the default collector config of a Windows host sends, as
 * a name that matches nothing is an empty widget and no error.
 */

const HOST_KEY: string = "resource.host.name";

// The template as it is read back out of the database.
function storedConfig(): DashboardViewConfig {
  return JSONFunctions.deserializeValue(
    JSON.parse(
      JSON.stringify(getTemplateConfig(DashboardTemplateType.ActiveDirectory)),
    ) as JSONObject,
  ) as unknown as DashboardViewConfig;
}

function componentsOf(
  type: DashboardComponentType,
): Array<DashboardBaseComponent> {
  return storedConfig().components.filter(
    (component: DashboardBaseComponent): boolean => {
      return component.componentType === type;
    },
  );
}

function onlyArgumentsOf(type: DashboardComponentType): Record<string, any> {
  const components: Array<DashboardBaseComponent> = componentsOf(type);

  expect(components).toHaveLength(1);

  return components[0]!.arguments as Record<string, any>;
}

function servicesTable(): DashboardTableComponent["arguments"] {
  return onlyArgumentsOf(
    DashboardComponentType.Table,
  ) as DashboardTableComponent["arguments"];
}

describe("the Active Directory template", () => {
  test("draws each number of the directory that the default config reads, a line for each controller", () => {
    const drawn: Array<string> = componentsOf(DashboardComponentType.Chart)
      .map((component: DashboardBaseComponent): string => {
        const query: Record<string, any> = (
          component.arguments as Record<string, any>
        )["metricQueryConfig"]["metricQueryData"];

        expect(query["groupByAttributeKeys"]).toEqual([HOST_KEY]);

        return query["filterData"]["metricName"];
      })
      .sort();

    expect(drawn).toEqual(
      WINDOWS_DIRECTORY_COUNTERS.map((counter: { metric: string }): string => {
        return counter.metric;
      }).sort(),
    );
  });

  describe("the table of services", () => {
    test("has a row for each service of each controller, the ones that do not run on top", () => {
      const table: DashboardTableComponent["arguments"] = servicesTable();
      const columns: Array<TableColumn> = table.columns || [];

      expect(columns).toHaveLength(1);
      expect(columns[0]!.metricName).toBe(
        HOST_SERVICE_STATES[HostServiceKind.WindowsService].metricName,
      );
      expect(table.groupByAttributes).toEqual([
        { key: HOST_KEY, header: "Host" },
        {
          key: HOST_SERVICE_STATES[HostServiceKind.WindowsService]
            .nameAttribute,
          header: "Service",
        },
      ]);
      expect(
        parseDashboardWidgetSortChoice(
          (table as unknown as Record<string, unknown>)["sort"],
        ),
      ).toEqual({ column: `col:${columns[0]!.id}`, direction: "asc" });
      // Twenty controllers' five services.
      expect(table.maxRows).toBe(100);
    });

    test.each([
      [1, "stopped", TableThresholdLevel.Critical],
      [2, "starting", TableThresholdLevel.Critical],
      [3, "stopping", TableThresholdLevel.Critical],
      [4, "running", null],
    ])(
      "a state of %s, %s, is colored %s",
      (value: number, _state: string, level: TableThresholdLevel | null) => {
        expect(
          getTableThresholdLevel({
            value: value,
            thresholds: servicesTable().columns![0]!.thresholds,
          }),
        ).toBe(level);
      },
    );

    test("lists the services that only a controller has, however Windows writes their names", () => {
      const names: unknown = servicesTable().attributeFilters!["name"];

      // A pattern is compared without regard to case, a plain value is not.
      expect(names).toBeInstanceOf(Wildcard);
      expect((names as Wildcard<string>).values).toEqual([
        "NTDS",
        "DNS",
        "DFSR",
        "Kdc",
        "ADWS",
      ]);
      // No wildcard among them: IsmServ or DNSCache is not asked for.
      expect((names as Wildcard<string>).toPatterns()).toEqual([
        "NTDS",
        "DNS",
        "DFSR",
        "Kdc",
        "ADWS",
      ]);
    });
  });

  test("shows the lines of the directory's own logs that the default config sends, and no others", () => {
    const query: string = onlyArgumentsOf(DashboardComponentType.LogStream)[
      "attributeFilterQuery"
    ];
    const attributes: Record<string, unknown> = queryStringToFilter(query)
      .attributes as Record<string, unknown>;

    expect(Object.keys(attributes)).toEqual([WINDOWS_EVENT_CHANNEL_ATTRIBUTE]);

    const channels: unknown = attributes[WINDOWS_EVENT_CHANNEL_ATTRIBUTE];

    expect(channels).toBeInstanceOf(Includes);
    expect((channels as Includes).values).toEqual(
      WINDOWS_DIRECTORY_CHANNELS.map((log: { channel: string }): string => {
        return log.channel;
      }),
    );
  });

  test("lists the changes to accounts, groups and policies among the security events, by classes that exist", () => {
    const classes: Array<string> = onlyArgumentsOf(
      DashboardComponentType.SecurityEventsList,
    )["classNameFilters"];

    expect(classes).toEqual([
      "Account Change",
      "Group Management",
      "Entity Management",
    ]);

    const known: Array<string> = OcsfEventClasses.map(
      (eventClass: OcsfEventClassProps): string => {
        return eventClass.name;
      },
    );

    expect(known).toEqual(expect.arrayContaining(classes));
  });
});
