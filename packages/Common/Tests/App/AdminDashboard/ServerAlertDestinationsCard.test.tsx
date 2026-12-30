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
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider } from "react-i18next";
import ServerAlertDestinationsCard, {
  SERVER_ALERT_DESTINATIONS_CARD_TEST_ID,
  SERVER_ALERT_DESTINATIONS_COPY,
  SERVER_ALERT_DESTINATION_ROW_TEST_ID,
  SERVER_ALERT_DESTINATION_TEST_RESULT_TEST_ID,
  toServerAlertDestinationInput,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ServerAlertDestinationsCard";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import {
  SERVER_ALERT_DESTINATIONS_REMOVE_ROUTE,
  SERVER_ALERT_DESTINATIONS_ROUTE,
  SERVER_ALERT_DESTINATIONS_TEST_ROUTE,
  SERVER_ALERT_DESTINATION_PROBLEMS,
  ServerAlertDestinationKind,
  ServerAlertDestinationRow,
  ServerAlertDestinationTestResult,
} from "../../../Types/ServerSending/ServerAlertDestinations";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Toast from "../../../UI/Utils/Toast";
import { getJestSpyOn } from "../../Spy";

/*
 * THE ALERT DESTINATIONS, UNDER OUTAGE NOTIFICATIONS (#12789).
 *
 * The card lists where outage notifications go beside the master admins,
 * each with Send Test - whose answer is said in its row - and Remove. Add
 * Destination sends the server each kind's fields under the names it
 * reads, and shows the server's refusal in the dialog. Another OneUptime
 * or OneUptime Cloud is what the form starts on: a project on this server
 * goes down with it.
 */

jest.setTimeout(60000);

const LOCALES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
  "Locales",
);

const C: typeof SERVER_ALERT_DESTINATIONS_COPY = SERVER_ALERT_DESTINATIONS_COPY;

const WEBHOOK_ROW: ServerAlertDestinationRow = {
  id: "webhook",
  kind: ServerAlertDestinationKind.Webhook,
  name: "Ops webhook",
  target: "https://hooks.example.test/•••",
  addedAt: "2026-12-05T10:00:00.000Z",
};

const CLOUD_ROW: ServerAlertDestinationRow = {
  id: "cloud",
  kind: ServerAlertDestinationKind.RemoteOneUptime,
  name: "OneUptime Cloud",
  target: "https://oneuptime.com",
  addedAt: "2026-12-05T10:00:00.000Z",
};

let rows: Array<ServerAlertDestinationRow> = [];
let testResult: ServerAlertDestinationTestResult = { took: true, said: null };
let addRefusal: string | null = null;
let posted: Array<{ url: string; data: JSONObject }> = [];

async function settle(): Promise<void> {
  for (let index: number = 0; index < 20; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function renderCard(): Promise<void> {
  const translation: i18n = createInstance();

  await translation.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
        ) as Record<string, unknown>,
      },
    },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={translation}>
      <ServerAlertDestinationsCard />
    </I18nextProvider>,
  );

  await settle();
}

function typeInto(testId: string, value: string): void {
  const field: HTMLElement = screen.getByTestId(testId);
  const input: HTMLElement =
    field.tagName === "INPUT" || field.tagName === "TEXTAREA"
      ? field
      : (field.querySelector("input, textarea") as HTMLElement);

  fireEvent.change(input, { target: { value: value } });
}

function rowNamed(name: string): HTMLElement {
  return screen
    .getAllByTestId(SERVER_ALERT_DESTINATION_ROW_TEST_ID)
    .find((row: HTMLElement): boolean => {
      return (row.textContent || "").includes(name);
    }) as HTMLElement;
}

