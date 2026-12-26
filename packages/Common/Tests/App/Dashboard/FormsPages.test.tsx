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
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter, Route, Routes } from "react-router-dom";

/*
 * The Forms product's pages, wired: the list of forms (and what creating
 * one asks and does), every submission, and a form's own pages - Build,
 * On Submit, Share, Submissions and Delete. The tables, detail cards and
 * builder components are recorded rather than drawn: each has a suite of
 * its own, and what matters here is what each page hands them.
 */

const recordedTables: Array<Record<string, unknown>> = [];
const recordedDetailCards: Array<Record<string, unknown>> = [];
const recordedDeletes: Array<Record<string, unknown>> = [];
const recorded: Record<string, Array<Record<string, unknown>>> = {
  builder: [],
  templates: [],
  duplicate: [],
  submissions: [],
  status: [],
  shareLink: [],
  target: [],
  mapping: [],
  ipAllowlist: [],
};

let mockStoredForm: Record<string, unknown> | null = null;
// How many forms the project has: one, unless a test says otherwise.
let mockCountForms: () => Promise<number> = async (): Promise<number> => {
  return 1;
};

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): ReactElement => {
      recordedTables.push(props);
      return React.createElement("div", {
        "data-testid": `table-${String(props["name"])}`,
      });
    },
  };
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): ReactElement => {
      recordedDetailCards.push(props);
      return React.createElement("div", {
        "data-testid": `card-${String(props["name"])}`,
      });
    },
  };
});

jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): ReactElement => {
      recordedDeletes.push(props);
      return React.createElement("div", { "data-testid": "model-delete" });
    },
  };
});

type RecorderFunction = (
  name: string,
) => React.FunctionComponent<Record<string, unknown>>;

const mockRecorder: RecorderFunction = (name: string) => {
  const Recorder: React.FunctionComponent<Record<string, unknown>> = (
    props: Record<string, unknown>,
  ): ReactElement => {
    (
      (
        globalThis as unknown as {
          __formsPagesRecorded: Record<string, Array<unknown>>;
        }
      ).__formsPagesRecorded[name] as Array<unknown>
    ).push(props);
    return React.createElement("div", { "data-testid": `stub-${name}` });
  };

  Recorder.displayName = `Recorded(${name})`;

  return Recorder;
};

(
  globalThis as unknown as { __formsPagesRecorded: unknown }
).__formsPagesRecorded = recorded;

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/Builder/FormBuilder",
  () => {
    return { __esModule: true, default: mockRecorder("builder") };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/Templates/FormTemplates",
  () => {
    return { __esModule: true, default: mockRecorder("templates") };
  },
);

