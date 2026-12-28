/*
 * ./oneuptime configure (#12840): the installer's three questions, asked of
 * an installation that has a config.env - the address people open
 * OneUptime at, how they reach it over HTTPS, and which products it runs -
 * each with what config.env says now as its answer when none is given.
 *
 *   ./oneuptime configure            asks each, in a terminal
 *   ./oneuptime configure --host oneuptime.example.com --https letsencrypt \
 *     [--email ops@example.com] --products monitoring-and-status-pages
 *   ./oneuptime configure ... --no-restart   changes config.env only
 *
 * --https takes http, letsencrypt or proxy (your own reverse proxy), and
 * --products everything, monitoring-and-status-pages or incident-response,
 * as the installer's ONEUPTIME_HTTPS_MODE and ONEUPTIME_PROFILE do.
 *
 * WHY
 *
 * The installer (packages/Home/Scripts/Install.sh) asks them only while
 * config.env still says HOST=localhost, so a server that moved to a domain,
 * took HTTPS on or needed fewer products had its config.env edited by
 * hand, setting by setting, and restarted by guess. This changes only the
 * settings whose answer differs, as the installer sets them, keeps the
 * file's comments and order (EditConfig.js), says each change, and starts
 * OneUptime with them (./oneuptime start): Docker Compose recreates the
 * containers whose settings changed, and leaves the rest running.
 *
 * Exits 0 when done, or when nothing changed; 1 when OneUptime did not
 * start with the change; 2 when an answer cannot be used, which changes
 * nothing.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const path = require("path");
const readline = require("readline");
const { spawnSync } = require("child_process");
const { setSetting } = require("./EditConfig");
const {
  writeFileAtomically,
  notWrittenReasonOf,
  notWrittenFixOf,
} = require("./WriteConfig");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { commandOf, operatorLogOf } = require("./OneUptimeCommand");
// Whose config.env is, when the user running this may not read it (#13237).
const { readConfigFile } = require("./ConfigFileAccess");

const CONFIG_FILE = "config.env";
// How to put OneUptime behind a reverse proxy, as the installer links it.
const PROXY_GUIDE =
  "https://oneuptime.com/docs/installation/docker-compose#use-your-own-reverse-proxy";

// What the installer sets for each way people reach OneUptime, and the template's own trust of proxies.
const HTTPS_MODES = {
  http: {
    HTTP_PROTOCOL: "http",
    PROVISION_SSL: "false",
    TRUSTED_PROXY_HOPS: "1",
  },
  letsencrypt: {
    HTTP_PROTOCOL: "https",
    PROVISION_SSL: "true",
    TRUSTED_PROXY_HOPS: "1",
  },
  proxy: {
    HTTP_PROTOCOL: "https",
    PROVISION_SSL: "false",
    TRUSTED_PROXY_HOPS: "2",
  },
};

const HTTPS_CHOICES = [
  ["http", "HTTP for now (set up HTTPS later)"],
  [
    "letsencrypt",
    "Built-in Let's Encrypt HTTPS (a domain name pointing at this server, on ports 80 and 443)",
  ],
  [
    "proxy",
    "My own reverse proxy (Caddy, Nginx, Traefik, Cloudflare, or a load balancer)",
  ],
];

const PRODUCT_CHOICES = [
  ["everything", "Everything"],
  ["monitoring-and-status-pages", "Monitoring and status pages"],
  ["incident-response", "Incidents and on-call"],
];

// The value given after an option: --host x or --host=x.
const optionOf = (argv, option) => {
  for (let index = 0; index < argv.length; index++) {
    if (argv[index] === option) {
      return argv[index + 1] === undefined ? "" : argv[index + 1];
    }

    if (argv[index].indexOf(`${option}=`) === 0) {
      return argv[index].slice(option.length + 1);
    }
  }

  return undefined;
};

// An address as the installer takes it: without the scheme, the path or the spaces around it.
const cleanedHost = (value) => {
  return String(value || "")
    .trim()
    .replace(/^[a-zA-Z]+:\/\//, "")
    .replace(/\/.*$/, "");
};

// Why people cannot open OneUptime at host, or null when they can (as the installer checks it).
const hostProblemOf = (host) => {
  if (!/^[\][A-Za-z0-9.:_-]+$/.test(host)) {
    return `"${host}" is not an address people can open: give a domain name or an IP address, such as oneuptime.example.com.`;
  }

  if (host.charAt(0) !== "[" && host.split(":").length > 2) {
    return `"${host}" is an IPv6 address without brackets, which no browser can open: give it in brackets, such as [2001:db8::1], with any port after them.`;
  }

  return null;
};

// The way people reach OneUptime now, from its settings.
const httpsModeOf = (settings) => {
  if (String(settings.get("HTTP_PROTOCOL") || "").trim() !== "https") {
    return "http";
  }

  return String(settings.get("PROVISION_SSL") || "").trim() === "true"
    ? "letsencrypt"
    : "proxy";
};

// A choice as typed: its number, its name, or one of the installer's other names for it.
const choiceOf = (answer, choices, aliases) => {
  const typed = String(answer || "")
    .trim()
    .toLowerCase();
  const number = parseInt(typed, 10);

  if (String(number) === typed && number >= 1 && number <= choices.length) {
    return choices[number - 1][0];
  }

  if (aliases[typed]) {
    return aliases[typed];
  }

  const named = choices.find((choice) => {
    return choice[0] === typed;
  });

  return named ? named[0] : null;
};

const HTTPS_ALIASES = {
  "built-in": "letsencrypt",
  ssl: "letsencrypt",
  "reverse-proxy": "proxy",
};

const PRODUCT_ALIASES = {
  full: "everything",
  "incidents-and-on-call": "incident-response",
};

/*
 * Pure: the settings to change for the answers, in config.env's names,
 * each only when it differs from what settings says now.
 */
