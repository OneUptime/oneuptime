"use strict";

/**
 * Scripts/Install/Preflight.js, the first step of `npm start`.
 *
 * It checks the server before Compose starts anything and says, a line each,
 * what is wrong and which setting fixes it: Docker installed, running and
 * usable by this user with the Compose v2 plugin; Docker's memory and free
 * disk; every port the stack publishes free or held by this install's own
 * containers; HOST, HTTP_PROTOCOL and PROVISION_SSL in shapes that work, and
 * HOST's DNS. It creates config.env from config.example.env when there is
 * none. Only what would certainly stop OneUptime stops the start.
 *
 * The friction it answers, from the issues people opened while installing:
 * a port already taken (#2195, #1742, #1755), HOST not the address people
 * open, written with http:// or as 0.0.0.0 (#1425, #2418, #1291), the ingress
 * moved while HOST kept port 80 (#1072, #2195), Docker's socket refusing the
 * user, a server with too little memory (#1834, #2303).
 *
 * Every effect is passed in, so these tests run without Docker, a network or
 * a terminal; the script and `npm start` itself are run too, with a `docker`
 * on PATH that answers like Docker would.
 */

const fs = require("fs");
const Module = require("module");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const ts = require("typescript");
const {
  SKIP_SETTING,
  DOCS_URL,
  HOST_PLACEHOLDER,
  MINIMUM_MEMORY_BYTES,
  LOW_RAM_COMPOSE_FILE,
  MINIMUM_FREE_DISK_BYTES,
  PUBLISHED_PORTS,
  DOCKER_MESSAGES,
  isTruthy,
  gigabytes,
  versionNumbers,
  parsePortSetting,
  splitHost,
  cleanedHost,
  bracketedReadingsOf,
  nameProblemOf,
  asciiNameOf,
  exampleAddress,
  hostFindings,
  pickedPortFindings,
  dockerFailureOf,
  dockerFindings,
  freeDiskBytes,
  resourceFindings,
  servicesToStart,
  publishedPortsOf,
  runningServicesOf,
  addressesToTry,
  portFindings,
  dnsFindings,
  defaultIsPortInUse,
  prepareConfig,
  run,
} = require("../../Scripts/Install/Preflight");
const {
  DATA_DISK_URL,
  LOW_FREE_SHARE,
} = require("../../Scripts/Install/DataDisk");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const {
  REPO_ROOT,
  hasDockerCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const {
  installModulesRequiredBy,
  copyInstallModule,
} = require("./Utils/InstallModules");

const SCRIPT_PATH = "./Scripts/Install/Preflight.js";
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const INSTALL_STEP_IN_SCRIPT = /node (\.\/Scripts\/Install\/[\w.-]+\.js)/g;
// The shell scripts a script runs: WithConfig.sh, which loads config.env.
const SHELL_STEP_IN_SCRIPT = /sh (\.\/Scripts\/Install\/[\w.-]+\.sh)/g;
// The step that starts Compose, with config.env's settings loaded, and the doctor when it fails.
const COMPOSE_UP_STEP =
  "sh ./Scripts/Install/DoctorOnFailure.sh sh ./Scripts/Install/WithConfig.sh sh ./Scripts/Install/StartBeside.sh docker compose up --remove-orphans -d $npm_config_services";

const GB = 1000 * 1000 * 1000;

// A network as os.networkInterfaces() reports one: loopback and one LAN address.
const INTERFACES = {
  lo: [{ address: "127.0.0.1", family: "IPv4", internal: true }],
  eth0: [
    { address: "fe80::1", family: "IPv6", internal: false },
    { address: "203.0.113.5", family: "IPv4", internal: false },
  ],
};

function settingsWith(lines) {
  return readSettings(lines.join("\n"));
}

function levelsOf(findings) {
  return findings.map((finding) => {
    return finding.level;
  });
}

/*
 * What `docker compose config --format json` renders for docker-compose.yml
 * with config.example.env, trimmed to what the checks read, with `ports`
 * moving the ingress and the probe.
 */
function renderedConfig(changes) {
  const given = changes || {};
  const common = ["clickhouse", "postgres", "valkey"];

  return {
    services: {
      app: { environment: { PORT: "3002" }, depends_on: { postgres: {} } },
      clickhouse: {},
      valkey: {},
      postgres: {
        ports: [
          {
            mode: "ingress",
            host_ip: "127.0.0.1",
            target: 5432,
            published: "5400",
            protocol: "tcp",
          },
        ],
      },
      ingress: {
        ports: [
          {
            mode: "ingress",
            host_ip: given.ingressAddress,
            target: 7849,
            published: given.http || "80",
            protocol: "tcp",
          },
          {
            mode: "ingress",
            target: 7850,
            published: given.https || "443",
            protocol: "tcp",
          },
        ],
        depends_on: Object.fromEntries(
          common.map((name) => {
            return [name, { condition: "service_healthy" }];
          }),
        ),
      },
      "probe-1": {
        network_mode: "host",
        environment: { PORT: given.probe || "3874" },
        depends_on: { postgres: {} },
      },
      "browser-runner": {
        network_mode: "host",
        environment: { BIND_HOST: "127.0.0.1", PORT: "4100" },
      },
      "global-runner": {
        environment: { PORT: "3877" },
        depends_on: { postgres: {} },
      },
    },
  };
}

/*
 * A runCommand stub (spawnSync's signature and result) answering each
 * `<command> <args>` from `answers`, and recording every call.
 */
function commands(answers) {
  const calls = [];
  const runCommand = (command, args, options) => {
    const line = [command].concat(args).join(" ");
    calls.push({ line: line, options: options || {} });

    // The longest prefix that matches answers, so an answer for one port beats one for every port.
    const prefixes = Object.keys(answers)
      .filter((prefix) => {
        return line.startsWith(prefix);
      })
      .sort((a, b) => {
        return b.length - a.length;
      });

    if (prefixes.length > 0) {
      const answer = answers[prefixes[0]];

      return typeof answer === "function" ? answer(line, options) : answer;
    }

    return { status: 1, stdout: "", stderr: `no answer for ${line}` };
  };

  return { calls: calls, runCommand: runCommand };
}

const answered = (stdout) => {
  return { status: 0, stdout: stdout, stderr: "" };
};

/*
 * Docker 29 with Compose 5, 16 GB, 120 GB free of a 500 GB disk (24%: less
 * than a fifth free is said, #12919), and the stack it would start.
 */
function healthyDocker(overrides) {
  return Object.assign(
    {
      "docker info": answered("29.8.1|16000000000|/var/lib/docker\n"),
      "docker compose version": answered("5.5.1\n"),
      "df -Pk": answered(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 488281250 371093750 117187500 76% /\n",
      ),
      "docker compose config": answered(JSON.stringify(renderedConfig())),
      "docker compose ps": answered(""),
      "docker ps --filter": answered(""),
    },
    overrides || {},
  );
}

// An isPortInUse that says the listed host:port pairs are in use.
function portsInUse(pairs) {
  const asked = [];
  const isPortInUse = (host, port) => {
    asked.push(`${host}:${port}`);
    return Promise.resolve(pairs.indexOf(`${host}:${port}`) !== -1);
  };

  return { asked: asked, isPortInUse: isPortInUse };
}

// A folder with config.example.env, `config` as config.env, and `files`:
// the names of the checkout's files to copy into it, such as the compose
// files, or { name: contents } to write there.
function workspace(config, files) {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-preflight-"),
  );

  fs.copyFileSync(
    path.join(REPO_ROOT, "config.example.env"),
    path.join(directory, "config.example.env"),
  );

  // Other files of the checkout a test needs, such as the compose files.
  for (const file of Array.isArray(files) ? files : []) {
    fs.copyFileSync(path.join(REPO_ROOT, file), path.join(directory, file));
  }

  // Readable by its owner alone, as npm start makes it (#12881).
  if (config !== null && config !== undefined) {
    fs.writeFileSync(path.join(directory, "config.env"), config, {
      mode: 0o600,
    });
  }

  // Files a test writes, { name: contents }.
  for (const [name, contents] of Object.entries(
    Array.isArray(files) ? {} : files || {},
  )) {
    fs.writeFileSync(path.join(directory, name), contents);
  }

  return directory;
}

