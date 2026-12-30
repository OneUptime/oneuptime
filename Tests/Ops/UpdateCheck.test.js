"use strict";

/**
 * SCRIPTS/RELEASE/UPDATECHECK.JS FINDS WHAT AN UPDATE LOSES (#13759).
 *
 * release.yml updates the release before to each new one as the people who
 * run OneUptime do, and this script says whether anybody would notice. So
 * these hold it to both: it passes where all is as it was, and it fails, and
 * names what is wrong, for each thing an update could take away.
 *
 * OneUptime is a stand-in here (Utils/FakeOneUptime.js), whose minutes are
 * short. The mail server and the website are the script's own.
 */

// Before the script is read: how long a second of its waiting is.
process.env.UPDATE_CHECK_SECOND = "20";

const fs = require("fs");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

const { FakeOneUptime } = require("./Utils/FakeOneUptime");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.join(REPO_ROOT, "Scripts", "Release", "UpdateCheck.js");
const { compare, prepare } = require(SCRIPT);
const { Server } = require("../../Scripts/Release/UpdateCheck/Client");
const {
  openPostOffice,
  openShop,
} = require("../../Scripts/Release/UpdateCheck/Outside");
const { differencesOf } = require("../../Scripts/Release/UpdateCheck/Records");
const { awayOf, visit } = require("../../Scripts/Release/UpdateCheck/Watch");

// A check that finds something waits for it as long as it may, which is some of these seconds.
jest.setTimeout(60 * 1000);

let oneuptime;
// What the script says, without the time each line begins with.
let said;
const { log } = console;

beforeEach(async () => {
  oneuptime = new FakeOneUptime();
  await oneuptime.open();
  said = [];
  console.log = (line) => {
    said.push(line.slice("00:00:00 ".length));
  };
});

afterEach(async () => {
  console.log = log;
  await oneuptime.close();
});

const serverHere = () => {
  return new Server({ url: `http://127.0.0.1:${oneuptime.port}` });
};

const canListen = (port) => {
  return new Promise((resolve) => {
    const probe = net.createServer();
    probe.once("error", () => {
      resolve(false);
    });
    probe.listen(port, () => {
      probe.close(() => {
        resolve(true);
      });
    });
  });
};

// Two free ports beside each other on this machine.
let nextPort = 20000 + (process.pid % 20000);
const here = async () => {
  for (let tries = 0; tries < 200; tries += 1) {
    nextPort += 2;
    if (nextPort > 58000) {
      nextPort = 20000;
    }
    if ((await canListen(nextPort)) && (await canListen(nextPort + 1))) {
      return `127.0.0.1:${nextPort}`;
    }
  }
  throw new Error("no free port pair found");
};

