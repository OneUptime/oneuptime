import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * AN EDIT FORM LOADS WHAT THE USER MAY READ, AND KEEPS WHAT THEY MAY ONLY
 * WRITE.
 *
 * An LLM provider's API key and Additional Parameters are read by the
 * project's owners and admins alone, but everyone who may change the
 * provider may replace them. The GET that prefills an edit form is refused
 * outright for one column the caller may not read (SelectPermission), so the
 * form used to open on an error for those members. Now:
 *
 *   - the form loads only the fields the user may read;
 *   - a field they may write but not read starts empty, says that leaving it
 *     blank keeps what is stored, and is never required;
 *   - left blank, it is not sent, so the stored value stays; filled in, it
 *     is sent like any other field.
 *
 * Those who may read it see what is stored in its box, and take it away by
 * emptying that (Types/Database/BlankColumnValue).
 */

let permissionsForTest: Array<unknown> = [];

jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return permissionsForTest;
      },
      getProjectPermissions: (): { permissions: Array<unknown> } => {
        return {
          permissions: permissionsForTest.map((permission: unknown) => {
            return {
              _type: "UserPermission",
              permission,
              labelIds: [],
              isBlockPermission: false,
            };
          }),
        };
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

import ModelForm, {
  FormType,
  ModelField,
} from "../../../../UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "../../../../UI/Components/Forms/Types/FormValues";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../../UI/Utils/PermissionGate";
import LlmProvider from "../../../../Models/DatabaseModels/LlmProvider";
import Project from "../../../../Models/DatabaseModels/Project";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";

const PROVIDER_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

const KEY_HELP: string = "The key the provider issued you.";
const KEEP_HINT: string = "Leave blank to keep the stored value.";

let capturedSelect: Record<string, unknown> | null = null;
let savedModels: Array<JSONObject> = [];

function makeModelAPI(): typeof ModelAPI {
  return {
    getItem: async (data: {
      select: Record<string, unknown>;
    }): Promise<LlmProvider | null> => {
      capturedSelect = data.select;

      const provider: LlmProvider = new LlmProvider();
      provider._id = PROVIDER_ID.toString();
      provider.name = "Project provider";

      // The API answers what was asked for, and nothing else.
      if (data.select["apiKey"]) {
        provider.apiKey = "sk-stored";
      }

      return provider;
    },
    getList: async (): Promise<JSONObject> => {
      return { data: [], count: 0, skip: 0, limit: 10 };
    },
    getCommonHeaders: (): JSONObject => {
      return {};
    },
    createOrUpdate: async (data: {
      model: LlmProvider;
    }): Promise<{ data: JSONObject }> => {
      savedModels.push(LlmProvider.toJSON(data.model, LlmProvider));
      return { data: {} };
    },
  } as unknown as typeof ModelAPI;
}

const FIELDS: Array<ModelField<LlmProvider>> = [
  {
    field: { name: true },
    title: "Name",
    fieldType: FormFieldSchemaType.Text,
    required: true,
    placeholder: "My provider",
  },
  {
    field: { apiKey: true },
    title: "API Key",
    fieldType: FormFieldSchemaType.Text,
    required: true,
    placeholder: "sk-...",
    description: KEY_HELP,
  },
];

async function renderEditForm(
  fields: Array<ModelField<LlmProvider>> = FIELDS,
): Promise<void> {
  await act(async (): Promise<void> => {
    render(
      <ModelForm<LlmProvider>
        modelType={LlmProvider}
        modelAPI={makeModelAPI()}
        id="llm-provider-edit-form"
        name="LLM Provider"
        fields={fields}
        formType={FormType.Update}
        modelIdToEdit={PROVIDER_ID}
        submitButtonText="Save"
        onSuccess={() => {
          // not exercised
        }}
      />,
    );
  });

  await waitFor(() => {
    expect(capturedSelect).not.toBeNull();
  });

  await screen.findByPlaceholderText("My provider");
}

async function save(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
  });

  await waitFor(() => {
    expect(savedModels.length).toBe(1);
  });
}

