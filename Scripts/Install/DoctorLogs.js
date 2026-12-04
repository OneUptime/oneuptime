// What `npm run doctor -- --logs` reads of every service's log: the errors
// of a window of time, each with its time, or the lines that name a reference.

const readline = require("readline");
const { spawn } = require("child_process");

/*
 * WHY
 *
 * --logs read the last 500 lines of every service's log and showed up to
 * five error lines of each, with no time: "recent" could be days old, and
 * on a busy server the line an error message points to ("run npm run doctor
 * -- --logs ... and look for this reference") was beyond those 500 lines or
 * behind five newer errors (#12824).
 *
 * Now it reads `docker compose logs --timestamps --since <window>`: the
 * last hour by default, or what --since says (90m, 24h, 3d, or a date).
 * Each error comes with its time. With --reference <reference> it shows
 * instead each line that names the reference, with the lines its container
 * logged just before and after it: OneUptime logs "Unexplained error,
 * reference ..." right after the error it names. A reference is looked for
 * in the last 24 hours unless --since says otherwise: whoever reads the
 * error message may run the command hours later.
 *
 * The logs are read as they come, a line at a time, so a long window never
 * fills a buffer: only what is shown is kept.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// How far back --logs looks, and --reference, unless --since says.
const DEFAULT_SINCE = "1h";
const DEFAULT_REFERENCE_SINCE = "24h";
// How many errors --logs shows of each service: its last ones.
const ERRORS_PER_SERVICE = 5;
/*
 * Before each line that names the reference, --reference keeps this many
 * lines of its container, to show the last LINES_BEFORE_REFERENCE of them
 * once each stack trace is cut short; and it shows this many after it.
 */
const LINES_READ_BEFORE_REFERENCE = 60;
const LINES_BEFORE_REFERENCE = 10;
const LINES_AFTER_REFERENCE = 2;
// At most this many places that name a reference are shown.
const REFERENCE_PLACES_SHOWN = 10;
// How long reading the logs may take.
const LOG_READ_TIMEOUT_MS = 3 * 60 * 1000;

// The time `docker compose logs --timestamps` puts first: RFC 3339, in UTC.
const DOCKER_TIME =
  /^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)) ?/;
/*
 * A line that starts with a time of its own: OneUptime's, PostgreSQL's
 * ("2026-12-04 10:00:00.123 UTC"), nginx's ("2026/12/04 10:00:00") or
 * ClickHouse's ("2026.12.04 10:00:00").
 */
const OWN_TIME = /^\d{4}[-/.]\d\d[-/.]\d\d[T ]\d\d:\d\d:\d\d/;

/*
 * A line of `docker compose logs`, "app-1  | 2026-12-04T10:00:00.123Z text":
 * { container, service, time, text }, the time null without --timestamps.
 * Null for a line that is not a container's.
 */
const composeLogLineOf = (rawLine) => {
  const line = String(rawLine || "").replace(/\r$/, "");
  const bar = line.indexOf(" | ");

  if (bar === -1 || bar > 60) {
    return null;
  }

  const container = line.slice(0, bar).trim();
  const rest = line.slice(bar + 3);
  const stamped = DOCKER_TIME.exec(rest);

  if (!container) {
    return null;
  }

  return {
    container: container,
    service: container.replace(/-\d+$/, ""),
    time: stamped ? stamped[1] : null,
    text: (stamped ? rest.slice(stamped[0].length) : rest).trimEnd(),
  };
};

/*
 * A time Docker wrote, as a person reads it: "2026-12-04 10:00:00 UTC",
 * without its fraction of a second.
 */
const timeWordsOf = (time) => {
  const match =
    /^(\d{4}-\d\d-\d\d)T(\d\d:\d\d:\d\d)(?:\.\d+)?(Z|[+-]\d\d:\d\d)$/.exec(
      String(time || ""),
    );

  if (!match) {
    return String(time || "");
  }

  return `${match[1]} ${match[2]} ${match[3] === "Z" ? "UTC" : match[3]}`;
};

/*
 * A line as --logs shows it: the time Docker gave it first, unless the
 * line starts with a time of its own.
 */
