// `npm run doctor -- --bundle`: one archive to attach to a support request (#12797).

const fs = require("fs");
const http = require("http");
const https = require("https");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const {
  PROXY_PROTOCOL_SETTING,
  ingressRequestOf,
  readsProxyProtocol,
} = require("./FollowIngressPort");
const { isPlaceholderValue } = require("./ReplacePlaceholderSecrets");
const { APP_SERVICE, appAnswerOf } = require("./DoctorInContainers");

/*
 * WHY
 *
 * Support asks for the same things after every report of a OneUptime that
 * does not work: what the doctor says, which containers run and which
 * restarted, their logs, the settings, the releases. The Admin Dashboard's
 * support bundle has much of it, but it needs the app up and someone signed
 * in: exactly what is missing when support is needed most. This writes all
 * of it from the server itself, the app up or not, into one file.
 *
 * WHAT THE ARCHIVE HOLDS
 *
 * oneuptime-support-<host>-<UTC time>.tar.gz, in the oneuptime folder, the
 * same layout as `./diagnose.sh --bundle` writes on Kubernetes:
 *
 *   report.txt         what the doctor said
 *   doctor.json        OneUptime's own checks, when the app answers
 *   bundle.json        OneUptime's support bundle, when the app answers
 *   containers/        docker compose ps, docker inspect (state, exit code,
 *                      restarts and image: never the environment) and the
 *                      last 1,000 lines of each service's log
 *   config/config.env  config.env, each secret's value replaced by [redacted]
 *   versions.txt       the releases of OneUptime, Docker, Compose and the
 *                      images, and this server's
 *
 * The app's support bundle is asked of the ingress on this server, as the
 * doctor asks the app its checks: POST /api/admin/health/support-bundle,
 * under the name localhost on the port ONEUPTIME_HTTP_PORT publishes, with
 * the cluster key from config.env (ONEUPTIME_SECRET) in the clusterkey
 * header, URI-encoded, through Node's http, which never follows a redirect.
 * While the ingress takes the PROXY protocol (INGRESS_PROXY_PROTOCOL=true,
 * #12980), the published port closes every connection that does not open
 * with it, so the bundle is asked where the doctor asks its checks then: at
 * 127.0.0.1:7848, the ingress's port for this server's own requests
 * (#13115). When the ingress does not answer, it is asked inside the app's container
 * (SupportBundleInAppContainer.js, as DoctorInContainers.js asks the
 * doctor's checks there), with the key the container runs with.
 *
 * NO SECRET, AND NOTHING SENT
 *
 * What is secret is packages/Common/Server/Utils/SecretPatterns.json's,
 * which the app's support bundle and diagnose.sh read too: a setting whose
 * name matches holds a secret, and the patterns of secretsInText find one in
 * text. Every file goes through the same scrub: each secret setting's value
 * (and what the file a NAME_FILE setting names holds, read to be hidden and
 * never written), then the patterns, as the app's scrubSecretsFromText
 * applies them. The archive is the user's alone (mode 600), and nothing is
 * sent anywhere: the user reads it, and attaches it to their request.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect is passed in, so the tests run it
 * without Docker or a server.
 */

// Where the app answers its support bundle to the cluster key (App/API/AdminHealth.ts).
const SUPPORT_BUNDLE_PATH = "/api/admin/health/support-bundle";

// What is secret, for every support bundle OneUptime writes (#12797).
const SECRET_PATTERNS_FILE = path.join(
  __dirname,
  "..",
  "..",
  "packages",
  "Common",
  "Utils",
  "SecretPatterns.json",
);

const ARCHIVE_PREFIX = "oneuptime-support-";

// The lines of each service's log, the last ones.
const LOG_LINES = 1000;

// What a secret's value is replaced by, as the app's support bundle says it.
const REDACTED = "[redacted]";

/*
 * A secret's value shorter than this is not looked for in the text, which
 * it would only make unreadable: such a value is also no secret worth the
 * name. Those of config.env's settings are [redacted] whatever their length.
 */
const SHORTEST_HIDDEN_VALUE = 6;

// The most of a NAME_FILE setting's file read, to hide what it holds.
const SECRET_FILE_MAX_BYTES = 64 * 1024;

// How long the app has to answer: its bundle reads every datastore.
const BUNDLE_TIMEOUT_MS = 120 * 1000;

// The largest bundle read.
const BUNDLE_MAX_BYTES = 64 * 1024 * 1024;

