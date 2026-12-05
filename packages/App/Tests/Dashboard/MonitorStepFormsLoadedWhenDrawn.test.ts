import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A MONITOR'S STEP DOWNLOADS THE FORM IT DRAWS, NOT EVERY TYPE'S (#12633).
 *
 * MonitorStep draws the form of the monitor's type, and imported all 27
 * statically. The infrastructure monitors' forms bring their setup guides
 * and, with the dialog that adds a cluster or a host, every type's alert
 * templates. So a monitor's Criteria page, Create, Monitor templates and a
 * template's page each downloaded every one of them to draw one: about 380
 * to 545 KB more, as a browser is sent it.
 *
 * Those forms are each loaded the first time a step of their type is
 * drawn (LazyMonitorStepForms). The others stay in the page: measured on a
 * production build, each of them loaded on its own was a split point that
 * cut the files every page loads into one to five more (the Logs form: the
 * monitors' list's and every telemetry page's into three more). With all
 * 27 loaded on their own, every page's first load was about 9.5 KB
 * heavier. Common/Tests/App/Dashboard/MonitorStepFormsLoadWhenDrawn.test.tsx
 * draws them; Common/Tests/UI/MonitorStepFormsFirstLoadBuild.test.ts builds
 * the step and reads what its first load holds.
 *
 * A new type's form fails the first case below until it is named in one
 * of the two lists: measure it before it goes in the first.
 */

const FORM_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Components",
  "Form",
  "Monitor",
);
const DASHBOARD_SRC: string = path.join(FORM_DIR, "..", "..", "..");

// Each loaded the first time a step of its type is drawn.
const LOADED_WHEN_DRAWN: ReadonlyArray<string> = [
  "CephMonitor/CephMonitorStepForm",
  "DockerMonitor/DockerMonitorStepForm",
  "DockerSwarmMonitor/DockerSwarmMonitorStepForm",
  "HostMonitor/HostMonitorStepForm",
  "IoTMonitor/IoTMonitorStepForm",
  "KubernetesMonitor/KubernetesMonitorStepForm",
  "MetricMonitor/MetricMonitorStepForm",
  "NetworkDeviceMonitor/NetworkDeviceMonitorStepForm",
  "OpenStackMonitor/OpenStackMonitorStepForm",
  "PodmanMonitor/PodmanMonitorStepForm",
  "ProxmoxMonitor/ProxmoxMonitorStepForm",
  "StorageArrayMonitor/StorageArrayMonitorStepForm",
  "VMwareMonitor/VMwareMonitorStepForm",
  "XcpNgMonitor/XcpNgMonitorStepForm",
];

// In the page with MonitorStep: each on its own made the files every page loads more.
const IN_THE_PAGE: ReadonlyArray<string> = [
  "DatabaseMonitor/DatabaseMonitorStepForm",
  "DnsMonitor/DnsMonitorStepForm",
  "DnssecMonitor/DnssecMonitorStepForm",
  "DomainMonitor/DomainMonitorStepForm",
  "ExceptionMonitor/ExceptionMonitorStepForm",
  "ExternalStatusPageMonitor/ExternalStatusPageMonitorStepForm",
  "LlmMonitor/LlmMonitorStepForm",
  "LogMonitor/LogMonitorStepFrom",
  "ProbeStatusMonitor/ProbeStatusMonitorStepForm",
  "ProfileMonitor/ProfileMonitorStepForm",
  "SecurityEventsMonitor/SecurityEventsMonitorStepForm",
  "SqlMonitor/SqlMonitorStepForm",
  "TraceMonitor/TraceMonitorStepForm",
];

// A type's form file: <Type>Monitor/<Type>MonitorStepForm.tsx (the Logs form's is ...StepFrom.tsx).
const STEP_FORM_FILE: RegExp = /^(\w+Monitor)\/\1StepF(?:orm|rom)\.tsx$/;
const SOURCE_FILE: RegExp = /\.tsx?$/;

function stripComments(raw: string): string {
  return raw.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/(^|\s)\/\/.*$/gm, " ");
}

