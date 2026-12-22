import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * Admin Dashboard > Settings > Custom Channels (Enterprise Edition), as a
 * master admin sees it:
 *
 *   - the license: the page asks about custom channels alone; with a license
 *     that covers them it says nothing, in the trial or the grace period it
 *     warns, and once they have stopped - the license lapsed, or leaves them
 *     out - it says so and is read-only: no Add, no edit and no Send test,
 *     while Delete stays, as the server allows (EditionPermissions);
 *   - the table and its form: through the Admin Dashboard's model API, two
 *     steps - the channel (name, URL, a signing secret made for the admin),
 *     then its delivery (on, and paging everyone, on by default);
 *   - Send test: one request to /custom-notification-channel/instance/test
 *     naming the channel, and the answer shown as it came: delivered, not
 *     delivered, refused (the edition's own words) or unreachable.
 *
 * The table is a stand-in that records its props, and the page frame and the
 * side menu are plain; the license notice and the test dialog are real.
 */

let mockTables: Record<string, Record<string, unknown>> = {};

jest.mock("Common/UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): ReactElement => {
      mockTables[String(props["id"])] = props;
      return <div data-testid={`model-table-${String(props["id"])}`} />;
    },
  };
});

jest.mock("Common/UI/Components/Page/Page", () => {
  return {
    __esModule: true,
    default: (props: {
      title: string;
      breadcrumbLinks: Array<{ title: string; to: { toString: () => string } }>;
      children: ReactElement;
      sideMenu: ReactElement;
    }): ReactElement => {
      return (
        <div data-testid="page">
          <h1>{props.title}</h1>
          <nav data-testid="breadcrumbs">
            {props.breadcrumbLinks.map(
              (link: { title: string; to: { toString: () => string } }) => {
                return (
                  <a key={link.title} href={link.to.toString()}>
                    {link.title}
                  </a>
                );
              },
            )}
          </nav>
          {props.sideMenu}
          {props.children}
        </div>
      );
    },
  };
});

jest.mock("@oneuptime/admin-dashboard/Pages/Settings/SideMenu", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <aside data-testid="settings-side-menu" />;
    },
  };
});

let mockLicenseMode: string = "editable";
let mockLicenseFeatures: Array<unknown> = [];

jest.mock(
  "../../../Dashboard/Identity/License/UseEnterpriseLicenseMode",
  () => {
    return {
      __esModule: true,
      default: (feature: unknown): string => {
        mockLicenseFeatures.push(feature);
        return mockLicenseMode;
      },
    };
  },
);

// An i18next placeholder, "{{name}}".
const mockPlaceholder: RegExp = /\{\{(\w+)\}\}/g;

jest.mock("react-i18next", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "react-i18next",
  ) as Record<string, unknown>;

  return {
    ...actual,
    useTranslation: () => {
      return {
        // English, with the {{placeholders}} filled in as i18next fills them.
        t: (value: string, values?: Record<string, string>): string => {
          return value.replace(
            mockPlaceholder,
            (whole: string, name: string): string => {
              return values && name in values ? String(values[name]) : whole;
            },
          );
        },
        i18n: { language: "en" },
      };
    },
  };
});

import CustomChannelsSettingsPage, {
  CUSTOM_CHANNEL_FORM_STEPS,
  CUSTOM_CHANNEL_INSTANCE_TEST_PATH,
  CUSTOM_CHANNEL_MQTT_QOS_OPTIONS,
  CUSTOM_CHANNEL_TRANSPORT_OPTIONS,
  generateSigningSecret,
} from "../../../AdminDashboard/CustomChannels/CustomChannelsSettingsPage";
import { CustomChannelTransport } from "Common/Types/CustomNotificationChannel/CustomChannelTransport";
import { CUSTOM_CHANNELS_SETTINGS_PAGE_TITLE } from "../../../AdminDashboard/CustomChannels/CustomChannelsPaths";
import {
  EnterpriseLicenseMode,
  LicensedFeature,
} from "../../../Dashboard/Identity/License/EnterpriseLicenseMode";
import AdminModelAPI from "@oneuptime/admin-dashboard/Utils/ModelAPI";
import { CUSTOM_CHANNEL_HEALTH_TEST_ID } from "../../../AdminDashboard/CustomChannels/CustomChannelHealthCell";
import CustomNotificationChannel from "Common/Models/DatabaseModels/CustomNotificationChannel";
import CustomChannelHealthUtil, {
  CustomChannelFailure,
  CustomChannelOutcome,
} from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ActionButtonSchema from "Common/UI/Components/ActionButton/ActionButtonSchema";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { FormStep } from "Common/UI/Components/Forms/Types/FormStep";
import API from "Common/UI/Utils/API/API";