beforeEach(() => {
  rows = [WEBHOOK_ROW];
  testResult = { took: true, said: null };
  addRefusal = null;
  posted = [];

  getJestSpyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 100,
  });
  getJestSpyOn(Toast, "success").mockReturnValue("toast");

  getJestSpyOn(API, "fetch").mockImplementation(
    async (options: unknown): Promise<unknown> => {
      const request: { method?: unknown; url?: unknown; data?: unknown } =
        options as { method?: unknown; url?: unknown; data?: unknown };
      const url: string = String(request.url);
      const data: JSONObject = (request.data || {}) as JSONObject;

      if (String(request.method).toUpperCase() === "POST") {
        posted.push({ url: url, data: data });
      }

      if (url.endsWith(SERVER_ALERT_DESTINATIONS_TEST_ROUTE)) {
        return new HTTPResponse<JSONObject>(
          200,
          testResult as unknown as JSONObject,
          {},
        );
      }

      if (url.endsWith(SERVER_ALERT_DESTINATIONS_REMOVE_ROUTE)) {
        rows = rows.filter((row: ServerAlertDestinationRow): boolean => {
          return row.id !== data["id"];
        });
      } else if (
        url.endsWith(SERVER_ALERT_DESTINATIONS_ROUTE) &&
        String(request.method).toUpperCase() === "POST"
      ) {
        if (addRefusal) {
          return new HTTPErrorResponse(400, { message: addRefusal }, {});
        }

        rows = [...rows, CLOUD_ROW];
      }

      return new HTTPResponse<JSONObject>(
        200,
        { destinations: rows } as unknown as JSONObject,
        {},
      );
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the card", () => {
  test("lists each destination by its name, its kind and where it goes - never a secret", async () => {
    await renderCard();

    const card: HTMLElement = screen.getByTestId(
      SERVER_ALERT_DESTINATIONS_CARD_TEST_ID,
    );

    expect(card).toHaveTextContent(C.title);

    const row: HTMLElement = rowNamed("Ops webhook");

    expect(row).toHaveTextContent(C.kinds[ServerAlertDestinationKind.Webhook]);
    expect(row).toHaveTextContent("https://hooks.example.test/•••");
    expect(row.getAttribute("data-kind")).toBe("webhook");
  });

  /*
   * An operator could not see that a critical disk already goes to their
   * Teams channel, and that one at 80% does not (#18511).
   */
  test("says what a destination is told, and what only master admins are", async () => {
    await renderCard();

    const card: HTMLElement = screen.getByTestId(
      SERVER_ALERT_DESTINATIONS_CARD_TEST_ID,
    );

    expect(card).toHaveTextContent(
      "Each destination here, such as Slack, Microsoft Teams or PagerDuty, is told what needs fixing and when it is over.",
    );
    expect(card).toHaveTextContent(
      "A limit that is only near, such as a disk 80% full, is emailed to master admins alone.",
    );
  });

  test("with none, says outage notifications go to master admins alone", async () => {
    rows = [];
    await renderCard();

    expect(
      screen.getByTestId(SERVER_ALERT_DESTINATIONS_CARD_TEST_ID),
    ).toHaveTextContent(C.none);
  });

  test("Send Test says in the row whether it arrived, and why not", async () => {
    await renderCard();

    fireEvent.click(within(rowNamed("Ops webhook")).getByText(C.sendTest));
    await settle();

    expect(posted).toEqual([
      {
        url: expect.stringContaining(SERVER_ALERT_DESTINATIONS_TEST_ROUTE),
        data: { id: "webhook" },
      },
    ]);
    expect(
      screen.getByTestId(SERVER_ALERT_DESTINATION_TEST_RESULT_TEST_ID),
    ).toHaveTextContent("Test sent to Ops webhook.");

    testResult = { took: false, said: "The receiver answered 401." };
    fireEvent.click(within(rowNamed("Ops webhook")).getByText(C.sendTest));
    await settle();

    const result: HTMLElement = screen.getByTestId(
      SERVER_ALERT_DESTINATION_TEST_RESULT_TEST_ID,
    );

    expect(result).toHaveTextContent("Not sent: The receiver answered 401.");
    expect(result.getAttribute("data-took")).toBe("false");
  });

  test("a test that arrived says what the alert had to be opened without", async () => {
    testResult = {
      took: true,
      said: "The alert was opened without its on-call policy, which is archived or no longer in the project.",
    };
    await renderCard();

    fireEvent.click(within(rowNamed("Ops webhook")).getByText(C.sendTest));
    await settle();

    const result: HTMLElement = screen.getByTestId(
      SERVER_ALERT_DESTINATION_TEST_RESULT_TEST_ID,
    );

    expect(result).toHaveTextContent(
      "Test sent to Ops webhook. The alert was opened without its on-call policy, which is archived or no longer in the project.",
    );
    expect(result.getAttribute("data-took")).toBe("true");
    expect(result).toHaveClass("text-amber-700");
  });

  test("Remove asks first, then removes it", async () => {
    await renderCard();

    fireEvent.click(within(rowNamed("Ops webhook")).getByText(C.remove));
    await settle();

    const dialog: HTMLElement = screen.getByTestId("modal");

    expect(dialog).toHaveTextContent(
      "Outage notifications stop going to Ops webhook.",
    );

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await settle();

    expect(posted).toEqual([
      {
        url: expect.stringContaining(SERVER_ALERT_DESTINATIONS_REMOVE_ROUTE),
        data: { id: "webhook" },
      },
    ]);
    expect(
      screen.queryAllByTestId(SERVER_ALERT_DESTINATION_ROW_TEST_ID),
    ).toHaveLength(0);
    expect(Toast.success).toHaveBeenCalledWith("Ops webhook removed.");
  });
});