/*
 * The script the app container's own Node.js runs (`node -e`) to ask for
 * the bundle there: SupportBundleInAppContainer.js, as it is written, a
 * file of its own so Common's ClusterKeyGuard holds it as it holds every
 * tool that presents the key. It prints DoctorInContainers.js's answer
 * line, never the key; it waits two minutes for the app, and the command a
 * little longer.
 */
const APP_BUNDLE_SCRIPT_FILE = path.join(
  __dirname,
  "SupportBundleInAppContainer.js",
);
const APP_BUNDLE_COMMAND_TIMEOUT_MS = BUNDLE_TIMEOUT_MS + 30 * 1000;

/*
 * A credential's value, in place of what follows what a rule keeps: " = "
 * after an equals sign, " " after anything else, then the mask.
 */
const credentialValueReplacement = (_match, kept, separator) => {
  return `${kept}${separator.indexOf("=") !== -1 ? " = " : " "}'***REDACTED***'`;
};

/*
 * What each rule of SecretPatterns.json's secretsInText puts in place of
 * what it matches: App/API/AdminHealthProbes.ts's scrubSecretsFromText's
 * replacements, which Tests/Ops/SupportBundle.test.js runs beside the app's
 * over one corpus.
 */
const TEXT_REPLACEMENTS = {
  userPassword: credentialValueReplacement,
  userPasswordInList: credentialValueReplacement,
  s3SecretKey: credentialValueReplacement,
  s3SessionToken: credentialValueReplacement,
  azureAccountKey: credentialValueReplacement,
  tableFunctionPassword: credentialValueReplacement,
  databaseEnginePassword: credentialValueReplacement,
  remotePassword: credentialValueReplacement,
  credentialSetting: credentialValueReplacement,
  credentialNameSetting: credentialValueReplacement,
  credentialNameValue: credentialValueReplacement,
  awsAccessKey: () => {
    return "***REDACTED***";
  },
  // A key inside a connection string, which its quotes still hold.
  azureConnectionStringKey: (_match, kept) => {
    return `${kept}***REDACTED***`;
  },
  connectionString: (_match, prefix) => {
    return `${prefix}:***REDACTED***@`;
  },
  authHeader: (_match, name, separator, scheme) => {
    return `${name}${separator}${scheme || ""}***REDACTED***`;
  },
  bearerToken: (_match, scheme) => {
    return `${scheme} ***REDACTED***`;
  },
  jwt: (_match, before) => {
    return `${before || ""}***REDACTED-JWT***`;
  },
};

/*
 * SecretPatterns.json, read when a bundle is written: an error that says so
 * when it cannot be read, or names a rule this script cannot apply.
 */
const readSecretPatterns = (file) => {
  const from = file || SECRET_PATTERNS_FILE;
  let patterns;

  try {
    patterns = JSON.parse(fs.readFileSync(from, "utf8"));
  } catch (error) {
    throw new Error(
      `${from} could not be read (${error && error.message ? error.message : error}), and it says which values are secret`,
    );
  }

  for (const rule of patterns.secretsInText) {
    if (!Object.prototype.hasOwnProperty.call(TEXT_REPLACEMENTS, rule.name)) {
      throw new Error(
        `${from} has a rule this script cannot apply (${rule.name}): run npm run update`,
      );
    }
  }

  return patterns;
};

// Pure: whether a setting's name says it holds a secret.
const secretNameTestOf = (patterns) => {
  const names = patterns.secretSettingNames;
  const pattern = new RegExp(names.pattern, names.flags);

  return (name) => {
    return names.exceptions.indexOf(name) === -1 && pattern.test(name);
  };
};

/*
 * Pure: the values to hide wherever they appear, longest first, so none is
 * left half hidden: each at least SHORTEST_HIDDEN_VALUE long, and neither
 * true, false nor a value this repository ships. Each as written, as JSON
 * writes it (a quote or a backslash escaped), and, for one of several
 * lines, each line.
 */
const hiddenValuesOf = (values) => {
  const hidden = [];
  const add = (text) => {
    const value = String(text || "").trim();

    if (
      value.length < SHORTEST_HIDDEN_VALUE ||
      /^(true|false)$/i.test(value) ||
      isPlaceholderValue(value)
    ) {
      return;
    }

    for (const form of [value, JSON.stringify(value).slice(1, -1)]) {
      if (hidden.indexOf(form) === -1) {
        hidden.push(form);
      }
    }
  };

  for (const value of values) {
    add(value);

    if (String(value || "").indexOf("\n") !== -1) {
      for (const line of String(value).split("\n")) {
        add(line);
      }
    }
  }

  return hidden.sort((a, b) => {
    return b.length - a.length;
  });
};

