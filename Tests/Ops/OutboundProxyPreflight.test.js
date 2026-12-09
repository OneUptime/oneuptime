"use strict";

/**
 * Behind an outbound proxy, npm start says what each part still needs before
 * Docker pulls anything (#12973).
 *
 * The Docker daemon pulls OneUptime's images through a proxy of its own,
 * never the shell's; the app and the global Runner take HTTPS_PROXY,
 * HTTP_PROXY and NO_PROXY from config.env. A server that reaches the
 * internet only through a proxy failed its first npm start in its first
 * pull, with a registry timeout. Preflight now warns first.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  CONTAINER_PROXY_SETTINGS,
  DOCS_URL,
  daemonProxyFindings,
  outboundProxyFindings,
  proxyHostOf,
} = require("../../Scripts/Install/OutboundProxyPreflight");
const { run } = require("../../Scripts/Install/Preflight");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const PASSWORD = "s3cret-pa55";
const PROXY = `http://ops:${PASSWORD}@proxy.corp.example:3128`;
const DAEMON_PROXY_COMMAND =
  "docker info --format {{.HTTPProxy}}|{{.HTTPSProxy}}";

const answered = (stdout) => {
  return { status: 0, stdout: stdout, stderr: "" };
};

/*
 * A runCommand stub (spawnSync's signature and result) answering each
 * `<command> <args>` by the longest prefix in `answers`; anything else fails.
 */
function commands(answers) {
  const calls = [];
  const runCommand = (command, args) => {
    const line = [command].concat(args).join(" ");
    const prefix = Object.keys(answers)
      .filter((candidate) => {
        return line.startsWith(candidate);
      })
      .sort((a, b) => {
        return b.length - a.length;
      })[0];

    calls.push(line);

    return prefix
      ? answers[prefix]
      : { status: 1, stdout: "", stderr: `no answer for ${line}` };
  };

  return { calls: calls, runCommand: runCommand };
}

// The Docker daemon's proxy, as docker info shows it.
const daemonWith = (httpProxy, httpsProxy) => {
  return commands({
    [DAEMON_PROXY_COMMAND]: answered(`${httpProxy}|${httpsProxy}\n`),
  });
};

const messagesOf = (findings) => {
  return findings.map((finding) => {
    return finding.message;
  });
};

