import { readFileSync } from "fs";
import { resolve } from "path";

interface ProbePackageJson {
  optionalDependencies: Record<string, string>;
  allowScripts: Record<string, boolean>;
}

interface ProbePackageLock {
  packages: Record<string, { version?: string }>;
}

const probeRoot: string = resolve(__dirname, "../..");
const packageJson: ProbePackageJson = JSON.parse(
  readFileSync(resolve(probeRoot, "package.json"), "utf8"),
) as ProbePackageJson;
const packageLock: ProbePackageLock = JSON.parse(
  readFileSync(resolve(probeRoot, "package-lock.json"), "utf8"),
) as ProbePackageLock;
const dockerfile: string = readFileSync(
  resolve(probeRoot, "Dockerfile.tpl"),
  "utf8",
);

describe("Probe SQL Server integrated-authentication image", () => {
  test("keeps the native driver optional for non-ODBC development environments", () => {
    expect(packageJson.optionalDependencies["msnodesqlv8"]).toBeDefined();
  });

  test("approves only the exact locked native-driver install script", () => {
    const lockedVersion: string | undefined =
      packageLock.packages["node_modules/msnodesqlv8"]?.version;

    expect(lockedVersion).toBeDefined();
    expect(packageJson.allowScripts).toEqual({
      [`msnodesqlv8@${lockedVersion}`]: true,
    });
  });

  test("installs and verifies the complete ODBC/Kerberos runtime", () => {
    for (const requiredPackage of [
      "unixodbc-dev",
      "krb5-user",
      "msodbcsql18",
    ]) {
      expect(dockerfile).toContain(requiredPackage);
    }

    expect(dockerfile).toContain("require('mssql/msnodesqlv8')");
    expect(dockerfile).toContain(
      'odbcinst -q -d -n "ODBC Driver 18 for SQL Server"',
    );
  });
});

/*
 * The build toolchain (python3, make, g++, the unixODBC headers) was ~80% of
 * the OS-package CVEs scanners reported for this image: g++ pulls in the kernel
 * headers (linux-libc-dev, ~1,900 CVEs on its own) and binutils. The image
 * used to install it and purge it once the native modules were built, which
 * hid it from a scan of the image's files but not from its layers: every pull
 * still downloaded it. Now only the build stage installs it, and the image
 * that ships starts from the base stage, which never has it. The development
 * image is the build stage, so it keeps it: Start.dev.sh reinstalls and
 * rebuilds the native modules. Tests/Ops/ContainerImageHardening.test.js
 * holds the stages as they render.
 */
const DEVELOPMENT_IF: string = '{{ if eq .Env.ENVIRONMENT "development" }}';
const developmentStart: number = dockerfile.indexOf(DEVELOPMENT_IF);
const elseIndex: number = dockerfile.indexOf("{{ else }}", developmentStart);
const endIndex: number = dockerfile.lastIndexOf("{{ end }}");
const sharedPart: string = dockerfile.slice(0, developmentStart);
const developmentPart: string = dockerfile.slice(developmentStart, elseIndex);
const productionPart: string = dockerfile.slice(elseIndex, endIndex);

// Where each stage starts: a FROM at the start of a line.
const FROM_LINE: RegExp = /^FROM\s.*$/gm;

function stageStarts(text: string): Array<number> {
  return Array.from(text.matchAll(FROM_LINE)).map(
    (match: RegExpMatchArray): number => {
      return match.index!;
    },
  );
}

const sharedStarts: Array<number> = stageStarts(sharedPart);
const productionStarts: Array<number> = stageStarts(productionPart);
// The base stage, and the part of the build stage both images share.
const basePart: string = sharedPart.slice(sharedStarts[0], sharedStarts[1]);
const buildPart: string = sharedPart.slice(sharedStarts[1]);
// The production image: the last stage, built FROM the base.
const shippedPart: string = productionPart.slice(productionStarts[0]);

const COMMENT_LINE: RegExp = /^\s*#/;
const NPM_CI: RegExp = /\bnpm ci\b/;
const BUILDS_NATIVE_CODE: RegExp =
  /\b(npm ci|npm install|npm rebuild|gcc |node-gyp)\b/;
const TOOLCHAIN: Array<string> = ["python3", "make", "g++", "unixodbc-dev"];

// RUN instructions of one part, comments dropped and continuations joined.
function runInstructions(part: string): Array<string> {
  return part
    .split("\n")
    .filter((line: string) => {
      return !COMMENT_LINE.test(line);
    })
    .join("\n")
    .replace(/\\\n/g, " ")
    .split("\n")
    .map((line: string) => {
      return line.trim().replace(/\s+/g, " ");
    })
    .filter((line: string) => {
      return line.startsWith("RUN ");
    });
}