// NAME=value or NAME: value in text, NAME in capitals.
const SETTING_IN_TEXT = /([A-Z][A-Z0-9_]*) *[:=] */g;

// A setting's value in text: a word, or what quotes hold, whichever is the longer.
const SETTING_VALUES = [/^'[^']*'/, /^"[^"]*"/, /^[^ ]+/];

// kubectl describe saying where a variable's value comes from, which is no secret.
const SET_FROM_A_KEY = /^[A-Z][A-Z0-9_]* *[:=] *<set to the key /;

/*
 * Pure: a line with the value of each setting whose name says it is
 * secret replaced by [redacted], wherever it writes NAME=value or NAME:
 * value - a log line, kubectl describe's environment - as diagnose.sh's
 * scrub_text does. Matched with tabs and carriage returns read as spaces.
 */
const settingsHiddenIn = (text, isSecretName) => {
  const plain = text.replace(/[\t\r]/g, " ");
  let hidden = "";
  let at = 0;

  SETTING_IN_TEXT.lastIndex = 0;

  for (
    let found = SETTING_IN_TEXT.exec(plain);
    found;
    found = SETTING_IN_TEXT.exec(plain)
  ) {
    const valueAt = found.index + found[0].length;
    const length = SETTING_VALUES.reduce((longest, pattern) => {
      const value = pattern.exec(plain.slice(valueAt));

      return value && value[0].length > longest ? value[0].length : longest;
    }, 0);

    if (length === 0) {
      // No value after it: the search goes on from the next letter.
      SETTING_IN_TEXT.lastIndex = found.index + 1;
      continue;
    }

    const end = valueAt + length;

    if (
      isSecretName(found[1]) &&
      !SET_FROM_A_KEY.test(plain.slice(found.index))
    ) {
      hidden += `${text.slice(at, valueAt)}${REDACTED}`;
    } else {
      hidden += text.slice(at, end);
    }

    at = end;
    SETTING_IN_TEXT.lastIndex = end;
  }

  return hidden + text.slice(at);
};

/*
 * Pure: text without the hidden values, then, a line at a time, without
 * what secretsInText's patterns find, in their order, and without the
 * value of each setting its name says is secret: as diagnose.sh's
 * scrub_text, which gives the same text for each line of
 * Common/Tests/Server/Utils/SecretPatternsCorpus.json.
 */
const scrubberOf = (patterns, hiddenValues) => {
  const isSecretName = secretNameTestOf(patterns);
  const rules = patterns.secretsInText.map((rule) => {
    return {
      pattern: new RegExp(rule.pattern, rule.flags),
      replacement: TEXT_REPLACEMENTS[rule.name],
    };
  });

  return (text) => {
    let scrubbed = String(text);

    for (const value of hiddenValues) {
      scrubbed = scrubbed.split(value).join(REDACTED);
    }

    return scrubbed
      .split("\n")
      .map((line) => {
        let clean = line;

        for (const rule of rules) {
          clean = clean.replace(rule.pattern, rule.replacement);
        }

        return settingsHiddenIn(clean, isSecretName);
      })
      .join("\n");
  };
};

/*
 * Pure: a JSON value with each of its strings scrubbed, names too, so it is
 * still JSON: a pattern run over JSON's text could take a closing quote.
 */
const scrubbedJsonOf = (value, scrub) => {
  if (typeof value === "string") {
    return scrub(value);
  }

  if (Array.isArray(value)) {
    return value.map((item) => {
      return scrubbedJsonOf(item, scrub);
    });
  }

  if (value && typeof value === "object") {
    const scrubbed = {};

    for (const name of Object.keys(value)) {
      scrubbed[scrub(name)] = scrubbedJsonOf(value[name], scrub);
    }

    return scrubbed;
  }

  return value;
};

/*
 * Pure: config.env with the value of each secret setting replaced by
 * [redacted], commented out or not; one that is empty, true or false is
 * shown as it is, which says whether it is set. The value of every other
 * setting, and every other line, goes through scrub.
 */