const changesOf = (settings, answers) => {
  const wanted = {};

  if (answers.host !== undefined) {
    wanted.HOST = answers.host;
  }

  if (answers.https !== undefined) {
    /*
     * The way people connect, kept, keeps its settings. Your own
     * certificate for HOST (SSL_CERTIFICATE_FILE, #12971) reads as "proxy":
     * a proxy's TRUSTED_PROXY_HOPS=2, with no proxy in front, would let
     * visitors choose the address OneUptime sees. A TRUSTED_PROXY_HOPS
     * raised for a second proxy stays too.
     */
    if (answers.https !== httpsModeOf(settings)) {
      Object.assign(wanted, HTTPS_MODES[answers.https]);
    }

    if (answers.https === "letsencrypt" && answers.email) {
      wanted.LETS_ENCRYPT_NOTIFICATION_EMAIL = answers.email;
    }
  }

  if (answers.products !== undefined) {
    wanted.SERVER_PRODUCTS = answers.products;
  }

  return Object.keys(wanted)
    .filter((key) => {
      const now = settings.has(key) ? settings.get(key) : undefined;

      return now !== wanted[key];
    })
    .map((key) => {
      return [key, wanted[key]];
    });
};

const defaultAsk = (question) => {
  return new Promise((resolve) => {
    const prompt = readline.createInterface({
      input: process.stdin,
      output: process.stdout,
    });

    prompt.question(question, (answer) => {
      prompt.close();
      resolve(answer);
    });
  });
};

const defaultStart = (cwd, env) => {
  const started = spawnSync("sh", ["./oneuptime", "start"], {
    cwd: cwd,
    env: env,
    stdio: "inherit",
  });

  return started.status === null ? 1 : started.status;
};

/*
 * Runs the questions. given: { cwd, env, argv, log, ask (a question to a
 * person, resolving the answer), interactive (whether one is there to
 * ask), start (OneUptime started with the change: its exit code), and
 * fileSystem, uid and platform, config.env as a user sees it
 * (ConfigFileAccess.js) }. Resolves the exit code.
 */
