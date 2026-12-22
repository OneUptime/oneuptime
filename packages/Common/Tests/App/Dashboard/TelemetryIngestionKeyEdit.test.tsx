import "@testing-library/jest-dom";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { UserEvent } from "@testing-library/user-event/dist/types/setup/setup";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import TelemetryIngestionKeyView from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/TelemetryIngestionKeyView";
import TelemetryIngestionKey from "../../../Models/DatabaseModels/TelemetryIngestionKey";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import TelemetryIngestionKeyType from "../../../Types/Telemetry/TelemetryIngestionKeyType";
import { ComponentProps as CodeEditorProps } from "../../../UI/Components/CodeEditor/CodeEditor";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * Reads the page makes that these tests leave unanswered: refused at
 * once, as the network refused them, and taken as reads it could not
 * make (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo(["/telemetry-ingestion-budget/project"]);

/*
 * The ingestion key DETAIL page, through the real CardModelDetail, ModelForm
 * and validation - only transport, permissions and Monaco are stubbed.
 *
 * The creation wizard has its own suite; nothing covered the edit form, and
 * the two do not share their handling of Allowed Origins. The wizard converts
 * the JSON editor's text into an array in onBeforeCreate, a hook ModelForm
 * only runs on Create. So what the edit form sends for the same field, and
 * whether the server would accept it, is exactly the gap these tests fill:
 * TelemetryIngestionKeyService.validateAllowedOrigins throws
 * "Allowed origins must be a list of origins" on anything that is not an
 * array, and a browser key whose origins cannot be edited is a browser key
 * whose allowlist cannot be corrected after a domain changes.
 */

const KEY_ID: ObjectID = new ObjectID("2f2ad8a8-2d9e-4a3f-b6f3-1f9e2b3c4d5e");

let storedKey: TelemetryIngestionKey;
const createOrUpdateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (): Promise<TelemetryIngestionKey> => {
        return storedKey;
      },
      getList: async (): Promise<{
        data: Array<unknown>;
        count: number;
        skip: number;
        limit: number;
      }> => {
        return { data: [], count: 0, skip: 0, limit: 0 };
      },
      getCommonHeaders: (): JSONObject => {
        return {};
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner, Permission.User, Permission.Public];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return {
          globalPermissions: [
            Permission.ProjectOwner,
            Permission.User,
            Permission.Public,
          ],
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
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

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

/*
 * Monaco does not run under jsdom. The stub mirrors the one piece of the
 * real editor that matters to these tests: CodeEditor.toEditorText, which
 * pretty-prints anything it is handed that is not already a string - which
 * is exactly how a stored array of origins reaches the editor - and the
 * field error the real component renders beneath it.
 */
jest.mock("../../../UI/Components/CodeEditor/CodeEditor", () => {
  return {
    __esModule: true,
    default: (props: CodeEditorProps): ReactElement => {
      const raw: unknown = props.value ?? props.initialValue ?? "";
      const text: string =
        typeof raw === "string" ? raw : JSON.stringify(raw, null, 4);

      return (
        <>
          <textarea
            aria-labelledby={props.ariaLabelledby}
            value={text}
            onChange={(event: React.ChangeEvent<HTMLTextAreaElement>): void => {
              props.onChange?.(event.target.value);
            }}
            onBlur={props.onBlur}
          />
          {props.error && <span role="alert">{props.error}</span>}
        </>
      );
    },
  };
});

function makeKey(data: {
  keyType: TelemetryIngestionKeyType;
  allowedOrigins: Array<string>;
  pinnedServiceName?: string | undefined;
}): TelemetryIngestionKey {
  const key: TelemetryIngestionKey = BaseModel.fromJSON(
    {
      _id: KEY_ID.toString(),
      name: "Storefront key",
      description: "Public telemetry for the storefront.",
      keyType: data.keyType,
      isEnabled: true,
      allowedOrigins: data.allowedOrigins,
      pinnedServiceName: data.pinnedServiceName,
    } as JSONObject,
    TelemetryIngestionKey,
  ) as TelemetryIngestionKey;

  return key;
}

async function renderDetail(): Promise<UserEvent> {
  await act(async (): Promise<void> => {
    render(
      <MemoryRouter
        initialEntries={[
          `/settings/telemetry-ingestion-keys/${KEY_ID.toString()}`,
        ]}
      >
        <TelemetryIngestionKeyView
          pageRoute={new Route("/settings/telemetry-ingestion-keys")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  });

  return userEvent.setup({ delay: null });
}

function editDialog(): HTMLElement {
  return screen.getByRole("dialog", { name: "Edit Ingestion Key" });
}

function activeStep(): string {
  return (
    within(editDialog())
      .getByRole("navigation", { name: "Progress" })
      .querySelector('[aria-current="step"]')?.textContent || ""
  );
}

async function next(user: UserEvent): Promise<void> {
  await user.click(
    await within(editDialog()).findByRole("button", { name: "Next" }),
  );
}

/*
 * The edit form walks three steps - Details, Access & Limits, Browser
 * Settings - so opening it lands on the first, and the origins are two
 * Next clicks away.
 */
async function openEditForm(user: UserEvent): Promise<void> {
  await user.click(
    await screen.findByRole("button", { name: "Edit Ingestion Key" }),
  );
  await waitFor(() => {
    expect(editDialog()).toBeVisible();
  });
  await within(editDialog()).findByPlaceholderText("Ingestion Key Name");
}

async function openBrowserSettings(user: UserEvent): Promise<void> {
  await openEditForm(user);
  await next(user);
  await waitFor(() => {
    expect(activeStep()).toBe("Access & Limits");
  });
  await next(user);
  await within(editDialog()).findByTestId("allowed-origins-input");
}

async function save(user: UserEvent): Promise<TelemetryIngestionKey> {
  await user.click(
    await within(editDialog()).findByRole("button", { name: "Save Changes" }),
  );
  await waitFor(() => {
    expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
  });

  return (
    createOrUpdateMock.mock.calls[0]?.[0] as { model: TelemetryIngestionKey }
  ).model;
}

describe("Telemetry ingestion key detail page", () => {
  beforeEach(() => {
    cleanup();
    createOrUpdateMock.mockReset();
    createOrUpdateMock.mockImplementation(async () => {
      return { data: storedKey };
    });
    storedKey = makeKey({
      keyType: TelemetryIngestionKeyType.Browser,
      allowedOrigins: ["https://app.example.com"],
      pinnedServiceName: "storefront-web",
    });
  });

  test("for a Browser key, walks Details, Access & Limits, then Browser Settings with the URL-list editor", async () => {
    const user: UserEvent = await renderDetail();
    await openEditForm(user);

    expect(activeStep()).toBe("Details");
    expect(
      within(editDialog()).getByPlaceholderText("Ingestion Key Name"),
    ).toHaveValue("Storefront key");
    expect(
      within(editDialog()).queryByTestId("allowed-origins-input"),
    ).not.toBeInTheDocument();
    expect(
      within(editDialog()).getByTestId("modal-footer-next-button"),
    ).toHaveTextContent("Next");

    await next(user);
    await waitFor(() => {
      expect(activeStep()).toBe("Access & Limits");
    });
    expect(
      within(editDialog()).getByRole("switch", { name: /^Enabled/ }),
    ).toBeVisible();
    expect(
      within(editDialog()).getByRole("spinbutton", {
        name: /^Requests Per Minute Limit/,
      }),
    ).toBeVisible();
    expect(
      within(editDialog()).queryByPlaceholderText("Ingestion Key Name"),
    ).not.toBeInTheDocument();

    await next(user);
    await waitFor(() => {
      expect(activeStep()).toBe("Browser Settings");
    });
    expect(
      within(editDialog()).getByTestId("allowed-origins-input"),
    ).toBeVisible();
    expect(
      within(editDialog()).getByText("https://app.example.com"),
    ).toBeVisible();
    expect(
      within(editDialog()).getByPlaceholderText("storefront-web"),
    ).toBeVisible();
    expect(
      await within(editDialog()).findByRole("button", {
        name: "Save Changes",
      }),
    ).toBeVisible();
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });

  test("for a Server key, hides Browser Settings completely and never shows Allowed Origins", async () => {
    storedKey = makeKey({
      keyType: TelemetryIngestionKeyType.Server,
      allowedOrigins: [],
    });

    const user: UserEvent = await renderDetail();
    await openEditForm(user);

    expect(activeStep()).toBe("Details");
    expect(
      within(editDialog()).queryByText("Browser Settings"),
    ).not.toBeInTheDocument();
    expect(
      within(editDialog()).queryByText("Browser and App Settings"),
    ).not.toBeInTheDocument();

    await next(user);
    await waitFor(() => {
      expect(activeStep()).toBe("Access & Limits");
    });

    // Access & Limits is the last step for a Server key: no Next button.
    expect(
      within(editDialog()).queryByTestId("modal-footer-next-button"),
    ).not.toBeInTheDocument();
    expect(
      within(editDialog()).queryByTestId("allowed-origins-input"),
    ).not.toBeInTheDocument();
  });

  test("for a Mobile key, includes Pinned Service Name in Details and never shows Allowed Origins", async () => {
    storedKey = makeKey({
      keyType: TelemetryIngestionKeyType.Mobile,
      allowedOrigins: [],
      pinnedServiceName: "storefront-mobile",
    });

    const user: UserEvent = await renderDetail();
    await openEditForm(user);

    expect(activeStep()).toBe("Details");
    expect(
      within(editDialog()).getByPlaceholderText("storefront-mobile"),
    ).toHaveValue("storefront-mobile");
    expect(
      within(editDialog()).queryByText("Browser Settings"),
    ).not.toBeInTheDocument();
    expect(
      within(editDialog()).queryByTestId("allowed-origins-input"),
    ).not.toBeInTheDocument();
  });

  /*
   * The key type is what every ingest guard keys off. The page says so and
   * the model refuses the write; the edit form must not offer it either,
   * or a customer is invited to make a change that cannot succeed.
   */
  test("does not offer the key type for editing", async () => {
    const user: UserEvent = await renderDetail();
    await openEditForm(user);

    // On no step: not on the first, nor on either step after it.
    for (let step: number = 0; step < 3; step++) {
      expect(
        within(editDialog()).queryByRole("radiogroup", { name: "Key Type" }),
      ).not.toBeInTheDocument();
      expect(
        within(editDialog()).queryByText("Key Type", { exact: true }),
      ).not.toBeInTheDocument();

      if (step < 2) {
        await next(user);
      }
    }

    expect(activeStep()).toBe("Browser Settings");
  });

  /*
   * Adding an origin through the structured URL-list editor sends a string[]
   * array directly to the API instead of raw JSON text.
   */
  test("adds an origin via the URL-list editor and sends an array", async () => {
    const user: UserEvent = await renderDetail();
    await openBrowserSettings(user);

    const draftInput: HTMLElement = within(editDialog()).getByTestId(
      "allowed-origins-draft-input",
    );
    await user.type(draftInput, "https://*.example.org");
    await user.click(
      within(editDialog()).getByTestId("add-allowed-origin-button"),
    );

    expect(
      within(editDialog()).getByText("https://*.example.org"),
    ).toBeVisible();

    const model: TelemetryIngestionKey = await save(user);

    expect(model.allowedOrigins).toEqual([
      "https://app.example.com",
      "https://*.example.org",
    ]);
  });

  test("keeps the untouched origins an array when another field is edited", async () => {
    const user: UserEvent = await renderDetail();
    await openBrowserSettings(user);

    fireEvent.change(
      within(editDialog()).getByPlaceholderText("storefront-web"),
      { target: { value: "storefront-checkout" } },
    );

    const model: TelemetryIngestionKey = await save(user);

    expect(model.allowedOrigins).toEqual(["https://app.example.com"]);
    expect(model.pinnedServiceName).toBe("storefront-checkout");
  });

  test("shows an inline validation error and refuses to add a malformed origin", async () => {
    const user: UserEvent = await renderDetail();
    await openBrowserSettings(user);

    const draftInput: HTMLElement = within(editDialog()).getByTestId(
      "allowed-origins-draft-input",
    );
    await user.type(draftInput, "https://example.com/path");
    await user.click(
      within(editDialog()).getByTestId("add-allowed-origin-button"),
    );

    expect(
      await within(editDialog()).findByText(/must not contain a path/),
    ).toBeVisible();
    expect(
      within(editDialog()).queryByText("https://example.com/path"),
    ).not.toBeInTheDocument();
  });

  test("refuses to save a Browser key after all origins are removed", async () => {
    const user: UserEvent = await renderDetail();
    await openBrowserSettings(user);

    await user.click(
      within(editDialog()).getByTestId("remove-allowed-origin-0"),
    );
    await user.click(
      within(editDialog()).getByRole("button", { name: "Save Changes" }),
    );

    await waitFor(() => {
      expect(
        within(editDialog()).getByText(
          /Enter at least one allowed origin|Allowed Origins is required/,
        ),
      ).toBeVisible();
    });
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });
});
