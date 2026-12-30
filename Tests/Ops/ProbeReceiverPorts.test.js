"use strict";

/**
 * The bundled probes' receivers are set from config.env, and the doctor's
 * fix for a taken port names settings that reach them (#12979).
 *
 * probe-1 and probe-2 use the server's own network, so their syslog
 * receiver, flow collector and SNMP trap receiver listen on the server's
 * ports, on every address. When another program holds one, `npm run doctor`
 * tells the admin which setting of config.env to change. That fix used to
 * name PROBE_SYSLOG_RECEIVER_ENABLED and PROBE_NETFLOW_RECEIVER_ENABLED,
 * which docker-compose.base.yml never handed the probe, so following it
 * changed nothing. Now:
 *
 *   - every setting the fix names is one docker-compose.base.yml hands that
 *     probe, and one config.example.env lists;
 *   - the log lines the doctor reads are the ones the probe writes, with the
 *     ports the probe opens by default;
 *   - GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED=false reaches probe-1 as
 *     PROBE_SYSLOG_RECEIVER_ENABLED=false, which leaves port 5140 closed;
 *   - probe-2, on the same network, keeps its receivers off until config.env
 *     turns them on, so the two probes of the dev stack never fight over a
 *     port, and the low-RAM overlay still turns probe-1's syslog and flow
 *     receivers off, whatever config.env says.
 */

