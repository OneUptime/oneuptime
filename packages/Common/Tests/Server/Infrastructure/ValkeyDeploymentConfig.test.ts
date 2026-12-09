import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import yaml from "js-yaml";

/*
 * The cache and BullMQ queue backend runs Valkey, the BSD-licensed fork of
 * Redis 7.2 that most of the original Redis contributors moved to after Redis
 * 7.4 left the BSD licence. The engine, the compose service, the settings and
 * the Kubernetes objects are all named for it.
 *
 * What these tests guard is the half of that rename nobody sees until an
 * upgrade goes wrong: every OLD name still has to resolve. A self-hoster who
 * never edits config.env, and an operator whose values.yaml still says `redis:`,
 * must both keep running. So the compose file reads `${VALKEY_X:-${REDIS_X:-}}`,
 * keeps `redis` as a network alias, and emits the deprecated REDIS_* mirrors for
 * an app image pinned to a pre-rename release.
 *
 * The app-side half of the fallback is covered by
 * Common/Tests/Server/EnvironmentConfigValkey.test.ts, the Helm-side half by
 * HelmChart/Public/oneuptime/tests/valkey-legacy-values_test.yaml, and the
 * config.env upgrade path by Tests/Ops/MergeEnvTemplateRenames.test.js.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const BASE_COMPOSE_PATH: string = path.join(
  REPO_ROOT,
  "docker-compose.base.yml",
);
const EXAMPLE_ENV_PATH: string = path.join(REPO_ROOT, "config.example.env");
const BILLING_OVERLAY_PATH: string = path.join(
  REPO_ROOT,
  "packages",
  "E2E",
  "docker-compose.billing.yml",
);
const HELM_VALUES_PATH: string = path.join(
  REPO_ROOT,
  "HelmChart",
  "Public",
  "oneuptime",
  "values.yaml",
);

// The compose files an operator actually invokes; each extends the base.
const OVERLAY_COMPOSE_FILES: Array<string> = [
  "docker-compose.yml",
  "Scripts/Dev/docker-compose.dev.yml",
];

// Every cache setting, by the suffix the two spellings share.
const SETTING_SUFFIXES: Array<string> = [
  "USERNAME",
  "PASSWORD",
  "HOST",
  "PORT",
  "DB",
  "IP_FAMILY",
  "TLS_CA",
  "TLS_SENTINEL_MODE",
];

interface ComposeService {
  image?: string;
  command?: string;
  environment?: Record<string, string>;
  healthcheck?: { test?: Array<string> };
  networks?: Record<string, { aliases?: Array<string> } | null>;
  extends?: { file?: string; service?: string };
  depends_on?: Record<string, { condition?: string }>;
}

interface ComposeFile {
  services: Record<string, ComposeService>;
  "x-common-runtime-variables"?: Record<string, string>;
  "x-common-depends-on"?: Record<string, { condition?: string }>;
}

function readCompose(filePath: string): ComposeFile {
  return yaml.load(fs.readFileSync(filePath, "utf8")) as ComposeFile;
}

function readExampleEnvValue(name: string): string | undefined {
  const source: string = fs.readFileSync(EXAMPLE_ENV_PATH, "utf8");
  const match: RegExpMatchArray | null = source.match(
    new RegExp(`^${name}=(.*)$`, "m"),
  );

  return match?.[1];
}

/*
 * `${VALKEY_X:-${REDIS_X:-}}` -- the current name, falling back to the old
 * one, and to nothing when neither is set. The old name's own `:-` keeps
 * Compose from warning that it "is not set" on every command of an install
 * whose config.env leaves the current name empty (VALKEY_IP_FAMILY and
 * VALKEY_TLS_CA ship empty): forty such lines opened every `npm start`.
 */
function fallbackExpression(suffix: string): string {
  return `\${VALKEY_${suffix}:-\${REDIS_${suffix}:-}}`;
}

/* A bare `REDIS_SOMETHING=` line in config.example.env. */
const LEGACY_ENV_ASSIGNMENT: RegExp = /^REDIS_[A-Z_]+=/;