describe("outboundProxyFindings", () => {
  test("says nothing, and asks Docker nothing, with no proxy anywhere", () => {
    const docker = daemonWith("", "");

    expect(
      outboundProxyFindings({
        env: { PATH: "/usr/bin" },
        settings: new Map([
          ["HTTPS_PROXY", ""],
          ["HTTP_PROXY", ""],
        ]),
        runCommand: docker.runCommand,
      }),
    ).toEqual([]);
    expect(docker.calls).toEqual([]);
  });

  test("a proxy in the shell and none for the Docker daemon: the pulls will time out, said before them", () => {
    const findings = outboundProxyFindings({
      env: { HTTPS_PROXY: "http://proxy.corp.example:3128" },
      settings: new Map([
        ["HTTPS_PROXY", ""],
        ["HTTP_PROXY", ""],
      ]),
      runCommand: daemonWith("", "").runCommand,
    });

    expect(findings.map((finding) => finding.level)).toEqual(["warn", "warn"]);
    expect(messagesOf(findings)[0]).toContain(
      "Your shell sends through a proxy (HTTPS_PROXY, proxy.corp.example:3128), but config.env names none, so OneUptime's app and global Runner send directly.",
    );
    expect(messagesOf(findings)[1]).toContain(
      "but the Docker daemon has none (docker info), and it is the daemon that pulls OneUptime's images: the pulls will time out.",
    );
    expect(messagesOf(findings)[1]).toContain("sudo systemctl edit docker");
    expect(messagesOf(findings)[1]).toContain(DOCS_URL);
  });

  test("a proxy in config.env the Docker daemon has too: nothing to say", () => {
    expect(
      outboundProxyFindings({
        env: {},
        settings: new Map([
          ["HTTPS_PROXY", PROXY],
          ["HTTP_PROXY", PROXY],
        ]),
        runCommand: daemonWith(
          "http://xxxxx:xxxxx@proxy.corp.example:3128",
          "http://xxxxx:xxxxx@proxy.corp.example:3128",
        ).runCommand,
      }),
    ).toEqual([]);
  });

  test("a proxy in config.env and none for the daemon names the proxy, never its password", () => {
    const findings = outboundProxyFindings({
      env: {},
      settings: new Map([["HTTPS_PROXY", PROXY]]),
      runCommand: daemonWith("", "").runCommand,
    });

    expect(messagesOf(findings)).toHaveLength(1);
    expect(messagesOf(findings)[0]).toContain(
      "This server sends through a proxy (proxy.corp.example:3128), but the Docker daemon has none",
    );
    expect(JSON.stringify(findings)).not.toContain(PASSWORD);
    expect(JSON.stringify(findings)).not.toContain("ops:");
  });

  test("a config.env from before these settings: the containers take the shell's proxy, and npm run update adds them", () => {
    const findings = outboundProxyFindings({
      env: { HTTPS_PROXY: PROXY },
      settings: new Map([["HOST", "oneuptime.example.com"]]),
      runCommand: daemonWith("http://proxy.corp.example:3128", "").runCommand,
    });

    expect(messagesOf(findings)).toEqual([
      `OneUptime's app and global Runner take the proxy in your shell (HTTPS_PROXY, proxy.corp.example:3128), as config.env names none. Set HTTPS_PROXY, HTTP_PROXY and NO_PROXY in config.env, so they keep it whatever shell runs npm start: npm run update adds them. See ${DOCS_URL}`,
    ]);
  });

  test("a proxy on this server's loopback address, which inside a container is the container itself", () => {
    const findings = outboundProxyFindings({
      env: {},
      settings: new Map([
        ["HTTPS_PROXY", "http://127.0.0.1:3128"],
        ["HTTP_PROXY", "http://localhost:3128"],
      ]),
      runCommand: daemonWith("http://127.0.0.1:3128", "").runCommand,
    });

    expect(messagesOf(findings)).toEqual([
      `HTTPS_PROXY in config.env is 127.0.0.1:3128, this server's loopback address. Inside OneUptime's containers that address is the container itself, so every request they send to the internet fails. Name the proxy by an address the containers reach, such as this server's own address, then run npm start again. See ${DOCS_URL}`,
    ]);
  });

  test("a daemon whose proxy cannot be read is said so, never taken for one that has it", () => {
    const findings = outboundProxyFindings({
      env: { https_proxy: "proxy.corp.example:3128" },
      settings: new Map([["HTTPS_PROXY", "http://proxy.corp.example:3128"]]),
      runCommand: commands({}).runCommand,
    });

    expect(messagesOf(findings)).toEqual([
      `Could not read the Docker daemon's proxy (docker info). If pulling OneUptime's images times out, give the daemon your proxy as ${DOCS_URL} shows, restart Docker, then run npm start again.`,
    ]);
  });

  test("with Docker not answering, says only what it can tell without it", () => {
    expect(
      outboundProxyFindings({
        env: { HTTPS_PROXY: "http://proxy.corp.example:3128" },
        settings: new Map([["HTTPS_PROXY", "http://proxy.corp.example:3128"]]),
        runCommand: null,
      }),
    ).toEqual([]);
  });
});

/*
 * The daemon's part alone, for npm run update, npm run rollback and npm run
 * upgrade, which pull before their npm start runs (PullImages.js, #13109):
 * the same check, naming the command to run again.
 */
describe("daemonProxyFindings", () => {
  test("is the check outboundProxyFindings ends with, word for word", () => {
    const options = {
      env: { HTTPS_PROXY: "http://proxy.corp.example:3128" },
      settings: new Map([["HTTPS_PROXY", "http://proxy.corp.example:3128"]]),
    };
    const alone = daemonProxyFindings(
      Object.assign({ runCommand: daemonWith("", "").runCommand }, options),
    );

    expect(alone).toHaveLength(1);
    expect(
      outboundProxyFindings(
        Object.assign({ runCommand: daemonWith("", "").runCommand }, options),
      ),
    ).toEqual(alone);
    expect(messagesOf(alone)[0]).toContain(
      "restart Docker, then run npm start again.",
    );
  });

  test("names the command that pulls, as what to run again", () => {
    const options = {
      env: { https_proxy: "proxy.corp.example:3128" },
      settings: new Map(),
      command: "npm run rollback",
    };

    expect(
      messagesOf(
        daemonProxyFindings(
          Object.assign({ runCommand: daemonWith("", "").runCommand }, options),
        ),
      ),
    ).toEqual([
      `This server sends through a proxy (proxy.corp.example:3128), but the Docker daemon has none (docker info), and it is the daemon that pulls OneUptime's images: the pulls will time out. Give the daemon your proxy (sudo systemctl edit docker, as ${DOCS_URL} shows), restart Docker, then run npm run rollback again. If Docker reaches its registry another way, such as a registry mirror, ignore this.`,
    ]);
    expect(
      messagesOf(
        daemonProxyFindings(
          Object.assign({ runCommand: commands({}).runCommand }, options),
        ),
      ),
    ).toEqual([
      `Could not read the Docker daemon's proxy (docker info). If pulling OneUptime's images times out, give the daemon your proxy as ${DOCS_URL} shows, restart Docker, then run npm run rollback again.`,
    ]);
  });

  test("asks Docker nothing with no proxy, and says nothing of a daemon that has one", () => {
    const quiet = daemonWith("", "");

    expect(
      daemonProxyFindings({
        env: {},
        settings: new Map([["HTTPS_PROXY", ""]]),
        runCommand: quiet.runCommand,
        command: "npm run update",
      }),
    ).toEqual([]);
    expect(quiet.calls).toEqual([]);
    expect(
      daemonProxyFindings({
        env: { HTTPS_PROXY: "http://proxy.corp.example:3128" },
        settings: new Map(),
        runCommand: daemonWith("", "http://proxy.corp.example:3128").runCommand,
        command: "npm run update",
      }),
    ).toEqual([]);
  });
});

