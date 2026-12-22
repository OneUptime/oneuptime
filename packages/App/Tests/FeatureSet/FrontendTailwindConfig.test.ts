import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";
import vm from "vm";

/*
 * Each frontend's Tailwind config is written twice (#12407): in its
 * tailwind.config.js, which its build compiles the stylesheet it links with
 * (Common/UI/esbuild-tailwind.js), and in its index.ejs, for the runtime a
 * page loads where nothing was built, where the stylesheet does not load or
 * where a status page's own code is served (Common/Server/Views/Partials/
 * TailwindStylesheet.ejs). A page must look the same either way, so the two
 * must say the same - and the build must use the file.
 */

const FEATURE_SETS: string = path.resolve(__dirname, "../../FeatureSet");

const FRONTENDS: Array<string> = [
  "Accounts",
  "AdminDashboard",
  "Dashboard",
  "PublicDashboard",
  "StatusPage",
];

// What the page's own script sets tailwind.config to, run as the page runs it.
const configInView: (frontend: string) => unknown = (
  frontend: string,
): unknown => {
  const view: string = fs.readFileSync(
    path.join(FEATURE_SETS, frontend, "views", "index.ejs"),
    "utf8",
  );
  const scripts: Array<RegExpMatchArray> = Array.from(
    view.matchAll(
      /<script id="oneuptime-tailwind-config">([\s\S]*?)<\/script>/g,
    ),
  );

  expect(scripts).toHaveLength(1);

  const tailwind: { config?: unknown } = {};

  vm.runInNewContext(scripts[0]![1]!, {
    window: { tailwind: tailwind },
    tailwind: tailwind,
  });

  // Out of the script's realm, as plain data.
  return JSON.parse(JSON.stringify(tailwind.config));
};

const configFile: (frontend: string) => string = (frontend: string): string => {
  return path.join(FEATURE_SETS, frontend, "tailwind.config.js");
};

describe.each(FRONTENDS)("%s's Tailwind config", (frontend: string) => {
  it("is the same in its tailwind.config.js and in its index.ejs", () => {
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    const built: unknown = require(configFile(frontend));

    expect(JSON.parse(JSON.stringify(built))).toEqual(configInView(frontend));
  });

  it("is the one its build compiles the stylesheet with, from its views too", () => {
    const esbuildConfig: string = fs.readFileSync(
      path.join(FEATURE_SETS, frontend, "esbuild.config.js"),
      "utf8",
    );

    expect(esbuildConfig).toContain('config: require("./tailwind.config.js")');
    expect(esbuildConfig).toContain('views: [path.join(__dirname, "views")]');
    // Both the build and the watch.
    expect(esbuildConfig).toMatch(/\bwatch\(config, "[^"]+", options\)/);
    expect(esbuildConfig).toMatch(/\bbuild\(config, "[^"]+", options\)/);
  });

  it("keeps dark mode as the page set it: by class where the app switches it, by the device on a status page", () => {
    const config: { darkMode?: unknown } = configInView(frontend) as {
      darkMode?: unknown;
    };

    expect(config.darkMode).toBe(
      frontend === "StatusPage" ? undefined : "class",
    );
  });
});