const TABLE_ID: string = "custom-notification-channels-table";
const CHANNEL_ID: string = "c4a30000-0000-4000-8000-000000000001";

// The notice for each license mode, by the test id it carries.
const NOTICE_TEST_IDS: Record<string, string> = {
  "read-only":
    "enterprise-setting-license-read-only-notice-custom-notification-channels",
  "not-included":
    "enterprise-setting-license-not-included-notice-custom-notification-channels",
  grace: "enterprise-setting-license-grace-notice-custom-notification-channels",
};

const COMMUNITY_EDITION_MESSAGE: string =
  "This is a OneUptime Enterprise Edition feature and is not available in the Community Edition. Run the OneUptime Enterprise Edition image to use it. See https://oneuptime.com/enterprise/overview for details.";

type ActionButton = ActionButtonSchema<CustomNotificationChannel>;

interface FormField {
  field: Record<string, boolean>;
  title: string;
  stepId?: string;
  required?: boolean | ((item: Record<string, unknown>) => boolean);
  showIf?: (item: Record<string, unknown>) => boolean;
  defaultValue?: unknown;
  doNotShowWhenCreating?: boolean;
  collapsibleSection?: { id: string; title: string };
}

interface Column {
  field: Record<string, boolean>;
  title: string;
}

let post: jest.SpyInstance;

function table(): Record<string, unknown> {
  return mockTables[TABLE_ID]!;
}

function actionButtons(): Array<ActionButton> {
  return table()["actionButtons"] as Array<ActionButton>;
}

function formFields(): Array<FormField> {
  return table()["formFields"] as Array<FormField>;
}

function formField(name: string): FormField {
  return formFields().find((field: FormField): boolean => {
    return Boolean(field.field[name]);
  })!;
}

function corpoApp(): CustomNotificationChannel {
  const row: CustomNotificationChannel = new CustomNotificationChannel();
  row._id = CHANNEL_ID;
  row.name = "CorpoApp";
  row.isEnabled = false;
  return row;
}

async function renderPage(mode: string = "editable"): Promise<void> {
  mockLicenseMode = mode;

  await act(async () => {
    render(
      <MemoryRouter>
        <CustomChannelsSettingsPage />
      </MemoryRouter>,
    );
  });
}

// Presses Send test on a row, as the table does, and waits for the answer.
async function sendTest(
  item: CustomNotificationChannel = corpoApp(),
): Promise<{ completed: jest.Mock; failed: jest.Mock }> {
  const completed: jest.Mock = jest.fn();
  const failed: jest.Mock = jest.fn();
  const button: ActionButton = actionButtons().find(
    (candidate: ActionButton): boolean => {
      return candidate.title === "Send test";
    },
  )!;

  await act(async () => {
    await (button.onClick(item, completed, failed) as unknown as Promise<void>);
  });

  return { completed, failed };
}

function dialog(): HTMLElement {
  return screen.getByRole("dialog");
}

