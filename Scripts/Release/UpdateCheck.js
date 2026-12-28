#!/usr/bin/env node
"use strict";

/**
 * Whether an update keeps what people have in OneUptime, and whether their
 * status pages answer while it runs (#13759). release.yml runs it around the
 * updates that self-hosted installations make: npm run upgrade with Docker
 * Compose, and helm upgrade in Kubernetes.
 *
 *   node Scripts/Release/UpdateCheck.js prepare --state <file> [options]
 *   node Scripts/Release/UpdateCheck.js watch   --state <file> [options]
 *   node Scripts/Release/UpdateCheck.js compare --state <file> [options]
 *
 * prepare   On a new installation of the release before, nobody of which has
 *           signed up: two people do, and make monitors, an incident, a status
 *           page, an on-call policy and keys. <file> keeps what compare needs.
 * watch     Opens the public status page twice a second until it is told to
 *           stop (SIGTERM). Fails when that did not work for more than --away
 *           seconds altogether.
 * compare   After the update: the session, the passwords, the keys and every
 *           record are as before; a probe reads the website with the key it
 *           keeps; and a heartbeat that falls silent opens an incident and
 *           pages who is on call by mail, with the password OneUptime keeps.
 *
 *   --url <address>         where OneUptime answers (http://localhost)
 *   --host <name>           its HOST, where that is another
 *   --setup <token>         for prepare: ONEUPTIME_SETUP_TOKEN, the token of
 *                           the link that makes the first account
 *   --away <seconds>        for watch (0)
 *   --here <address:port>   for prepare (172.17.0.1:8025): this machine, as
 *                           OneUptime's containers reach it. prepare and
 *                           compare open a mail server on this port, and a
 *                           website on the next one.
 *
 * What it finds wrong it says, a line each, and ends with status 1.
 */

const crypto = require("crypto");
const fs = require("fs");
const { parseArgs } = require("util");
const {
  Person,
  Server,
  described,
  plain,
  until,
} = require("./UpdateCheck/Client");
const { openPostOffice, openShop } = require("./UpdateCheck/Outside");
const {
  areLogsRead,
  beat,
  makeHeartbeat,
  makeKeys,
  makeOnCall,
  makeStatusPage,
  makeWebsite,
  readDefaults,
  sendLogs,
  setUpMail,
  signUp,
} = require("./UpdateCheck/Prepare");
const { differencesOf, readRecords } = require("./UpdateCheck/Records");
const { awayOf, visit, watch } = require("./UpdateCheck/Watch");

const USAGE =
  "Usage: node Scripts/Release/UpdateCheck.js prepare|watch|compare --state <file> [--url <address>] [--host <name>] [--setup <token>] [--away <seconds>] [--here <address:port>]";

const say = (line) => {
  console.log(`${new Date().toISOString().slice(11, 19)} ${line}`);
};

// In a workflow's run: on the page of the run too, not only in its log.
const complain = (lines) => {
  const text = lines.join("\n");
  console.log(
    `::error::${text.replace(/%/g, "%25").replace(/\r/g, "%0D").replace(/\n/g, "%0A")}`,
  );
};

const newPassword = () => {
  return `a passphrase of ${crypto.randomBytes(12).toString("hex")}`;
};

// Waits for a letter to `address` with `words` in it.
const letterTo = ({ letters }, address, words) => {
  return until(`a letter to ${address}: ${words}`, 180, () => {
    return letters.some(({ to, text }) => {
      return to.includes(address) && text.includes(words);
    });
  });
};

// Opens the website and the mail server while `during` runs.
const withTheOutside = async ({ shop: { port, key }, mail }, during) => {
  const shop = await openShop({ port, key });
  const postOffice = await openPostOffice(mail);
  try {
    return await during({ shop, postOffice });
  } finally {
    shop.close();
    postOffice.close();
  }
};

// Once, from now on.
const isShopVisited = ({ visits }) => {
  const since = Date.now();
  return until("a probe to read the website with its key", 300, () => {
    return visits.some((at) => {
      return at >= since;
    });
  });
};