async function runWith(options) {
  const lines = [];
  const directory = workspace(options.config, options.files);

  if (options.configMode !== undefined) {
    fs.chmodSync(path.join(directory, "config.env"), options.configMode);
  }

  try {
    const code = await run({
      cwd: directory,
      env: options.env || { PATH: process.env.PATH },
      log: (message) => {
        lines.push.apply(lines, String(message).split("\n"));
      },
      runCommand: commands(options.docker || healthyDocker()).runCommand,
      isPortInUse:
        options.isPortInUse ||
        (() => {
          return Promise.resolve(false);
        }),
      lookupHost:
        options.lookupHost ||
        (() => {
          return Promise.resolve(null);
        }),
      interfaces:
        options.interfaces === undefined ? INTERFACES : options.interfaces,
      ask: options.ask,
      host: options.host,
    });

    return {
      code: code,
      lines: lines,
      config: fs.existsSync(path.join(directory, "config.env"))
        ? fs.readFileSync(path.join(directory, "config.env"), "utf8")
        : null,
      configMode: fs.existsSync(path.join(directory, "config.env"))
        ? fs.statSync(path.join(directory, "config.env")).mode & 0o777
        : null,
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

describe("reading what it is given", () => {
  test.each([
    ["80", { address: "", port: 80 }],
    ["8080", { address: "", port: 8080 }],
    [" 8080 ", { address: "", port: 8080 }],
    ["127.0.0.1:8080", { address: "127.0.0.1", port: 8080 }],
    ["0.0.0.0:80", { address: "0.0.0.0", port: 80 }],
    ["[::1]:8080", { address: "[::1]", port: 8080 }],
    ["eighty", null],
    ["", null],
  ])("ONEUPTIME_HTTP_PORT=%p", (value, expected) => {
    expect(parsePortSetting(value)).toEqual(expected);
  });

  test.each([
    [
      "oneuptime.example.com",
      { hostname: "oneuptime.example.com", port: null },
    ],
    [
      "oneuptime.example.com:8080",
      { hostname: "oneuptime.example.com", port: 8080 },
    ],
    ["localhost:8080", { hostname: "localhost", port: 8080 }],
    ["203.0.113.5", { hostname: "203.0.113.5", port: null }],
    ["[::1]:8080", { hostname: "[::1]", port: 8080 }],
    ["[::1]", { hostname: "[::1]", port: null }],
    ["2001:db8::1", { hostname: "2001:db8::1", port: null }],
  ])("HOST=%p", (host, expected) => {
    expect(splitHost(host)).toEqual(expected);
  });

  test.each([
    ["http://oneuptime.example.com", "oneuptime.example.com"],
    ["https://oneuptime.example.com/", "oneuptime.example.com"],
    ["oneuptime.example.com/dashboard", "oneuptime.example.com"],
    ["oneuptime.example.com:8080/", "oneuptime.example.com:8080"],
    ["one uptime.example.com", "oneuptime.example.com"],
    ["oneuptime.example.com", "oneuptime.example.com"],
  ])("HOST=%p is written as %p", (host, cleaned) => {
    expect(cleanedHost(host)).toBe(cleaned);
  });

  test("an example address: the first IPv4 address off this server's loopback, or none", () => {
    expect(exampleAddress(INTERFACES)).toBe("203.0.113.5");
    expect(exampleAddress({ lo: INTERFACES.lo })).toBeNull();
    expect(exampleAddress({})).toBeNull();
    // Node.js 18.0 and 18.1 reported the family as a number.
    expect(
      exampleAddress({
        eth0: [{ address: "10.0.0.5", family: 4, internal: false }],
      }),
    ).toBe("10.0.0.5");
  });

  test.each([
    [16000000000, "16 GB"],
    [7800000000, "7.8 GB"],
    [117187500 * 1024, "120 GB"],
    [3.84 * GB, "3.8 GB"],
  ])("%d bytes read as %s", (bytes, text) => {
    expect(gigabytes(bytes)).toBe(text);
  });

  test.each([
    ["29.8.1", [29, 8, 1]],
    ["v2.29.7-desktop.1", [2, 29, 7]],
    ["5.5.1\n", [5, 5, 1]],
    ["20.10", [20, 10, 0]],
    ["", null],
    ["unknown", null],
  ])("version %p", (text, expected) => {
    expect(versionNumbers(text)).toEqual(expected);
  });

  test.each([
    ["true", true],
    ["1", true],
    ["YES", true],
    ["false", false],
    ["", false],
    [undefined, false],
  ])("%p is %p as a switch", (value, expected) => {
    expect(isTruthy(value)).toBe(expected);
  });
});

describe("HOST, HTTP_PROTOCOL and PROVISION_SSL", () => {
  const stock = [
    "HOST=localhost",
    "HTTP_PROTOCOL=http",
    "PROVISION_SSL=false",
    "ONEUPTIME_HTTP_PORT=80",
    "TRUSTED_PROXY_HOPS=1",
  ];

  function findingsFor(changes) {
    const lines = stock.filter((line) => {
      return !changes.some((change) => {
        return change.split("=")[0] === line.split("=")[0];
      });
    });

    return hostFindings(settingsWith(lines.concat(changes)), INTERFACES);
  }

  test("a domain name over http or https is fine", () => {
    expect(findingsFor(["HOST=oneuptime.example.com"])).toEqual([]);
    expect(
      findingsFor(["HOST=oneuptime.example.com", "HTTP_PROTOCOL=https"]),
    ).toEqual([]);
    expect(findingsFor(["HOST=203.0.113.5"])).toEqual([]);
  });

  test("localhost: only this computer can open it, and the server's own address is the example", () => {
    const findings = findingsFor([]);

    expect(findings).toEqual([
      {
        id: "host-loopback",
        level: "warn",
        message:
          "HOST is localhost, so only this computer can open OneUptime. To open it from other computers, set HOST in config.env to this server's domain name or IP address, such as HOST=203.0.113.5, then run npm start again.",
      },
    ]);
  });

  test("localhost on a server with no other address names no example", () => {
    const findings = hostFindings(settingsWith(stock), { lo: INTERFACES.lo });

    expect(findings[0].message).toBe(
      "HOST is localhost, so only this computer can open OneUptime. To open it from other computers, set HOST in config.env to this server's domain name or IP address, then run npm start again.",
    );
  });

  test.each(["127.0.0.1", "[::1]", "localhost:8080"])(
    "%s is this computer too",
    (host) => {
      expect(levelsOf(findingsFor([`HOST=${host}`]))).toContain("warn");
    },
  );

  test.each([
    ["http://oneuptime.example.com", "HOST=oneuptime.example.com"],
    ["https://oneuptime.example.com/", "HOST=oneuptime.example.com"],
    ["oneuptime.example.com/", "HOST=oneuptime.example.com"],
    ["http://203.0.113.5:8080/accounts", "HOST=203.0.113.5:8080"],
  ])(
    "HOST=%s stops the start, with the line to write instead",
    (host, line) => {
      const findings = findingsFor([`HOST=${host}`]);

      expect(findings).toEqual([
        {
          id: "host-has-scheme-or-path",
          level: "stop",
          message: `HOST in config.env is ${host}. Write the address alone, without http:// or a path: ${line}. HTTP_PROTOCOL says whether people use http or https.`,
        },
      ]);
    },
  );

  test.each(["0.0.0.0", "0.0.0.0:8080", "::", "[::]"])(
    "HOST=%s, an address servers listen on, stops the start",
    (host) => {
      const findings = findingsFor([`HOST=${host}`]);

      expect(levelsOf(findings)).toEqual(["stop"]);
      expect(findings[0].message).toContain(
        "an address servers listen on rather than one people open",
      );
      expect(findings[0].message).toContain("such as HOST=203.0.113.5");
    },
  );

  test("HOST=0.0.0.0:8080 keeps its port in the example", () => {
    expect(findingsFor(["HOST=0.0.0.0:8080"])[0].message).toContain(
      "such as HOST=203.0.113.5:8080.",
    );
  });

  test("an empty HOST stops the start", () => {
    const findings = findingsFor(["HOST="]);

    expect(findings).toEqual([
      {
        id: "host-empty",
        level: "stop",
        message:
          "HOST in config.env is empty. Set it to the domain name or IP address people will use to reach OneUptime, without http://, such as HOST=203.0.113.5.",
      },
    ]);
  });

  /*
   * The README's quick start writes HOST=<your-address> for the reader to
   * edit: copied and run as it is, npm start stops on it, before it pulls
   * anything, rather than starting OneUptime on an address nobody can open.
   */
  test("the README's placeholder in HOST stops the start, with an address to write instead", () => {
    expect(HOST_PLACEHOLDER).toBe("<your-address>");
    expect(findingsFor([`HOST=${HOST_PLACEHOLDER}`])).toEqual([
      {
        id: "host-placeholder",
        level: "stop",
        message:
          "HOST in config.env is <your-address>, which is not an address yet. Replace it with the domain name or IP address people will use to reach OneUptime, without http://, such as HOST=203.0.113.5.",
      },
    ]);
  });

  test.each([
    "<your-address>:8080",
    "<oneuptime.example.com>",
    "my-host>",
    "<",
  ])("HOST=%s, holding a < or a >, stops the start", (host) => {
    expect(levelsOf(findingsFor([`HOST=${host}`]))).toEqual(["stop"]);
  });

  test("with no other address on the server, the placeholder's stop names the docs' example", () => {
    expect(
      hostFindings(settingsWith([`HOST=${HOST_PLACEHOLDER}`]), {
        lo: INTERFACES.lo,
      })[0].message,
    ).toContain("such as HOST=oneuptime.example.com.");
  });

  test.each(["oneuptime.example.com", "203.0.113.5:8080", "[2001:db8::1]"])(
    "HOST=%s, an address, is not taken for the placeholder",
    (host) => {
      expect(levelsOf(findingsFor([`HOST=${host}`]))).not.toContain("stop");
    },
  );

  test.each(["HTTPS", "Http", "ftp", ""])(
    "HTTP_PROTOCOL=%p is said, not stopped: an existing install keeps starting",
    (protocol) => {
      const findings = findingsFor([
        "HOST=oneuptime.example.com",
        `HTTP_PROTOCOL=${protocol}`,
      ]);

      expect(levelsOf(findings)).toEqual(["warn"]);
      expect(findings[0].message).toContain(
        "which OneUptime reads as http. It takes http or https, in lowercase",
      );
    },
  );

  test.each(["yes", "1", "on", "TRUE", "True", "no", "0", "FALSE"])(
    "PROVISION_SSL=%p is warned about as read as false (#10207)",
    (value) => {
      const findings = findingsFor([
        "HOST=oneuptime.example.com",
        "HTTP_PROTOCOL=https",
        `PROVISION_SSL=${value}`,
      ]);

      expect(findings).toEqual([
        {
          id: "provision-ssl-invalid",
          level: "warn",
          message: `PROVISION_SSL in config.env is ${value}, which OneUptime reads as false, so it orders no certificate for HOST. It takes true or false, in lowercase: set PROVISION_SSL=true to have OneUptime serve HTTPS for HOST.`,
        },
      ]);
    },
  );

  test.each(["true", " true ", "false", " false ", ""])(
    "PROVISION_SSL=%p is valid and produces no spelling warning (#10207)",
    (value) => {
      expect(
        findingsFor([
          "HOST=oneuptime.example.com",
          "HTTP_PROTOCOL=https",
          `PROVISION_SSL=${value}`,
        ]),
      ).toEqual([]);
    },
  );

  test("PROVISION_SSL with an address Let's Encrypt cannot certify, or with http links", () => {
    expect(
      findingsFor([
        "HOST=203.0.113.5",
        "PROVISION_SSL=true",
        "HTTP_PROTOCOL=https",
      ]),
    ).toEqual([
      {
        id: "provision-ssl-without-domain",
        level: "warn",
        message:
          "PROVISION_SSL=true, but HOST is 203.0.113.5: Let's Encrypt issues certificates for domain names only. Set HOST to a domain name that points at this server, or PROVISION_SSL=false.",
      },
    ]);
    expect(
      findingsFor(["HOST=oneuptime.example.com", "PROVISION_SSL=true"]),
    ).toEqual([
      {
        id: "provision-ssl-with-http",
        level: "warn",
        message:
          "PROVISION_SSL=true, but HTTP_PROTOCOL=http: set HTTP_PROTOCOL=https too, so OneUptime's links, sign-in and status pages use the certificate.",
      },
    ]);
    expect(
      findingsFor([
        "HOST=oneuptime.example.com",
        "PROVISION_SSL=true",
        "HTTP_PROTOCOL=https",
      ]),
    ).toEqual([]);
  });

  test("the ingress moved to another port while HOST has none: sign-in would call port 80", () => {
    const findings = findingsFor([
      "HOST=oneuptime.example.com",
      "ONEUPTIME_HTTP_PORT=8080",
    ]);

    expect(findings).toEqual([
      {
        id: "host-missing-ingress-port",
        level: "warn",
        message: `OneUptime's ingress is on port 8080 (ONEUPTIME_HTTP_PORT=8080), but HOST has no port, so its pages call port 80 and signing in fails. If people open it at http://oneuptime.example.com:8080, set HOST=oneuptime.example.com:8080. If a proxy of yours on port 80 or 443 is in front of it, see ${DOCS_URL}#use-your-own-reverse-proxy.`,
      },
    ]);
  });

  test("the moved ingress says nothing when HOST has the port, a proxy is counted, or the ingress is on one address", () => {
    expect(
      findingsFor([
        "HOST=oneuptime.example.com:8080",
        "ONEUPTIME_HTTP_PORT=8080",
      ]),
    ).toEqual([]);
    expect(
      findingsFor([
        "HOST=oneuptime.example.com",
        "ONEUPTIME_HTTP_PORT=8080",
        "TRUSTED_PROXY_HOPS=2",
      ]),
    ).toEqual([]);
    expect(
      findingsFor([
        "HOST=oneuptime.example.com",
        "ONEUPTIME_HTTP_PORT=127.0.0.1:8080",
      ]),
    ).toEqual([]);
    expect(
      findingsFor([
        "HOST=oneuptime.example.com",
        "ONEUPTIME_HTTP_PORT=0.0.0.0:80",
      ]),
    ).toEqual([]);
  });

  test("localhost with a moved ingress hears both: HOST=localhost:<port> is what works on this computer", () => {
    const findings = findingsFor(["ONEUPTIME_HTTP_PORT=8080"]);

    expect(levelsOf(findings)).toEqual(["warn", "warn"]);
    expect(findings[1].message).toContain("set HOST=localhost:8080");
  });
});

/*
 * An IPv6 HOST is written in brackets, with any port after them (#8022):
 * HOST=[2001:db8::1], HOST=[2001:db8::1]:8080, as a web address writes it and
 * a browser names it in every request. Without brackets it never worked: the
 * ingress never took a request for it, and every link read
 * http://2001:db8::1/... Nor can the brackets be put in for the person, since
 * 2001:db8::1:8080 is an address of its own as well as 2001:db8::1 on port
 * 8080. So the start stops, with the line to write.
 */
describe("an IPv6 HOST goes in brackets", () => {
  const stock = [
    "HTTP_PROTOCOL=http",
    "PROVISION_SSL=false",
    "ONEUPTIME_HTTP_PORT=80",
    "TRUSTED_PROXY_HOPS=1",
  ];

  function findingsFor(host, changes) {
    return hostFindings(
      settingsWith(stock.concat(changes || [], [`HOST=${host}`])),
      INTERFACES,
    );
  }

  // Every shape that works, with a port and without one: nothing is said.
  test.each([
    "oneuptime.example.com",
    "oneuptime.example.com:8080",
    "OneUptime.Example.com:8443",
    "203.0.113.5",
    "203.0.113.5:8080",
    "[2001:db8::1]",
    "[2001:db8::1]:8080",
    "[2001:DB8::1]:8443",
    "[2001:db8:0:0:0:0:0:1]",
    "[::ffff:192.0.2.1]:8080",
    "[fe80::1]:65535",
  ])("HOST=%s starts, and nothing is said", (host) => {
    expect(findingsFor(host)).toEqual([]);
  });

  test("an IPv6 address without brackets stops the start, with the line that brackets it", () => {
    expect(findingsFor("2001:db8::1")).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message:
          "HOST in config.env is 2001:db8::1, an IPv6 address without the brackets a web address needs around one, so no browser can open OneUptime at it. Write HOST=[2001:db8::1].",
      },
    ]);
  });

  test("one whose last group could be a port names both readings: only the person knows which was meant", () => {
    expect(findingsFor("2001:db8::1:8080")).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message:
          "HOST in config.env is 2001:db8::1:8080, an IPv6 address without the brackets a web address needs around one, so no browser can open OneUptime at it. Write HOST=[2001:db8::1:8080], or HOST=[2001:db8::1]:8080 if 8080 is the port people open it on.",
      },
    ]);
  });

  test("an address of all eight groups and a port reads one way: the port goes after the brackets", () => {
    expect(findingsFor("2001:db8:0:0:0:0:0:1:8080")).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message:
          "HOST in config.env is 2001:db8:0:0:0:0:0:1:8080, an IPv6 address and a port, without the brackets a web address needs around the address, so no browser can open OneUptime at it. Write HOST=[2001:db8:0:0:0:0:0:1]:8080.",
      },
    ]);
  });

  test.each([
    ["::1", "HOST=[::1]"],
    ["fd00::7", "HOST=[fd00::7]"],
    ["2001:DB8::1", "HOST=[2001:DB8::1]"],
    ["::ffff:192.0.2.1", "HOST=[::ffff:192.0.2.1]"],
    [
      "2001:0db8:85a3:0000:0000:8a2e:0370:7334",
      "HOST=[2001:0db8:85a3:0000:0000:8a2e:0370:7334]",
    ],
  ])("HOST=%s stops: write %s", (host, line) => {
    const findings = findingsFor(host);

    expect(levelsOf(findings)).toEqual(["stop"]);
    expect(findings[0].message).toContain(
      "without the brackets a web address needs around one",
    );
    expect(findings[0].message.endsWith(` Write ${line}.`)).toBe(true);
  });

  test("the line it gives is one the next start takes: in brackets, nothing more is said", () => {
    for (const host of [
      "2001:db8::1",
      "2001:db8::1:8080",
      "2001:db8:0:0:0:0:0:1:8080",
      "fd00::7",
    ]) {
      const message = findingsFor(host)[0].message;
      const lines = message.match(/HOST=\S+?(?=[,.]? |\.$)/g);

      expect({ host, lines: lines.length > 0 }).toEqual({ host, lines: true });

      for (const line of lines) {
        expect({
          line,
          findings: findingsFor(line.slice("HOST=".length)),
        }).toEqual({
          line,
          findings: [],
        });
      }
    }
  });

  test.each(["::", "[::]", "[::]:8080"])(
    "HOST=%s is still an address servers listen on, not one to bracket",
    (host) => {
      const findings = findingsFor(host);

      expect(levelsOf(findings)).toEqual(["stop"]);
      expect(findings[0].message).toContain(
        "an address servers listen on rather than one people open",
      );
    },
  );

  test("[::1] is this computer, as localhost is: said, and OneUptime starts", () => {
    expect(levelsOf(findingsFor("[::1]"))).toEqual(["warn"]);
    expect(levelsOf(findingsFor("[::1]:8080"))).toEqual(["warn"]);
    expect(findingsFor("[::1]")[0].message).toContain(
      "HOST is [::1], so only this computer can open OneUptime.",
    );
  });

  test.each([
    "a:b:c",
    "oneuptime.example.com:8080:9090",
    "203.0.113.5:80:80",
    // A zone names a network card of this server, which no other computer has.
    "fe80::1%eth0",
  ])(
    "HOST=%s, with two colons and no IPv6 address either way, is no address",
    (host) => {
      expect(findingsFor(host)).toEqual([
        {
          id: "host-invalid",
          level: "stop",
          message: `HOST in config.env is ${host}, which is not an address: a domain name or an IPv4 address has one colon at most, before its port, and an IPv6 address goes in brackets, such as HOST=[2001:db8::1].`,
        },
      ]);
    },
  );

  test.each([
    "[2001:db8::1",
    "[oneuptime.example.com]",
    "[203.0.113.5]:8080",
    "[2001:db8::1]8080",
    "[2001:db8::1]:8080:9090",
    "[[2001:db8::1]]",
    "[]",
    "[fe80::1%25eth0]",
  ])("HOST=%s: brackets hold an IPv6 address and nothing else", (host) => {
    expect(findingsFor(host)).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message: `HOST in config.env is ${host}. Brackets hold an IPv6 address and nothing else, with any port after the closing one, such as HOST=[2001:db8::1] or HOST=[2001:db8::1]:8080. A domain name or an IPv4 address goes without them.`,
      },
    ]);
  });

  test.each([
    ["[2001:db8::1]:", "no port follows its last colon"],
    ["[2001:db8::1]:http", "http is not a port"],
    ["[2001:db8::1]:0", "0 is not a port"],
    ["[2001:db8::1]:65536", "65536 is not a port"],
  ])("HOST=%s: after the brackets comes a port, %s", (host, why) => {
    expect(findingsFor(host)).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message: `HOST in config.env is ${host}, but ${why}. A port is a number from 1 to 65535, such as HOST=[2001:db8::1]:8080; without one, write HOST=[2001:db8::1].`,
      },
    ]);
  });

  test.each([
    ["oneuptime.example.com:", "no port follows its colon"],
    ["oneuptime.example.com:https", "https is not a port"],
    ["203.0.113.5:99999", "99999 is not a port"],
    ["localhost:0", "0 is not a port"],
  ])(
    "HOST=%s: a name's or an IPv4 address's port is a number, %s",
    (host, why) => {
      const name = host.slice(0, host.indexOf(":"));

      expect(findingsFor(host)).toEqual([
        {
          id: "host-invalid",
          level: "stop",
          message: `HOST in config.env is ${host}, but ${why}. A port is a number from 1 to 65535, such as HOST=${name}:8080; without one, write HOST=${name}.`,
        },
      ]);
    },
  );

  /*
   * The app reads HOST's brackets by its own rule (IP.isIPv6 in
   * Common/Types/IP/IP.ts). It once took an IPv4 address at the end only
   * after "::" or groups and "::" up to four of them, or as ::ffff:, and
   * npm start held HOST to that (#8877), so a valid address such as
   * [2001:db8::1:192.0.2.1] stopped the start. The app now takes every form
   * of RFC 4291, as Node.js's net.isIPv6 does (#8927), and so does npm start.
   */
  test.each([
    "[1:2:3:4:5:6:1.2.3.4]",
    "[2001:db8::1:192.0.2.1]",
    "[2001:db8::1:192.0.2.1]:8080",
    "[::1:2:3:4:5:1.2.3.4]",
    "[1:2::3:1.2.3.4]",
    "[0:0:0:0:0:ffff:192.0.2.1]",
  ])(
    "HOST=%s, with an IPv4 address at its end in a form the app now reads, starts",
    (host) => {
      expect(findingsFor(host)).toEqual([]);
      expect(net.isIPv6(host.slice(1, host.indexOf("]")))).toBe(true);
    },
  );

  test.each(["[::ffff:192.0.2.1]", "[64:ff9b::192.0.2.33]", "[::192.0.2.1]"])(
    "HOST=%s, with an IPv4 address at its end the app reads, starts",
    (host) => {
      expect(findingsFor(host)).toEqual([]);
    },
  );

  test.each([
    "[::ffff:01.2.3.4]",
    "[1:2:3:4:5:6:7:1.2.3.4]",
    "[1:2:3:4:5:1.2.3.4]",
    "[::ffff:256.0.2.1]",
  ])(
    "HOST=%s, which is no IPv6 address to the app or to Node.js, stops the start",
    (host) => {
      expect(levelsOf(findingsFor(host))).toEqual(["stop"]);
      expect(findingsFor(host)[0].message).toContain(
        "Brackets hold an IPv6 address and nothing else",
      );
      expect(net.isIPv6(host.slice(1, host.indexOf("]")))).toBe(false);
    },
  );

  test("a port with no address before it stops the start", () => {
    expect(findingsFor(":8080")).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message:
          "HOST in config.env is :8080, a port with no address before it. Write the domain name or IP address people open OneUptime at before the colon, such as HOST=oneuptime.example.com:8080.",
      },
    ]);
  });

  test.each([
    ["http://2001:db8::1/", "HOST=[2001:db8::1]"],
    ["https://[2001:db8::1]:8443/dashboard", "HOST=[2001:db8::1]:8443"],
    [
      "https://2001:db8::1:8443/",
      "HOST=[2001:db8::1:8443], or HOST=[2001:db8::1]:8443 if 8443 is the port people open it on",
    ],
  ])(
    "HOST=%s, written as a web address, is given back as the address alone, in brackets: %s",
    (host, lines) => {
      expect(findingsFor(host)).toEqual([
        {
          id: "host-has-scheme-or-path",
          level: "stop",
          message: `HOST in config.env is ${host}. Write the address alone, without http:// or a path: ${lines}. HTTP_PROTOCOL says whether people use http or https.`,
        },
      ]);
    },
  );

  test("a bracketed address on a moved ingress is told the port in its own spelling", () => {
    expect(findingsFor("[2001:db8::1]", ["ONEUPTIME_HTTP_PORT=8080"])).toEqual([
      {
        id: "host-missing-ingress-port",
        level: "warn",
        message: `OneUptime's ingress is on port 8080 (ONEUPTIME_HTTP_PORT=8080), but HOST has no port, so its pages call port 80 and signing in fails. If people open it at http://[2001:db8::1]:8080, set HOST=[2001:db8::1]:8080. If a proxy of yours on port 80 or 443 is in front of it, see ${DOCS_URL}#use-your-own-reverse-proxy.`,
      },
    ]);
    expect(
      findingsFor("[2001:db8::1]:8080", ["ONEUPTIME_HTTP_PORT=8080"]),
    ).toEqual([]);
  });

  test("PROVISION_SSL with an IPv6 address: Let's Encrypt issues certificates for domain names only", () => {
    expect(
      findingsFor("[2001:db8::1]", [
        "PROVISION_SSL=true",
        "HTTP_PROTOCOL=https",
      ]),
    ).toEqual([
      {
        id: "provision-ssl-without-domain",
        level: "warn",
        message:
          "PROVISION_SSL=true, but HOST is [2001:db8::1]: Let's Encrypt issues certificates for domain names only. Set HOST to a domain name that points at this server, or PROVISION_SSL=false.",
      },
    ]);
  });

  test.each(["[2001:db8::1]", "[2001:db8::1]:8080", "2001:db8::1"])(
    "HOST=%s is no name to look up",
    async (host) => {
      const lookup = jest.fn(() => {
        return Promise.resolve("not-found");
      });

      expect(await dnsFindings(settingsWith([`HOST=${host}`]), lookup)).toEqual(
        [],
      );
      expect(lookup).not.toHaveBeenCalled();
    },
  );

  test.each([
    ["2001:db8::1", [{ host: "[2001:db8::1]", port: null }]],
    [
      "2001:db8::1:8080",
      [
        { host: "[2001:db8::1:8080]", port: null },
        { host: "[2001:db8::1]:8080", port: "8080" },
      ],
    ],
    [
      "2001:db8:0:0:0:0:0:1:443",
      [{ host: "[2001:db8:0:0:0:0:0:1]:443", port: "443" }],
    ],
    // Its last group is no port: 0, more than 65535, or not a number.
    ["2001:db8::1:0", [{ host: "[2001:db8::1:0]", port: null }]],
    ["2001:db8::1:abcd", [{ host: "[2001:db8::1:abcd]", port: null }]],
    ["::1", [{ host: "[::1]", port: null }]],
    ["a:b:c", []],
    ["fe80::1%eth0", []],
  ])("%s reads as %j", (text, readings) => {
    expect(bracketedReadingsOf(text)).toEqual(readings);
  });

  test("a start with an IPv6 address without brackets stops before Compose starts anything, and says the line to write", async () => {
    const result = await runWith({
      config: TEMPLATE.replace("HOST=localhost", "HOST=2001:db8::1"),
    });

    expect(result.code).toBe(1);
    expect(
      result.lines.filter((line) => {
        return line.startsWith("  ✗ ");
      }),
    ).toEqual([
      "  ✗ HOST in config.env is 2001:db8::1, an IPv6 address without the brackets a web address needs around one, so no browser can open OneUptime at it. Write HOST=[2001:db8::1].",
    ]);
    expect(result.lines.slice(-2)[0]).toContain("OneUptime did not start.");
    // config.env is the person's to change: the start never rewrites HOST.
    expect(result.config).toContain("\nHOST=2001:db8::1\n");
  });

  test("a start with the address in brackets and a port goes on", async () => {
    const result = await runWith({
      config: TEMPLATE.replace(
        "HOST=localhost",
        "HOST=[2001:db8::1]:8080",
      ).replace("ONEUPTIME_HTTP_PORT=80", "ONEUPTIME_HTTP_PORT=8080"),
      docker: healthyDocker({
        "docker compose config": answered(
          JSON.stringify(renderedConfig({ http: "8080" })),
        ),
      }),
    });

    expect(result.code).toBe(0);
    expect(
      result.lines.filter((line) => {
        return (
          !line.startsWith("  ✓ ") &&
          line !== "Checking this server before OneUptime starts:"
        );
      }),
    ).toEqual([]);
  });
});

/*
 * HOST's name is a domain name (#8877): the letters a to z, digits, '-' and
 * '_', in parts of 1 to 63 characters between single dots that neither start
 * nor end with '-', and one final dot at most - the rule the app reads HOST
 * by as it starts (HOST_REGEX in packages/Common/Types/API/Hostname.ts). A
 * name such as oneuptime,example.com (a comma typed for a dot) got past the
 * start: its DNS lookup only warned, and then every service stopped as it
 * started, with "Hostname oneuptime,example.com is not in valid format" in
 * logs only `npm run doctor` printed, while npm start waited for a status
 * check that never answered. Now the start stops first, and says why.
 */
describe("HOST's name is a domain name", () => {
  const stock = [
    "HTTP_PROTOCOL=http",
    "PROVISION_SSL=false",
    "ONEUPTIME_HTTP_PORT=80",
    "TRUSTED_PROXY_HOPS=1",
  ];

  function findingsFor(host) {
    return hostFindings(
      settingsWith(stock.concat([`HOST=${host}`])),
      INTERFACES,
    );
  }

  const LONGEST_PART = "a".repeat(63);
  const TOO_LONG_PART = "a".repeat(64);

  // Every name the app takes, with a port and without one: nothing is said.
  test.each([
    "oneuptime.example.com",
    "one_uptime.example.com",
    "oneuptime-1.example.com",
    "ONEUPTIME.Example.COM",
    "oneuptime",
    "oneuptime.example.com.",
    "xn--bcher-kva.example",
    "status.xn--r8jz45g.xn--zckzah",
    `${LONGEST_PART}.example.com`,
    "1.example.com",
    "203.0.113.5",
    "_internal.example.com",
  ])("HOST=%s starts, with a port and without one", (host) => {
    expect(findingsFor(host)).toEqual([]);
    expect(findingsFor(`${host}:8080`)).toEqual([]);
  });

  test.each([
    [
      "oneuptime,example.com",
      'a domain name has the letters a to z, digits, hyphens and dots only, and "," is none of them',
    ],
    [
      "oneuptime.example.com!",
      'a domain name has the letters a to z, digits, hyphens and dots only, and "!" is none of them',
    ],
    [
      "admin@oneuptime.example.com",
      'a domain name has the letters a to z, digits, hyphens and dots only, and "@" is none of them',
    ],
    [
      "one*uptime,example!com",
      'a domain name has the letters a to z, digits, hyphens and dots only, and "*", "," and "!" are none of them',
    ],
    [
      "oneuptime;example,com,",
      'a domain name has the letters a to z, digits, hyphens and dots only, and ";" and "," are none of them',
    ],
    [
      "one_uptime-.example.com",
      'no part of a domain name starts or ends with a hyphen, and "one_uptime-" does',
    ],
    [
      "-oneuptime.example.com",
      'no part of a domain name starts or ends with a hyphen, and "-oneuptime" does',
    ],
    [
      "oneuptime.-example.com",
      'no part of a domain name starts or ends with a hyphen, and "-example" does',
    ],
    [
      `${TOO_LONG_PART}.example.com`,
      `a part of a domain name between its dots is 63 characters at most, and "${TOO_LONG_PART}" has 64`,
    ],
    ["oneuptime..example.com", "it has two dots in a row"],
    ["oneuptime.example.com..", "it has two dots in a row"],
    [".oneuptime.example.com", "it starts with a dot"],
    [".", "it starts with a dot"],
  ])("HOST=%s stops the start: %s", (host, why) => {
    expect(findingsFor(host)).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message: `HOST in config.env is ${host}, which is not a domain name: ${why}.`,
      },
    ]);
  });

  test("with a port, the name is the one it says is not a domain name", () => {
    expect(findingsFor("oneuptime,example.com:8080")).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message:
          'HOST in config.env is oneuptime,example.com:8080, and oneuptime,example.com is not a domain name: a domain name has the letters a to z, digits, hyphens and dots only, and "," is none of them.',
      },
    ]);
  });

  test("a port that is no port is said before the name", () => {
    expect(levelsOf(findingsFor("oneuptime,example.com:http"))).toEqual([
      "stop",
    ]);
    expect(findingsFor("oneuptime,example.com:http")[0].message).toContain(
      "but http is not a port.",
    );
  });

  test.each([
    ["bücher.example", "HOST=xn--bcher-kva.example"],
    ["bücher.example:8080", "HOST=xn--bcher-kva.example:8080"],
    ["Bücher.Example", "HOST=xn--bcher-kva.example"],
    ["status.例え.テスト", "HOST=status.xn--r8jz45g.xn--zckzah"],
  ])(
    "HOST=%s, with letters beyond a to z, stops with its ASCII form: %s",
    (host, line) => {
      expect(findingsFor(host)).toEqual([
        {
          id: "host-invalid",
          level: "stop",
          message: `HOST in config.env is ${host}, a domain name with letters beyond a to z, which OneUptime takes only in the ASCII form DNS writes it in. Write ${line}.`,
        },
      ]);
      // The line it gives is one the next start takes.
      expect(findingsFor(line.slice("HOST=".length))).toEqual([]);
    },
  );

  test("a name beyond ASCII with no ASCII form is said by its characters", () => {
    expect(findingsFor("bü,cher.example")).toEqual([
      {
        id: "host-invalid",
        level: "stop",
        message:
          'HOST in config.env is bü,cher.example, which is not a domain name: a domain name has the letters a to z, digits, hyphens and dots only, and "ü" and "," are none of them.',
      },
    ]);
  });

  test("every name it refuses is one the app refuses at its start, by the app's own rule", () => {
    const hostname = fs.readFileSync(
      path.join(REPO_ROOT, "packages/Common/Types/API/Hostname.ts"),
      "utf8",
    );
    const literal = /const HOST_REGEX: RegExp =\s*\/(.+)\/;/.exec(hostname);
    const appRule = new RegExp(literal[1]);

    for (const name of [
      "oneuptime,example.com",
      "one_uptime-.example.com",
      `${TOO_LONG_PART}.example.com`,
      "oneuptime..example.com",
      ".oneuptime.example.com",
      "bücher.example",
    ]) {
      expect({ name, app: appRule.test(name) }).toEqual({ name, app: false });
      expect({ name, preflight: nameProblemOf(name) === null }).toEqual({
        name,
        preflight: false,
      });
    }

    for (const name of [
      "oneuptime.example.com",
      "one_uptime.example.com",
      "oneuptime.example.com.",
      "xn--bcher-kva.example",
      `${LONGEST_PART}.example.com`,
    ]) {
      expect({ name, app: appRule.test(name) }).toEqual({ name, app: true });
      expect(nameProblemOf(name)).toBeNull();
    }
  });

  test("asciiNameOf gives only a name the rule takes", () => {
    expect(asciiNameOf("bücher.example")).toBe("xn--bcher-kva.example");
    expect(asciiNameOf("oneuptime.example.com")).toBeNull();
    expect(asciiNameOf("bü,cher.example")).toBeNull();
  });

  test.each([
    "oneuptime,example.com",
    "oneuptime,example.com:8080",
    "bücher.example",
    "[oneuptime.example.com]",
    "one_uptime-.example.com",
  ])("HOST=%s, which stops the start, is not looked up", async (host) => {
    const lookup = jest.fn(() => {
      return Promise.resolve("not-found");
    });

    expect(await dnsFindings(settingsWith([`HOST=${host}`]), lookup)).toEqual(
      [],
    );
    expect(lookup).not.toHaveBeenCalled();
  });

  test("a start with a comma typed for a dot stops before Compose starts anything, with one line and no DNS warning", async () => {
    const lookup = jest.fn(() => {
      return Promise.resolve("not-found");
    });
    const result = await runWith({
      config: TEMPLATE.replace("HOST=localhost", "HOST=oneuptime,example.com"),
      lookupHost: lookup,
    });

    expect(result.code).toBe(1);
    expect(
      result.lines.filter((line) => {
        return line.startsWith("  ✗ ") || line.startsWith("  ! ");
      }),
    ).toEqual([
      '  ✗ HOST in config.env is oneuptime,example.com, which is not a domain name: a domain name has the letters a to z, digits, hyphens and dots only, and "," is none of them.',
    ]);
    expect(result.lines.slice(-2)[0]).toContain("OneUptime did not start.");
    expect(lookup).not.toHaveBeenCalled();
    // config.env is the person's to change: the start never rewrites HOST.
    expect(result.config).toContain("\nHOST=oneuptime,example.com\n");
  });
});

