import { describe, expect, test } from "@jest/globals";
import {
  ComponentArgument,
  ComponentInputType,
  EntityFilterModelType,
} from "../../../../Types/Dashboard/DashboardComponents/ComponentArgument";
import DashboardBaseComponent from "../../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "../../../../Types/Dashboard/DashboardComponentType";
import DashboardComponentsUtil from "../../../../Utils/Dashboard/Components/Index";

/*
 * Issues #22006 and #16498: what a widget can say in words and a color
 * instead of a number, as its settings offer it. One control for one job:
 * the sections of the four widgets are one definition, so none of them words
 * it another way, and no other widget offers a setting it does not draw.
 */

type Argument = ComponentArgument<DashboardBaseComponent>;

function argumentsOf(type: DashboardComponentType): Array<Argument> {
  return DashboardComponentsUtil.getComponentSettingsArguments(type);
}

function find(type: DashboardComponentType, id: string): Argument | undefined {
  return argumentsOf(type).find((argument: Argument): boolean => {
    return (argument.id as string) === id;
  });
}

function widgetsOffering(id: string): Array<DashboardComponentType> {
  return Object.values(DashboardComponentType)
    .filter((type: DashboardComponentType): boolean => {
      return Boolean(find(type, id));
    })
    .sort();
}

// The setting without the place its section has among the widget's own.
function withoutPlace(argument: Argument): unknown {
  const section: Record<string, unknown> = {
    ...(argument.section as unknown as Record<string, unknown>),
  };
  delete section["order"];

  return { ...argument, section };
}

describe("the settings of what a widget says in words and a color", () => {
  test("a value maps its number to words; a table's columns have it each in their own settings", () => {
    expect(widgetsOffering("valueMappings")).toEqual([
      DashboardComponentType.DataSourceValue,
      DashboardComponentType.Value,
    ]);
    expect(find(DashboardComponentType.Value, "valueMappings")!.type).toBe(
      ComponentInputType.ValueMappings,
    );
  });

  test("a value and a chart can follow a monitor, picked from the project's monitors", () => {
    expect(widgetsOffering("statusMonitorId")).toEqual(
      [
        DashboardComponentType.Chart,
        DashboardComponentType.DataSourceChart,
        DashboardComponentType.DataSourceValue,
        DashboardComponentType.Value,
      ].sort(),
    );

    const monitor: Argument = find(
      DashboardComponentType.Chart,
      "statusMonitorId",
    )!;

    expect(monitor.type).toBe(ComponentInputType.EntityDropdown);
    expect(monitor.entityFilterModelType).toBe(EntityFilterModelType.Monitor);
  });

  test.each(["valueMappings", "statusMonitorId"])(
    "%s is the same setting on every widget that has it: optional, and folded",
    (id: string) => {
      const [first, ...others]: Array<DashboardComponentType> =
        widgetsOffering(id);
      const setting: Argument = find(first!, id)!;

      expect(setting.required).toBe(false);
      expect(setting.isAdvanced).toBe(true);
      expect(setting.section!.defaultCollapsed).toBe(true);

      for (const other of others) {
        expect(withoutPlace(find(other, id)!)).toEqual(withoutPlace(setting));
      }
    },
  );

  test("each has a section of its own, after the ones a widget cannot do without", () => {
    for (const id of ["valueMappings", "statusMonitorId"]) {
      for (const type of widgetsOffering(id)) {
        const order: number = find(type, id)!.section!.order!;

        for (const argument of argumentsOf(type)) {
          const other: number | undefined = argument.section?.order;

          if (argument.id === (id as string) || other === undefined) {
            continue;
          }

          expect(other).not.toBe(order);

          if (!argument.section!.defaultCollapsed) {
            expect(other).toBeLessThan(order);
          }
        }
      }
    }
  });
});
