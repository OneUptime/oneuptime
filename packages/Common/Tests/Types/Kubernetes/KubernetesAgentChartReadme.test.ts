import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import yaml from "js-yaml";
import path from "path";

/*
 * What the README of the kubernetes-agent chart says of the chart: people plan
 * a quota and their nodes by its table of resources, and follow its links.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CHART_DIR: string = path.join(
  REPO_ROOT,
  "HelmChart",
  "Public",
  "kubernetes-agent",
);
const README: string = fs.readFileSync(path.join(CHART_DIR, "README.md"), {
  encoding: "utf8",
});
const VALUES: unknown = yaml.load(
  fs.readFileSync(path.join(CHART_DIR, "values.yaml"), { encoding: "utf8" }),
);

// `values key` | `cpu` / `memory` requested | `cpu` / `memory` at most
const RESOURCES_ROW_PATTERN: RegExp =
  /^\| [^|]+ \| `([\w.]+)` \| `(\w+)` \/ `(\w+)` \| `(\w+)` \/ `(\w+)` \|/gm;

const REPOSITORY_LINK_PATTERN: RegExp =
  /https:\/\/github\.com\/OneUptime\/oneuptime\/(?:tree|blob)\/[\w.-]+\/([^\s)#]+)/g;

/*
 * Resources that the table leaves out: those of the debug sidecar and of the
 * benchmark's runs, which are not there in an agent that just runs.
 */
const NOT_IN_THE_TABLE: Array<string> = [
  "debug.resources",
  "compliance.nodeBenchmark.resources",
];

type Amounts = { cpu: string; memory: string };

// The resources of every component in `values`, by the key that sets them.
const resourcesIn: (
  values: unknown,
  prefix?: string,
) => Record<string, string> = (
  values: unknown,
  prefix: string = "",
): Record<string, string> => {
  let found: Record<string, string> = {};
  if (typeof values !== "object" || values === null) {
    return found;
  }
  for (const [key, value] of Object.entries(values)) {
    if (key === "resources") {
      const { requests, limits } = value as {
        requests: Amounts;
        limits: Amounts;
      };
      found[`${prefix}${key}`] =
        `${requests.cpu} ${requests.memory}, ${limits.cpu} ${limits.memory}`;
    } else {
      found = { ...found, ...resourcesIn(value, `${prefix}${key}.`) };
    }
  }
  return found;
};

describe("the README of the kubernetes-agent chart", () => {
  it("gives the CPU and memory that the chart installs with", () => {
    const told: Record<string, string> = {};
    for (const row of README.matchAll(RESOURCES_ROW_PATTERN)) {
      const [, key, cpu, memory, mostCpu, mostMemory] = row;
      told[key!] = `${cpu} ${memory}, ${mostCpu} ${mostMemory}`;
    }

    const installed: Record<string, string> = resourcesIn(VALUES);
    for (const key of NOT_IN_THE_TABLE) {
      expect(Object.keys(installed)).toContain(key);
      delete installed[key];
    }

    expect(told).toEqual(installed);
  });

  it("links to folders and files that are there", () => {
    const linked: Array<string> = Array.from(
      README.matchAll(REPOSITORY_LINK_PATTERN),
      (link: RegExpMatchArray): string => {
        return link[1]!;
      },
    );

    expect(linked).not.toEqual([]);
    expect(
      linked.filter((target: string): boolean => {
        return !fs.existsSync(path.join(REPO_ROOT, target));
      }),
    ).toEqual([]);
  });
});