describe("compare", () => {
  let state;

  beforeEach(async () => {
    state = await prepare(serverHere(), {
      here: await here(),
      setup: oneuptime.setupToken,
    });
  });

  test("finds nothing where everything is as it was", async () => {
    expect(await compare(serverHere(), state)).toEqual([]);
    expect(said).toEqual(
      expect.arrayContaining([
        "Everything is made.",
        "ok: who was signed in still is",
        "ok: Ben Baker signs in with the old password",
        "ok: every record is as it was",
        "ok: which pages Ann by mail",
      ]),
    );
  });

  test("new records, and columns it does not read, are no loss", async () => {
    oneuptime.add("label", { name: "new" });
    oneuptime.rows("label")[0].updatedAt = "now";

    expect(await compare(serverHere(), state)).toEqual([]);
  });

  test.each([
    [
      "sessions",
      () => {
        oneuptime.sessions.clear();
      },
      [/^who was signed in still is: POST \/api\/monitor\/get-list.*: 401 /],
    ],
    [
      "a password",
      () => {
        oneuptime.people[1].password = "another";
      },
      [/^Ben Baker signs in with the old password: 400 /],
    ],
    [
      "the check of passwords",
      () => {
        oneuptime.identity = () => {
          return oneuptime.signedIn(oneuptime.people[0]);
        };
      },
      [
        /^Ann Archer does not with another one: 200/,
        /^Ben Baker does not with another one: 200/,
      ],
    ],
    [
      "an API key",
      () => {
        oneuptime.rows("api-key")[0].apiKey.value = "another";
      },
      [/^the API key reads the incidents: .*401/],
    ],
    [
      "a record",
      () => {
        oneuptime.rows("status-page-announcement").pop();
      },
      [
        /^every record is as it was: \/api\/status-page-announcement \S+ is gone: .*A new address/,
      ],
    ],
    [
      "a column of a record",
      () => {
        oneuptime.rows("monitor")[0].description = null;
      },
      [
        /^every record is as it was: \/api\/monitor \S+: description was "Where people pay" and is null$/,
      ],
    ],
    [
      "logs",
      () => {
        oneuptime.logs.pop();
      },
      [/^the logs from before are read: not all of them$/],
    ],
    [
      "an ingestion key",
      () => {
        oneuptime.rows("telemetry-ingestion-key")[0].secretKey.value = "other";
      },
      [
        /^every record is as it was: .*secretKey was/,
        /^logs sent with the old key are taken and read: the logs were not taken: 401 /,
      ],
    ],
    [
      "logs that it took",
      () => {
        oneuptime.takesLogs = false;
      },
      [
        /^logs sent with the old key are taken and read: waited 180 s for them$/,
      ],
    ],
    [
      "the status page",
      () => {
        oneuptime.statusPageLacks = "/";
      },
      [
        /^the status page answers: an error instead of the page \(\/status-page\/\S+: 502\)$/,
      ],
    ],
    [
      "the secret of a monitor",
      () => {
        oneuptime.rows("monitor-secret")[0].secretValue = "unreadable";
      },
      [
        /^a probe reads the website with its key: waited 300 s for a probe to read the website with its key$/,
      ],
    ],
    [
      "heartbeats",
      () => {
        oneuptime.rows("monitor").forEach((monitor) => {
          monitor.incomingRequestSecretKey = "another";
        });
      },
      [
        /^the heartbeat is taken: waited 180 s for it to count$/,
        /^its silence opens an incident: waited 420 s for it$/,
        /^which pages Ann by mail: waited 180 s /,
      ],
    ],
    [
      "the page of who is on call",
      () => {
        oneuptime.pages = false;
      },
      [
        /^which pages Ann by mail: waited 180 s for a letter to ann@example.com: \d+ created - Nightly job is offline$/,
      ],
    ],
    [
      "the password of the mail server",
      () => {
        oneuptime.mail.password = "unreadable";
      },
      [/^which pages Ann by mail: /],
    ],
  ])("an update that loses %s fails, by name", async (_what, lose, wrong) => {
    lose();

    expect(await compare(serverHere(), state)).toEqual(
      wrong.map((line) => {
        return expect.stringMatching(line);
      }),
    );
  });
});

describe("the differences of two readings", () => {
  const before = {
    "/api/label": { 1: { name: '"tier-1"', color: '"red"' } },
  };

  test("a record that is gone, and one with another value, are named", () => {
    expect(differencesOf(before, { "/api/label": {} })).toEqual([
      '/api/label 1 is gone: {"color":"\\"red\\"","name":"\\"tier-1\\""}',
    ]);
    expect(
      differencesOf(before, {
        "/api/label": { 1: { name: '"tier-1"', color: '"blue"' } },
      }),
    ).toEqual(['/api/label 1: color was "red" and is "blue"']);
  });
});

