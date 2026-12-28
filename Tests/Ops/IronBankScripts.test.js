"use strict";

/**
 * The Iron Bank Preflight workflow's scripts (Scripts/IronBank), without the
 * network: IronBankApp.test.js runs PinRelease.js's `pin` on the real files,
 * and this checks the rest of what each script decides.
 *
 *   PinRelease.js   which image of a release's tag it pins (linux/amd64, from
 *                   an index or a single image), that the image is the
 *                   Enterprise Edition of that very version with a commit, and
 *                   that it refuses what is not a release, a digest or a
 *                   commit, and a file that has a value twice or not at all.
 *   NewFindings.js  how it reads Grype's and Trivy's reports, merges what both
 *                   found under one advisory (a GHSA and its CVE), sorts
 *                   findings into inherited, justified and new, lists the
 *                   justifications nothing matches, writes the summary, and
 *                   exits 1 only for a new finding at or above --fail-on.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const PinRelease = require("../../Scripts/IronBank/PinRelease");
const NewFindings = require("../../Scripts/IronBank/NewFindings");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const NEW_FINDINGS = path.join(REPO_ROOT, "Scripts/IronBank/NewFindings.js");

const AMD64 = `sha256:${"1".repeat(64)}`;
const ARM64 = `sha256:${"2".repeat(64)}`;
const COMMIT = "c".repeat(40);

function config(overrides = {}) {
  return {
    os: "linux",
    architecture: "amd64",
    ...overrides,
    config: {
      Env: [
        "PATH=/usr/local/bin:/usr/bin",
        "APP_VERSION=14.0.101",
        `GIT_SHA=${COMMIT}`,
        "NODE_OPTIONS=--a=b",
      ],
      Labels: { "com.oneuptime.edition": "enterprise" },
      ...(overrides.config || {}),
    },
  };
}

describe("PinRelease.js", () => {
  test("pins a multi-platform tag's linux/amd64 image, never its attestations", () => {
    const index = {
      mediaType: "application/vnd.oci.image.index.v1+json",
      manifests: [
        {
          digest: `sha256:${"9".repeat(64)}`,
          platform: { os: "unknown", architecture: "unknown" },
        },
        { digest: ARM64, platform: { os: "linux", architecture: "arm64" } },
        { digest: AMD64, platform: { os: "linux", architecture: "amd64" } },
      ],
    };

    expect(PinRelease.platformDigest(index, `sha256:${"0".repeat(64)}`)).toBe(
      AMD64,
    );
    expect(() => {
      return PinRelease.platformDigest(
        { ...index, manifests: index.manifests.slice(0, 2) },
        null,
      );
    }).toThrow("no linux/amd64 image");
  });

  test("pins a single image by the digest the registry gives it", () => {
    const single = {
      mediaType: "application/vnd.oci.image.manifest.v1+json",
      config: {},
    };

    expect(PinRelease.platformDigest(single, AMD64)).toBe(AMD64);
    expect(() => {
      return PinRelease.platformDigest(single, null);
    }).toThrow("digest");
  });

  test("reads the commit from the Enterprise Edition image of that version", () => {
    expect(PinRelease.releaseEnvironment(config(), "14.0.101")).toEqual({
      gitSha: COMMIT,
    });
  });

  test.each([
    ["another version", config(), "14.0.102", "APP_VERSION=14.0.101"],
    [
      "the Community Edition",
      config({ config: { Labels: { "com.oneuptime.edition": "community" } } }),
      "14.0.101",
      "community edition",
    ],
    [
      "an image for another platform",
      config({ architecture: "arm64" }),
      "14.0.101",
      "linux/arm64",
    ],
    [
      "an image without a commit",
      config({ config: { Env: ["APP_VERSION=14.0.101", "GIT_SHA=unknown"] } }),
      "14.0.101",
      "GIT_SHA=unknown",
    ],
  ])("refuses %s", (_label, imageConfig, version, message) => {
    expect(() => {
      return PinRelease.releaseEnvironment(imageConfig, version);
    }).toThrow(message);
  });

  const files = {
    manifest: [
      "tags:",
      '  - "1.0.0"',
      '  - "latest"',
      "labels:",
      '  org.opencontainers.image.version: "1.0.0"',
      "resources:",
      '  - tag: "oneuptime/app:enterprise-1.0.0"',
      `    url: "docker://docker.io/oneuptime/app@${ARM64}"`,
      "",
    ].join("\n"),
    dockerfile: [
      "FROM oneuptime/app:enterprise-1.0.0 AS release",
      'LABEL org.opencontainers.image.revision="old"',
      "ENV APP_VERSION=1.0.0",
      "ENV GIT_SHA=old",
      "",
    ].join("\n"),
    values: [
      "image:",
      "  overrides:",
      "    app: registry1.dso.mil/ironbank/oneuptime/app:1.0.0",
      "    nginx: registry1.dso.mil/ironbank/oneuptime/ingress:1.0.0",
      "",
    ].join("\n"),
  };
  const release = { version: "2.3.4", digest: AMD64, gitSha: COMMIT };

  test("moves every value of its files to the release, and no other project's image in the Helm values", () => {
    expect(PinRelease.pin(files, release)).toEqual({
      manifest: files.manifest
        .split("1.0.0")
        .join("2.3.4")
        .replace(ARM64, AMD64),
      dockerfile: files.dockerfile
        .split("1.0.0")
        .join("2.3.4")
        .split("old")
        .join(COMMIT),
      values: files.values.replace(
        "oneuptime/app:1.0.0",
        "oneuptime/app:2.3.4",
      ),
    });
    expect(
      PinRelease.pin(
        {
          ...files,
          manifest: files.manifest
            .split("oneuptime/app")
            .join("oneuptime/nginx"),
          dockerfile: files.dockerfile
            .split("oneuptime/app:enterprise-")
            .join("oneuptime/nginx:"),
        },
        release,
        PinRelease.PROJECTS.Ingress,
      ).values,
    ).toBe(
      files.values.replace(
        "oneuptime/ingress:1.0.0",
        "oneuptime/ingress:2.3.4",
      ),
    );
  });

  test.each([
    ["a version that is not a release", { version: "2.3" }, "release version"],
    ["a tag in place of a digest", { digest: "latest" }, "image digest"],
    ["a branch in place of a commit", { gitSha: "master" }, "commit"],
  ])("refuses %s", (_label, change, message) => {
    expect(() => {
      return PinRelease.pin(files, { ...release, ...change });
    }).toThrow(message);
  });

  test("refuses a file that has a value twice, or not at all", () => {
    expect(() => {
      return PinRelease.pin(
        {
          ...files,
          dockerfile: `${files.dockerfile}ENV APP_VERSION=1.0.0\n`,
        },
        release,
      );
    }).toThrow("Dockerfile: expected APP_VERSION once, found it 2 times");
    expect(() => {
      return PinRelease.pin(
        { ...files, manifest: files.manifest.replace("tags:", "tag:") },
        release,
      );
    }).toThrow(
      "hardening_manifest.yaml: expected the first tag once, found it 0 times",
    );
    expect(() => {
      return PinRelease.pin(
        { ...files, values: "image:\n  overrides: {}\n" },
        release,
      );
    }).toThrow("expected the app image once, found it 0 times");
  });

  test("checks no edition on the images that have none (the ingress, the runner, the probe)", () => {
    const unlabelled = config({ config: { Labels: {} } });

    expect(
      PinRelease.releaseEnvironment(
        unlabelled,
        "14.0.101",
        PinRelease.PROJECTS.Probe,
      ),
    ).toEqual({ gitSha: COMMIT });
    expect(() => {
      return PinRelease.releaseEnvironment(unlabelled, "14.0.101");
    }).toThrow("unlabelled edition");
  });

  test("pins the project it is asked for, in its own folder", () => {
    expect(
      PinRelease.parseArgs(["--project", "Probe", "--version", "14.0.101"]),
    ).toEqual(
      expect.objectContaining({
        project: "Probe",
        directory: expect.stringMatching(/IronBank[/\\]Probe$/),
      }),
    );
    expect(PinRelease.parseArgs(["--version", "14.0.101"]).project).toBe("App");
    expect(() => {
      return PinRelease.parseArgs([
        "--project",
        "Website",
        "--version",
        "14.0.101",
      ]);
    }).toThrow();
  });

  test("takes only a release version on its command line", () => {
    expect(PinRelease.parseArgs(["--version", "14.0.101", "--check"])).toEqual(
      expect.objectContaining({ version: "14.0.101", check: true }),
    );
    for (const argv of [
      [],
      ["--version", "14.0.101; rm -rf /"],
      ["--version", "v14.0.101"],
      ["--version", "14.0.101", "--force"],
    ]) {
      expect(() => {
        return PinRelease.parseArgs(argv);
      }).toThrow();
    }
  });

  /*
   * The Dockerfile sets the release's start command again, so a release whose
   * own start command runs another file cannot be pinned: the App's, the
   * Probe's and the Runner's Dockerfiles start the Rust binaries, which a
   * release whose images are Node.js ones does not have (it starts Index.js,
   * or Index.ts through ts-node before that).
   */
  describe("the release's start command", () => {
    const HEAP =
      'heap=8096; export NODE_OPTIONS="--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}"';
    const COMPILED = [
      "sh",
      "-c",
      `${HEAP} && exec node --no-node-snapshot --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js`,
    ];
    const TS_NODE = [
      "sh",
      "-c",
      `${HEAP} && exec node --no-node-snapshot --require ts-node/register Index.ts`,
    ];

    test("names the file a start command runs", () => {
      expect(PinRelease.startedFile(COMPILED)).toBe("Index.js");
      expect(PinRelease.startedFile(TS_NODE)).toBe("Index.ts");
      expect(PinRelease.startedFile(["/bin/sh", "-c", "./run.sh"])).toBe(
        "./run.sh",
      );
      expect(PinRelease.startedFile([])).toBe("");
      expect(PinRelease.startedFile(undefined)).toBe("");
    });

    test("reads a Dockerfile's start command as Docker keeps it: the last CMD, exec or shell form", () => {
      expect(
        PinRelease.dockerfileCommand(
          `FROM x\nCMD ["node", "a.js"]\nCMD ${JSON.stringify(COMPILED)}\n`,
        ),
      ).toEqual(COMPILED);
      expect(PinRelease.dockerfileCommand("FROM x\nCMD ./run.sh\n")).toEqual([
        "/bin/sh",
        "-c",
        "./run.sh",
      ]);
      expect(PinRelease.dockerfileCommand('FROM x\n# CMD ["no"]\n')).toEqual(
        [],
      );
    });

    test.each([
      ["App", ["/usr/local/bin/oneuptime"], "/usr/local/bin/oneuptime"],
      [
        "Probe",
        [
          "/usr/local/bin/oneuptime-network-rights",
          "/usr/local/bin/oneuptime",
          "--role",
          "probe",
        ],
        "probe",
      ],
      [
        "Runner",
        ["/usr/bin/tini", "--", "/usr/local/bin/oneuptime-runner"],
        "/usr/local/bin/oneuptime-runner",
      ],
    ])(
      "IronBank/%s runs the Rust binary start command, and refuses a legacy Node.js release",
      (project, expectedCommand, expectedFile) => {
        const dockerfile = fs.readFileSync(
          path.join(REPO_ROOT, "IronBank", project, "Dockerfile"),
          "utf8",
        );

        expect(PinRelease.dockerfileCommand(dockerfile)).toEqual(
          expectedCommand,
        );
        expect(
          PinRelease.startedFile(PinRelease.dockerfileCommand(dockerfile)),
        ).toBe(expectedFile);
        expect(
          PinRelease.startCommandMismatch(dockerfile, expectedCommand),
        ).toBeNull();
        expect(PinRelease.startCommandMismatch(dockerfile, COMPILED)).toBe(
          `the release's own start command runs Index.js, and the Dockerfile's runs ${expectedFile}. Pin a release whose image starts ${expectedFile}`,
        );
        expect(PinRelease.startCommandMismatch(dockerfile, TS_NODE)).toBe(
          `the release's own start command runs Index.ts, and the Dockerfile's runs ${expectedFile}. Pin a release whose image starts ${expectedFile}`,
        );
      },
    );

    test("IronBank/Ingress runs the release's own run.sh, whatever it starts", () => {
      const dockerfile = fs.readFileSync(
        path.join(REPO_ROOT, "IronBank", "Ingress", "Dockerfile"),
        "utf8",
      );

      expect(
        PinRelease.startCommandMismatch(dockerfile, [
          "/bin/sh",
          "-c",
          "./run.sh",
        ]),
      ).toBeNull();
    });

    /*
     * main() with Docker Hub stood in for: the release's tag, manifest and
     * image config, as readRelease asks for them.
     */
    async function pinAgainst(command, check) {
      const directory = fs.mkdtempSync(
        path.join(os.tmpdir(), "oneuptime-pin-release-"),
      );
      const project = path.join(directory, "App");
      fs.mkdirSync(project);
      for (const file of ["hardening_manifest.yaml", "Dockerfile"]) {
        fs.copyFileSync(
          path.join(REPO_ROOT, "IronBank", "App", file),
          path.join(project, file),
        );
      }
      fs.copyFileSync(
        path.join(REPO_ROOT, "IronBank", "values.yaml"),
        path.join(directory, "values.yaml"),
      );
      const before = fs.readFileSync(path.join(project, "Dockerfile"), "utf8");

      const imageConfig = config({
        config: {
          Env: ["APP_VERSION=14.0.101", `GIT_SHA=${COMMIT}`],
          Cmd: command,
        },
      });
      const respond = (body, headers = {}) => {
        return {
          ok: true,
          status: 200,
          json: async () => {
            return body;
          },
          headers: {
            get: (name) => {
              return headers[name.toLowerCase()] || null;
            },
          },
        };
      };
      const fetchSpy = jest
        .spyOn(global, "fetch")
        .mockImplementation(async (url) => {
          if (url.startsWith("https://auth.docker.io/")) {
            return respond({ token: "token" });
          }
          if (url.endsWith("/manifests/enterprise-14.0.101")) {
            return respond(
              {
                mediaType: "application/vnd.oci.image.manifest.v1+json",
                config: {},
              },
              { "docker-content-digest": AMD64 },
            );
          }
          if (url.endsWith(`/manifests/${AMD64}`)) {
            return respond({ config: { digest: ARM64 } });
          }
          if (url.endsWith(`/blobs/${ARM64}`)) {
            return respond(imageConfig);
          }
          throw new Error(`unexpected fetch of ${url}`);
        });
      const logged = jest.spyOn(console, "log").mockImplementation(() => {});
      const errors = jest.spyOn(console, "error").mockImplementation(() => {});
      try {
        const outcome = await PinRelease.main([
          "--version",
          "14.0.101",
          "--dir",
          project,
          ...(check ? ["--check"] : []),
        ]).then(
          () => {
            return null;
          },
          (error) => {
            return error;
          },
        );
        return {
          outcome,
          changed:
            fs.readFileSync(path.join(project, "Dockerfile"), "utf8") !==
            before,
        };
      } finally {
        fetchSpy.mockRestore();
        logged.mockRestore();
        errors.mockRestore();
        process.exitCode = undefined;
        fs.rmSync(directory, { recursive: true, force: true });
      }
    }

    test("pinning refuses a release whose own start command runs Index.ts, and changes nothing", async () => {
      const { outcome, changed } = await pinAgainst(TS_NODE, false);

      expect(outcome).toBeInstanceOf(Error);
      expect(outcome.message).toContain(
        "IronBank/App cannot run oneuptime/app:enterprise-14.0.101",
      );
      expect(outcome.message).toContain(
        "the release's own start command runs Index.ts, and the Dockerfile's runs /usr/local/bin/oneuptime",
      );
      expect(changed).toBe(false);
    });

    test("--check refuses it too", async () => {
      const { outcome } = await pinAgainst(TS_NODE, true);

      expect(outcome).toBeInstanceOf(Error);
      expect(outcome.message).toContain("runs Index.ts");
    });

    test("(control) a release that starts /usr/local/bin/oneuptime is pinned", async () => {
      const { outcome, changed } = await pinAgainst(
        ["/usr/local/bin/oneuptime"],
        false,
      );

      expect(outcome).toBeNull();
      expect(changed).toBe(true);
    });
  });
});

