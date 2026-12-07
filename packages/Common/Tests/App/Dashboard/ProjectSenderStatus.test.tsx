import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import ProjectSenderStatus, {
  PROJECT_SENDER_STATUS_TEST_ID,
  ProjectSenderKind,
  getProjectSenderStatus,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectSenderStatus";
import {
  CUSTOM_SMTP_CONFIGS_PLACE,
  TWILIO_CONFIG_PLACE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/OwnSendersFold";
import { getSetupHealthFixLink } from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthWords";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import {
  SMTP_CONFIG_TABLE_ANCHOR,
  TWILIO_CONFIG_TABLE_ANCHOR,
} from "../../../Server/Utils/ProjectSending/ProjectSenderFailingOwnerNotice";
import Route from "../../../Types/API/Route";
import { TwilioConfigUse } from "../../../Types/CallAndSMS/TwilioConfigUse";
import { JSONObject } from "../../../Types/JSON";
import ProjectSendingHealthUtil, {
  ProjectSendingOutcome,
  ProjectSendingPart,
} from "../../../Types/ProjectSending/ProjectSendingHealth";
import {
  ServerSendingFailureScope,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import {
  SetupHealthCheck,
  SetupHealthFinding,
  SetupHealthFix,
  SetupHealthLevel,
  SetupHealthRecordKind,
  makeSetupHealthFinding,
} from "../../../Types/SetupHealth/SetupHealth";
import {
  Translator,
  getGlobalTranslator,
} from "../../../UI/Utils/TranslateTemplate";

/*
 * A PROJECT'S OWN TWILIO CONFIG OR MAIL SERVER, ON ITS ROW (#12937).
 *
 * Project Settings > Notifications > Notification Channels > More settings
 * > Twilio Config (and Custom SMTP Configs): each row's Status says whether
 * messages through the config go out - failing since when and what that
 * stops, what Twilio's code means and what to do, Twilio's own words under
 * Details; working, with when one last went out; or untested. Setup
 * Health's fix for a failing config opens the same table.
 */

const FAILED_AT: Date = new Date("2026-12-04T09:12:00.000Z");

const health: (outcome: ProjectSendingOutcome) => JSONObject = (
  outcome: ProjectSendingOutcome,
): JSONObject => {
  return ProjectSendingHealthUtil.toJSON(
    ProjectSendingHealthUtil.withOutcome({}, outcome, FAILED_AT),
  );
};

const refusedAccount: JSONObject = health({
  kind: ProjectSendingPart.SMS,
  succeeded: false,
  reason: "Authenticate",
  errorCode: "20003",
  scope: ServerSendingFailureScope.Server,
  isAccountWide: true,
});

const translator: Translator = getGlobalTranslator();

afterEach(() => {
  cleanup();
});

describe("a Twilio config's row", () => {
  test("whose auth token Twilio refused: failing, what stops, what 20003 means, and Twilio's words under Details", () => {
    render(
      <ProjectSenderStatus
        kind={ProjectSenderKind.Twilio}
        sendingHealth={refusedAccount}
        usedFor={TwilioConfigUse.CallsAndSms}
      />,
    );

    const status: HTMLElement = screen.getByTestId(
      PROJECT_SENDER_STATUS_TEST_ID,
    );

    expect(status).toHaveAttribute("data-state", ServerSendingState.Failing);
    expect(status).toHaveTextContent("Failing");
    expect(status).toHaveTextContent(
      /SMS and calls through it have failed since .+, so they don't arrive\./,
    );
    expect(
      screen.getByTestId(`${PROJECT_SENDER_STATUS_TEST_ID}-advice`),
    ).toHaveTextContent(
      "Twilio did not accept the account's credentials. Check the Account SID and Auth Token of the Twilio account it went out on.",
    );
    // Folded until asked for.
    expect(status).not.toHaveTextContent("Authenticate");
    fireEvent.click(
      screen.getByTestId(`${PROJECT_SENDER_STATUS_TEST_ID}-details-toggle`),
    );
    expect(
      within(
        screen.getByTestId(`${PROJECT_SENDER_STATUS_TEST_ID}-details`),
      ).getByText("Authenticate (Twilio error 20003)", { exact: false }),
    ).toBeInTheDocument();
  });

  test("used for SMS alone, a refused account stops its SMS", () => {
    render(
      <ProjectSenderStatus
        kind={ProjectSenderKind.Twilio}
        sendingHealth={refusedAccount}
        usedFor={TwilioConfigUse.SmsOnly}
      />,
    );

    expect(screen.getByTestId(PROJECT_SENDER_STATUS_TEST_ID)).toHaveTextContent(
      /^Failing\s*SMS through it have failed since/,
    );
  });

  test("whose last message went out: working, with when", () => {
    render(
      <ProjectSenderStatus
        kind={ProjectSenderKind.Twilio}
        sendingHealth={health({
          kind: ProjectSendingPart.Call,
          succeeded: true,
        })}
      />,
    );

    const status: HTMLElement = screen.getByTestId(
      PROJECT_SENDER_STATUS_TEST_ID,
    );

    expect(status).toHaveAttribute("data-state", ServerSendingState.Working);
    expect(status).toHaveTextContent(/Working\s*Last sent .+\./);
    expect(
      screen.queryByTestId(`${PROJECT_SENDER_STATUS_TEST_ID}-details`),
    ).toBeNull();
  });

  test("that has sent nothing yet - or whose number one recipient did not have - is untested", () => {
    for (const sendingHealth of [
      undefined,
      null,
      {},
      health({
        kind: ProjectSendingPart.SMS,
        succeeded: false,
        reason: "The 'To' number is not a valid phone number.",
        errorCode: "21211",
        scope: ServerSendingFailureScope.Recipient,
      }),
    ]) {
      render(
        <ProjectSenderStatus
          kind={ProjectSenderKind.Twilio}
          sendingHealth={sendingHealth}
        />,
      );

      const status: HTMLElement = screen.getByTestId(
        PROJECT_SENDER_STATUS_TEST_ID,
      );

      expect(status).toHaveAttribute("data-state", ServerSendingState.Untested);
      expect(status).toHaveTextContent(
        "Says how it is doing once a message goes out through it.",
      );

      cleanup();
    }
  });

  test("exports its state", () => {
    expect(
      getProjectSenderStatus({
        kind: ProjectSenderKind.Twilio,
        sendingHealth: refusedAccount,
      }).state,
    ).toBe(ServerSendingState.Failing);
  });
});

describe("a mail server's row", () => {
  test("refusing its password: failing, in the mail server's words", () => {
    render(
      <ProjectSenderStatus
        kind={ProjectSenderKind.Smtp}
        sendingHealth={health({
          kind: ProjectSendingPart.Email,
          succeeded: false,
          reason: "535 5.7.8 Authentication credentials invalid",
          scope: ServerSendingFailureScope.Server,
        })}
      />,
    );

    const status: HTMLElement = screen.getByTestId(
      PROJECT_SENDER_STATUS_TEST_ID,
    );

    expect(status).toHaveTextContent(
      /Email through it has failed since .+, so it doesn't arrive\./,
    );
    expect(
      screen.queryByTestId(`${PROJECT_SENDER_STATUS_TEST_ID}-advice`),
    ).toBeNull();
    fireEvent.click(
      screen.getByTestId(`${PROJECT_SENDER_STATUS_TEST_ID}-details-toggle`),
    );
    expect(
      within(
        screen.getByTestId(`${PROJECT_SENDER_STATUS_TEST_ID}-details`),
      ).getByText("535 5.7.8 Authentication credentials invalid", {
        exact: false,
      }),
    ).toBeInTheDocument();
  });
});

describe("where a failing config is put right", () => {
  test("the owners' email links to the same places on the page as its tables have", () => {
    expect(TWILIO_CONFIG_TABLE_ANCHOR).toBe(TWILIO_CONFIG_PLACE);
    expect(SMTP_CONFIG_TABLE_ANCHOR).toBe(CUSTOM_SMTP_CONFIGS_PLACE);
  });

  test.each([
    [
      SetupHealthCheck.ProjectTwilioConfigFailing,
      SetupHealthRecordKind.ProjectCallSMSConfig,
      SetupHealthFix.ProjectTwilioConfigs,
      TWILIO_CONFIG_PLACE,
      "Open Twilio Config",
    ],
    [
      SetupHealthCheck.ProjectSmtpConfigFailing,
      SetupHealthRecordKind.ProjectSmtpConfig,
      SetupHealthFix.ProjectSmtpConfigs,
      CUSTOM_SMTP_CONFIGS_PLACE,
      "Open Custom SMTP Configs",
    ],
  ])(
    "Setup Health's %s opens its table on Notification Settings",
    (
      check: SetupHealthCheck,
      kind: SetupHealthRecordKind,
      fix: SetupHealthFix,
      place: string,
      words: string,
    ) => {
      const finding: SetupHealthFinding = makeSetupHealthFinding({
        check: check,
        level: SetupHealthLevel.PagesWillNotArrive,
        record: {
          kind: kind,
          id: "12937000-0000-4000-8000-000000000001",
          name: "On-call",
        },
        fix: fix,
        words: "{{config}} fails.",
        values: { config: "On-call" },
      });

      const link: ReturnType<typeof getSetupHealthFixLink> =
        getSetupHealthFixLink({ finding: finding, translator: translator });

      expect(link!.route.toString()).toBe(
        `${RouteUtil.populateRouteParams(
          RouteMap[PageMap.SETTINGS_NOTIFICATION_SETTINGS] as Route,
        ).toString()}#${place}`,
      );
      expect(link!.text).toBe(words);
    },
  );
});
