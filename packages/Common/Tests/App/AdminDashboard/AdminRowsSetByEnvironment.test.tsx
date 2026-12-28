import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * THE ROWS THAT THE ENVIRONMENT SETS IN PART (#20673): the LLM provider of
 * GLOBAL_LLM_PROVIDER_* under Settings > Global LLM Providers, and a probe
 * that registers itself under Settings > Global Probes. OneUptime writes them
 * again as it starts, so the list says which rows these are, and offers no
 * change of what the environment sets; the server refuses one
 * (rust/crates/ou-model-hooks/src/set_by_environment.rs). A row added by hand
 * is changed and deleted as ever.
 *
 * The real pages, tables and forms, on the Admin Dashboard's own words. Only
 * the network, the page chrome and the side menu are stand-ins.
 */

jest.setTimeout(120000);

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return [];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return true;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Components/Page/Page", () => {
  return {
    __esModule: true,
    default: (props: { children?: ReactNode | undefined }): ReactElement => {
      return <main>{props.children}</main>;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

import { SET_BY_ENVIRONMENT_MARK_TEST_ID } from "../../../../App/FeatureSet/AdminDashboard/src/Components/SetByEnvironment/useRowsSetByEnvironment";
import LlmProvidersSettings from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/LlmProviders/Index";
import ProbesSettings from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Probes/Index";
import AdminI18n from "../../../../App/FeatureSet/AdminDashboard/src/Utils/i18n";
import AdminModelAPI from "../../../../App/FeatureSet/AdminDashboard/src/Utils/ModelAPI";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import LlmProvider from "../../../Models/DatabaseModels/LlmProvider";
import Probe from "../../../Models/DatabaseModels/Probe";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import LlmType from "../../../Types/LLM/LlmType";
import { BILLING_ENABLED } from "../../../UI/Config";
import API from "../../../UI/Utils/API/API";
import { withoutIsolates } from "../../../UI/Utils/CodeReadsAsWritten";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";

const SET: string = "00000000-0000-0000-0000-000000000001";
const ADDED: string = "0c000000-0000-4000-8000-000000000002";

interface List {
  Page: FunctionComponent;
  path: string;
  modelType: { new (): BaseModel };
  // What a row holds beside its id and its name.
  values: JSONObject;
  // The columns the server says the environment sets.
  columns: Array<string>;
  mark: string;
  sentence: string;
  // What the Edit form of such a row still asks for, by the fields' labels.
  labels: Array<string>;
  // What that of any other row asks for first.
  firstLabelInFull: string;
  // The columns a save of that form sends.
  sent: Array<string>;
  isDeletedHere: boolean;
}

const LLM_PROVIDERS: List = {
  Page: LlmProvidersSettings,
  path: "/llm-provider/set-by-environment",
  modelType: LlmProvider,
  values: { llmType: LlmType.OpenAI, modelName: "gpt-5.1", isGlobalLlm: true },
  columns: [
    "name",
    "description",
    "llmType",
    "baseUrl",
    "modelName",
    "fastModelName",
    "apiKey",
  ],
  mark: "Set by GLOBAL_LLM_PROVIDER_*",
  sentence:
    "Set by GLOBAL_LLM_PROVIDER_* in config.env (vllm.globalProvider, extraEnv in the Helm chart's values). Change it there and restart OneUptime.",
  labels: [
    "Additional Parameters",
    "Response Timeout (Seconds)",
    ...(BILLING_ENABLED
      ? [
          "Cost Per Million Tokens (USD Cents)",
          "Fast Model Cost Per Million Tokens (USD Cents)",
        ]
      : []),
  ],
  firstLabelInFull: "LLM Provider",
  sent: [
    "additionalParams",
    "requestTimeoutInSeconds",
    ...(BILLING_ENABLED
      ? [
          "costPerMillionTokensInUSDCents",
          "fastModelCostPerMillionTokensInUSDCents",
        ]
      : []),
  ],
  isDeletedHere: false,
};

const PROBES: List = {
  Page: ProbesSettings,
  path: "/probe/set-by-environment",
  modelType: Probe,
  values: { isGlobalProbe: true, shouldAutoEnableProbeOnNewMonitors: true },
  columns: ["name", "description"],
  mark: "Set by GLOBAL_PROBE_*",
  sentence:
    "Set by GLOBAL_PROBE_* in config.env (probes in the Helm chart's values). Change it there and restart OneUptime.",
  labels: ["Probe Logo", "Add to new monitors"],
  firstLabelInFull: "Name",
  sent: ["iconFile", "shouldAutoEnableProbeOnNewMonitors"],
  // Taking a probe away for good is the admin's still.
  isDeletedHere: true,
};

const LISTS: Array<[string, List]> = [
  ["Global LLM Providers", LLM_PROVIDERS],
  ["Global Probes", PROBES],
];

const rowsOf: (list: List) => Array<BaseModel> = (
  list: List,
): Array<BaseModel> => {
  return [
    [SET, "From the environment"],
    [ADDED, "Added by hand"],
  ].map(([id, name]: Array<string>): BaseModel => {
    return BaseModel.fromJSONObject(
      { _id: id!, name: name!, ...list.values },
      list.modelType,
    );
  });
};

const settle: () => Promise<void> = async (): Promise<void> => {
  for (let index: number = 0; index < 20; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
};

// The routes asked, beside those of the records.
let asked: Array<string> = [];

// The page with its two rows, once the server said which one the environment sets.
const open: (
  list: List,
  answer?: HTTPResponse<JSONObject> | HTTPErrorResponse,
) => Promise<void> = async (
  list: List,
  answer: HTTPResponse<JSONObject> | HTTPErrorResponse = new HTTPResponse(
    200,
    { [SET]: list.columns },
    {},
  ),
): Promise<void> => {
  const rows: Array<BaseModel> = rowsOf(list);

  jest.spyOn(API, "get").mockImplementation(async (data: unknown) => {
    asked.push((data as { url: URL }).url.toString());
    return answer as never;
  });
  jest.spyOn(AdminModelAPI, "getList").mockImplementation(async () => {
    return { data: rows, count: rows.length, skip: 0, limit: 10 } as never;
  });
  jest
    .spyOn(AdminModelAPI, "getItem")
    .mockImplementation(async (data: unknown) => {
      return rows.find((row: BaseModel): boolean => {
        return (
          row._id === (data as { id: { toString(): string } }).id.toString()
        );
      }) as never;
    });

  const { Page } = list;

  await act(async () => {
    render(
      <MemoryRouter>
        <Page />
      </MemoryRouter>,
    );
  });
  await screen.findAllByText("Added by hand");
  await settle();
};

const rowOf: (name: string) => HTMLElement = (name: string): HTMLElement => {
  return screen
    .getAllByText(name)
    .map((element: HTMLElement): HTMLElement | null => {
      return element.closest("tr");
    })
    .find(Boolean) as HTMLElement;
};

// The words that describe an element, as a screen reader reads them out.
const describedBy: (element: HTMLElement) => string = (
  element: HTMLElement,
): string => {
  const id: string = element.getAttribute("aria-describedby") || "";

  return withoutIsolates(document.getElementById(id)?.textContent || "");
};

// What a row's ⋯ menu offers under a name.
const inMenuOf: (row: HTMLElement, action: string) => HTMLElement = (
  row: HTMLElement,
  action: string,
): HTMLElement => {
  fireEvent.click(within(row).getByTestId("row-actions-more-button"));

  return within(screen.getByRole("menu")).getByRole("menuitem", {
    name: action,
  });
};

const deleteOf: (name: string) => HTMLElement = (name: string): HTMLElement => {
  return inMenuOf(rowOf(name), "Delete");
};

const editOf: (name: string) => Promise<HTMLElement> = async (
  name: string,
): Promise<HTMLElement> => {
  const row: HTMLElement = rowOf(name);
  // A provider's Test has the row's own button, so its Edit is in the menu.
  const ownButton: HTMLElement | null = within(row).queryByRole("button", {
    name: /^Edit/,
  });

  fireEvent.click(ownButton || inMenuOf(row, "Edit"));

  const dialog: HTMLElement = await screen.findByRole("dialog");

  await settle();
  return dialog;
};

beforeEach(async () => {
  asked = [];
  window.localStorage.clear();
  PermissionGate.clearPermissionPropsCache();
  TableFilterUrlState.resetClaimedKeys();
  window.history.replaceState(window.history.state, "", "/admin/settings");
  Navigation.setLocation({
    pathname: "/admin/settings",
    search: "",
    hash: "",
    state: null,
    key: "test",
  });
  await act(async () => {
    await AdminI18n.changeLanguage("en");
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe.each(LISTS)("Settings > %s", (_name: string, list: List) => {
  test("marks the row that the environment sets, and says where it is changed", async () => {
    await open(list);

    const marks: Array<HTMLElement> = within(
      rowOf("From the environment"),
    ).getAllByTestId(SET_BY_ENVIRONMENT_MARK_TEST_ID);

    expect(marks).toHaveLength(1);
    expect(withoutIsolates(marks[0]!.textContent || "")).toBe(list.mark);
    expect(describedBy(marks[0]!)).toBe(list.sentence);
    expect(
      within(rowOf("Added by hand")).queryByTestId(
        SET_BY_ENVIRONMENT_MARK_TEST_ID,
      ),
    ).toBeNull();
    expect(asked).toHaveLength(1);
    expect(asked[0]).toMatch(new RegExp(`${list.path}$`));
  });

  test("offers its Delete only where the row is not set up again", async () => {
    await open(list);

    const ofTheEnvironment: HTMLElement = deleteOf("From the environment");

    if (list.isDeletedHere) {
      expect(ofTheEnvironment).not.toHaveAttribute("aria-disabled", "true");
    } else {
      expect(ofTheEnvironment).toHaveAttribute("aria-disabled", "true");
      expect(describedBy(ofTheEnvironment)).toBe(list.sentence);
    }

    fireEvent.keyDown(ofTheEnvironment, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("menu")).toBeNull();
    });
    expect(deleteOf("Added by hand")).not.toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });

  test("edits of it what the environment does not set, and sends that alone", async () => {
    await open(list);

    const saved: Array<JSONObject> = [];

    jest
      .spyOn(AdminModelAPI, "createOrUpdate")
      .mockImplementation(async (data: unknown) => {
        const { model } = data as { model: BaseModel };

        saved.push(BaseModel.toJSONObject(model, list.modelType));
        return new HTTPResponse(200, model as never, {}) as never;
      });

    const dialog: HTMLElement = await editOf("From the environment");

    expect(withoutIsolates(dialog.textContent || "")).toContain(list.sentence);

    for (const label of list.labels) {
      expect(within(dialog).getByText(label)).toBeVisible();
    }

    for (const label of [
      list.firstLabelInFull,
      "Name",
      "Description",
      "More fields",
      "API Key",
    ]) {
      expect(within(dialog).queryByText(label)).toBeNull();
    }

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Save Changes" }),
    );
    await waitFor(() => {
      expect(saved).toHaveLength(1);
    });

    expect(saved[0]!["_id"]).toBe(SET);

    for (const column of Object.keys(saved[0]!)) {
      expect(["_id", ...list.sent]).toContain(column);
    }

    // Saved, the list is read again, and what the environment sets with it.
    await waitFor(() => {
      expect(asked).toHaveLength(2);
    });
  });

  test("edits a row added by hand in full", async () => {
    await open(list);

    const dialog: HTMLElement = await editOf("Added by hand");

    expect(withoutIsolates(dialog.textContent || "")).not.toContain("Set by");
    expect(within(dialog).getByText(list.firstLabelInFull)).toBeVisible();
  });

  test("marks nothing while the server does not say, and says it in the reader's words", async () => {
    await open(list, new HTTPErrorResponse(503, {}, {}));

    expect(screen.queryByTestId(SET_BY_ENVIRONMENT_MARK_TEST_ID)).toBeNull();

    cleanup();
    jest.restoreAllMocks();
    TableFilterUrlState.resetClaimedKeys();
    await act(async () => {
      await AdminI18n.changeLanguage("de");
    });
    await open(list);

    const [mark]: Array<HTMLElement> = within(
      rowOf("From the environment"),
    ).getAllByTestId(SET_BY_ENVIRONMENT_MARK_TEST_ID);

    expect(withoutIsolates(mark!.textContent || "")).toBe(
      list.mark.replace("Set by", "Festgelegt durch"),
    );
    expect(describedBy(mark!)).toContain("Helm-Charts");
  });
});
