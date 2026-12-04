import FirstAdminFromConfiguration, {
  DEFAULT_FIRST_ADMIN_NAME,
  FIRST_ADMIN_EMAIL_SETTING,
  FIRST_ADMIN_NAME_SETTING,
  FIRST_ADMIN_PASSWORD_SETTING,
  FirstAdminOutcome,
} from "../../../../Server/Utils/FirstAdmin/FirstAdminFromConfiguration";
import { SETUP_TOKEN_SETTING } from "../../../../Server/Utils/FirstAdmin/FirstAdminSetupToken";
import UserService from "../../../../Server/Services/UserService";
import logger from "../../../../Server/Utils/Logger";
import TokenSigningKey from "../../../../Server/Utils/TokenSigningKey";
import User from "../../../../Models/DatabaseModels/User";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * The first admin account of a self-hosted server from its configuration
 * (#1358, #12837): ONEUPTIME_FIRST_ADMIN_EMAIL and
 * ONEUPTIME_FIRST_ADMIN_PASSWORD, or firstAdmin in the Helm chart. Each start
 * (the CreateFirstAdminFromConfiguration startup migration) creates it while
 * the server has no account, through UserService.createFirstAdmin, whose
 * election UserServiceFirstMasterAdminElection.test.ts holds. Without them,
 * or with settings that cannot create it, the start writes the setup link to
 * the log instead. The password is never written to the log.
 */

/*
 * Whether the server is OneUptime Cloud, read each time IsBillingEnabled is:
 * kept on globalThis because the modules read it as they load, before this
 * file's own constants exist.
 */
const BILLING_FLAG: string = "__firstAdminTestIsBillingEnabled";

const setBillingEnabled: (value: boolean) => void = (value: boolean): void => {
  (globalThis as Record<string, unknown>)[BILLING_FLAG] = value;
};

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    get IsBillingEnabled(): boolean {
      return (
        (globalThis as Record<string, unknown>)[
          "__firstAdminTestIsBillingEnabled"
        ] === true
      );
    },
  };
});

const PASSWORD: string = "correct horse battery staple";

const ENVIRONMENT_NAMES: Array<string> = [
  FIRST_ADMIN_EMAIL_SETTING,
  FIRST_ADMIN_PASSWORD_SETTING,
  FIRST_ADMIN_NAME_SETTING,
  SETUP_TOKEN_SETTING,
  "HOST",
  "HTTP_PROTOCOL",
];

let environmentBefore: Record<string, string | undefined> = {};
let isAwaiting: SpyInstance<typeof UserService.isAwaitingFirstAccount>;
let createFirstAdmin: SpyInstance<typeof UserService.createFirstAdmin>;
let logged: Array<string>;

beforeEach(() => {
  environmentBefore = {};

  for (const name of ENVIRONMENT_NAMES) {
    environmentBefore[name] = process.env[name];
    delete process.env[name];
  }

  process.env[SETUP_TOKEN_SETTING] = "the-servers-setup-token";
  process.env["HOST"] = "oneuptime.example.com";
  process.env["HTTP_PROTOCOL"] = "https";
  setBillingEnabled(false);
  logged = [];

  isAwaiting = jest
    .spyOn(UserService, "isAwaitingFirstAccount")
    .mockResolvedValue(true);
  createFirstAdmin = jest
    .spyOn(UserService, "createFirstAdmin")
    .mockImplementation(async (data: { user: User }): Promise<User> => {
      return data.user;
    });

  const lines: Array<string> = logged;

  for (const level of ["info", "error", "warn", "debug"] as const) {
    jest
      .spyOn(logger, level)
      .mockImplementation((...args: Array<unknown>): void => {
        lines.push(`${level}: ${String(args[0])}`);
      });
  }
});

afterEach(() => {
  for (const name of ENVIRONMENT_NAMES) {
    if (environmentBefore[name] === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = environmentBefore[name];
    }
  }

  jest.restoreAllMocks();
});

const SETUP_LINK_LINE: string =
  "info: Create the admin account at https://oneuptime.example.com/accounts/register?setup=the-servers-setup-token - this OneUptime server has no accounts yet, and only a link that holds its setup token can create the first one, which becomes its admin.";