/*
 * A Grype match and a Trivy vulnerability, as their JSON reports write them.
 */
function grypeMatch(id, name, version, severity, extra = {}) {
  return {
    vulnerability: {
      id,
      severity,
      fix: { versions: extra.fixedIn || [] },
    },
    relatedVulnerabilities: (extra.related || []).map((related) => {
      return { id: related };
    }),
    artifact: {
      name,
      version,
      locations: [
        {
          path: extra.path || `/usr/src/app/node_modules/${name}/package.json`,
        },
      ],
    },
  };
}

function trivyVulnerability(id, name, version, severity, extra = {}) {
  return {
    VulnerabilityID: id,
    VendorIDs: extra.vendorIds,
    PkgName: name,
    InstalledVersion: version,
    FixedVersion: extra.fixedIn,
    Severity: severity,
    PkgPath: extra.path,
  };
}

describe("NewFindings.js", () => {
  const image = [
    ...NewFindings.fromGrype({
      matches: [
        grypeMatch("GHSA-aaaa-bbbb-cccc", "undici", "6.0.0", "High", {
          related: ["CVE-2026-0001"],
          fixedIn: ["6.0.1"],
        }),
        grypeMatch("CVE-2026-0002", "busybox", "1.37.0-r0", "Medium", {
          path: "/lib/apk/db/installed",
        }),
        grypeMatch("CVE-2026-0003", "tar", "7.0.0", "Critical"),
        grypeMatch("CVE-2026-0004", "debug", "4.0.0", "Low"),
      ],
    }),
    ...NewFindings.fromTrivy({
      Results: [
        {
          Target: "Node.js",
          Vulnerabilities: [
            trivyVulnerability("CVE-2026-0001", "undici", "6.0.0", "HIGH", {
              vendorIds: ["GHSA-aaaa-bbbb-cccc"],
              fixedIn: "6.0.1, 7.0.2",
              path: "usr/src/Common/node_modules/undici/package.json",
            }),
          ],
        },
        { Target: "oneuptime/app (alpine 3.24.1)", Vulnerabilities: null },
      ],
    }),
  ];
  const base = NewFindings.fromGrype({
    matches: [
      grypeMatch("CVE-2026-0002", "busybox", "1.37.0-r0", "Medium", {
        path: "/lib/apk/db/installed",
      }),
    ],
  });
  const justifications = [
    {
      id: "cve-2026-0004",
      package: "debug",
      justification: "The App never enables debug's output.",
    },
    {
      id: "CVE-2025-9999",
      package: "left-pad",
      justification: "Gone since 14.0.90.",
    },
  ];

  test("merges what Grype and Trivy found under one advisory, by its CVE", () => {
    const merged = [...NewFindings.merge(image).values()];
    const undici = merged.find((finding) => {
      return finding.package === "undici";
    });

    expect(merged).toHaveLength(4);
    expect(undici.id).toBe("CVE-2026-0001");
    expect([...undici.aliases]).toEqual(["GHSA-AAAA-BBBB-CCCC"]);
    expect([...undici.scanners].sort()).toEqual(["Grype", "Trivy"]);
    expect([...undici.fixedIn].sort()).toEqual(["6.0.1", "7.0.2"]);
    expect([...undici.paths].sort()).toEqual([
      "/usr/src/Common/node_modules/undici",
      "/usr/src/app/node_modules/undici",
    ]);
  });

  test("sorts findings into inherited, justified and new, and lists the justifications nothing matches", () => {
    const result = NewFindings.classify({ image, base, justifications });
    const ids = (findings) => {
      return findings.map((finding) => {
        return finding.id;
      });
    };

    expect(ids(result.inherited)).toEqual(["CVE-2026-0002"]);
    expect(ids(result.justified)).toEqual(["CVE-2026-0004"]);
    // Most severe first.
    expect(ids(result.new)).toEqual(["CVE-2026-0003", "CVE-2026-0001"]);
    expect(result.unused).toEqual([
      expect.objectContaining({ id: "CVE-2025-9999", package: "left-pad" }),
    ]);
  });

  test("a justification by one of the finding's aliases answers it too", () => {
    const result = NewFindings.classify({
      image,
      base,
      justifications: [
        {
          id: "GHSA-aaaa-bbbb-cccc",
          package: "undici",
          justification: "ProxyAgent is never used.",
        },
      ],
    });

    expect(
      result.justified.map((finding) => {
        return finding.package;
      }),
    ).toEqual(["undici"]);
  });

  test("counts only new findings at or above the threshold as failures", () => {
    const result = NewFindings.classify({ image, base, justifications });

    expect(NewFindings.failures(result, "critical")).toHaveLength(1);
    expect(NewFindings.failures(result, "high")).toHaveLength(2);
    // The medium one is inherited and the low one justified.
    expect(NewFindings.failures(result, "low")).toHaveLength(2);
  });

  test("writes a summary a person can act on", () => {
    const result = NewFindings.classify({ image, base, justifications });
    const markdown = NewFindings.summary(result, {
      title: "oneuptime/app 14.0.101",
      failOn: "high",
    });

    expect(markdown).toContain("oneuptime/app 14.0.101");
    expect(markdown).toContain(
      "| New: need a fix in the release, or a justification in VAT | 2 |",
    );
    expect(markdown).toContain(
      "| Critical | CVE-2026-0003 | tar | 7.0.0 | no fix yet | Grype | /usr/src/app/node_modules/tar |",
    );
    expect(markdown).toContain(
      "| High | CVE-2026-0001 (GHSA-AAAA-BBBB-CCCC) | undici | 6.0.0 | 6.0.1, 7.0.2 | Grype, Trivy |",
    );
    expect(markdown).toContain("- CVE-2025-9999 in left-pad");
    expect(markdown).toContain("**2 new finding(s) at high or above.**");
  });

  test("keeps a backslash, a | and a line ending in a finding inside its cell", () => {
    const odd = NewFindings.fromGrype({
      matches: [
        grypeMatch("CVE-2026-0005", "a|b\\", "1.0\\|x", "Critical", {
          path: "C:\\|dir\nnext",
        }),
      ],
    });
    const markdown = NewFindings.summary(
      NewFindings.classify({ image: odd, base: [], justifications: [] }),
      { failOn: "critical" },
    );
    const row = markdown.split("\n").find((line) => {
      return line.includes("CVE-2026-0005");
    });

    expect(row).toBe(
      "| Critical | CVE-2026-0005 | a\\|b\\\\ | 1.0\\\\\\|x | no fix yet | Grype | /C:\\\\\\|dir next |",
    );
    // Split where a table reader ends a cell: at a "|" after an even number of backslashes.
    const cells = [];
    let current = "";
    let backslashes = 0;
    for (const character of row.slice(1, -1)) {
      if (character === "|" && backslashes % 2 === 0) {
        cells.push(current.trim());
        current = "";
      } else {
        current += character;
      }
      backslashes = character === "\\" ? backslashes + 1 : 0;
    }
    cells.push(current.trim());
    expect(cells).toHaveLength(7);
  });

  test.each([
    [{ id: "CVE-1" }, "has no package"],
    [
      { id: "CVE-1", package: "x", justification: "  " },
      "has no justification",
    ],
    ["CVE-1", "has no id"],
  ])("refuses a justification %j", (entry, message) => {
    expect(() => {
      return NewFindings.readJustifications([entry]);
    }).toThrow(message);
  });

  test("reads an empty justifications file as no justifications", () => {
    expect(NewFindings.readJustifications([])).toEqual([]);
    expect(NewFindings.readJustifications(null)).toEqual([]);
  });

  describe("on the command line", () => {
    let directory;

    beforeAll(() => {
      directory = fs.mkdtempSync(path.join(os.tmpdir(), "iron-bank-findings-"));
      const write = (name, content) => {
        fs.writeFileSync(path.join(directory, name), JSON.stringify(content));
      };
      write("grype.json", {
        matches: [grypeMatch("CVE-2026-0004", "debug", "4.0.0", "Low")],
      });
      write("trivy.json", { Results: [] });
      write("justifications.json", []);
    });

    afterAll(() => {
      fs.rmSync(directory, { recursive: true, force: true });
    });

    function run(...extra) {
      return spawnSync(
        process.execPath,
        [
          NEW_FINDINGS,
          "--grype",
          path.join(directory, "grype.json"),
          "--trivy",
          path.join(directory, "trivy.json"),
          "--justifications",
          path.join(directory, "justifications.json"),
          ...extra,
        ],
        { encoding: "utf8" },
      );
    }

    test("exits 0 when no new finding reaches --fail-on, and prints the summary", () => {
      const result = run("--fail-on", "high");

      expect(result.status).toBe(0);
      expect(result.stdout).toContain("| Low | CVE-2026-0004 | debug |");
    });

    test("exits 1 when one does", () => {
      expect(run("--fail-on", "low").status).toBe(1);
    });

    test("exits 2 on a mistake in its arguments", () => {
      const result = run("--fail-on", "severe");

      expect(result.status).toBe(2);
      expect(result.stderr).toContain("--fail-on must be one of");
    });
  });
});