const redactedConfigOf = (rawConfig, isSecretName, scrub) => {
  const clean =
    scrub ||
    ((text) => {
      return text;
    });

  return String(rawConfig || "")
    .split("\n")
    .map((line) => {
      const setting =
        /^(\s*#?\s*(?:export\s+)?)([A-Za-z_][A-Za-z0-9_]*)(\s*=\s*)(.*?)(\r?)$/.exec(
          line,
        );

      if (!setting) {
        return clean(line);
      }

      if (!isSecretName(setting[2])) {
        return `${setting[1]}${setting[2]}${setting[3]}${clean(setting[4])}${setting[5]}`;
      }

      const value = setting[4].trim();
      const unquoted =
        value.length >= 2 &&
        (value[0] === '"' || value[0] === "'") &&
        value[value.length - 1] === value[0]
          ? value.slice(1, -1).trim()
          : value;

      if (unquoted === "" || /^(true|false)$/i.test(unquoted)) {
        return line;
      }

      return `${setting[1]}${setting[2]}${setting[3]}${REDACTED}${setting[5]}`;
    })
    .join("\n");
};

// What a NAME_FILE secret's file holds, when this server has it: read to be hidden, never written.
const defaultReadSecretFile = (file) => {
  try {
    const stat = fs.statSync(file);

    if (!stat.isFile() || stat.size > SECRET_FILE_MAX_BYTES) {
      return null;
    }

    return fs.readFileSync(file, "utf8");
  } catch (_error) {
    return null;
  }
};

/*
 * The values to hide: each secret setting's in config.env, and what the
 * file of each secret's NAME_FILE setting holds (the app reads NAME from
 * that file instead, #12881).
 */
const secretValuesOf = (settings, isSecretName, readSecretFile, cwd) => {
  const values = [];

  settings.forEach((value, name) => {
    if (/_FILE$/.test(name) && isSecretName(name.slice(0, -5))) {
      const file = String(value || "").trim();
      const held = file ? readSecretFile(path.resolve(cwd, file)) : null;

      if (held) {
        values.push(held);
      }
    }

    if (isSecretName(name)) {
      values.push(value);
    }
  });

  return values;
};

/*
 * Pure: the archive's name, without .tar.gz: oneuptime-support-<host>-<UTC
 * time>, the host without its port, as diagnose.sh --bundle names it.
 */
const archiveNameOf = (host, now) => {
  const name =
    String(host || "")
      .toLowerCase()
      .replace(/:[0-9]*$/, "")
      .replace(/[^a-z0-9.-]+/g, "-")
      .replace(/^[.-]+/, "")
      .replace(/[.-]+$/, "")
      .slice(0, 63) || "oneuptime";
  const time = now
    .toISOString()
    .replace(/[-:]/g, "")
    .replace(/\.[0-9]+Z$/, "Z");

  return `${ARCHIVE_PREFIX}${name}-${time}`;
};

// A field of a tar header: octal, as many digits as fit before its NUL.
const octalField = (number, length) => {
  const digits = Math.floor(number).toString(8);

  return `${"0".repeat(Math.max(0, length - 1 - digits.length))}${digits}`;
};

// The 512-byte ustar header of a file of this size, in this folder.
const tarHeaderOf = (folder, name, size, mtime) => {
  const header = Buffer.alloc(512);

  header.write(name.slice(0, 100), 0, 100, "utf8");
  header.write(octalField(0o600, 8), 100, 7, "ascii");
  header.write(octalField(0, 8), 108, 7, "ascii");
  header.write(octalField(0, 8), 116, 7, "ascii");
  header.write(octalField(size, 12), 124, 11, "ascii");
  header.write(octalField(mtime, 12), 136, 11, "ascii");
  // The checksum is counted with its own field as spaces.
  header.write("        ", 148, 8, "ascii");
  header.write("0", 156, 1, "ascii");
  header.write("ustar\u000000", 257, 8, "ascii");
  header.write(folder.slice(0, 155), 345, 155, "utf8");

  let sum = 0;

  for (const byte of header) {
    sum += byte;
  }

  header.write(`${octalField(sum, 7)}\u0000 `, 148, 8, "ascii");

  return header;
};

/*
 * Pure: a tar archive (ustar, which tar, bsdtar and BusyBox's read) of the
 * files, each { name, text }, in one folder, each its owner's alone.
 */
const tarOf = (folder, files, mtime) => {
  const parts = [];

  for (const file of files) {
    const data = Buffer.from(file.text, "utf8");
    const padding = (512 - (data.length % 512)) % 512;

    parts.push(tarHeaderOf(folder, file.name, data.length, mtime));
    parts.push(data);

    if (padding > 0) {
      parts.push(Buffer.alloc(padding));
    }
  }

  // Two empty blocks end it.
  parts.push(Buffer.alloc(1024));

  return Buffer.concat(parts);
};