describe("a server waiting for its first account", () => {
  test("with the email and password set, creates the admin from them and says where to sign in", async () => {
    process.env[FIRST_ADMIN_EMAIL_SETTING] = " Admin@Example.com ";
    process.env[FIRST_ADMIN_PASSWORD_SETTING] = PASSWORD;
    process.env[FIRST_ADMIN_NAME_SETTING] = "Ada Lovelace";

    await expect(FirstAdminFromConfiguration.run()).resolves.toBe(
      FirstAdminOutcome.Created,
    );

    const user: User = createFirstAdmin.mock.calls[0]![0].user;

    expect(user.email?.toString()).toBe("admin@example.com");
    expect(user.name?.toString()).toBe("Ada Lovelace");
    expect(user.password?.toString()).toBe(PASSWORD);
    expect(logged).toContain(
      `info: Created the admin account admin@example.com from ${FIRST_ADMIN_EMAIL_SETTING}. Sign in at https://oneuptime.example.com/accounts with the password in ${FIRST_ADMIN_PASSWORD_SETTING}.`,
    );
    // The link is for a server that still waits.
    expect(logged).not.toContain(SETUP_LINK_LINE);
  });

  test("the name is optional", async () => {
    process.env[FIRST_ADMIN_EMAIL_SETTING] = "admin@example.com";
    process.env[FIRST_ADMIN_PASSWORD_SETTING] = PASSWORD;

    await FirstAdminFromConfiguration.run();

    expect(createFirstAdmin.mock.calls[0]![0].user.name?.toString()).toBe(
      DEFAULT_FIRST_ADMIN_NAME,
    );
  });

  test("with nothing set, writes the setup link to the log", async () => {
    await expect(FirstAdminFromConfiguration.run()).resolves.toBe(
      FirstAdminOutcome.NotConfigured,
    );

    expect(createFirstAdmin).not.toHaveBeenCalled();
    expect(logged).toEqual([SETUP_LINK_LINE]);
  });

  test("a process that does not know the setup token writes no link that would not work", async () => {
    delete process.env[SETUP_TOKEN_SETTING];

    jest
      .spyOn(TokenSigningKey, "isEncryptionSecretUsed")
      .mockReturnValue(false);
    jest
      .spyOn(TokenSigningKey, "isInstallationKeyLoaded")
      .mockReturnValue(false);

    await FirstAdminFromConfiguration.run();

    expect(
      logged.filter((line: string): boolean => {
        return line.startsWith("info:");
      }),
    ).toEqual([]);
  });

  test.each([
    [
      "an email without a password",
      { email: "admin@example.com" },
      `${FIRST_ADMIN_EMAIL_SETTING} is set, but ${FIRST_ADMIN_PASSWORD_SETTING} is not`,
    ],
    [
      "a password without an email",
      { password: PASSWORD },
      `${FIRST_ADMIN_PASSWORD_SETTING} is set, but ${FIRST_ADMIN_EMAIL_SETTING} is not`,
    ],
    [
      "an email that is not one",
      { email: "admin", password: PASSWORD },
      `${FIRST_ADMIN_EMAIL_SETTING} is not an email address`,
    ],
    [
      "a password the password rule refuses",
      { email: "admin@example.com", password: "short" },
      `${FIRST_ADMIN_PASSWORD_SETTING} does not meet OneUptime's password rule`,
    ],
  ])(
    "with %s, creates nothing, says what to fix, and writes the setup link",
    async (
      _name: string,
      settings: { email?: string; password?: string },
      problem: string,
    ) => {
      if (settings.email) {
        process.env[FIRST_ADMIN_EMAIL_SETTING] = settings.email;
      }

      if (settings.password) {
        process.env[FIRST_ADMIN_PASSWORD_SETTING] = settings.password;
      }

      await expect(FirstAdminFromConfiguration.run()).resolves.toBe(
        FirstAdminOutcome.NotCreated,
      );

      expect(createFirstAdmin).not.toHaveBeenCalled();
      expect(logged[0]).toContain(`error: ${problem}`);
      expect(logged[0]).toMatch(/restart OneUptime\.$/);
      expect(logged).toContain(SETUP_LINK_LINE);

      for (const line of logged) {
        if (settings.password) {
          expect(line).not.toContain(settings.password);
        }
      }
    },
  );

  test("a create that fails is said, without the password, and the setup link still works", async () => {
    process.env[FIRST_ADMIN_EMAIL_SETTING] = "admin@example.com";
    process.env[FIRST_ADMIN_PASSWORD_SETTING] = PASSWORD;
    createFirstAdmin.mockRejectedValue(new Error("database is down"));

    await expect(FirstAdminFromConfiguration.run()).resolves.toBe(
      FirstAdminOutcome.NotCreated,
    );

    expect(logged[0]).toBe(
      `error: OneUptime could not create the admin account admin@example.com from ${FIRST_ADMIN_EMAIL_SETTING}. It tries again at its next start.`,
    );
    expect(logged).toContain(SETUP_LINK_LINE);

    for (const line of logged) {
      expect(line).not.toContain(PASSWORD);
    }
  });

  test("another start that created it first leaves nothing to do", async () => {
    process.env[FIRST_ADMIN_EMAIL_SETTING] = "admin@example.com";
    process.env[FIRST_ADMIN_PASSWORD_SETTING] = PASSWORD;
    createFirstAdmin.mockResolvedValue(null);

    await expect(FirstAdminFromConfiguration.run()).resolves.toBe(
      FirstAdminOutcome.HasAccount,
    );

    expect(logged).toEqual([]);
  });
});

describe("a server that has an account", () => {
  test("does nothing, whatever is set, and writes no link", async () => {
    isAwaiting.mockResolvedValue(false);
    process.env[FIRST_ADMIN_EMAIL_SETTING] = "admin@example.com";
    process.env[FIRST_ADMIN_PASSWORD_SETTING] = PASSWORD;

    await expect(FirstAdminFromConfiguration.run()).resolves.toBe(
      FirstAdminOutcome.HasAccount,
    );

    expect(createFirstAdmin).not.toHaveBeenCalled();
    expect(logged).toEqual([]);
  });
});

describe("OneUptime Cloud", () => {
  test("has no first account: asks nothing, and creates nothing", async () => {
    setBillingEnabled(true);
    process.env[FIRST_ADMIN_EMAIL_SETTING] = "admin@example.com";
    process.env[FIRST_ADMIN_PASSWORD_SETTING] = PASSWORD;

    await expect(FirstAdminFromConfiguration.run()).resolves.toBe(
      FirstAdminOutcome.NotSelfHosted,
    );

    expect(isAwaiting).not.toHaveBeenCalled();
    expect(createFirstAdmin).not.toHaveBeenCalled();
  });
});