describe("proxyHostOf", () => {
  test.each([
    ["http://ops:pw@proxy.corp.example:3128", "proxy.corp.example:3128"],
    ["https://proxy.corp.example", "proxy.corp.example:443"],
    ["proxy.corp.example:8080", "proxy.corp.example:8080"],
    ["http://[fd00::3]:3128", "[fd00::3]:3128"],
  ])("%s is %s", (value, shown) => {
    expect(proxyHostOf(value).shown).toBe(shown);
  });

  test("a value that is not a URL is no proxy at all", () => {
    expect(proxyHostOf("http://proxy corp")).toBeNull();
  });
});

describe("the page the warnings link to", () => {
  const section = () => {
    const page = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
      ),
      "utf8",
    );
    const start = page.indexOf("\n## Behind an outbound proxy\n");

    return start === -1
      ? ""
      : page.slice(start, page.indexOf("\n## ", start + 1));
  };

  test("has the section the link's anchor names", () => {
    expect(
      DOCS_URL.endsWith(
        "/installation/docker-compose#behind-an-outbound-proxy",
      ),
    ).toBe(true);
    expect(section()).not.toBe("");
  });

  test("shows each fix the warnings ask for: config.env's settings and the Docker daemon's proxy", () => {
    for (const name of CONTAINER_PROXY_SETTINGS) {
      expect(section()).toContain(`\n${name}=http://`);
    }

    expect(section()).toContain("\nNO_PROXY=");

    expect(section()).toContain("sudo systemctl edit docker");
    expect(section()).toContain("sudo systemctl restart docker");
    expect(section()).toContain("npm run update");
  });
});

describe("npm start", () => {
  test("runs these checks before Docker Compose pulls and starts anything", () => {
    const start = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
    ).scripts.start;

    expect(start.indexOf("Scripts/Install/Preflight.js")).toBeGreaterThan(-1);
    expect(start.indexOf("Scripts/Install/Preflight.js")).toBeLessThan(
      start.indexOf("docker compose up"),
    );
  });

  test("warns, with config.env as config.example.env ships it, when the shell has HTTPS_PROXY and the Docker daemon none", async () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-outbound-proxy-"),
    );
    const lines = [];

    fs.copyFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      path.join(directory, "config.example.env"),
    );
    fs.copyFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      path.join(directory, "config.env"),
    );
    fs.chmodSync(path.join(directory, "config.env"), 0o600);

    try {
      await run({
        cwd: directory,
        env: {
          PATH: process.env.PATH,
          HTTPS_PROXY: "http://proxy.corp.example:3128",
        },
        log: (message) => {
          lines.push.apply(lines, String(message).split("\n"));
        },
        runCommand: commands({
          [DAEMON_PROXY_COMMAND]: answered("|\n"),
          "docker info": answered("29.8.1|16000000000|/var/lib/docker\n"),
          "docker compose version": answered("5.5.1\n"),
          "df -Pk": answered(
            "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 811000000 600000000 117187500 85% /\n",
          ),
        }).runCommand,
        isPortInUse: () => {
          return Promise.resolve(false);
        },
        lookupHost: () => {
          return Promise.resolve(null);
        },
        interfaces: {},
      });
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }

    expect(
      lines.some((line) => {
        return line.includes(
          "but the Docker daemon has none (docker info), and it is the daemon that pulls OneUptime's images",
        );
      }),
    ).toBe(true);
    expect(
      lines.some((line) => {
        return line.includes(
          "Your shell sends through a proxy (HTTPS_PROXY, proxy.corp.example:3128), but config.env names none",
        );
      }),
    ).toBe(true);
  });
});
