"use strict";

/**
 * The Docker Compose guide's steps for the standalone quickstart (#12839)
 * hold to what compose.quickstart.yml does.
 *
 * The quickstart keeps every key - ENCRYPTION_SECRET, which encrypts the
 * passwords OneUptime stores (an SMTP server's among them), the database
 * password, the probe's key - in two Docker volumes that init-secrets
 * fills on the first start, and copies what a service needs of them into a
 * volume of its own. A backup of the database alone restores onto a
 * server that cannot read what it encrypted, and registers its probe again.
 * The guide's "Back up the quickstart" copies the database with those
 * volumes, and "Restore the quickstart" puts the volumes back before
 * PostgreSQL is first created. Run onto a second machine, those steps gave
 * a server that decrypted the SMTP password the first one stored.
 *
 * These read the guide's commands as written and check each fact they
 * rest on against the file: the services they name, the folders the
 * volumes are mounted at, the keys init-secrets writes there and keeps
 * once written, the user and database PostgreSQL is created with, and the
 * order the restore runs in.
 */

const fs = require("fs");
const path = require("path");
const { REPO_ROOT, readCompose } = require("./Utils/ComposePorts");

const GUIDE_PATH = path.join(
  REPO_ROOT,
  "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
);
const GUIDE = fs.readFileSync(GUIDE_PATH, "utf8");
const QUICKSTART_TEXT = fs.readFileSync(
  path.join(REPO_ROOT, "compose.quickstart.yml"),
  "utf8",
);
const QUICKSTART = readCompose("compose.quickstart.yml");
const COMPOSE = "docker compose -f compose.quickstart.yml";
const GUIDE_URL =
  "https://oneuptime.com/docs/installation/docker-compose#back-up-the-quickstart";

// The lines of the bash blocks under `heading`, before the next heading: a list for each block.
function blocksUnder(heading) {
  const lines = GUIDE.split("\n");
  const start = lines.indexOf(heading);

  expect(start).toBeGreaterThan(-1);

  const end = lines.findIndex((line, index) => {
    return index > start && /^#{1,3} /.test(line);
  });
  const section = lines.slice(start + 1, end === -1 ? undefined : end);
  const blocks = [];
  let opening = section.indexOf("```bash");

  while (opening > -1) {
    const closing = section.indexOf("```", opening + 1);

    blocks.push(section.slice(opening + 1, closing));
    opening = section.indexOf("```bash", closing + 1);
  }

  return blocks;
}

// The lines of the one bash block under `heading`: the steps are run as one.
function commandsUnder(heading) {
  const blocks = blocksUnder(heading);

  expect(blocks).toHaveLength(1);

  return blocks[0];
}

// The sh -c script a command runs in its container, as the shell hands it over.
function scriptOf(command) {
  const match = /sh -c '([^']*)'/.exec(command);

  expect(match).not.toBeNull();
  return match[1];
}

// Where init-secrets mounts `volume`.
function mountOf(volume) {
  const mount = QUICKSTART.services["init-secrets"].volumes.find((entry) => {
    return entry.split(":")[0] === volume;
  });

  expect(mount).toBeDefined();
  return mount.split(":")[1];
}

// The keys init-secrets' command writes, as "folder/NAME".
function keysWritten() {
  const command = QUICKSTART.services["init-secrets"].command.join("\n");
  const keys = [];

  for (const match of command.matchAll(/^\s*ensure_secret (\S+) (\w+) /gm)) {
    keys.push(`${match[1]}/${match[2]}`);
  }

  for (const match of command.matchAll(/^\s*cp \S+ (\/run\/\S+)$/gm)) {
    keys.push(match[1]);
  }

  return keys;
}

const BACKUP = commandsUnder("### Back up the quickstart");
const RESTORE = commandsUnder("### Restore the quickstart");