// The packages each apt-get install of a part names, flags left out.
function aptInstalled(part: string): Array<string> {
  return runInstructions(part).flatMap((line: string): Array<string> => {
    return Array.from(line.matchAll(/\bapt-get install\b([^&|;]*)/g)).flatMap(
      (match: RegExpMatchArray): Array<string> => {
        return match[1]!
          .trim()
          .split(" ")
          .filter((word: string) => {
            return word !== "" && !word.startsWith("-");
          });
      },
    );
  });
}

describe("Probe production image without the build toolchain", () => {
  test("the template has the stages and the development/production split this reads", () => {
    expect(developmentStart).toBeGreaterThan(0);
    expect(elseIndex).toBeGreaterThan(developmentStart);
    expect(endIndex).toBeGreaterThan(elseIndex);
    expect(sharedPart.slice(sharedStarts[0]).split("\n")[0]).toMatch(
      /^FROM \S+node:26-bookworm-slim AS base$/,
    );
    expect(buildPart.split("\n")[0]).toBe("FROM base AS build");
    expect(sharedStarts).toHaveLength(2);
    expect(stageStarts(developmentPart)).toHaveLength(0);
    // The image that ships is the one stage after the split.
    expect(productionStarts).toHaveLength(1);
    expect(shippedPart.split("\n")[0]).toBe("FROM base");
  });

  test("installs the compilers and the unixODBC headers in the build stage only", () => {
    expect(aptInstalled(buildPart)).toEqual(TOOLCHAIN);
    for (const part of [basePart, shippedPart]) {
      for (const toolchainPackage of TOOLCHAIN) {
        expect(aptInstalled(part)).not.toContain(toolchainPackage);
      }
    }
  });

  test("never purges it: no stage that ships ever had it", () => {
    for (const line of runInstructions(dockerfile)) {
      if (!line.includes("apt-get purge")) {
        continue;
      }
      const purged: Array<string> = line
        .slice(line.indexOf("--auto-remove") + "--auto-remove".length)
        .split("&&")[0]!
        .trim()
        .split(" ");
      // The browsers' purge (ProbeBrowserInstall.test.ts) is the only one.
      expect(purged).toEqual(["libavcodec59", "xvfb", "xserver-common"]);
    }
  });

  test("builds every native piece in the build stage, before the development/production split", () => {
    const buildRuns: Array<string> = runInstructions(buildPart);
    expect(
      buildRuns.some((line: string) => {
        return line.includes("gcc -shared");
      }),
    ).toBe(true);
    expect(
      buildRuns.filter((line: string) => {
        return NPM_CI.test(line);
      }),
    ).toHaveLength(2);
    /*
     * The image that ships builds nothing: it copies what the build stage
     * built, and its one install is the browsers'.
     */
    expect(
      runInstructions(shippedPart).some((line: string) => {
        return BUILDS_NATIVE_CODE.test(line);
      }),
    ).toBe(false);
    expect(shippedPart).toContain(
      "COPY --from=build /usr/lib/oneuptime-probe /usr/lib/oneuptime-probe",
    );
  });

  test("loads every native piece again in the image that ships, in one step", () => {
    const check: string | undefined = runInstructions(shippedPart).find(
      (line: string) => {
        return line.includes("require('mssql/msnodesqlv8')");
      },
    );
    expect(check).toBeDefined();
    expect(check).toContain("node -e \"require('mssql/msnodesqlv8')\"");
    expect(check).toContain(
      'odbcinst -q -d -n "ODBC Driver 18 for SQL Server"',
    );
    expect(check).toContain(
      "node -e \"require('/usr/src/Common/node_modules/isolated-vm')\"",
    );
    // The process-memory helper, run with no arguments, exits 2 with its usage.
    expect(check).toContain(
      "{ /usr/lib/oneuptime-probe/synthetic-process-memory 2>/dev/null; test $? -eq 2; }",
    );
  });

  test("the base installs the runtime pieces the build stage's native modules use", () => {
    const installed: Array<string> = aptInstalled(basePart);
    for (const runtimePackage of [
      "msodbcsql18",
      "krb5-user",
      "tini",
      "curl",
      "dnsutils",
      "traceroute",
      "iputils-ping",
      // The discovery sweep's batch pinger (Utils/Discovery/DiscoveryPing).
      "fping",
      "ca-certificates",
    ]) {
      expect(installed).toContain(runtimePackage);
    }
  });

  test("the development image keeps the toolchain Start.dev.sh rebuilds with", () => {
    for (const line of runInstructions(`${buildPart}${developmentPart}`)) {
      if (!line.includes("apt-get purge")) {
        continue;
      }
      for (const toolchainPackage of TOOLCHAIN) {
        expect(line.split(" ")).not.toContain(toolchainPackage);
      }
    }
    expect(readFileSync(resolve(probeRoot, "Start.dev.sh"), "utf8")).toMatch(
      /npm (ci|install)/,
    );
  });
});