describe("IMAGE_REGISTRY, the registry every image comes from (#12978)", () => {
  const withRegistry = (value) => {
    return TEMPLATE.replace(
      "\nIMAGE_REGISTRY=\n",
      `\nIMAGE_REGISTRY=${value}\n`,
    );
  };

  test("config.example.env ships it empty: Docker Hub, as before", () => {
    expect(TEMPLATE).toContain("\nIMAGE_REGISTRY=\n");
  });

  test("a web address stops the start before Compose refuses every image's name, and says the line to write", async () => {
    const result = await runWith({
      config: withRegistry("https://registry.example.com/"),
    });

    expect(result.code).toBe(1);
    expect(
      result.lines.filter((line) => {
        return line.startsWith("  ✗ ") || line.includes("IMAGE_REGISTRY");
      }),
    ).toEqual([
      "  ✗ IMAGE_REGISTRY in config.env is https://registry.example.com/. Write the registry alone, without https://, as images name it: IMAGE_REGISTRY=registry.example.com. https://oneuptime.com/docs/installation/air-gapped#use-your-own-registry",
    ]);
    expect(result.lines.slice(-2)[0]).toContain("OneUptime did not start.");
    // config.env is the person's to change.
    expect(result.config).toContain(
      "\nIMAGE_REGISTRY=https://registry.example.com/\n",
    );
  });

  test("a registry, with a port and a path, starts with nothing said", async () => {
    const result = await runWith({
      config: withRegistry("registry.example.com:5000/oneuptime"),
    });

    expect(result.code).toBe(0);
    expect(
      result.lines.filter((line) => {
        return line.includes("IMAGE_REGISTRY");
      }),
    ).toEqual([]);
  });
});

describe("Docker and Docker Compose", () => {
  test.each([
    [
      {
        error: Object.assign(new Error("spawn docker ENOENT"), {
          code: "ENOENT",
        }),
      },
      "not-installed",
    ],
    [
      {
        error: Object.assign(new Error("spawnSync docker ETIMEDOUT"), {
          code: "ETIMEDOUT",
        }),
      },
      "not-running",
    ],
    [
      {
        status: 1,
        stderr:
          "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock",
      },
      "permission",
    ],
    [
      {
        status: 1,
        stderr:
          "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
      },
      "not-running",
    ],
    [
      {
        status: 1,
        stderr:
          "error during connect: Get http://...: open //./pipe/docker_engine",
      },
      "not-running",
    ],
    [{ status: 1, stderr: "something else" }, "other"],
  ])("a failed docker info (%p) is %s", (result, failure) => {
    expect(dockerFailureOf(result)).toBe(failure);
  });

  test.each([
    [
      "not-installed",
      { error: Object.assign(new Error("ENOENT"), { code: "ENOENT" }) },
    ],
    [
      "permission",
      { status: 1, stderr: "Got permission denied while trying to connect" },
    ],
    [
      "not-running",
      {
        status: 1,
        stderr:
          "Cannot connect to the Docker daemon at unix:///var/run/docker.sock.",
      },
    ],
  ])("%s stops the start, saying what to do", (failure, result) => {
    const docker = commands({ "docker info": result });
    const found = dockerFindings(docker.runCommand);

    expect(found.docker).toBeNull();
    expect(found.findings).toEqual([
      {
        id: "docker-unavailable",
        level: "stop",
        message: DOCKER_MESSAGES[failure],
      },
    ]);
    // Nothing else is asked of a Docker that does not answer.
    expect(docker.calls).toHaveLength(1);
  });

  test("the messages say what to run", () => {
    expect(DOCKER_MESSAGES.permission).toContain(
      "sudo usermod -aG docker $USER, sign out and back in",
    );
    // Started for this boot and every one after it, not for this boot alone (#12846).
    expect(DOCKER_MESSAGES["not-running"]).toContain(
      "sudo systemctl enable --now docker",
    );
    expect(DOCKER_MESSAGES["not-running"]).not.toContain("systemctl start");
    expect(
      new URL(DOCKER_MESSAGES["not-installed"].match(/https:\/\/\S+?(?=\))/)[0])
        .origin,
    ).toBe("https://docs.docker.com");
  });

  test("another failure names what Docker said", () => {
    const docker = commands({
      "docker info": {
        status: 1,
        stderr: "\nError response from daemon: bad things\n",
      },
    });

    expect(dockerFindings(docker.runCommand).findings).toEqual([
      {
        id: "docker-unavailable",
        level: "stop",
        message:
          "Docker did not answer (Error response from daemon: bad things). Check that it runs with docker info, then run npm start again.",
      },
    ]);
  });

  test("Docker without the Compose v2 plugin stops the start", () => {
    for (const compose of [
      { status: 1, stderr: "docker: 'compose' is not a docker command." },
      answered(""),
      answered("1.29.2"),
    ]) {
      const docker = commands(
        healthyDocker({ "docker compose version": compose }),
      );
      const found = dockerFindings(docker.runCommand);

      expect(levelsOf(found.findings)).toEqual(["stop"]);
      expect(found.findings[0].message).toContain(
        "Docker Compose v2 is missing: Docker cannot run the docker compose command.",
      );
      expect(found.findings[0].message).toContain(
        "The older docker-compose command is not enough.",
      );
    }
  });

  test("a working Docker is named with its Compose, and what it has is read", () => {
    const found = dockerFindings(commands(healthyDocker()).runCommand);

    expect(found.findings).toEqual([
      {
        id: "docker-ok",
        level: "ok",
        message: "Docker 29.8.1 with Docker Compose 5.5.1.",
      },
    ]);
    expect(found.docker).toEqual({
      version: "29.8.1",
      memoryBytes: 16000000000,
      rootDirectory: "/var/lib/docker",
    });
  });

  test("Compose's v prefix is dropped, as Docker Desktop prints it", () => {
    const found = dockerFindings(
      commands(
        healthyDocker({
          "docker compose version": answered("v2.29.7-desktop.1\n"),
        }),
      ).runCommand,
    );

    expect(found.findings[0].message).toBe(
      "Docker 29.8.1 with Docker Compose 2.29.7-desktop.1.",
    );
  });

  test("a Docker older than 20.10 is said, and the start goes on", () => {
    const found = dockerFindings(
      commands(
        healthyDocker({
          "docker info": answered("19.03.15|16000000000|/var/lib/docker"),
        }),
      ).runCommand,
    );

    expect(found.findings).toEqual([
      {
        id: "docker-outdated",
        level: "warn",
        message:
          "Docker 19.03.15 is older than OneUptime is tested with (20.10 and later). Update Docker if anything fails to start.",
      },
    ]);
  });
});

describe("Docker at boot (#12846)", () => {
  // A Linux server started by systemd, named server-1.
  const SERVER = { platform: "linux", hostname: "server-1", systemd: true };
  const SHOW =
    "systemctl show docker.service --property=ActiveState --property=UnitFileState";
  // Each with its id, as the doctor's findings have (#12821).
  const DOCKER_OK = {
    id: "docker-ok",
    level: "ok",
    message: "Docker 29.8.1 with Docker Compose 5.5.1.",
  };
  const COULD_NOT_TELL = (reason) => {
    return {
      id: "docker-boot-unknown",
      level: "note",
      message: `Could not tell whether Docker starts at boot: ${reason}. OneUptime comes back after a reboot only if Docker does, so make sure it starts at every boot.`,
    };
  };

  // docker info for the Docker of a server named `name`.
  const infoOf = (name, securityOptions) => {
    return answered(
      `29.8.1|16000000000|/var/lib/docker|${name}|${securityOptions || "[name=apparmor name=seccomp,profile=builtin name=cgroupns]"}\n`,
    );
  };

  // server-1's Docker, run by docker.service in `unitFileState`.
  const dockerAt = (unitFileState, overrides) => {
    return commands(
      healthyDocker(
        Object.assign(
          {
            "docker info": infoOf("server-1"),
            "systemctl show": answered(
              `ActiveState=active\nUnitFileState=${unitFileState}\n`,
            ),
          },
          overrides || {},
        ),
      ),
    );
  };

  const linesOf = (docker) => {
    return docker.calls.map((call) => {
      return call.line;
    });
  };

  test.each(["disabled", "enabled-runtime", "linked", "linked-runtime"])(
    "docker.service %s: OneUptime would not come back after a reboot, and the line names sudo systemctl enable docker; nothing is changed",
    (state) => {
      const docker = dockerAt(state);
      const found = dockerFindings(docker.runCommand, SERVER);

      expect(found.findings).toEqual([
        DOCKER_OK,
        {
          id: "docker-boot-disabled",
          level: "warn",
          message: `Docker does not start at boot (docker.service is ${state}), so OneUptime will not come back after a reboot: run sudo systemctl enable docker.`,
        },
      ]);
      // systemd is asked, without root, and nothing else is run.
      expect(
        linesOf(docker).filter((line) => {
          return line.startsWith("sudo") || line.startsWith("systemctl");
        }),
      ).toEqual([SHOW]);
      // The doctor says the same.
      expect(
        dockerFindings(
          dockerAt(state).runCommand,
          Object.assign({ untold: true }, SERVER),
        ).findings,
      ).toEqual(found.findings);
    },
  );

  test.each(["masked", "masked-runtime"])(
    "a %s docker.service is unmasked, then enabled",
    (state) => {
      const found = dockerFindings(dockerAt(state).runCommand, SERVER);

      expect(found.findings).toEqual([
        DOCKER_OK,
        {
          id: "docker-boot-masked",
          level: "warn",
          message: `Docker does not start at boot (docker.service is ${state}), so OneUptime will not come back after a reboot: run sudo systemctl unmask docker, then sudo systemctl enable docker.`,
        },
      ]);
    },
  );

  test("an enabled docker.service says nothing more, and what Docker has is read as before", () => {
    const docker = dockerAt("enabled");
    const found = dockerFindings(
      docker.runCommand,
      Object.assign({ untold: true }, SERVER),
    );

    expect(found.findings).toEqual([DOCKER_OK]);
    expect(found.docker).toEqual({
      version: "29.8.1",
      memoryBytes: 16000000000,
      rootDirectory: "/var/lib/docker",
    });
    expect(linesOf(docker)).toContain(SHOW);
  });

  test.each([
    ["Docker Desktop", { "docker info": infoOf("docker-desktop") }, SERVER],
    ["a Docker on another server", { "docker info": infoOf("db-7") }, SERVER],
    [
      "a docker info that names no server",
      { "docker info": answered("29.8.1|16000000000|/var/lib/docker\n") },
      SERVER,
    ],
    ["a Mac", {}, Object.assign({}, SERVER, { platform: "darwin" })],
  ])(
    "%s: systemd is not asked, and neither npm start nor the doctor says a thing about it",
    (name, overrides, host) => {
      for (const untold of [false, true]) {
        const docker = dockerAt("disabled", overrides);
        const found = dockerFindings(
          docker.runCommand,
          Object.assign({ untold: untold }, host),
        );

        expect(found.findings).toEqual([DOCKER_OK]);
        expect(
          linesOf(docker).filter((line) => {
            return line.startsWith("systemctl");
          }),
        ).toEqual([]);
      }
    },
  );

  test.each([
    [
      "a server systemd did not start",
      {},
      Object.assign({}, SERVER, { systemd: false }),
      "this server does not run systemd",
      false,
    ],
    [
      "a rootless Docker",
      {
        "docker info": infoOf(
          "server-1",
          "[name=seccomp,profile=builtin name=rootless name=cgroupns]",
        ),
      },
      SERVER,
      "it runs rootless, as a user's service",
      false,
    ],
    [
      "a Docker systemd does not run, as from a snap",
      {
        "systemctl show": answered("ActiveState=inactive\nUnitFileState=\n"),
      },
      SERVER,
      "systemd does not run it as docker.service",
      true,
    ],
    [
      "a docker.service that may start at boot or not",
      {
        "systemctl show": answered(
          "ActiveState=active\nUnitFileState=generated\n",
        ),
      },
      SERVER,
      "docker.service is generated",
      true,
    ],
    [
      "a systemctl that fails",
      {
        "systemctl show": {
          status: 1,
          stdout: "",
          stderr: "Failed to connect to bus: No such file or directory\n",
        },
      },
      SERVER,
      "systemctl said Failed to connect to bus: No such file or directory",
      true,
    ],
  ])(
    "%s: npm start says nothing of it, and the doctor says it could not tell",
    (name, overrides, host, reason, asked) => {
      const docker = dockerAt("disabled", overrides);

      expect(dockerFindings(docker.runCommand, host).findings).toEqual([
        DOCKER_OK,
      ]);
      expect(linesOf(docker).indexOf(SHOW) !== -1).toBe(asked);
      expect(
        dockerFindings(
          dockerAt("disabled", overrides).runCommand,
          Object.assign({ untold: true }, host),
        ).findings,
      ).toEqual([DOCKER_OK, COULD_NOT_TELL(reason)]);
    },
  );

  test("npm start on a server whose docker.service is disabled says so, and OneUptime starts", async () => {
    const result = await runWith({
      config: TEMPLATE,
      docker: healthyDocker({
        "docker info": infoOf("server-1"),
        "systemctl show": answered(
          "ActiveState=active\nUnitFileState=disabled\n",
        ),
      }),
      host: SERVER,
    });

    expect(result.code).toBe(0);
    expect(result.lines).toContain(
      "  ! Docker does not start at boot (docker.service is disabled), so OneUptime will not come back after a reboot: run sudo systemctl enable docker.",
    );
  });
});

describe("memory and disk", () => {
  test("below 8 GB of memory is said, with the low-RAM override that runs in 4 to 8 GB; at or above it is fine", () => {
    // The one setting that keeps it on, as the guide and the doctor say too (#12848).
    expect(resourceFindings(3.84 * GB, null, "/var/lib/docker")).toEqual([
      {
        id: "memory-low",
        level: "warn",
        message:
          "Docker has 3.8 GB of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop. To run monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry, set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env, then run npm start again.",
      },
    ]);
    // When the question after it asks, the line says the memory alone, under the same id (#12821).
    expect(resourceFindings(3.84 * GB, null, "", { offering: true })).toEqual([
      {
        id: "memory-low",
        level: "warn",
        message:
          "Docker has 3.8 GB of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop.",
      },
    ]);
    expect(LOW_RAM_COMPOSE_FILE).toBe(
      "docker-compose.yml:docker-compose.low-ram.yml",
    );
    // An 8 GB server reports a little less than 8 GB.
    expect(resourceFindings(7.7 * GB, null, "")).toEqual([
      { id: "memory-ok", level: "ok", message: "7.7 GB of memory." },
    ]);
    expect(MINIMUM_MEMORY_BYTES).toBeLessThan(7.7 * GB);
    expect(MINIMUM_MEMORY_BYTES).toBeGreaterThan(6 * GB);
  });

  test("below 8 GB with the low-RAM override already in COMPOSE_FILE, it is not offered again", () => {
    for (const compose of [
      { file: LOW_RAM_COMPOSE_FILE },
      {
        file: "docker-compose.yml;docker-compose.low-ram.yml",
        separator: ";",
      },
      // Turned on by ONEUPTIME_COMPOSE_OVERLAY: the files the loader hands Compose.
      { file: LOW_RAM_COMPOSE_FILE, offering: true },
    ]) {
      expect(resourceFindings(3.84 * GB, null, "", compose)).toEqual([
        {
          id: "memory-low",
          level: "warn",
          message:
            "Docker has 3.8 GB of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop. The low-RAM profile (docker-compose.low-ram.yml) is on, so OneUptime runs monitoring, status pages, incidents and on-call within it, without telemetry.",
        },
      ]);
    }
    // Another overlay is no reason not to offer it.
    expect(
      resourceFindings(3.84 * GB, null, "", {
        file: "docker-compose.yml:docker-compose.scale.yml",
      })[0].message,
    ).toContain("set ONEUPTIME_COMPOSE_OVERLAY=low-ram and");
  });

  test("the offered COMPOSE_FILE names files the repository has", () => {
    for (const file of LOW_RAM_COMPOSE_FILE.split(":")) {
      expect(fs.existsSync(path.join(REPO_ROOT, file))).toBe(true);
    }
  });

  test("below 20 GB free where Docker keeps its data is said, with the guide's section on a larger disk (#12919)", () => {
    expect(resourceFindings(0, 12 * GB, "/var/lib/docker")).toEqual([
      {
        id: "disk-below-recommended",
        level: "warn",
        message: `Only 12 GB free at /var/lib/docker, where Docker keeps its images and data. OneUptime's images take about 15 GB and its databases grow with your data: free up space or give them a larger disk (${DATA_DISK_URL}), or OneUptime may stop when the disk fills.`,
      },
    ]);
    expect(resourceFindings(0, 120 * GB, "/var/lib/docker")).toEqual([
      {
        id: "disk-ok",
        level: "ok",
        message: "120 GB free for Docker's images and data.",
      },
    ]);
    expect(MINIMUM_FREE_DISK_BYTES).toBe(20 * GB);
  });

  test("less than a fifth of the disk free is said too, as ClickHouse's own finding has it (#12919)", () => {
    expect(LOW_FREE_SHARE).toBe(0.2);
    // 60 GB of a 400 GB disk: 15%.
    expect(
      resourceFindings(0, 60 * GB, "/var/lib/docker", null, 400 * GB),
    ).toEqual([
      {
        id: "disk-share-low",
        level: "warn",
        message: `Only 60 GB free at /var/lib/docker, 15% of its disk, where Docker keeps its images and data. OneUptime's databases grow with your data: free up space or give them a larger disk (${DATA_DISK_URL}), or OneUptime may stop when the disk fills.`,
      },
    ]);
    // Just under a fifth is said as 19%.
    expect(
      resourceFindings(0, 79.6 * GB, "/var/lib/docker", null, 400 * GB)[0]
        .message,
    ).toContain(", 19% of its disk,");
    // A fifth and more passes, and so does a disk whose size df did not say.
    expect(
      resourceFindings(0, 80 * GB, "/var/lib/docker", null, 400 * GB),
    ).toEqual([
      {
        id: "disk-ok",
        level: "ok",
        message: "80 GB free for Docker's images and data.",
      },
    ]);
    expect(resourceFindings(0, 60 * GB, "/var/lib/docker", null, null)).toEqual(
      [
        {
          id: "disk-ok",
          level: "ok",
          message: "60 GB free for Docker's images and data.",
        },
      ],
    );
    // Below 20 GB, the line it always was.
    expect(
      resourceFindings(0, 12 * GB, "/var/lib/docker", null, 400 * GB)[0]
        .message,
    ).toContain(
      "Only 12 GB free at /var/lib/docker, where Docker keeps its images and data. OneUptime's images take about 15 GB",
    );
  });

  test("what cannot be read is not said", () => {
    expect(resourceFindings(0, null, "/var/lib/docker")).toEqual([]);
  });

  test("free space is read from df's POSIX output, and a path df cannot read is no answer", () => {
    const docker = commands(healthyDocker());

    expect(freeDiskBytes(docker.runCommand, "/var/lib/docker")).toBe(
      117187500 * 1024,
    );
    expect(docker.calls[0].line).toBe("df -Pk -- /var/lib/docker");
    expect(
      freeDiskBytes(
        commands({
          "df -Pk": {
            status: 1,
            stderr: "df: /var/lib/docker: No such file or directory",
          },
        }).runCommand,
        "/var/lib/docker",
      ),
    ).toBeNull();
    expect(freeDiskBytes(commands({}).runCommand, "")).toBeNull();
  });

  test("the real df answers for the root of this machine", () => {
    const real = (command, args) => {
      return spawnSync(command, args, { encoding: "utf8" });
    };

    expect(freeDiskBytes(real, "/")).toBeGreaterThan(0);
  });
});

