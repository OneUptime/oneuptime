import { afterAll, describe, expect, jest, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import moment from "moment-timezone";
import os from "os";
import path from "path";
import zlib from "zlib";
import Timezone from "../../Types/Timezone";
import { LEGACY_TIMEZONE_NAMES } from "../../Types/TimezoneAlias";

/*
 * A BROWSER LOADS MOMENT-TIMEZONE'S DATA FROM 1970 ON (#12417).
 *
 * moment-timezone loads the whole IANA database when it is imported: every
 * zone's history from its first local mean time, and its changes to 2499.
 * Every page of every frontend loaded it before its first render - 726 KB
 * of JSON, 23 KB of brotli - though no time OneUptime shows is before 1970.
 * A browser build (Common/UI/esbuild-config.js) now answers
 * "moment-timezone" with the package's data-less core and its database from
 * 1970 to 2100, filtered by the package's own filterLinkPack
 * (Common/UI/esbuild-timezone-data.js). The server loads the whole package.
 *
 * What a browser reads must not change: each name of the whole database -
 * zone or link, GMT as well as Europe/Kyiv - is still a zone, with the
 * offsets and abbreviations of the whole database from 1970 to 2100.
 */

interface PackedTimezoneData {
  version: string;
  zones: Array<string>;
  links: Array<string>;
  countries: Array<string>;
}

interface TimezoneDataModule {
  TIMEZONE_DATA_FROM_YEAR: number;
  TIMEZONE_DATA_TO_YEAR: number;
  TIMEZONE_DATA_MODULE: string;
  TIMEZONE_DATA_NAMESPACE: string;
  filteredTimezoneData: (packageFolder: string) => PackedTimezoneData;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const TimezoneData: TimezoneDataModule = require(
  path.resolve(__dirname, "..", "..", "UI", "esbuild-timezone-data.js"),
) as TimezoneDataModule;

const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");
const COMMON_ROOT: string = path.join(REPOSITORY_ROOT, "packages", "Common");
const COMMON_MODULES: string = path.join(COMMON_ROOT, "node_modules");
const PACKAGE_FOLDER: string = path.join(COMMON_MODULES, "moment-timezone");
const ESBUILD_CONFIG: string = path.join(
  COMMON_ROOT,
  "UI",
  "esbuild-config.js",
);

const WHOLE: PackedTimezoneData = JSON.parse(
  fs.readFileSync(
    path.join(PACKAGE_FOLDER, "data", "packed", "latest.json"),
    "utf8",
  ),
) as PackedTimezoneData;
const FILTERED: PackedTimezoneData =
  TimezoneData.filteredTimezoneData(PACKAGE_FOLDER);

const FROM: number = Date.UTC(1970, 0, 1);
const TO: number = Date.UTC(2100, 0, 1);

/*
 * moment-timezone as a browser build loads it: the package's core, on a
 * moment of its own, given the filtered data alone. The moment imported
 * above is the server's: the whole package.
 */
const browserMoment: typeof moment = ((): typeof moment => {
  const holder: { loaded: typeof moment | null } = { loaded: null };

  jest.isolateModules(() => {
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    holder.loaded = require(
      path.join(PACKAGE_FOLDER, "moment-timezone.js"),
    ) as typeof moment;
  });

  holder.loaded!.tz.load(FILTERED);

  return holder.loaded!;
})();

// What a zone reads at each instant: its offset and its abbreviation.
const readings: (
  zone: moment.MomentZone,
  instants: Array<number>,
) => Array<string> = (
  zone: moment.MomentZone,
  instants: Array<number>,
): Array<string> => {
  return instants.map((instant: number): string => {
    return `${new Date(instant).toISOString()} ${zone.utcOffset(instant)} ${zone.abbr(instant)}`;
  });
};

/*
 * The instants a zone is read at: either side of each of its changes from
 * 1970 to 2100 in the whole database, and the first of January and of July
 * of each year.
 */
const instantsOf: (zone: moment.MomentZone) => Array<number> = (
  zone: moment.MomentZone,
): Array<number> => {
  const instants: Array<number> = [];

  for (const until of zone.untils) {
    if (Number.isFinite(until) && until > FROM && until < TO) {
      instants.push(until - 1, until);
    }
  }

  for (let year: number = 1970; year < 2100; year++) {
    instants.push(Date.UTC(year, 0, 1), Date.UTC(year, 6, 1));
  }

  return instants.sort((a: number, b: number): number => {
    return a - b;
  });
};

const temporaryRoots: Array<string> = [];

afterAll(() => {
  for (const root of temporaryRoots) {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

describe("the time zone data a browser build loads", () => {
  test("is the installed package's database, from 1970 to 2100", () => {
    expect(TimezoneData.TIMEZONE_DATA_FROM_YEAR).toBe(1970);
    expect(TimezoneData.TIMEZONE_DATA_TO_YEAR).toBe(2100);
    expect(FILTERED.version).toBe(WHOLE.version);
    expect(browserMoment.tz.dataVersion).toBe(moment.tz.dataVersion);
    // Each country's zones too: zonesForCountry reads them.
    expect(FILTERED.countries).toEqual(WHOLE.countries);
  });

  test("answers to every name of the whole database, each a zone", () => {
    expect(browserMoment.tz.names()).toEqual(moment.tz.names());

    for (const name of moment.tz.names()) {
      expect([name, browserMoment.tz.zone(name)?.name]).toEqual([name, name]);
    }
  });

  /*
   * filterLinkPack links Etc/GMT-0 to Africa/Abidjan, both GMT all year
   * since 1970; the links that named Etc/GMT-0 as their zone would then
   * name a link, which moment-timezone does not follow.
   */
  test("answers to GMT and the names linked to it, which filterLinkPack alone would leave without a zone", () => {
    const instant: number = Date.UTC(2026, 11, 3);

    for (const name of [
      "GMT",
      "Etc/GMT",
      "Etc/GMT-0",
      "Etc/GMT+0",
      "Etc/GMT0",
      "Etc/Greenwich",
      "GMT+0",
      "GMT-0",
      "GMT0",
      "Greenwich",
    ]) {
      const zone: moment.MomentZone | null = browserMoment.tz.zone(name);

      expect([name, zone?.utcOffset(instant), zone?.abbr(instant)]).toEqual([
        name,
        0,
        "GMT",
      ]);
    }

    // Each link names a zone of the data.
    const zones: Set<string> = new Set(
      FILTERED.zones.map((zone: string): string => {
        return zone.split("|")[0]!;
      }),
    );

    for (const link of FILTERED.links) {
      expect([link, zones.has(link.split("|")[0]!)]).toEqual([link, true]);
    }
  });

  test("reads each name's offset and abbreviation from 1970 to 2100 as the whole database does", () => {
    const differing: Array<string> = [];

    for (const name of moment.tz.names()) {
      const whole: moment.MomentZone = moment.tz.zone(name)!;
      const browser: moment.MomentZone | null = browserMoment.tz.zone(name);
      const instants: Array<number> = instantsOf(whole);

      if (
        !browser ||
        readings(browser, instants).join("\n") !==
          readings(whole, instants).join("\n")
      ) {
        differing.push(name);
      }
    }

    expect(differing).toEqual([]);
  });

  test("answers to every name OneUptime lists that the whole database answers to, and reads each legacy name as the name it stands for", () => {
    const listed: Array<string> = Object.values(Timezone);

    for (const name of listed) {
      // US/Pacific-New, gone from tzdata, is no zone in either (TimezoneAlias reads it as Los Angeles).
      expect([name, browserMoment.tz.zone(name) === null]).toEqual([
        name,
        moment.tz.zone(name) === null,
      ]);
    }

    expect(
      listed.filter((name: string): boolean => {
        return browserMoment.tz.zone(name) !== null;
      }).length,
    ).toBeGreaterThan(590);

    // Each pair's clocks agree from 1970 on (TimezoneAlias.test.ts checks them in the whole database).
    for (const [legacy, current] of Object.entries(LEGACY_TIMEZONE_NAMES)) {
      const legacyZone: moment.MomentZone | null =
        browserMoment.tz.zone(legacy);

      if (!legacyZone) {
        continue;
      }

      const instants: Array<number> = instantsOf(legacyZone);

      expect([legacy, readings(legacyZone, instants)]).toEqual([
        legacy,
        readings(browserMoment.tz.zone(current!)!, instants),
      ]);
    }
  });

  test("reads the hours the time zone suites pin: British Columbia on UTC-7 all year from November 2026, Kyiv by either spelling", () => {
    const at: (iso: string, zone: string) => string = (
      iso: string,
      zone: string,
    ): string => {
      return browserMoment.tz(iso, zone).format("YYYY-MM-DD HH:mm Z z");
    };

    expect(at("2026-11-20T12:00:00Z", "America/Vancouver")).toBe(
      "2026-11-20 05:00 -07:00 MST",
    );
    expect(at("2027-07-01T12:00:00Z", "America/Vancouver")).toBe(
      "2027-07-01 05:00 -07:00 MST",
    );
    expect(at("2026-07-01T12:00:00Z", "Europe/Kyiv")).toBe(
      "2026-07-01 15:00 +03:00 EEST",
    );
    expect(at("2026-07-01T12:00:00Z", "Europe/Kiev")).toBe(
      "2026-07-01 15:00 +03:00 EEST",
    );
    expect(at("2026-11-20T12:00:00Z", "America/Havana")).toBe(
      moment
        .tz("2026-11-20T12:00:00Z", "America/Havana")
        .format("YYYY-MM-DD HH:mm Z z"),
    );
  });

  test("leaves out what no time OneUptime shows reads: under a third of the whole as written, and less compressed", () => {
    const text: (data: PackedTimezoneData) => Buffer = (
      data: PackedTimezoneData,
    ): Buffer => {
      return Buffer.from(JSON.stringify(data));
    };
    const whole: Buffer = text(WHOLE);
    const filtered: Buffer = text(FILTERED);

    expect(filtered.length).toBeLessThan(whole.length / 3);
    expect(zlib.brotliCompressSync(filtered).length).toBeLessThan(
      zlib.brotliCompressSync(whole).length * 0.7,
    );
    expect(zlib.gzipSync(filtered, { level: 9 }).length).toBeLessThan(
      zlib.gzipSync(whole, { level: 9 }).length * 0.6,
    );
  });

  test("is not the server's: before 1970 the server reads the whole history", () => {
    const instant: number = Date.UTC(1900, 0, 1);

    expect(moment.tz.zone("Africa/Abidjan")!.abbr(instant)).toBe("LMT");
    expect(browserMoment.tz.zone("Africa/Abidjan")!.abbr(instant)).toBe("GMT");
  });
});

interface BuiltPage {
  inputs: Array<string>;
  read: Record<string, string | number | null>;
  error: string;
}

/*
 * A browser build of a page that reads dates as the frontends do, with the
 * shared esbuild config, run: what it bundled from moment-timezone, and
 * what it read.
 */
function buildPage(): BuiltPage {
  const root: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-timezone-data-"),
  );
  temporaryRoots.push(root);
  fs.symlinkSync(COMMON_MODULES, path.join(root, "node_modules"), "dir");

  const entry: string = path.join(root, "Entry.ts");

  fs.writeFileSync(
    entry,
    `
      import moment from "moment-timezone";

      const at = (iso: string, zone: string): string => {
        return moment.tz(iso, zone).format("YYYY-MM-DD HH:mm Z z");
      };

      (globalThis as any).timezoneFixture = {
        version: moment.tz.dataVersion,
        names: moment.tz.names().length,
        gmt: at("2026-12-03T12:00:00Z", "GMT"),
        vancouver: at("2026-11-20T12:00:00Z", "America/Vancouver"),
        kyiv: at("2026-07-01T12:00:00Z", "Europe/Kiev"),
      };
    `,
  );

  const script: string = `
    const configModule = require(${JSON.stringify(ESBUILD_CONFIG)});
    const esbuild = require(require.resolve("esbuild", {
      paths: [${JSON.stringify(COMMON_MODULES)}],
    }));
    const config = configModule.createConfig({
      serviceName: "Dashboard",
      publicPath: "/dashboard/dist/",
      entryPoint: ${JSON.stringify(entry)},
    });
    config.write = false;
    config.splitting = false;
    config.format = "cjs";
    config.sourcemap = false;
    config.metafile = true;
    config.logLevel = "silent";

    esbuild.build(config).then((result) => {
      const output = result.outputFiles[0].text;
      new Function("require", "module", "exports", output)(require, { exports: {} }, {});
      console.log(JSON.stringify({
        inputs: Object.keys(result.metafile.inputs),
        read: globalThis.timezoneFixture,
        error: "",
      }));
    }).catch((error) => {
      console.log(JSON.stringify({ inputs: [], read: {}, error: String(error) }));
    });
  `;

  return JSON.parse(
    childProcess.execFileSync(process.execPath, ["-e", script], {
      cwd: REPOSITORY_ROOT,
      env: { ...process.env, NODE_ENV: "production" },
      encoding: "utf8",
      timeout: 120000,
      maxBuffer: 16 * 1024 * 1024,
    }),
  ) as BuiltPage;
}

describe("a browser build of the shared esbuild config", () => {
  test("bundles moment-timezone's core and the data from 1970 on, never its whole database", () => {
    const built: BuiltPage = buildPage();

    expect(built.error).toBe("");
    expect(built.inputs).toContain(
      `${TimezoneData.TIMEZONE_DATA_NAMESPACE}:${TimezoneData.TIMEZONE_DATA_MODULE}`,
    );
    expect(
      built.inputs.filter((input: string): boolean => {
        return input.includes("node_modules/moment-timezone/");
      }),
    ).toEqual([
      expect.stringMatching(
        /node_modules\/moment-timezone\/moment-timezone\.js$/,
      ),
    ]);
    expect(built.read).toEqual({
      version: moment.tz.dataVersion,
      names: moment.tz.names().length,
      gmt: "2026-12-03 12:00 +00:00 GMT",
      vancouver: "2026-11-20 05:00 -07:00 MST",
      kyiv: "2026-07-01 15:00 +03:00 EEST",
    });
  });
});