function squash(text: string): string {
  return text.replace(/\s+/g, " ");
}

function readCode(file: string): string {
  return squash(stripComments(fs.readFileSync(file, "utf8")));
}

// The name MonitorStep draws a form by: its file's, the Logs form's spelled right.
function componentOf(module: string): string {
  return path.basename(module).replace(/StepFrom$/, "StepForm");
}

// Every .ts and .tsx file under a folder.
function sourcesUnder(folder: string): Array<string> {
  const found: Array<string> = [];

  for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
    const at: string = path.join(folder, entry.name);

    if (entry.isDirectory()) {
      found.push(...sourcesUnder(at));
    } else if (SOURCE_FILE.test(entry.name)) {
      found.push(at);
    }
  }

  return found;
}

/*
 * What a module loads: its static imports and re-exports but for a type's,
 * its import()s but for a type's (typeof import("...")), and its require()s.
 */
function loadedBy(code: string): Array<string> {
  const specifiers: Array<string> = [];

  for (const pattern of [
    /\bimport\s+(?!type\b)[^;]*?\bfrom\s*["']([^"']+)["']/g,
    /\bexport\s+(?!type\b)[^;]*?\bfrom\s*["']([^"']+)["']/g,
    /(?<!typeof\s*)\bimport\(\s*["']([^"']+)["']\s*\)/g,
    /\brequire\(\s*["']([^"']+)["']\s*\)/g,
  ]) {
    for (const match of code.matchAll(pattern)) {
      specifiers.push(match[1] as string);
    }
  }

  return specifiers;
}

const MONITOR_STEP: string = path.join(FORM_DIR, "MonitorStep.tsx");
const LAZY_FORMS: string = path.join(FORM_DIR, "LazyMonitorStepForms.tsx");
const monitorStepCode: string = readCode(MONITOR_STEP);
const lazyFormsCode: string = readCode(LAZY_FORMS);

describe("which step forms are loaded when drawn", () => {
  test("every type's step form is in one of the two lists, and in one only", () => {
    const found: Array<string> = [];

    for (const folder of fs.readdirSync(FORM_DIR, { withFileTypes: true })) {
      if (!folder.isDirectory()) {
        continue;
      }

      for (const file of fs.readdirSync(path.join(FORM_DIR, folder.name))) {
        const relative: string = `${folder.name}/${file}`;

        if (STEP_FORM_FILE.test(relative)) {
          found.push(relative.replace(SOURCE_FILE, ""));
        }
      }
    }

    expect(found.length).toBe(27);
    expect(found.sort()).toEqual([...LOADED_WHEN_DRAWN, ...IN_THE_PAGE].sort());

    for (const module of LOADED_WHEN_DRAWN) {
      expect(IN_THE_PAGE).not.toContain(module);
    }
  });

  test("the reading of a module's loads tells a type's from the module's", () => {
    expect(
      loadedBy(
        [
          'import type HostForm from "./HostMonitor/HostMonitorStepForm";',
          'type Form = typeof import("./CephMonitor/CephMonitorStepForm").default;',
          'const load = () => import("./CephMonitor/CephMonitorStepForm");',
          'import SqlMonitorStepForm from "./SqlMonitor/SqlMonitorStepForm";',
          'export { default } from "./DnsMonitor/DnsMonitorStepForm";',
        ].join("\n"),
      ),
    ).toEqual([
      "./SqlMonitor/SqlMonitorStepForm",
      "./DnsMonitor/DnsMonitorStepForm",
      "./CephMonitor/CephMonitorStepForm",
    ]);
  });
});