const shownLineOf = (entry) => {
  return entry.time && !OWN_TIME.test(entry.text)
    ? `${timeWordsOf(entry.time)}  ${entry.text}`
    : entry.text;
};

/*
 * --since as `docker compose logs --since` takes it: a duration (90m, 24h,
 * 1h30m, 1.5h), days (3d, as hours), a date or a time (2026-12-04,
 * 2026-12-04T10:00:00Z) or a Unix time. Null for anything else.
 */
const sinceOf = (value) => {
  const text = String(
    value === undefined || value === null ? "" : value,
  ).trim();
  const days = /^(\d+)d$/.exec(text);

  if (days && Number(days[1]) > 0) {
    return `${Number(days[1]) * 24}h`;
  }

  if (/^(\d+(\.\d+)?(ns|us|µs|ms|s|m|h))+$/.test(text) && /[1-9]/.test(text)) {
    return text;
  }

  if (
    /^\d{4}-\d\d-\d\d([T ]\d\d:\d\d(:\d\d(\.\d+)?)?(Z|[+-]\d\d:\d\d)?)?$/.test(
      text,
    )
  ) {
    return text.replace(" ", "T");
  }

  if (/^\d{9,}(\.\d+)?$/.test(text)) {
    return text;
  }

  return null;
};

/*
 * The window a --since names, in words: "in the last hour", "in the last
 * 24 hours", "in the last 3 days", "in the last 1h30m", "since 2026-12-04".
 */
const windowWordsOf = (since) => {
  const match = /^(\d+)(h|m|s)$/.exec(since);

  if (!match) {
    return /^[\d.]+[a-zµ]/.test(since)
      ? `in the last ${since}`
      : `since ${since}`;
  }

  let count = Number(match[1]);
  let unit = { h: "hour", m: "minute", s: "second" }[match[2]];

  if (unit === "hour" && count >= 48 && count % 24 === 0) {
    count = count / 24;
    unit = "day";
  }

  return count === 1 ? `in the last ${unit}` : `in the last ${count} ${unit}s`;
};

/*
 * --reference as an error message gives it: eight hexadecimal digits, or a
 * request's whole id. Lower case, as OneUptime writes it; null for
 * anything else.
 */
const referenceOf = (value) => {
  const text = String(
    value === undefined || value === null ? "" : value,
  ).trim();

  return /^[A-Za-z0-9_-]{4,64}$/.test(text) ? text.toLowerCase() : null;
};

/*
 * What --logs keeps as it reads the logs, a line at a time (add):
 *
 *   - without a reference, the last ERRORS_PER_SERVICE errors of each
 *     service (errors());
 *   - with one, each place a line names it (places()): the lines its
 *     container logged just before, those that name it, and those after,
 *     a stack trace's frames whole.
 *
 * Only what is shown is kept. options: reference, isErrorLine(text),
 * isFrame(text), and textOf(text), what a line's text reads as.
 */
const logSearchOf = (options) => {
  const reference = options.reference || null;
  const isErrorLine = options.isErrorLine;
  const isFrame =
    options.isFrame ||
    (() => {
      return false;
    });
  const textOf =
    options.textOf ||
    ((text) => {
      return text;
    });
  const errors = new Map();
  const before = new Map();
  const counts = new Map();
  const shownUpTo = new Map();
  const open = new Map();
  const places = [];
  let found = 0;
  let shown = 0;

  const keep = (map, key, entry, most) => {
    if (!map.has(key)) {
      map.set(key, []);
    }

    const kept = map.get(key);
    kept.push(entry);

    if (kept.length > most) {
      kept.shift();
    }
  };

  const add = (rawLine) => {
    const entry = composeLogLineOf(rawLine);

    if (!entry) {
      return;
    }

    entry.text = textOf(entry.text);

    if (!reference) {
      if (isErrorLine(entry.text)) {
        keep(errors, entry.service, entry, ERRORS_PER_SERVICE);
      }

      return;
    }

    const container = entry.container;
    const count = (counts.get(container) || 0) + 1;
    counts.set(container, count);
    entry.count = count;

    const names = String(rawLine).toLowerCase().indexOf(reference) !== -1;
    const place = open.get(container);

    if (names) {
      found += 1;
    }

    if (place) {
      place.lines.push(entry);

      if (names) {
        shown += 1;
        place.after = LINES_AFTER_REFERENCE;
      } else if (!isFrame(entry.text)) {
        place.after -= 1;
      }

      shownUpTo.set(container, count);

      if (place.after <= 0) {
        open.delete(container);
      }
    } else if (names && places.length < REFERENCE_PLACES_SHOWN) {
      const opened = {
        service: entry.service,
        container: container,
        before: (before.get(container) || []).filter((line) => {
          return line.count > (shownUpTo.get(container) || 0);
        }),
        lines: [entry],
        after: LINES_AFTER_REFERENCE,
      };

      shown += 1;
      places.push(opened);
      open.set(container, opened);
      shownUpTo.set(container, count);
    }

    keep(before, container, entry, LINES_READ_BEFORE_REFERENCE);
  };

  return {
    add: add,
    // Each service's last errors: [{ service, lines: [{ time, text }] }].
    errors: () => {
      const all = [];

      errors.forEach((lines, service) => {
        all.push({ service: service, lines: lines });
      });

      return all;
    },
    /*
     * Each place a line names the reference, in the order each container
     * logged them: [{ service, container, before, lines }], `lines` from
     * the first that names it.
     */
    places: () => {
      return places;
    },
    // How many lines named the reference, and how many of them are shown.
    found: () => {
      return found;
    },
    shown: () => {
      return shown;
    },
  };
};

