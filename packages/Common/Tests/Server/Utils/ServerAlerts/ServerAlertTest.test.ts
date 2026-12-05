import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * THE OUTAGE NOTIFICATIONS CARD'S SEND TEST (#12787).
 *
 * A test goes through every way master admins chose, as an outage
 * notification goes, and says for each whether it took the message and,
 * when not, what the provider or the server said. The master admins' own
 * email is tried on the admin who pressed it alone. A way is tried whether
 * or not the server thinks it works - the test is how an admin finds out -
 * but a push the server has no way to send says why, and is not tried.
 * Every read and send is stood in for here.
 */

type Outcome = { took: boolean; said: string | null };

const findOneById: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn();
const push: Mock<(data: unknown) => Promise<Outcome>> = jest.fn();
const sms: Mock<(data: unknown) => Promise<Outcome>> = jest.fn();
const email: Mock<(data: unknown) => Promise<Outcome>> = jest.fn();
const pushStatus: { state: string; setUpProblem: string | null } = {
  state: "working",
  setUpProblem: null,
};
const flags: { billingEnabled: boolean } = { billingEnabled: false };

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = {
    ...actual,
    __esModule: true,
    Host: "oneuptime.acme.io",
  };

  Object.defineProperty(mocked, "IsBillingEnabled", {
    get: (): boolean => {
      return flags.billingEnabled;
    },
  });

  return mocked;
});

jest.mock("../../../../Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: (...args: Array<unknown>): Promise<unknown> => {
        return findOneById(...args);
      },
    },
  };
});

jest.mock("../../../../Server/Utils/ServerAlerts/ServerAlertSending", () => {
  return {
    __esModule: true,
    default: {
      push: (data: unknown): Promise<Outcome> => {
        return push(data);
      },
      sms: (data: unknown): Promise<Outcome> => {
        return sms(data);
      },
      email: (data: unknown): Promise<Outcome> => {
        return email(data);
      },
    },
  };
});

jest.mock("../../../../Server/Utils/ServerSending/ServerSendingStatus", () => {
  return {
    __esModule: true,
    default: {
      getStatusFrom: (): unknown => {
        return { channel: "push", ...pushStatus };
      },
    },
  };
});

import ServerAlertTest, {
  getServerAlertTestText,
  NO_OWN_EMAIL,
  NOT_A_NUMBER,
  PUSH_TURNED_OFF,
} from "../../../../Server/Utils/ServerAlerts/ServerAlertTest";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import Email from "../../../../Types/Email";
import Phone from "../../../../Types/Phone";
import { ServerAlertChannel } from "../../../../Types/ServerSending/ServerAlerts";
import { ServerAlertTestResult } from "../../../../Types/ServerSending/ServerAlertsAnswer";
import { ServerSendingState } from "../../../../Types/ServerSending/ServerSendingStatus";

const ADA: Email = new Email("ada@example.test");

function settings(values: Record<string, unknown>): void {
  findOneById.mockResolvedValue(
    Object.assign(new GlobalConfig(), values) as never,
  );
}

function channels(results: Array<ServerAlertTestResult>): Array<string> {
  return results.map((result: ServerAlertTestResult): string => {
    return result.channel;
  });
}

beforeEach(() => {
  flags.billingEnabled = false;
  pushStatus.state = ServerSendingState.Working;
  pushStatus.setUpProblem = null;
  findOneById.mockReset();
  settings({});

  for (const send of [push, sms, email]) {
    send.mockReset();
    send.mockResolvedValue({ took: true, said: null });
  }
});

describe("Send Test", () => {
  test("tries every way chosen, in the job's order, and says what each did", async () => {
    settings({
      serverAlertPhoneNumber: new Phone("+15550100"),
      adminNotificationEmail: new Email("ops@example.test"),
    });
    sms.mockResolvedValue({
      took: false,
      said: "Twilio error 21608: the number is unverified.",
    });

    const results: Array<ServerAlertTestResult> = await ServerAlertTest.send({
      requesterEmail: ADA,
    });

    expect(results).toEqual([
      { channel: ServerAlertChannel.Push, took: true, said: null },
      {
        channel: ServerAlertChannel.SMS,
        took: false,
        said: "Twilio error 21608: the number is unverified.",
      },
      { channel: ServerAlertChannel.Email, took: true, said: null },
      { channel: ServerAlertChannel.MasterAdmins, took: true, said: null },
    ]);

    const text: { title: string; body: string } =
      getServerAlertTestText("oneuptime.acme.io");

    expect(push).toHaveBeenCalledWith({
      title: text.title,
      body: text.body,
      tag: "server-alert-test",
    });
    expect(String((sms.mock.calls[0]![0] as { to: Phone }).to)).toBe(
      "+15550100",
    );
    // The Admin Notification Email, and the admin who pressed it - nobody else.
    expect(
      email.mock.calls.map((call: Array<unknown>): string => {
        return String((call[0] as { to: Email }).to);
      }),
    ).toEqual(["ops@example.test", "ada@example.test"]);
  });

  test("a new server: push to devices, and the admin's own email", async () => {
    push.mockResolvedValue({
      took: false,
      said: "No master admin has a device push reaches: sign in to the OneUptime app as a master admin.",
    });

    const results: Array<ServerAlertTestResult> = await ServerAlertTest.send({
      requesterEmail: ADA,
    });

    expect(channels(results)).toEqual([
      ServerAlertChannel.Push,
      ServerAlertChannel.MasterAdmins,
    ]);
    expect(results[0]).toMatchObject({ took: false });
    expect(sms).not.toHaveBeenCalled();
  });

  test("push the server cannot send says why, and is not tried", async () => {
    pushStatus.state = ServerSendingState.NotSetUp;

    expect((await ServerAlertTest.send({ requesterEmail: ADA }))[0]).toEqual({
      channel: ServerAlertChannel.Push,
      took: false,
      said: PUSH_TURNED_OFF,
    });

    pushStatus.setUpProblem = "Push notifications need VAPID keys.";

    expect((await ServerAlertTest.send({ requesterEmail: ADA }))[0]!.said).toBe(
      "Push notifications need VAPID keys.",
    );
    expect(push).not.toHaveBeenCalled();
  });

  test("a number that is not one, and an admin with no address, say so", async () => {
    settings({
      serverAlertPhoneNumber: "not a number",
      isServerAlertPushOn: false,
    });

    expect(await ServerAlertTest.send({ requesterEmail: null })).toEqual([
      { channel: ServerAlertChannel.SMS, took: false, said: NOT_A_NUMBER },
      {
        channel: ServerAlertChannel.MasterAdmins,
        took: false,
        said: NO_OWN_EMAIL,
      },
    ]);
    expect(sms).not.toHaveBeenCalled();
    expect(email).not.toHaveBeenCalled();
  });

  test("OneUptime Cloud with nothing chosen tries nothing", async () => {
    flags.billingEnabled = true;

    expect(await ServerAlertTest.send({ requesterEmail: ADA })).toEqual([]);
    expect(push).not.toHaveBeenCalled();
    expect(email).not.toHaveBeenCalled();
  });
});
