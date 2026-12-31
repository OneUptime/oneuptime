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
 * A SAVED CREDENTIAL IS SENT ONLY TO THE ADDRESS IT WAS ENTERED FOR (#18850).
 *
 * An edit form asks for a stored credential again as soon as the address is
 * another one, before Save is pressed, and keeps it while the address is as it
 * was saved, however it is spelled. The server holds every update to the same
 * rule (rust/crates/ou-model-hooks/src/saved_credentials.rs).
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
import {
  askAgainAtAnotherAddress,
  credentialAtAnotherAddress,
  ENTER_CREDENTIAL_AGAIN,
  ENTER_CREDENTIAL_AGAIN_IF_SAVED,
  SAVED_CREDENTIAL_NOTICE_TEST_ID,
} from "../../../../UI/Components/Forms/Utils/SavedCredentialField";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../../UI/Utils/PermissionGate";
import { getProjectSmtpConfigFormFields } from "../../../../UI/Components/SmtpConfig/SmtpConfigFormFields";
import { getExternalMcpServerFormFields } from "../../../../../App/FeatureSet/Dashboard/src/Components/ExternalMcpServer/ExternalMcpServerFormFields";
import { getNetworkDeviceSnmpFormFields } from "../../../../../App/FeatureSet/Dashboard/src/Pages/NetworkDevice/SnmpConfigFormFields";
import { getProjectLlmProviderFormFields } from "../../../../UI/Components/AI/LlmProviderFormFields";
import { getOidcProviderFormFields } from "../../../../UI/Components/Sso/OidcProviderFormFields";
import ProjectOIDC from "../../../../Models/DatabaseModels/ProjectOidc";
import ThreatIntelFeed from "../../../../Models/DatabaseModels/ThreatIntelFeed";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import SavedCredentials from "../../../../Utils/SavedCredentials";

const FEED_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");

const SAVED_URL: string = "https://lists.example.com/blocked.txt";
const ANOTHER_URL: string = "https://lists-2.example.com/blocked.txt";

const TOKEN_HELP: string = "The token the list is read with.";
const KEEP_HINT: string = `${TOKEN_HELP} Leave blank to keep the stored value.`;
const REMOVE_SWITCH: string = "Remove the stored API Token";

let savedModels: Array<JSONObject> = [];

function makeModelAPI(): typeof ModelAPI {
  return {
    getItem: async (): Promise<ThreatIntelFeed | null> => {
      const feed: ThreatIntelFeed = new ThreatIntelFeed();
      feed._id = FEED_ID.toString();
      feed.name = "Blocked addresses";
      feed.listUrl = SAVED_URL;

      return feed;
    },
    getList: async (): Promise<JSONObject> => {
      return { data: [], count: 0, skip: 0, limit: 10 };
    },
    getCommonHeaders: (): JSONObject => {
      return {};
    },
    createOrUpdate: async (data: {
      model: ThreatIntelFeed;
      miscDataProps?: JSONObject;
    }): Promise<{ data: JSONObject }> => {
      savedModels.push(ThreatIntelFeed.toJSON(data.model, ThreatIntelFeed));
      return { data: {} };
    },
  } as unknown as typeof ModelAPI;
}

function urlField(): ModelField<ThreatIntelFeed> {
  return {
    field: { listUrl: true },
    title: "List URL",
    fieldType: FormFieldSchemaType.Text,
    required: true,
    placeholder: "https://",
  };
}

function tokenField(
  more: Partial<ModelField<ThreatIntelFeed>> = {},
): ModelField<ThreatIntelFeed> {
  return {
    field: { apiToken: true },
    title: "API Token",
    description: TOKEN_HELP,
    fieldType: FormFieldSchemaType.Text,
    required: true,
    placeholder: "token",
    ...more,
  };
}

async function renderForm(
  fields: Array<ModelField<ThreatIntelFeed>>,
  formType: FormType = FormType.Update,
): Promise<void> {
  await act(async (): Promise<void> => {
    render(
      <ModelForm<ThreatIntelFeed>
        modelType={ThreatIntelFeed}
        modelAPI={makeModelAPI()}
        id="feed-form"
        name="Threat Intelligence Feed"
        fields={fields}
        formType={formType}
        {...(formType === FormType.Update ? { modelIdToEdit: FEED_ID } : {})}
        submitButtonText="Save"
        onSuccess={() => {
          // not exercised
        }}
      />,
    );
  });

  await screen.findByPlaceholderText("https://");
}

function renderEdit(
  more: Partial<ModelField<ThreatIntelFeed>> = {},
): Promise<void> {
  return renderForm([
    urlField(),
    tokenField({
      drawWriteOnlyOnEdit:
        askAgainAtAnotherAddress<ThreatIntelFeed>("ThreatIntelFeed"),
      ...more,
    }),
  ]);
}

async function change(placeholder: string, value: string): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.change(screen.getByPlaceholderText(placeholder), {
      target: { value },
    });
  });
}

