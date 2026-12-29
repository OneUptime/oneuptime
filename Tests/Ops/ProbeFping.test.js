"use strict";

/**
 * fping in the probe's image, which rust/Dockerfile.probe builds from its
 * source (#16332):
 *
 *   - the Dockerfile pins its version and its archive's checksum, and takes no
 *     fping from Debian;
 *   - Scripts/Security/AddFping.js names it in the SBOM of the probe's image;
 *   - Scripts/Release/FpingPin.js keeps one issue while a newer one is out.
 *
 * ProbeImageRuntime.test.js runs it, with and without raw sockets.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");

const AddFping = require("../../Scripts/Security/AddFping");
const FpingPin = require("../../Scripts/Release/FpingPin");
const { instructions, parseStages } = require("./Utils/DockerfileTemplate");
const { commands, copies, packages } = require("./Utils/IronBank");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SHA256 = "a".repeat(64);
const DOCKERFILE = `ARG FPING_VERSION=5.6\nARG FPING_SHA256=${"0".repeat(64)}\n`;

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

const folders = [];
function scratch() {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "probe-fping-"));
  folders.push(folder);
  return folder;
}
afterAll(() => {
  for (const folder of folders) {
    fs.rmSync(folder, { recursive: true, force: true });
  }
});

describe("rust/Dockerfile.probe", () => {
  const stages = parseStages(read(AddFping.DOCKERFILE)).map((stage) => {
    return { ...stage, lines: instructions(stage.body) };
  });
  const stageOf = (name) => {
    return stages.find((stage) => {
      return stage.name === name;
    });
  };

  test("downloads the version it pins, and checks the archive before anything reads it", () => {
    const [download, check, unpack] = [
      /^curl -fsSL .*"https:\/\/github\.com\/schweikert\/fping\/releases\/download\/v\$\{FPING_VERSION\}\/fping-\$\{FPING_VERSION\}\.tar\.gz"$/,
      /^echo "\$\{FPING_SHA256\}\s+\/tmp\/fping\.tar\.gz" \| sha256sum -c -$/,
      /^tar /,
    ].map((step) => {
      return commands(stageOf("fping").lines).findIndex((command) => {
        return step.test(command);
      });
    });

    expect(AddFping.pinnedFping(read(AddFping.DOCKERFILE))).toMatch(/^\d/);
    expect(download).toBeGreaterThan(-1);
    expect(check).toBe(download + 1);
    expect(unpack).toBe(check + 1);
  });

  test("ships that one, with its licence, and not Debian's", () => {
    const { lines } = stageOf("runtime");

    expect(
      copies(lines)
        .filter((copy) => {
          return copy.from === "fping";
        })
        .map((copy) => {
          return copy.destination;
        }),
    ).toEqual(["/usr/bin/fping", "/usr/share/doc/fping/copyright"]);
    expect(packages(commands(lines)).installed).not.toContain("fping");
  });

  test.each([
    ["no version", `ARG FPING_SHA256=${SHA256}\n`],
    ["a range", `ARG FPING_VERSION=latest\nARG FPING_SHA256=${SHA256}\n`],
    ["no checksum", "ARG FPING_VERSION=5.6\n"],
    ["a short checksum", "ARG FPING_VERSION=5.6\nARG FPING_SHA256=abc\n"],
  ])("a pin with %s is an error", (_name, dockerfile) => {
    expect(() => {
      return AddFping.pinnedFping(dockerfile);
    }).toThrow(
      "rust/Dockerfile.probe does not pin fping to a version and its SHA-256.",
    );
  });
});

describe("Scripts/Security/AddFping.js", () => {
  const zlib = { type: "library", name: "zlib", version: "1.3.1" };
  const sbom = { bomFormat: "CycloneDX", components: [zlib] };

  test("names it beside what syft found, once", () => {
    const once = AddFping.withFping(sbom, "probe", DOCKERFILE);

    expect(once).toEqual({
      bomFormat: "CycloneDX",
      components: [
        zlib,
        expect.objectContaining({
          type: "application",
          name: "fping",
          version: "5.6",
          cpe: "cpe:2.3:a:fping:fping:5.6:*:*:*:*:*:*:*",
          purl: "pkg:generic/fping@5.6",
        }),
      ],
    });
    expect(AddFping.withFping(once, "probe", DOCKERFILE)).toEqual(once);
  });

  test("leaves the SBOM of any other image as it is", () => {
    expect(AddFping.withFping(sbom, "app", DOCKERFILE)).toBe(sbom);
  });

  test("the command writes it into the file, and says how it is called", () => {
    const file = path.join(scratch(), "probe.cdx.json");
    const said = jest.spyOn(console, "error").mockImplementation(() => {});
    try {
      fs.writeFileSync(file, JSON.stringify(sbom));
      expect(AddFping.main(["probe", file])).toBe(0);
      expect(JSON.parse(fs.readFileSync(file, "utf8")).components).toEqual([
        zlib,
        expect.objectContaining({
          name: "fping",
          version: AddFping.pinnedFping(read(AddFping.DOCKERFILE)),
        }),
      ]);

      expect(AddFping.main(["probe"])).toBe(2);
      expect(said).toHaveBeenCalledWith(expect.stringContaining("Usage: "));
    } finally {
      said.mockRestore();
    }
  });

  // Scripts/GHA/Tests/generate_sboms_test.sh holds the release's SBOMs to it.
  test("the Vulnerability gate and the release run it, where they have the Dockerfile", () => {
    const action = yaml.load(read(".github/actions/image-sbom/action.yml"));
    const release = yaml.load(read(".github/workflows/release.yml"));
    const checkout = release.jobs["generate-sboms"].steps.find((step) => {
      return String(step.uses || "").startsWith("actions/checkout@");
    });

    expect(
      action.runs.steps
        .map((step) => {
          return step.run || "";
        })
        .join("\n"),
    ).toMatch(
      /AddRustCrates\.js[\s\S]+node Scripts\/Security\/AddFping\.js \\\n\s+"\$\{NAME\}" "\$\{RUNNER_TEMP\}\/vulnerability-gate-sbom\/\$\{NAME\}\.cdx\.json"/,
    );
    expect(checkout.with["sparse-checkout"].split("\n")).toContain(
      `/${AddFping.DOCKERFILE}`,
    );
  });
});

describe("Scripts/Release/FpingPin.js", () => {
  const release = (tag, digest = `sha256:${SHA256}`) => {
    return {
      tag_name: tag,
      assets: [
        { name: `fping-${tag.slice(1)}.tar.gz.asc`, digest: "sha256:asc" },
        { name: `fping-${tag.slice(1)}.tar.gz`, digest },
      ],
    };
  };

  // Runs the command on a repository that pins 5.6, where `newest` is fping's
  // newest release and `open` the issue's number, if it is open.
  async function run(argv, { newest = release("v5.7"), open = null } = {}) {
    const root = scratch();
    fs.mkdirSync(path.join(root, "rust"));
    fs.writeFileSync(path.join(root, AddFping.DOCKERFILE), DOCKERFILE);
    const asked = [];
    const calls = [];
    let said = "";
    const stream = {
      write: (text) => {
        said += text;
      },
    };
    const code = await FpingPin.main(argv, {
      root,
      out: stream,
      err: stream,
      env: {
        GH_TOKEN: "t0ken",
        GITHUB_SERVER_URL: "https://github.com",
        GITHUB_REPOSITORY: "OneUptime/oneuptime",
        GITHUB_RUN_ID: "77",
      },
      fetchImpl: async (url, { headers }) => {
        asked.push([url, headers.Authorization]);
        return {
          ok: newest !== null,
          status: newest === null ? 503 : 200,
          json: async () => {
            return newest;
          },
        };
      },
      gh: (args) => {
        const body = args[args.indexOf("--body-file") + 1];
        calls.push(
          args[1] === "create" || args[1] === "edit"
            ? [...args, fs.readFileSync(body, "utf8")]
            : args,
        );
        return args[1] === "list" && open !== null
          ? JSON.stringify([{ number: open, title: FpingPin.ISSUE.title }])
          : "";
      },
    });
    return { code, said, asked, calls };
  }

  test("says what is behind, from fping's newest release, and writes nothing", async () => {
    const { code, said, asked, calls } = await run([]);

    expect({ code, said, calls }).toEqual({
      code: 0,
      said: "fping: 5.6 -> 5.7\n",
      calls: [],
    });
    expect(asked).toEqual([
      [
        "https://api.github.com/repos/schweikert/fping/releases/latest",
        "Bearer t0ken",
      ],
    ]);
  });

  test("opens the issue with both lines to change", async () => {
    const { said, calls } = await run(["--keep-issue"]);
    const [, create] = calls;

    expect(said).toBe("fping: 5.6 -> 5.7\nOpened the issue.\n");
    expect(create.slice(0, 4)).toEqual([
      "issue",
      "create",
      "--title",
      "Probe image: the pinned fping is behind",
    ]);
    expect(create.slice(6, -1)).toEqual([
      "--label",
      "follow-up",
      "--label",
      "enhancement",
    ]);
    expect(create.at(-1)).toContain(
      `ARG FPING_VERSION=5.7\nARG FPING_SHA256=${SHA256}\n`,
    );
    expect(create.at(-1)).toContain(
      "[Release Toolchain Pins](https://github.com/OneUptime/oneuptime/actions/runs/77)",
    );
    // What it says to change is the pin.
    expect(
      AddFping.pinnedFping(
        /```dockerfile\n([\s\S]+?)```/.exec(create.at(-1))[1],
      ),
    ).toBe("5.7");
  });

  test("leaves the checksum to a person where GitHub gives none", async () => {
    const { calls } = await run(["--keep-issue"], {
      newest: release("v5.7", null),
    });
    expect(calls[1].at(-1)).toContain(
      "ARG FPING_SHA256=<the SHA-256 of fping-5.7.tar.gz>\n",
    );
  });

  test("rewrites the open issue, and closes it once the pin is the newest", async () => {
    const behind = await run(["--keep-issue"], { open: 9 });
    expect(behind.said).toContain("Rewrote issue #9.");
    expect(behind.calls[1].slice(0, 3)).toEqual(["issue", "edit", "9"]);

    const current = await run(["--keep-issue"], {
      newest: release("v5.6"),
      open: 9,
    });
    expect(current.said).toBe(
      "fping 5.6 is its newest release.\nClosed issue #9.\n",
    );
    expect(current.calls[1]).toEqual([
      "issue",
      "close",
      "9",
      "--comment",
      "The probe's fping is at its newest release again.",
    ]);

    const none = await run(["--keep-issue"], { newest: release("v5.6") });
    expect(none.calls).toHaveLength(1);
  });

  test("fails when the release cannot be read, or is no version", async () => {
    await expect(run([], { newest: null })).rejects.toThrow("answered 503");
    await expect(run([], { newest: { tag_name: "nightly" } })).rejects.toThrow(
      'the newest release of schweikert/fping is "nightly", which is no version',
    );
  });

  test("anything else is a usage error", async () => {
    const { code, said, asked } = await run(["check"]);
    expect({ code, said, asked }).toEqual({
      code: 2,
      said: "Usage: FpingPin.js [--keep-issue]\n",
      asked: [],
    });
  });

  test("the Release Toolchain Pins workflow runs it, and only main's run writes the issue", () => {
    const { jobs } = yaml.load(
      read(".github/workflows/release-toolchain-pins.yml"),
    );
    const job = jobs["check-fping"];
    const checkout = job.steps.find((step) => {
      return String(step.uses || "").startsWith("actions/checkout@");
    });
    const check = job.steps.find((step) => {
      return step.run;
    });

    expect(job.if).toBe(jobs["check-pins"].if);
    expect(job.permissions).toEqual({ contents: "read", issues: "write" });
    expect(checkout.with).toEqual({
      "sparse-checkout": `/Scripts/Release/\n/Scripts/Security/\n/${AddFping.DOCKERFILE}\n`,
      "sparse-checkout-cone-mode": false,
    });
    expect(check.run).toBe("node Scripts/Release/FpingPin.js ${KEEP_ISSUE}");
    expect(check.env).toEqual(
      jobs["check-pins"].steps.find((step) => {
        return step.run;
      }).env,
    );
  });
});
