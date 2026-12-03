import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Every file in Common/UI's Images and Fonts folders is one the product
 * uses (#12422).
 *
 * The App's image copies all of packages/Common (packages/App/Dockerfile.tpl),
 * and so do the Nginx, Runner and E2E images. A file there that nothing uses
 * is in each of those images, in every pull of one and in every docker
 * build's context. These folders held 85 such files, 11.7 MB: the icon
 * fonts of boxicons, dripicons, Font Awesome and Material Design Icons, in
 * up to five formats each, that no stylesheet loaded; and stock
 * backgrounds, photos, avatars and flags, and copies of the logo files the
 * website keeps (packages/Home/Static/img).
 *
 * A file is used when the product's code, a view, a stylesheet or a
 * Dockerfile names it:
 *  - by a path from the file that names it: an import such as
 *    "../../Images/users/blank-profile.svg", or a stylesheet's url(); or
 *  - by a path through Common/UI: an import from another package
 *    ("Common/UI/Images/..."), server code that reads the file in the App's
 *    image ("/usr/src/Common/UI/Images/..."), or a file made from it
 *    ("packages/Common/UI/Images/logo-sm.svg", the source of the Android
 *    agent's launcher icon).
 * A path built at run time names no file: name each file whole. A test that
 * names a file does not make it used.
 */

const COMMON: string = path.resolve(__dirname, "..", "..");
const PACKAGES: string = path.resolve(COMMON, "..");
const REPOSITORY: string = path.resolve(PACKAGES, "..");
const UI: string = path.join(COMMON, "UI");

// The folders held to it, at any depth.
const ASSET_FOLDERS: ReadonlyArray<string> = [
  path.join(UI, "Images"),
  path.join(UI, "Fonts"),
];

/*
 * Where the product's code is: Common, the App, the website and the agents,
 * and the Enterprise Edition where it is checked out (the Common Test job
 * removes ee/, so a file only ee/ names fails there).
 */
const SOURCE_ROOTS: ReadonlyArray<string> = [
  COMMON,
  path.join(PACKAGES, "App"),
  path.join(PACKAGES, "Home"),
  path.join(REPOSITORY, "agents"),
  path.join(REPOSITORY, "ee"),
];

// Code, views, stylesheets, Dockerfiles and the agents' resources.
const SOURCE_FILE: RegExp =
  /(\.(ts|tsx|js|jsx|cjs|mjs|ejs|html|css|scss|xml|tpl)|^Dockerfile[^/]*)$/;
const TEST_FILE: RegExp = /\.(test|spec)\.[cm]?[jt]sx?$/;

// Builds, installed packages, the tests and the words of each language.
const SKIPPED_FOLDERS: ReadonlySet<string> = new Set<string>([
  "node_modules",
  "build",
  "dist",
  "coverage",
  "Tests",
  "__mocks__",
  "Locales",
  "i18n",
]);

// A path that runs through an Images or a Fonts folder, as a source writes it.
const NAMED_PATH: RegExp = /[\w@~./-]*\b(?:Images|Fonts)\/[\w@./-]*\w/g;
const THROUGH_UI: string = "Common/UI/";

type FilesUnderFunction = (
  folder: string,
  take: (name: string) => boolean,
) => Array<string>;

const filesUnder: FilesUnderFunction = (
  folder: string,
  take: (name: string) => boolean,
): Array<string> => {
  const files: Array<string> = [];

  if (!fs.existsSync(folder)) {
    return files;
  }

  for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
    const file: string = path.join(folder, entry.name);

    if (entry.isDirectory()) {
      if (
        !entry.name.startsWith(".") &&
        !SKIPPED_FOLDERS.has(entry.name) &&
        !ASSET_FOLDERS.includes(file)
      ) {
        files.push(...filesUnder(file, take));
      }
    } else if (entry.isFile() && take(entry.name)) {
      files.push(file);
    }
  }

  return files;
};

// The paths through an Images or a Fonts folder a source names.
const namedPaths: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  return [...text.matchAll(NAMED_PATH)].map(
    (match: RegExpMatchArray): string => {
      return match[0];
    },
  );
};

/*
 * The file a path names: from the folder of the source that names it when
 * it starts "./" or "../"; through Common/UI when it has "Common/UI/" in it;
 * none otherwise (another package's Images folder, say).
 */
const resolveNamedPath: (source: string, named: string) => string | null = (
  source: string,
  named: string,
): string | null => {
  if (named.startsWith("./") || named.startsWith("../")) {
    return path.resolve(path.dirname(source), named);
  }

  const at: number = named.lastIndexOf(THROUGH_UI);

  if (at === -1) {
    return null;
  }

  return path.join(UI, ...named.slice(at + THROUGH_UI.length).split("/"));
};

const relative: (file: string) => string = (file: string): string => {
  return path.relative(REPOSITORY, file).split(path.sep).join("/");
};