const prepare = async (server, { here, setup }) => {
  const people = {
    ann: { name: "Ann Archer", email: "ann@example.com" },
    ben: { name: "Ben Baker", email: "ben@example.com" },
  };
  people.ann.password = newPassword();
  people.ben.password = newPassword();
  const ann = new Person(server);
  await signUp(ann, people.ann, setup);
  // Before there is a mail server, so that no link in a letter verifies his address.
  await signUp(new Person(server), people.ben);

  const { hostname, port } = new URL(`http://${here}`);
  const mail = {
    port: Number(port),
    username: "oneuptime",
    password: newPassword(),
  };
  const shop = {
    port: mail.port + 1,
    key: crypto.randomBytes(16).toString("hex"),
  };
  await ann.confirm(people.ann);
  await setUpMail(ann, Object.assign({ address: hostname }, mail));
  const project = await ann.call("POST", "/api/project", {
    data: { name: "Shop" },
  });
  ann.projectId = (project.data || project)._id;
  const defaults = await readDefaults(ann);
  say(`Ann has the project ${ann.projectId}.`);

  return withTheOutside({ shop, mail }, async (outside) => {
    const team = await ann.create("/api/team", {
      name: "Database people",
      description: "They know the database",
    });
    await ann.call("POST", "/api/team-member", {
      data: { projectId: ann.projectId, teamId: team },
      miscDataProps: { email: people.ben.email },
    });
    await letterTo(outside.postOffice, people.ben.email, "Shop");

    const policy = await makeOnCall(
      ann,
      decodeURIComponent(ann.cookies["user-id"]),
    );
    const pageId = await makeStatusPage(ann, { defaults, policy });
    const heartbeat = await makeHeartbeat(ann, { defaults, policy });
    await makeWebsite(ann, {
      defaults,
      address: `http://${hostname}:${shop.port}/`,
      key: shop.key,
    });
    await isShopVisited(outside.shop);
    const keys = await makeKeys(ann);
    await sendLogs(ann, keys.ingestionKey, "before");
    await until("the logs to be read", 180, () => {
      return areLogsRead(ann, "before");
    });
    const wrong = await visit(server, pageId);
    if (wrong.length > 0) {
      throw new Error(`the status page does not answer: ${wrong.join(", ")}`);
    }
    say("Everything is made.");

    return Object.assign(
      { people, mail, shop, defaults, pageId, heartbeat },
      keys,
      {
        projectId: ann.projectId,
        records: await readRecords(ann),
        cookies: ann.cookies,
      },
    );
  });
};

