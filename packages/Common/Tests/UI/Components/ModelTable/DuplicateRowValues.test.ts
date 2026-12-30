import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import answerSelect from "../../../Helpers/AnswerSelect";

/*
 * What the form of a row's copy asks and starts with
 * (ModelTable/DuplicateRowValues): the Edit form's fields, on the answers
 * the original has now. The forms of the lists that offer it are held to it
 * page by page (Tests/App/Dashboard/RuleCopies.test.tsx).
 */

let heldPermissions: Array<unknown> = [];

jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return heldPermissions;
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

jest.mock("../../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import DetectionRule from "../../../../Models/DatabaseModels/DetectionRule";
import IncidentGroupingRule from "../../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentLabelRule from "../../../../Models/DatabaseModels/IncidentLabelRule";
import IncidentOwnerRule from "../../../../Models/DatabaseModels/IncidentOwnerRule";
import StatusPage from "../../../../Models/DatabaseModels/StatusPage";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import FileModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/FileModel";
import Dictionary from "../../../../Types/Dictionary";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import { ModelField } from "../../../../UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import {
  fetchDuplicateValues,
  getDuplicateFormFields,
} from "../../../../UI/Components/ModelTable/DuplicateRowValues";
import { getOwnersFormField } from "../../../../UI/Components/PeoplePicker/OwnersFormField";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";

const RULE_ID: string = "11111111-1111-4111-8111-111111111111";
const MONITOR_ID: string = "22222222-2222-4222-8222-222222222222";
const LABEL_ID: string = "33333333-3333-4333-8333-333333333333";
const ARCHIVED_LABEL_ID: string = "44444444-4444-4444-8444-444444444444";
const USER_ID: string = "55555555-5555-4555-8555-555555555555";
const TEAM_ID: string = "66666666-6666-4666-8666-666666666666";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

const modelAPI: typeof ModelAPI = {
  getItem: getItemMock,
  getList: getListMock,
} as unknown as typeof ModelAPI;

// The record every read of one row is answered with.
function serve<TBaseModel extends BaseModel>(
  modelType: { new (): TBaseModel },
  record: Dictionary<unknown>,
): void {
  getItemMock.mockImplementation(async (request: unknown): Promise<unknown> => {
    return answerSelect<TBaseModel>({
      modelType: modelType,
      record: { _id: RULE_ID, ...record },
      select: (request as { select: unknown }).select,
    });
  });
}

function field<TBaseModel extends BaseModel>(
  column: string,
  options?: Partial<ModelField<TBaseModel>>,
): ModelField<TBaseModel> {
  return {
    field: { [column]: true },
    title: column,
    fieldType: FormFieldSchemaType.Text,
    ...options,
  } as ModelField<TBaseModel>;
}

async function copyOf<TBaseModel extends BaseModel>(
  modelType: { new (): TBaseModel },
  formFields: Array<ModelField<TBaseModel>>,
  options?: {
    alsoReadColumns?: Array<string>;
    onItemFetched?: (item: TBaseModel) => Promise<TBaseModel>;
  },
): Promise<Dictionary<unknown>> {
  return (await fetchDuplicateValues<TBaseModel>({
    modelType: modelType,
    modelAPI: modelAPI,
    recordId: new ObjectID(RULE_ID),
    formFields: getDuplicateFormFields(formFields),
    alsoReadColumns: options?.alsoReadColumns || [],
    onItemFetched: options?.onItemFetched,
  })) as unknown as Dictionary<unknown>;
}

function selectedColumns(): Array<string> {
  const request: { select: Dictionary<unknown> } = getItemMock.mock
    .calls[0]![0] as { select: Dictionary<unknown> };

  return Object.keys(request.select).sort();
}

beforeEach(() => {
  heldPermissions = [Permission.ProjectAdmin];
  getItemMock.mockReset();
  getListMock.mockReset();
  getListMock.mockImplementation(async (): Promise<unknown> => {
    return { data: [], count: 0, skip: 0, limit: 10 };
  });
});

