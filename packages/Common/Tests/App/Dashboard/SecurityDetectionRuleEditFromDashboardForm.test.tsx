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
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Issue #12539, from the Dashboard's Edit dialog to the row: "Updating a
 * detection rule fails with 500 'Cannot read properties of null (reading
 * 'trim')' when groupByField / distinctCountField is null".
 *
 * A rule that never set a Group By Field or a Distinct Count Field holds
 * null there - a rule from the Rule Library counts no distinct values, and
 * one written by hand often groups nothing - and the API answers it as
 * null. The Edit dialog sends every field it has, a field nobody touched as
 * it was read, so saving such a rule sent null, and the service trimmed it
 * as text: the save failed with a server error whatever was changed. The
 * reporter's way - clearing Group By Field - failed the same, on the
 * Distinct Count Field they never touched.
 *
 * Here the real Edit dialog opens on the rule as the API answers it, with
 * the page's own fields and steps; a person changes what they came to
 * change and saves; what the dialog hands the API is sent the way ModelAPI
 * sends it and read the way BaseAPI.updateItem reads it
 * (readCrudUpdateData); and the real service writes it - hooks,
 * permissions and all - to the rule's row in an in-memory table, as a
 * security admin.
 */

jest.setTimeout(60000);

const WAIT: { timeout: number } = { timeout: 20000 };

const mockCreateOrUpdate: MockFunction = getJestMockFunction();
const mockGetItem: MockFunction = getJestMockFunction();

/*
 * How long the project keeps its security events is read from the server
 * on its own (SecurityEventRetentionUi.test.tsx): not known here, so
 * nothing is said of it (#10432).
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/Retention/UseSecurityEventRetention",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return mockCreateOrUpdate(...args);
      },
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      getList: async (): Promise<unknown> => {
        return { data: [], count: 0, skip: 0, limit: 10 };
      },
      count: async (): Promise<number> => {
        return 0;
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

type TableProps = Record<string, unknown>;

const mockTables: Array<TableProps> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: TableProps): null => {
      mockTables.push(props);
      return null;
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/AnalyticsModelTable", () => {
  return {
    __esModule: true,
    default: (): null => {
      return null;
    },
  };
});

/*
 * The notice about events that arrived too late for the rules reads the
 * server on its own (SecurityEventsLateArrivalsNotice.test.tsx).
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/LateArrivals/LateArrivalsNotice",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

import DetectionRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/DetectionRules";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import DetectionRule from "../../../Models/DatabaseModels/DetectionRule";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "../../../Models/DatabaseModels/Project";
import DetectionRuleService from "../../../Server/Services/DetectionRuleService";
import { readCrudUpdateData } from "../../../Server/Utils/Database/CrudRouteWrites";
import logger from "../../../Server/Utils/Logger";
import Route from "../../../Types/API/Route";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import { FormType, ModelField } from "../../../UI/Components/Forms/ModelForm";
import { FormStep } from "../../../UI/Components/Forms/Types/FormStep";
import ModelFormModal from "../../../UI/Components/ModelFormModal/ModelFormModal";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";
import { getJestSpyOn } from "../../Spy";
import {
  InMemoryTable,
  StoredRow,
  useInMemoryTable,
} from "../../Server/TestingUtils/InMemoryRepository";
import { stubProjectDirectory } from "../../Server/TestingUtils/ProjectDirectory";
import { ON_HIGHEST_PLAN } from "../../Server/TestingUtils/RequestPlan";

const PROJECT_ID: ObjectID = new ObjectID(
  "12539f0a-1111-4111-8111-111111111111",
);

const RULE_ID: string = "12539f0a-2222-4222-8222-222222222222";

const SIGMA_YAML: string = [
  "title: Failed logon burst",
  "detection:",
  "  selection:",
  "    className: Authentication",
  "    statusName: Failure",
  "  condition: selection",
].join("\n");

/*
 * A rule as the Rule Library adds it: grouped by the address, counting the
 * events - so its Distinct Count Field is the column's empty, null - and
 * firing at ten. Every other column a person may leave empty is empty too.
 */
function libraryRuleRow(): StoredRow {
  return {
    _id: RULE_ID,
    projectId: PROJECT_ID,
    name: "Failed logon burst",
    sigmaRuleYaml: SIGMA_YAML,
    description: null,
    isEnabled: true,
    isRealTime: false,
    evaluationIntervalInMinutes: 5,
    matchCountThreshold: 10,
    groupByField: "principalIp",
    distinctCountField: null,
    riskScore: null,
    responseSteps: null,
    shouldCreateCase: true,
    shouldCreateAlert: false,
    shouldCreateIncident: false,
    shouldWriteDetectionFinding: true,
  };
}

// A rule written by hand that groups nothing and counts events.
function ungroupedRuleRow(): StoredRow {
  return {
    ...libraryRuleRow(),
    name: "Any failed logon",
    matchCountThreshold: 1,
    groupByField: null,
  };
}

