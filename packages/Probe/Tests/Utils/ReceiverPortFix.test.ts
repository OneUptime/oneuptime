import ReceiverPortFix from "../../Utils/ReceiverPortFix";
import {
  afterAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A RECEIVER THAT COULD NOT OPEN ITS PORT NAMES THE SETTING THAT MOVES IT,
 * WHERE THE PERSON SETS IT (#12979).
 *
 * Docker Compose runs the bundled probes on the server's own network, with
 * PROBE_CONFIG_ENV_PREFIX, and docker-compose.base.yml hands each the
 * receiver settings of config.env under that prefix. So a probe-1 whose
 * syslog port another program holds says to set
 * GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT in config.env: the
 * PROBE_SYSLOG_RECEIVER_PORT it used to name does nothing there. Any other
 * probe keeps naming its own variables.
 */

type SyslogReceiverModule = {
  default: { portFixInConfigEnv: () => string | null };
};
type NetFlowReceiverModule = {
  default: { portFixInConfigEnv: (port: number) => string | null };
};

const ENVIRONMENT_KEYS: Array<string> = [
  "ONEUPTIME_URL",
  "PROBE_KEY",
  "PROBE_CONFIG_ENV_PREFIX",
  "PROBE_IPFIX_RECEIVER_PORT",
];

const ORIGINAL_ENVIRONMENT: Record<string, string | undefined> =
  Object.fromEntries(
    ENVIRONMENT_KEYS.map((key: string): [string, string | undefined] => {
      return [key, process.env[key]];
    }),
  );

function load<T>(modulePath: string): T {
  let loaded: T | undefined;

  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    loaded = require(modulePath) as T;
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });

  if (!loaded) {
    throw new Error(`${modulePath} did not load`);
  }

  return loaded;
}

beforeEach(() => {
  process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
  process.env["PROBE_KEY"] = "test-probe-key";
  delete process.env["PROBE_CONFIG_ENV_PREFIX"];
  delete process.env["PROBE_IPFIX_RECEIVER_PORT"];
});

afterAll(() => {
  for (const key of ENVIRONMENT_KEYS) {
    if (ORIGINAL_ENVIRONMENT[key] === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = ORIGINAL_ENVIRONMENT[key];
    }
  }
});

describe("ReceiverPortFix.inConfigEnv", () => {
  test("names a Compose probe's own settings in config.env, and npm start", () => {
    const fix: string | null = ReceiverPortFix.inConfigEnv({
      configEnvPrefix: "GLOBAL_PROBE_1",
      portSettings: ["SYSLOG_RECEIVER_PORT"],
      enabledSetting: "SYSLOG_RECEIVER_ENABLED",
      receiver: "syslog receiver",
    });

    expect(fix).toBe(
      "Fix: set GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT in config.env to a free port above 1024, or GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED=false to turn the syslog receiver off, then run npm start.",
    );
  });

  test("says 0 closes a flow port, and names every setting of a shared one", () => {
    const fix: string | null = ReceiverPortFix.inConfigEnv({
      configEnvPrefix: "GLOBAL_PROBE_2",
      portSettings: ["NETFLOW_RECEIVER_PORT", "IPFIX_RECEIVER_PORT"],
      enabledSetting: "NETFLOW_RECEIVER_ENABLED",
      receiver: "flow collector",
      zeroClosesIt: true,
    });

    expect(fix).toContain(
      "set GLOBAL_PROBE_2_NETFLOW_RECEIVER_PORT or GLOBAL_PROBE_2_IPFIX_RECEIVER_PORT in config.env",
    );
    expect(fix).toContain("or to 0 to close it");
    expect(fix).toContain("GLOBAL_PROBE_2_NETFLOW_RECEIVER_ENABLED=false");
    expect(fix).not.toMatch(/(?<![\w])PROBE_NETFLOW/);
  });

  test("is null for a probe Docker Compose does not run", () => {
    expect(
      ReceiverPortFix.inConfigEnv({
        configEnvPrefix: null,
        portSettings: ["SNMP_TRAP_RECEIVER_PORT"],
        enabledSetting: "SNMP_TRAP_RECEIVER_ENABLED",
        receiver: "SNMP trap receiver",
      }),
    ).toBeNull();
  });
});

describe("ReceiverPortFix.flowPortSettingsOf", () => {
  const DEFAULTS: {
    netFlowPort: number;
    ipfixPort: number;
    sFlowPort: number;
  } = { netFlowPort: 2055, ipfixPort: 4739, sFlowPort: 6343 };

  test("names the setting of the port that failed", () => {
    expect(ReceiverPortFix.flowPortSettingsOf(2055, DEFAULTS)).toEqual([
      "NETFLOW_RECEIVER_PORT",
    ]);
    expect(ReceiverPortFix.flowPortSettingsOf(4739, DEFAULTS)).toEqual([
      "IPFIX_RECEIVER_PORT",
    ]);
    expect(ReceiverPortFix.flowPortSettingsOf(6343, DEFAULTS)).toEqual([
      "SFLOW_RECEIVER_PORT",
    ]);
  });

  test("names both settings of a port two share, and all three of one none has", () => {
    expect(
      ReceiverPortFix.flowPortSettingsOf(9995, {
        netFlowPort: 9995,
        ipfixPort: 9995,
        sFlowPort: 6343,
      }),
    ).toEqual(["NETFLOW_RECEIVER_PORT", "IPFIX_RECEIVER_PORT"]);
    expect(ReceiverPortFix.flowPortSettingsOf(1, DEFAULTS)).toEqual([
      "NETFLOW_RECEIVER_PORT",
      "IPFIX_RECEIVER_PORT",
      "SFLOW_RECEIVER_PORT",
    ]);
  });
});

describe("the receivers say it in their log lines", () => {
  test("probe-2's syslog receiver names GLOBAL_PROBE_2's settings under Docker Compose", () => {
    process.env["PROBE_CONFIG_ENV_PREFIX"] = "GLOBAL_PROBE_2";

    const fix: string | null = load<SyslogReceiverModule>(
      "../../Services/SyslogReceiver",
    ).default.portFixInConfigEnv();

    expect(fix).toContain("GLOBAL_PROBE_2_SYSLOG_RECEIVER_PORT in config.env");
    expect(fix).toContain("GLOBAL_PROBE_2_SYSLOG_RECEIVER_ENABLED=false");
  });

  test("the flow collector names the setting config.env moved the port with", () => {
    process.env["PROBE_CONFIG_ENV_PREFIX"] = "GLOBAL_PROBE_1";
    process.env["PROBE_IPFIX_RECEIVER_PORT"] = "9995";

    const fix: string | null = load<NetFlowReceiverModule>(
      "../../Services/NetFlowReceiver",
    ).default.portFixInConfigEnv(9995);

    expect(fix).toContain(
      "set GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT in config.env",
    );
    expect(fix).not.toContain("NETFLOW_RECEIVER_PORT");
  });

  test("a probe Docker Compose does not run keeps naming its own variables", () => {
    expect(
      load<SyslogReceiverModule>(
        "../../Services/SyslogReceiver",
      ).default.portFixInConfigEnv(),
    ).toBeNull();
    expect(
      load<NetFlowReceiverModule>(
        "../../Services/NetFlowReceiver",
      ).default.portFixInConfigEnv(2055),
    ).toBeNull();
  });
});