describe("npm start and the disk Docker keeps OneUptime's data on (#12919)", () => {
  const HEADER = "Filesystem 1024-blocks Used Available Capacity Mounted on";
  const mounted = (lines) => {
    return answered(`${[HEADER].concat(lines).join("\n")}\n`);
  };
  // A data root on a 30 GB system disk with 25 GB free, and a 500 GB disk at /data.
  const ROOT = "/dev/nvme0n1p1 29296875 4882813 24414062 17% /";
  const DATA = "/dev/nvme1n1 488281250 9765625 478515625 2% /data";

  test("a data root on a small disk while a larger one is mounted: the larger disk and the guide's section are named, and OneUptime starts", async () => {
    const result = await runWith({
      config: TEMPLATE,
      docker: healthyDocker({
        "df -Pk -- /var/lib/docker": mounted([ROOT]),
        "df -Pkl": mounted([ROOT, "tmpfs 3274240 0 3274240 0% /dev/shm", DATA]),
      }),
    });

    expect(result.code).toBe(0);
    expect(result.lines).toContain(
      "  ✓ 25 GB free for Docker's images and data.",
    );
    expect(result.lines).toContain(
      `  ! Docker keeps its data at /var/lib/docker, on a disk of 30 GB, while /data has 490 GB free. OneUptime's databases grow with your data: give them the larger disk, as the guide says: ${DATA_DISK_URL}`,
    );
  });

  test("less than a fifth of a large disk free: said, with the guide's section, and df lists no other disk", async () => {
    const docker = healthyDocker({
      // 60 GB free of 500 GB: 12%.
      "df -Pk -- /var/lib/docker": mounted([
        "/dev/vda1 488281250 429687500 58593750 88% /",
      ]),
    });
    const result = await runWith({ config: TEMPLATE, docker: docker });

    expect(result.code).toBe(0);
    expect(result.lines).toContain(
      `  ! Only 60 GB free at /var/lib/docker, 12% of its disk, where Docker keeps its images and data. OneUptime's databases grow with your data: free up space or give them a larger disk (${DATA_DISK_URL}), or OneUptime may stop when the disk fills.`,
    );
    expect(
      result.lines.filter((line) => {
        return line.indexOf("on a disk of") !== -1;
      }),
    ).toEqual([]);
  });

  test("the healthy server of these tests says its disk passes, and df lists no other disk", async () => {
    const answers = commands(healthyDocker());

    expect(dockerFindings(answers.runCommand).docker.rootDirectory).toBe(
      "/var/lib/docker",
    );

    const result = await runWith({ config: TEMPLATE });

    expect(result.lines).toContain(
      "  ✓ 120 GB free for Docker's images and data.",
    );
  });
});

describe("the ports the stack publishes", () => {
  test("every port docker-compose.yml publishes, with the setting that moves it", () => {
    const config = renderedConfig();
    const found = publishedPortsOf(config, servicesToStart(config, ""));

    expect(
      found.map((port) => {
        return `${port.service} ${port.address || "*"}:${port.port} ${port.entry.setting}`;
      }),
    ).toEqual([
      "postgres 127.0.0.1:5400 DATABASE_PUBLISHED_PORT",
      "ingress *:80 ONEUPTIME_HTTP_PORT",
      "ingress *:443 STATUS_PAGE_HTTPS_PORT",
      "probe-1 *:3874 GLOBAL_PROBE_1_PORT",
      "browser-runner 127.0.0.1:4100 GLOBAL_PROBE_1_BROWSER_RUNNER_PORT",
    ]);
  });

  test("--services starts those services and what they depend on, and only their ports count", () => {
    const config = renderedConfig();

    expect(servicesToStart(config, "app")).toEqual(["app", "postgres"]);
    expect(servicesToStart(config, "ingress probe-1")).toEqual([
      "ingress",
      "clickhouse",
      "postgres",
      "valkey",
      "probe-1",
    ]);
    expect(servicesToStart(config, "no-such-service")).toEqual([]);
    expect(servicesToStart(config, undefined)).toEqual(
      Object.keys(config.services),
    );
  });

  test("this install's running containers, from either JSON Compose prints", () => {
    const lines = [
      JSON.stringify({
        Service: "ingress",
        State: "running",
        Publishers: [
          {
            URL: "0.0.0.0",
            TargetPort: 7849,
            PublishedPort: 80,
            Protocol: "tcp",
          },
          { URL: "::", TargetPort: 7849, PublishedPort: 80, Protocol: "tcp" },
        ],
      }),
      JSON.stringify({ Service: "probe-1", State: "running", Publishers: [] }),
      JSON.stringify({ Service: "app", State: "exited", Publishers: [] }),
    ];
    const expected = { services: ["ingress", "probe-1"], ports: [80, 80] };

    expect(runningServicesOf(lines.join("\n"))).toEqual(expected);
    expect(
      runningServicesOf(
        JSON.stringify(
          lines.map((line) => {
            return JSON.parse(line);
          }),
        ),
      ),
    ).toEqual(expected);
    expect(runningServicesOf("")).toEqual({ services: [], ports: [] });
    expect(runningServicesOf("not json")).toEqual({ services: [], ports: [] });
  });

  test("a port published on every address is tried on both loopback addresses; one on an address, there", () => {
    expect(addressesToTry("")).toEqual(["127.0.0.1", "::1"]);
    expect(addressesToTry("0.0.0.0")).toEqual(["127.0.0.1", "::1"]);
    expect(addressesToTry("127.0.0.1")).toEqual(["127.0.0.1"]);
    expect(addressesToTry("[::1]")).toEqual(["::1"]);
  });

  async function portsWith(docker, inUse, env) {
    return portFindings({
      runCommand: commands(docker).runCommand,
      isPortInUse: portsInUse(inUse).isPortInUse,
      env: env || {},
    });
  }

  test("all free: one line naming them", async () => {
    expect(await portsWith(healthyDocker(), [])).toEqual([
      { level: "ok", message: "Ports 80, 443, 3874, 4100 and 5400 are free." },
    ]);
  });

  test("the port of the synthetic monitors' browsers taken by another program is said and stops nothing: the rest of OneUptime runs without them (#16934)", async () => {
    expect(await portsWith(healthyDocker(), ["127.0.0.1:4100"])).toEqual([
      {
        level: "warn",
        message:
          "Port 4100 of 127.0.0.1 is already in use by another program, and browser-runner, which runs the browsers of synthetic monitors, listens on it. Stop that program, or set GLOBAL_PROBE_1_BROWSER_RUNNER_PORT in config.env to a free port, such as GLOBAL_PROBE_1_BROWSER_RUNNER_PORT=4110. Until then OneUptime runs, but its probe checks no synthetic monitor.",
      },
    ]);
  });

  test("port 80 taken by another program stops the start, naming the setting and a free value", async () => {
    expect(await portsWith(healthyDocker(), ["127.0.0.1:80"])).toEqual([
      {
        level: "stop",
        message:
          "Port 80 is already in use by another program, and OneUptime's ingress needs it. Stop that program, or set ONEUPTIME_HTTP_PORT in config.env to a free port, such as ONEUPTIME_HTTP_PORT=8080.",
      },
    ]);
  });

  test("a port taken only over IPv6 is taken", async () => {
    expect(levelsOf(await portsWith(healthyDocker(), ["::1:443"]))).toEqual([
      "stop",
    ]);
  });

  test("a container of another project is named", async () => {
    const findings = await portsWith(
      healthyDocker({
        "docker ps --filter publish=443": answered("caddy-1\n"),
      }),
      ["127.0.0.1:443"],
    );

    expect(findings).toEqual([
      {
        level: "stop",
        message:
          "Port 443 is already in use by the container caddy-1, and OneUptime's ingress serves HTTPS on it. Stop that container, or set STATUS_PAGE_HTTPS_PORT in config.env to a free port, such as STATUS_PAGE_HTTPS_PORT=8443.",
      },
    ]);
  });

  test("PostgreSQL's port and the probe's say what each is for", async () => {
    const findings = await portsWith(healthyDocker(), [
      "127.0.0.1:5400",
      "127.0.0.1:3874",
    ]);

    expect(findings).toEqual([
      {
        level: "stop",
        message:
          "Port 5400 of 127.0.0.1 is already in use by another program, and OneUptime publishes PostgreSQL there for npm run backup. Stop that program, or set DATABASE_PUBLISHED_PORT in config.env to a free port, such as DATABASE_PUBLISHED_PORT=5401.",
      },
      {
        level: "stop",
        message:
          "Port 3874 is already in use by another program, and the bundled probe listens on it. Stop that program, or set GLOBAL_PROBE_1_PORT in config.env to a free port, such as GLOBAL_PROBE_1_PORT=3884.",
      },
    ]);
  });

  test("ports this install's own containers hold are fine: npm start recreates them", async () => {
    const ps = [
      JSON.stringify({
        Service: "ingress",
        State: "running",
        Publishers: [
          {
            URL: "0.0.0.0",
            TargetPort: 7849,
            PublishedPort: 80,
            Protocol: "tcp",
          },
          {
            URL: "0.0.0.0",
            TargetPort: 7850,
            PublishedPort: 443,
            Protocol: "tcp",
          },
        ],
      }),
      JSON.stringify({
        Service: "postgres",
        State: "running",
        Publishers: [
          {
            URL: "127.0.0.1",
            TargetPort: 5432,
            PublishedPort: 5400,
            Protocol: "tcp",
          },
        ],
      }),
      JSON.stringify({ Service: "probe-1", State: "running", Publishers: [] }),
      JSON.stringify({
        Service: "browser-runner",
        State: "running",
        Publishers: [],
      }),
    ].join("\n");
    const probes = portsInUse([
      "127.0.0.1:80",
      "127.0.0.1:443",
      "127.0.0.1:5400",
      "127.0.0.1:3874",
      "127.0.0.1:4100",
    ]);
    const findings = await portFindings({
      runCommand: commands(healthyDocker({ "docker compose ps": answered(ps) }))
        .runCommand,
      isPortInUse: probes.isPortInUse,
      env: {},
    });

    expect(findings).toEqual([
      {
        level: "ok",
        message:
          "Ports 80, 443, 3874, 4100 and 5400 are free or used by this OneUptime.",
      },
    ]);
    // Its own ports are not even tried.
    expect(probes.asked).toEqual([]);
  });

  test("a moved ingress is checked where config.env moves it", async () => {
    const probes = portsInUse([]);

    await portFindings({
      runCommand: commands(
        healthyDocker({
          "docker compose config": answered(
            JSON.stringify(
              renderedConfig({ http: "8080", ingressAddress: "127.0.0.1" }),
            ),
          ),
        }),
      ).runCommand,
      isPortInUse: probes.isPortInUse,
      env: {},
    });

    expect(probes.asked).toContain("127.0.0.1:8080");
    expect(probes.asked).not.toContain("127.0.0.1:80");
    expect(probes.asked).not.toContain("::1:8080");
  });

  test("--services=app checks PostgreSQL's port and not the ingress's", async () => {
    const probes = portsInUse([]);

    await portFindings({
      runCommand: commands(healthyDocker()).runCommand,
      isPortInUse: probes.isPortInUse,
      env: { npm_config_services: "app" },
    });

    expect(probes.asked).toEqual(["127.0.0.1:5400"]);
  });

  test("Compose renders with config.env's settings, in the install's folder", async () => {
    const docker = commands(healthyDocker());

    await portFindings({
      runCommand: docker.runCommand,
      isPortInUse: portsInUse([]).isPortInUse,
      env: { COMPOSE_PROJECT_NAME: "my-oneuptime", HOST: "x" },
    });

    const config = docker.calls.find((call) => {
      return call.line === "docker compose config --format json";
    });

    expect(config.options.env.COMPOSE_PROJECT_NAME).toBe("my-oneuptime");
    expect(
      docker.calls.some((call) => {
        return call.line === "docker compose ps --format json";
      }),
    ).toBe(true);
  });

  test("files Compose cannot render say nothing here: Compose says what is wrong as it starts", async () => {
    expect(
      await portsWith(
        healthyDocker({
          "docker compose config": { status: 15, stderr: "yaml: line 3" },
        }),
        ["127.0.0.1:80"],
      ),
    ).toEqual([]);
    expect(
      await portsWith(
        healthyDocker({ "docker compose config": answered("{not json") }),
        ["127.0.0.1:80"],
      ),
    ).toEqual([]);
  });

  /*
   * The bundled global Runner publishes no port: unlike the shared Runner it
   * replaced, it is on OneUptime's own network, not the host's. The
   * ingress's fourth is 7848, for this server's own requests while it takes
   * the PROXY protocol (#12980).
   */
  test("the published ports it knows are every port the ingress, PostgreSQL and the probes publish", () => {
    expect(
      PUBLISHED_PORTS.map((entry) => {
        return entry.service;
      }),
    ).toEqual([
      "ingress",
      "ingress",
      "ingress",
      "ingress",
      "postgres",
      "probe-1",
      "browser-runner",
      "probe-2",
    ]);
  });

  /*
   * 4317 is the OpenTelemetry default, which an OpenTelemetry Collector on
   * the same server most likely holds (#12977): the fix says how to close
   * OneUptime's too.
   */
  test("a taken OTLP over gRPC port says how to move it, or close it", async () => {
    const found = await portsWith(
      healthyDocker({
        "docker compose config": answered(
          JSON.stringify({
            services: {
              ingress: {
                ports: [
                  { target: 7849, published: "80" },
                  { target: 4317, published: "4317" },
                ],
              },
            },
          }),
        ),
      }),
      ["127.0.0.1:4317"],
    );

    expect(found).toEqual([
      {
        level: "stop",
        message:
          "Port 4317 is already in use by another program, and OneUptime's ingress takes OTLP over gRPC on it. Stop that program, or set ONEUPTIME_OTLP_GRPC_PORT in config.env to a free port, such as ONEUPTIME_OTLP_GRPC_PORT=14317. Or leave ONEUPTIME_OTLP_GRPC_PORT empty to close OneUptime's, if your exporters send OTLP over HTTP.",
      },
    ]);
  });

  /*
   * While INGRESS_PROXY_PROTOCOL is set, the ingress takes this server's own
   * requests on 127.0.0.1:7848 (#12980), which no setting moves.
   */
  test("a taken 7848, while the ingress takes the PROXY protocol, says to free it, or to turn the protocol off", async () => {
    const found = await portsWith(
      healthyDocker({
        "docker compose config": answered(
          JSON.stringify({
            services: {
              ingress: {
                ports: [
                  { target: 7849, published: "80" },
                  { target: 7848, published: "7848", host_ip: "127.0.0.1" },
                ],
              },
            },
          }),
        ),
      }),
      ["127.0.0.1:7848"],
    );

    expect(found).toEqual([
      {
        level: "stop",
        message:
          "Port 7848 of 127.0.0.1 is already in use by another program, and OneUptime's ingress takes this server's own requests on it while INGRESS_PROXY_PROTOCOL is set. Stop that program, then run npm start again. Or, with no load balancer in front that sends the PROXY protocol, leave INGRESS_PROXY_PROTOCOL empty in config.env.",
      },
    ]);
  });

  test("a closed OTLP over gRPC port, which Docker publishes on a loopback port it picks, is not checked", async () => {
    expect(
      await portsWith(
        healthyDocker({
          "docker compose config": answered(
            JSON.stringify({
              services: {
                ingress: {
                  ports: [{ target: 4317, host_ip: "127.0.0.1" }],
                },
              },
            }),
          ),
        }),
        ["127.0.0.1:4317"],
      ),
    ).toEqual([]);
  });

  test("whether a port is in use, asked of a real socket", async () => {
    const server = net.createServer();

    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    const port = server.address().port;

    try {
      expect(await defaultIsPortInUse("127.0.0.1", port)).toBe(true);
    } finally {
      await new Promise((resolve) => {
        server.close(resolve);
      });
    }

    expect(await defaultIsPortInUse("127.0.0.1", port)).toBe(false);
  });
});

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

describeWithCompose("the ports as Compose renders the shipped files", () => {
  test("docker-compose.yml with config.example.env publishes what the checks expect, on the defaults the guide's table gives", () => {
    const config = renderCompose(["docker-compose.yml"]);
    const found = publishedPortsOf(config, servicesToStart(config, ""));

    expect(
      found
        .map((port) => {
          return `${port.port} ${port.entry.setting}`;
        })
        .sort(),
    ).toEqual([
      "3874 GLOBAL_PROBE_1_PORT",
      "4100 GLOBAL_PROBE_1_BROWSER_RUNNER_PORT",
      "4317 ONEUPTIME_OTLP_GRPC_PORT",
      "443 STATUS_PAGE_HTTPS_PORT",
      "5400 DATABASE_PUBLISHED_PORT",
      "80 ONEUPTIME_HTTP_PORT",
    ]);
  });

  /*
   * PostgreSQL's host port was fixed at 5400 in docker-compose.yml: an
   * install whose server ran a PostgreSQL of its own could only stop it.
   * DATABASE_PUBLISHED_PORT moves it, still on 127.0.0.1 alone.
   */
  test("a moved PostgreSQL port is rendered where config.env moves it, still on the loopback address", () => {
    const config = renderCompose(["docker-compose.yml"], {
      DATABASE_PUBLISHED_PORT: "5401",
    });
    const postgres = publishedPortsOf(
      config,
      servicesToStart(config, ""),
    ).filter((port) => {
      return port.service === "postgres";
    });

    expect(
      postgres.map((port) => {
        return `${port.address}:${port.port} ${port.entry.setting}`;
      }),
    ).toEqual(["127.0.0.1:5401 DATABASE_PUBLISHED_PORT"]);
  });

  test("a moved ingress and probe are rendered where config.env moves them", () => {
    const config = renderCompose(["docker-compose.yml"], {
      ONEUPTIME_HTTP_PORT: "127.0.0.1:8080",
      GLOBAL_PROBE_1_PORT: "3884",
      GLOBAL_PROBE_1_BROWSER_RUNNER_PORT: "4110",
    });
    const found = publishedPortsOf(config, servicesToStart(config, ""));

    expect(
      found
        .filter((port) => {
          return port.service !== "postgres";
        })
        .map((port) => {
          return `${port.address || "*"}:${port.port}`;
        }),
    ).toEqual([
      "127.0.0.1:4110",
      "127.0.0.1:8080",
      "*:443",
      "*:4317",
      "*:3884",
    ]);
  });

  test("an empty or unset ONEUPTIME_OTLP_GRPC_PORT publishes no port the checks look at, and one with an address is checked there", () => {
    for (const value of ["", undefined]) {
      const config = renderCompose(["docker-compose.yml"], {
        ONEUPTIME_OTLP_GRPC_PORT: value,
      });

      expect(
        publishedPortsOf(config, servicesToStart(config, "")).filter((port) => {
          return port.entry.setting === "ONEUPTIME_OTLP_GRPC_PORT";
        }),
      ).toEqual([]);
      expect(config.services.ingress.environment.NGINX_OTLP_GRPC).toBe("");
    }

    const config = renderCompose(["docker-compose.yml"], {
      ONEUPTIME_OTLP_GRPC_PORT: "127.0.0.1:4317",
    });

    expect(
      publishedPortsOf(config, servicesToStart(config, ""))
        .filter((port) => {
          return port.entry.setting === "ONEUPTIME_OTLP_GRPC_PORT";
        })
        .map((port) => {
          return `${port.address}:${port.port}`;
        }),
    ).toEqual(["127.0.0.1:4317"]);
    expect(config.services.ingress.environment.NGINX_OTLP_GRPC).toBe("true");
  });

  test("INGRESS_PROXY_PROTOCOL publishes 7848 on 127.0.0.1 alone, and it is checked there; unset, nothing the checks look at", () => {
    for (const value of ["", undefined]) {
      const config = renderCompose(["docker-compose.yml"], {
        INGRESS_PROXY_PROTOCOL: value,
      });

      expect(
        publishedPortsOf(config, servicesToStart(config, "")).filter((port) => {
          return port.entry.target === 7848;
        }),
      ).toEqual([]);
      expect(config.services.ingress.environment.NGINX_PROXY_PROTOCOL).toBe(
        "false",
      );
    }

    const config = renderCompose(["docker-compose.yml"], {
      INGRESS_PROXY_PROTOCOL: "true",
      INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES: "10.0.0.0/8,192.0.2.10",
    });

    expect(
      publishedPortsOf(config, servicesToStart(config, ""))
        .filter((port) => {
          return port.entry.target === 7848;
        })
        .map((port) => {
          return `${port.address}:${port.port}`;
        }),
    ).toEqual(["127.0.0.1:7848"]);
    expect(config.services.ingress.environment).toMatchObject({
      NGINX_PROXY_PROTOCOL: "true",
      NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: "10.0.0.0/8,192.0.2.10",
    });
  });

  /*
   * An empty ONEUPTIME_HTTP_PORT had Docker publish the ingress on a port it
   * picked (#10170), where the status check and the probes never looked: the
   * port check above skipped it, as Compose rendered no port for it. Empty
   * is port 80 now (docker-compose.base.yml), and the forms that still
   * leave the port to Docker stop the start (the next describe).
   */
  test("an empty ONEUPTIME_HTTP_PORT is rendered on port 80, and checked there", () => {
    const config = renderCompose(["docker-compose.yml"], {
      ONEUPTIME_HTTP_PORT: "",
      STATUS_PAGE_HTTPS_PORT: "",
    });
    const found = publishedPortsOf(config, servicesToStart(config, ""));

    expect(
      found
        .filter((port) => {
          return port.service === "ingress";
        })
        .map((port) => {
          return `${port.address || "*"}:${port.port} ${port.entry.setting}`;
        }),
    ).toEqual([
      "*:80 ONEUPTIME_HTTP_PORT",
      "*:443 STATUS_PAGE_HTTPS_PORT",
      "*:4317 ONEUPTIME_OTLP_GRPC_PORT",
    ]);
  });
});

