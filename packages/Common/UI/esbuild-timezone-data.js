/*
 * Moment Timezone's data from 1970 on, for a browser (#12417).
 *
 * The frontends work every date out with moment-timezone, whose package
 * loads the whole IANA time zone database when it is imported
 * (data/packed/latest.json): every zone's history from its first local mean
 * time, and its changes to 2499 - 726 KB of JSON, 23 KB of brotli, in the
 * first load of every page of every frontend. The times OneUptime shows are
 * of what it monitors, records and schedules, none of them before 1970. A
 * browser build loads the package's data-less core (moment-timezone.js)
 * with the same database from TIMEZONE_DATA_FROM_YEAR to
 * TIMEZONE_DATA_TO_YEAR, filtered by the package's own filterLinkPack
 * (moment-timezone-utils.js): 208 KB of JSON, 14 KB of brotli. Zones that
 * differ only before 1970 become links of one another, so each name of the
 * whole database - zone or link - is still a zone, with the same offsets
 * and abbreviations through those years.
 *
 * The data is filtered while the bundle is built, from the package
 * installed, so a browser reads the tzdata release the server reads; the
 * server loads the whole package as before.
 */
const fs = require("fs");
const path = require("path");

/*
 * The years a browser build keeps: from 1970, before anything OneUptime
 * shows, to 2100, long past anything it schedules. A fixed year, so a build
 * of one commit is the same whenever it runs.
 */
const TIMEZONE_DATA_FROM_YEAR = 1970;
const TIMEZONE_DATA_TO_YEAR = 2100;

// The bare import a browser build answers with the filtered data.
const MOMENT_TIMEZONE = "moment-timezone";

/*
 * Where the module that loads it lives in the build: a namespace of its
 * own, and a name with no node_modules in it, so the frontends' single-copy
 * check (esbuild-single-copy.js) never reads it as a second install of the
 * package.
 */
const TIMEZONE_DATA_NAMESPACE = "oneuptime-timezone-data";
const TIMEZONE_DATA_MODULE = `moment-timezone-${TIMEZONE_DATA_FROM_YEAR}-${TIMEZONE_DATA_TO_YEAR}`;

// The filtered data of each install, read once.
const filteredByInstall = new Map();

/*
 * The data with each link naming a zone. filterLinkPack links a zone that
 * now agrees with another to it - Etc/GMT-0 to Africa/Abidjan, both GMT
 * all year since 1970 - and the links that named it as their zone (GMT,
 * Etc/GMT, Greenwich, ...) then name a link, which moment-timezone does not
 * follow: those names would answer to no zone. Each group of names links
 * to the one zone among them; a group with none, or with two, fails the
 * build, as it would lose names or give one two clocks.
 */
function linkEachNameToItsZone(data) {
  const zones = new Set(
    data.zones.map((zone) => {
      return zone.split("|")[0];
    }),
  );
  const linked = new Map();
  const connect = (name, other) => {
    if (!linked.has(name)) {
      linked.set(name, new Set());
    }

    linked.get(name).add(other);
  };

  for (const link of data.links) {
    const [name, other] = link.split("|");

    connect(name, other);
    connect(other, name);
  }

  const links = [];
  const grouped = new Set();

  for (const start of linked.keys()) {
    if (grouped.has(start)) {
      continue;
    }

    const group = [];
    const waiting = [start];

    grouped.add(start);

    while (waiting.length > 0) {
      const name = waiting.pop();

      group.push(name);

      for (const other of linked.get(name)) {
        if (!grouped.has(other)) {
          grouped.add(other);
          waiting.push(other);
        }
      }
    }

    const zonesOfGroup = group.filter((name) => {
      return zones.has(name);
    });

    if (zonesOfGroup.length !== 1) {
      throw new Error(
        `moment-timezone's data links ${group.sort().join(", ")} to ${zonesOfGroup.length} zones, where each name needs one: see esbuild-timezone-data.js.`,
      );
    }

    for (const name of group) {
      if (name !== zonesOfGroup[0]) {
        links.push(`${zonesOfGroup[0]}|${name}`);
      }
    }
  }

  return { ...data, links: links.sort() };
}