describe("the fields of a copy's form", () => {
  test("are those of Create and of Edit, in the form's order", () => {
    const fields: Array<ModelField<IncidentLabelRule>> = [
      field<IncidentLabelRule>("name"),
      field<IncidentLabelRule>("isEnabled", { doNotShowWhenCreating: true }),
      field<IncidentLabelRule>("description", { doNotShowWhenEditing: true }),
      field<IncidentLabelRule>("incidentTitlePattern", {
        doNotShowWhenCreating: true,
        doNotShowWhenEditing: true,
      }),
    ];

    expect(getDuplicateFormFields(fields)).toEqual([
      fields[0],
      fields[1],
      fields[2],
    ]);
  });
});

describe("what a copy's form starts with", () => {
  test("a rule's conditions, though no field of its form names them", async () => {
    const criteria: Dictionary<unknown> = {
      schemaVersion: 1,
      filterCondition: "Any",
      filters: [
        { field: "monitors", operator: "HasAnyOf", value: [MONITOR_ID] },
        { field: "incidentTitlePattern", operator: "Contains", value: "shop" },
      ],
    };

    serve(IncidentLabelRule, {
      name: "Label the shop",
      criteria: criteria,
      incidentTitlePattern: "(?!)",
      monitors: [],
    });

    const values: Dictionary<unknown> = await copyOf(IncidentLabelRule, [
      field<IncidentLabelRule>("monitors", {
        stepId: "match-criteria",
        fieldType: FormFieldSchemaType.MultiSelectDropdown,
      }),
      field<IncidentLabelRule>("incidentTitlePattern", {
        stepId: "match-criteria",
      }),
      field<IncidentLabelRule>("name"),
    ]);

    expect(values["criteria"]).toEqual(criteria);
  });

  test("the people and teams an owner rule adds, by id", async () => {
    serve(IncidentOwnerRule, {
      name: "Owners of the shop",
      ownerUsers: [{ _id: USER_ID, name: "Ada" }],
      ownerTeams: [{ _id: TEAM_ID, name: "Platform" }],
    });

    const values: Dictionary<unknown> = await copyOf(IncidentOwnerRule, [
      field<IncidentOwnerRule>("name"),
      getOwnersFormField<IncidentOwnerRule>({
        stepId: "owners",
      }) as ModelField<IncidentOwnerRule>,
    ]);

    expect(values["ownerUsers"]).toEqual([USER_ID]);
    expect(values["ownerTeams"]).toEqual([TEAM_ID]);
    // The picker's own key names the field, and holds nothing.
    expect(values["owners"]).toBeUndefined();
  });

  test("whether the original is on, which a new record is not asked", async () => {
    serve(IncidentLabelRule, { name: "Label the shop", isEnabled: false });

    const values: Dictionary<unknown> = await copyOf(IncidentLabelRule, [
      field<IncidentLabelRule>("name"),
      field<IncidentLabelRule>("isEnabled", {
        fieldType: FormFieldSchemaType.Toggle,
        doNotShowWhenCreating: true,
      }),
    ]);

    expect(values["isEnabled"]).toBe(false);
  });

  test("a list kept as a column's own JSON whole, though its entries carry ids", async () => {
    const responseSteps: Array<Dictionary<unknown>> = [
      { _id: "1", id: "1", phase: "Contain", text: "Lock the account" },
      { _id: "2", id: "2", phase: "Recover", text: "Reset its password" },
    ];

    serve(DetectionRule, {
      name: "Failed logon burst",
      responseSteps: responseSteps,
    });

    const values: Dictionary<unknown> = await copyOf(DetectionRule, [
      field<DetectionRule>("name"),
      field<DetectionRule>("responseSteps", {
        fieldType: FormFieldSchemaType.CustomComponent,
      }),
    ]);

    expect(values["responseSteps"]).toEqual(responseSteps);
  });

  test("nothing where the original has nothing, so no default is filled in for it", async () => {
    serve(IncidentGroupingRule, {
      name: "Group the shop",
      timeWindowMinutes: null,
    });

    const values: Dictionary<unknown> = await copyOf(IncidentGroupingRule, [
      field<IncidentGroupingRule>("name"),
      field<IncidentGroupingRule>("timeWindowMinutes", {
        fieldType: FormFieldSchemaType.Number,
        defaultValue: 60,
      }),
    ]);

    expect(values["timeWindowMinutes"]).toBeNull();
  });

  test("the relations its pickers hold, by id, without the archived values a new record may not have", async () => {
    serve(IncidentLabelRule, {
      name: "Label the shop",
      labelsToAdd: [
        { _id: LABEL_ID, name: "shop", isArchived: false },
        { _id: ARCHIVED_LABEL_ID, name: "old shop", isArchived: true },
      ],
    });

    const values: Dictionary<unknown> = await copyOf(IncidentLabelRule, [
      field<IncidentLabelRule>("name"),
      field<IncidentLabelRule>("labelsToAdd", {
        fieldType: FormFieldSchemaType.MultiSelectDropdown,
      }),
    ]);

    expect(values["labelsToAdd"]).toEqual([LABEL_ID]);
  });

  test("an archived label that a rule matches by, which is a condition and no pick", async () => {
    serve(IncidentLabelRule, {
      name: "Label the old shop",
      criteria: null,
      incidentLabels: [
        { _id: ARCHIVED_LABEL_ID, name: "old shop", isArchived: true },
      ],
    });

    const values: Dictionary<unknown> = await copyOf(IncidentLabelRule, [
      field<IncidentLabelRule>("incidentLabels", {
        stepId: "match-criteria",
        fieldType: FormFieldSchemaType.MultiSelectDropdown,
      }),
      field<IncidentLabelRule>("name"),
    ]);

    expect(values["incidentLabels"]).toEqual([ARCHIVED_LABEL_ID]);
  });

  test("its files as files", async () => {
    serve(StatusPage, {
      name: "Shop status",
      logoFile: {
        _id: MONITOR_ID,
        name: "logo.png",
        fileType: "image/png",
        file: null,
      },
    });

    const values: Dictionary<unknown> = await copyOf(StatusPage, [
      field<StatusPage>("name"),
      field<StatusPage>("logoFile", { fieldType: FormFieldSchemaType.File }),
    ]);

    expect(values["logoFile"]).toBeInstanceOf(FileModel);
    expect((values["logoFile"] as FileModel)._id).toBe(MONITOR_ID);
  });

  test("what the form reads beside its fields, and none of the original's own columns", async () => {
    serve(IncidentLabelRule, {
      name: "Label the shop",
      emptiedLimits: ["monitors"],
      description: "Not a field of this form",
    });

    const values: Dictionary<unknown> = await copyOf(
      IncidentLabelRule,
      [field<IncidentLabelRule>("name")],
      { alsoReadColumns: ["emptiedLimits"] },
    );

    expect(selectedColumns()).toEqual(["emptiedLimits", "name"]);
    expect(values).toEqual({
      name: "Label the shop 2",
      emptiedLimits: ["monitors"],
    });
  });

  test("no column the person may not read is asked for: the answer would be refused whole", async () => {
    heldPermissions = [];
    serve(IncidentLabelRule, { name: "Label the shop" });

    const values: Dictionary<unknown> = await copyOf(IncidentLabelRule, [
      field<IncidentLabelRule>("name"),
      field<IncidentLabelRule>("labelsToAdd", {
        fieldType: FormFieldSchemaType.MultiSelectDropdown,
      }),
    ]);

    expect(selectedColumns()).toEqual([]);
    expect(values).toEqual({});
  });

  describe("what the page fills in on Edit", () => {
    const owningTeams: ModelField<IncidentOwnerRule> = field<IncidentOwnerRule>(
      "ruleOwningTeams",
      {
        fieldType: FormFieldSchemaType.PeoplePicker,
        formOnly: true,
        peoplePicker: {
          kinds: [{ kind: "Team", valueKey: "owningTeams" }],
        },
      } as unknown as Partial<ModelField<IncidentOwnerRule>>,
    );

    const fillInOwningTeams: (
      item: IncidentOwnerRule,
    ) => Promise<IncidentOwnerRule> = async (
      item: IncidentOwnerRule,
    ): Promise<IncidentOwnerRule> => {
      // It is asked about the original, so it is handed the original's id.
      expect(item._id).toBe(RULE_ID);
      (item as unknown as Dictionary<unknown>)["owningTeams"] = [TEAM_ID];

      return item;
    };

    test("is on the copy's form too", async () => {
      serve(IncidentOwnerRule, { name: "Owners of the shop" });

      const values: Dictionary<unknown> = await copyOf(
        IncidentOwnerRule,
        [field<IncidentOwnerRule>("name"), owningTeams],
        { onItemFetched: fillInOwningTeams },
      );

      expect(values).toEqual({
        name: "Owners of the shop 2",
        owningTeams: [TEAM_ID],
      });
    });

    test("is left out where this person is not shown its picker, as nothing they see says it", async () => {
      serve(IncidentOwnerRule, { name: "Owners of the shop" });

      const values: Dictionary<unknown> = await copyOf(
        IncidentOwnerRule,
        [
          field<IncidentOwnerRule>("name"),
          {
            ...owningTeams,
            showIf: (): boolean => {
              return false;
            },
          },
        ],
        { onItemFetched: fillInOwningTeams },
      );

      expect(values).toEqual({ name: "Owners of the shop 2" });
    });

    test("columns whose picker is hidden for now stay: another answer shows it again", async () => {
      serve(IncidentOwnerRule, {
        name: "Owners of the shop",
        ownerTeams: [{ _id: TEAM_ID }],
      });

      const values: Dictionary<unknown> = await copyOf(IncidentOwnerRule, [
        field<IncidentOwnerRule>("name"),
        getOwnersFormField<IncidentOwnerRule>({
          showIf: (): boolean => {
            return false;
          },
        }) as ModelField<IncidentOwnerRule>,
      ]);

      expect(values["ownerTeams"]).toEqual([TEAM_ID]);
    });
  });
});