jest.mock("../../../UI/Components/DuplicateModel/DuplicateModel", () => {
  return { __esModule: true, default: mockRecorder("duplicate") };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/Submissions/FormSubmissionsTable",
  () => {
    return { __esModule: true, default: mockRecorder("submissions") };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FormStatusCard",
  () => {
    return { __esModule: true, default: mockRecorder("status") };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FormShareLinkCard",
  () => {
    return { __esModule: true, default: mockRecorder("shareLink") };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/OnSubmit/FormTargetCard",
  () => {
    return { __esModule: true, default: mockRecorder("target") };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/OnSubmit/FormMappingCard",
  () => {
    return { __esModule: true, default: mockRecorder("mapping") };
  },
);

/*
 * The IP allowlist is an Enterprise feature with a shell of its own
 * (EnterpriseSettingShells holds the shell, ee/Tests/UI/IpAllowlists the
 * card): this page only hands it the form and the form's words.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/IpAllowlist/IpAllowlistSettings",
  () => {
    return { __esModule: true, default: mockRecorder("ipAllowlist") };
  },
);

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        const ObjectIDClass: any = jest.requireActual(
          "../../../Types/ObjectID",
        ) as any;
        return new ObjectIDClass.default(
          "11111111-1111-4111-8111-111111111111",
        );
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (): Promise<unknown> => {
        if (!mockStoredForm) {
          return null;
        }

        const FormClass: any = (
          jest.requireActual("../../../Models/DatabaseModels/Form") as any
        ).default;
        const form: any = new FormClass();
        Object.assign(form, mockStoredForm);
        return form;
      },
      // Whether the project has a form yet (the list's first run).
      count: (): Promise<number> => {
        return mockCountForms();
      },
    },
  };
});

import Alert from "../../../Models/DatabaseModels/Alert";
import Form from "../../../Models/DatabaseModels/Form";
import Incident from "../../../Models/DatabaseModels/Incident";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import Route_ from "../../../Types/API/Route";
import { FormField, FormFieldSource } from "../../../Types/Form/FormField";
import FormTargetType from "../../../Types/Form/FormTargetType";
import { CardSelectOption } from "../../../UI/Components/CardSelect/CardSelect";
import Field from "../../../UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import { getJestSpyOn } from "../../Spy";
import FormsCopy from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FormsCopy";
import { getDeleteConsequence } from "../../../UI/Components/DeleteConfirmation/DeleteConsequences";
import Forms from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/Forms";
import FormsSubmissions from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/Submissions";
import FormBuild from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Build";
import FormDelete from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Delete";
import FormOnSubmit from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/OnSubmit";
import FormShare, {
  FORM_SHARE_MORE_SETTINGS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Share";
import {
  listedNames,
  setChips,
} from "../../UI/Components/FoldedSection/FoldedSectionQueries";
import FormViewSubmissions from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Submissions";
import FormTemplatesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Templates";
import FormDuplicate from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Duplicate";
import FormDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/FormDuplicatePlan";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  FormsRoutePath,
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import { getFormsBreadcrumbs } from "../../../../App/FeatureSet/Dashboard/src/Utils/Breadcrumbs/FormsBreadcrumbs";
import Link from "../../../Types/Link";
import ObjectID from "../../../Types/ObjectID";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

const FORM_ID: string = "a1b2c3d4-0000-4000-8000-0000000000f1";

const PAGE_PROPS: PageComponentProps = {} as PageComponentProps;

async function renderAt(
  element: ReactElement,
  path: string = `/dashboard/p/forms/${FORM_ID}`,
): Promise<void> {
  await act(async () => {
    render(
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path="/dashboard/p/forms" element={element} />
          <Route path="/dashboard/p/forms/:id" element={element} />
        </Routes>
      </MemoryRouter>,
    );
  });

  // Let a page's own read land.
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
}

function lastRecorded(name: string): Record<string, unknown> {
  const calls: Array<Record<string, unknown>> = recorded[name]!;

  expect(calls.length).toBeGreaterThan(0);
  return calls[calls.length - 1]!;
}

function lastTable(): Record<string, unknown> {
  expect(recordedTables.length).toBeGreaterThan(0);
  return recordedTables[recordedTables.length - 1]!;
}

function fieldsOf(table: Record<string, unknown>): Array<Field<Form>> {
  return table["formFields"] as Array<Field<Form>>;
}

beforeEach(() => {
  recordedTables.length = 0;
  recordedDetailCards.length = 0;
  recordedDeletes.length = 0;

  for (const key of Object.keys(recorded)) {
    recorded[key]!.length = 0;
  }

  mockStoredForm = null;
  mockCountForms = async (): Promise<number> => {
    return 1;
  };
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the list of forms", () => {
  test("is the project's forms, in a table of its own", async () => {
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const table: Record<string, unknown> = lastTable();

    expect(table["modelType"]).toBe(Form);
    expect(table["id"]).toBe("forms-table");
    expect(table["userPreferencesKey"]).toBe("forms-table");
    expect(table["name"]).toBe("Forms");
    expect(JSON.stringify(table["query"])).toContain(
      "11111111-1111-4111-8111-111111111111",
    );
  });

  test("creates, opens and deletes forms from the list; editing happens on a form's own pages", async () => {
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const table: Record<string, unknown> = lastTable();

    expect(table["isCreateable"]).toBe(true);
    expect(table["isViewable"]).toBe(true);
    expect(table["isEditable"]).toBe(false);
    // Delete in each row's ⋯ menu and in Bulk Actions.
    expect(table["isDeleteable"]).toBe(true);
  });

  test("is the Forms card, with what forms are for, and the forms documentation", async () => {
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const table: Record<string, unknown> = lastTable();

    expect(table["cardProps"]).toEqual({
      title: FormsCopy.productTitle,
      description: FormsCopy.listDescription,
    });
    expect(table["noItemsMessage"]).toBe(FormsCopy.listEmpty);
    expect((table["documentationLink"] as Route_).toString()).toBe(
      "/docs/forms/index",
    );
  });

  test("a project with forms: the list alone, its empty state with its own Create", async () => {
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    expect(screen.queryByTestId("product-showcase")).toBeNull();
    expect(lastTable()["emptyState"]).not.toMatchObject({
      hideCreateButton: true,
    });
    expect(lastTable()["showCreateForm"]).toBe(false);
  });

  test("a new project: Forms explains itself under the empty table, and its Create Form opens the table's own form", async () => {
    getJestSpyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
    mockCountForms = async (): Promise<number> => {
      return 0;
    };
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const showcase: HTMLElement = await screen.findByTestId("product-showcase");
    expect(showcase).toHaveAttribute("data-product", "forms");
    // The table's empty state says what forms are for; this does not again.
    expect(
      within(showcase).queryByTestId("resource-showcase-description"),
    ).toBeNull();
    // The explanation's button is the list's Create: the table drops its own.
    expect(lastTable()["emptyState"]).toMatchObject({
      hideCreateButton: true,
    });
    expect(lastTable()["showCreateForm"]).toBe(false);

    const start: HTMLElement = within(showcase).getByTestId(
      "resource-showcase-add-button",
    );
    expect(start).toHaveTextContent("Create Form");
    await act(async () => {
      fireEvent.click(start);
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    });

    expect(lastTable()["showCreateForm"]).toBe(true);
  });

  test("a count that fails leaves the list as it was", async () => {
    mockCountForms = async (): Promise<number> => {
      throw new Error("The count failed.");
    };
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    expect(screen.queryByTestId("product-showcase")).toBeNull();
    expect(lastTable()["emptyState"]).not.toMatchObject({
      hideCreateButton: true,
    });
  });

  test("creating one asks a name, what it creates and a description - nothing more", async () => {
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const fields: Array<Field<Form>> = fieldsOf(lastTable());

    expect(
      fields.map((field: Field<Form>): string => {
        return Object.keys(field.field || {})[0]!;
      }),
    ).toEqual(["name", "targetType", "description"]);

    expect(fields[0]).toMatchObject({
      title: "Name",
      required: true,
      fieldType: FormFieldSchemaType.Text,
    });
    expect(fields[1]).toMatchObject({
      title: FormsCopy.createsTitle,
      required: true,
      fieldType: FormFieldSchemaType.CardSelect,
      defaultValue: FormTargetType.Incident,
    });
    expect(
      (fields[1]!.cardSelectOptions as Array<CardSelectOption>).map(
        (option: CardSelectOption): string => {
          return `${option.value}:${option.title}`;
        },
      ),
    ).toEqual([
      "Incident:Incident",
      // An alert, beside an incident (#10760): offered while not known refused.
      "Alert:Alert",
      "ScheduledMaintenance:Scheduled Maintenance",
    ]);
    expect(fields[2]).toMatchObject({
      title: "Description",
      required: false,
      fieldType: FormFieldSchemaType.Markdown,
      // Shown on the public page, where a private image cannot load.
      allowImageUpload: false,
    });
  });

  test("Alert is left out for someone known to be unable to create alerts", async () => {
    // Setting up a form that creates alerts takes permission to create them.
    getJestSpyOn(PermissionGate, "check").mockImplementation(((
      model: unknown,
    ): PermissionGateResult => {
      return model instanceof Alert
        ? {
            isAllowed: false,
            disabledReason: "You need Create Alert to do this.",
          }
        : { isAllowed: true };
    }) as never);

    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const table: Record<string, unknown> = lastTable();
    const targets: Field<Form> = fieldsOf(table)[1]!;

    expect(
      (targets.cardSelectOptions as Array<CardSelectOption>).map(
        (option: CardSelectOption): string => {
          return option.value;
        },
      ),
    ).toEqual([FormTargetType.Incident, FormTargetType.ScheduledMaintenance]);
    expect(targets.defaultValue).toBe(FormTargetType.Incident);
    expect(table["createDisabledReason"]).toBeUndefined();
  });

  test("when Incident is refused, Incident is left out and Create Form defaults to the first allowed target", async () => {
    getJestSpyOn(PermissionGate, "check").mockImplementation(((
      model: unknown,
    ): PermissionGateResult => {
      return model instanceof Incident
        ? {
            isAllowed: false,
            disabledReason: "You need Create Incident to do this.",
          }
        : { isAllowed: true };
    }) as never);

    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const table: Record<string, unknown> = lastTable();
    const targets: Field<Form> = fieldsOf(table)[1]!;

    expect(
      (targets.cardSelectOptions as Array<CardSelectOption>).map(
        (option: CardSelectOption): string => {
          return option.value;
        },
      ),
    ).toEqual([FormTargetType.Alert, FormTargetType.ScheduledMaintenance]);
    expect(targets.defaultValue).toBe(FormTargetType.Alert);
    expect(table["createInitialValues"]).toEqual({
      targetType: FormTargetType.Alert,
    });
    expect(table["createDisabledReason"]).toBeUndefined();
  });

  test("someone who may create only maintenance events is offered and defaulted to Scheduled Maintenance", async () => {
    getJestSpyOn(PermissionGate, "check").mockImplementation(((
      model: unknown,
    ): PermissionGateResult => {
      if (model instanceof Incident || model instanceof Alert) {
        return {
          isAllowed: false,
          disabledReason: "You need permission to create this record.",
        };
      }

      return { isAllowed: true };
    }) as never);

    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const table: Record<string, unknown> = lastTable();
    const targets: Field<Form> = fieldsOf(table)[1]!;

    expect(
      (targets.cardSelectOptions as Array<CardSelectOption>).map(
        (option: CardSelectOption): string => {
          return option.value;
        },
      ),
    ).toEqual([FormTargetType.ScheduledMaintenance]);
    expect(targets.defaultValue).toBe(FormTargetType.ScheduledMaintenance);
    expect(table["createInitialValues"]).toEqual({
      targetType: FormTargetType.ScheduledMaintenance,
    });
    expect(table["createDisabledReason"]).toBeUndefined();
  });

  test("when no target may be created, Create Form locks with the reason and the first-run showcase offers no button", async () => {
    getJestSpyOn(PermissionGate, "check").mockImplementation(((
      model: unknown,
    ): PermissionGateResult => {
      if (
        model instanceof Incident ||
        model instanceof Alert ||
        model instanceof ScheduledMaintenance
      ) {
        return {
          isAllowed: false,
          disabledReason: "You need permission to create this record.",
        };
      }

      return { isAllowed: true };
    }) as never);
    mockCountForms = async (): Promise<number> => {
      return 0;
    };

    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const table: Record<string, unknown> = lastTable();
    const targets: Field<Form> = fieldsOf(table)[1]!;

    expect(targets.cardSelectOptions).toEqual([]);
    expect(targets.defaultValue).toBeUndefined();
    expect(table["createInitialValues"]).toBeUndefined();
    expect(table["createDisabledReason"]).toBe(
      FormsCopy.createFormNoTargetPermission,
    );
    expect(table["emptyState"]).toBeUndefined();

    const showcase: HTMLElement = await screen.findByTestId("product-showcase");
    expect(
      within(showcase).queryByTestId("resource-showcase-add-button"),
    ).toBeNull();
  });

  test("each choice has its product's icon and its own words", async () => {
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const options: Array<CardSelectOption> = fieldsOf(lastTable())[1]!
      .cardSelectOptions as Array<CardSelectOption>;
    const alert: CardSelectOption | undefined = options.find(
      (option: CardSelectOption): boolean => {
        return option.value === FormTargetType.Alert;
      },
    );

    expect(alert).toMatchObject({
      title: "Alert",
      description:
        "Each submission creates an alert, so its owners are told without declaring an incident. Use it for warnings and things to check.",
    });
    expect(
      new Set(
        options.map((option: CardSelectOption): unknown => {
          return option.icon;
        }),
      ).size,
    ).toBe(options.length);
  });

  test("a new form starts with its target's questions, in the dashboard's language", async () => {
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const onBeforeCreate: (item: Form) => Promise<Form> = lastTable()[
      "onBeforeCreate"
    ] as never;

    const form: Form = new Form();
    form.targetType = FormTargetType.ScheduledMaintenance;

    const created: Form = await onBeforeCreate(form);

    expect(
      (created.fields as unknown as Array<FormField>).map(
        (field: FormField) => {
          return field.targetField || field.submitterField;
        },
      ),
    ).toEqual(["title", "description", "startsAt", "endsAt", "Name", "Email"]);
  });

  test("a new form opens on its builder", async () => {
    const navigate: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});

    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const onCreateSuccess: (item: Form) => Promise<Form> = lastTable()[
      "onCreateSuccess"
    ] as never;

    const form: Form = new Form();
    form._id = FORM_ID;

    await onCreateSuccess(form);

    expect(navigate).toHaveBeenCalledTimes(1);
    expect(String(navigate.mock.calls[0]![0])).toContain(`/forms/${FORM_ID}`);
  });

  test("lists name, what it creates and whether it is accepting submissions", async () => {
    await renderAt(<Forms {...PAGE_PROPS} />, "/dashboard/p/forms");

    const columns: Array<{ field: Record<string, boolean>; title: string }> =
      lastTable()["columns"] as never;

    expect(
      columns.map((column: { field: Record<string, boolean> }): string => {
        return Object.keys(column.field)[0]!;
      }),
    ).toEqual(["name", "targetType", "isEnabled"]);
  });
});

describe("every submission", () => {
  test("is the submissions table, for every form", async () => {
    await renderAt(<FormsSubmissions {...PAGE_PROPS} />, "/dashboard/p/forms");

    expect(recorded["submissions"]).toHaveLength(1);
    expect(recorded["submissions"]![0]!["formId"]).toBeUndefined();
  });
});

describe("a form's pages", () => {
  test("Build is the builder, for this form", async () => {
    await renderAt(<FormBuild {...PAGE_PROPS} />);

    expect(String(recorded["builder"]![0]!["formId"])).toBe(FORM_ID);
  });

  test("Submissions is the submissions table, for this form", async () => {
    await renderAt(<FormViewSubmissions {...PAGE_PROPS} />);

    expect(String(recorded["submissions"]![0]!["formId"])).toBe(FORM_ID);
  });

  test("On Submit reads the form, then shows what it creates and how", async () => {
    const fields: Array<FormField> = [
      {
        id: "title",
        source: FormFieldSource.TargetField,
        targetField: "title",
        label: "Title",
        isRequired: true,
      },
    ];

    mockStoredForm = {
      _id: FORM_ID,
      targetType: FormTargetType.ScheduledMaintenance,
      fields,
      targetSettings: { showOnStatusPages: true },
    };

    await renderAt(<FormOnSubmit {...PAGE_PROPS} />);

    expect(recorded["target"]![0]).toMatchObject({
      targetType: FormTargetType.ScheduledMaintenance,
      fields,
    });
    expect(recorded["mapping"]![0]).toMatchObject({
      targetType: FormTargetType.ScheduledMaintenance,
      fields,
      targetSettings: { showOnStatusPages: true },
    });
    expect(String(recorded["mapping"]![0]!["formId"])).toBe(FORM_ID);
  });

  test("On Submit says so when the form cannot be found", async () => {
    mockStoredForm = null;

    await renderAt(<FormOnSubmit {...PAGE_PROPS} />);

    expect(screen.getByText(FormsCopy.formNotFound)).toBeInTheDocument();
    expect(recorded["target"]).toHaveLength(0);
  });

  describe("Share", () => {
    test("has the status, the link, the thank-you message and, folded, the IP allowlist, in that order", async () => {
      await renderAt(<FormShare {...PAGE_PROPS} />);

      expect(String(recorded["status"]![0]!["formId"])).toBe(FORM_ID);
      expect(String(recorded["shareLink"]![0]!["modelId"])).toBe(FORM_ID);
      expect(
        recordedDetailCards.map((card: Record<string, unknown>) => {
          return card["name"];
        }),
      ).toEqual(["Form > After Submitting"]);
      expect(recorded["ipAllowlist"]).toHaveLength(1);
    });

    test("turning the form on or off asks the link card to read it again", async () => {
      await renderAt(<FormShare {...PAGE_PROPS} />);

      const before: unknown = lastRecorded("shareLink")["refresher"];

      await act(async () => {
        (recorded["status"]![0]!["onChange"] as () => void)();
      });

      expect(lastRecorded("shareLink")["refresher"]).toBe(!before);
    });

    test("the thank-you message is Markdown that cannot upload images", async () => {
      await renderAt(<FormShare {...PAGE_PROPS} />);

      const card: Record<string, unknown> = recordedDetailCards[0]!;
      const field: Field<Form> = (card["formFields"] as Array<Field<Form>>)[0]!;

      expect(field).toMatchObject({
        title: FormsCopy.successMessageTitle,
        fieldType: FormFieldSchemaType.Markdown,
        allowImageUpload: false,
      });
    });

    test("hands the IP allowlist shell this form, in the form's own words", async () => {
      await renderAt(<FormShare {...PAGE_PROPS} />);

      const shell: Record<string, unknown> = recorded["ipAllowlist"]![0]!;

      expect(shell["modelType"]).toBe(Form);
      expect(String(shell["modelId"])).toBe(FORM_ID);
      expect(shell).toMatchObject({
        cardName: "Form > Access",
        modelDetailId: "model-detail-form-access",
        title: FormsCopy.ipAllowlistTitle,
        description: FormsCopy.accessDescription,
        editButtonText: FormsCopy.editIpAllowlist,
        fieldDescription: FormsCopy.ipAllowlistDescription,
        emptyText: FormsCopy.ipAllowlistEmpty,
        noAddressText: FormsCopy.ipAllowlistNoAddress,
        entriesTestId: "form-ip-allowlist",
      });
      /*
       * Folded under More settings, the card is titled as its folded name,
       * IP Allowlist, as on a dashboard's Sharing and a status page's
       * Access - not "Access", which said nothing folded.
       */
      expect(shell["cardTitle"]).toBeUndefined();
      expect(typeof shell["onLoaded"]).toBe("function");
    });

    /*
     * The IP allowlist is an Enterprise feature few forms need: it waits
     * under More settings, folded, the header naming it - and, while the
     * server enforces one, how many entries it holds.
     */
    test("folds the IP allowlist under More settings, named while folded", async () => {
      await renderAt(<FormShare {...PAGE_PROPS} />);

      const more: HTMLElement = screen.getByTestId(
        FORM_SHARE_MORE_SETTINGS_TEST_ID,
      );
      const header: HTMLElement = within(more).getByRole("button", {
        name: "More settings",
      });

      expect(header).toHaveAttribute("aria-expanded", "false");
      expect(listedNames(header)).toEqual([FormsCopy.ipAllowlistTitle]);
      expect(setChips(header)).toEqual([]);
      expect(more).toContainElement(screen.getByTestId("stub-ipAllowlist"));

      // Read, and open to every network: the header says so.
      await act(async () => {
        (recorded["ipAllowlist"]![0]!["onLoaded"] as (list: string) => void)(
          "",
        );
      });

      expect(
        within(header).getByText(FormsCopy.moreSettingsSummaryOpen),
      ).toBeInTheDocument();

      // An allowlist in force: a chip with how many entries it holds.
      const drawn: Array<Record<string, unknown>> = recorded["ipAllowlist"]!;

      await act(async () => {
        (drawn[drawn.length - 1]!["onLoaded"] as (list: string) => void)(
          "203.0.113.7\n10.0.0.0/8",
        );
      });

      expect(setChips(header)).toEqual([`${FormsCopy.ipAllowlistTitle}: 2`]);
      expect(
        within(header).getByText(FormsCopy.moreSettingsSummaryConfigured),
      ).toBeInTheDocument();
      // Saying so does not open it.
      expect(header).toHaveAttribute("aria-expanded", "false");

      fireEvent.click(header);

      /*
       * Open, the header is its title alone: the IP Allowlist card right
       * under it says what it is.
       */
      expect(header).toHaveAttribute("aria-expanded", "true");
      expect(header).toHaveTextContent(/^More settings$/);
      expect(
        within(header).queryByTestId("folded-section-description"),
      ).toBeNull();
    });

    test("opened at #ip-allowlist: More settings opens there", async () => {
      window.history.replaceState(null, "", "#ip-allowlist");

      try {
        await renderAt(<FormShare {...PAGE_PROPS} />);

        expect(
          within(
            screen.getByTestId(FORM_SHARE_MORE_SETTINGS_TEST_ID),
          ).getByRole("button", { name: "More settings" }),
        ).toHaveAttribute("aria-expanded", "true");
      } finally {
        window.history.replaceState(null, "", "#");
      }
    });
  });

  test("Delete deletes this form, says what goes with it, and goes back to the list", async () => {
    const navigate: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});

    await renderAt(<FormDelete {...PAGE_PROPS} />);

    const deletion: Record<string, unknown> = recordedDeletes[0]!;

    expect(deletion["modelType"]).toBe(Form);
    expect(String(deletion["modelId"])).toBe(FORM_ID);

    /*
     * What goes with a form is said by ModelDelete itself, from
     * DeleteConsequences - the words the Forms list's Delete says too - not
     * by a note of this page's own.
     */
    expect(deletion["confirmationContent"]).toBeUndefined();
    expect(getDeleteConsequence("Form")).toBe(
      "Deleting a form also deletes its submissions and custom domains. The incidents and events it created stay.",
    );

    (deletion["onDeleteSuccess"] as () => void)();

    expect(String(navigate.mock.calls[0]![0])).toMatch(/\/forms$/);
  });
});