// Pure: a size as people read it.
const sizeOf = (bytes) => {
  if (bytes < 1024) {
    return `${bytes} bytes`;
  }

  if (bytes < 1024 * 1024) {
    return `${Math.round(bytes / 1024)} KB`;
  }

  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
};

// What a command said: its output, or why it failed, as text for the archive.
const commandText = (run, command, args) => {
  const shown = `$ ${[command].concat(args).join(" ")}`;
  const result = run(command, args);

  if (result && !result.error && result.status === 0) {
    return `${shown}\n${String(result.stdout || "")}`;
  }

  const why =
    result && result.error
      ? result.error.code || result.error.message
      : String((result && result.stderr) || "").trim() ||
        `exit status ${result ? result.status : "unknown"}`;

  return `${shown}\n(failed: ${why})\n${String((result && result.stdout) || "")}`;
};

// docker inspect's line for each container: never .Config.Env, which holds the settings.
const INSPECT_FORMAT =
  "{{.Name}} state={{.State.Status}} health={{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}} exit-code={{.State.ExitCode}} oom-killed={{.State.OOMKilled}} restarts={{.RestartCount}} started={{.State.StartedAt}} finished={{.State.FinishedAt}} image={{.Config.Image}} image-id={{.Image}} error={{.State.Error}}";

/*
 * containers/: docker compose ps and docker system df, docker inspect of
 * each container of the project, and the last LOG_LINES lines of each
 * service's log, with their times: [{ name, text }].
 */
const containerFilesOf = (run, serviceNames) => {
  const files = [
    {
      name: "containers/ps.txt",
      text: [
        commandText(run, "docker", ["compose", "ps", "--all"]),
        commandText(run, "docker", ["system", "df"]),
      ].join("\n"),
    },
  ];

  const ids = run("docker", ["compose", "ps", "--all", "--quiet"]);
  const containerIds =
    ids && !ids.error && ids.status === 0
      ? String(ids.stdout || "")
          .split("\n")
          .map((line) => {
            return line.trim();
          })
          .filter(Boolean)
      : [];

  files.push({
    name: "containers/inspect.txt",
    text:
      containerIds.length > 0
        ? commandText(
            run,
            "docker",
            ["inspect", "--format", INSPECT_FORMAT].concat(containerIds),
          )
        : "docker compose ps listed no container of this install.\n",
  });

  const logsOf = (services) => {
    return commandText(
      run,
      "docker",
      [
        "compose",
        "logs",
        "--no-color",
        "--timestamps",
        "--tail",
        String(LOG_LINES),
      ].concat(services),
    );
  };

  if (serviceNames.length === 0) {
    files.push({ name: "containers/all.log", text: logsOf([]) });
  }

  for (const service of serviceNames) {
    files.push({
      name: `containers/${service.replace(/[^A-Za-z0-9._-]/g, "_")}.log`,
      text: logsOf([service]),
    });
  }

  return files;
};

// versions.txt: OneUptime's release, this folder's, Docker's and Compose's, the images', and this server's.
const versionsTextOf = (given, release, dockerWorks) => {
  const lines = [
    `OneUptime the server runs: ${release || "(it did not answer)"}`,
    `APP_TAG in config.env: ${String(given.settings.get("APP_TAG") || "").trim() || "(not set)"}`,
    `This server: ${os.type()} ${os.release()} (${os.arch()}), ${os.cpus().length} CPUs, ${sizeOf(os.totalmem())} of memory, Node.js ${process.version}`,
    "",
    commandText(given.run, "git", ["describe", "--tags", "--always"]),
  ];

  if (dockerWorks) {
    lines.push(commandText(given.run, "docker", ["version"]));
    lines.push(commandText(given.run, "docker", ["compose", "version"]));
    lines.push(commandText(given.run, "docker", ["compose", "images"]));
  } else {
    lines.push(
      "Docker did not answer, so its release and the images' are not here.",
    );
  }

  return `${lines.join("\n")}\n`;
};

/*
 * Asks a URL with options.method, with an empty body: { status, body, json }
 * or { error } (an error code, or why). It never follows a redirect, waits
 * BUNDLE_TIMEOUT_MS at most for the app to say something, and reads
 * BUNDLE_MAX_BYTES at most.
 */
