import {
  clearEnvironmentConfigWarnings,
  EnvironmentConfigWarning,
  getEnvironmentConfigWarnings,
  parseIntEnvVar,
} from "../../../Server/EnvironmentConfig";
import {
  parseBooleanEnvVar,
  parseEnumEnvVar,
  parseNumberEnvVar,
} from "../../../Server/Utils/EnvParse";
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
 * The shared parsers a setting is read with (#12876): a value they cannot
 * read keeps the default, is said once in the log, and joins the list the
 * Health page's Environment configuration reads (getEnvironmentConfigWarnings),
 * beside what parseIntEnvVar refuses.
 */

let warnSpy: SpyInstance<typeof console.warn>;

beforeEach(() => {
  clearEnvironmentConfigWarnings();
  warnSpy = jest.spyOn(console, "warn").mockImplementation((): void => {});
});

afterEach(() => {
  clearEnvironmentConfigWarnings();
  warnSpy.mockRestore();
});

function warnedSettings(): Array<string> {
  return getEnvironmentConfigWarnings().map(
    (warning: EnvironmentConfigWarning): string => {
      return `${warning.envVar}=${warning.rawValue}`;
    },
  );
}

describe("parseBooleanEnvVar", () => {
  test.each([
    ["true", true],
    ["TRUE", true],
    ["True", true],
    [" true ", true],
    ["false", false],
    ["FALSE", false],
    ["False", false],
  ])("reads %p as %p, without a word", (value: string, expected: boolean) => {
    expect(
      parseBooleanEnvVar("DISABLE_INSTANCE_CHECK_IN", !expected, {
        env: { DISABLE_INSTANCE_CHECK_IN: value },
      }),
    ).toBe(expected);
    expect(getEnvironmentConfigWarnings()).toEqual([]);
    expect(warnSpy).not.toHaveBeenCalled();
  });

  test("unset or blank is the default, without a word", () => {
    expect(
      parseBooleanEnvVar("RUN_DATABASE_MIGRATIONS_ON_BOOT", true, { env: {} }),
    ).toBe(true);
    expect(
      parseBooleanEnvVar("CAPTCHA_ENABLED", false, {
        env: { CAPTCHA_ENABLED: "  " },
      }),
    ).toBe(false);
    expect(getEnvironmentConfigWarnings()).toEqual([]);
  });

  test.each(["1", "0", "yes", "on", "enabled"])(
    "keeps the default for %p, and says how to write it",
    (value: string) => {
      expect(
        parseBooleanEnvVar("DISABLE_INSTANCE_CHECK_IN", false, {
          env: { DISABLE_INSTANCE_CHECK_IN: value },
        }),
      ).toBe(false);

      expect(getEnvironmentConfigWarnings()).toEqual([
        {
          envVar: "DISABLE_INSTANCE_CHECK_IN",
          rawValue: value,
          fallbackValue: false,
          reason: "expected true or false",
          message: `Invalid environment variable DISABLE_INSTANCE_CHECK_IN="${value}" (expected true or false). Falling back to default false. Set DISABLE_INSTANCE_CHECK_IN=true or DISABLE_INSTANCE_CHECK_IN=false.`,
        },
      ]);
      expect(warnSpy).toHaveBeenCalledTimes(1);
      expect(String(warnSpy.mock.calls[0]?.[0])).toContain(
        'DISABLE_INSTANCE_CHECK_IN="' + value + '"',
      );
    },
  );

  test("a setting read again with the same value is kept and said once", () => {
    for (let read: number = 0; read < 3; read++) {
      parseBooleanEnvVar("GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY", false, {
        env: { GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY: "yes" },
      });
    }

    expect(warnedSettings()).toEqual([
      "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY=yes",
    ]);
    expect(warnSpy).toHaveBeenCalledTimes(1);
  });

  test("isExact takes only true and false as written, as the ingress reads PROVISION_SSL", () => {
    const read: (value: string) => boolean = (value: string): boolean => {
      return parseBooleanEnvVar("PROVISION_SSL", false, {
        env: { PROVISION_SSL: value },
        isExact: true,
      });
    };

    expect(read("true")).toBe(true);
    expect(read("false")).toBe(false);
    expect(read("TRUE")).toBe(false);
    expect(read("true ")).toBe(false);

    expect(warnedSettings()).toEqual([
      "PROVISION_SSL=TRUE",
      "PROVISION_SSL=true ",
    ]);
    expect(getEnvironmentConfigWarnings()[0]?.reason).toBe(
      "expected true or false, exactly as written",
    );
  });
});

describe("parseEnumEnvVar", () => {
  test("takes one of the values in any case, and hands it back as the values write it", () => {
    expect(
      parseEnumEnvVar("INBOUND_EMAIL_PROVIDER", ["SendGrid"], "SendGrid", {
        env: { INBOUND_EMAIL_PROVIDER: " sendgrid " },
      }),
    ).toBe("SendGrid");
    expect(
      parseEnumEnvVar("VALKEY_IP_FAMILY", ["4", "6", "0"], "4", {
        env: { VALKEY_IP_FAMILY: "6" },
      }),
    ).toBe("6");
    expect(getEnvironmentConfigWarnings()).toEqual([]);
  });

  test("keeps the default for anything else, naming the values it takes", () => {
    expect(
      parseEnumEnvVar("VALKEY_IP_FAMILY", ["4", "6", "0"], "4", {
        env: { VALKEY_IP_FAMILY: "ipv6" },
      }),
    ).toBe("4");

    expect(getEnvironmentConfigWarnings()).toEqual([
      expect.objectContaining({
        envVar: "VALKEY_IP_FAMILY",
        rawValue: "ipv6",
        fallbackValue: "4",
        reason: "expected 4, 6 or 0",
      }),
    ]);
  });

  test("isExact takes the values only as written, as the frontends read HTTP_PROTOCOL", () => {
    const read: (value: string) => string = (value: string): string => {
      return parseEnumEnvVar("HTTP_PROTOCOL", ["http", "https"], "http", {
        env: { HTTP_PROTOCOL: value },
        isExact: true,
      });
    };

    expect(read("https")).toBe("https");
    expect(read("HTTPS")).toBe("http");

    expect(getEnvironmentConfigWarnings()).toEqual([
      expect.objectContaining({
        envVar: "HTTP_PROTOCOL",
        rawValue: "HTTPS",
        fallbackValue: "http",
        reason: "expected http or https, exactly as written",
      }),
    ]);
  });
});

describe("parseNumberEnvVar", () => {
  test("reads a number written as one", () => {
    const read: (value: string) => number = (value: string): number => {
      return parseNumberEnvVar("AVERAGE_LOG_ROW_SIZE_IN_BYTES", 1024, {
        env: { AVERAGE_LOG_ROW_SIZE_IN_BYTES: value },
        min: 0,
        isMinExcluded: true,
      });
    };

    expect(read("2048")).toBe(2048);
    expect(read(" 1.5 ")).toBe(1.5);
    expect(read("1e3")).toBe(1000);
    expect(getEnvironmentConfigWarnings()).toEqual([]);
  });

  test("keeps the default for what is not a number, rather than reading 15m as 15", () => {
    expect(
      parseNumberEnvVar("AVERAGE_LOG_ROW_SIZE_IN_BYTES", 1024, {
        env: { AVERAGE_LOG_ROW_SIZE_IN_BYTES: "15m" },
        min: 0,
        isMinExcluded: true,
      }),
    ).toBe(1024);
    expect(
      parseNumberEnvVar("VALKEY_DB", 0, {
        env: { VALKEY_DB: "two" },
        min: 0,
        isInteger: true,
      }),
    ).toBe(0);
    expect(
      parseNumberEnvVar("VALKEY_DB", 0, {
        env: { VALKEY_DB: "1.5" },
        min: 0,
        isInteger: true,
      }),
    ).toBe(0);

    expect(
      getEnvironmentConfigWarnings().map(
        (warning: EnvironmentConfigWarning): string => {
          return `${warning.envVar}=${warning.rawValue}: ${warning.reason}`;
        },
      ),
    ).toEqual([
      "AVERAGE_LOG_ROW_SIZE_IN_BYTES=15m: expected a number",
      "VALKEY_DB=two: expected a whole number",
      "VALKEY_DB=1.5: expected a whole number",
    ]);
  });

  test("keeps the default for a number out of range", () => {
    expect(
      parseNumberEnvVar("AVERAGE_LOG_ROW_SIZE_IN_BYTES", 1024, {
        env: { AVERAGE_LOG_ROW_SIZE_IN_BYTES: "0" },
        min: 0,
        isMinExcluded: true,
      }),
    ).toBe(1024);
    expect(
      parseNumberEnvVar("CLAMAV_PORT", 3310, {
        env: { CLAMAV_PORT: "70000" },
        min: 1,
        max: 65535,
        isInteger: true,
      }),
    ).toBe(3310);
    expect(
      parseNumberEnvVar("TRUSTED_PROXY_HOPS", 1, {
        env: { TRUSTED_PROXY_HOPS: "0" },
        min: 0,
        isInteger: true,
      }),
    ).toBe(0);

    expect(
      getEnvironmentConfigWarnings().map(
        (warning: EnvironmentConfigWarning): string => {
          return `${warning.envVar}: ${warning.reason}`;
        },
      ),
    ).toEqual([
      "AVERAGE_LOG_ROW_SIZE_IN_BYTES: must be more than 0",
      "CLAMAV_PORT: must be at most 65535",
    ]);
  });
});

describe("one list for the Health page", () => {
  test("parseIntEnvVar's warnings and the parsers' are kept together, each once", () => {
    parseIntEnvVar("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW", 150, {
      env: { IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW: "15m" },
    });
    parseIntEnvVar("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW", 150, {
      env: { IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW: "15m" },
    });
    parseBooleanEnvVar("DISABLE_INSTANCE_CHECK_IN", false, {
      env: { DISABLE_INSTANCE_CHECK_IN: "1" },
    });

    expect(warnedSettings()).toEqual([
      "IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=15m",
      "DISABLE_INSTANCE_CHECK_IN=1",
    ]);
  });

  test("recordWarning: false says it in the log, and keeps nothing", () => {
    parseBooleanEnvVar("DISABLE_INSTANCE_CHECK_IN", false, {
      env: { DISABLE_INSTANCE_CHECK_IN: "1" },
      recordWarning: false,
    });

    expect(getEnvironmentConfigWarnings()).toEqual([]);
    expect(warnSpy).toHaveBeenCalledTimes(1);
  });
});