describe("the guide's quickstart backup", () => {
  test("runs Docker Compose on the quickstart's file, against services it has", () => {
    for (const command of [...BACKUP, ...RESTORE]) {
      expect(command.startsWith(`${COMPOSE} `)).toBe(true);

      const service =
        /^docker compose -f compose\.quickstart\.yml (?:exec -T|run --rm -T|up -d) (\S+)/.exec(
          command,
        );

      if (service) {
        expect(Object.keys(QUICKSTART.services)).toContain(service[1]);
      }
    }
  });

  test("dumps the database as the user and database PostgreSQL was created with, read in its container", () => {
    const postgres = QUICKSTART.services.postgres.environment;

    expect(postgres.POSTGRES_USER).toBe("${DATABASE_USERNAME:-postgres}");
    expect(postgres.POSTGRES_DB).toBe("${DATABASE_NAME:-oneuptimedb}");
    expect(BACKUP[0]).toBe(
      `${COMPOSE} exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump`,
    );
  });

  test("copies both volumes init-secrets keeps the keys in, every key with them", () => {
    const serverSecrets = mountOf("server-secrets");
    const agentSecrets = mountOf("agent-secrets");

    expect([serverSecrets, agentSecrets]).toEqual([
      "/run/oneuptime-secrets",
      "/run/oneuptime-agent-secrets",
    ]);
    expect(BACKUP[1]).toBe(
      `${COMPOSE} run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar`,
    );

    const keys = keysWritten();

    // What reads the stored passwords, PostgreSQL's own and the probe's, among them.
    expect(keys).toEqual(
      expect.arrayContaining([
        "/run/oneuptime-secrets/ENCRYPTION_SECRET",
        "/run/oneuptime-secrets/DATABASE_PASSWORD",
        "/run/oneuptime-agent-secrets/GLOBAL_PROBE_1_KEY",
      ]),
    );

    // Each other volume holds copies for one service, made again on every start.
    const command = QUICKSTART.services["init-secrets"].command.join("\n");
    for (const key of keys) {
      if (![serverSecrets, agentSecrets].includes(path.dirname(key))) {
        expect(command).toContain(
          `cp ${serverSecrets}/${path.basename(key)} ${key}\n`,
        );
      }
    }
  });

  test("says what it holds, and that the telemetry is not in it", () => {
    const section = GUIDE.split("\n### Back up the quickstart\n")[1].split(
      "\n### ",
    )[0];

    expect(section).toContain("`ENCRYPTION_SECRET`");
    expect(section).toContain("ClickHouse is not in them");
    expect(section).not.toContain("npm run");
  });
});

describe("the guide's quickstart restore", () => {
  test("puts the keys back first, then creates PostgreSQL, restores into it, and starts the rest", () => {
    expect(RESTORE).toEqual([
      `${COMPOSE} run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar`,
      `${COMPOSE} up -d postgres`,
      expect.stringMatching(
        /^docker compose -f compose\.quickstart\.yml exec -T postgres sh -c '.*' < oneuptime\.dump$/,
      ),
      `${COMPOSE} up -d`,
    ]);
  });

  test("init-secrets keeps a key that is there, so the keys put back are the ones it starts with", () => {
    const command = QUICKSTART.services["init-secrets"].command.join("\n");

    // A value from .env, or a new key only where none was written.
    expect(command).toMatch(
      /if \[ -n "\$\$override" \]; then\n\s+printf '%s' "\$\$override" > "\$\$file"\n\s+elif \[ ! -s "\$\$file" \]; then\n\s+gen_secret > "\$\$file"\n\s+fi/,
    );
    // Every service waits for it, PostgreSQL too: the keys are in place before it is created.
    expect(QUICKSTART.services.postgres.depends_on["init-secrets"]).toEqual({
      condition: "service_completed_successfully",
    });
  });

  test("PostgreSQL is created with the database password put back", () => {
    const postgres = QUICKSTART.services.postgres;

    expect(postgres.environment.POSTGRES_PASSWORD_FILE).toBe(
      `${mountOf("server-secrets")}/DATABASE_PASSWORD`,
    );
    expect(postgres.volumes).toContain(
      "postgres-secrets:/run/oneuptime-secrets:ro",
    );
  });

  test("waits for PostgreSQL as its health check does, then restores as the user and database it was created with", () => {
    const script = scriptOf(RESTORE[2]);

    /*
     * On the first start, the image runs PostgreSQL on its socket alone
     * while it creates the database, then starts it again on TCP: ready on
     * 127.0.0.1 is the server that stays.
     */
    expect(QUICKSTART.services.postgres.healthcheck.test[1]).toContain(
      "pg_isready -h 127.0.0.1",
    );
    expect(script).toBe(
      'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error',
    );
  });

  test("is done into a quickstart that has not started, and says how to empty one that has", () => {
    const section = GUIDE.split("\n### Restore the quickstart\n")[1].split(
      "\n## ",
    )[0];

    expect(section).toContain("never started");
    expect(section).toContain(`\`${COMPOSE} down --volumes\``);
  });
});

describe("the quickstart and its guide point at each other", () => {
  test("the file's header names the guide's backup steps", () => {
    const header = QUICKSTART_TEXT.split("\nx-")[0];

    expect(header).toContain(GUIDE_URL);
    expect(GUIDE).toContain("\n### Back up the quickstart\n");
  });

  test("the update downloads both files, as the install does", () => {
    const [update, ...after] = blocksUnder("### Update the quickstart");
    const install = GUIDE.split(
      "\n### Standalone quickstart (no clone, no Node.js)\n",
    )[1].split("\n### ")[0];

    expect(update[0]).toBe(
      "curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json",
    );
    expect(install).toContain(update[0]);
    expect(update.slice(1)).toEqual([`${COMPOSE} pull`, `${COMPOSE} up -d`]);
    // The new release needs no Valkey: the container of the old one goes once it has taken over.
    expect(after).toEqual([[`${COMPOSE} rm --stop --force valkey`]]);
  });
});