describe("how long the status page was away", () => {
  const start = Date.parse("2026-12-27T04:00:00.000Z");
  const visits = (...results) => {
    return results.map((wrong, index) => {
      return { at: start + index * 500, wrong: wrong ? [wrong] : [] };
    });
  };

  // What somebody sees whose browser does not get the paths with this in them.
  test.each([
    [null, []],
    ["/status-page/1", ["an error instead of the page (/status-page/1: 502)"]],
    [".js", ["an empty page (/status-page/dist/Index-AAAAAAAA.js: 502)"]],
    [
      ".css",
      ["a page of bare text (/status-page/dist/Index-AAAAAAAA.css: 502)"],
    ],
    [
      "/status-page-api/",
      [
        "a page that does not say what is up (/status-page-api/overview/1: 502)",
        "a page without its name (/status-page-api/master-page/1: 502)",
      ],
    ],
  ])("without %j a visitor sees %j", async (statusPageLacks, wrong) => {
    Object.assign(oneuptime, { statusPageLacks });

    expect(await visit(serverHere(), "1")).toEqual(wrong);
  });

  test("is no time while every visit found it", () => {
    expect(awayOf(visits("", "", ""))).toEqual({ away: 0, lines: [] });
  });

  test("is from each visit that failed to the next that did not, whatever the failure", () => {
    expect(
      awayOf(visits("", "an error", "nothing", "", "an empty page", "")),
    ).toEqual({
      away: 1.5,
      lines: [
        "From 04:00:00.500 to 04:00:01.500, for 1.0 seconds, a visitor saw an error.",
        "From 04:00:02.000 to 04:00:02.500, for 0.5 seconds, a visitor saw an empty page.",
      ],
    });
  });

  test("has no end when the last visit failed, or nobody came", () => {
    expect(awayOf(visits("", "an error"))).toEqual({
      away: Infinity,
      lines: ["Since 04:00:00.500 a visitor sees an error."],
    });
    expect(awayOf([]).away).toBe(Infinity);
  });
});

describe("the command", () => {
  let directory;
  let state;

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "update-check-"));
    state = path.join(directory, "state.json");
    fs.writeFileSync(state, JSON.stringify({ pageId: "1" }));
  });

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  // Runs it, calls `during` with the process, and answers with its status and output.
  const run = async (args, during = () => {}) => {
    const child = spawn(process.execPath, [SCRIPT, ...args]);
    let output = "";
    for (const stream of [child.stdout, child.stderr]) {
      stream.on("data", (part) => {
        output += part;
      });
    }
    const ended = new Promise((resolve) => {
      child.on("close", resolve);
    });
    await during(child);

    return { status: await ended, output };
  };

  const sleep = (milliseconds) => {
    return new Promise((resolve) => {
      setTimeout(resolve, milliseconds);
    });
  };

  // Watches the page for about four seconds, one of which it is away for.
  const watchOneSecondAway = (away) => {
    const url = `http://127.0.0.1:${oneuptime.port}`;
    return run(
      ["watch", "--state", state, "--url", url, "--away", away],
      async (child) => {
        await sleep(1500);
        oneuptime.statusPageLacks = "/";
        await sleep(1000);
        oneuptime.statusPageLacks = null;
        await sleep(1500);
        child.kill("SIGTERM");
      },
    );
  };

  test("watch passes when the page was away for no longer than is allowed, and says when", async () => {
    const { status, output } = await watchOneSecondAway("2.5");

    expect({ status, output }).toEqual({
      status: 0,
      output: expect.stringMatching(
        /^\S+ From \S+ to \S+, for \d\.\d seconds, a visitor saw an error instead of the page \(\/status-page\/1: 502\)\.\n\S+ The status page was opened \d+ times, and was away for \d\.\d seconds\. 2\.5 are allowed\.\n$/,
      ),
    });
  });

  test("watch fails when it was away for longer, and the run's own page says what a visitor saw", async () => {
    const { status, output } = await watchOneSecondAway("0.2");

    expect({ status, output }).toEqual({
      status: 1,
      output: expect.stringMatching(
        /^::error::From \S+ to \S+, for \d\.\d seconds, a visitor saw an error instead of the page \(\/status-page\/1: 502\)\.%0AThe status page was opened \d+ times, and was away for \d\.\d seconds\. 0\.2 are allowed\.\n$/,
      ),
    });
  });

  test("prepare keeps what compare needs in a file that only its owner reads, and each ends by itself", async () => {
    const url = `http://127.0.0.1:${oneuptime.port}`;
    const made = await run(
      [
        "prepare",
        "--state",
        state,
        "--url",
        url,
        "--here",
        await here(),
        "--setup",
        oneuptime.setupToken,
      ],
      () => {
        fs.rmSync(state);
      },
    );

    expect(made).toEqual({
      status: 0,
      output: expect.stringMatching(/Everything is made\.\n$/),
    });
    expect(fs.statSync(state).mode % 0o1000).toBe(0o600);

    const same = await run(["compare", "--state", state, "--url", url]);
    expect(same).toEqual({
      status: 0,
      output: expect.stringMatching(/ All is as it was\.\n$/),
    });

    oneuptime.logs = [];
    const lost = await run(["compare", "--state", state, "--url", url]);
    expect(lost).toEqual({
      status: 1,
      output: expect.stringMatching(
        / WRONG: the logs from before are read: not all of them\n[^]*\n::error::This update loses what people had:%0Athe logs from before are read: not all of them\n$/,
      ),
    });
  });

  test("prepare fails when a server does not take the first person, as without its setup token", async () => {
    expect(
      await run([
        "prepare",
        "--state",
        state,
        "--url",
        `http://127.0.0.1:${oneuptime.port}`,
      ]),
    ).toEqual({
      status: 1,
      output:
        'Ann Archer could not sign up: 400 {"message":"Open the sign-up link."}\n',
    });
  });

  test.each([[[]], [["prepare"]], [["look", "--state", "x"]]])(
    "%j says how it is used",
    async (args) => {
      const { status, output } = await run(args);

      expect(status).toBe(64);
      expect(output).toMatch(/^Usage: node Scripts\/Release\/UpdateCheck\.js /);
    },
  );
});