/*
 * #10170: a setting that leaves the ingress's port to Docker - an address
 * with no port after it, or port 0 - has Docker publish it on a port it
 * picks as it starts the container, where nothing on the server looks: npm
 * start's status check waited five minutes at port 80. The start stops, with
 * the line to write. Empty is the default port, and is fine.
 * ComposeIngressPorts.test.js holds these forms to what Compose renders.
 */
describe("an ingress port left to Docker to pick", () => {
  const PICKED_HTTP = (value, fixed) => {
    return {
      id: "port-left-to-docker",
      component: "ONEUPTIME_HTTP_PORT",
      level: "stop",
      message: `ONEUPTIME_HTTP_PORT in config.env is ${value}, which leaves the port to Docker: it would publish OneUptime's ingress on a port it picks as it starts, and nothing on this server would know which. Name the port, such as ONEUPTIME_HTTP_PORT=${fixed}.`,
    };
  };

  test.each([
    [":", "80"],
    ["0", "80"],
    ["00", "80"],
    ["127.0.0.1:", "127.0.0.1:80"],
    ["127.0.0.1:0", "127.0.0.1:80"],
    ["0.0.0.0:", "0.0.0.0:80"],
    ["10.0.0.5:0", "10.0.0.5:80"],
    ["[::1]:", "[::1]:80"],
    // Compose takes IPv6 without brackets too; the line to write has them.
    ["::1:", "[::1]:80"],
    ["::1:0", "[::1]:80"],
    ["[::]:0", "[::]:80"],
    [":::", "[::]:80"],
    ["[2001:db8::5]:", "[2001:db8::5]:80"],
  ])(
    "ONEUPTIME_HTTP_PORT=%s stops the start: write ONEUPTIME_HTTP_PORT=%s",
    (value, fixed) => {
      expect(
        pickedPortFindings(settingsWith([`ONEUPTIME_HTTP_PORT=${value}`])),
      ).toEqual([PICKED_HTTP(value, fixed)]);
    },
  );

  test("read as config.env writes it: quoted, or with spaces around it", () => {
    for (const line of [
      'ONEUPTIME_HTTP_PORT="127.0.0.1:"',
      "ONEUPTIME_HTTP_PORT='127.0.0.1:'",
      "ONEUPTIME_HTTP_PORT = 127.0.0.1: ",
    ]) {
      expect(pickedPortFindings(settingsWith([line]))).toEqual([
        PICKED_HTTP("127.0.0.1:", "127.0.0.1:80"),
      ]);
    }
  });

  // Empty closes OTLP over gRPC rather than take a default (#12977).
  test("ONEUPTIME_OTLP_GRPC_PORT left to Docker stops the start, and an empty one, which closes it, does not", () => {
    expect(
      pickedPortFindings(settingsWith(["ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:"])),
    ).toEqual([
      {
        // The id and component npm run doctor --json names it by (#12821).
        id: "port-left-to-docker",
        component: "ONEUPTIME_OTLP_GRPC_PORT",
        level: "stop",
        message:
          "ONEUPTIME_OTLP_GRPC_PORT in config.env is 127.0.0.1:, which leaves the port to Docker: it would publish OneUptime's OTLP over gRPC on a port it picks as it starts, and nothing on this server would know which. Name the port, such as ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317, or leave it empty to close it.",
      },
    ]);

    for (const line of [
      "ONEUPTIME_OTLP_GRPC_PORT=",
      "ONEUPTIME_OTLP_GRPC_PORT=4317",
      "ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317",
    ]) {
      expect(pickedPortFindings(settingsWith([line]))).toEqual([]);
    }
  });

  test("STATUS_PAGE_HTTPS_PORT, with its own default", () => {
    expect(
      pickedPortFindings(settingsWith(["STATUS_PAGE_HTTPS_PORT=127.0.0.1:"])),
    ).toEqual([
      {
        id: "port-left-to-docker",
        component: "STATUS_PAGE_HTTPS_PORT",
        level: "stop",
        message:
          "STATUS_PAGE_HTTPS_PORT in config.env is 127.0.0.1:, which leaves the port to Docker: it would publish OneUptime's HTTPS on a port it picks as it starts, and nothing on this server would know which. Name the port, such as STATUS_PAGE_HTTPS_PORT=127.0.0.1:443.",
      },
    ]);
  });

  test("both, each said, ONEUPTIME_HTTP_PORT first", () => {
    expect(
      levelsOf(
        pickedPortFindings(
          settingsWith([
            "STATUS_PAGE_HTTPS_PORT=0",
            "ONEUPTIME_HTTP_PORT=127.0.0.1:",
          ]),
        ),
      ),
    ).toEqual(["stop", "stop"]);
    expect(
      pickedPortFindings(
        settingsWith(["STATUS_PAGE_HTTPS_PORT=0", "ONEUPTIME_HTTP_PORT=:"]),
      ).map((finding) => {
        return finding.message.split(" ")[0];
      }),
    ).toEqual(["ONEUPTIME_HTTP_PORT", "STATUS_PAGE_HTTPS_PORT"]);
  });

  test.each([
    "",
    "80",
    "8080",
    ":8080",
    "0.0.0.0:80",
    "127.0.0.1:8080",
    "[::1]:8080",
    "::1:8080",
    "10.0.0.5:8443",
    // A port of 0 written in a longer number is a port of its own.
    "8000",
    "10",
  ])("ONEUPTIME_HTTP_PORT=%j names its port: nothing to say", (value) => {
    expect(
      pickedPortFindings(
        settingsWith([
          `ONEUPTIME_HTTP_PORT=${value}`,
          `STATUS_PAGE_HTTPS_PORT=${value}`,
        ]),
      ),
    ).toEqual([]);
  });

  test("a config.env without them says nothing: Compose publishes 80 and 443", () => {
    expect(pickedPortFindings(settingsWith(["HOST=localhost"]))).toEqual([]);
  });

  // Compose refuses these as it starts, in words of its own.
  test.each(["::", "eighty", "localhost:", "abc:0", "1.2.3:"])(
    "ONEUPTIME_HTTP_PORT=%s, which Compose cannot read, is Compose's to say",
    (value) => {
      expect(
        pickedPortFindings(settingsWith([`ONEUPTIME_HTTP_PORT=${value}`])),
      ).toEqual([]);
    },
  );

  test("config.example.env names both ports", () => {
    expect(pickedPortFindings(readSettings(TEMPLATE))).toEqual([]);
  });

  test("the start stops on it, says why last, and still runs the other checks", async () => {
    const result = await runWith({
      config: TEMPLATE.replace(
        "ONEUPTIME_HTTP_PORT=80",
        "ONEUPTIME_HTTP_PORT=127.0.0.1:",
      ),
    });

    expect(result.code).toBe(1);
    expect(
      result.lines.filter((line) => {
        return line.startsWith("  ✗ ");
      }),
    ).toEqual([`  ✗ ${PICKED_HTTP("127.0.0.1:", "127.0.0.1:80").message}`]);
    // HOST is still checked after it.
    expect(result.lines.join("\n")).toContain("  ! HOST is localhost");
    expect(result.lines.slice(-2)[0]).toContain(
      "OneUptime did not start. Fix what is marked ✗",
    );
  });

  test("an empty one starts: it is port 80", async () => {
    const result = await runWith({
      config: TEMPLATE.replace(
        "ONEUPTIME_HTTP_PORT=80",
        "ONEUPTIME_HTTP_PORT=",
      ),
    });

    expect(result.code).toBe(0);
    expect(result.lines.join("\n")).not.toContain("leaves the port to Docker");
  });
});

describe("HOST's DNS", () => {
  test("a domain name that does not resolve is said, with Let's Encrypt when it provisions", async () => {
    const asked = [];
    const lookup = (hostname) => {
      asked.push(hostname);
      return Promise.resolve("not-found");
    };

    expect(
      await dnsFindings(
        settingsWith(["HOST=oneuptime.example.com:8080"]),
        lookup,
      ),
    ).toEqual([
      {
        level: "warn",
        message:
          "HOST is oneuptime.example.com:8080, and oneuptime.example.com does not resolve yet. People cannot open OneUptime by that name until a DNS record points it at this server.",
      },
    ]);
    expect(asked).toEqual(["oneuptime.example.com"]);
    expect(
      (
        await dnsFindings(
          settingsWith(["HOST=oneuptime.example.com", "PROVISION_SSL=true"]),
          lookup,
        )
      )[0].message,
    ).toContain(", and Let's Encrypt cannot issue its certificate.");
  });

  test("a name that resolves, or a lookup that cannot tell, says nothing", async () => {
    expect(
      await dnsFindings(settingsWith(["HOST=oneuptime.example.com"]), () => {
        return Promise.resolve(null);
      }),
    ).toEqual([]);
  });

  test.each([
    "localhost",
    "203.0.113.5",
    "[::1]:8080",
    "oneuptime",
    "http://x.example.com",
    "",
  ])("HOST=%p is not looked up", async (host) => {
    const lookup = jest.fn(() => {
      return Promise.resolve("not-found");
    });

    expect(await dnsFindings(settingsWith([`HOST=${host}`]), lookup)).toEqual(
      [],
    );
    expect(lookup).not.toHaveBeenCalled();
  });
});

/*
 * On a server where Docker has less than 16 GB, npm start gives ClickHouse,
 * Valkey and probe-1 a memory limit of their own in config.env
 * (Scripts/Install/MemoryBudget.js, whose own tests have the sizes; #12131),
 * and keeps a share of the memory for OneUptime's own services, which have
 * no limit to set (#14756): a new install, an install from before the
 * limits, the low-RAM override, and a server below the minimum.
 */
describe("the memory limits, on a server with less than 16 GB", () => {
  const EIGHT_GB_SERVER = 8100000000;
  const EIGHT_GB_LIMITS = [
    "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560",
    "VALKEY_MAX_MEMORY=448mb",
    "GLOBAL_PROBE_1_MEMORY_LIMIT=2048m",
  ];
  const LIMIT_KEYS = EIGHT_GB_LIMITS.map((line) => {
    return line.split("=")[0];
  });
  // The memory they were sized for, beside them (#12842).
  const SIZED_FOR_EIGHT_GB = `ONEUPTIME_MEMORY_SIZED_FOR=${EIGHT_GB_SERVER}`;
  const KEYS_WRITTEN = LIMIT_KEYS.concat(["ONEUPTIME_MEMORY_SIZED_FOR"]);

  const onServerOf = (memoryBytes) => {
    return healthyDocker({
      "docker info": answered(`29.8.1|${memoryBytes}|/var/lib/docker\n`),
    });
  };

  const limitsIn = (config) => {
    const settings = readSettings(config);

    return LIMIT_KEYS.map((key) => {
      return `${key}=${settings.get(key)}`;
    });
  };

  test("a new install on an 8 GB server: config.env made, each limit sized in it, and what they come to said", async () => {
    const result = await runWith({
      config: null,
      docker: onServerOf(EIGHT_GB_SERVER),
    });

    expect(result.code).toBe(0);
    expect(result.lines).toEqual([
      "Checking this server before OneUptime starts:",
      "  ✓ Created config.env from config.example.env. Your settings live there.",
      "  ✓ Docker 29.8.1 with Docker Compose 5.5.1.",
      "  ✓ 8.1 GB of memory.",
      "  ✓ 120 GB free for Docker's images and data.",
      "  ✓ Sized the memory limits to the 8.1 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, VALKEY_MAX_MEMORY=448mb and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 6.7 GB, 83% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      "  ✓ Ports 80, 443, 3874, 4100 and 5400 are free.",
      "  ! HOST is localhost, so only this computer can open OneUptime. To open it from other computers, set HOST in config.env to this server's domain name or IP address, such as HOST=203.0.113.5, then run npm start again.",
    ]);
    expect(limitsIn(result.config)).toEqual(EIGHT_GB_LIMITS);
    // Each written where config.example.env has it, with the memory they were sized for (#12842), and nothing else changed.
    const written = EIGHT_GB_LIMITS.concat([SIZED_FOR_EIGHT_GB]);

    expect(result.config.split("\n")).toHaveLength(TEMPLATE.split("\n").length);
    expect(
      result.config.split("\n").filter((line, index) => {
        return line !== TEMPLATE.split("\n")[index];
      }),
    ).toEqual(
      TEMPLATE.split("\n")
        .filter((line) => {
          return KEYS_WRITTEN.indexOf(line.split("=")[0]) !== -1;
        })
        .map((line) => {
          return written[KEYS_WRITTEN.indexOf(line.split("=")[0])];
        }),
    );
  });

  test("the next start changes nothing, and says nothing of them", async () => {
    const first = await runWith({
      config: null,
      docker: onServerOf(EIGHT_GB_SERVER),
    });
    const second = await runWith({
      config: first.config,
      docker: onServerOf(EIGHT_GB_SERVER),
    });

    expect(second.config).toBe(first.config);
    expect(second.lines.join("\n")).not.toContain("memory limit");
  });

  test("an install from before the limits: the missing ones added, its VALKEY_MAX_MEMORY=2gb kept, and what to do about it said", async () => {
    // config.env as an earlier release's template left it, before npm run update adds the new settings: the record of the memory too (#12842).
    const earlier = TEMPLATE.split("\n")
      .filter((line) => {
        return KEYS_WRITTEN.indexOf(line.split("=")[0]) === -1;
      })
      .join("\n")
      .replace(/\n*$/, "\nVALKEY_MAX_MEMORY=2gb\n");
    const result = await runWith({
      config: earlier,
      docker: onServerOf(EIGHT_GB_SERVER),
    });

    expect(result.code).toBe(0);
    expect(limitsIn(result.config)).toEqual([
      "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560",
      "VALKEY_MAX_MEMORY=2gb",
      "GLOBAL_PROBE_1_MEMORY_LIMIT=2048m",
    ]);
    // Added at the end, after everything config.env had.
    expect(result.config.startsWith(earlier)).toBe(true);
    expect(result.lines).toContain(
      "  ! The memory limits in config.env and what is kept for OneUptime's own services come to 8.4 GB, 104% of the 8.1 GB Docker has, not counting probe-1's synthetic checks, which its own limit holds, so a busy moment can still run the server out of memory. VALKEY_MAX_MEMORY=2gb is more than npm start gives this server (448mb): empty it in config.env and npm start sizes it, or give Docker more memory.",
    );
  });

  test("a config.env that sets probe-1's synthetic settings, as 18.3.0's template did: every other limit sized, probe-1 given none, and why said at every start", async () => {
    const before = TEMPLATE.replace(
      /^GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=$/m,
      "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4",
    ).replace(
      /^GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=$/m,
      "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=1610612736",
    );
    const sized =
      "  ✓ Sized the memory limits to the 8.1 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560 and VALKEY_MAX_MEMORY=448mb. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 6.7 GB, 83% of it. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.";
    const heldBack =
      "  ! probe-1 has no memory limit, so its synthetic checks have only the server's memory to hold them. config.env sets GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4 and GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=1610612736, which the probe keeps whatever its limit is, so npm start does not give it GLOBAL_PROBE_1_MEMORY_LIMIT=2048m, which holds one check at a time. Empty them there, and npm start sets that limit and the probe fits its checks to it.";

    const first = await runWith({
      config: before,
      docker: onServerOf(EIGHT_GB_SERVER),
    });

    expect(before).not.toBe(TEMPLATE);
    expect(first.code).toBe(0);
    expect(limitsIn(first.config)).toEqual(
      EIGHT_GB_LIMITS.map((line) => {
        return line.startsWith("GLOBAL_PROBE_1_MEMORY_LIMIT=")
          ? "GLOBAL_PROBE_1_MEMORY_LIMIT="
          : line;
      }),
    );
    expect(first.lines.indexOf(sized)).toBeGreaterThan(0);
    expect(first.lines.indexOf(heldBack)).toBe(first.lines.indexOf(sized) + 1);

    const second = await runWith({
      config: first.config,
      docker: onServerOf(EIGHT_GB_SERVER),
    });

    expect(second.config).toBe(first.config);
    expect(
      second.lines.filter((line) => {
        return line.includes("memory limit");
      }),
    ).toEqual([heldBack]);

    // Both emptied: the next start gives probe-1 its limit.
    const emptied = await runWith({
      config: first.config
        .replace(
          /^(GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=)4$/m,
          "$1",
        )
        .replace(
          /^(GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=)1610612736$/m,
          "$1",
        ),
      docker: onServerOf(EIGHT_GB_SERVER),
    });

    expect(limitsIn(emptied.config)).toEqual(EIGHT_GB_LIMITS);
    expect(
      emptied.lines.filter((line) => {
        return line.includes("memory limit");
      }),
    ).toEqual([
      "  ✓ Sized the memory limits to the 8.1 GB Docker has, in config.env: GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 6.7 GB, 83% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
    ]);
  });

  test("8 GB, then 32 GB: the second start empties the limits npm start sized, and says so (#12842)", async () => {
    const first = await runWith({
      config: null,
      docker: onServerOf(EIGHT_GB_SERVER),
    });
    const second = await runWith({
      config: first.config,
      docker: onServerOf(32000000000),
    });

    expect(limitsIn(first.config)).toEqual(EIGHT_GB_LIMITS);
    expect(second.code).toBe(0);
    expect(second.config).toBe(TEMPLATE);
    expect(
      second.lines.filter((line) => {
        return line.includes("memory limit");
      }),
    ).toEqual([
      "  ✓ Docker has 32 GB now, so npm start emptied the memory limits it had sized for 8.1 GB in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, VALKEY_MAX_MEMORY=448mb and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. Each service takes its own default again, as on any server of 16 GB or more.",
    ]);

    // A limit someone changed stays: on the way up, and back down.
    const edited = first.config.replace(
      /^VALKEY_MAX_MEMORY=448mb$/m,
      "VALKEY_MAX_MEMORY=600mb",
    );
    const bigger = await runWith({
      config: edited,
      docker: onServerOf(32000000000),
    });
    const smaller = await runWith({
      config: bigger.config,
      docker: onServerOf(EIGHT_GB_SERVER),
    });

    expect(edited).not.toBe(first.config);
    expect(readSettings(bigger.config).get("VALKEY_MAX_MEMORY")).toBe("600mb");
    expect(limitsIn(smaller.config)).toEqual([
      EIGHT_GB_LIMITS[0],
      "VALKEY_MAX_MEMORY=600mb",
      EIGHT_GB_LIMITS[2],
    ]);
  });

  test("with the scale overlay in config.env, a 16 GB server is sized too, with a share kept for its workers, critical workers and telemetry writers (#12918, #12914, #14756)", async () => {
    const config = `${TEMPLATE}COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\nCOMPOSE_PROFILES=worker,critical-worker,telemetry-writer\n`;
    const result = await runWith({
      config: config,
      docker: onServerOf(16000000000),
    });
    const settings = readSettings(result.config);

    expect(result.code).toBe(0);
    expect(settings.get("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE")).toBe(
      "2013265920",
    );
    expect(settings.get("GLOBAL_PROBE_1_MEMORY_LIMIT")).toBe("2048m");
    // No Node.js heap is written for them.
    for (const setting of [
      "APP_NODE_MAX_HEAP_MB",
      "WORKER_NODE_MAX_HEAP_MB",
      "CRITICAL_WORKER_NODE_MAX_HEAP_MB",
      "TELEMETRY_WRITER_NODE_MAX_HEAP_MB",
    ]) {
      expect({ setting, value: settings.get(setting) }).toEqual({
        setting,
        value: undefined,
      });
    }
    expect(settings.get("ONEUPTIME_MEMORY_SIZED_FOR")).toBe("16000000000");
    expect(
      result.lines.filter((line) => {
        return line.includes("memory limit");
      }),
    ).toEqual([
      "  ✓ Sized the memory limits to the 16 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2013265920 and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. With Valkey's memory, PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 14 GB, 85% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
    ]);
  });

  test("a server of 16 GB or more is left as it was", async () => {
    const result = await runWith({
      config: TEMPLATE,
      docker: onServerOf(15600000000),
    });

    expect(result.config).toBe(TEMPLATE);
    expect(result.lines).toContain("  ✓ 16 GB of memory.");
    expect(result.lines.join("\n")).not.toContain("memory limit");
  });

  test("below the 8 GB minimum: the low-RAM override offered, each limit sized at its least, and what they come to not said", async () => {
    const result = await runWith({
      config: TEMPLATE,
      docker: onServerOf(3840000000),
    });

    expect(result.code).toBe(0);
    // With no one to ask, as under curl | bash or in CI: said, and started as before (#12848).
    expect(result.lines).toContain(
      "  ! Docker has 3.8 GB of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop. To run monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry, set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env, then run npm start again.",
    );
    expect(result.lines).toContain(
      "  ✓ Sized the memory limits to the 3.8 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=1275068416, VALKEY_MAX_MEMORY=256mb and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
    );
  });

  test.each([
    ["in config.env", true],
    ["in the shell", false],
  ])(
    "with the low-RAM override named in COMPOSE_FILE %s, which limits every container itself, nothing is sized",
    async (where, inConfig) => {
      const config = inConfig
        ? `${TEMPLATE}COMPOSE_FILE=${LOW_RAM_COMPOSE_FILE}\n`
        : TEMPLATE;
      const result = await runWith({
        config: config,
        docker: onServerOf(3840000000),
        env: inConfig
          ? { PATH: process.env.PATH }
          : { PATH: process.env.PATH, COMPOSE_FILE: LOW_RAM_COMPOSE_FILE },
      });

      expect(result.code).toBe(0);
      expect(result.config).toBe(config);
      expect(result.lines).toContain(
        "  ! Docker has 3.8 GB of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop. The low-RAM profile (docker-compose.low-ram.yml) is on, so OneUptime runs monitoring, status pages, incidents and on-call within it, without telemetry.",
      );
      expect(result.lines.join("\n")).not.toContain("memory limit");
    },
  );

  test("a Docker that does not say its memory: nothing is sized", async () => {
    const result = await runWith({
      config: TEMPLATE,
      docker: healthyDocker({
        "docker info": answered("29.8.1||/var/lib/docker\n"),
      }),
    });

    expect(result.config).toBe(TEMPLATE);
    expect(result.lines.join("\n")).not.toContain("memory limit");
  });
});