beforeEach(() => {
  mockTables = {};
  mockLicenseMode = "editable";
  mockLicenseFeatures = [];

  post = jest.spyOn(API, "post").mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      {
        ok: true,
        responseStatusCode: 202,
        statusMessage: "Sent to CorpoApp (HTTP 202).",
      },
      {},
    ) as never,
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the page", () => {
  test("asks the license about custom channels, and nothing else", async () => {
    await renderPage();

    expect(mockLicenseFeatures.length).toBeGreaterThan(0);
    expect(new Set(mockLicenseFeatures)).toEqual(
      new Set([LicensedFeature.CustomNotificationChannels]),
    );
  });

  test("sits under Settings, with its own breadcrumb", async () => {
    await renderPage();

    const breadcrumbs: HTMLElement = screen.getByTestId("breadcrumbs");

    expect(
      within(breadcrumbs).getByText(CUSTOM_CHANNELS_SETTINGS_PAGE_TITLE),
    ).toHaveAttribute("href", "/admin/settings/custom-channels");
    expect(screen.getByTestId("settings-side-menu")).toBeInTheDocument();
    expect(
      screen.getByTestId("custom-channels-settings-page"),
    ).toBeInTheDocument();
  });

  test("links to what a channel's service receives, in a new tab", async () => {
    await renderPage();

    const link: HTMLElement = screen
      .getByText("What your service receives")
      .closest("a")!;

    expect(link).toHaveAttribute(
      "href",
      "/docs/self-hosted/custom-notification-channels",
    );
  });

  test("lists the channels through the Admin Dashboard's model API, with how their pages go, their URL, whether they are on and whether they page everyone", async () => {
    await renderPage();

    expect(table()["modelType"]).toBe(CustomNotificationChannel);
    expect(table()["modelAPI"]).toBe(AdminModelAPI);
    expect(table()["createVerb"]).toBe("Add");
    expect(
      (table()["columns"] as Array<Column>).map((column: Column): string => {
        return column.title;
      }),
    ).toEqual(["Name", "Status", "Destination", "On", "Pages Everyone"]);
    // How their pages go is read with the rows (#12943).
    expect((table()["columns"] as Array<Column>)[1]!.field).toEqual({
      deliveryHealth: true,
    });
    expect(String(table()["deleteConfirmationWarning"])).toContain(
      "Everyone's on-call rules that use this channel are deleted with it.",
    );
  });
});

describe("the license", () => {
  test.each(["editable", "unknown"])(
    "%s: no notice, and everything can be done",
    async (mode: string) => {
      await renderPage(mode);

      for (const testId of Object.values(NOTICE_TEST_IDS)) {
        expect(screen.queryByTestId(testId)).toBeNull();
      }

      expect(table()["isCreateable"]).toBe(true);
      expect(table()["isEditable"]).toBe(true);
      expect(table()["isDeleteable"]).toBe(true);
      expect(
        actionButtons().map((button: ActionButton): string => {
          return button.title;
        }),
      ).toEqual(["Send test"]);
    },
  );

  test("in the trial or the grace period: a warning, and everything can still be done", async () => {
    await renderPage(EnterpriseLicenseMode.Grace);

    expect(screen.getByTestId(NOTICE_TEST_IDS["grace"]!)).toHaveTextContent(
      "No valid Enterprise license: custom channels stop when the trial or grace period ends.",
    );
    expect(table()["isCreateable"]).toBe(true);
    expect(table()["isEditable"]).toBe(true);
    expect(actionButtons()).toHaveLength(1);
  });

  test.each([
    [
      EnterpriseLicenseMode.ReadOnly,
      "Enterprise license required: custom channels cannot be added or changed, and nothing is sent to them.",
    ],
    [
      EnterpriseLicenseMode.NotIncluded,
      "Your Enterprise license does not include custom channels: they cannot be added or changed, and nothing is sent to them.",
    ],
  ])(
    "%s: says nothing is sent, and the page is read-only - no Add, no edit, no Send test - but Delete stays",
    async (mode: string, title: string) => {
      await renderPage(mode);

      const notice: HTMLElement = screen.getByTestId(NOTICE_TEST_IDS[mode]!);

      expect(notice).toHaveTextContent(title);
      expect(notice).toHaveTextContent("You can still delete a channel.");
      expect(table()["isCreateable"]).toBe(false);
      expect(table()["isEditable"]).toBe(false);
      expect(table()["isDeleteable"]).toBe(true);
      expect(actionButtons()).toEqual([]);
    },
  );
});