const run = async (givenOptions) => {
  const given = givenOptions || {};
  const cwd = given.cwd || process.cwd();
  const env = given.env || process.env;
  const argv = given.argv || process.argv.slice(2);
  const log = operatorLogOf(
    given.log ||
      ((text) => {
        console.log(text);
      }),
    env,
  );
  const ask = given.ask || defaultAsk;
  const interactive =
    given.interactive === undefined
      ? Boolean(process.stdin.isTTY && process.stdout.isTTY)
      : given.interactive;
  const start = given.start || defaultStart;
  const command = commandOf(env) || "./oneuptime";
  const file = path.resolve(cwd, CONFIG_FILE);
  const read = readConfigFile(
    file,
    `${command} configure`,
    `There is no ${CONFIG_FILE} in ${cwd}: run this in the folder OneUptime is installed in. A new installation gets its ${CONFIG_FILE} from the installer, or from config.example.env.`,
    { fileSystem: given.fileSystem, uid: given.uid, platform: given.platform },
  );

  if (read.said) {
    for (const line of read.said) {
      log(line);
    }

    return 2;
  }

  const contents = read.contents;
  const settings = readSettings(contents);
  const answers = {};
  const flags = {
    host: optionOf(argv, "--host"),
    https: optionOf(argv, "--https"),
    email: optionOf(argv, "--email"),
    products: optionOf(argv, "--products"),
  };

  // The address people open OneUptime at.
  let host = flags.host;

  if (host === undefined && interactive) {
    const now = settings.get("HOST") || "localhost";

    log("");
    log("Which address will people use to open OneUptime?");
    log(
      "  A domain name (oneuptime.example.com) or this server's IP address, an IPv6 one in brackets ([2001:db8::1]).",
    );
    host = (await ask(`Address [${now}]: `)).trim() || now;
  }

  if (host !== undefined) {
    answers.host = cleanedHost(host);

    const problem = hostProblemOf(answers.host);

    if (problem) {
      log(`${problem} ${CONFIG_FILE} is unchanged.`);
      return 2;
    }
  }

  // How people reach it over HTTPS.
  let https = flags.https;

  if (https === undefined && interactive) {
    const now = httpsModeOf(settings);

    log("");
    log("How will people connect over HTTPS?");
    HTTPS_CHOICES.forEach((choice, index) => {
      log(`  ${index + 1}) ${choice[1]}${choice[0] === now ? " (now)" : ""}`);
    });

    const typed = (
      await ask(
        `HTTPS mode [${
          HTTPS_CHOICES.findIndex((choice) => {
            return choice[0] === now;
          }) + 1
        }]: `,
      )
    ).trim();

    https = typed || now;
  }

  if (https !== undefined) {
    answers.https = choiceOf(https, HTTPS_CHOICES, HTTPS_ALIASES);

    if (!answers.https) {
      log(
        `--https takes http, letsencrypt or proxy, not "${https}". ${CONFIG_FILE} is unchanged.`,
      );
      return 2;
    }

    answers.email = flags.email;

    if (
      answers.https === "letsencrypt" &&
      answers.email === undefined &&
      interactive
    ) {
      const now = settings.get("LETS_ENCRYPT_NOTIFICATION_EMAIL") || "";

      answers.email =
        (
          await ask(
            `Email for Let's Encrypt's certificate expiry notices (optional)${now ? ` [${now}]` : ""}: `,
          )
        ).trim() || now;
    }
  }

  // Which products it runs.
  let products = flags.products;

  if (products === undefined && interactive) {
    const now = settings.get("SERVER_PRODUCTS") || "everything";
    const index = PRODUCT_CHOICES.findIndex((choice) => {
      return choice[0] === now;
    });

    log("");
    log("Which products will this server run?");
    PRODUCT_CHOICES.forEach((choice, at) => {
      log(`  ${at + 1}) ${choice[1]}${at === index ? " (now)" : ""}`);
    });

    // A list of products of its own is kept unless another answer is typed.
    const typed = (
      await ask(`Products [${index === -1 ? now : index + 1}]: `)
    ).trim();

    products = typed || (index === -1 ? undefined : now);
  }

  if (products !== undefined) {
    answers.products = choiceOf(products, PRODUCT_CHOICES, PRODUCT_ALIASES);

    if (!answers.products) {
      log(
        `--products takes everything, monitoring-and-status-pages or incident-response, not "${products}". ${CONFIG_FILE} is unchanged. Choose single products with ${command} config set SERVER_PRODUCTS <their keys>.`,
      );
      return 2;
    }
  }

  if (!interactive && Object.keys(answers).length === 0) {
    log(
      `Nothing to change: give --host, --https or --products, or run ${command} configure in a terminal to be asked.`,
    );
    return 2;
  }

  const changes = changesOf(settings, answers);

  if (changes.length === 0) {
    log("");
    log(`${CONFIG_FILE} says so already: nothing changed.`);
    return 0;
  }

  // Whole or not at all: a full disk leaves config.env as it was (#13029).
  try {
    writeFileAtomically(
      file,
      changes.reduce((text, change) => {
        return setSetting(text, change[0], change[1]);
      }, contents),
    );
  } catch (error) {
    log("");
    log(
      `${CONFIG_FILE} could not be changed, so it is as it was: ${notWrittenReasonOf(error)}. ${notWrittenFixOf(error, `${command} configure`)}`,
    );
    return 1;
  }

  log("");
  changes.forEach((change) => {
    log(`  ${change[0]}=${change[1]} in ${CONFIG_FILE}`);
  });

  if (
    answers.https === "proxy" &&
    changes.some((change) => {
      return change[0] === "HTTP_PROTOCOL" || change[0] === "PROVISION_SSL";
    })
  ) {
    log(
      `  Your reverse proxy takes HTTPS and forwards to OneUptime's HTTP port (ONEUPTIME_HTTP_PORT): ${PROXY_GUIDE} says how to set it up.`,
    );
  }

  if (argv.indexOf("--no-restart") !== -1) {
    log("");
    log(
      `It applies once OneUptime starts with it: run ${command} start, which recreates the containers whose settings changed.`,
    );
    return 0;
  }

  log("");
  log(
    "Starting OneUptime with it: Docker Compose recreates the containers whose settings changed.",
  );

  return start(cwd, env) === 0 ? 0 : 1;
};

if (require.main === module) {
  run().then((code) => {
    process.exitCode = code;
  });
}

module.exports = {
  HTTPS_MODES,
  changesOf,
  cleanedHost,
  hostProblemOf,
  httpsModeOf,
  run,
};