describe("MonitorStep.tsx", () => {
  test("imports the forms loaded when drawn from what loads them, all of them, by name", () => {
    const imported: RegExpMatchArray | null = monitorStepCode.match(
      /import \{([^}]*)\} from "\.\/LazyMonitorStepForms";/,
    );

    expect(imported).not.toBeNull();

    const names: Array<string> = imported![1]!
      .split(",")
      .map((name: string): string => {
        return name.trim();
      })
      .filter(Boolean);

    expect(names.sort()).toEqual(LOADED_WHEN_DRAWN.map(componentOf).sort());
  });

  test.each(
    LOADED_WHEN_DRAWN.map((module: string): [string] => {
      return [module];
    }),
  )("loads %s only through what loads it when drawn", (module: string) => {
    expect(loadedBy(monitorStepCode)).not.toContain(`./${module}`);
  });

  test.each(
    IN_THE_PAGE.map((module: string): [string] => {
      return [module];
    }),
  )("imports %s itself, in the page", (module: string) => {
    expect(monitorStepCode).toContain(
      `import ${componentOf(module)} from "./${module}";`,
    );
  });

  test("draws every type's form, by the name it imports it by", () => {
    for (const module of [...LOADED_WHEN_DRAWN, ...IN_THE_PAGE]) {
      expect([
        module,
        monitorStepCode.includes(`<${componentOf(module)}`),
      ]).toEqual([module, true]);
    }
  });
});

describe("LazyMonitorStepForms.tsx", () => {
  test.each(
    LOADED_WHEN_DRAWN.map((module: string): [string] => {
      return [module];
    }),
  )(
    "stands for %s: its name and props, the form loaded the first time it is drawn",
    (module: string) => {
      expect(lazyFormsCode).toContain(
        `export const ${componentOf(module)}: typeof import("./${module}").default = loadedWhenDrawn(() => { return import("./${module}"); });`,
      );
    },
  );

  test("stands for those forms and no other, and imports none of them but by import()", () => {
    const exported: Array<string> = Array.from(
      lazyFormsCode.matchAll(/export const (\w+)/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(exported.sort()).toEqual(LOADED_WHEN_DRAWN.map(componentOf).sort());

    const formsLoaded: Array<string> = loadedBy(lazyFormsCode).filter(
      (specifier: string): boolean => {
        return specifier.startsWith("./");
      },
    );

    // Each once, by the import() that loads it when drawn.
    expect(formsLoaded.sort()).toEqual(
      LOADED_WHEN_DRAWN.map((module: string): string => {
        return `./${module}`;
      }).sort(),
    );
    expect(lazyFormsCode).not.toMatch(
      /\bimport\s+\w+\s+from\s+"\.\/\w+Monitor\//,
    );
  });

  test("draws a form under a boundary of its own, the fields' skeleton in its place while it downloads", () => {
    expect(lazyFormsCode).toContain(
      "<Suspense fallback={<DetailListSkeleton fields={4} columns={1} />}> <Form {...props} /> </Suspense>",
    );
    expect(lazyFormsCode).toContain(
      "const Form: ComponentType<P> = lazy(load)",
    );
  });
});

describe("the Dashboard's other modules", () => {
  test("load none of the forms loaded when drawn, statically or with import(), but for their types", () => {
    const lazyForms: Set<string> = new Set(
      LOADED_WHEN_DRAWN.map((module: string): string => {
        return path.join(FORM_DIR, module);
      }),
    );
    const files: Array<string> = sourcesUnder(DASHBOARD_SRC);
    const loaders: Array<string> = [];

    // The reading found the Dashboard's modules, and what loads the forms among them.
    expect(files.length).toBeGreaterThan(500);
    expect(files).toContain(LAZY_FORMS);

    for (const file of files) {
      if (file === LAZY_FORMS) {
        continue;
      }

      for (const specifier of loadedBy(readCode(file))) {
        if (
          specifier.startsWith(".") &&
          lazyForms.has(
            path
              .resolve(path.dirname(file), specifier)
              .replace(SOURCE_FILE, ""),
          )
        ) {
          loaders.push(
            `${path.relative(DASHBOARD_SRC, file)} loads ${specifier}`,
          );
        }
      }
    }

    expect(loaders).toEqual([]);
  });
});