const compare = async (server, state) => {
  const { people, projectId, heartbeat, defaults } = state;
  const wrong = [];
  const check = async (what, look) => {
    try {
      await look();
      say(`ok: ${what}`);
      return true;
    } catch (error) {
      wrong.push(`${what}: ${error.message}`);
      say(`WRONG: ${wrong[wrong.length - 1]}`);
      return false;
    }
  };
  const expect = (isRight, otherwise) => {
    if (!isRight) {
      throw new Error(otherwise);
    }
  };
  const ann = new Person(server, { projectId, cookies: state.cookies });

  const isSignedIn = await check("who was signed in still is", () => {
    return ann.list("/api/monitor", ["_id"]);
  });
  if (!isSignedIn) {
    // Everything else is looked for all the same.
    await ann.signIn(people.ann);
  }
  for (const { name, email, password } of Object.values(people)) {
    await check(`${name} signs in with the old password`, async () => {
      const answer = await new Person(server).signIn({ email, password });
      expect(answer.status === 200, described(answer));
    });
    await check(`${name} does not with another one`, async () => {
      const answer = await new Person(server).signIn({
        email,
        password: newPassword(),
      });
      expect(answer.status === 400, described(answer));
    });
  }
  await check("the API key reads the incidents", async () => {
    const robot = new Person(server, { projectId, apiKey: state.apiKey });
    expect((await robot.list("/api/incident", ["_id"])).length > 0, "none");
  });
  await check("every record is as it was", async () => {
    const differences = differencesOf(state.records, await readRecords(ann));
    expect(differences.length === 0, differences.join("\n    "));
  });
  await check("the logs from before are read", async () => {
    expect(await areLogsRead(ann, "before"), "not all of them");
  });
  await check("logs sent with the old key are taken and read", async () => {
    await sendLogs(ann, state.ingestionKey, "after");
    await until("them", 180, () => {
      return areLogsRead(ann, "after");
    });
  });
  await check("the status page answers", async () => {
    const failed = await visit(server, state.pageId);
    expect(failed.length === 0, failed.join(", "));
  });

  await withTheOutside(state, async ({ shop, postOffice }) => {
    await check("a probe reads the website with its key", () => {
      return isShopVisited(shop);
    });
    await check("the heartbeat is taken", () => {
      const began = new Date().toISOString();
      return until("it to count", 180, async () => {
        const taken = await beat(ann, heartbeat);
        const [{ currentMonitorStatusId }] = await ann.list(
          "/api/monitor",
          ["_id", "currentMonitorStatusId"],
          { _id: heartbeat.id },
        );
        return (
          taken >= began &&
          (currentMonitorStatusId.value || currentMonitorStatusId) ===
            defaults.operational
        );
      });
    });
    const title = `${heartbeat.name} is offline`;
    const readIncidents = () => {
      return ann.list("/api/incident", ["_id", "incidentNumber"], { title });
    };
    let number = "";
    await check("its silence opens an incident", async () => {
      // It has been silent since prepare(), so one may be there from before.
      const known = (await readIncidents()).map(({ _id }) => {
        return plain(_id);
      });
      await until("it", 420, async () => {
        const opened = (await readIncidents()).find(({ _id }) => {
          return !known.includes(plain(_id));
        });
        number = opened && opened.incidentNumber;
        return opened;
      });
    });
    await check("which pages Ann by mail", () => {
      return letterTo(
        postOffice,
        people.ann.email,
        `${number} created - ${title}`,
      );
    });
  });

  return wrong;
};

const main = async () => {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      state: { type: "string" },
      url: { type: "string", default: "http://localhost" },
      host: { type: "string", default: "" },
      setup: { type: "string", default: "" },
      away: { type: "string", default: "0" },
      here: { type: "string", default: "172.17.0.1:8025" },
    },
  });
  const [command] = positionals;
  if (!["prepare", "watch", "compare"].includes(command) || !values.state) {
    console.error(USAGE);
    return 64;
  }

  const server = new Server(values);
  if (command === "prepare") {
    const state = await prepare(server, values);
    // Keys and passwords, if of a server that is gone tomorrow.
    fs.writeFileSync(values.state, JSON.stringify(state), { mode: 0o600 });
    return 0;
  }

  const state = JSON.parse(fs.readFileSync(values.state, "utf8"));
  if (command === "compare") {
    const wrong = await compare(server, state);
    if (wrong.length > 0) {
      complain(["This update loses what people had:", ...wrong]);
      return 1;
    }
    say("All is as it was.");
    return 0;
  }

  let isOver = false;
  for (const signal of ["SIGTERM", "SIGINT"]) {
    process.on(signal, () => {
      isOver = true;
    });
  }
  const visits = await watch({
    server,
    pageId: state.pageId,
    every: 500,
    isOver: () => {
      return isOver;
    },
  });
  const { away, lines } = awayOf(visits);
  lines.push(
    `The status page was opened ${visits.length} times, and was away for ${away.toFixed(1)} seconds. ${values.away} are allowed.`,
  );
  if (away <= Number(values.away)) {
    lines.forEach(say);
    return 0;
  }
  complain(lines);
  return 1;
};

if (require.main === module) {
  main().then(
    (status) => {
      process.exitCode = status;
    },
    (error) => {
      console.error(error.message);
      process.exitCode = 1;
    },
  );
}

module.exports = { compare, prepare };
