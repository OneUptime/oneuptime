"use strict";

/**
 * The user an image runs as is the one everything else names (#17341).
 *
 * The hardening guide has people keep OneUptime's keys in files only the app's
 * user may read (chown, mode 400), and the Ceph guide has them do so with the
 * AI agent's keyring. An image that runs as another user cannot read them, and
 * the app stops as it starts. That happened to the App image, whose user went
 * from the Node.js image's 1000 to distroless's 65532 while the guide, the
 * doctor, the settings and the chart still said 1000.
 *
 * So each number is held to the USER of the image's Dockerfile.
 * Tests/Ops/AppImageRuntime.test.js starts the built App image with such a file.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { composeWordsOf } = require("../../Scripts/Install/ServerFindings");

const REPO_ROOT = path.join(__dirname, "..", "..");
const DOCS = path.join(REPO_ROOT, "packages/App/FeatureSet/Docs/Content");
const LANGUAGES = fs.readdirSync(DOCS).sort();

const read = (file) => {
  return fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
};

const page = (language, name) => {
  return fs.readFileSync(path.join(DOCS, language, name), "utf8");
};

// The user and group a Dockerfile's last stage runs as: numbers, as
// Tests/Ops/ContainerImageHardening.test.js holds them to be.
const userOf = (dockerfile) => {
  const users = Array.from(
    read(dockerfile).matchAll(/^USER (\d+):(\d+)$/gm),
  ).map((match) => {
    return { uid: match[1], gid: match[2] };
  });

  expect({ dockerfile, users: users.length }).toEqual({ dockerfile, users: 1 });
  return users[0];
};

const all = (text, pattern) => {
  return Array.from(text.matchAll(pattern)).map((match) => {
    return match[1];
  });
};

describe("the App image's user", () => {
  const { uid, gid } = userOf("rust/Dockerfile.app");
  const probe = userOf("rust/Dockerfile.probe");

  test("is the one the images up to 18.7.6 ran as, whose key files installations have", () => {
    // `USER node` of the node images: 1000:1000.
    expect({ uid, gid }).toEqual({ uid: "1000", gid: "1000" });
  });

  test("is the owner of the telemetry write-ahead log's directory, which a new volume takes over", () => {
    expect(read("rust/Dockerfile.app")).toContain(
      `COPY --from=binary --chown=${uid}:${gid} /var/lib/oneuptime /var/lib/oneuptime`,
    );
  });

  test("is Iron Bank's App image's too", () => {
    const ironBank = read("IronBank/App/Dockerfile");

    expect(userOf("IronBank/App/Dockerfile")).toEqual({ uid, gid });
    expect(ironBank).toContain(`chown -R ${uid}:${gid} /var/lib/oneuptime`);
    expect(ironBank).toContain(`useradd --uid ${uid} --gid ${gid} `);
    expect(read("IronBank/App/README.md")).toContain(
      `runs as user and group ${uid} `,
    );
  });

  test.each(LANGUAGES)(
    "is the one the hardening guide names, in %s",
    (language) => {
      const guide = page(language, "self-hosted/hardening.md");
      const start = guide.indexOf("\n### Docker Compose\n");
      const steps = guide.slice(start);

      expect(start).toBeGreaterThan(-1);
      // values.yaml's example for the app.
      expect(all(guide, /^ {4}runAsUser: (\d+)$/gm)).toEqual([uid]);
      // The key file's steps: "The app runs as UID 1000", and its command.
      expect(all(steps, /\bUID (\d+)/g)).toEqual([uid]);
      expect(
        all(steps, /^sudo chown (\S+) \/etc\/oneuptime\/encryption_secret$/gm),
      ).toEqual([uid]);
      // The least privilege section: the services', then the probe's.
      expect(all(guide.slice(0, start), /\bUID (\d+)/g)).toEqual([
        uid,
        probe.uid,
      ]);
    },
  );

  test("is the one the doctor names for a key file OneUptime reads", () => {
    const { keyFileFix } = composeWordsOf({
      keyFile: "/run/secrets/oneuptime_secret",
    });

    expect(all(keyFileFix, /\(UID (\d+)\)/g)).toEqual([uid]);
    expect(
      all(read("HelmChart/Public/diagnose.sh"), /keyFileFix:.*\(UID (\d+)\)/g),
    ).toEqual([uid]);
  });

  test("is the one config.example.env names for a directory of your own", () => {
    const settings = read("config.example.env");
    const at = settings.indexOf("\nTELEMETRY_WAL_DIR=");

    expect(at).toBeGreaterThan(-1);
    expect(
      all(settings.slice(at - 300, at), /the app's user \((\d+)\)/g),
    ).toEqual([uid]);
  });

  test("is the one the chart's pods of the image run as under platform.preset", () => {
    const partial = read(
      "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_security-context.tpl",
    );
    const users = /\nnode:\n((?: {2}.*\n)+)/.exec(partial);

    expect(users).not.toBeNull();
    expect(yaml.load(users[1])).toEqual({
      runAsUser: Number(uid),
      runAsGroup: Number(gid),
      fsGroup: Number(gid),
    });
    for (const template of [
      "app",
      "critical-worker",
      "doctor-cron-job",
      "ingest",
      "migrate-job",
      "postgresql-cnpg-backup-report",
      "rotate-encryption-secret-job",
      "telemetry-writer",
      "worker",
    ]) {
      const presets = all(
        read(`HelmChart/Public/oneuptime/templates/${template}.yaml`),
        /include "oneuptime\.securityContext\.pod" .*"User" "(\w+)"/g,
      );

      expect({ template, presets }).toEqual({ template, presets: ["node"] });
    }
  });
});

describe("the resource AI agent image's user", () => {
  const { uid, gid } = userOf("rust/Dockerfile.resource-ai-agent");
  const owner = `${uid}:${gid}`;

  test("is the one the Ceph agent's compose file and installer give its keyring to", () => {
    const { services } = yaml.load(read("agents/CephAgent/docker-compose.yml"));
    const agents = Object.values(services).filter((service) => {
      return String(service.image).startsWith("oneuptime/resource-ai-agent:");
    });

    expect(agents).toHaveLength(1);
    expect(agents[0].user).toBe(owner);
    expect(
      all(
        read("agents/CephAgent/install.sh"),
        /if ! chown (\S+) "\$CEPH_KEYRING_FILE"/g,
      ),
    ).toEqual([owner]);
    expect(
      new Set(
        all(
          read("agents/CephAgent/README.md"),
          /sudo chown (\S+) ceph\/ceph\.client\.oneuptime-ai\.keyring/g,
        ),
      ),
    ).toEqual(new Set([owner]));
  });

  test.each(LANGUAGES)(
    "is the one the Ceph guide gives the keyring to, in %s",
    (language) => {
      const guide = page(language, "telemetry/ceph.md");

      expect(
        new Set(
          all(
            guide,
            /sudo chown (\S+) ceph\/ceph\.client\.oneuptime-ai\.keyring/g,
          ),
        ),
      ).toEqual(new Set([owner]));
      expect(new Set(all(guide, /\bUID (\d+)/g))).toEqual(new Set([uid]));
    },
  );
});