/*
 * Below 8 GB, npm start on a terminal offers the low-RAM profile and writes
 * the answer to config.env, as one setting every later npm start and npm
 * run update keep (Scripts/Install/LowRamProfile.js; #12848).
 */
describe("the low-RAM profile, offered below 8 GB (#12848)", () => {
  const SMALL_SERVER = 3840000000;
  const MEMORY_LINE =
    "  ! Docker has 3.8 GB of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop.";

  // An ask that answers `answer` and records the questions it was asked.
  function answering(answer) {
    const asked = [];

    return {
      asked: asked,
      ask: (question) => {
        asked.push(question);
        return Promise.resolve(answer);
      },
    };
  }

  // A Docker with `memoryBytes` whose `docker compose config` records the COMPOSE_FILE it was given.
  function recordingDockerOf(memoryBytes) {
    const given = [];

    return {
      given: given,
      docker: healthyDocker({
        "docker info": answered(`29.8.1|${memoryBytes}|/var/lib/docker\n`),
        "docker compose config": (_line, options) => {
          given.push(
            Object.prototype.hasOwnProperty.call(options.env, "COMPOSE_FILE")
              ? options.env.COMPOSE_FILE
              : null,
          );
          return answered(JSON.stringify(renderedConfig()));
        },
      }),
    };
  }

  test("yes, or just Enter: the profile and its products written to config.env, the stack rendered with it, and nothing sized", async () => {
    for (const typed of ["", "y", "Yes"]) {
      const answer = answering(typed);
      const recorded = recordingDockerOf(SMALL_SERVER);
      const result = await runWith({
        config: TEMPLATE,
        docker: recorded.docker,
        ask: answer.ask,
      });
      const settings = readSettings(result.config);

      expect(result.code).toBe(0);
      expect(answer.asked).toEqual([
        "    Run the low-RAM profile? It runs monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry. [Y/n] ",
      ]);
      expect(settings.get("ONEUPTIME_COMPOSE_OVERLAY")).toBe("low-ram");
      expect(settings.get("SERVER_PRODUCTS")).toBe(
        "monitoring-and-status-pages",
      );
      // In place: the template's lines change, and none is added.
      expect(result.config.split("\n").length).toBe(
        TEMPLATE.split("\n").length,
      );
      expect(recorded.given).toEqual([LOW_RAM_COMPOSE_FILE]);

      const at = result.lines.indexOf(MEMORY_LINE);

      expect(at).toBeGreaterThan(-1);
      expect(result.lines[at + 1]).toBe(
        "  ✓ Turned on the low-RAM profile: ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env. npm start and npm run update keep it. To run the full stack again, set ONEUPTIME_COMPOSE_OVERLAY=none there.",
      );
      expect(result.lines[at + 2]).toBe(
        "  ✓ 120 GB free for Docker's images and data.",
      );
      expect(result.lines.join("\n")).not.toContain("memory limit");
    }
  });

  test("no: none written, so it is not asked again, and the full stack starts with its limits sized", async () => {
    const answer = answering("n");
    const result = await runWith({
      config: TEMPLATE,
      docker: healthyDocker({
        "docker info": answered(`29.8.1|${SMALL_SERVER}|/var/lib/docker\n`),
      }),
      ask: answer.ask,
    });
    const settings = readSettings(result.config);

    expect(result.code).toBe(0);
    expect(settings.get("ONEUPTIME_COMPOSE_OVERLAY")).toBe("none");
    expect(settings.get("SERVER_PRODUCTS")).toBe("everything");
    expect(settings.get("VALKEY_MAX_MEMORY")).toBe("256mb");
    expect(result.lines).toContain(
      "  ✓ Kept the full stack: ONEUPTIME_COMPOSE_OVERLAY=none in config.env, so npm start does not ask again. To run the low-RAM profile later, set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages there.",
    );

    // The next start: not asked, and told how, as without a terminal.
    const again = answering("y");
    const next = await runWith({
      config: result.config,
      docker: healthyDocker({
        "docker info": answered(`29.8.1|${SMALL_SERVER}|/var/lib/docker\n`),
      }),
      ask: again.ask,
    });

    expect(again.asked).toEqual([]);
    expect(next.config).toBe(result.config);
    expect(next.lines).toContain(
      `${MEMORY_LINE} To run monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry, set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env, then run npm start again.`,
    );
  });

  test("no answer, or one that is not yes or no: config.env keeps its answer unwritten, and the full stack starts", async () => {
    for (const [typed, said] of [
      [null, "No answer"],
      ["maybe", '"maybe" is not yes or no'],
    ]) {
      const result = await runWith({
        config: TEMPLATE,
        docker: healthyDocker({
          "docker info": answered(`29.8.1|${SMALL_SERVER}|/var/lib/docker\n`),
        }),
        ask: answering(typed).ask,
      });

      expect(result.code).toBe(0);
      expect(readSettings(result.config).get("ONEUPTIME_COMPOSE_OVERLAY")).toBe(
        "",
      );
      expect(result.lines).toContain(
        `  ! ${said}, so config.env did not change and the full stack starts. To run the low-RAM profile, set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages there, then run npm start again.`,
      );
    }
  });

  test("a SERVER_PRODUCTS someone chose stays, beside the profile", async () => {
    const config = TEMPLATE.replace(
      /^SERVER_PRODUCTS=everything$/m,
      "SERVER_PRODUCTS=incident-response",
    );
    const result = await runWith({
      config: config,
      docker: healthyDocker({
        "docker info": answered(`29.8.1|${SMALL_SERVER}|/var/lib/docker\n`),
      }),
      ask: answering("").ask,
    });

    expect(config).not.toBe(TEMPLATE);
    expect(readSettings(result.config).get("SERVER_PRODUCTS")).toBe(
      "incident-response",
    );
    expect(result.lines).toContain(
      "  ✓ Turned on the low-RAM profile: ONEUPTIME_COMPOSE_OVERLAY=low-ram in config.env. SERVER_PRODUCTS=incident-response stays as you set it. npm start and npm run update keep it. To run the full stack again, set ONEUPTIME_COMPOSE_OVERLAY=none there.",
    );
  });

  test.each([
    ["8 GB or more", 8100000000, TEMPLATE, {}],
    [
      "config.env's low-ram",
      SMALL_SERVER,
      `${TEMPLATE}ONEUPTIME_COMPOSE_OVERLAY=low-ram\n`,
      {},
    ],
    [
      "config.env's none",
      SMALL_SERVER,
      `${TEMPLATE}ONEUPTIME_COMPOSE_OVERLAY=none\n`,
      {},
    ],
    [
      "COMPOSE_FILE naming the overlay, as the guide used to say",
      SMALL_SERVER,
      `${TEMPLATE}COMPOSE_FILE=${LOW_RAM_COMPOSE_FILE}\n`,
      {},
    ],
    [
      // A config.env from before the setting: its line would win over the shell's.
      "the shell's ONEUPTIME_COMPOSE_OVERLAY",
      SMALL_SERVER,
      TEMPLATE.replace(/^ONEUPTIME_COMPOSE_OVERLAY=\n/m, ""),
      { ONEUPTIME_COMPOSE_OVERLAY: "none" },
    ],
    ["a Docker that does not say its memory", 0, TEMPLATE, {}],
  ])("not asked with %s", async (_case, memoryBytes, config, env) => {
    const answer = answering("y");
    const result = await runWith({
      config: config,
      docker: healthyDocker({
        "docker info": answered(
          `29.8.1|${memoryBytes || ""}|/var/lib/docker\n`,
        ),
      }),
      env: Object.assign({ PATH: process.env.PATH }, env),
      ask: answer.ask,
    });

    expect(result.code).toBe(0);
    expect(answer.asked).toEqual([]);
    expect(readSettings(result.config).get("ONEUPTIME_COMPOSE_OVERLAY")).toBe(
      readSettings(config).get("ONEUPTIME_COMPOSE_OVERLAY"),
    );
  });

  test("config.env's low-ram: the stack rendered with the overlay, and the line says it is on", async () => {
    const recorded = recordingDockerOf(SMALL_SERVER);
    const result = await runWith({
      config: `${TEMPLATE}ONEUPTIME_COMPOSE_OVERLAY=low-ram\n`,
      docker: recorded.docker,
    });

    expect(recorded.given).toEqual([LOW_RAM_COMPOSE_FILE]);
    expect(result.lines).toContain(
      `${MEMORY_LINE} The low-RAM profile (docker-compose.low-ram.yml) is on, so OneUptime runs monitoring, status pages, incidents and on-call within it, without telemetry.`,
    );
  });

  test("an ONEUPTIME_COMPOSE_OVERLAY that names no overlay is said", async () => {
    const result = await runWith({
      config: `${TEMPLATE}ONEUPTIME_COMPOSE_OVERLAY=lowram\n`,
    });

    expect(result.code).toBe(0);
    expect(result.lines).toContain(
      "  ! ONEUPTIME_COMPOSE_OVERLAY=lowram names no overlay, so OneUptime starts without one. Set it in config.env to low-ram, or to none.",
    );
  });
});