describe("the form", () => {
  test("walks Channel -> Delivery for HTTP and adds the MQTT Broker step when MQTT transport is chosen", async () => {
    await renderPage();

    expect(table()["formSteps"]).toBe(CUSTOM_CHANNEL_FORM_STEPS);
    expect(
      CUSTOM_CHANNEL_FORM_STEPS.map(
        (step: FormStep<CustomNotificationChannel>): [string, string] => {
          return [step.id, step.title];
        },
      ),
    ).toEqual([
      ["channel", "Channel"],
      ["mqtt", "MQTT Broker"],
      ["delivery", "Delivery"],
    ]);

    const mqttStep: FormStep<CustomNotificationChannel> =
      CUSTOM_CHANNEL_FORM_STEPS[1]!;
    expect(mqttStep.showIf?.({ transport: CustomChannelTransport.Http })).toBe(
      false,
    );
    expect(mqttStep.showIf?.({ transport: CustomChannelTransport.Mqtt })).toBe(
      true,
    );

    expect(
      formFields().map((field: FormField): [string, string | undefined] => {
        return [Object.keys(field.field)[0]!, field.stepId];
      }),
    ).toEqual([
      ["name", "channel"],
      ["transport", "channel"],
      ["webhookUrl", "channel"],
      ["secret", "channel"],
      ["mqttBrokerUrl", "mqtt"],
      ["mqttTopicTemplate", "mqtt"],
      ["mqttUsername", "mqtt"],
      ["mqttPassword", "mqtt"],
      ["mqttQos", "mqtt"],
      ["mqttRetain", "mqtt"],
      ["mqttClientIdPrefix", "mqtt"],
      ["mqttClientCertPem", "mqtt"],
      ["mqttClientKeyPem", "mqtt"],
      ["mqttCaCertPem", "mqtt"],
      ["isEnabled", "delivery"],
      ["pageEveryoneByDefault", "delivery"],
    ]);
  });

  test("every field is on a step the form has, and advanced MQTT options fold under More fields", async () => {
    await renderPage();

    const stepIds: Array<string> = CUSTOM_CHANNEL_FORM_STEPS.map(
      (step: FormStep<CustomNotificationChannel>): string => {
        return step.id;
      },
    );

    const foldedKeys: Array<string> = [
      "mqttQos",
      "mqttRetain",
      "mqttClientIdPrefix",
      "mqttClientCertPem",
      "mqttClientKeyPem",
      "mqttCaCertPem",
    ];

    for (const field of formFields()) {
      const key: string = Object.keys(field.field)[0]!;
      expect(stepIds).toContain(field.stepId);
      if (foldedKeys.includes(key)) {
        expect(field.collapsibleSection?.id).toBe("advanced");
      } else {
        expect(field.collapsibleSection).toBeUndefined();
      }
    }
  });

  test("transport selector defaults to HTTP Webhook and conditionally requires HTTP vs MQTT endpoint fields", async () => {
    await renderPage();

    expect(
      CUSTOM_CHANNEL_TRANSPORT_OPTIONS.map((o: DropdownOption): unknown => {
        return o.value;
      }),
    ).toEqual([CustomChannelTransport.Http, CustomChannelTransport.Mqtt]);
    expect(
      CUSTOM_CHANNEL_MQTT_QOS_OPTIONS.map((o: DropdownOption): unknown => {
        return o.value;
      }),
    ).toEqual([0, 1, 2]);

    expect(formField("name").required).toBe(true);
    expect(formField("transport").defaultValue).toBe(
      CustomChannelTransport.Http,
    );
    expect(formField("secret").required).toBe(true);
    expect(formField("isEnabled").required).toBe(false);
    expect(formField("pageEveryoneByDefault").required).toBe(false);

    const webhookReq: (v: Record<string, unknown>) => boolean = formField(
      "webhookUrl",
    ).required as (v: Record<string, unknown>) => boolean;
    const brokerReq: (v: Record<string, unknown>) => boolean = formField(
      "mqttBrokerUrl",
    ).required as (v: Record<string, unknown>) => boolean;
    const topicReq: (v: Record<string, unknown>) => boolean = formField(
      "mqttTopicTemplate",
    ).required as (v: Record<string, unknown>) => boolean;

    expect(webhookReq({ transport: CustomChannelTransport.Http })).toBe(true);
    expect(webhookReq({ transport: CustomChannelTransport.Mqtt })).toBe(false);
    expect(brokerReq({ transport: CustomChannelTransport.Http })).toBe(false);
    expect(brokerReq({ transport: CustomChannelTransport.Mqtt })).toBe(true);
    expect(topicReq({ transport: CustomChannelTransport.Mqtt })).toBe(true);
  });

  test("the signing secret is made for the admin, once per visit, as 64 hex digits, and MQTT fields are selected on edit", async () => {
    await renderPage();

    const secret: unknown = formField("secret").defaultValue;

    expect(secret).toMatch(/^[0-9a-f]{64}$/);
    expect(table()["selectMoreFields"]).toEqual({
      secret: true,
      transport: true,
      mqttBrokerUrl: true,
      mqttTopicTemplate: true,
      mqttQos: true,
      mqttRetain: true,
      mqttClientIdPrefix: true,
      mqttUsername: true,
      mqttPassword: true,
      mqttClientCertPem: true,
      mqttClientKeyPem: true,
      mqttCaCertPem: true,
    });
  });

  test("a new channel is on and pages everyone; whether it is on is asked only when editing", async () => {
    await renderPage();

    expect(formField("isEnabled").doNotShowWhenCreating).toBe(true);
    expect(formField("pageEveryoneByDefault").defaultValue).toBe(true);
    expect(formField("pageEveryoneByDefault").title).toBe(
      "Page everyone through this channel",
    );
  });

  test("generateSigningSecret: 32 random bytes from the browser, as hex, never the same twice", () => {
    const getRandomValues: jest.SpyInstance = jest.spyOn(
      globalThis.crypto,
      "getRandomValues",
    );

    const first: string = generateSigningSecret();
    const second: string = generateSigningSecret();

    expect(first).toMatch(/^[0-9a-f]{64}$/);
    expect(second).toMatch(/^[0-9a-f]{64}$/);
    expect(first).not.toBe(second);
    expect(getRandomValues).toHaveBeenCalledTimes(2);
    expect((getRandomValues.mock.calls[0]![0] as Uint8Array).length).toBe(32);
  });
});