describe("Templates and Duplicate Form", () => {
  test("Templates is the template list, for this form", async () => {
    await renderAt(<FormTemplatesPage {...PAGE_PROPS} />);

    expect(String(lastRecorded("templates")["formId"])).toBe(FORM_ID);
  });

  test("Duplicate Form duplicates this form, says what the copy has, and opens the copy", async () => {
    jest
      .spyOn(Navigation, "getLastParamAsObjectID")
      .mockReturnValue(new ObjectID(FORM_ID));

    await renderAt(<FormDuplicate {...PAGE_PROPS} />);

    const duplicate: Record<string, unknown> = lastRecorded("duplicate");

    expect(duplicate["plan"]).toBe(FormDuplicatePlan);
    expect(FormDuplicatePlan.modelType).toBe(Form);
    expect(FormDuplicatePlan.description).toBe(FormsCopy.duplicateFormNote);
    expect(String(duplicate["modelId"])).toBe(FORM_ID);
    expect(String(duplicate["navigateToOnSuccess"])).toMatch(/\/forms$/);
  });

  test("each has a route under the form", () => {
    expect(FormsRoutePath[PageMap.FORM_VIEW_TEMPLATES]).toBe(":id/templates");
    expect(FormsRoutePath[PageMap.FORM_VIEW_DUPLICATE]).toBe(":id/duplicate");

    const modelId: ObjectID = new ObjectID(FORM_ID);

    expect(
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.FORM_VIEW_TEMPLATES] as Route_,
        { modelId },
      ).toString(),
    ).toMatch(new RegExp(`/forms/${FORM_ID}/templates$`));
    expect(
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.FORM_VIEW_DUPLICATE] as Route_,
        { modelId },
      ).toString(),
    ).toMatch(new RegExp(`/forms/${FORM_ID}/duplicate$`));
  });

  test("each has its breadcrumbs", () => {
    // The trail's links are built from where the page is.
    Navigation.setLocation({
      pathname: `/dashboard/p/forms/${FORM_ID}/templates`,
    } as never);

    const titles: (page: PageMap) => Array<string> = (
      page: PageMap,
    ): Array<string> => {
      // The trails are keyed by the page's route.
      return (getFormsBreadcrumbs(RouteUtil.getRouteString(page)) || []).map(
        (link: Link): string => {
          return link.title;
        },
      );
    };

    expect(titles(PageMap.FORM_VIEW_TEMPLATES)).toEqual([
      "Project",
      "Forms",
      "View Form",
      "Templates",
    ]);
    expect(titles(PageMap.FORM_VIEW_DUPLICATE)).toEqual([
      "Project",
      "Forms",
      "View Form",
      "Duplicate Form",
    ]);
  });
});