const defaultRequest = (url, options) => {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (answer) => {
      if (!settled) {
        settled = true;
        resolve(answer);
      }
    };

    let asked;

    try {
      const client = url.indexOf("https:") === 0 ? https : http;
      const headers = Object.assign(
        { "Content-Length": "0" },
        (options && options.headers) || {},
      );

      asked = client.request(
        url,
        {
          method: (options && options.method) || "POST",
          headers: headers,
          timeout: BUNDLE_TIMEOUT_MS,
        },
        (response) => {
          const chunks = [];
          let size = 0;

          response.on("data", (chunk) => {
            size += chunk.length;

            if (size <= BUNDLE_MAX_BYTES) {
              chunks.push(chunk);
            }
          });
          response.on("end", () => {
            if (size > BUNDLE_MAX_BYTES) {
              finish({
                status: response.statusCode,
                error: `its answer is larger than ${sizeOf(BUNDLE_MAX_BYTES)}`,
              });
              return;
            }

            const body = Buffer.concat(chunks).toString("utf8");
            let json = null;

            try {
              json = JSON.parse(body);
            } catch (_error) {
              json = null;
            }

            finish({ status: response.statusCode, body: body, json: json });
          });
        },
      );
    } catch (error) {
      finish({ error: (error && error.code) || "EINVAL" });
      return;
    }

    asked.on("timeout", () => {
      asked.destroy();
      finish({ error: "ETIMEDOUT" });
    });
    asked.on("error", (error) => {
      finish({ error: (error && error.code) || "ERROR" });
    });
    asked.end();
  });
};

// Pure: whether the app answered with a JSON object: its bundle, or its checks.
const isJsonAnswerOf = (answer) => {
  return Boolean(
    answer &&
      !answer.error &&
      answer.status === 200 &&
      answer.json &&
      typeof answer.json === "object" &&
      !Array.isArray(answer.json),
  );
};

// Pure: why an answer is no bundle, in a few words.
const whyNoBundleOf = (answer, where) => {
  if (!answer) {
    return `it was not asked ${where}`;
  }

  // Read in the app's container from the file ONEUPTIME_SECRET_FILE names, when it is set (#13114).
  if (answer.skipped && answer.keyFile && answer.keyFileError) {
    return `the app's container could not read the key's file, ${answer.keyFile} (ONEUPTIME_SECRET_FILE: ${answer.keyFileError}), so it was not asked ${where}`;
  }

  if (answer.skipped && answer.keyFile) {
    return `the key in ${answer.keyFile}, which ONEUPTIME_SECRET_FILE names in the app's container, is one OneUptime refuses, so it was not asked ${where}`;
  }

  if (answer.skipped) {
    return `the app's container runs with an ONEUPTIME_SECRET OneUptime refuses, so it was not asked ${where}`;
  }

  if (answer.error) {
    return `${where}: ${answer.error}`;
  }

  if (answer.status === 404) {
    return `${where}: this OneUptime is older than this way of asking for its bundle (HTTP 404); npm run update brings it`;
  }

  if (answer.status === 400 || answer.status === 401 || answer.status === 403) {
    return `${where}: OneUptime refused the ONEUPTIME_SECRET it was asked with (HTTP ${answer.status}); npm run doctor says why`;
  }

  if (answer.status === 200) {
    return `${where}: its answer was cut short, or was no JSON`;
  }

  return `${where}: HTTP ${answer.status}`;
};

/*
 * The app's support bundle: { bundle } or { why } it has none. Asked at
 * the ingress on this server (at 127.0.0.1:7848 while it takes the PROXY
 * protocol, as the doctor's askTheServer asks), then, when that gave none
 * and the app's container runs, inside it.
 */