describe("Send test", () => {
  test("posts the channel, by id, to the instance test route, once", async () => {
    await renderPage();
    await sendTest();

    expect(CUSTOM_CHANNEL_INSTANCE_TEST_PATH).toBe(
      "/custom-notification-channel/instance/test",
    );
    expect(post).toHaveBeenCalledTimes(1);

    const request: Record<string, unknown> = post.mock.calls[0]![0] as Record<
      string,
      unknown
    >;

    expect(String(request["url"])).toMatch(
      /\/custom-notification-channel\/instance\/test$/,
    );
    expect(request["data"]).toEqual({
      customNotificationChannelId: CHANNEL_ID,
    });
  });

  test("delivered: the dialog says what the channel's service answered", async () => {
    await renderPage();

    const { completed, failed } = await sendTest();

    expect(within(dialog()).getByText("Send test: CorpoApp")).toBeVisible();
    expect(dialog()).toHaveTextContent("Sent to CorpoApp (HTTP 202).");
    expect(completed).toHaveBeenCalledTimes(1);
    expect(failed).not.toHaveBeenCalled();
  });

  test("a channel that is off can be tried too: the button is on every row", async () => {
    await renderPage();

    const channel: CustomNotificationChannel = corpoApp();
    channel.isEnabled = false;

    await sendTest(channel);

    expect(post).toHaveBeenCalledTimes(1);
  });

  test("not delivered: the dialog shows the answer as an error", async () => {
    post.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          ok: false,
          responseStatusCode: 503,
          statusMessage:
            "Not delivered: CorpoApp answered HTTP 503 (tried 3 times).",
        },
        {},
      ) as never,
    );

    await renderPage();
    await sendTest();

    expect(dialog()).toHaveTextContent(
      "Not delivered: CorpoApp answered HTTP 503 (tried 3 times).",
    );
    expect(dialog()).not.toHaveTextContent(
      "Sending a test request to the channel.",
    );
  });

  test("refused by the server - custom channels not available - the dialog shows the server's own words", async () => {
    post.mockResolvedValue(
      new HTTPErrorResponse(
        402,
        { error: COMMUNITY_EDITION_MESSAGE },
        {},
      ) as never,
    );

    await renderPage();
    await sendTest();

    expect(dialog()).toHaveTextContent(COMMUNITY_EDITION_MESSAGE);
  });

  test("a request that never got an answer: the dialog says so", async () => {
    post.mockRejectedValue(new Error("Network Error"));

    await renderPage();

    const { completed } = await sendTest();

    expect(dialog()).toHaveTextContent("Network Error");
    expect(completed).toHaveBeenCalledTimes(1);
  });

  test("while it is on its way the dialog says so; then it shows the answer", async () => {
    let answer: (value: HTTPResponse<JSONObject>) => void = (): void => {
      return undefined;
    };

    post.mockReturnValue(
      new Promise<HTTPResponse<JSONObject>>(
        (resolve: (value: HTTPResponse<JSONObject>) => void): void => {
          answer = resolve;
        },
      ) as never,
    );

    await renderPage();

    const button: ActionButton = actionButtons()[0]!;
    let pending: Promise<void> = Promise.resolve();

    await act(async () => {
      pending = button.onClick(
        corpoApp(),
        (): void => {
          return undefined;
        },
        (): void => {
          return undefined;
        },
      ) as unknown as Promise<void>;
    });

    expect(dialog()).toHaveTextContent("Sending a test request…");

    await act(async () => {
      answer(
        new HTTPResponse<JSONObject>(
          200,
          { ok: true, statusMessage: "Sent to CorpoApp (HTTP 200)." },
          {},
        ),
      );
      await pending;
    });

    expect(dialog()).toHaveTextContent("Sent to CorpoApp (HTTP 200).");
  });

  test("Close clears the dialog and refreshes the table", async () => {
    await renderPage();
    await sendTest();

    const later: Date = new Date("2031-01-01T00:00:00.000Z");
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(later);

    await act(async () => {
      fireEvent.click(within(dialog()).getByRole("button", { name: "Close" }));
    });

    expect(screen.queryByRole("dialog")).toBeNull();
    expect(table()["refreshToggle"]).toBe(later.toString());
  });

  test("a second test starts clean: nothing of the first answer is left", async () => {
    post
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            ok: false,
            statusMessage: "Not delivered: CorpoApp answered HTTP 500.",
          },
          {},
        ) as never,
      )
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          { ok: true, statusMessage: "Sent to CorpoApp (HTTP 200)." },
          {},
        ) as never,
      );

    await renderPage();
    await sendTest();

    expect(dialog()).toHaveTextContent(
      "Not delivered: CorpoApp answered HTTP 500.",
    );

    await sendTest();

    expect(dialog()).toHaveTextContent("Sent to CorpoApp (HTTP 200).");
    expect(dialog()).not.toHaveTextContent("HTTP 500");
  });

  test("it never names another route, and the instance test needs no project", async () => {
    await renderPage();
    await sendTest();

    const request: Record<string, unknown> = post.mock.calls[0]![0] as Record<
      string,
      unknown
    >;

    expect(Object.keys(request["data"] as JSONObject)).toEqual([
      "customNotificationChannelId",
    ]);
    expect(new ObjectID(CHANNEL_ID).toString()).toBe(
      (request["data"] as JSONObject)["customNotificationChannelId"],
    );
  });
});