async function pressSave(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
  });
}

async function save(): Promise<JSONObject> {
  await pressSave();
  await waitFor(() => {
    expect(savedModels.length).toBe(1);
  });

  return savedModels[0]!;
}

function notice(): string | null {
  return (
    screen.queryByTestId(SAVED_CREDENTIAL_NOTICE_TEST_ID)?.textContent || null
  );
}

beforeEach(() => {
  savedModels = [];
  permissionsForTest = [Permission.ProjectOwner];
  PermissionGate.clearPermissionPropsCache();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a stored credential of an edit form", () => {
  test("is kept while the address is as it was saved", async () => {
    await renderEdit();

    expect(screen.getByText(KEEP_HINT)).toBeInTheDocument();
    expect(screen.getByPlaceholderText("Unchanged")).toBeInTheDocument();
    expect(notice()).toBeNull();

    expect("apiToken" in (await save())).toBe(false);
  });

  test("is kept by another spelling of the same address", async () => {
    await renderEdit();
    await change("https://", " HTTPS://Lists.Example.com:443/blocked.txt/ ");

    expect(screen.getByText(KEEP_HINT)).toBeInTheDocument();
    expect(notice()).toBeNull();

    expect("apiToken" in (await save())).toBe(false);
  });

  test("is asked for at another address, before Save is pressed", async () => {
    await renderEdit();
    await change("https://", ANOTHER_URL);

    expect(notice()).toBe(ENTER_CREDENTIAL_AGAIN);
    expect(screen.queryByText(KEEP_HINT)).toBeNull();
    expect(screen.queryByPlaceholderText("Unchanged")).toBeNull();
    expect(screen.getByText(TOKEN_HELP)).toBeInTheDocument();
    expect(screen.getByPlaceholderText("token")).toBeInTheDocument();
    // The feed cannot do without it, so there is nothing to remove.
    expect(screen.queryByText(REMOVE_SWITCH)).toBeNull();
  });

  test("holds a save back until it is entered, and is sent with the address then", async () => {
    await renderEdit();
    await change("https://", ANOTHER_URL);
    await pressSave();

    expect(await screen.findByText(ENTER_CREDENTIAL_AGAIN)).toBeInTheDocument();
    expect(savedModels).toEqual([]);

    await change("token", "a made-up token");

    expect(screen.queryByText(ENTER_CREDENTIAL_AGAIN)).toBeNull();

    const sent: JSONObject = await save();

    expect(sent["listUrl"]).toBe(ANOTHER_URL);
    expect(sent["apiToken"]).toBe("a made-up token");
  });

  test("is kept again once the address is the saved one again", async () => {
    await renderEdit();
    await change("https://", ANOTHER_URL);
    await change("https://", SAVED_URL);

    expect(notice()).toBeNull();
    expect(screen.getByText(KEEP_HINT)).toBeInTheDocument();
    expect("apiToken" in (await save())).toBe(false);
  });
});