const askForTheBundle = async (given) => {
  const request = given.request || defaultRequest;
  const settings = given.settings;
  const proxyProtocol = readsProxyProtocol(
    settings.get(PROXY_PROTOCOL_SETTING),
  );
  const ingress = ingressRequestOf(
    settings.get("ONEUPTIME_HTTP_PORT"),
    proxyProtocol,
  );
  const ingressUrl = ingress ? ingress.url : "http://localhost";
  const ingressHost = ingress ? ingress.host : "localhost";
  const secret = String(settings.get("ONEUPTIME_SECRET") || "").trim();
  let answer = null;

  if (secret && !isPlaceholderValue(secret)) {
    /*
     * A POST, as every request that presents the cluster key, and the key
     * URI-encoded, as the app presents its own and compares what it is
     * sent (ClusterKeyAuthorization.getClusterKey).
     */
    answer = await request(`${ingressUrl}${SUPPORT_BUNDLE_PATH}`, {
      method: "POST",
      headers: { Host: ingressHost, clusterkey: encodeURIComponent(secret) },
    });
  }

  if (isJsonAnswerOf(answer)) {
    return { bundle: answer.json };
  }

  const atTheIngress = answer
    ? whyNoBundleOf(answer, `at ${ingressUrl}`)
    : "config.env's ONEUPTIME_SECRET is empty or a value OneUptime ships, which it refuses";

  if (
    !given.dockerWorks ||
    (given.runningServices || []).indexOf(APP_SERVICE) === -1
  ) {
    return { why: `${atTheIngress}, and the app's container is not running` };
  }

  // In the app's container, with the key it runs with (SupportBundleInAppContainer.js).
  const inside = askTheAppInItsContainer(given.run);

  if (isJsonAnswerOf(inside)) {
    return { bundle: inside.json };
  }

  return {
    why: `${atTheIngress}; ${
      inside && inside.status === 200
        ? "inside the app's container: its answer is larger than the 24 MB read there"
        : whyNoBundleOf(inside, "inside the app's container")
    }`,
  };
};

const isMissingCommand = (result) => {
  if (!result || result.status === 0) {
    return false;
  }

  const stderr = String(result.stderr || "");

  return (
    result.status === 126 ||
    result.status === 127 ||
    /executable file not found|not found|no such file/i.test(stderr)
  );
};

/*
 * The app's support bundle, asked inside its container: as
 * DoctorInContainers.js's appAnswerOf reads the line it prints. The
 * distroless Rust app image runs `oneuptime in-container support-bundle`
 * directly (no Node.js or shell); falls back to `node -e` only on older Node
 * images that lack the `oneuptime` binary. The command line never holds the key.
 */
const askTheAppInItsContainer = (run) => {
  const rustResult = run(
    "docker",
    [
      "compose",
      "exec",
      "-T",
      APP_SERVICE,
      "oneuptime",
      "in-container",
      "support-bundle",
    ],
    { timeout: APP_BUNDLE_COMMAND_TIMEOUT_MS },
  );
  const answer = appAnswerOf(rustResult);

  if (answer || !isMissingCommand(rustResult)) {
    return answer;
  }

  return appAnswerOf(
    run(
      "docker",
      [
        "compose",
        "exec",
        "-T",
        APP_SERVICE,
        "node",
        "-e",
        fs.readFileSync(APP_BUNDLE_SCRIPT_FILE, "utf8"),
      ],
      { timeout: APP_BUNDLE_COMMAND_TIMEOUT_MS },
    ),
  );
};

// What each file of the archive is, as the doctor says it.
const CONTENTS = [
  ["report.txt", "what the doctor said above"],
  ["doctor.json", "OneUptime's own checks"],
  [
    "bundle.json",
    "OneUptime's support bundle, as Admin > OneUptime Health > Support downloads it",
  ],
  [
    "containers/",
    `docker compose ps, docker inspect, and the last ${LOG_LINES.toLocaleString("en-US")} lines of each service's log`,
  ],
  [
    "config/config.env",
    `config.env, each secret's value replaced by ${REDACTED}`,
  ],
  [
    "versions.txt",
    "the releases of OneUptime, Docker, Compose and the images, and this server's",
  ],
];

/*
 * Writes the archive in given.cwd, and says what it holds and where it is:
 * { file, bytes, missing } or null when it could not be written, said too.
 *
 * given: cwd, settings (config.env's, readSettings), rawConfig, run
 * (command, args) -> spawnSync's result, in the oneuptime folder with
 * config.env's settings, request (url, options), dockerWorks, serviceNames,
 * runningServices, serverAnswer (the app's answer to the doctor's checks,
 * or null), said (what the doctor said: its lines), now, log, and for the
 * tests: hostname, patternsFile, readSecretFile.
 */