/*
 * On a right-to-left page a long URL read in the cell's direction was cut
 * at its start, and the server's English answer put its full stop first.
 * The URL is drawn in a box of its own direction, cut at its end with the
 * whole URL under the pointer, and the answer in an isolate that reads the
 * way its letters do. The dialog's title is one sentence with the
 * channel's name in it, so a language can put the name where it goes.
 */
describe("read the way they are written", () => {
  const URL_VALUE: string =
    "https://push.example.com/oneuptime/hooks/escalations/production";

  test("the Webhook URL column draws each URL left to right, cut at its end", async () => {
    await renderPage();

    const column: {
      getElement?: (item: CustomNotificationChannel) => ReactElement;
    } = (
      table()["columns"] as Array<{
        title: string;
        getElement?: (item: CustomNotificationChannel) => ReactElement;
      }>
    ).find((candidate: { title: string }): boolean => {
      return candidate.title === "Destination";
    })!;
    const channel: CustomNotificationChannel = corpoApp();
    channel.webhookUrl = URL_VALUE;

    render(<>{column.getElement!(channel)}</>);

    const cell: HTMLElement = screen.getByTestId("custom-channel-webhook-url");

    expect(cell.tagName).toBe("BDI");
    expect(cell).toHaveAttribute("dir", "ltr");
    expect(cell).toHaveClass("block", "truncate");
    expect(cell).toHaveAttribute("title", URL_VALUE);
    expect(cell).toHaveTextContent(URL_VALUE);
  });

  test("an MQTT channel renders its broker URL in the Destination column", async () => {
    await renderPage();

    const BROKER_VALUE: string = "mqtts://broker.internal.gov:8883";
    const column: {
      getElement?: (item: CustomNotificationChannel) => ReactElement;
    } = (
      table()["columns"] as Array<{
        title: string;
        getElement?: (item: CustomNotificationChannel) => ReactElement;
      }>
    ).find((candidate: { title: string }): boolean => {
      return candidate.title === "Destination";
    })!;
    const channel: CustomNotificationChannel = corpoApp();
    channel.transport = CustomChannelTransport.Mqtt;
    channel.mqttBrokerUrl = BROKER_VALUE;

    render(<>{column.getElement!(channel)}</>);

    const cell: HTMLElement = screen.getByTestId("custom-channel-webhook-url");
    expect(cell).toHaveAttribute("title", BROKER_VALUE);
    expect(cell).toHaveTextContent(BROKER_VALUE);
  });

  test("a channel with no URL draws nothing in the column", async () => {
    await renderPage();

    const column: {
      getElement?: (item: CustomNotificationChannel) => ReactElement;
    } = (
      table()["columns"] as Array<{
        title: string;
        getElement?: (item: CustomNotificationChannel) => ReactElement;
      }>
    ).find((candidate: { title: string }): boolean => {
      return candidate.title === "Destination";
    })!;

    render(<div data-testid="no-url">{column.getElement!(corpoApp())}</div>);

    expect(screen.getByTestId("no-url")).toBeEmptyDOMElement();
  });

  test("the service's answer keeps its full stop at its end: an isolate of its own direction", async () => {
    await renderPage();
    await sendTest();

    const message: HTMLElement = within(dialog()).getByTestId(
      "custom-channel-test-message",
    );

    expect(message.tagName).toBe("BDI");
    expect(message).toHaveAttribute("dir", "ltr");
    expect(message).toHaveTextContent("Sent to CorpoApp (HTTP 202).");
  });

  test("the title is one sentence with the name in it, and an unnamed channel is a custom channel", async () => {
    await renderPage();

    const unnamed: CustomNotificationChannel = corpoApp();
    unnamed.name = "";

    await sendTest(unnamed);

    expect(within(dialog()).getByTestId("modal-title")).toHaveTextContent(
      "Send test: Custom channel",
    );
  });
});