const fs = require("fs");
const path = require("path");
const {
  REPO_ROOT,
  configExampleSettings,
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const {
  PROBE_RECEIVERS,
  configPrefixOf,
  probeReceiverPortHint,
} = require("../../Scripts/Install/ProbeReceiverPorts");
const { serviceFindings } = require("../../Scripts/Install/Doctor");

const PROBES = [
  ["probe-1", "GLOBAL_PROBE_1"],
  ["probe-2", "GLOBAL_PROBE_2"],
];

const readSource = (relativePath) => {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
};

// Every setting of every receiver, without its PROBE_ or GLOBAL_PROBE_n_ prefix.
const RECEIVER_SETTINGS = PROBE_RECEIVERS.flatMap((receiver) => {
  return [
    receiver.enabledSetting,
    ...receiver.ports.map((port) => {
      return port.setting;
    }),
  ];
});

// A line each receiver logs when another program holds its port.
const TAKEN_PORT_LINES = [
  "Syslog receiver could not bind UDP port 5140 (EADDRINUSE). Syslog messages will not be received; monitoring checks are unaffected.",
  "Syslog receiver could not listen on TCP port 5140 (EADDRINUSE). Syslog sent over TCP will not be received.",
  "Flow collector could not bind UDP port 2055 (EADDRINUSE). Flow records sent to this port will not be received; monitoring is unaffected.",
  "Flow collector could not bind UDP port 4739 (EADDRINUSE).",
  "Flow collector could not bind UDP port 6343 (EADDRINUSE).",
  "SNMP trap receiver could not bind UDP port 1162 (EADDRINUSE). Traps will not be received.",
  "Error: listen EADDRINUSE: address already in use 0.0.0.0:5140",
  "Error: bind EADDRINUSE :::2055",
];

// The names of config.env settings a text names.
const settingsNamedIn = (text) => {
  return [...new Set(text.match(/\bGLOBAL_PROBE_\d+_[A-Z0-9_]+/g) || [])];
};

describe("the settings npm run doctor names for a probe's taken port", () => {
  test.each(PROBES)(
    "each one it names for %s is handed to it by docker-compose.base.yml, and listed in config.example.env",
    (service, prefix) => {
      const environment = readCompose("docker-compose.base.yml").services[
        service
      ].environment;
      const settings = configExampleSettings();
      const named = settingsNamedIn(
        probeReceiverPortHint(
          service,
          TAKEN_PORT_LINES,
          new Map([[`${prefix}_SNMP_TRAP_RECEIVER_PORT`, "1162"]]),
        ),
      );

      expect(named.length).toBeGreaterThanOrEqual(RECEIVER_SETTINGS.length);

      for (const name of named) {
        const suffix = name.slice(`${prefix}_`.length);

        expect({ name, prefix: name.startsWith(`${prefix}_`) }).toEqual({
          name,
          prefix: true,
        });
        expect({
          name,
          mapped: String(environment[`PROBE_${suffix}`]),
        }).toEqual({
          name,
          mapped: expect.stringMatching(
            new RegExp(`^\\$\\{${name}:-(?:false)?\\}$`),
          ),
        });
        expect({ name, listed: settings.has(name) }).toEqual({
          name,
          listed: true,
        });
      }
    },
  );

  test.each(PROBES)(
    "%s is handed every receiver setting, each from its own config.env setting",
    (service, prefix) => {
      const environment = readCompose("docker-compose.base.yml").services[
        service
      ].environment;

      for (const setting of RECEIVER_SETTINGS) {
        expect({
          setting,
          value: String(environment[`PROBE_${setting}`]),
        }).toEqual({
          setting,
          value: expect.stringMatching(
            new RegExp(`^\\$\\{${prefix}_${setting}:-(?:false)?\\}$`),
          ),
        });
      }
    },
  );

  test("each is a setting the probe reads", () => {
    const config = readSource("rust/crates/ou-probe/src/config.rs");

    for (const setting of RECEIVER_SETTINGS) {
      expect({
        setting,
        read: config.includes(`"PROBE_${setting}"`),
      }).toEqual({ setting, read: true });
    }
  });

  test("probe-1 keeps the probe's defaults while config.env leaves them empty; probe-2 keeps its receivers off", () => {
    const base = readCompose("docker-compose.base.yml").services;
    const settings = configExampleSettings();

    for (const setting of RECEIVER_SETTINGS) {
      expect(settings.get(`GLOBAL_PROBE_1_${setting}`)).toBe("");
      expect(settings.get(`GLOBAL_PROBE_2_${setting}`)).toBe("");
      expect(base["probe-1"].environment[`PROBE_${setting}`]).toBe(
        `\${GLOBAL_PROBE_1_${setting}:-}`,
      );
    }

    for (const receiver of PROBE_RECEIVERS) {
      expect(
        base["probe-2"].environment[`PROBE_${receiver.enabledSetting}`],
      ).toBe(`\${GLOBAL_PROBE_2_${receiver.enabledSetting}:-false}`);
    }
  });
});

describe("the log lines npm run doctor reads are the probe's own", () => {
  // The words of ReceiverPort::not_open, with the receiver's name in front.
  const COULD_NOT = [
    "{name} could not bind UDP port {port} ({code}).",
    "{name} could not listen on TCP port {port} ({code}).",
  ];

  test.each(PROBE_RECEIVERS.map((receiver) => [receiver.name, receiver]))(
    "the %s's",
    (name, receiver) => {
      const source = readSource(
        "rust/crates/ou-probe/src/receivers/closed_ports.rs",
      );
      const logName = name[0].toUpperCase() + name.slice(1);
      const { defaultPort } = receiver.ports[0];

      expect(source).toContain(`"${logName}"`);

      const read = COULD_NOT.filter((words) => {
        expect(source).toContain(words);

        return probeReceiverPortHint("probe-1", [
          `2026-12-24T10:00:00Z ERROR ${words
            .replace("{name}", logName)
            .replace("{port}", defaultPort)
            .replace("{code}", "EADDRINUSE")} What devices send to it is lost;`,
        ]).includes(`Another program on this server holds port ${defaultPort}`);
      });

      expect(read.length).toBe(name === "syslog receiver" ? 2 : 1);
    },
  );

  // What probes up to release 18.8.0 said, which a doctor of today still meets.
  const EARLIER_MESSAGES = {
    "syslog receiver": "syslog receiver could not bind UDP/TCP port",
    "flow collector": "NetFlow collector could not bind UDP port",
    "SNMP trap receiver": "SNMP trap receiver could not bind UDP port",
  };

  test.each(PROBE_RECEIVERS.map((receiver) => [receiver.name, receiver]))(
    "the %s's of an earlier release, with the ports it opens by default",
    (name, receiver) => {
      const message = EARLIER_MESSAGES[name];
      const rustLine = `2026-12-04T10:00:00Z WARN bind_addr=0.0.0.0:${receiver.ports[0].defaultPort} error=Address already in use (os error 98) ${message}`;
      const hint = probeReceiverPortHint("probe-1", [rustLine]);

      expect(hint).toContain(
        `Another program on this server holds port ${receiver.ports[0].defaultPort}`,
      );
      expect(hint).toContain(`GLOBAL_PROBE_1_${receiver.enabledSetting}=false`);
    },
  );

  test("the default ports are the probe's", () => {
    const probeConfig = readSource("rust/crates/ou-probe/src/config.rs");
    const defaults = {
      SYSLOG_RECEIVER_PORT: readSource(
        "packages/Common/Types/Syslog/SyslogReceiverDefaults.ts",
      ).match(/DEFAULT_SYSLOG_RECEIVER_PORT: number = (\d+);/)[1],
      NETFLOW_RECEIVER_PORT: readSource(
        "packages/Common/Types/NetFlow/NetworkFlowCollectorPorts.ts",
      ).match(/DEFAULT_NETFLOW_COLLECTOR_PORT: number = (\d+);/)[1],
      IPFIX_RECEIVER_PORT: readSource(
        "packages/Common/Types/NetFlow/NetworkFlowCollectorPorts.ts",
      ).match(/DEFAULT_IPFIX_COLLECTOR_PORT: number = (\d+);/)[1],
      SFLOW_RECEIVER_PORT: readSource(
        "packages/Common/Types/NetFlow/NetworkFlowCollectorPorts.ts",
      ).match(/DEFAULT_SFLOW_COLLECTOR_PORT: number = (\d+);/)[1],
      SNMP_TRAP_RECEIVER_PORT: probeConfig.match(
        /env\.parse_port\("PROBE_SNMP_TRAP_RECEIVER_PORT",\s*(\d+),/,
      )[1],
    };

    for (const receiver of PROBE_RECEIVERS) {
      for (const port of receiver.ports) {
        expect({ setting: port.setting, port: port.defaultPort }).toEqual({
          setting: port.setting,
          port: Number(defaults[port.setting]),
        });
      }
    }
  });
});

describe("npm run doctor's fix for a probe's taken port", () => {
  test("names the probe's own settings, of the receiver whose port is taken", () => {
    const hint = probeReceiverPortHint("probe-1", [
      "2026-12-04T10:00:00Z ERROR Syslog receiver could not bind UDP port 5140 (EADDRINUSE). Syslog messages will not be received.",
    ]);

    expect(hint).toContain("Another program on this server holds port 5140");
    expect(hint).toContain(
      "set GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT in config.env to a free port above 1024",
    );
    expect(hint).toContain("GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED=false");
    expect(hint).toContain("then run npm start.");
    expect(hint).not.toContain("NETFLOW");
    expect(hint).not.toMatch(/(?<!GLOBAL_)PROBE_SYSLOG/);
  });

  test("names probe-2's settings for probe-2", () => {
    const hint = probeReceiverPortHint("probe-2", [
      "Flow collector could not bind UDP port 2055 (EADDRINUSE).",
    ]);

    expect(settingsNamedIn(hint)).toEqual([
      "GLOBAL_PROBE_2_NETFLOW_RECEIVER_PORT",
      "GLOBAL_PROBE_2_NETFLOW_RECEIVER_ENABLED",
    ]);
    expect(hint).toContain("or to 0 to close it");
  });

  test("names the flow port's own setting, where config.env moved it", () => {
    const hint = probeReceiverPortHint(
      "probe-1",
      ["Flow collector could not bind UDP port 9995 (EADDRINUSE)."],
      new Map([["GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT", "9995"]]),
    );

    expect(settingsNamedIn(hint)).toEqual([
      "GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT",
      "GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED",
    ]);
  });

  test("says each taken port once, however often the log says it", () => {
    const hint = probeReceiverPortHint("probe-1", [
      "Syslog receiver could not bind UDP port 5140 (EADDRINUSE).",
      "Syslog receiver could not listen on TCP port 5140 (EADDRINUSE).",
      "Error: listen EADDRINUSE: address already in use 0.0.0.0:5140",
    ]);

    expect(hint.match(/Another program/g)).toHaveLength(1);
  });

  test("says nothing of a port the probe may not open, which its own line explains, nor of other services", () => {
    expect(
      probeReceiverPortHint("probe-1", [
        "SNMP trap receiver could not bind UDP port 162 (EACCES). Traps will not be received.",
      ]),
    ).toBe("");
    expect(
      probeReceiverPortHint("app", [
        "Error: listen EADDRINUSE: address already in use 0.0.0.0:5140",
      ]),
    ).toBe("");
    expect(
      probeReceiverPortHint("probe-1", [
        "Error: listen EADDRINUSE: address already in use 0.0.0.0:3874",
      ]),
    ).toBe("");
    expect(configPrefixOf("probe-12")).toBe("GLOBAL_PROBE_12");
    expect(configPrefixOf("probe")).toBeNull();
  });

  test("is part of the fix for a probe that keeps restarting", () => {
    const [found] = serviceFindings(
      ["probe-1"],
      [
        {
          Service: "probe-1",
          State: "restarting",
          Health: "",
        },
      ],
      () => {
        return ["Flow collector could not bind UDP port 6343 (EADDRINUSE)."];
      },
      new Map(),
    );

    expect(found.level).toBe("fix");
    expect(found.fix).toContain(
      "set GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT in config.env",
    );
  });
});

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

describeWithCompose("what docker compose hands the probes", () => {
  test("GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED=false in config.env reaches probe-1, which then opens no syslog port", () => {
    const probe = renderCompose(["docker-compose.yml"], {
      GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED: "false",
      GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT: "9995",
    }).services["probe-1"];

    expect(probe.network_mode).toBe("host");
    expect(probe.environment.PROBE_SYSLOG_RECEIVER_ENABLED).toBe("false");
    expect(probe.environment.PROBE_NETFLOW_RECEIVER_PORT).toBe("9995");
    /*
     * The Rust probe reads the switch through EnvSource::parse_switch: false,
     * in any case, turns the receiver off; unset or empty keeps it on.
     */
    expect(readSource("rust/crates/ou-probe/src/config.rs")).toMatch(
      /env\.parse_switch\("PROBE_SYSLOG_RECEIVER_ENABLED",\s*true,/,
    );
  });

  test("a config.env as config.example.env ships it keeps every receiver of probe-1 at the probe's default", () => {
    const probe = renderCompose(["docker-compose.yml"]).services["probe-1"];

    for (const setting of RECEIVER_SETTINGS) {
      expect({ setting, value: probe.environment[`PROBE_${setting}`] }).toEqual(
        { setting, value: "" },
      );
    }
  });

  test("a config.env from before these settings keeps them at the probe's default too", () => {
    const unset = Object.fromEntries(
      RECEIVER_SETTINGS.map((setting) => {
        return [`GLOBAL_PROBE_1_${setting}`, undefined];
      }),
    );
    const probe = renderCompose(["docker-compose.yml"], unset).services[
      "probe-1"
    ];

    for (const setting of RECEIVER_SETTINGS) {
      expect(probe.environment[`PROBE_${setting}`]).toBe("");
    }
  });

  test("the dev stack's probe-2 keeps its receivers off, so probe-1 holds the ports", () => {
    const services = renderCompose([
      "Scripts/Dev/docker-compose.dev.yml",
    ]).services;

    for (const receiver of PROBE_RECEIVERS) {
      expect(
        services["probe-2"].environment[`PROBE_${receiver.enabledSetting}`],
      ).toBe("false");
      expect(
        services["probe-1"].environment[`PROBE_${receiver.enabledSetting}`],
      ).toBe("");
    }
  });

  test("the low-RAM overlay keeps probe-1's syslog and flow receivers off, whatever config.env says", () => {
    const probe = renderCompose(
      ["docker-compose.yml", "docker-compose.low-ram.yml"],
      {
        GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED: "true",
        GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED: "true",
      },
    ).services["probe-1"];

    expect(probe.environment.PROBE_SYSLOG_RECEIVER_ENABLED).toBe("false");
    expect(probe.environment.PROBE_NETFLOW_RECEIVER_ENABLED).toBe("false");
  });
});