/*
 * Runs a command and hands each line of what it prints to onLine, as it
 * comes: { status, stderr }, or { error } when it could not run or was
 * stopped after options.timeout, LOG_READ_TIMEOUT_MS unless given
 * ({ error: { code: "ETIMEDOUT" } }).
 */
const defaultStreamCommand = (command, args, options, onLine) => {
  return new Promise((resolve) => {
    let child;

    try {
      child = spawn(command, args, {
        cwd: (options && options.cwd) || process.cwd(),
        env: (options && options.env) || process.env,
        stdio: ["ignore", "pipe", "pipe"],
      });
    } catch (error) {
      resolve({ error: error });
      return;
    }

    let stderr = "";
    let timedOut = false;
    let settled = false;
    let pending = 2;
    let status = null;
    const settle = (answer) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        resolve(answer);
      }
    };
    // Done once its output is read to the end and it has exited.
    const finish = () => {
      pending -= 1;

      if (pending === 0) {
        settle(
          timedOut
            ? { error: { code: "ETIMEDOUT" }, stderr: stderr }
            : { status: status, stderr: stderr },
        );
      }
    };
    const timer = setTimeout(
      () => {
        timedOut = true;
        child.kill();
      },
      (options && options.timeout) || LOG_READ_TIMEOUT_MS,
    );

    readline
      .createInterface({ input: child.stdout, crlfDelay: Infinity })
      .on("line", onLine)
      .on("close", finish);
    child.stderr.on("data", (chunk) => {
      if (stderr.length < 64 * 1024) {
        stderr += chunk;
      }
    });
    child.on("error", (error) => {
      settle({ error: error, stderr: stderr });
    });
    child.on("close", (code) => {
      status = code;
      finish();
    });
  });
};

/*
 * A streamCommand over a runCommand with spawnSync's signature: what it
 * printed, a line at a time. For tests that pass in a runCommand only.
 */
const streamOverRunCommand = (runCommand) => {
  return (command, args, options, onLine) => {
    const result = runCommand(command, args, options);

    if (result && !result.error) {
      for (const line of String(result.stdout || "").split("\n")) {
        if (line) {
          onLine(line);
        }
      }
    }

    return Promise.resolve(result);
  };
};

module.exports = {
  DEFAULT_SINCE,
  DEFAULT_REFERENCE_SINCE,
  ERRORS_PER_SERVICE,
  LINES_READ_BEFORE_REFERENCE,
  LINES_BEFORE_REFERENCE,
  LINES_AFTER_REFERENCE,
  REFERENCE_PLACES_SHOWN,
  LOG_READ_TIMEOUT_MS,
  composeLogLineOf,
  timeWordsOf,
  shownLineOf,
  sinceOf,
  windowWordsOf,
  referenceOf,
  logSearchOf,
  defaultStreamCommand,
  streamOverRunCommand,
};