/*
 * #12943: each row's Status says how the channel's pages go - failing since
 * when and why, working, or untested - from what the sender wrote on it.
 */
describe("the Status column", () => {
  const AT: Date = new Date("2026-12-04T08:12:00.000Z");

  type StatusColumn = {
    title: string;
    getElement?: (item: CustomNotificationChannel) => ReactElement;
    getExportValue?: (item: CustomNotificationChannel) => string;
  };

  function statusColumn(): StatusColumn {
    return (table()["columns"] as Array<StatusColumn>).find(
      (candidate: StatusColumn): boolean => {
        return candidate.title === "Status";
      },
    )!;
  }

  function withHealth(
    outcome: CustomChannelOutcome | null,
  ): CustomNotificationChannel {
    const channel: CustomNotificationChannel = corpoApp();

    if (outcome) {
      channel.deliveryHealth = CustomChannelHealthUtil.toJSON(
        CustomChannelHealthUtil.withOutcome(
          CustomChannelHealthUtil.readEntry(null),
          outcome,
          AT,
        ),
      );
    }

    return channel;
  }

  async function renderStatus(
    channel: CustomNotificationChannel,
  ): Promise<HTMLElement> {
    await renderPage();

    render(<>{statusColumn().getElement!(channel)}</>);

    return screen.getByTestId(CUSTOM_CHANNEL_HEALTH_TEST_ID);
  }

  test("a page that ran out of retries: Failing since then, with the status its service answered", async () => {
    const cell: HTMLElement = await renderStatus(
      withHealth({
        isDelivered: false,
        failure: CustomChannelFailure.HttpStatus,
        statusCode: 503,
        attempts: 3,
      }),
    );

    expect(cell).toHaveAttribute("data-state", "failing");
    expect(within(cell).getByText("Failing")).toBeInTheDocument();
    expect(
      within(cell).getByTestId(`${CUSTOM_CHANNEL_HEALTH_TEST_ID}-since`),
    ).toHaveTextContent(
      `Failing since ${OneUptimeDate.getDateAsLocalShortDateTimeString(AT)} (HTTP 503).`,
    );
  });

  test("a service that did not answer: how, in the reader's words, never its URL", async () => {
    const cell: HTMLElement = await renderStatus(
      withHealth({
        isDelivered: false,
        failure: CustomChannelFailure.Timeout,
        attempts: 3,
      }),
    );

    expect(
      within(cell).getByTestId(`${CUSTOM_CHANNEL_HEALTH_TEST_ID}-since`),
    ).toHaveTextContent("(no answer in time).");
  });

  test("an MQTT broker auth or delivery refusal shows its localized reason", async () => {
    const authCell: HTMLElement = await renderStatus(
      withHealth({
        isDelivered: false,
        failure: CustomChannelFailure.AuthenticationFailed,
        attempts: 1,
      }),
    );
    expect(
      within(authCell).getByTestId(`${CUSTOM_CHANNEL_HEALTH_TEST_ID}-since`),
    ).toHaveTextContent("(authentication refused).");
  });

  test("working: when a page last got through", async () => {
    const cell: HTMLElement = await renderStatus(
      withHealth({ isDelivered: true }),
    );

    expect(cell).toHaveAttribute("data-state", "working");
    expect(within(cell).getByText("Working")).toBeInTheDocument();
    expect(cell).toHaveTextContent(
      `Last delivered ${OneUptimeDate.getDateAsLocalShortDateTimeString(AT)}.`,
    );
  });

  test("untested until a page or a test goes through it", async () => {
    const cell: HTMLElement = await renderStatus(withHealth(null));

    expect(cell).toHaveAttribute("data-state", "untested");
    expect(within(cell).getByText("Untested")).toBeInTheDocument();
    expect(cell).toHaveTextContent(
      "Says how it is doing once a page or a test goes through it.",
    );
  });

  test("exported as where it stands", async () => {
    await renderPage();

    expect(
      statusColumn().getExportValue!(
        withHealth({
          isDelivered: false,
          failure: CustomChannelFailure.ConnectionRefused,
          attempts: 3,
        }),
      ),
    ).toBe("failing");
    expect(statusColumn().getExportValue!(withHealth(null))).toBe("untested");
  });
});