/*
 * The time zone database of the moment-timezone installed in packageFolder,
 * from TIMEZONE_DATA_FROM_YEAR to TIMEZONE_DATA_TO_YEAR, packed as the
 * package packs it: its zones unpacked, cut to those years and linked where
 * they now agree by filterLinkPack, and packed again.
 */
function filteredTimezoneData(packageFolder) {
  if (!filteredByInstall.has(packageFolder)) {
    const latest = JSON.parse(
      fs.readFileSync(
        path.join(packageFolder, "data", "packed", "latest.json"),
        "utf8",
      ),
    );
    // The package's utilities, on the package's own moment, in the build's process.
    const moment = require(
      path.join(packageFolder, "moment-timezone-utils.js"),
    );

    filteredByInstall.set(
      packageFolder,
      linkEachNameToItsZone(
        moment.tz.filterLinkPack(
          {
            version: latest.version,
            zones: latest.zones.map((zone) => {
              return moment.tz.unpack(zone);
            }),
            links: latest.links || [],
            countries: (latest.countries || []).map((country) => {
              const [name, zones] = country.split("|");

              return { name, zones: zones ? zones.split(" ") : [] };
            }),
          },
          TIMEZONE_DATA_FROM_YEAR,
          TIMEZONE_DATA_TO_YEAR,
        ),
      ),
    );
  }

  return filteredByInstall.get(packageFolder);
}

/*
 * Answers a bare "moment-timezone" with a module that loads the package's
 * core, from the install the import would have reached (Common's copy, or
 * the frontend's own: esbuild-single-copy.js), and the filtered data of that
 * install. An import of a file inside the package is left as it is.
 */
function createTimezoneDataPlugin() {
  return {
    name: "oneuptime-timezone-data",
    setup(build) {
      // The module that loads each core found, by the core's path, and back.
      const nameByCore = new Map();
      const coreByName = new Map();

      build.onResolve({ filter: /^moment-timezone$/ }, async (args) => {
        if (!args.resolveDir) {
          return undefined;
        }

        const core = await build.resolve(
          `${MOMENT_TIMEZONE}/moment-timezone.js`,
          {
            kind: args.kind,
            importer: args.importer,
            namespace: "file",
            resolveDir: args.resolveDir,
            with: args.with,
          },
        );

        if (core.errors.length > 0 || core.external || !core.path) {
          return undefined;
        }

        if (!nameByCore.has(core.path)) {
          const name =
            nameByCore.size === 0
              ? TIMEZONE_DATA_MODULE
              : `${TIMEZONE_DATA_MODULE}-${nameByCore.size + 1}`;

          nameByCore.set(core.path, name);
          coreByName.set(name, core.path);
        }

        return {
          path: nameByCore.get(core.path),
          namespace: TIMEZONE_DATA_NAMESPACE,
        };
      });

      build.onLoad(
        { filter: /.*/, namespace: TIMEZONE_DATA_NAMESPACE },
        (args) => {
          const core = coreByName.get(args.path);
          const packageFolder = path.dirname(core);

          return {
            contents: [
              `var moment = (module.exports = require(${JSON.stringify(core)}));`,
              `moment.tz.load(${JSON.stringify(filteredTimezoneData(packageFolder))});`,
              "",
            ].join("\n"),
            loader: "js",
            resolveDir: packageFolder,
          };
        },
      );
    },
  };
}

module.exports = {
  TIMEZONE_DATA_FROM_YEAR,
  TIMEZONE_DATA_MODULE,
  TIMEZONE_DATA_NAMESPACE,
  TIMEZONE_DATA_TO_YEAR,
  createTimezoneDataPlugin,
  filteredTimezoneData,
};