describe("adding one", () => {
  test("starts on another OneUptime, and sends its address and API key under the names the server reads", async () => {
    await renderCard();

    fireEvent.click(screen.getByText(C.add));
    await settle();

    const dialog: HTMLElement = screen.getByTestId("modal");

    expect(dialog).toHaveTextContent(C.remoteUrlTitle);
    expect(dialog).toHaveTextContent(C.apiKeyTitle);
    // The webhook's fields are another kind's: not shown.
    expect(dialog).not.toHaveTextContent(C.secretTitle);

    typeInto("server-alert-destination-name", "OneUptime Cloud");
    typeInto("server-alert-destination-remote-url", "https://oneuptime.com");
    typeInto(
      "server-alert-destination-api-key",
      "5d0c5a63-6a3e-4c6e-9df1-2f0f1b7f5e42",
    );

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await settle();

    expect(posted).toHaveLength(1);
    expect(posted[0]!.url).toContain(SERVER_ALERT_DESTINATIONS_ROUTE);
    expect(posted[0]!.data).toEqual({
      destination: {
        kind: "remoteOneUptime",
        name: "OneUptime Cloud",
        url: "https://oneuptime.com",
        key: "5d0c5a63-6a3e-4c6e-9df1-2f0f1b7f5e42",
        onCallPolicyId: "",
      },
    });
    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    expect(rowNamed("OneUptime Cloud")).toBeTruthy();
  });

  test("one the server refuses says why in the dialog, which stays open", async () => {
    addRefusal = SERVER_ALERT_DESTINATION_PROBLEMS.apiKey;
    await renderCard();

    fireEvent.click(screen.getByText(C.add));
    await settle();

    typeInto("server-alert-destination-name", "OneUptime Cloud");
    typeInto("server-alert-destination-remote-url", "https://oneuptime.com");
    typeInto(
      "server-alert-destination-api-key",
      "5d0c5a63-6a3e-4c6e-9df1-2f0f1b7f5e42",
    );

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await settle();

    const dialog: HTMLElement = screen.getByTestId("modal");

    expect(dialog).toHaveTextContent(SERVER_ALERT_DESTINATION_PROBLEMS.apiKey);
    expect(
      screen.getAllByTestId(SERVER_ALERT_DESTINATION_ROW_TEST_ID),
    ).toHaveLength(1);
  });

  test("each kind's fields go under the names the server reads, and no other kind's", () => {
    const values: JSONObject = {
      name: " Rota ",
      url: "https://hooks.example.test/x",
      secret: "a-shared-secret-of-enough-length",
      slackUrl: "https://hooks.slack.com/services/T/B/X",
      teamsUrl: "https://acme.webhook.office.com/webhookb2/x",
      pagerDutyKey: "pd-key",
      opsgenieKey: "og-key",
      region: "eu",
      remoteUrl: "https://oneuptime.com",
      apiKey: "api-key",
      projectId: "project-id",
      onCallPolicyId: "policy-id",
    };

    const of: (kind: ServerAlertDestinationKind) => JSONObject = (
      kind: ServerAlertDestinationKind,
    ): JSONObject => {
      return toServerAlertDestinationInput({ ...values, kind: kind });
    };

    expect(of(ServerAlertDestinationKind.Webhook)).toEqual({
      kind: "webhook",
      name: "Rota",
      url: "https://hooks.example.test/x",
      secret: "a-shared-secret-of-enough-length",
    });
    expect(of(ServerAlertDestinationKind.Slack)).toEqual({
      kind: "slack",
      name: "Rota",
      url: "https://hooks.slack.com/services/T/B/X",
    });
    expect(of(ServerAlertDestinationKind.MicrosoftTeams)).toEqual({
      kind: "microsoftTeams",
      name: "Rota",
      url: "https://acme.webhook.office.com/webhookb2/x",
    });
    expect(of(ServerAlertDestinationKind.PagerDuty)).toEqual({
      kind: "pagerDuty",
      name: "Rota",
      key: "pd-key",
      region: "eu",
    });
    expect(of(ServerAlertDestinationKind.Opsgenie)).toEqual({
      kind: "opsgenie",
      name: "Rota",
      key: "og-key",
      region: "eu",
    });
    expect(of(ServerAlertDestinationKind.ProjectOnThisServer)).toEqual({
      kind: "projectOnThisServer",
      name: "Rota",
      projectId: "project-id",
      onCallPolicyId: "policy-id",
    });
  });
});