/*
 * The rule as the Edit dialog reads it: the API sends the stored row as
 * BaseModel.toJSON - an empty column as null - and ModelAPI.getItem reads
 * the answer with BaseModel.fromJSONObject.
 */
function asTheApiAnswersIt(row: StoredRow): DetectionRule {
  const stored: DetectionRule = new DetectionRule();

  for (const [column, value] of Object.entries(row)) {
    (stored as unknown as StoredRow)[column] = value;
  }

  const answer: JSONObject = JSON.parse(
    JSON.stringify(BaseModel.toJSON(stored, DetectionRule)),
  ) as JSONObject;

  return BaseModel.fromJSONObject(answer, DetectionRule) as DetectionRule;
}

async function settle(): Promise<void> {
  for (let index: number = 0; index < 20; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

function pageProps(): PageComponentProps {
  const project: Project = new Project();
  project.id = PROJECT_ID;

  return {
    pageRoute: new Route("/dashboard/security-events"),
    currentProject: project,
    hasPaymentMethod: true,
  } as unknown as PageComponentProps;
}

// The page's table, as its Edit dialog: what ModelTable hands ModelFormModal.
async function openEdit(): Promise<HTMLElement> {
  const drawn: ReturnType<typeof render> = render(
    <MemoryRouter>
      <DetectionRulesPage {...pageProps()} />
    </MemoryRouter>,
  );
  const table: TableProps = mockTables[0]!;

  drawn.unmount();

  const fields: Array<ModelField<DetectionRule>> = (
    table["formFields"] as Array<ModelField<DetectionRule>>
  ).filter((field: ModelField<DetectionRule>): boolean => {
    return !field.doNotShowWhenEditing;
  });

  render(
    <MemoryRouter>
      <ModelFormModal<DetectionRule>
        modelType={DetectionRule}
        title="Edit Detection Rule"
        submitButtonText="Save Changes"
        formProps={{
          name: "security-form",
          id: "security-form",
          modelType: DetectionRule,
          fields: fields,
          steps: table["formSteps"] as Array<FormStep<DetectionRule>>,
          formType: FormType.Update,
        }}
        modelIdToEdit={new ObjectID(RULE_ID)}
      />
    </MemoryRouter>,
  );

  await waitFor(() => {
    expect(mockGetItem).toHaveBeenCalled();
  }, WAIT);

  await waitFor(() => {
    expect(
      within(screen.getByTestId("modal")).getByRole("textbox", {
        name: /^Sigma Rule \(YAML\)/,
      }),
    ).toHaveValue(SIGMA_YAML);
  }, WAIT);
  await settle();

  return screen.getByTestId("modal");
}

// On to On Match, and its More fields open: where the two field names are.
async function openOnMatchMoreFields(dialog: HTMLElement): Promise<void> {
  fireEvent.click(within(dialog).getByTestId("modal-footer-next-button"));
  await settle();

  fireEvent.click(within(dialog).getByRole("button", { name: /More fields/ }));
  await settle();
}

async function save(dialog: HTMLElement): Promise<void> {
  fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));

  await waitFor(() => {
    expect(mockCreateOrUpdate).toHaveBeenCalledTimes(1);
  }, WAIT);
}

/*
 * What the dialog handed the API, as BaseAPI.updateItem reads it: ModelAPI
 * sends { data: BaseModel.toJSON(model) } as JSON, and the route reads its
 * `data` with readCrudUpdateData.
 */
function receivedByTheApi(): JSONObject {
  const request: { model: BaseModel; formType: FormType } = mockCreateOrUpdate
    .mock.calls[0]![0] as { model: BaseModel; formType: FormType };

  expect(request.formType).toBe(FormType.Update);

  const body: JSONObject = JSON.parse(
    JSON.stringify({
      data: JSONFunctions.serialize(
        BaseModel.toJSON(request.model, DetectionRule),
      ),
    }),
  ) as JSONObject;

  return readCrudUpdateData(
    body["data"] as JSONObject,
    new DetectionRule(),
  ) as unknown as JSONObject;
}

function securityAdmin(): DatabaseCommonInteractionProps {
  return {
    ...ON_HIGHEST_PLAN,
    tenantId: PROJECT_ID,
    userId: ObjectID.generate(),
    userType: UserType.User,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: [
          {
            _type: "UserPermission",
            permission: Permission.SecurityAdmin,
            labelIds: [],
            isBlockPermission: false,
          } as UserPermission,
        ],
      },
    },
  } as unknown as DatabaseCommonInteractionProps;
}

// The update, as the API's route makes it once it has read the body.
async function saveOnTheServer(received: JSONObject): Promise<void> {
  const written: number = await DetectionRuleService.updateOneById({
    id: new ObjectID(RULE_ID),
    data: received as never,
    props: securityAdmin(),
  });

  expect(written).toBe(1);
}

let rules: InMemoryTable;