const writeSupportBundle = async (given) => {
  const log = given.log || console.log;

  try {
    const patterns = readSecretPatterns(given.patternsFile);
    const isSecretName = secretNameTestOf(patterns);
    const scrub = scrubberOf(
      patterns,
      hiddenValuesOf(
        secretValuesOf(
          given.settings,
          isSecretName,
          given.readSecretFile || defaultReadSecretFile,
          given.cwd,
        ),
      ),
    );
    const name = archiveNameOf(
      String(given.settings.get("HOST") || "").trim() ||
        given.hostname ||
        os.hostname(),
      given.now,
    );
    const files = [];
    const missing = [];

    const asked = await askForTheBundle(given);
    const server =
      given.serverAnswer && isJsonAnswerOf(given.serverAnswer)
        ? given.serverAnswer.json
        : asked.bundle && asked.bundle.doctor
          ? asked.bundle.doctor
          : null;

    if (server) {
      // Without the proof of this server's address, which is only for the doctor's address check.
      const checks = Object.assign({}, server);
      delete checks.addressProof;
      files.push({
        name: "doctor.json",
        text: `${JSON.stringify(scrubbedJsonOf(checks, scrub), null, 2)}\n`,
      });
    } else {
      missing.push("doctor.json, as OneUptime did not answer its checks");
    }

    if (asked.bundle) {
      files.push({
        name: "bundle.json",
        text: `${JSON.stringify(scrubbedJsonOf(asked.bundle, scrub), null, 2)}\n`,
      });
    } else {
      missing.push(`bundle.json (${asked.why})`);
    }

    if (given.dockerWorks) {
      for (const file of containerFilesOf(
        given.run,
        given.serviceNames || [],
      )) {
        files.push({ name: file.name, text: scrub(file.text) });
      }
    } else {
      missing.push("containers/, as Docker did not answer");
    }

    files.push({
      name: "config/config.env",
      text: redactedConfigOf(given.rawConfig, isSecretName, scrub),
    });

    const release =
      server && server.version && server.version.current
        ? String(server.version.current)
        : null;

    files.push({
      name: "versions.txt",
      text: scrub(versionsTextOf(given, release, given.dockerWorks)),
    });

    // report.txt, written last, and what else the archive holds.
    const listed = CONTENTS.filter((entry) => {
      return (
        entry[0] === "report.txt" ||
        files.some((file) => {
          return file.name.indexOf(entry[0]) === 0;
        })
      );
    }).map((entry) => {
      return `  ${entry[0].padEnd(18)} ${entry[1]}`;
    });
    const about = [
      "",
      `This is ${name}.tar.gz, written by npm run doctor -- --bundle at ${given.now.toISOString()}. It holds:`,
    ]
      .concat(listed)
      .concat(
        missing.map((entry) => {
          return `  Not in it: ${entry}.`;
        }),
      );

    files.unshift({
      name: "report.txt",
      text: `${scrub((given.said || []).concat(about).join("\n"))}\n`,
    });

    const archive = zlib.gzipSync(
      tarOf(name, files, Math.floor(given.now.getTime() / 1000)),
    );
    const file = path.join(given.cwd, `${name}.tar.gz`);

    // The user's alone: its logs can name their users and what they watch.
    fs.writeFileSync(file, archive, { mode: 0o600 });

    log("");
    log(`Support bundle: ${file} (${sizeOf(archive.length)}). It holds:`);

    for (const line of listed) {
      log(line);
    }

    for (const entry of missing) {
      log(`  Not in it: ${entry}.`);
    }

    log(
      `Each secret is replaced by ${REDACTED}, but the logs can name your users and what they monitor: read it before you share it. Nothing was sent anywhere: attach it to your support request yourself.`,
    );

    return { file: file, bytes: archive.length, missing: missing };
  } catch (error) {
    log("");
    log(
      `The support bundle could not be written (${error && error.message ? error.message : error}).`,
    );
    return null;
  }
};

// The doctor's log, keeping each line it says, for report.txt.
const keepWhatIsSaid = (log, said) => {
  return (...parts) => {
    said.push(parts.join(" "));
    return log(...parts);
  };
};

module.exports = {
  SUPPORT_BUNDLE_PATH,
  SECRET_PATTERNS_FILE,
  ARCHIVE_PREFIX,
  LOG_LINES,
  REDACTED,
  SHORTEST_HIDDEN_VALUE,
  INSPECT_FORMAT,
  readSecretPatterns,
  secretNameTestOf,
  hiddenValuesOf,
  scrubberOf,
  scrubbedJsonOf,
  redactedConfigOf,
  secretValuesOf,
  archiveNameOf,
  tarOf,
  defaultRequest,
  whyNoBundleOf,
  askForTheBundle,
  writeSupportBundle,
  keepWhatIsSaid,
};