describe("an edit form for a member who may change the provider but not read its key", () => {
  beforeEach(() => {
    capturedSelect = null;
    savedModels = [];
    permissionsForTest = [Permission.SettingsMember];
    PermissionGate.clearPermissionPropsCache();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("loads only what the member may read", async () => {
    await renderEditForm();

    expect(capturedSelect?.["name"]).toBe(true);
    expect(capturedSelect?.["apiKey"]).toBeUndefined();
  });

  test("offers the key empty, says blank keeps the stored one, and does not require it", async () => {
    await renderEditForm();

    const keyInput: HTMLInputElement = screen.getByPlaceholderText(
      "Unchanged",
    ) as HTMLInputElement;

    expect(keyInput.value).toBe("");
    expect(screen.getByText(`${KEY_HELP} ${KEEP_HINT}`)).toBeInTheDocument();
    expect(keyInput).not.toBeRequired();
  });

  test("saving without touching the key leaves it out, so the stored one stays", async () => {
    await renderEditForm();

    fireEvent.change(screen.getByPlaceholderText("My provider"), {
      target: { value: "Renamed provider" },
    });

    await save();

    expect(savedModels[0]?.["name"]).toBe("Renamed provider");
    expect("apiKey" in (savedModels[0] || {})).toBe(false);
  });

  test("a key typed in is sent", async () => {
    await renderEditForm();

    fireEvent.change(screen.getByPlaceholderText("Unchanged"), {
      target: { value: "sk-new" },
    });

    await save();

    expect(savedModels[0]?.["apiKey"]).toBe("sk-new");
  });

  test("spaces alone are blank: the stored key stays", async () => {
    await renderEditForm();

    fireEvent.change(screen.getByPlaceholderText("Unchanged"), {
      target: { value: "   " },
    });

    await save();

    expect("apiKey" in (savedModels[0] || {})).toBe(false);
  });
});

describe("a write-only field with nothing stored to keep", () => {
  /*
   * An OpenStack cloud moving from its agent to a probe has no credential saved, so a blank
   * box would keep nothing: the form asks for it, as on a new record.
   */
  const NOTHING_STORED: Array<ModelField<LlmProvider>> = FIELDS.map(
    (field: ModelField<LlmProvider>): ModelField<LlmProvider> => {
      return { ...field, hasNothingStoredWhenEditing: true };
    },
  );

  beforeEach(() => {
    capturedSelect = null;
    savedModels = [];
    permissionsForTest = [Permission.SettingsMember];
    PermissionGate.clearPermissionPropsCache();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("still never reads it back", async () => {
    await renderEditForm(NOTHING_STORED);

    expect(capturedSelect?.["apiKey"]).toBeUndefined();
  });

  test("says nothing about keeping it, and offers no Unchanged", async () => {
    await renderEditForm(NOTHING_STORED);

    expect(screen.getByText(KEY_HELP)).toBeInTheDocument();
    expect(screen.queryByText(`${KEY_HELP} ${KEEP_HINT}`)).toBeNull();
    expect(screen.queryByPlaceholderText("Unchanged")).toBeNull();
    expect(screen.getByPlaceholderText("sk-...")).toBeInTheDocument();
  });

  test("is required: saving without it says so, and sends nothing", async () => {
    await renderEditForm(NOTHING_STORED);

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
    });

    expect(await screen.findByText("API Key is required.")).toBeInTheDocument();
    expect(savedModels).toEqual([]);
  });

  test("once typed, it is sent", async () => {
    await renderEditForm(NOTHING_STORED);

    fireEvent.change(screen.getByPlaceholderText("sk-..."), {
      target: { value: "sk-new" },
    });

    await save();

    expect(savedModels[0]?.["apiKey"]).toBe("sk-new");
  });
});

/*
 * A column only some records keep a value in - a custom domain's private key
 * is stored only once the domain serves its own certificate - says so with a
 * function of what the record holds (Field.hasNothingStoredWhenEditing). The
 * form hands it the record as the edit read it, and draws the field the way
 * it answers before the form is shown, never first the other way.
 */
describe("a write-only field whose nothing-stored follows what the record holds", () => {
  type Rule = (storedValues: FormValues<LlmProvider>) => boolean;

  function withRule(rule: Rule): Array<ModelField<LlmProvider>> {
    return [FIELDS[0]!, { ...FIELDS[1]!, hasNothingStoredWhenEditing: rule }];
  }

  // Every placeholder a box was drawn with, from the first draw to the last.
  function watchPlaceholders(): {
    seen: Set<string>;
    stop: () => void;
  } {
    const seen: Set<string> = new Set<string>();

    const read: (node: Node) => void = (node: Node): void => {
      if (!(node instanceof Element)) {
        return;
      }

      for (const element of [
        node,
        ...Array.from(node.querySelectorAll("[placeholder]")),
      ]) {
        const placeholder: string | null = element.getAttribute("placeholder");

        if (placeholder !== null) {
          seen.add(placeholder);
        }
      }
    };

    const observer: MutationObserver = new MutationObserver(
      (records: Array<MutationRecord>): void => {
        for (const record of records) {
          if (record.type === "attributes" && record.oldValue !== null) {
            seen.add(record.oldValue);
          }

          read(record.target);
          record.addedNodes.forEach(read);
          record.removedNodes.forEach(read);
        }
      },
    );

    observer.observe(document.body, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["placeholder"],
      attributeOldValue: true,
    });

    return {
      seen: seen,
      stop: (): void => {
        observer.disconnect();
      },
    };
  }

  beforeEach(() => {
    capturedSelect = null;
    savedModels = [];
    permissionsForTest = [Permission.SettingsMember];
    PermissionGate.clearPermissionPropsCache();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("is handed the record as the edit read it, and the key is still never read back", async () => {
    const handed: Array<FormValues<LlmProvider>> = [];

    await renderEditForm(
      withRule((storedValues: FormValues<LlmProvider>): boolean => {
        handed.push(storedValues);
        return false;
      }),
    );

    expect(capturedSelect?.["apiKey"]).toBeUndefined();
    expect(
      handed.some((storedValues: FormValues<LlmProvider>): boolean => {
        return storedValues.name === "Project provider";
      }),
    ).toBe(true);
  });

  test("a record that keeps a value: blank keeps it, as for any write-only field", async () => {
    await renderEditForm(
      withRule((): boolean => {
        return false;
      }),
    );

    expect(screen.getByPlaceholderText("Unchanged")).not.toBeRequired();
    expect(screen.getByText(`${KEY_HELP} ${KEEP_HINT}`)).toBeInTheDocument();
  });

  test("a record that keeps none: asked for as on a new record, and required", async () => {
    await renderEditForm(
      withRule((): boolean => {
        return true;
      }),
    );

    expect(screen.queryByPlaceholderText("Unchanged")).toBeNull();
    expect(screen.queryByText(`${KEY_HELP} ${KEEP_HINT}`)).toBeNull();
    expect(screen.getByText(KEY_HELP)).toBeInTheDocument();

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
    });

    expect(await screen.findByText("API Key is required.")).toBeInTheDocument();
    expect(savedModels).toEqual([]);

    fireEvent.change(screen.getByPlaceholderText("sk-..."), {
      target: { value: "sk-new" },
    });

    await save();

    expect(savedModels[0]?.["apiKey"]).toBe("sk-new");
  });

  test("the form is never drawn for a record it is not, even for a moment", async () => {
    const watch: { seen: Set<string>; stop: () => void } = watchPlaceholders();

    // Nothing stored for this record - and something stored for any other.
    await renderEditForm(
      withRule((storedValues: FormValues<LlmProvider>): boolean => {
        return storedValues.name === "Project provider";
      }),
    );

    await screen.findByPlaceholderText("sk-...");
    watch.stop();

    expect(watch.seen.has("sk-...")).toBe(true);
    expect(watch.seen.has("Unchanged")).toBe(false);
  });

  test("a form that reads no record decides from the values it was handed", async () => {
    await act(async (): Promise<void> => {
      render(
        <ModelForm<LlmProvider>
          modelType={LlmProvider}
          modelAPI={makeModelAPI()}
          id="llm-provider-edit-form"
          name="LLM Provider"
          fields={withRule((storedValues: FormValues<LlmProvider>) => {
            return storedValues.name === "Handed provider";
          })}
          formType={FormType.Update}
          modelIdToEdit={PROVIDER_ID}
          doNotFetchExistingModel={true}
          initialValues={{ name: "Handed provider" }}
          submitButtonText="Save"
          onSuccess={() => {
            // not exercised
          }}
        />,
      );
    });

    await screen.findByPlaceholderText("My provider");

    expect(capturedSelect).toBeNull();
    expect(screen.getByPlaceholderText("sk-...")).toBeInTheDocument();
    expect(screen.queryByPlaceholderText("Unchanged")).toBeNull();
  });
});

describe("a write-only field whose help the page draws itself", () => {
  beforeEach(() => {
    capturedSelect = null;
    savedModels = [];
    permissionsForTest = [Permission.SettingsMember];
    PermissionGate.clearPermissionPropsCache();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("keeps that help, and says blank keeps the stored value after it", async () => {
    await renderEditForm([
      FIELDS[0]!,
      {
        ...FIELDS[1]!,
        description: <span>Issued on the settings page of the provider.</span>,
      },
    ]);

    expect(
      screen.getByText("Issued on the settings page of the provider."),
    ).toBeInTheDocument();
    expect(screen.getByText(KEEP_HINT)).toBeInTheDocument();
  });
});

/*
 * A switch has no blank: drawn off, it would save off over a stored on. One
 * a member may set but not read - a project's auto recharge, for a member
 * holding Manage Project Billing alone, which updates it but does not read
 * it - is left off the edit and never sent, while the form's other fields
 * still load and save.
 */
describe("a switch a member may set but not read", () => {
  let projectSelect: Record<string, unknown> | null = null;
  let savedProjects: Array<JSONObject> = [];

  const PROJECT_ID: ObjectID = new ObjectID(
    "55555555-5555-4555-8555-555555555555",
  );

  function makeProjectAPI(): typeof ModelAPI {
    return {
      getItem: async (data: {
        select: Record<string, unknown>;
      }): Promise<Project | null> => {
        projectSelect = data.select;

        const project: Project = new Project();
        project._id = PROJECT_ID.toString();

        return project;
      },
      getList: async (): Promise<JSONObject> => {
        return { data: [], count: 0, skip: 0, limit: 10 };
      },
      getCommonHeaders: (): JSONObject => {
        return {};
      },
      createOrUpdate: async (data: {
        model: Project;
      }): Promise<{ data: JSONObject }> => {
        savedProjects.push(Project.toJSON(data.model, Project));
        return { data: {} };
      },
    } as unknown as typeof ModelAPI;
  }

  beforeEach(() => {
    projectSelect = null;
    savedProjects = [];
    permissionsForTest = [Permission.ManageProjectBilling];
    PermissionGate.clearPermissionPropsCache();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("is left off the edit and never sent; the amount beside it is saved", async () => {
    await act(async (): Promise<void> => {
      render(
        <ModelForm<Project>
          modelType={Project}
          modelAPI={makeProjectAPI()}
          id="project-billing-edit-form"
          name="Project"
          fields={[
            {
              field: { enableAutoRechargeSmsOrCallBalance: true },
              title: "Recharge automatically",
              fieldType: FormFieldSchemaType.Toggle,
              required: false,
            },
            {
              field: { autoRechargeSmsOrCallByBalanceInUSD: true },
              title: "Recharge by",
              fieldType: FormFieldSchemaType.Number,
              required: true,
              placeholder: "20",
            },
          ]}
          formType={FormType.Update}
          modelIdToEdit={PROJECT_ID}
          submitButtonText="Save"
          onSuccess={() => {
            // not exercised
          }}
        />,
      );
    });

    await waitFor(() => {
      expect(projectSelect).not.toBeNull();
    });

    const amount: HTMLInputElement = (await screen.findByPlaceholderText(
      "Unchanged",
    )) as HTMLInputElement;

    expect(screen.queryByText("Recharge automatically")).toBeNull();
    expect(
      projectSelect?.["enableAutoRechargeSmsOrCallBalance"],
    ).toBeUndefined();
    expect(
      projectSelect?.["autoRechargeSmsOrCallByBalanceInUSD"],
    ).toBeUndefined();

    fireEvent.change(amount, { target: { value: "50" } });

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
    });

    await waitFor(() => {
      expect(savedProjects.length).toBe(1);
    });

    expect(
      Number(savedProjects[0]?.["autoRechargeSmsOrCallByBalanceInUSD"]),
    ).toBe(50);
    expect(
      "enableAutoRechargeSmsOrCallBalance" in (savedProjects[0] || {}),
    ).toBe(false);
  });
});

/*
 * Until the permission snapshot has landed - the first paint after a login or
 * a project switch - nothing tells a field the user may not read from one
 * they may. An edit then loads every field it shows, as it always did, and
 * the server decides; no field is drawn empty as write-only on a guess.
 */
describe("an edit form before the permission snapshot has landed", () => {
  beforeEach(() => {
    capturedSelect = null;
    savedModels = [];
    permissionsForTest = [];
    PermissionGate.clearPermissionPropsCache();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("loads every field it shows, and draws none as write-only", async () => {
    await renderEditForm(
      FIELDS.map((field: ModelField<LlmProvider>): ModelField<LlmProvider> => {
        return { ...field, showEvenIfPermissionDoesNotExist: true };
      }),
    );

    expect(capturedSelect?.["name"]).toBe(true);
    expect(capturedSelect?.["apiKey"]).toBe(true);
    expect(
      screen.queryByText(KEEP_HINT, { exact: false }),
    ).not.toBeInTheDocument();
  });
});

describe("an edit form for a Project Owner, who may read the key", () => {
  beforeEach(() => {
    capturedSelect = null;
    savedModels = [];
    permissionsForTest = [Permission.ProjectOwner];
    PermissionGate.clearPermissionPropsCache();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("loads the key, shows it, and says nothing about keeping it", async () => {
    await renderEditForm();

    expect(capturedSelect?.["apiKey"]).toBe(true);
    expect(
      (screen.getByPlaceholderText("sk-...") as HTMLInputElement).value,
    ).toBe("sk-stored");
    expect(screen.queryByText(new RegExp(KEEP_HINT))).toBeNull();
  });

  test.each([
    ["emptied: the stored key is taken away", "", null],
    ["with spaces alone: the same", "   ", null],
    ["typed anew: the new key", "sk-new", "sk-new"],
  ])(
    "the key's box %s",
    async (_case: string, typed: string, sent: string | null) => {
      await renderEditForm([FIELDS[0]!, { ...FIELDS[1]!, required: false }]);

      fireEvent.change(screen.getByPlaceholderText("sk-..."), {
        target: { value: typed },
      });

      await save();

      expect(savedModels[0]).toHaveProperty("apiKey", sent);
    },
  );
});