describe("config.env", () => {
  test("created from config.example.env when it is missing", () => {
    const directory = workspace(null);

    try {
      const result = prepareConfig(directory);

      expect(result.finding).toEqual({
        level: "ok",
        message:
          "Created config.env from config.example.env. Your settings live there.",
      });
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        TEMPLATE,
      );
      expect(result.settings.get("HOST")).toBe("localhost");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("filled from config.example.env when it holds no setting, as an empty file touch made does", () => {
    const directory = workspace("# nothing here yet\n\n");

    try {
      expect(prepareConfig(directory).finding.message).toBe(
        "config.env held no settings, so it now holds config.example.env's. Your settings live there.",
      );
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        TEMPLATE,
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("an existing config.env is never touched", () => {
    const directory = workspace("HOST=oneuptime.example.com\n");

    try {
      const result = prepareConfig(directory);

      expect(result.finding).toBeNull();
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        "HOST=oneuptime.example.com\n",
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("created private, mode 600: it holds every password and key, and the template is readable by all (#12881)", () => {
    const directory = workspace(null);
    const configPath = path.join(directory, "config.env");

    try {
      fs.chmodSync(path.join(directory, "config.example.env"), 0o644);
      prepareConfig(directory);

      expect(fs.statSync(configPath).mode & 0o777).toBe(0o600);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("filled private too, whatever mode the empty file had", () => {
    const directory = workspace("");
    const configPath = path.join(directory, "config.env");

    try {
      fs.chmodSync(configPath, 0o664);
      prepareConfig(directory);

      expect(fs.statSync(configPath).mode & 0o777).toBe(0o600);
      expect(fs.readFileSync(configPath, "utf8")).toBe(TEMPLATE);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("an existing config.env keeps its mode: npm start says who else can read it, and npm run doctor -- --fix changes that", () => {
    const directory = workspace("HOST=oneuptime.example.com\n");
    const configPath = path.join(directory, "config.env");

    try {
      fs.chmodSync(configPath, 0o644);

      expect(prepareConfig(directory).finding).toBeNull();
      expect(fs.statSync(configPath).mode & 0o777).toBe(0o644);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  const runsAsRoot =
    typeof process.getuid === "function" && process.getuid() === 0;

  // Root reads every file, so only another user can run this.
  (runsAsRoot ? test.skip : test)(
    "one this user cannot read stops the start, saying what to run, and is not changed",
    () => {
      const directory = workspace("HOST=oneuptime.example.com\n");
      const configPath = path.join(directory, "config.env");

      try {
        fs.chmodSync(configPath, 0o000);

        const result = prepareConfig(directory);

        expect(result.finding).toEqual({
          level: "stop",
          message:
            "config.env is here, but its mode, 000, lets nobody read it. Run chmod 600 config.env: then only you can.",
        });
        expect(result.settings.size).toBe(0);
        expect(fs.statSync(configPath).mode & 0o777).toBe(0o000);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
  );

  test("with neither file, the start stops: npm start runs in the wrong folder", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-preflight-"),
    );

    try {
      expect(prepareConfig(directory).finding.level).toBe("stop");
      expect(fs.existsSync(path.join(directory, "config.env"))).toBe(false);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

describe("a start, from the first line to the last", () => {
  test("a new install on a healthy server: config.env made, every check passes, and HOST is said", async () => {
    const result = await runWith({ config: null });

    expect(result.code).toBe(0);
    expect(result.lines).toEqual([
      "Checking this server before OneUptime starts:",
      "  ✓ Created config.env from config.example.env. Your settings live there.",
      "  ✓ Docker 29.8.1 with Docker Compose 5.5.1.",
      "  ✓ 16 GB of memory.",
      "  ✓ 120 GB free for Docker's images and data.",
      "  ✓ Ports 80, 443, 3874, 4100 and 5400 are free.",
      "  ! HOST is localhost, so only this computer can open OneUptime. To open it from other computers, set HOST in config.env to this server's domain name or IP address, such as HOST=203.0.113.5, then run npm start again.",
    ]);
    expect(result.config).toBe(TEMPLATE);
  });

  test("a config.env the README's cp made, which no start has given its secrets yet, is made private before they are written (#12881)", async () => {
    const result = await runWith({ config: TEMPLATE, configMode: 0o664 });

    expect(result.code).toBe(0);
    expect(result.lines.slice(0, 2)).toEqual([
      "Checking this server before OneUptime starts:",
      expect.stringMatching(
        /^  ✓ Made config\.env private: only .+ can read and change it now \(mode 600\)\.$/,
      ),
    ]);
    expect(result.configMode).toBe(0o600);
    expect(result.config).toBe(TEMPLATE);
  });

  test("an older config.env other users of this server can read is said, right after config.env, left as it is, and the start goes on", async () => {
    const config = TEMPLATE.replace(
      "ONEUPTIME_SECRET=please-change-this-to-random-value",
      `ONEUPTIME_SECRET=${"a".repeat(64)}`,
    );
    const result = await runWith({ config: config, configMode: 0o664 });

    expect(config).not.toBe(TEMPLATE);
    expect(result.code).toBe(0);
    expect(result.lines.slice(0, 2)).toEqual([
      "Checking this server before OneUptime starts:",
      "  ! Other users of this server can read and change config.env (mode 664), and it holds OneUptime's passwords and keys. Run chmod 600 config.env, or npm run doctor -- --fix, so only you can.",
    ]);
    expect(result.configMode).toBe(0o664);
  });

  test("something that stops the start says so last, with the guide and the way around the checks", async () => {
    const result = await runWith({
      config: TEMPLATE.replace("HOST=localhost", "HOST=http://203.0.113.5"),
      isPortInUse: portsInUse(["127.0.0.1:80"]).isPortInUse,
    });

    expect(result.code).toBe(1);
    expect(
      result.lines.filter((line) => {
        return line.startsWith("  ✗ ");
      }),
    ).toEqual([
      "  ✗ Port 80 is already in use by another program, and OneUptime's ingress needs it. Stop that program, or set ONEUPTIME_HTTP_PORT in config.env to a free port, such as ONEUPTIME_HTTP_PORT=8080.",
      "  ✗ HOST in config.env is http://203.0.113.5. Write the address alone, without http:// or a path: HOST=203.0.113.5. HTTP_PROTOCOL says whether people use http or https.",
    ]);
    expect(result.lines.slice(-3)).toEqual([
      "",
      `OneUptime did not start. Fix what is marked ✗, then run npm start again. The Docker Compose guide has more: ${DOCS_URL}`,
      "To start without these checks, run ONEUPTIME_SKIP_PREFLIGHT=true npm start.",
    ]);
  });

  test("without Docker, the ports are not checked, but HOST still is", async () => {
    const result = await runWith({
      config: TEMPLATE.replace("HOST=localhost", "HOST=0.0.0.0"),
      docker: {
        "docker info": {
          error: Object.assign(new Error("spawn docker ENOENT"), {
            code: "ENOENT",
          }),
        },
      },
    });

    expect(result.code).toBe(1);
    expect(
      result.lines.filter((line) => {
        return line.startsWith("  ✗ ");
      }),
    ).toEqual([
      `  ✗ ${DOCKER_MESSAGES["not-installed"]}`,
      expect.stringContaining(
        "  ✗ HOST in config.env is 0.0.0.0, an address servers listen on",
      ),
    ]);
    expect(result.lines.join("\n")).not.toContain("Port");
  });

  test.each(["true", "1", "yes"])(
    "%s=%s skips every check, says so, and starts",
    async (value) => {
      const docker = commands({});
      const lines = [];
      const code = await run({
        cwd: os.tmpdir(),
        env: { [SKIP_SETTING]: value },
        log: (line) => {
          lines.push(line);
        },
        runCommand: docker.runCommand,
      });

      expect(code).toBe(0);
      expect(lines).toEqual([
        "Not checking this server before OneUptime starts: ONEUPTIME_SKIP_PREFLIGHT is set.",
      ]);
      expect(docker.calls).toEqual([]);
    },
  );

  /*
   * #13036: the Settings Reference puts every setting in config.env, and
   * ONEUPTIME_SKIP_PREFLIGHT=true there ran every check anyway.
   */
  test.each(["true", "1", "yes"])(
    "%s=%s in config.env skips every check, says where it is set, and changes nothing (#13036)",
    async (value) => {
      const config = `${TEMPLATE}\nONEUPTIME_SKIP_PREFLIGHT=${value}\n`;
      const directory = workspace(config);
      const docker = commands({});
      const lines = [];
      let code;

      try {
        code = await run({
          cwd: directory,
          env: {},
          log: (line) => {
            lines.push(line);
          },
          runCommand: docker.runCommand,
        });

        expect(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).toBe(config);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }

      expect(code).toBe(0);
      expect(lines).toEqual([
        "Not checking this server before OneUptime starts: ONEUPTIME_SKIP_PREFLIGHT is set in config.env. Delete it from config.env to have each start checked again.",
      ]);
      expect(docker.calls).toEqual([]);
    },
  );

  test("ONEUPTIME_SKIP_PREFLIGHT=false, empty or commented out in config.env skips nothing (#13036)", async () => {
    for (const config of [
      `${TEMPLATE}\nONEUPTIME_SKIP_PREFLIGHT=false\n`,
      `${TEMPLATE}\nONEUPTIME_SKIP_PREFLIGHT=\n`,
      `${TEMPLATE}\n# ONEUPTIME_SKIP_PREFLIGHT=true\n`,
    ]) {
      const directory = workspace(config);
      const lines = [];

      try {
        await run({
          cwd: directory,
          env: {},
          log: (line) => {
            lines.push(line);
          },
          runCommand: commands({}).runCommand,
          isPortInUse: portsInUse([]).isPortInUse,
          lookupHost: () => {
            return Promise.resolve(null);
          },
          interfaces: INTERFACES,
        });
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }

      expect({ config: config.slice(-40), first: lines[0] }).toEqual({
        config: config.slice(-40),
        first: "Checking this server before OneUptime starts:",
      });
    }
  });

  // Root reads every file, so only another user can run this.
  (typeof process.getuid === "function" && process.getuid() === 0
    ? test.skip
    : test)(
    "ONEUPTIME_SKIP_PREFLIGHT=true in a config.env this user cannot read skips nothing: the checks say whose it is (#13036)",
    async () => {
      const directory = workspace(
        `${TEMPLATE}\nONEUPTIME_SKIP_PREFLIGHT=true\n`,
      );
      const configPath = path.join(directory, "config.env");

      try {
        fs.chmodSync(configPath, 0o000);

        const lines = [];

        await run({
          cwd: directory,
          env: {},
          log: (line) => {
            lines.push(line);
          },
          runCommand: commands({}).runCommand,
          isPortInUse: portsInUse([]).isPortInUse,
          lookupHost: () => {
            return Promise.resolve(null);
          },
          interfaces: INTERFACES,
        });

        expect(lines[0]).toBe("Checking this server before OneUptime starts:");
        expect(lines.join("\n")).toContain("config.env");
      } finally {
        fs.chmodSync(configPath, 0o600);
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
  );

  test("the lines are printed as they are found, the heading first", async () => {
    const order = [];
    const directory = workspace(TEMPLATE);

    try {
      await run({
        cwd: directory,
        env: {},
        log: (line) => {
          order.push(line.split("\n")[0]);
        },
        runCommand: commands(healthyDocker()).runCommand,
        isPortInUse: portsInUse([]).isPortInUse,
        lookupHost: () => {
          return Promise.resolve(null);
        },
        interfaces: INTERFACES,
      });
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }

    expect(order[0]).toBe("Checking this server before OneUptime starts:");
    expect(order.length).toBeGreaterThan(4);
  });
});

/*
 * Ports nothing on this machine listens on, for a rendered config the real
 * port check of the script and of npm start can pass anywhere.
 */
async function freePorts(count) {
  const servers = [];

  for (let index = 0; index < count; index++) {
    const server = net.createServer();

    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    servers.push(server);
  }

  const ports = servers.map((server) => {
    return String(server.address().port);
  });

  for (const server of servers) {
    await new Promise((resolve) => {
      server.close(resolve);
    });
  }

  return ports;
}

// The stack's rendered config, every published port moved to a free one.
async function renderedOnFreePorts() {
  const [http, https, postgres, probe] = await freePorts(4);
  const config = renderedConfig({ http: http, https: https, probe: probe });

  config.services.postgres.ports[0].published = postgres;

  return config;
}

/*
 * A `docker` for the script and npm start: answers the checks like a healthy
 * Docker 29 with Compose 5 (no running containers, `rendered` as the stack's
 * rendered config), "not created" to GenerateDatabasePassword's check, and
 * records every call. `permission` makes it refuse like a socket the user
 * cannot use.
 */
function writeDocker(directory, calls, behaviour, renderedStack) {
  const rendered = path.join(directory, "rendered.json");

  fs.writeFileSync(rendered, JSON.stringify(renderedStack || renderedConfig()));
  fs.mkdirSync(path.join(directory, "bin"), { recursive: true });
  fs.writeFileSync(
    path.join(directory, "bin", "docker"),
    [
      "#!/bin/sh",
      `echo "$*" >> "${calls}"`,
      behaviour === "permission"
        ? 'echo "permission denied while trying to connect to the Docker daemon socket" >&2; exit 1'
        : ":",
      'case "$*" in',
      '  "info "*) echo "29.8.1|16000000000|/" ;;',
      '  "compose version"*) echo "5.5.1" ;;',
      `  "compose config"*) cat "${rendered}" ;;`,
      '  "compose run "*) echo oneuptime-database:not-created ;;',
      "esac",
      "exit 0",
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
}

function cleanEnv(directory) {
  const env = {};

  for (const [key, value] of Object.entries(process.env)) {
    if (!key.toLowerCase().startsWith("npm_") && key !== SKIP_SETTING) {
      env[key] = value;
    }
  }

  env.PATH = `${path.join(directory, "bin")}${path.delimiter}${process.env.PATH}`;
  env.npm_config_update_notifier = "false";

  return env;
}

describe("run as a script", () => {
  function scriptIn(directory) {
    fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
      recursive: true,
    });
    for (const file of [
      "Preflight.js",
      "ReplacePlaceholderSecrets.js",
      "StartOutput.js",
      "MemoryBudget.js",
      "ScaleTiers.js",
      // #12893: the major version of PostgreSQL's data.
      "PostgresDataVersion.js",
      "UpgradePostgres.js",
      "ComposeFiles.js",
      "DataDisk.js",
      "LowRamProfile.js",
      "ImageRegistry.js",
      "EditConfig.js",
      "ConfigSettings.js",
      // The list of every setting, which ConfigSettings.js reads (#12879).
      "SettingValues.js",
      "SettingRegistry.json",
      "MergeEnvTemplate.js",
      "ConfigFileAccess.js",
      "VapidKeys.js",
      "OutboundProxyPreflight.js",
      "TrustedCaCertificates.js",
      "ProxyProtocolCheck.js",
      "FollowIngressPort.js",
    ]) {
      fs.copyFileSync(
        path.join(REPO_ROOT, "Scripts", "Install", file),
        path.join(directory, "Scripts", "Install", file),
      );
    }
    /*
     * And the modules those require besides (Utils/InstallModules.js):
     * OwnCertificate.js and the gateway's HostCertificate.js (#12971).
     */
    for (const file of installModulesRequiredBy(
      fs.readdirSync(path.join(directory, "Scripts", "Install")),
    )) {
      copyInstallModule(directory, file);
    }
  }

  test("a healthy Docker: exit 0, and config.env made", async () => {
    const directory = workspace(null);

    try {
      scriptIn(directory);
      writeDocker(
        directory,
        path.join(directory, "calls.log"),
        null,
        await renderedOnFreePorts(),
      );

      const result = spawnSync(process.execPath, [SCRIPT_PATH], {
        cwd: directory,
        env: cleanEnv(directory),
        encoding: "utf8",
        timeout: 60 * 1000,
      });

      expect(result.status).toBe(0);
      expect(result.stdout).toContain(
        "  ✓ Created config.env from config.example.env.",
      );
      expect(result.stdout).toContain(
        "  ✓ Docker 29.8.1 with Docker Compose 5.5.1.",
      );
      expect(fs.existsSync(path.join(directory, "config.env"))).toBe(true);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("a Docker the user cannot use: exit 1, saying what to run", () => {
    const directory = workspace(TEMPLATE);

    try {
      scriptIn(directory);
      writeDocker(directory, path.join(directory, "calls.log"), "permission");

      const result = spawnSync(process.execPath, [SCRIPT_PATH], {
        cwd: directory,
        env: cleanEnv(directory),
        encoding: "utf8",
        timeout: 60 * 1000,
      });

      expect(result.status).toBe(1);
      expect(result.stdout).toContain(`  ✗ ${DOCKER_MESSAGES.permission}`);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("a fault of its own never stops the start", () => {
    const directory = workspace(null);

    try {
      scriptIn(directory);
      // A directory where config.env belongs: reading it throws EISDIR.
      fs.mkdirSync(path.join(directory, "config.env"));

      const result = spawnSync(process.execPath, [SCRIPT_PATH], {
        cwd: directory,
        env: cleanEnv(directory),
        encoding: "utf8",
        timeout: 60 * 1000,
      });

      expect(result.status).toBe(0);
      expect(result.stdout).toContain(
        "  ! Could not check this server (EISDIR",
      );
      expect(result.stdout).toContain("Starting OneUptime anyway.");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

describe("npm start", () => {
  test("runs the checks first, as a command of its own script, before anything reads config.env", () => {
    const steps = ROOT_PACKAGE.scripts.start.split(" && ");

    expect(steps[0]).toBe(`node ${SCRIPT_PATH}`);
    expect(steps.indexOf(COMPOSE_UP_STEP)).toBeGreaterThan(0);
    // Not a hook: npm skips pre- and post-scripts under ignore-scripts.
    expect(ROOT_PACKAGE.scripts.prestart).toBeUndefined();
    expect(ROOT_PACKAGE.scripts.update.split(" && ")).toContain(
      "npm run start",
    );
  });

  /*
   * npm itself runs the root package's start script in a throwaway copy of
   * the repository's layout - no config.env, as a fresh clone has - with the
   * `docker` above on PATH.
   */
  function npmStart(behaviour, renderedStack, config) {
    const directory = workspace(config === undefined ? null : config);
    const calls = path.join(directory, "docker-calls.log");

    try {
      fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
        recursive: true,
      });
      for (const pattern of [INSTALL_STEP_IN_SCRIPT, SHELL_STEP_IN_SCRIPT]) {
        for (const match of ROOT_PACKAGE.scripts.start.matchAll(pattern)) {
          fs.copyFileSync(
            path.join(REPO_ROOT, match[1]),
            path.join(directory, match[1]),
          );
        }
      }
      // The modules the steps require besides one another (Utils/InstallModules.js).
      for (const file of installModulesRequiredBy(
        fs.readdirSync(path.join(directory, "Scripts", "Install")),
      )) {
        copyInstallModule(directory, file);
      }
      fs.writeFileSync(
        path.join(directory, "package.json"),
        JSON.stringify({
          name: "npm-start-preflight",
          version: "1.0.0",
          private: true,
          scripts: {
            start: ROOT_PACKAGE.scripts.start,
            "status-check": "echo status-check >> docker-calls.log",
          },
        }),
      );
      writeDocker(directory, calls, behaviour, renderedStack);

      const result = spawnSync("npm", ["start"], {
        cwd: directory,
        env: cleanEnv(directory),
        encoding: "utf8",
        timeout: 120 * 1000,
      });

      return {
        status: result.status,
        output: `${result.stdout || ""}${result.stderr || ""}`,
        calls: fs.existsSync(calls)
          ? fs.readFileSync(calls, "utf8").trim().split("\n")
          : [],
        config: fs.existsSync(path.join(directory, "config.env"))
          ? fs.readFileSync(path.join(directory, "config.env"), "utf8")
          : null,
      };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  }

  test("a fresh clone starts with npm start alone: config.env is made, every secret gets a value, Compose starts", async () => {
    const result = npmStart(null, await renderedOnFreePorts());
    const settings = readSettings(result.config);

    expect(result.status).toBe(0);
    expect(
      result.output.indexOf("Checking this server before OneUptime starts:"),
    ).toBeLessThan(
      result.output.indexOf("Gave DATABASE_PASSWORD and ENCRYPTION_SECRET"),
    );
    for (const [key, value] of settings) {
      expect({
        key,
        placeholder: value.includes("please-change-this"),
      }).toEqual({ key, placeholder: false });
    }
    // Compose starts; npm start records the release the app runs (RunningVersion.js).
    expect(result.calls.slice(-5)).toEqual([
      "compose up --remove-orphans -d",
      "compose ps --all --quiet app",
      expect.stringMatching(
        /^ps --all --quiet --filter label=com\.docker\.compose\.project\.working_dir=/,
      ),
      "status-check",
      // Which services config.env turns off (StopTurnedOffServices.js --after-start).
      "compose config --format json",
    ]);
  });

  test("config.env handing the queues to workers Compose would not start stops npm start before Compose starts anything (#12928)", async () => {
    const result = npmStart(
      null,
      await renderedOnFreePorts(),
      `${TEMPLATE}\nDISABLE_QUEUE_WORKERS=true\n`,
    );

    expect(result.status).not.toBe(0);
    expect(result.output).toContain(
      "  ✗ DISABLE_QUEUE_WORKERS=true leaves the queues to worker containers, and none would run: this Compose project has no worker service",
    );
    expect(result.output).toContain(
      "Add COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=worker to config.env, or set DISABLE_QUEUE_WORKERS=false",
    );
    expect(
      result.calls.filter((call) => {
        return call.startsWith("compose up") || call.startsWith("compose run");
      }),
    ).toEqual([]);
    expect(result.calls).not.toContain("status-check");
  });

  test("a check that fails stops npm start before Compose starts anything", () => {
    const result = npmStart("permission");

    expect(result.status).not.toBe(0);
    expect(result.output).toContain(`  ✗ ${DOCKER_MESSAGES.permission}`);
    expect(
      result.calls.filter((call) => {
        return call.startsWith("compose up") || call.startsWith("compose run");
      }),
    ).toEqual([]);
    expect(result.calls).not.toContain("status-check");
  });
});

/*
 * The install scripts npm start runs are read by the Node.js the server has,
 * which can be the one its distribution packages (Ubuntu 22.04's is 12): no
 * syntax newer than that, such as `?.`, `??` or `??=`.
 */
describe("the scripts run on an older Node.js", () => {
  const scripts = [];

  // npm start's and npm run update's steps, and the modules they require.
  for (const command of [
    ROOT_PACKAGE.scripts.start,
    ROOT_PACKAGE.scripts.update,
  ]) {
    for (const match of command.matchAll(INSTALL_STEP_IN_SCRIPT)) {
      if (scripts.indexOf(match[1]) === -1) {
        scripts.push(match[1]);
      }
    }
  }
  scripts.push("./Scripts/Install/StartOutput.js");
  scripts.push("./Scripts/Install/MergeEnvTemplate.js");
  scripts.push("./Scripts/Install/MemoryBudget.js");
  // And the others the steps require, npm run doctor's among them.
  for (const file of installModulesRequiredBy(scripts)) {
    scripts.push(`./Scripts/Install/${file}`);
  }

  // Code without its comments and string literals.
  function codeOf(source) {
    let code = "";
    let index = 0;

    while (index < source.length) {
      const two = source.slice(index, index + 2);
      const char = source.charAt(index);

      if (two === "//") {
        const end = source.indexOf("\n", index);
        index = end === -1 ? source.length : end;
      } else if (two === "/*") {
        index = source.indexOf("*/", index + 2) + 2;
      } else if (char === '"' || char === "'" || char === "`") {
        index += 1;
        while (index < source.length && source.charAt(index) !== char) {
          index += source.charAt(index) === "\\" ? 2 : 1;
        }
        index += 1;
        code += '""';
      } else {
        code += char;
        index += 1;
      }
    }

    return code;
  }

  test.each(scripts)("%s", (script) => {
    const code = codeOf(fs.readFileSync(path.join(REPO_ROOT, script), "utf8"));

    expect({ script, optionalChaining: /\?\.[^\d]/.test(code) }).toEqual({
      script,
      optionalChaining: false,
    });
    expect({ script, nullish: code.includes("??") }).toEqual({
      script,
      nullish: false,
    });
  });

  test("the check finds what it looks for", () => {
    expect(/\?\.[^\d]/.test(codeOf("const a = b?.c;"))).toBe(true);
    expect(codeOf("const a = b ?? c;").includes("??")).toBe(true);
    expect(/\?\.[^\d]/.test(codeOf('const a = "is it running?.";'))).toBe(
      false,
    );
    expect(/\?\.[^\d]/.test(codeOf("const a = b ? .5 : 1;"))).toBe(false);
  });
});

describe("built-in HTTPS (sslFindings)", () => {
  const {
    isValidLetsEncryptEmail,
    sslFindings,
  } = require("../../Scripts/Install/Preflight");
  const validKey = Buffer.from(
    "-----BEGIN PRIVATE KEY-----\nTEST\n-----END PRIVATE KEY-----\n",
  ).toString("base64");

  test("returns nothing when PROVISION_SSL=false", () => {
    expect(
      sslFindings(
        readSettings(
          "PROVISION_SSL=false\nLETS_ENCRYPT_NOTIFICATION_EMAIL=\nLETS_ENCRYPT_ACCOUNT_KEY=bad\n",
        ),
      ),
    ).toEqual([]);
  });

  test("warns when PROVISION_SSL=true and email is blank or @example.com", () => {
    expect(isValidLetsEncryptEmail("ops@mycompany.io")).toBe(true);
    expect(isValidLetsEncryptEmail("notifications@example.com")).toBe(false);
    expect(isValidLetsEncryptEmail("not-an-email")).toBe(false);

    const blankEmail = sslFindings(
      readSettings(
        `PROVISION_SSL=true\nLETS_ENCRYPT_NOTIFICATION_EMAIL=\nLETS_ENCRYPT_ACCOUNT_KEY=${validKey}\n`,
      ),
    );
    expect(blankEmail).toHaveLength(1);
    expect(blankEmail[0].level).toBe("warn");
    expect(blankEmail[0].message).toContain(
      "LETS_ENCRYPT_NOTIFICATION_EMAIL in config.env is empty",
    );

    const exampleEmail = sslFindings(
      readSettings(
        `PROVISION_SSL=true\nLETS_ENCRYPT_NOTIFICATION_EMAIL=notifications@example.com\nLETS_ENCRYPT_ACCOUNT_KEY=${validKey}\n`,
      ),
    );
    expect(exampleEmail).toHaveLength(1);
    expect(exampleEmail[0].level).toBe("warn");
    expect(exampleEmail[0].message).toContain("invalid contact address");
  });

  test("allows a blank LETS_ENCRYPT_ACCOUNT_KEY, which the server makes and keeps (#13274), but warns on a malformed key", () => {
    expect(
      sslFindings(
        readSettings(
          "PROVISION_SSL=true\nLETS_ENCRYPT_NOTIFICATION_EMAIL=ops@mycompany.io\nLETS_ENCRYPT_ACCOUNT_KEY=\n",
        ),
      ),
    ).toEqual([]);

    const malformed = sslFindings(
      readSettings(
        "PROVISION_SSL=true\nLETS_ENCRYPT_NOTIFICATION_EMAIL=ops@mycompany.io\nLETS_ENCRYPT_ACCOUNT_KEY=not-valid-base64-pem\n",
      ),
    );
    expect(malformed).toHaveLength(1);
    expect(malformed[0].level).toBe("warn");
    expect(malformed[0].message).toContain("base64-encoded PEM private key");
    // Cleared, it stays empty: npm start no longer writes one (#13274).
    expect(malformed[0].message).toContain(
      "Clear LETS_ENCRYPT_ACCOUNT_KEY= so OneUptime makes its own key and keeps it in its database",
    );
    expect(malformed[0].message).not.toContain("npm start generates");
  });
});

/*
 * The scale overlay's tiers (#12928). npm run update ends in npm start, whose
 * `docker compose up --remove-orphans` used to read docker-compose.yml alone
 * and remove the worker containers the guide started with -f and --profile,
 * while config.env kept DISABLE_QUEUE_WORKERS=true: nothing worked the
 * queues, and nothing said so. The guide now names the overlay and its
 * profiles in config.env, and npm start stops before Compose starts anything
 * while config.env hands work to a tier the project would not run.
 */
describe("the scale overlay's tiers", () => {
  const {
    CRITICAL_QUEUE_NAMES,
    ELSEWHERE_SETTING,
    QUEUE_NAMES,
    composeSettingsFor,
    criticalQueuesLeftOut,
    startFindings,
    tiersHandedWork,
  } = require("../../Scripts/Install/ScaleTiers");

  const GUIDE = fs.readFileSync(
    path.join(
      REPO_ROOT,
      "packages",
      "App",
      "FeatureSet",
      "Docs",
      "Content",
      "en",
      "installation",
      "docker-compose.md",
    ),
    "utf8",
  );

  // The config.env lines of the guide's section on the scale overlay.
  function guideLines() {
    const section = GUIDE.slice(
      GUIDE.indexOf("### Scale overlay and opt-in profiles"),
    );
    const open = '```ini title="config.env"\n';
    const start = section.indexOf(open) + open.length;

    return section.slice(start, section.indexOf("\n```", start)).split("\n");
  }

  // config.example.env's settings with `lines` added, as WithConfig.sh exports them.
  function valuesWith(lines) {
    return Object.fromEntries(
      readSettings(`${TEMPLATE}\n${lines.join("\n")}\n`),
    );
  }

  // The stock project's rendered config, with `extra` services.
  function projectWith(extra) {
    const config = renderedConfig();

    Object.assign(config.services, extra || {});

    return config;
  }

  const TIER_SERVICES = {
    worker: { deploy: { replicas: 2 } },
    "critical-worker": { deploy: { replicas: 2 } },
    "telemetry-writer": { deploy: { replicas: 2 } },
    pgbouncer: {},
  };

  test("the guide names the overlay and its profiles in config.env, with each profile's settings", () => {
    expect(guideLines()).toEqual([
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
      "COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer",
      "DISABLE_QUEUE_WORKERS=true",
      "WORKER_QUEUES=-critical",
      "TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
      "DATABASE_HOST=pgbouncer",
      "DATABASE_PORT=6432",
    ]);
    // No longer -f and --profile on a command line, which nothing kept.
    expect(GUIDE).not.toContain("--profile worker");
    // An active COMPOSE_FILE= would be merged into every config.env by npm run update.
    expect(readSettings(TEMPLATE).has("COMPOSE_FILE")).toBe(false);
    expect(readSettings(TEMPLATE).has("COMPOSE_PROFILES")).toBe(false);
    expect(TEMPLATE).toContain(
      "#   COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\n#   COMPOSE_PROFILES=worker\n",
    );
    expect(TEMPLATE).toContain(`#   ${ELSEWHERE_SETTING}=worker\n`);
  });

  test("the stock install, whose app works every queue, hands no tier work and hears nothing", () => {
    expect(tiersHandedWork(valuesWith([]))).toEqual([]);
    expect(startFindings(valuesWith([]), renderedConfig())).toEqual([]);
  });

  test("DISABLE_QUEUE_WORKERS=true with no worker service stops npm start, naming COMPOSE_PROFILES and DISABLE_QUEUE_WORKERS", () => {
    const findings = startFindings(
      valuesWith(["DISABLE_QUEUE_WORKERS=true"]),
      renderedConfig(),
    );

    expect(findings).toEqual([
      {
        level: "stop",
        message:
          "DISABLE_QUEUE_WORKERS=true leaves the queues to worker containers, and none would run: this Compose project has no worker service, so nothing would send notifications, run scheduled jobs or process probe results and telemetry. Add COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=worker to config.env, or set DISABLE_QUEUE_WORKERS=false, so the app works the queues. If the workers run on another server and share this one's Valkey, set ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker.",
      },
    ]);
  });

  // The app reads true in any case (#12876), so npm start does too.
  test("DISABLE_QUEUE_WORKERS=TRUE turns the app's queue workers off as true does, and stops npm start the same way", () => {
    const findings = startFindings(
      valuesWith(["DISABLE_QUEUE_WORKERS=TRUE"]),
      renderedConfig(),
    );

    expect(
      findings.map((finding) => {
        return finding.level;
      }),
    ).toEqual(["stop"]);
    expect(findings[0].message).toContain(
      "DISABLE_QUEUE_WORKERS=TRUE leaves the queues to worker containers, and none would run",
    );
  });

  test.each([
    [
      "DATABASE_HOST=pgbouncer",
      "pgbouncer",
      "so OneUptime could not reach its database",
      "set DATABASE_HOST=postgres and DATABASE_PORT=5432",
    ],
    [
      "TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
      "telemetry-writer",
      "so logs, traces and metrics would not be stored",
      "empty TELEMETRY_WRITER_URL",
    ],
  ])(
    "%s with no %s service stops npm start too",
    (setting, service, consequence, instead) => {
      const findings = startFindings(valuesWith([setting]), renderedConfig());

      expect(
        findings.map((finding) => {
          return finding.level;
        }),
      ).toEqual(["stop"]);
      expect(findings[0].message).toContain(
        `${setting} ${service === "pgbouncer" ? "connects OneUptime to PostgreSQL through a pgbouncer container" : "sends telemetry's ClickHouse inserts to telemetry-writer containers"}, and none would run: this Compose project has no ${service} service, ${consequence}.`,
      );
      expect(findings[0].message).toContain(
        `Add COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=${service} to config.env, or ${instead}`,
      );
      expect(findings[0].message).toContain(
        `set ${ELSEWHERE_SETTING}=${service}.`,
      );
    },
  );

  test("each tier missing has its own line, and each gives the whole COMPOSE_PROFILES to set", () => {
    const findings = startFindings(
      valuesWith([
        "DISABLE_QUEUE_WORKERS=true",
        "TELEMETRY_WRITER_URL=http://telemetry-writer:3002/",
        "DATABASE_HOST=pgbouncer",
      ]),
      renderedConfig(),
    );

    expect(
      findings.map((finding) => {
        return finding.level;
      }),
    ).toEqual(["stop", "stop", "stop"]);
    for (const finding of findings) {
      expect(finding.message).toContain(
        "COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer to config.env",
      );
    }
  });

  test.each([
    "DISABLE_QUEUE_WORKERS=false",
    "DISABLE_QUEUE_WORKERS=",
    // The app reads true or false alone, in any case (EnvironmentConfig.ts).
    "DISABLE_QUEUE_WORKERS=1",
    "TELEMETRY_WRITER_URL=",
    "TELEMETRY_WRITER_URL=https://writer.example.com:3002",
    "DATABASE_HOST=postgres",
    "DATABASE_HOST=db.example.com",
  ])("%s hands no tier work", (setting) => {
    expect(startFindings(valuesWith([setting]), renderedConfig())).toEqual([]);
  });

  test("with every tier config.env hands work to in the project: one line, and npm start goes on", () => {
    expect(
      startFindings(valuesWith(guideLines()), projectWith(TIER_SERVICES)),
    ).toEqual([
      {
        level: "ok",
        message:
          "The worker, critical-worker, telemetry-writer and pgbouncer services that config.env hands work to start with OneUptime.",
      },
    ]);
  });

  test("a worker service with no replica runs no worker", () => {
    const findings = startFindings(
      valuesWith(guideLines().concat(["WORKER_REPLICAS=0"])),
      projectWith(
        Object.assign({}, TIER_SERVICES, {
          worker: { deploy: { replicas: 0 } },
        }),
      ),
    );

    expect(findings[0]).toEqual({
      level: "stop",
      message:
        "DISABLE_QUEUE_WORKERS=true leaves the queues to worker containers, and none would run: WORKER_REPLICAS is 0, so nothing would send notifications, run scheduled jobs or process probe results and telemetry. Set WORKER_REPLICAS to 1 or more in config.env, or set DISABLE_QUEUE_WORKERS=false, so the app works the queues.",
    });
    expect(findings[1].level).toBe("ok");
  });

  test("a tier that runs on another server is named in ONEUPTIME_TIERS_ON_OTHER_HOSTS, and not looked for here", () => {
    expect(
      startFindings(
        valuesWith([
          "DISABLE_QUEUE_WORKERS=true",
          `${ELSEWHERE_SETTING}=worker`,
        ]),
        renderedConfig(),
      ),
    ).toEqual([
      {
        level: "ok",
        message:
          "worker runs on another server, as ONEUPTIME_TIERS_ON_OTHER_HOSTS says, so npm start does not look for it here.",
      },
    ]);

    // Only the tiers it names.
    expect(
      startFindings(
        valuesWith([
          "DISABLE_QUEUE_WORKERS=true",
          "DATABASE_HOST=pgbouncer",
          `${ELSEWHERE_SETTING}=Worker`,
        ]),
        renderedConfig(),
      ).map((finding) => {
        return finding.level;
      }),
    ).toEqual(["stop", "ok"]);
  });

  test("a word in ONEUPTIME_TIERS_ON_OTHER_HOSTS that names no tier is said, and the check still runs", () => {
    const findings = startFindings(
      valuesWith([
        "DISABLE_QUEUE_WORKERS=true",
        `${ELSEWHERE_SETTING}=workers`,
      ]),
      renderedConfig(),
    );

    expect(findings[0]).toEqual({
      level: "warn",
      message:
        "ONEUPTIME_TIERS_ON_OTHER_HOSTS in config.env names workers, which is no tier of the scale overlay: name worker, critical-worker, telemetry-writer or pgbouncer.",
    });
    expect(findings[1].level).toBe("stop");
  });

  /*
   * The critical-worker profile (#12914): with WORKER_QUEUES leaving the
   * critical queues out of the app and the workers, only critical-worker
   * containers take on-call paging and the probes' results, so npm start
   * stops while none would run, as it does for the other tiers.
   */
  describe("the critical-worker tier", () => {
    // A pure TypeScript module of packages/Common, loaded as the module it is.
    function loadCommonModule(relativePath) {
      const file = path.join(REPO_ROOT, "packages", "Common", relativePath);
      const { outputText } = ts.transpileModule(fs.readFileSync(file, "utf8"), {
        compilerOptions: {
          module: ts.ModuleKind.CommonJS,
          target: ts.ScriptTarget.ES2019,
        },
        fileName: file,
      });
      const loaded = new Module(file);

      loaded.filename = file;
      loaded.paths = [];
      loaded._compile(outputText, file);

      return loaded.exports;
    }

    const rustQueuesSource = fs.readFileSync(
      path.join(REPO_ROOT, "rust", "crates", "ou-workers", "src", "queues.rs"),
      "utf8",
    );

    // The values of the server's QueueName enum, in its order.
    function serverQueueNames() {
      const start = rustQueuesSource.indexOf("pub enum QueueName {");
      const body = rustQueuesSource.slice(
        start,
        rustQueuesSource.indexOf("\n}", start),
      );

      return Array.from(body.matchAll(/^\s+([A-Z]\w+),$/gm)).map((match) => {
        return match[1];
      });
    }

    // The critical queues from Rust's QueueName::is_critical.
    function serverCriticalQueueNames() {
      const match = rustQueuesSource.match(
        /pub const fn is_critical\(self\) -> bool \{[\s\S]*?matches!\(\s*self,([\s\S]*?)\)/,
      );

      return Array.from(
        (match ? match[1] : "").matchAll(/Self::([A-Z]\w+)/g),
      ).map((entry) => {
        return entry[1];
      });
    }

    test("knows the server's queues, and the critical workers' among them", () => {
      expect(QUEUE_NAMES).toEqual(serverQueueNames());
      expect(CRITICAL_QUEUE_NAMES).toEqual(serverCriticalQueueNames());
    });

    test.each([
      ["", []],
      ["-critical", CRITICAL_QUEUE_NAMES],
      ["critical", []],
      ["all", []],
      ["-all", CRITICAL_QUEUE_NAMES],
      ["Telemetry", CRITICAL_QUEUE_NAMES],
      [
        "telemetry,workercritical",
        CRITICAL_QUEUE_NAMES.filter((queue) => {
          return queue !== "WorkerCritical";
        }),
      ],
      ["Telemtry", []],
      ["-Telemetry", []],
      ["all,-WorkerCritical", ["WorkerCritical"]],
      [" - critical , Telemetry", CRITICAL_QUEUE_NAMES],
      ["-critical,MonitorIngest", CRITICAL_QUEUE_NAMES],
      [
        "WorkerCritical,MonitorIngest,TelemetryMonitorEvaluation,RecordCreatedFollowUp",
        [],
      ],
    ])(
      "reads WORKER_QUEUES=%j as the app and the worker containers do",
      (value, expectedLeftOut) => {
        expect(criticalQueuesLeftOut(value)).toEqual(expectedLeftOut);
      },
    );

    test("WORKER_QUEUES=-critical with no critical-worker service stops npm start, naming COMPOSE_PROFILES and WORKER_QUEUES", () => {
      expect(
        startFindings(
          valuesWith(["WORKER_QUEUES=-critical"]),
          renderedConfig(),
        ),
      ).toEqual([
        {
          level: "stop",
          message:
            "WORKER_QUEUES=-critical leaves on-call paging and the probes' results to critical-worker containers, and none would run: this Compose project has no critical-worker service, so nothing would page the on-call, open incidents from the probes' results or evaluate telemetry monitors. Add COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=critical-worker to config.env, or empty WORKER_QUEUES, so the app and the workers work every queue. If the critical workers run on another server and share this one's Valkey, set ONEUPTIME_TIERS_ON_OTHER_HOSTS=critical-worker.",
        },
      ]);
    });

    test("a WORKER_QUEUES that names other queues alone leaves the critical ones to critical workers too", () => {
      expect(
        startFindings(
          valuesWith(["WORKER_QUEUES=Telemetry"]),
          renderedConfig(),
        ).map((finding) => {
          return finding.level;
        }),
      ).toEqual(["stop"]);
    });

    test.each([
      "WORKER_QUEUES=",
      "WORKER_QUEUES=all",
      "WORKER_QUEUES=critical",
      "WORKER_QUEUES=-Telemetry",
      // An entry that names no queue counts for nothing, as on the server.
      "WORKER_QUEUES=-critcal",
    ])("%s hands the critical workers no work", (setting) => {
      expect(startFindings(valuesWith([setting]), renderedConfig())).toEqual(
        [],
      );
    });

    test("CRITICAL_WORKER_REPLICAS=0 runs no critical worker", () => {
      const findings = startFindings(
        valuesWith(["WORKER_QUEUES=-critical", "CRITICAL_WORKER_REPLICAS=0"]),
        projectWith({ "critical-worker": { deploy: { replicas: 0 } } }),
      );

      expect(findings).toEqual([
        {
          level: "stop",
          message:
            "WORKER_QUEUES=-critical leaves on-call paging and the probes' results to critical-worker containers, and none would run: CRITICAL_WORKER_REPLICAS is 0, so nothing would page the on-call, open incidents from the probes' results or evaluate telemetry monitors. Set CRITICAL_WORKER_REPLICAS to 1 or more in config.env, or empty WORKER_QUEUES, so the app and the workers work every queue.",
        },
      ]);
    });

    test("critical workers on another server are named in ONEUPTIME_TIERS_ON_OTHER_HOSTS", () => {
      expect(
        startFindings(
          valuesWith([
            "WORKER_QUEUES=-critical",
            `${ELSEWHERE_SETTING}=critical-worker`,
          ]),
          renderedConfig(),
        ),
      ).toEqual([
        {
          level: "ok",
          message:
            "critical-worker runs on another server, as ONEUPTIME_TIERS_ON_OTHER_HOSTS says, so npm start does not look for it here.",
        },
      ]);
    });
  });

  describe("what to add to config.env", () => {
    test("COMPOSE_PROFILES keeps the profiles it lists, ClamAV's among them", () => {
      expect(
        composeSettingsFor({ COMPOSE_PROFILES: "clamav" }, ["worker"]),
      ).toEqual([
        "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
        "COMPOSE_PROFILES=clamav,worker",
      ]);
    });

    test("never docker-compose.override.yml, which WithConfig.sh adds after COMPOSE_FILE's files, and which, named, would stop Compose once deleted (#12841)", () => {
      expect(composeSettingsFor({}, ["worker"])).toEqual([
        "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
        "COMPOSE_PROFILES=worker",
      ]);
    });

    test("a COMPOSE_FILE with the overlay already needs only the profile", () => {
      expect(
        composeSettingsFor(
          {
            COMPOSE_FILE: "./docker-compose.yml:./docker-compose.scale.yml",
            COMPOSE_PROFILES: "worker",
          },
          ["worker", "pgbouncer"],
        ),
      ).toEqual(["COMPOSE_PROFILES=worker,pgbouncer"]);
    });

    test("COMPOSE_FILE keeps its files, and its separator", () => {
      expect(
        composeSettingsFor(
          {
            COMPOSE_FILE: "docker-compose.yml;docker-compose.mine.yml",
            COMPOSE_PATH_SEPARATOR: ";",
          },
          ["worker"],
        ),
      ).toEqual([
        "COMPOSE_FILE=docker-compose.yml;docker-compose.scale.yml;docker-compose.mine.yml",
        "COMPOSE_PROFILES=worker",
      ]);
    });

    test("nothing missing, nothing to add", () => {
      expect(composeSettingsFor({}, [])).toEqual([]);
    });
  });

  describe("in npm start's checks", () => {
    test("config.env handing the queues to no worker stops the start, and Compose renders the project once", async () => {
      let renders = 0;
      const result = await runWith({
        config: `${TEMPLATE}\nDISABLE_QUEUE_WORKERS=true\n`,
        docker: healthyDocker({
          "docker compose config": () => {
            renders += 1;
            return answered(JSON.stringify(renderedConfig()));
          },
        }),
      });

      expect(result.code).toBe(1);
      expect(
        result.lines.filter((line) => {
          return line.startsWith("  ✗ DISABLE_QUEUE_WORKERS=true");
        }),
      ).toHaveLength(1);
      expect(result.lines).toContain(
        `OneUptime did not start. Fix what is marked ✗, then run npm start again. The Docker Compose guide has more: ${DOCS_URL}`,
      );
      expect(renders).toBe(1);
    });

    test("the guide's settings, with the tiers in the project: a ✓, and the start goes on", async () => {
      const result = await runWith({
        config: `${TEMPLATE}\n${guideLines().join("\n")}\n`,
        docker: healthyDocker({
          "docker compose config": answered(
            JSON.stringify(projectWith(TIER_SERVICES)),
          ),
        }),
      });

      expect(result.code).toBe(0);
      expect(result.lines).toContain(
        "  ✓ The worker, critical-worker, telemetry-writer and pgbouncer services that config.env hands work to start with OneUptime.",
      );
    });

    test("ONEUPTIME_SKIP_PREFLIGHT=true skips it with the rest", async () => {
      const result = await runWith({
        config: `${TEMPLATE}\nDISABLE_QUEUE_WORKERS=true\n`,
        env: { PATH: process.env.PATH, [SKIP_SETTING]: "true" },
      });

      expect(result.code).toBe(0);
    });
  });

  /*
   * Compose itself, reading the repository's files with the settings
   * config.env would hand it, as `docker compose up --remove-orphans` and
   * `docker compose pull` do when npm start and npm run update run them
   * through WithConfig.sh.
   */
  describeWithCompose("with Docker Compose", () => {
    // What Compose renders with config.example.env and `lines`, and nothing of the shell's COMPOSE_*.
    function rendered(lines) {
      return renderCompose(
        [],
        Object.assign(
          { COMPOSE_FILE: undefined, COMPOSE_PROFILES: undefined },
          Object.fromEntries(readSettings(lines.join("\n"))),
        ),
      );
    }

    test("the guide's config.env lines give Compose the four tiers, and give the app their settings", () => {
      const project = rendered(guideLines());

      expect(Object.keys(project.services)).toEqual(
        expect.arrayContaining([
          "worker",
          "critical-worker",
          "telemetry-writer",
          "pgbouncer",
        ]),
      );
      expect(project.services.app.environment).toEqual(
        expect.objectContaining({
          DISABLE_QUEUE_WORKERS: "true",
          WORKER_QUEUES: "-critical",
          TELEMETRY_WRITER_URL: "http://telemetry-writer:3002",
          DATABASE_HOST: "pgbouncer",
        }),
      );
      expect(
        startFindings(valuesWith(guideLines()), project).map((finding) => {
          return finding.level;
        }),
      ).toEqual(["ok"]);
    });

    test.each([[[]], [["COMPOSE_PROFILES=clamav"]]])(
      "the settings alone (%j), as the guide used to leave them, stop npm start; what it says to add gives Compose the tiers",
      (before) => {
        const settingsOnly = before.concat(
          guideLines().filter((line) => {
            return !line.startsWith("COMPOSE_");
          }),
        );
        const stops = startFindings(
          valuesWith(settingsOnly),
          rendered(settingsOnly),
        );

        expect(
          stops.map((finding) => {
            return finding.level;
          }),
        ).toEqual(["stop", "stop", "stop", "stop"]);

        const add =
          /Add (COMPOSE_FILE=\S+) and (COMPOSE_PROFILES=\S+) to config\.env/.exec(
            stops[0].message,
          );
        const fixed = settingsOnly.concat([add[1], add[2]]);
        const project = rendered(fixed);

        expect(
          startFindings(valuesWith(fixed), project).map((finding) => {
            return finding.level;
          }),
        ).toEqual(["ok"]);
        // ClamAV's profile stays on.
        expect(Boolean(project.services.clamav)).toBe(before.length > 0);
      },
    );
  });
});

describe("the override files (#12841)", () => {
  const OVERRIDE = "services:\n  app:\n    environment:\n      MINE: yes\n";

  // A healthy Docker whose `docker compose config` records the COMPOSE_FILE it was given.
  function recordingDocker() {
    const given = [];

    return {
      given: given,
      docker: healthyDocker({
        "docker compose config": (_line, options) => {
          given.push(
            Object.prototype.hasOwnProperty.call(options.env, "COMPOSE_FILE")
              ? options.env.COMPOSE_FILE
              : null,
          );
          return answered(JSON.stringify(renderedConfig()));
        },
      }),
    };
  }

  test("with COMPOSE_FILE in config.env, Compose renders the ports with docker-compose.override.yml last, as WithConfig.sh hands it", async () => {
    const recorded = recordingDocker();
    const result = await runWith({
      config: `${TEMPLATE}\nCOMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml\n`,
      files: { "docker-compose.override.yml": OVERRIDE },
      docker: recorded.docker,
    });

    expect(result.code).toBe(0);
    expect(recorded.given).toEqual([
      "docker-compose.yml:docker-compose.low-ram.yml:docker-compose.override.yml",
    ]);
    expect(
      result.lines.filter((line) => {
        return line.indexOf("override") !== -1;
      }),
    ).toEqual([]);
  });

  test("with no COMPOSE_FILE, Compose picks the files itself, as before", async () => {
    const recorded = recordingDocker();

    await runWith({
      config: TEMPLATE,
      files: { "docker-compose.override.yml": OVERRIDE },
      docker: recorded.docker,
    });

    expect(recorded.given).toEqual([null]);
  });

  test("an override file Compose will not read is said, with where its settings go", async () => {
    const result = await runWith({
      config: TEMPLATE,
      files: {
        "compose.override.yml": OVERRIDE,
        "docker-compose.override.yml": OVERRIDE,
      },
    });

    expect(result.code).toBe(0);
    expect(result.lines).toContain(
      "  ! docker-compose.override.yml is in this folder, but Compose does not read it: it reads one override file alone, compose.override.yml. Move what it holds into compose.override.yml, then remove it.",
    );
  });

  test("one named in COMPOSE_FILE, and another beside it that it leaves out", async () => {
    const result = await runWith({
      config: `${TEMPLATE}\nCOMPOSE_FILE=docker-compose.yml:docker-compose.override.yml\n`,
      files: {
        "docker-compose.override.yml": OVERRIDE,
        "docker-compose.override.yaml": OVERRIDE,
      },
    });

    expect(result.lines).toContain(
      "  ! docker-compose.override.yaml is in this folder, but Compose does not read it: COMPOSE_FILE names docker-compose.override.yml instead. Name it in COMPOSE_FILE too, or move what it holds into docker-compose.override.yml.",
    );
  });
});

describe("a name in config.env that reaches no part of OneUptime (#12878)", () => {
  const COMPOSE_FILES = [
    "docker-compose.base.yml",
    "docker-compose.yml",
    "docker-compose.scale.yml",
  ];

  test("PORT=4000 is said, with ONEUPTIME_HTTP_PORT, and OneUptime still starts (#2195)", async () => {
    const result = await runWith({
      config: `${TEMPLATE}\nPORT=4000\n`,
      files: COMPOSE_FILES,
    });

    expect(result.code).toBe(0);
    expect(result.lines).toContain(
      "  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?",
    );
  });

  test("a misspelt setting is said with the one it is close to", async () => {
    const result = await runWith({
      config: `${TEMPLATE}\nPROVISON_SSL=true\n`,
      files: COMPOSE_FILES,
    });

    expect(result.code).toBe(0);
    expect(result.lines).toContain(
      "  ! PROVISON_SSL in config.env is not a setting OneUptime reads, so it does nothing. Did you mean PROVISION_SSL?",
    );
  });

  test("a stock config.env, and a setting the server reads by name alone, are not said", async () => {
    const result = await runWith({
      config: `${TEMPLATE}\nIDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50\n`,
      files: COMPOSE_FILES,
    });

    expect(
      result.lines.filter((line) => {
        return line.includes(" in config.env is not a setting");
      }),
    ).toEqual([]);
  });

  test("without the compose files nothing is said about names, rather than every name said to be unknown", async () => {
    const result = await runWith({ config: `${TEMPLATE}\nPORT=4000\n` });

    expect(
      result.lines.filter((line) => {
        return line.includes("PORT in config.env");
      }),
    ).toEqual([]);
  });
});