function givenStoredRule(row: StoredRow): void {
  rules = useInMemoryTable(DetectionRuleService, [row]);
  mockGetItem.mockResolvedValue(asTheApiAnswersIt(row));
}

function storedRule(): StoredRow {
  const row: StoredRow | undefined = rules.get(RULE_ID);

  if (!row) {
    throw new Error("The rule is not stored.");
  }

  return row;
}

beforeEach(() => {
  mockTables.length = 0;
  mockCreateOrUpdate.mockReset();
  mockCreateOrUpdate.mockImplementation(
    async (request: unknown): Promise<unknown> => {
      return { data: (request as { model: unknown }).model };
    },
  );
  mockGetItem.mockReset();
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
  // Every field is offered: who may write which column is not under test.
  jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);

  for (const silenced of ["debug", "info", "warn", "error"]) {
    getJestSpyOn(logger, silenced).mockImplementation((): void => {
      return undefined;
    });
  }

  stubProjectDirectory({});
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a detection rule edited from the Dashboard (#12539)", () => {
  test("a Rule Library rule, its threshold raised: saved, and the Distinct Count Field it never had stays empty", async () => {
    givenStoredRule(libraryRuleRow());

    const dialog: HTMLElement = await openEdit();
    await openOnMatchMoreFields(dialog);

    // Untouched: empty, as it was read.
    expect(within(dialog).getByPlaceholderText("principalUser")).toHaveValue(
      "",
    );

    fireEvent.change(
      within(dialog).getByRole("spinbutton", {
        name: /^Match Count Threshold/,
      }),
      { target: { value: "20" } },
    );
    await settle();
    await save(dialog);

    const received: JSONObject = receivedByTheApi();

    // What the reporter's server was handed: the field nobody touched, as read.
    expect(received["distinctCountField"]).toBeNull();
    expect(received["groupByField"]).toBe("principalIp");
    expect(received["matchCountThreshold"]).toBe(20);

    await saveOnTheServer(received);

    const row: StoredRow = storedRule();

    expect(row["matchCountThreshold"]).toBe(20);
    expect(row["groupByField"]).toBe("principalIp");
    expect(row["distinctCountField"]).toBeNull();
  });

  test("the reporter's steps: Group By Field cleared and saved, so the rule groups every match together", async () => {
    givenStoredRule(libraryRuleRow());

    const dialog: HTMLElement = await openEdit();
    await openOnMatchMoreFields(dialog);

    const groupByField: HTMLElement =
      within(dialog).getByPlaceholderText("principalHost");

    expect(groupByField).toHaveValue("principalIp");

    fireEvent.change(groupByField, { target: { value: "" } });
    await settle();
    await save(dialog);

    const received: JSONObject = receivedByTheApi();

    // The emptied box is sent as text with nothing in it...
    expect(received["groupByField"]).toBe("");
    // ...beside the field the reporter never touched, as it was read.
    expect(received["distinctCountField"]).toBeNull();

    await saveOnTheServer(received);

    const row: StoredRow = storedRule();

    // Empty: the rule groups nothing, as the form's field says.
    expect(row["groupByField"]).toBe("");
    expect(row["distinctCountField"]).toBeNull();
    expect(row["matchCountThreshold"]).toBe(10);
  });

  test("a rule that groups nothing, renamed: saved, both field names left empty", async () => {
    givenStoredRule(ungroupedRuleRow());

    const dialog: HTMLElement = await openEdit();

    fireEvent.change(
      within(dialog).getByPlaceholderText("e.g. Failed logon burst"),
      {
        target: { value: "Any failed sign-in" },
      },
    );
    await settle();

    fireEvent.click(within(dialog).getByTestId("modal-footer-next-button"));
    await settle();
    await save(dialog);

    const received: JSONObject = receivedByTheApi();

    expect(received["groupByField"]).toBeNull();
    expect(received["distinctCountField"]).toBeNull();

    await saveOnTheServer(received);

    const row: StoredRow = storedRule();

    expect(row["name"]).toBe("Any failed sign-in");
    expect(row["groupByField"]).toBeNull();
    expect(row["distinctCountField"]).toBeNull();
  });

  test("a field name typed with a space from a paste is saved trimmed, so the rule finds the field", async () => {
    givenStoredRule(ungroupedRuleRow());

    const dialog: HTMLElement = await openEdit();
    await openOnMatchMoreFields(dialog);

    fireEvent.change(within(dialog).getByPlaceholderText("principalHost"), {
      target: { value: "principalIp " },
    });
    fireEvent.change(within(dialog).getByPlaceholderText("principalUser"), {
      target: { value: " principalUser" },
    });
    await settle();
    await save(dialog);

    await saveOnTheServer(receivedByTheApi());

    const row: StoredRow = storedRule();

    expect(row["groupByField"]).toBe("principalIp");
    expect(row["distinctCountField"]).toBe("principalUser");
  });
});
