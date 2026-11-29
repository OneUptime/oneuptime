import "@testing-library/jest-dom";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import React, { ReactElement } from "react";
import VMwareHealthRulesPage, {
  HEALTH_RULES_NOT_MADE,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/Settings/HealthRules";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import VMwareHealthSetting from "../../../Models/DatabaseModels/VMwareHealthSetting";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import ObjectID from "../../../Types/ObjectID";
import {
  DEFAULT_VMWARE_HEALTH_RULES,
  VMWARE_HEALTH_MAX_EVALUATION_MINUTES,
} from "../../../Types/VMware/VMwareHealthRules";
import { getAdvancedFormSection } from "../../../UI/Components/Forms/Utils/AdvancedFormSection";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * VMware > Settings > Health Rules (#11157, #11469): five cards of
 * thresholds, each of which can now wait - "For At Least (Minutes)", 0 to
 * 30, folded under More fields in its dialog, read as "For at least 10 min"
 * or "Latest report" - and, under them, the Overrides card. Saving a card or
 * changing an override makes every page read the rules again.
 * CardModelDetail and the Overrides card are the boundaries: their props are
 * captured, and each value cell drawn from them.
 */

interface CapturedFormField {
  field: Record<string, true>;
  title: string;
  description?: string;
  placeholder?: string;
  required?: boolean;
  validation?: { minValue?: number; maxValue?: number };
  collapsibleSection?: unknown;
}

interface CapturedDetailField {
  field: Record<string, true>;
  title: string;
  getElement: (item: VMwareHealthSetting) => ReactElement;
}

interface CapturedCardProps {
  name: string;
  cardProps: { title: string; description: string };
  isEditable: boolean;
  onSaveSuccess: () => void;
  formFields: Array<CapturedFormField>;
  modelDetailProps: { modelId: ObjectID; fields: Array<CapturedDetailField> };
}

let cards: Array<CapturedCardProps> = [];
let overridesChanged: (() => void) | null = null;
const forgotten: Array<string> = [];

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: CapturedCardProps): ReactElement => {
      cards = cards.filter((card: CapturedCardProps): boolean => {
        return card.name !== props.name;
      });
      cards.push(props);
      return <div data-testid={`card-${props.name}`} />;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/Settings/HealthRuleOverrides",
  () => {
    return {
      __esModule: true,
      default: (props: { onChanged: () => void }): ReactElement => {
        overridesChanged = props.onChanged;
        return <div data-testid="overrides-card" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/Utils/VMwareHealthRulesStore",
  () => {
    return {
      __esModule: true,
      forgetProjectVMwareHealthRules: (projectId: string): void => {
        forgotten.push(projectId);
      },
    };
  },
);

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string): string => {
          return key;
        },
      };
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const SETTING_ID: ObjectID = new ObjectID(
  "30000000-0000-4000-8000-000000000001",
);

// The five cards, each with its thresholds and its wait.
const CARDS: Array<{
  name: string;
  title: string;
  thresholds: Array<string>;
  wait: string;
}> = [
  {
    name: "vmware-health-rules-hosts",
    title: "Busy ESXi Hosts",
    thresholds: ["hostCpuWarningPercent", "hostMemoryWarningPercent"],
    wait: "hostEvaluationMinutes",
  },
  {
    name: "vmware-health-rules-datastores",
    title: "Full Datastores",
    thresholds: ["datastoreWarningPercent", "datastoreCriticalPercent"],
    wait: "datastoreEvaluationMinutes",
  },
  {
    name: "vmware-health-rules-vm-swapping",
    title: "VM Swapping",
    thresholds: [
      "vmSwapOutCriticalKibPerSecond",
      "vmSwapInWarningKibPerSecond",
      "vmSwappedWarningMebibytes",
    ],
    wait: "vmSwapEvaluationMinutes",
  },
  {
    name: "vmware-health-rules-vm-memory-cpu",
    title: "VM Ballooning and CPU Ready",
    thresholds: ["vmBalloonedWarningMebibytes", "vmCpuReadyWarningPercent"],
    wait: "vmMemoryCpuEvaluationMinutes",
  },
  {
    name: "vmware-health-rules-resource-pools",
    title: "Resource Pool Swapping",
    thresholds: ["resourcePoolSwapOutWarningKibPerSecond"],
    wait: "resourcePoolEvaluationMinutes",
  },
];

let listSpy: SpyInstance<typeof ModelAPI.getList>;
let createSpy: SpyInstance<typeof ModelAPI.create>;

function listResult(
  data: Array<VMwareHealthSetting>,
): ListResult<VMwareHealthSetting> {
  return {
    data,
    count: data.length,
    skip: 0,
    limit: 1,
  } as unknown as ListResult<VMwareHealthSetting>;
}

function setting(): VMwareHealthSetting {
  const row: VMwareHealthSetting = new VMwareHealthSetting();
  row.id = SETTING_ID;
  return row;
}

function card(name: string): CapturedCardProps {
  const found: CapturedCardProps | undefined = cards.find(
    (each: CapturedCardProps): boolean => {
      return each.name === name;
    },
  );
  expect(found).toBeDefined();
  return found!;
}

function keyOf(field: { field: Record<string, true> }): string {
  return Object.keys(field.field)[0]!;
}

// The text of a card's value cell, for a row holding `values`.
function cellText(
  cardName: string,
  key: string,
  values: Record<string, unknown>,
): string {
  const field: CapturedDetailField | undefined = card(
    cardName,
  ).modelDetailProps.fields.find((each: CapturedDetailField): boolean => {
    return keyOf(each) === key;
  });
  expect(field).toBeDefined();
  const row: VMwareHealthSetting = Object.assign(
    new VMwareHealthSetting(),
    values,
  );
  const { container, unmount } = render(field!.getElement(row));
  const text: string = container.textContent || "";
  unmount();
  return text;
}

async function renderPage(): Promise<void> {
  render(<VMwareHealthRulesPage {...({} as unknown as PageComponentProps)} />);
  await waitFor(() => {
    expect(screen.getByTestId("overrides-card")).toBeInTheDocument();
  });
}

beforeEach(() => {
  cards = [];
  overridesChanged = null;
  forgotten.length = 0;
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  listSpy = jest
    .spyOn(ModelAPI, "getList")
    .mockResolvedValue(
      listResult([setting()]) as never,
    ) as unknown as SpyInstance<typeof ModelAPI.getList>;
  createSpy = jest
    .spyOn(ModelAPI, "create")
    .mockResolvedValue({} as never) as unknown as SpyInstance<
    typeof ModelAPI.create
  >;
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the five cards", () => {
  test("each card reads the project's one row of rules, and its wait last", async () => {
    await renderPage();
    expect(createSpy).not.toHaveBeenCalled();
    expect(
      cards.map((each: CapturedCardProps): string => {
        return each.cardProps.title;
      }),
    ).toEqual(
      CARDS.map((each: { title: string }): string => {
        return each.title;
      }),
    );

    for (const expected of CARDS) {
      const props: CapturedCardProps = card(expected.name);
      expect(props.isEditable).toBe(true);
      expect(props.modelDetailProps.modelId).toEqual(SETTING_ID);
      // The form: its thresholds, then its wait.
      expect(props.formFields.map(keyOf)).toEqual([
        ...expected.thresholds,
        expected.wait,
      ]);
      // The card's values: the same, the wait named "For At Least".
      expect(props.modelDetailProps.fields.map(keyOf)).toEqual([
        ...expected.thresholds,
        expected.wait,
      ]);
      expect(
        props.modelDetailProps.fields[props.modelDetailProps.fields.length - 1]!
          .title,
      ).toBe("For At Least");
    }
  });

  test("a wait is 0 to 30 whole minutes, optional, folded under More fields, and says what 0 means", async () => {
    await renderPage();
    for (const expected of CARDS) {
      const wait: CapturedFormField = card(expected.name).formFields.find(
        (each: CapturedFormField): boolean => {
          return keyOf(each) === expected.wait;
        },
      )!;
      expect(wait.title).toBe("For At Least (Minutes)");
      expect(wait.required).toBe(false);
      expect(wait.placeholder).toBe("0");
      expect(wait.validation).toEqual({
        minValue: 0,
        maxValue: VMWARE_HEALTH_MAX_EVALUATION_MINUTES,
      });
      expect(VMWARE_HEALTH_MAX_EVALUATION_MINUTES).toBe(30);
      expect(wait.collapsibleSection).toEqual(getAdvancedFormSection());
      expect(wait.description).toMatch(
        /^How long .+\. 0 judges the latest report\.$/,
      );
      // The thresholds are never folded: they are what the card is for.
      for (const field of card(expected.name).formFields) {
        if (keyOf(field) !== expected.wait) {
          expect(field.collapsibleSection).toBeUndefined();
        }
      }
    }
  });

  // A figure is held to its unit on a page ("10\u00A0min", #8770).
  test("a wait reads as minutes, and 0 or none as the latest report", async () => {
    await renderPage();
    expect(
      cellText("vmware-health-rules-hosts", "hostEvaluationMinutes", {
        hostEvaluationMinutes: 10,
      }),
    ).toBe("For at least 10\u00A0min");
    expect(
      cellText("vmware-health-rules-hosts", "hostEvaluationMinutes", {
        hostEvaluationMinutes: 0,
      }),
    ).toBe("Latest report");
    expect(
      cellText("vmware-health-rules-datastores", "datastoreEvaluationMinutes", {
        datastoreEvaluationMinutes: null,
      }),
    ).toBe("Latest report");
    expect(
      cellText(
        "vmware-health-rules-resource-pools",
        "resourcePoolEvaluationMinutes",
        { resourcePoolEvaluationMinutes: 30 },
      ),
    ).toBe("For at least 30\u00A0min");
  });

  test("a threshold reads in its own unit; 0 as any amount, none as off", async () => {
    await renderPage();
    expect(
      cellText("vmware-health-rules-hosts", "hostCpuWarningPercent", {
        hostCpuWarningPercent:
          DEFAULT_VMWARE_HEALTH_RULES.hostCpuWarningPercent,
      }),
    ).toBe("Above 90%");
    expect(
      cellText(
        "vmware-health-rules-vm-swapping",
        "vmSwapInWarningKibPerSecond",
        { vmSwapInWarningKibPerSecond: 1024 },
      ),
    ).toBe("Above 1,024\u00A0KiB/s");
    expect(
      cellText("vmware-health-rules-vm-swapping", "vmSwappedWarningMebibytes", {
        vmSwappedWarningMebibytes: 512,
      }),
    ).toBe("Above 512\u00A0MiB");
    // Not the Match Condition's bare "Any".
    expect(
      cellText(
        "vmware-health-rules-vm-swapping",
        "vmSwapOutCriticalKibPerSecond",
        { vmSwapOutCriticalKibPerSecond: 0 },
      ),
    ).toBe("Any amount");
    expect(
      cellText(
        "vmware-health-rules-vm-memory-cpu",
        "vmCpuReadyWarningPercent",
        { vmCpuReadyWarningPercent: null },
      ),
    ).toBe("Off");
  });
});

describe("what a change reaches", () => {
  test("saving a card, or changing an override, makes every page read the rules again", async () => {
    await renderPage();
    act(() => {
      card("vmware-health-rules-hosts").onSaveSuccess();
    });
    expect(forgotten).toEqual([PROJECT_ID.toString()]);

    expect(overridesChanged).not.toBeNull();
    act(() => {
      overridesChanged!();
    });
    expect(forgotten).toEqual([PROJECT_ID.toString(), PROJECT_ID.toString()]);
  });

  test("the first visit makes the project's row, with every default, then reads it", async () => {
    listSpy
      .mockResolvedValueOnce(listResult([]) as never)
      .mockResolvedValueOnce(listResult([setting()]) as never);
    await renderPage();
    expect(createSpy).toHaveBeenCalledTimes(1);
    const made: VMwareHealthSetting = (
      createSpy.mock.calls[0]![0] as unknown as { model: VMwareHealthSetting }
    ).model;
    expect(made.projectId).toEqual(PROJECT_ID);
    expect(card("vmware-health-rules-hosts").modelDetailProps.modelId).toEqual(
      SETTING_ID,
    );
  });

  test("someone who may only read, before anyone made the row, is told who must open the page first", async () => {
    listSpy.mockResolvedValue(listResult([]) as never);
    createSpy.mockRejectedValue(new Error("not allowed"));
    render(
      <VMwareHealthRulesPage {...({} as unknown as PageComponentProps)} />,
    );
    await waitFor(() => {
      expect(screen.getByText(HEALTH_RULES_NOT_MADE)).toBeInTheDocument();
    });
    expect(cards).toEqual([]);
    expect(screen.queryByTestId("overrides-card")).toBeNull();
  });
});
