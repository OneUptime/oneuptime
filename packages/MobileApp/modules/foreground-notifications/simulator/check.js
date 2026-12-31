/*
 * Sends pages to the app on a simulator, while it opens and while its
 * JavaScript is busy, and says which of them iOS lists afterwards.
 *
 *   node check.js <the folder build.sh built into> [--without-module]
 *
 * No page may be missing. From an app that was built without the module some
 * have to be: where none is, Expo has mended this itself, and the module can
 * go.
 */
const { execFileSync } = require("node:child_process");
const http = require("node:http");
const path = require("node:path");

const APP_ID = "com.oneuptime.oncall";
const PAGES_EACH = 3;
const PATIENCE_MS = 3 * 60 * 1000;

const [builtInto, option] = process.argv.slice(2);
const hasModule = option !== "--without-module";

function simctl(args, input) {
  return execFileSync("xcrun", ["simctl", ...args], {
    encoding: "utf8",
    input: input ?? "",
    stdio: ["pipe", "pipe", "inherit"],
  });
}

// An iPhone with the newest iOS this Mac has a simulator of.
function findIPhone() {
  const { devices } = JSON.parse(
    simctl(["list", "devices", "available", "--json"]),
  );
  const newestFirst = Object.keys(devices)
    .filter((system) => {
      return system.includes(".iOS-");
    })
    .sort((one, other) => {
      return other.localeCompare(one, "en", { numeric: true });
    });
  for (const system of newestFirst) {
    const iPhone = devices[system].find((device) => {
      return device.name.startsWith("iPhone");
    });
    if (iPhone) {
      console.log(`${iPhone.name}, ${system.split(".").pop()}`);
      return iPhone.udid;
    }
  }
  throw new Error("This Mac has no simulator of an iPhone.");
}

// What the app says (app.js), each time it says it.
const listeners = new Map();
const server = http.createServer((request, response) => {
  let body = "";
  request.on("data", (part) => {
    body += part;
  });
  request.on("end", () => {
    response.end();
    listeners.get(request.url.slice(1))?.(JSON.parse(body));
  });
});

// What the app says next. On a slow Mac, a start that is over can still have
// something to say: `notOf` names the one that is not meant.
function hear(what, notOf) {
  return new Promise((resolve, reject) => {
    listeners.set(what, (said) => {
      if (said.start !== notOf) {
        resolve(said);
      }
    });
    setTimeout(() => {
      reject(new Error(`The app has not said "${what}".`));
    }, PATIENCE_MS).unref();
  });
}

function sendPages(iPhone, when) {
  const titles = [];
  for (let number = 1; number <= PAGES_EACH; number++) {
    // Pages of an earlier run may still be listed. The time tells them apart.
    const time = new Date().toLocaleTimeString("en-GB");
    const title = `${time} page ${number} while ${when}`;
    simctl(
      ["push", iPhone, APP_ID, "-"],
      JSON.stringify({
        aps: { alert: { title, body: "Checkout is down" }, sound: "default" },
      }),
    );
    titles.push(title);
  }
  return titles;
}

async function main() {
  await new Promise((resolve) => {
    server.listen(8228, "localhost", resolve);
  });
  const iPhone = findIPhone();
  simctl(["bootstatus", iPhone, "-b"]);
  simctl([
    "install",
    iPhone,
    path.join(
      builtInto,
      "Build/Products/Release-iphonesimulator/OneUptimeOnCall.app",
    ),
  ]);

  // The first start gets it the permission to notify. The second is looked at.
  const isAllowed = hear("busy");
  simctl(["launch", iPhone, APP_ID]);
  const { start: firstStart } = await isAllowed;
  simctl(["terminate", iPhone, APP_ID]);

  const isBusy = hear("busy", firstStart);
  const isDone = hear("done", firstStart);
  simctl(["launch", iPhone, APP_ID]);
  const whileOpening = sendPages(iPhone, "the app opens");
  await isBusy;
  const whileBusy = sendPages(iPhone, "its JavaScript is busy");
  const { listed, heard } = await isDone;

  const sent = [...whileOpening, ...whileBusy];
  const lost = sent.filter((title) => {
    return !listed.includes(title);
  });
  for (const title of sent) {
    console.log(`${lost.includes(title) ? "LOST  " : "listed"}  ${title}`);
  }

  if (!hasModule) {
    if (lost.length === 0) {
      throw new Error(
        "No page was lost without the module: Expo shows them by itself now, and the module can go.",
      );
    }
    return;
  }
  if (lost.length > 0) {
    throw new Error(`${lost.length} of ${sent.length} pages were lost.`);
  }
  // The pages from before its JavaScript ran are in the lists it loads first.
  const unheard = whileBusy.filter((title) => {
    return !heard.includes(title);
  });
  if (unheard.length > 0) {
    throw new Error(
      `The app's JavaScript never heard of these, so its lists would not load again: ${unheard.join(", ")}`,
    );
  }
}

main().then(
  () => {
    process.exit(0);
  },
  (error) => {
    console.error(error.message);
    process.exit(1);
  },
);