const ASSETS: Array<string> = ASSET_FOLDERS.flatMap((folder: string) => {
  return filesUnder(folder, (): boolean => {
    return true;
  });
});

// Each asset the product names, and the sources that name it.
const NAMED_BY: Map<string, Array<string>> = new Map<string, Array<string>>();

for (const root of SOURCE_ROOTS) {
  const sources: Array<string> = filesUnder(root, (name: string): boolean => {
    return SOURCE_FILE.test(name) && !TEST_FILE.test(name);
  });

  for (const source of sources) {
    const text: string = fs.readFileSync(source, "utf8");

    if (!text.includes("Images/") && !text.includes("Fonts/")) {
      continue;
    }

    for (const named of namedPaths(text)) {
      const file: string | null = resolveNamedPath(source, named);

      if (file && ASSETS.includes(file)) {
        const names: Array<string> = NAMED_BY.get(file) || [];

        if (!names.includes(relative(source))) {
          names.push(relative(source));
        }

        NAMED_BY.set(file, names);
      }
    }
  }
}

describe("Common/UI's images and fonts", () => {
  test("each is a file the product's code, views or stylesheets name (#12422)", () => {
    const unused: Array<string> = ASSETS.filter((file: string): boolean => {
      return !NAMED_BY.has(file);
    }).map(relative);

    expect(unused).toEqual([]);
  });

  test("finds each way the product names one", () => {
    const namedBy: (file: string) => Array<string> = (
      file: string,
    ): Array<string> => {
      return NAMED_BY.get(path.join(REPOSITORY, file)) || [];
    };

    // A relative import, an import from another package, and server code.
    expect(
      namedBy("packages/Common/UI/Images/users/blank-profile.svg"),
    ).toEqual(
      expect.arrayContaining([
        "packages/Common/UI/Components/Feed/FeedItem.tsx",
        "packages/App/FeatureSet/Dashboard/src/Components/User/User.tsx",
        "packages/Common/Server/API/UserAPI.ts",
      ]),
    );
    expect(
      namedBy("packages/Common/UI/Images/favicon/status-green.png"),
    ).toEqual(["packages/Common/Server/API/StatusPageAPI.ts"]);
    // A file made from it.
    expect(namedBy("packages/Common/UI/Images/logo-sm.svg")).toEqual([
      "agents/AndroidAgent/app/src/main/res/drawable/ic_launcher_foreground.xml",
    ]);
    // Not by its tests, which name it too.
    expect(
      namedBy("packages/Common/UI/Images/users/blank-profile.svg").filter(
        (source: string): boolean => {
          return source.includes("/Tests/") || TEST_FILE.test(source);
        },
      ),
    ).toEqual([]);
  });

  test("reads a path whole, wherever a source writes it", () => {
    expect(
      namedPaths(
        [
          'import Picture from "../../Images/users/blank-profile.svg";',
          'const path: string = "/usr/src/Common/UI/Images/favicon/status-green.png";',
          "<!-- OneUptime's logo (packages/Common/UI/Images/logo-sm.svg), centered. -->",
          'src: url("../Fonts/icons.woff2?v=1") format("woff2");',
          "background: url(../Images/bg-1.jpg);",
        ].join("\n"),
      ),
    ).toEqual([
      "../../Images/users/blank-profile.svg",
      "/usr/src/Common/UI/Images/favicon/status-green.png",
      "packages/Common/UI/Images/logo-sm.svg",
      "../Fonts/icons.woff2",
      "../Images/bg-1.jpg",
    ]);
    // A path built at run time names its folder, not a file.
    expect(namedPaths("`Common/UI/Images/flags/${country}.jpg`")).toEqual([
      "Common/UI/Images/flags",
    ]);
  });

  test("resolves a path from the source that names it, or through Common/UI", () => {
    const feedItem: string = path.join(
      UI,
      "Components",
      "Feed",
      "FeedItem.tsx",
    );

    expect(
      resolveNamedPath(feedItem, "../../Images/users/blank-profile.svg"),
    ).toBe(path.join(UI, "Images", "users", "blank-profile.svg"));
    expect(
      resolveNamedPath(
        path.join(PACKAGES, "App", "FeatureSet", "Dashboard", "src", "x.tsx"),
        "Common/UI/Images/users/blank-profile.svg",
      ),
    ).toBe(path.join(UI, "Images", "users", "blank-profile.svg"));
    expect(
      resolveNamedPath(feedItem, "/usr/src/Common/UI/Fonts/icons.woff2"),
    ).toBe(path.join(UI, "Fonts", "icons.woff2"));
    // Another folder named Images is not Common/UI's.
    expect(
      resolveNamedPath(
        path.join(COMMON, "Server", "API", "MicrosoftTeamsAPI.ts"),
        "../Images/MicrosoftTeams/color.png",
      ),
    ).toBe(
      path.join(COMMON, "Server", "Images", "MicrosoftTeams", "color.png"),
    );
    expect(resolveNamedPath(feedItem, "img/Images/logo.svg")).toBeNull();
  });
});
