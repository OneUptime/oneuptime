import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import EnterpriseEdition from "../../../Server/Enterprise/EnterpriseEdition";
import EnterpriseFeature from "../../../Server/Enterprise/EnterpriseFeature";
import GlobalConfigAPI from "../../../Server/API/GlobalConfigAPI";
import HelpAndSupportServerSettings from "../../../Server/Utils/HelpAndSupport/HelpAndSupportServerSettings";
import {
  DEFAULT_INVITE_MESSAGE,
  DEFAULT_NO_PROJECT_MESSAGE,
  HELP_AND_SUPPORT_LINKS_ROUTE,
  HELP_AND_SUPPORT_SETTINGS_ROUTE,
  HelpAndSupportSettings,
  HelpChoice,
  HelpItem,
  getDefaultHelpAndSupportSettings,
} from "../../../Types/HelpAndSupport/HelpAndSupport";
import FakeEnterpriseModule, {
  EditionStateCase,
  createEditionStateCases,
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "./FakeEnterpriseModule";
import { setTestBillingEnabled } from "./TestBillingFlag";

jest.mock("../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("./TestBillingFlag") = jest.requireActual(
    "./TestBillingFlag",
  ) as typeof import("./TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/*
 * HELP AND SUPPORT CUSTOMISATION ON THE CORE BOUNDARY (#13014).
 *
 * Customising help and support links, feedback destinations, mobile app
 * prompts and sign-in messages lives in ee/Server/HelpAndSupport/ and is
 * governed by EnterpriseFeature.HelpAndSupport:
 *
 *   - Community Edition (no enterprise module): GlobalConfigAPI registers
 *     none of the /global-config/help-and-support* routes; every read
 *     answers OneUptime's defaults; configuration seeding is a no-op.
 *   - Enterprise Edition, valid / trial / grace / Cloud / unknown license:
 *     core receives the enterprise module's sanitized settings and delegates
 *     forgetting and seeding to it.
 *   - Enterprise Edition, lapsed license or license without HelpAndSupport:
 *     reads revert immediately to OneUptime's defaults and seeding is skipped.
 */

const CUSTOM_SETTINGS: HelpAndSupportSettings = {
  ...getDefaultHelpAndSupportSettings(),
  [HelpItem.SupportEmail]: {
    choice: HelpChoice.Email,
    value: "it-help@acme.example",
  },
  [HelpItem.Chat]: {
    choice: HelpChoice.Link,
    value: "https://acme.slack.com/archives/C024BE91L",
  },
  [HelpItem.RequestDemo]: {
    choice: HelpChoice.Hidden,
    value: null,
  },
  [HelpItem.InviteMessage]: {
    choice: HelpChoice.Text,
    value: "Ask the IT service desk: it-help@acme.example",
  },
};

beforeEach(() => {
  setTestBillingEnabled(false);
  uninstallEnterpriseModule();
});

afterEach(() => {
  uninstallEnterpriseModule();
  setTestBillingEnabled(false);
  jest.restoreAllMocks();
});

describe("EnterpriseEdition.getHelpAndSupportSettings across every edition and license state", () => {
  const cases: Array<EditionStateCase> = createEditionStateCases();

  test.each(cases)(
    "$label",
    async (stateCase: EditionStateCase) => {
      const fake: FakeEnterpriseModule | null = stateCase.apply();

      if (fake) {
        fake.helpAndSupportSettings = CUSTOM_SETTINGS;
      }

      const settings: HelpAndSupportSettings =
        await EnterpriseEdition.getHelpAndSupportSettings();

      if (stateCase.isActive) {
        expect(settings).toEqual(CUSTOM_SETTINGS);
        expect(fake?.helpAndSupportSettingsReads).toBe(1);
      } else {
        expect(settings).toEqual(getDefaultHelpAndSupportSettings());
        expect(fake?.helpAndSupportSettingsReads ?? 0).toBe(0);
      }
    },
  );

  test("sanitizes unsafe values returned by the enterprise module", async () => {
    const unsafe: HelpAndSupportSettings = {
      ...getDefaultHelpAndSupportSettings(),
      [HelpItem.SupportEmail]: {
        choice: HelpChoice.Email,
        value: "IT-Help@Acme.Example",
      },
      [HelpItem.Chat]: {
        choice: HelpChoice.Link,
        value: "javascript:alert(1)",
      },
    };

    installFakeEnterpriseModule({ helpAndSupportSettings: unsafe });

    const settings: HelpAndSupportSettings =
      await EnterpriseEdition.getHelpAndSupportSettings();

    expect(settings[HelpItem.SupportEmail]).toEqual({
      choice: HelpChoice.Email,
      value: "it-help@acme.example",
    });
    expect(settings[HelpItem.Chat]).toEqual({
      choice: HelpChoice.Default,
      value: null,
    });
  });

  test("falls back to OneUptime defaults when the enterprise module throws or returns null", async () => {
    const fake: FakeEnterpriseModule = installFakeEnterpriseModule({
      helpAndSupportSettings: null,
    });

    expect(await EnterpriseEdition.getHelpAndSupportSettings()).toEqual(
      getDefaultHelpAndSupportSettings(),
    );

    fake.helpAndSupportSettingsError = new Error("database unavailable");

    expect(await EnterpriseEdition.getHelpAndSupportSettings()).toEqual(
      getDefaultHelpAndSupportSettings(),
    );
  });

  test("falls back to defaults when the enterprise module omits the optional hook", async () => {
    const fake: FakeEnterpriseModule = installFakeEnterpriseModule({
      helpAndSupportSettings: CUSTOM_SETTINGS,
    });

    (fake as unknown as Record<string, unknown>)["getHelpAndSupportSettings"] =
      undefined;

    expect(await EnterpriseEdition.getHelpAndSupportSettings()).toEqual(
      getDefaultHelpAndSupportSettings(),
    );
  });
});

describe("HelpAndSupportServerSettings core facade", () => {
  test("on Community Edition, answers OneUptime defaults everywhere", async () => {
    uninstallEnterpriseModule();

    expect(await HelpAndSupportServerSettings.getSettings()).toEqual(
      getDefaultHelpAndSupportSettings(),
    );
    expect(await HelpAndSupportServerSettings.getOwnSupportEmail()).toBeNull();
    expect(await HelpAndSupportServerSettings.getInviteMessage()).toBe(
      DEFAULT_INVITE_MESSAGE,
    );
    expect(await HelpAndSupportServerSettings.getNoProjectMessage()).toBe(
      DEFAULT_NO_PROJECT_MESSAGE,
    );
    // Calling forget() on Community Edition is a safe no-op.
    expect(() => {
      HelpAndSupportServerSettings.forget();
    }).not.toThrow();
  });

  test("on Enterprise Edition with an active license, returns custom support email and invite messages and forwards forget()", async () => {
    const fake: FakeEnterpriseModule = installFakeEnterpriseModule({
      helpAndSupportSettings: CUSTOM_SETTINGS,
    });

    expect(await HelpAndSupportServerSettings.getOwnSupportEmail()).toBe(
      "it-help@acme.example",
    );
    expect(await HelpAndSupportServerSettings.getInviteMessage()).toBe(
      "Ask the IT service desk: it-help@acme.example",
    );
    expect(await HelpAndSupportServerSettings.getNoProjectMessage()).toBe(
      "Ask the IT service desk: it-help@acme.example",
    );

    HelpAndSupportServerSettings.forget();
    expect(fake.forgetHelpAndSupportSettingsCount).toBe(1);
  });
});

describe("EnterpriseEdition.seedHelpAndSupportFromConfiguration", () => {
  const cases: Array<EditionStateCase> = createEditionStateCases();

  test.each(cases)(
    "$label",
    async (stateCase: EditionStateCase) => {
      const fake: FakeEnterpriseModule | null = stateCase.apply();

      await EnterpriseEdition.seedHelpAndSupportFromConfiguration();

      if (stateCase.isActive) {
        expect(fake?.seedHelpAndSupportCount).toBe(1);
      } else {
        expect(fake?.seedHelpAndSupportCount ?? 0).toBe(0);
      }
    },
  );

  test("never throws if seeding fails", async () => {
    const fake: FakeEnterpriseModule = installFakeEnterpriseModule();
    fake.seedHelpAndSupportError = new Error("connection refused");

    await expect(
      EnterpriseEdition.seedHelpAndSupportFromConfiguration(),
    ).resolves.toBeUndefined();
  });
});

describe("Community GlobalConfigAPI registers no Help and Support routes", () => {
  test("neither /global-config/help-and-support nor /global-config/help-and-support/links exists on GlobalConfigAPI", () => {
    const api: GlobalConfigAPI = new GlobalConfigAPI();
    const stack: Array<{ route?: { path?: string } }> = (
      api.getRouter() as unknown as {
        stack: Array<{ route?: { path?: string } }>;
      }
    ).stack;

    const paths: Array<string> = stack
      .map((layer: { route?: { path?: string } }): string | undefined => {
        return layer.route?.path;
      })
      .filter((routePath: string | undefined): routePath is string => {
        return typeof routePath === "string";
      });

    expect(paths).not.toContain(HELP_AND_SUPPORT_SETTINGS_ROUTE);
    expect(paths).not.toContain(HELP_AND_SUPPORT_LINKS_ROUTE);
    expect(
      EnterpriseEdition.getFeatureName(EnterpriseFeature.HelpAndSupport),
    ).toBe("help and support settings");
  });
});