describe("an optional credential at another address", () => {
  const isOptional: Partial<ModelField<ThreatIntelFeed>> = { required: false };

  test("says to enter it again if one is saved, and a save sends none", async () => {
    await renderEdit(isOptional);
    await change("https://", ANOTHER_URL);

    expect(notice()).toBe(ENTER_CREDENTIAL_AGAIN_IF_SAVED);
    // Left out, not taken away: the server says whether one is stored.
    expect("apiToken" in (await save())).toBe(false);
  });

  test("is removed by the switch beside it", async () => {
    await renderEdit(isOptional);

    expect(screen.queryByText(REMOVE_SWITCH)).toBeNull();

    await change("https://", ANOTHER_URL);
    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("switch", { name: REMOVE_SWITCH }));
    });

    expect(notice()).toBeNull();
    expect((await save())["apiToken"]).toBeNull();
  });

  test("is not removed once the address is the saved one again", async () => {
    await renderEdit(isOptional);
    await change("https://", ANOTHER_URL);
    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("switch", { name: REMOVE_SWITCH }));
    });
    await change("https://", SAVED_URL);

    expect(screen.queryByText(REMOVE_SWITCH)).toBeNull();
    expect("apiToken" in (await save())).toBe(false);
  });

  test("is removed where the form does not ask for it there", async () => {
    await renderEdit({
      showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
        return !String(values.listUrl).includes("lists-2");
      },
    });
    await change("https://", ANOTHER_URL);

    expect(screen.queryByText("API Token")).toBeNull();
    expect((await save())["apiToken"]).toBeNull();
  });
});

describe("a credential that a dialog of its own replaces", () => {
  function fields(): Array<ModelField<ThreatIntelFeed>> {
    return [
      urlField(),
      credentialAtAnotherAddress<ThreatIntelFeed, ModelField<ThreatIntelFeed>>(
        "ThreatIntelFeed",
        tokenField(),
      ),
    ];
  }

  test("is no field of the edit while the address is as it was saved", async () => {
    await renderForm(fields());

    expect(screen.queryByText("API Token")).toBeNull();
    expect("apiToken" in (await save())).toBe(false);
  });

  test("is asked for at another address", async () => {
    await renderForm(fields());
    await change("https://", ANOTHER_URL);

    expect(screen.getByText("API Token")).toBeInTheDocument();
    expect(notice()).toBe(ENTER_CREDENTIAL_AGAIN);

    await change("token", "a made-up token");

    expect((await save())["apiToken"]).toBe("a made-up token");
  });
});

describe("a form that lists its fields for the pages that use it", () => {
  test.each([
    { table: "ProjectSMTPConfig", fields: getProjectSmtpConfigFormFields() },
    { table: "ExternalMcpServer", fields: getExternalMcpServerFormFields() },
    { table: "LlmProvider", fields: getProjectLlmProviderFormFields() },
    { table: "NetworkDevice", fields: getNetworkDeviceSnmpFormFields() },
    ...["ProjectOIDC", "DashboardOIDC", "FormOIDC", "StatusPageOIDC"].map(
      (table: string) => {
        return { table, fields: getOidcProviderFormFields<ProjectOIDC>() };
      },
    ),
  ])(
    "asks again for each credential of $table that is sent to its address, and for no other field",
    ({
      table,
      fields,
    }: {
      table: string;
      fields: Array<{
        field?: Record<string, unknown> | undefined;
        drawWriteOnlyOnEdit?: unknown;
      }>;
    }) => {
      const asksAgain: Array<string> = [];
      const credentials: Array<string> = [];

      for (const field of fields) {
        const column: string = Object.keys(field.field || {})[0] || "";

        if (field.drawWriteOnlyOnEdit) {
          asksAgain.push(column);
        }

        if (SavedCredentials.isCredential(table, column)) {
          credentials.push(column);
        }
      }

      expect(credentials.length).toBeGreaterThan(0);
      expect(asksAgain).toEqual(credentials);
    },
  );

  test("asks every kind of OIDC provider by one rule", () => {
    for (const table of ["DashboardOIDC", "FormOIDC", "StatusPageOIDC"]) {
      expect(SavedCredentials.getSetting(table)).toEqual(
        SavedCredentials.getSetting("ProjectOIDC"),
      );
    }
  });
});