describe("the mail server and the website of the check", () => {
  test("mail is taken from who knows the password alone, by either way to give it", async () => {
    const [, port] = (await here()).split(":").map(Number);
    const office = await openPostOffice({
      port,
      username: "oneuptime",
      password: "right",
    });
    const base64 = (text) => {
      return Buffer.from(text).toString("base64");
    };
    // Says the lines, one after each answer, and answers with all it was told.
    const talk = (lines) => {
      return new Promise((resolve) => {
        const socket = net.connect(port, "127.0.0.1");
        const left = [...lines, "QUIT"];
        let told = "";
        socket.setEncoding("utf8");
        socket.on("data", (part) => {
          told += part;
          if (/^\d+ .*\r\n$/m.test(part) && left.length > 0) {
            socket.write(`${left.shift()}\r\n`);
          }
        });
        socket.on("close", () => {
          resolve(told);
        });
      });
    };
    const letter = (subject) => {
      return [
        "MAIL FROM:<oneuptime@example.com>",
        "RCPT TO:<ann@example.com>",
        "DATA",
        `Subject: ${subject}\r\n which goes on\r\n\r\nHello\r\n.`,
      ];
    };

    try {
      expect(
        await talk([
          "EHLO a",
          `AUTH PLAIN ${base64("\0oneuptime\0wrong")}`,
          "MAIL FROM:<oneuptime@example.com>",
        ]),
      ).toMatch(/535 [^]*530 /);
      expect(office.letters).toEqual([]);

      await talk([
        "EHLO a",
        `AUTH PLAIN ${base64("\0oneuptime\0right")}`,
        ...letter("One"),
      ]);
      await talk([
        "EHLO a",
        "AUTH LOGIN",
        base64("oneuptime"),
        base64("right"),
        ...letter("Two"),
      ]);
      await talk([
        "EHLO a",
        `AUTH LOGIN ${base64("oneuptime")}`,
        base64("right"),
        ...letter("Three"),
      ]);
      expect(
        office.letters.map(({ to, text }) => {
          return `${to}: ${text.trim()}`;
        }),
      ).toEqual([
        "ann@example.com: Subject: One which goes on  Hello",
        "ann@example.com: Subject: Two which goes on  Hello",
        "ann@example.com: Subject: Three which goes on  Hello",
      ]);
    } finally {
      office.close();
    }
  });

  test("the website answers with its key alone, and notes each such visit", async () => {
    const [, port] = (await here()).split(":").map(Number);
    const shop = await openShop({ port, key: "right" });
    const ask = async (key) => {
      const { status } = await fetch(`http://127.0.0.1:${port}/`, {
        headers: { "x-shop-key": key },
      });
      return status;
    };

    try {
      expect(await ask("wrong")).toBe(403);
      expect(shop.visits).toEqual([]);
      expect(await ask("right")).toBe(200);
      expect(shop.visits).toHaveLength(1);
    } finally {
      shop.close();
    }
  });
});
