import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE PACKAGES THAT TYPE-CHECK THE MOST GIVE TSC A HEAP OF THEIR OWN.
 *
 * Node's default heap is about 4 GB, and tsc keeps every file and type of
 * its program until it exits. Common's and App's compile scripts gave tsc
 * 8 GiB long ago; the Probe's ran plain `tsc`, and once its program grew
 * (#11099's SNMPv3 trap receiver, then #11166's SAN switch packs) it ran
 * out of memory there - in its Docker image's build (`RUN npm run
 * compile`) and in the Compile workflow's Compile Probe step alike, which
 * both run this script.
 *
 * Measured with `tsc --noEmit --extendedDiagnostics` (#11243), every other
 * package that pulls in Common/Server also exceeds 4 GB:
 *   - Home:   9,833 files, 4,826,690K (~4.50 GiB)
 *   - Runner: 9,664 files, 4,662,170K (~4.34 GiB)
 *   - Probe: 10,186 files, 4,636,644K (~4.32 GiB)
 *   - Nginx:  9,364 files, 4,540,943K (~4.23 GiB)
 *   - TestServer: imports Common/Server/Utils/StartServer (same ~9,300-file graph)
 * (E2E imports only Common/Types and Common/Utils: 2,761 files, 1,440,702K.)
 *
 * Each of these packages' compile sets the heap before tsc, keeping whatever
 * NODE_OPTIONS the caller set.
 */

const PACKAGES_ROOT: string = path.resolve(__dirname, "..", "..", "..");

const HEAP_AT_LEAST_MB: number = 8192;

const SETS_THE_HEAP: RegExp =
  /^export NODE_OPTIONS="--max-old-space-size=(\d+)\$\{NODE_OPTIONS:\+ \$NODE_OPTIONS\}" && tsc\b/;

const SERVER_IMAGE_PACKAGES: Array<string> = [
  "Probe",
  "Runner",
  "Home",
  "Nginx",
  "TestServer",
];

const RUST_SERVER_IMAGE_BINARIES: Record<string, string> = {
  Home: "oneuptime-home",
  // The ingress's certificate sidecar (packages/Nginx/run.sh starts it).
  Nginx: "oneuptime-ingress",
};

function compileScriptOf(packageName: string): string {
  const manifest: { scripts?: Record<string, string> } = JSON.parse(
    fs.readFileSync(
      path.join(PACKAGES_ROOT, packageName, "package.json"),
      "utf8",
    ),
  ) as { scripts?: Record<string, string> };

  const compile: string = manifest.scripts?.["compile"] || "";
  const delegated: RegExpMatchArray | null = compile.match(
    /^npm run ([a-z0-9-]+)(?:\s|$)/,
  );

  if (delegated?.[1]) {
    return manifest.scripts?.[delegated[1]] || "";
  }

  return compile;
}

describe("a package's compile script", () => {
  test.each(["Common", "App", ...SERVER_IMAGE_PACKAGES])(
    "%s gives tsc at least 8 GiB, before tsc runs, keeping the caller's NODE_OPTIONS",
    (packageName: string) => {
      const match: RegExpMatchArray | null =
        compileScriptOf(packageName).match(SETS_THE_HEAP);

      expect({ packageName, setsTheHeap: Boolean(match) }).toEqual({
        packageName,
        setsTheHeap: true,
      });
      expect(Number(match![1])).toBeGreaterThanOrEqual(HEAP_AT_LEAST_MB);
    },
  );

  test.each(SERVER_IMAGE_PACKAGES)(
    "%s's image and the Compile workflow type-check through that script",
    (packageName: string) => {
      const repository: string = path.resolve(PACKAGES_ROOT, "..");
      const dockerfile: string = fs.readFileSync(
        path.join(PACKAGES_ROOT, packageName, "Dockerfile.tpl"),
        "utf8",
      );
      const workflow: string = fs.readFileSync(
        path.join(repository, ".github", "workflows", "compile.yml"),
        "utf8",
      );

      const rustBinary: string | undefined =
        RUST_SERVER_IMAGE_BINARIES[packageName];

      if (rustBinary) {
        expect(dockerfile).toContain(
          `RUN cargo build --release --bin ${rustBinary}`,
        );
      } else {
        expect(dockerfile).toContain("RUN npm run compile");
      }

      expect(dockerfile).not.toMatch(/RUN (npx )?tsc\b/);
      expect(workflow).toContain(
        `cd packages/${packageName} && npm run compile`,
      );
    },
  );
});
