"use strict";

/**
 * The App's Iron Bank project (IronBank/App) ships the Rust Enterprise image
 * the release ships, on Iron Bank's Debian 12 slim base image.
 *
 * Iron Bank builds IronBank/App/Dockerfile in its own pipeline, offline, and
 * copies the compiled binaries, PostgreSQL client tools, and `/usr/src`
 * frontend/docs/installer assets out of the release's Enterprise Edition image
 * (`rust/Dockerfile.app`, `--target enterprise`). A COPY --from brings files
 * and nothing else, so this holds IronBank/App to `rust/Dockerfile.app`: the
 * enterprise stage's entrypoint, healthcheck, user, working directory, ports,
 * environment (with the runtime stage it starts from), labels, and copied paths.
 *
 * IronBankProjects.test.js holds every project, the App's included, to Iron
 * Bank's rules (the pinned release, the base image, the manifest, the files
 * in git); the Iron Bank Preflight workflow builds, boots and scans it.
 */

const { parseStages, instructions } = require("./Utils/DockerfileTemplate");
const {
  read,
  pairs,
  all,
  last,
  commands,
  readProject,
} = require("./Utils/IronBank");

const project = readProject("App");
const finalInstructions = project.finalInstructions;
const VERSION = project.manifest.labels["org.opencontainers.image.version"];

const appStages = parseStages(read("rust/Dockerfile.app"));
const runtimeStage = appStages.find((stage) => {
  return stage.name === "runtime";
});
const enterpriseStage = appStages.find((stage) => {
  return stage.name === "enterprise";
});
// What the enterprise image is: the runtime stage, then the enterprise stage.
const enterpriseInstructions = [
  ...instructions(runtimeStage.body),
  ...instructions(enterpriseStage.body),
];

describe("IronBank/App runs the Rust Enterprise image the release runs", () => {
  test("reads both Dockerfiles' stages (the checks below are not vacuous)", () => {
    expect(
      project.stages.map((stage) => {
        return stage.name;
      }),
    ).toEqual(["release", null]);
    expect(runtimeStage).toBeDefined();
    expect(enterpriseStage).toBeDefined();
    expect(enterpriseStage.from).toBe("runtime");
    expect(enterpriseInstructions.length).toBeGreaterThan(10);
  });

  test("the same entrypoint, healthcheck, user, working directory and ports", () => {
    for (const keyword of ["ENTRYPOINT", "HEALTHCHECK", "USER", "WORKDIR"]) {
      expect({ keyword, ironBank: last(finalInstructions, keyword) }).toEqual({
        keyword,
        ironBank: last(enterpriseInstructions, keyword),
      });
    }
    expect(all(finalInstructions, "EXPOSE")).toEqual(
      all(enterpriseInstructions, "EXPOSE"),
    );
  });

  test("the same environment, with the release's version and commit for its build arguments", () => {
    const expected = pairs(enterpriseInstructions, "ENV");
    const environment = pairs(finalInstructions, "ENV");

    // The Enterprise marker: the server refuses to boot without its ee module.
    expect(expected["ONEUPTIME_EDITION"]).toBe("enterprise");
    // Read from the release's image by PinRelease.js.
    expect(expected["APP_VERSION"]).toBe("${APP_VERSION}");
    expect(expected["GIT_SHA"]).toBe("${GIT_SHA}");
    expect(environment["APP_VERSION"]).toBe(VERSION);
    expect(environment["GIT_SHA"]).toMatch(/^[0-9a-f]{40}$/);

    expect(environment).toEqual({
      ...expected,
      APP_VERSION: VERSION,
      GIT_SHA: environment["GIT_SHA"],
    });
  });

  test("every label of the release, from the manifest or the Dockerfile", () => {
    const expected = pairs(enterpriseInstructions, "LABEL");
    const labels = {
      ...project.manifest.labels,
      ...pairs(finalInstructions, "LABEL"),
    };
    const gitSha = pairs(finalInstructions, "ENV")["GIT_SHA"];

    const wanted = Object.fromEntries(
      Object.entries(expected).map(([key, value]) => {
        const resolved = value
          .replace("${APP_VERSION}", VERSION)
          .replace("${GIT_SHA}", gitSha)
          // Iron Bank's schema allows printable ASCII only.
          .replace(" — ", ": ");
        return [key, resolved];
      }),
    );
    expect(Object.keys(wanted)).toEqual(
      expect.arrayContaining([
        "org.opencontainers.image.revision",
        "com.oneuptime.edition",
      ]),
    );
    for (const [key, value] of Object.entries(wanted)) {
      expect({ label: key, value: labels[key] }).toEqual({ label: key, value });
    }
  });

  test("installs CA certificates, PostgreSQL client runtime libraries, and nonroot 65532:65532 with zero Node.js", () => {
    const runCommands = commands(finalInstructions);

    expect(runCommands).toEqual(
      expect.arrayContaining([
        "DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates libgssapi-krb5-2 libldap-2.5-0 liblz4-1 libzstd1",
        "update-ca-certificates",
        "groupadd --gid 65532 --system nonroot",
        "useradd --uid 65532 --gid 65532 --system --no-create-home --shell /usr/sbin/nologin nonroot",
      ]),
    );
    // Debian 12's libpq5 is PG 15 and lacks PG 17/18 symbols; PGDG libpq.so.5 comes from release.
    expect(runCommands.join(" ")).not.toMatch(/\blibpq5\b/);
    expect(runCommands.join(" ")).not.toMatch(/\b(node|npm|ts-node)\b/);
  });

  test("copies the Rust binaries, PostgreSQL client tools with PGDG libpq.so.5, and /usr/src out of the release image", () => {
    expect(all(finalInstructions, "COPY")).toEqual([
      "COPY --from=release /usr/local/bin/oneuptime /usr/local/bin/oneuptime",
      "COPY --from=release /usr/local/bin/oneuptime-healthcheck /usr/local/bin/oneuptime-healthcheck",
      "COPY --from=release /usr/lib/postgresql /usr/lib/postgresql",
      "COPY --from=release /lib/*-linux-gnu/libpq.so.5 /usr/lib/",
      "COPY --from=release /usr/src /usr/src",
    ]);
  });
});
