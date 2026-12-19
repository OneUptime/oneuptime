"use strict";

/**
 * docker-compose.scale.yml points no service at a Valkey Compose does not
 * start (#14660).
 *
 * The overlay set the app's VALKEY_HOST and REDIS_HOST to the bundled
 * `valkey` when config.env names none, as config.example.env and npm run
 * update leave them, while Compose started the valkey service only with the
 * ha profile or a tier's. So the overlay alone, its "High-RAM datastore
 * tuning alone" use, and the overlay with only the pgbouncer or the clamav
 * profile, pointed the app at a host that does not exist, and a new server
 * started so never came up: the app waits for its Valkey as it starts.
 *
 * Compose merges a file's profiles into the ones before it, so the overlay
 * cannot start valkey with no profile (docker-compose.yml puts it under ha),
 * and it cannot tell the app which profiles are on. It can read
 * COMPOSE_PROFILES, where config.env names them: the app now defaults to the
 * bundled Valkey while COMPOSE_PROFILES names a profile, and the overlay
 * starts valkey with every profile there is. With no profile, the app
 * reaches no Valkey and keeps its cache in its own process, as the stock
 * install's does; with any, it shares the bundled one with the tiers, which
 * run only with their profiles and default to it too.
 */

const {
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const {
  BUNDLED_VALKEY_HOSTS,
  bundledValkeyUsersOf,
} = require("../../Scripts/Install/StopTurnedOffServices");

const FILES = ["docker-compose.yml", "docker-compose.scale.yml"];
// Every file the overlay goes with: what npm start hands Compose.
const STACKED = [
  "docker-compose.base.yml",
  "docker-compose.yml",
  "docker-compose.low-ram.yml",
  "docker-compose.scale.yml",
];
// The tiers the overlay adds that run OneUptime's server beside the app.
const SERVER_TIERS = ["worker", "critical-worker", "telemetry-writer"];

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

// The innermost ${NAME}, ${NAME-x}, ${NAME:-x}, ${NAME+x} or ${NAME:+x} of a Compose value.
const INTERPOLATION = /\$\{([A-Za-z_][A-Za-z0-9_]*)(?:(:?)([-+])([^${}]*))?\}/;

// A Compose value read as Compose reads it with `env`, innermost first.
function interpolated(value, env) {
  let text = value === undefined || value === null ? "" : String(value);
  let match = INTERPOLATION.exec(text);

  while (match) {
    const [whole, name, colon, operator, word] = match;
    const isSet = Object.prototype.hasOwnProperty.call(env, name);
    const given = isSet ? String(env[name]) : "";
    // ":" counts an empty value as unset.
    const counts = colon ? given !== "" : isSet;
    let result = given;

    if (operator === "-") {
      result = counts ? given : word;
    } else if (operator === "+") {
      result = counts ? word : "";
    }

    text = `${text.slice(0, match.index)}${result}${text.slice(
      match.index + whole.length,
    )}`;
    match = INTERPOLATION.exec(text);
  }

  return text;
}

// The Valkey a service of a Compose file reaches with `env`, as OneUptime reads VALKEY_HOST and REDIS_HOST.
function valkeyHostWith(service, env) {
  const environment = (service && service.environment) || {};

  return (
    interpolated(environment.VALKEY_HOST, env).trim() ||
    interpolated(environment.REDIS_HOST, env).trim()
  );
}

// The Valkey a rendered service reaches: VALKEY_HOST, or REDIS_HOST when that is empty.
function renderedValkeyHostOf(service) {
  return valkeyHostWith(service, {});
}

// The overlay rendered with config.example.env's settings, COMPOSE_PROFILES naming `profiles`, and `extra`.
function rendered(profiles, extra) {
  return renderCompose(
    FILES,
    Object.assign(
      {
        COMPOSE_FILE: undefined,
        COMPOSE_PROFILES: profiles.length > 0 ? profiles.join(",") : undefined,
      },
      extra || {},
    ),
  );
}

// "app VALKEY_HOST=valkey" for each service that reaches the bundled Valkey while `config` starts none.
function stranded(config) {
  if (config.services.valkey) {
    return [];
  }

  return bundledValkeyUsersOf(config).map((user) => {
    return `${user.service} ${user.setting}=${user.host}`;
  });
}

// Every profile a service of the files the overlay goes with has, the overlay's valkey's left out.
function stackedProfiles() {
  const profiles = new Set();

  for (const file of STACKED) {
    const services = readCompose(file).services || {};

    for (const name of Object.keys(services)) {
      if (file === "docker-compose.scale.yml" && name === "valkey") {
        continue;
      }

      for (const profile of services[name].profiles || []) {
        profiles.add(profile);
      }
    }
  }

  return Array.from(profiles).sort();
}

describe("the scale overlay's Valkey (#14660)", () => {
  const base = readCompose("docker-compose.yml");
  const scale = readCompose("docker-compose.scale.yml");

  test("reads a Compose value as Compose does", () => {
    const value = "${VALKEY_HOST:-${REDIS_HOST:-${COMPOSE_PROFILES:+valkey}}}";

    expect(interpolated(value, {})).toBe("");
    expect(interpolated(value, { COMPOSE_PROFILES: "" })).toBe("");
    expect(interpolated(value, { COMPOSE_PROFILES: "worker" })).toBe("valkey");
    expect(interpolated(value, { VALKEY_HOST: "", REDIS_HOST: "redis" })).toBe(
      "redis",
    );
    expect(interpolated("${A-x}", { A: "" })).toBe("");
    expect(interpolated("${A+x}", { A: "" })).toBe("x");
    expect(interpolated("${A}", {})).toBe("");
    expect(interpolated("redis", {})).toBe("redis");
  });

  test("the overlay starts valkey with every profile a service of the files it goes with has, and with ha", () => {
    expect(scale.services.valkey.profiles.slice().sort()).toEqual(
      Array.from(
        new Set(stackedProfiles().concat(base.services.valkey.profiles)),
      ).sort(),
    );
    // The profiles the overlay's own tiers run with are among them.
    expect(stackedProfiles()).toEqual(
      expect.arrayContaining(SERVER_TIERS.concat(["pgbouncer", "clamav"])),
    );
  });

  test("with config.env naming no Valkey, the app reaches the bundled one only while COMPOSE_PROFILES names a profile, and one config.env names always", () => {
    const app = scale.services.app;

    expect(valkeyHostWith(app, {})).toBe("");
    expect(valkeyHostWith(app, { COMPOSE_PROFILES: "" })).toBe("");
    expect(valkeyHostWith(app, { COMPOSE_PROFILES: "clamav" })).toBe("valkey");
    expect(valkeyHostWith(app, { COMPOSE_PROFILES: "worker,pgbouncer" })).toBe(
      "valkey",
    );
    expect(
      valkeyHostWith(app, {
        VALKEY_HOST: "cache.internal.example",
        COMPOSE_PROFILES: "worker",
      }),
    ).toBe("cache.internal.example");
    expect(valkeyHostWith(app, { REDIS_HOST: "redis" })).toBe("redis");
    // REDIS_HOST mirrors VALKEY_HOST, for an image from before the rename.
    expect(app.environment.REDIS_HOST).toBe(app.environment.VALKEY_HOST);
  });

  test("each other service the overlay points at the bundled Valkey runs only with profiles that start it", () => {
    const valkeyProfiles = scale.services.valkey.profiles;
    const pointed = Object.keys(scale.services)
      .filter((name) => {
        return (
          name !== "app" &&
          BUNDLED_VALKEY_HOSTS.indexOf(
            valkeyHostWith(scale.services[name], {}).toLowerCase(),
          ) !== -1
        );
      })
      .sort();

    expect(pointed).toEqual(SERVER_TIERS.slice().sort());

    for (const name of pointed) {
      const profiles = scale.services[name].profiles || [];

      expect({ name, profiles }).toEqual({
        name,
        profiles: expect.arrayContaining([expect.any(String)]),
      });
      expect(
        profiles.filter((profile) => {
          return valkeyProfiles.indexOf(profile) === -1;
        }),
      ).toEqual([]);
    }
  });

  /*
   * Compose itself, reading the repository's files with config.example.env's
   * settings and COMPOSE_PROFILES, as npm start hands it config.env.
   */
  describeWithCompose("with Docker Compose", () => {
    // [what the test names them, the profiles COMPOSE_PROFILES names].
    const PROFILE_SETS = [
      [],
      ["pgbouncer"],
      ["ha"],
      ["worker"],
      ["critical-worker"],
      ["telemetry-writer"],
      ["clamav"],
      ["clamav", "worker"],
      ["worker", "critical-worker", "telemetry-writer", "pgbouncer"],
    ].map((profiles) => {
      return [profiles.length > 0 ? profiles.join(",") : "none", profiles];
    });

    test.each(PROFILE_SETS)(
      "with the profiles %s, no service reaches a Valkey Compose does not start",
      (_name, profiles) => {
        expect(stranded(rendered(profiles))).toEqual([]);
      },
    );

    test("the overlay alone, its High-RAM datastore tuning alone, starts no Valkey, and the app keeps its cache in its own process", () => {
      const config = rendered([]);

      expect(Object.keys(config.services)).not.toContain("valkey");
      expect(renderedValkeyHostOf(config.services.app)).toBe("");
      expect(bundledValkeyUsersOf(config)).toEqual([]);
      expect(
        config.services.app.environment.ONEUPTIME_COMPOSE_SCALE_OVERLAY,
      ).toBe("true");
    });

    test.each(
      PROFILE_SETS.filter(([, profiles]) => {
        return profiles.length > 0;
      }),
    )(
      "with the profiles %s, the bundled Valkey starts, and the app and each tier reach it",
      (_name, profiles) => {
        const config = rendered(profiles);
        const servers = ["app"].concat(
          SERVER_TIERS.filter((tier) => {
            return profiles.indexOf(tier) !== -1;
          }),
        );

        expect(Object.keys(config.services)).toContain("valkey");
        expect(
          servers.map((name) => {
            return [name, renderedValkeyHostOf(config.services[name])];
          }),
        ).toEqual(
          servers.map((name) => {
            return [name, "valkey"];
          }),
        );
      },
    );

    test("with a Valkey of the operator's own in VALKEY_HOST, the app and the tiers reach it, with or without a profile", () => {
      const own = { VALKEY_HOST: "cache.internal.example" };
      const alone = rendered([], own);
      const tiers = rendered(SERVER_TIERS, own);

      expect(renderedValkeyHostOf(alone.services.app)).toBe(
        "cache.internal.example",
      );

      for (const name of ["app"].concat(SERVER_TIERS)) {
        expect([name, renderedValkeyHostOf(tiers.services[name])]).toEqual([
          name,
          "cache.internal.example",
        ]);
      }
    });
  });
});