describe("valkey cache and queue backend", () => {
  const base: ComposeFile = readCompose(BASE_COMPOSE_PATH);

  test("docker compose runs the valkey image and not redis", () => {
    const service: ComposeService | undefined = base.services["valkey"];

    expect(service).toBeDefined();
    // Under IMAGE_REGISTRY when config.env names one (#12978).
    expect(service!.image).toMatch(
      /^\$\{IMAGE_REGISTRY:\+\$\{IMAGE_REGISTRY\}\/\}valkey\/valkey:/,
    );
    expect(base.services["redis"]).toBeUndefined();
  });

  /*
   * The valkey image ships redis-server/redis-cli symlinks, so leaving the old
   * binary names in place would keep working today and break silently the day
   * those symlinks go. Both the entrypoint and the healthcheck name the real
   * binaries.
   */
  test("docker compose starts and probes valkey by its own binary names", () => {
    const service: ComposeService = base.services["valkey"]!;

    expect(service.command).toMatch(/\bexec valkey-server /);
    expect(service.command).not.toMatch(/redis-server/);
    expect(service.healthcheck?.test?.[0]).toBe("CMD-SHELL");
    expect(service.healthcheck?.test?.[1]).toContain("valkey-cli ping");
    expect(service.healthcheck?.test?.[1]).not.toMatch(/redis-cli/);
  });

  /*
   * #11439 / #11754: the compose Valkey ran with no maxmemory, so a flood of
   * queued telemetry grew it until the host ran out of memory - on 2026-11-27
   * an uncapped Valkey on OneUptime Cloud reached 35 GB and came back empty.
   * With a cap and noeviction (BullMQ's queues are corrupted by evicted keys),
   * a full Valkey refuses writes instead, and the app answers telemetry it
   * cannot queue with a retryable error. Reading $$VALKEY_MAX_MEMORY inside the
   * container ensures overlays like docker-compose.low-ram.yml take effect.
   */
  test("docker compose caps valkey's memory and never evicts", () => {
    const service: ComposeService = base.services["valkey"]!;

    expect(service.environment?.["VALKEY_MAX_MEMORY"]).toBe(
      "${VALKEY_MAX_MEMORY:-2gb}",
    );
    expect(service.command).toContain(
      '--maxmemory "$${VALKEY_MAX_MEMORY:-2gb}"',
    );
    expect(service.command).toContain("--maxmemory-policy noeviction");
    /*
     * config.env ships the cap empty (#12131): on a server with less than
     * 16 GB, npm start writes one sized to the server there
     * (Scripts/Install/MemoryBudget.js), and with more it stays empty and
     * Valkey gets the 2gb above.
     */
    expect(readExampleEnvValue("VALKEY_MAX_MEMORY")).toBe("");
  });

  /*
   * The server, the healthcheck and the app must all resolve to ONE password,
   * and the healthcheck authenticates via REDISCLI_AUTH rather than `-a` argv
   * so the password never appears in `ps` output.
   */
  test("the server, its healthcheck and the app share one password expression", () => {
    const service: ComposeService = base.services["valkey"]!;
    const expression: string = fallbackExpression("PASSWORD");

    expect(service.environment?.["VALKEY_PASSWORD"]).toBe(expression);
    expect(service.command).toContain('--requirepass "$$VALKEY_PASSWORD"');
    expect(service.healthcheck?.test?.[0]).toBe("CMD-SHELL");
    expect(service.healthcheck?.test?.[1]).toContain(
      'REDISCLI_AUTH="$$VALKEY_PASSWORD"',
    );
    expect(service.healthcheck?.test?.[1]).not.toMatch(/\s-a\s/);
    expect(base["x-common-runtime-variables"]!["VALKEY_PASSWORD"]).toBe(
      expression,
    );
  });

  /*
   * The upgrade case: an existing config.env holds only REDIS_*, and
   * `npm run update` deliberately does not rewrite it (see
   * Tests/Ops/MergeEnvTemplateRenames.test.js). The `:-` fallback in the compose
   * file is the only thing that carries those values onto the new names.
   */
  test.each(SETTING_SUFFIXES)(
    "VALKEY_%s falls back to the deprecated REDIS_ name",
    (suffix: string) => {
      expect(base["x-common-runtime-variables"]![`VALKEY_${suffix}`]).toBe(
        fallbackExpression(suffix),
      );
    },
  );

  /*
   * And the mirrors going the other way: APP_TAG lets you pin an image from
   * before the rename against this compose file, and such an image reads
   * REDIS_* only. Both names must carry the identical expression -- a second
   * source of truth here is how the app and the server end up on different
   * credentials.
   */
  test.each(SETTING_SUFFIXES)(
    "the deprecated REDIS_%s mirror carries the identical value",
    (suffix: string) => {
      const common: Record<string, string> =
        base["x-common-runtime-variables"]!;

      expect(common[`REDIS_${suffix}`]).toBe(common[`VALKEY_${suffix}`]);
    },
  );

  /*
   * Renaming the service moved the hostname. Every config.env written before
   * this change still says REDIS_HOST=redis, and those files are not rewritten
   * on upgrade -- the network alias is the only thing keeping them resolving.
   */
  test("the old redis hostname still resolves to the valkey service", () => {
    const networks: Record<string, { aliases?: Array<string> } | null> =
      base.services["valkey"]!.networks!;

    expect(networks["oneuptime"]?.aliases).toContain("redis");
  });

  test("config.example.env ships the current names only", () => {
    expect(readExampleEnvValue("VALKEY_HOST")).toBe("valkey");
    expect(readExampleEnvValue("VALKEY_PORT")).toBe("6379");
    expect(readExampleEnvValue("VALKEY_USERNAME")).toBe("default");
    expect(readExampleEnvValue("VALKEY_DB")).toBe("0");

    /*
     * A leftover REDIS_* line would be actively harmful, not just untidy:
     * Home/Scripts/Install.sh replaces each `please-change-this-to-random-value`
     * occurrence with a SEPARATE freshly generated value, so a duplicated
     * password line hands the server one secret and the app another.
     */
    const example: string = fs.readFileSync(EXAMPLE_ENV_PATH, "utf8");
    const legacyLines: Array<string> = example
      .split("\n")
      .filter((line: string) => {
        return LEGACY_ENV_ASSIGNMENT.test(line);
      });

    expect(legacyLines).toEqual([]);
  });

  test.each(OVERLAY_COMPOSE_FILES)(
    "%s extends and waits on the valkey service",
    (fileName: string) => {
      const overlay: ComposeFile = readCompose(path.join(REPO_ROOT, fileName));

      expect(overlay.services["valkey"]?.extends?.service).toBe("valkey");
      expect(overlay.services["redis"]).toBeUndefined();

      /*
       * Every app container gates its start on this block, so a stale service
       * name here means compose refuses to start the stack at all.
       */
      const dependsOn: Record<string, { condition?: string }> =
        overlay["x-common-depends-on"]!;

      expect(dependsOn["valkey"]?.condition).toBe("service_healthy");
      expect(dependsOn["redis"]).toBeUndefined();
    },
  );

  /*
   * The SaaS CI stack layers packages/E2E/docker-compose.billing.yml on top of
   * docker-compose.yml, so it takes valkey from there; the container it adds
   * has to wait on that service by its current name.
   */
  test("the billing overlay's home container waits on the valkey service", () => {
    const overlay: ComposeFile = readCompose(BILLING_OVERLAY_PATH);

    expect(overlay.services["redis"]).toBeUndefined();
    expect(overlay.services["home"]?.depends_on?.["valkey"]?.condition).toBe(
      "service_healthy",
    );
    expect(overlay.services["home"]?.depends_on?.["redis"]).toBeUndefined();
  });

  /*
   * Compose and Helm claim in their comments to run the same engine version.
   * Nothing enforces that but this: the two drift apart the first time only one
   * of them is bumped, and the bug surfaces as behaviour that reproduces in
   * compose but not in Kubernetes (or the reverse).
   */
  test("helm runs the same pinned valkey image as compose", () => {
    const values: {
      valkey: { image: { repository: string; tag: string } };
      redis: Record<string, unknown>;
    } = yaml.load(fs.readFileSync(HELM_VALUES_PATH, "utf8")) as {
      valkey: { image: { repository: string; tag: string } };
      redis: Record<string, unknown>;
    };

    expect(values.valkey.image.repository).toBe("valkey/valkey");
    // Compose's, without the IMAGE_REGISTRY it writes in front (#12978).
    expect(`${values.valkey.image.repository}:${values.valkey.image.tag}`).toBe(
      String(base.services["valkey"]!.image)
        .split("${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}")
        .join(""),
    );

    /*
     * The deprecated `redis:` alias must stay EMPTY. The merge in
     * `oneuptime.valkey` layers it on top of the real defaults, so anything
     * shipped here would be impossible for an operator to override.
     */
    expect(values.redis).toEqual({});
  });

  /*
   * A floating tag would let a major engine version arrive on an unrelated
   * `docker compose pull` or `helm upgrade`. The pin is to a minor line, so
   * patch releases (including CVE fixes) still flow in.
   */
  test("the valkey image tag is pinned to a version line", () => {
    expect(base.services["valkey"]!.image).toMatch(
      /^\$\{IMAGE_REGISTRY:\+\$\{IMAGE_REGISTRY\}\/\}valkey\/valkey:\d+\.\d+(\.\d+)?-alpine$/,
    );
  });
});