describe("the name of a copy", () => {
  beforeEach(() => {
    getListMock.mockImplementation(async (): Promise<unknown> => {
      return {
        data: ["Label the shop", "Label the shop 2"].map(
          (name: string): IncidentLabelRule => {
            const rule: IncidentLabelRule = new IncidentLabelRule();
            rule.name = name;
            return rule;
          },
        ),
        count: 2,
        skip: 0,
        limit: 10,
      };
    });
  });

  test("is the original's, numbered past the names the project has", async () => {
    serve(IncidentLabelRule, { name: "Label the shop" });

    const values: Dictionary<unknown> = await copyOf(IncidentLabelRule, [
      field<IncidentLabelRule>("name"),
    ]);

    expect(values["name"]).toBe("Label the shop 3");
  });

  test("is numbered though the form does not ask it, never the original's own", async () => {
    serve(IncidentLabelRule, { name: "Label the shop 2" });

    const values: Dictionary<unknown> = await copyOf(IncidentLabelRule, [
      field<IncidentLabelRule>("description"),
    ]);

    expect(values["name"]).toBe("Label the shop 3");
  });
});

describe("an original that is gone", () => {
  test("is said, and opens no form that is a copy of nothing", async () => {
    getItemMock.mockImplementation(async (): Promise<null> => {
      return null;
    });

    await expect(
      copyOf(IncidentLabelRule, [field<IncidentLabelRule>("name")]),
    ).rejects.toThrow(
      "Incident Label Rule not found. It may have been deleted.",
    );
  });
});
