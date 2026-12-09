import { readPage } from "./DocsContentSupport";
import { escapeRegExp } from "./DocsTranslationChecks";
import { slugifyMarkdownHeading } from "Common/Server/Types/MarkdownSlugify";
import {
  MarkdownHeading,
  readMarkdownHeadings,
} from "Common/Server/Types/MarkdownHeadings";
import { INSTALLATION_HEALTH_GUIDES } from "Common/Types/InstallationHealth/InstallationHealth";
import ReleaseChannelUtil, {
  ReleaseChannel,
  STABLE_RELEASE_LABEL,
} from "Common/Types/UpdateCheck/ReleaseChannel";
import StateMoveUtil, { StateMoveRecord } from "Common/Utils/StateMove";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Docs overhaul task 16: what the upgrade guide (installation/upgrading) says
 * about the upgrade itself, held to the code, scripts, compose file and chart
 * that do it. Each note of "Other changes in 14" has a suite of its own (the
 * *Docs suites that read UpgradingDocsNotes), the edition split has
 * EnterpriseEditionDocs and the license claims, and the translations have
 * UpgradingDocsTranslations. This one holds the rest: the procedure, the table
 * of notes for each version, the 12 → 13 cache rename, the 11 → 12 Runner
 * merge's Compose and Helm steps, and the server's words the page quotes.
 *
 * Markdown is not compiled and App tests read no React module, so screens are
 * read from their source files, and the scripts, compose file and chart from
 * the repository.
 */

const REPO_DIR: string = path.resolve(__dirname, "../../../../..");

const PAGE: string = "installation/upgrading";

const CHART: string = "HelmChart/Public/oneuptime";
const ADMIN_DASHBOARD: string = "packages/App/FeatureSet/AdminDashboard/src";
const ENTERPRISE_ADMIN_HEALTH: string = "ee/AdminDashboard/Health";
const ENTERPRISE_SERVER_HEALTH: string = "ee/Server/AdminHealth";

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const jsYaml: { load: (text: string) => unknown } = require(
  path.join(REPO_DIR, "packages", "Common", "node_modules", "js-yaml"),
);

// The pure half of the script `npm run update` merges config.env with.
const mergeEnvScript: {
  RENAMED_FROM: Record<string, string>;
  mergeEnvTemplate: (
    templateContents: string,
    envContents: string,
  ) => { contents: string; carriedOver: Array<string> };
} = require(path.join(REPO_DIR, "Scripts", "Install", "MergeEnvTemplate.js"));

// The defaults a release changed on purpose, as `npm run update` reads them (#12836).
interface ChangedDefault {
  key: string;
  oldShipped: Array<string>;
  newDefault: string;
  lastShippedIn: string;
  migrate: "auto" | "tell";
  // When it holds for config.env, an "auto" default is told and left (#13107).
  tellWhen?: unknown;
}

const changedDefaultsScript: {
  KEEP_SETTING: string;
  CHANGED_DEFAULTS: Array<ChangedDefault>;
} = require(path.join(REPO_DIR, "Scripts", "Install", "ChangedDefaults.js"));

// Where npm run rollback and npm run update link a rollback to, and how they read a backup's name (#12887).
const rollbackCheckScript: {
  ROLLING_BACK_URL: string;
  versionOfBackup: (name: string) => string | null;
} = require(path.join(REPO_DIR, "Scripts", "Install", "RollbackCheck.js"));

// The datastore images the release notes compare, and where they link to (#12892).
interface DatastoreImage {
  datastore: string;
  install: string;
}

const releaseNotesScript: {
  DATASTORE_GUIDE: string;
  DATASTORE_IMAGES: Array<DatastoreImage>;
  datastoreImagesIn: (files: {
    compose: string;
    chart: string;
  }) => Array<string | null>;
} = require(
  path.join(REPO_DIR, "Scripts", "Release", "GenerateReleaseNotes.js"),
);

// What promotes a release to the stable channel (#12895).
interface StableCandidate {
  version: string;
  publishedAt: Date;
}

const stableChannelScript: {
  STABLE_BRANCH: string;
  STABLE_IMAGE_TAG: string;
  STABLE_SOAK_DAYS: number;
  STABLE_LABEL_MARKER: string;
  hasMustDoList: (guide: string, major: number) => boolean;
  pickStableRelease: (options: {
    releases: Array<StableCandidate>;
    current: string | null;
    now: Date;
    guideAt?: (release: StableCandidate) => string | null;
  }) => { version: string | null; reason: string };
  labelNotes: (notes: string, date: string) => string;
} = require(path.join(REPO_DIR, "Scripts", "Release", "StableChannel.js"));

// The branch npm run update follows for an APP_TAG (#12895).
const updateScript: {
  channelBranchOf: (appTag: string) => string | null;
} = require(path.join(REPO_DIR, "Scripts", "Install", "Update.js"));
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

const PLACEHOLDER_SECRET: string = "please-change-this-to-random-value";

// A line that starts a block of its own rather than continuing a paragraph.
const BLOCK_START: RegExp = /^\s*(?:#|:::|@tab|\||>|@@)/;
const LIST_ITEM: RegExp = /^\s*(?:[-*]|\d+\.)\s/;
const FENCE: RegExp = /^ {0,3}(?:```|~~~)/;

// A version section's heading: "## Upgrading from OneUptime 13 → 14".
const VERSION_HEADING: RegExp = /^## (Upgrading from OneUptime (\d+) → (\d+))$/;

// A row of the table of notes: "| [13 → 14](#upgrading-from-oneuptime-13-14) | …".
const NOTES_ROW: RegExp = /^\| \[(\d+) → (\d+)\]\(#([a-z0-9-]+)\) \|/;

const INLINE_CODE: RegExp = /`([^`]+)`/g;

interface VersionSection {
  from: number;
  to: number;
  anchor: string;
}

function source(relativePath: string): string {
  return fs.readFileSync(path.join(REPO_DIR, relativePath), "utf8");
}

/*
 * The enterprise Health dashboards are in ee/, which core CI removes before
 * the App tests run: the page is held to them wherever the checkout has ee/.
 * A dashboard file moved inside ee/ still fails the check.
 */
function hasEnterpriseEdition(): boolean {
  return fs.existsSync(path.join(REPO_DIR, "ee"));
}

function yamlOf(relativePath: string): Record<string, unknown> {
  return jsYaml.load(source(relativePath)) as Record<string, unknown>;
}

function objectAt(
  data: Record<string, unknown>,
  ...keys: Array<string>
): Record<string, unknown> {
  let value: unknown = data;

  for (const key of keys) {
    value = (value as Record<string, unknown>)[key];
  }

  return value as Record<string, unknown>;
}

/*
 * The English page with every paragraph and list item on one line, so a
 * sentence the source wraps can be looked for whole. Code blocks are left as
 * they are.
 */
function englishPage(): string {
  const lines: Array<string> = [];
  let inFence: boolean = false;

  for (const line of readPage("en", PAGE).split("\n")) {
    if (FENCE.test(line)) {
      inFence = !inFence;
      lines.push(line);
      continue;
    }

    const previous: string | undefined = lines[lines.length - 1];
    const continues: boolean =
      !inFence &&
      previous !== undefined &&
      previous.trim() !== "" &&
      line.trim() !== "" &&
      !FENCE.test(previous) &&
      !BLOCK_START.test(previous) &&
      !BLOCK_START.test(line) &&
      !LIST_ITEM.test(line);

    if (continues) {
      lines[lines.length - 1] = `${previous} ${line.trim()}`;
    } else {
      lines.push(line);
    }
  }

  return lines.join("\n");
}

function versionSections(page: string): Array<VersionSection> {
  return page
    .split("\n")
    .map((line: string): RegExpMatchArray | null => {
      return line.match(VERSION_HEADING);
    })
    .filter((match: RegExpMatchArray | null): match is RegExpMatchArray => {
      return match !== null;
    })
    .map((match: RegExpMatchArray): VersionSection => {
      return {
        from: Number(match[2]),
        to: Number(match[3]),
        anchor: slugifyMarkdownHeading(match[1]!),
      };
    });
}

// The rows of "Find the notes for your version", as the versions they link.
function notesTableRows(page: string): Array<VersionSection> {
  const lines: Array<string> = page.split("\n");
  const start: number = lines.indexOf("### Find the notes for your version");

  expect(start).toBeGreaterThan(-1);

  const rows: Array<VersionSection> = [];

  for (const line of lines.slice(start + 1)) {
    if (line.startsWith("#")) {
      break;
    }

    const match: RegExpMatchArray | null = line.match(NOTES_ROW);

    if (match) {
      rows.push({
        from: Number(match[1]),
        to: Number(match[2]),
        anchor: match[3]!,
      });
    }
  }

  return rows;
}

// The inline code of the one line of the page that contains `lead`.
function codeOfLine(page: string, lead: string): Array<string> {
  const line: string | undefined = page.split("\n").find((text: string) => {
    return text.includes(lead);
  });

  expect(line).toBeDefined();

  return [...line!.matchAll(INLINE_CODE)].map((match: RegExpMatchArray) => {
    return match[1]!;
  });
}

// A source template as a pattern: each `${…}` stands for any text.
function templatePattern(template: string): RegExp {
  const pieces: Array<string> = template.split(/\$\{[^}]*\}/);

  return new RegExp(
    `^${pieces
      .map((piece: string): string => {
        return escapeRegExp(piece);
      })
      .join(".+?")}$`,
  );
}

describe("Upgrading: how to upgrade, held to what does it", () => {
  const page: string = englishPage();

  it("asks for the version at /version, which every app answers with the version and the commit", () => {
    expect(page).toContain("curl http://localhost/version");
    expect(page).toContain('`{"version":"14.0.22","commit":"..."}`');

    const versionApi: string = source(
      "packages/Common/Server/API/VersionAPI.ts",
    );

    expect(versionApi).toContain('router.get("/version"');
    expect(versionApi).toContain(
      "res.send({ version: AppVersion, commit: GitSha });",
    );

    // On each app's own root, and on "/".
    expect(source("packages/Common/Server/API/Index.ts")).toContain(
      'app.use([`/${data.appName}`, "/"], version);',
    );

    // A self-hosted ingress, billing off, sends "/" to the app.
    expect(source("packages/Nginx/default.conf.template")).toMatch(
      /if \(\$billing_enabled != true\) \{\s*proxy_pass \$\{BACKEND_APP_TARGET\};/,
    );
  });

  it("shows the running version on the edition label's This installation card, in the Admin Dashboard header", () => {
    expect(page).toContain(
      "As a master admin, open the edition label in the Admin Dashboard's header: **This installation** shows the version you run.",
    );

    const editionLabel: string = source(
      "packages/Common/UI/Components/EditionLabel/EditionLabel.tsx",
    );

    expect(editionLabel).toContain(
      'translator.translateText("This installation")',
    );
    expect(editionLabel).toContain("`v${currentVersion}`");
    expect(source(`${ADMIN_DASHBOARD}/Components/Header/Header.tsx`)).toContain(
      "<EditionLabel",
    );
  });

  it("updates Docker Compose with npm run update: settings merged in, images pulled, the stack restarted with --remove-orphans, ending with OneUptime is up!", () => {
    // npm run update fetches and moves the checkout itself, after its guard (#12882).
    expect(page).toContain("git checkout release\nnpm run update\n");
    expect(page).toContain(
      "`npm run update` adds new settings to your `config.env` without changing yours, each under the comment from `config.example.env` that explains it, and prints their names. It pulls the new images and restarts OneUptime. It updates this folder's files too, once it has checked the version that runs: when the update would skip a major version, it stops before it changes anything and prints the command for each major version in turn.",
    );
    const update: string = source("Scripts/Install/Update.js");

    // The names it added, said by the merge's own words (#12878).
    expect(update).toContain("log(ok(describeAddedSettings(merged.added)));");

    expect(update).toContain('} = require("./RunningVersion");');
    expect(update).toMatch(/runGit\(\["fetch"\]/);
    expect(update).toMatch(/\["merge",\s*"--ff-only"/);
    // The backup is offered, and its answer read, before the checkout moves.
    expect(update.indexOf("if (!backupResult.ok) {")).toBeGreaterThan(0);
    expect(update.indexOf("if (!backupResult.ok) {")).toBeLessThan(
      update.indexOf("!moveCheckout(plan, {"),
    );
    expect(page).toContain(
      "On Docker Compose, `npm run update` ends with **OneUptime is up!**",
    );

    const scripts: Record<string, string> = (
      JSON.parse(source("package.json")) as { scripts: Record<string, string> }
    ).scripts;

    expect(scripts["update"]).toContain("node ./Scripts/Install/Update.js");
    // Update.js pulls the new images itself, once the checkout and config.env have moved (#13109).
    expect(update).toContain('} = require("./PullImages");');
    expect(update).toContain("!pullImages({");
    expect(source("Scripts/Install/PullImages.js")).toContain(
      '"docker",\n  "compose",\n  "pull",',
    );
    // A pull that fails says where things stand, under Docker's own words (#13109).
    expect(page).toContain(
      "When the pull fails, it says so under Docker's error: the release that ran still runs, and this folder's files and `config.env` are the new release's. Once Docker can pull, run `npm run update` again.",
    );
    expect(source("Scripts/Install/PullImages.js")).toContain(
      "`${images} could not be pulled, so ${stands}${moved}. Once Docker can pull them (it says why above), ${next}.`",
    );
    expect(String(scripts["update"]).split(" && ")).toContain("npm run start");
    expect(scripts["start"]).toContain("docker compose up --remove-orphans");
    /*
     * The status check prints "OneUptime is up!"; only the doctor's quiet
     * run, which names what still needs attention, follows it (#6826).
     */
    expect(scripts["start"]).toMatch(
      /npm run status-check && node \.\/Scripts\/Install\/Doctor\.js --after-start$/,
    );
    // Update.js merges config.env with the template before the images are pulled.
    expect(source("Scripts/Install/Update.js")).toContain(
      '} = require("./MergeEnvTemplate");',
    );
    expect(source("Tests/Scripts/status-check.sh")).toContain(
      "OneUptime is up!",
    );

    // A new setting is added; a setting you have keeps your value.
    const merged: { contents: string } = mergeEnvScript.mergeEnvTemplate(
      "KEPT_SETTING=template-default\nNEW_SETTING=template-default",
      "KEPT_SETTING=yours",
    );

    expect(merged.contents.split("\n")).toEqual([
      "KEPT_SETTING=yours",
      "",
      "# --- Added from config.example.env ---",
      "",
      "NEW_SETTING=template-default",
    ]);
  });

  it("upgrades Helm with helm upgrade, and the chart migrates the database in a Job of its own the new pods wait for", () => {
    expect(page).toContain(
      "helm repo update\nhelm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml",
    );
    expect(page).toContain(
      "The chart runs the database migrations in a Job of its own before the new pods serve traffic.",
    );
    expect(page).toContain("kubectl get pods -n <namespace>");

    const migrate: Record<string, unknown> = objectAt(
      yamlOf(`${CHART}/values.yaml`),
      "migrate",
    );

    expect(migrate["enabled"]).toBe(true);
    expect(migrate["hook"]).toBe(false);
    // The new pods wait, unready, for the schema their code needs.
    expect(migrate["runtimeWaitTimeoutSeconds"]).toBeGreaterThan(0);

    const job: string = source(`${CHART}/templates/migrate-job.yaml`);

    expect(job.startsWith("{{- if and .Values.migrate.enabled")).toBe(true);
    expect(job).toContain("kind: Job");
  });

  it("refuses a Helm upgrade that skips a major version, in the chart and in the migration Job, unless migrate.allowMajorSkip (#12864)", () => {
    expect(page).toContain(
      "`helm upgrade` refuses an upgrade that skips a major version, and so does the migration Job: take the latest chart of each major version in turn, with `--version`. To skip one anyway, with a backup you have checked, set `migrate.allowMajorSkip: true` for that upgrade.",
    );

    // Off by default, and the schema knows it.
    expect(
      objectAt(yamlOf(`${CHART}/values.yaml`), "migrate")["allowMajorSkip"],
    ).toBe(false);
    expect(
      objectAt(
        JSON.parse(source(`${CHART}/values.schema.json`)) as Record<
          string,
          unknown
        >,
        "properties",
        "migrate",
        "properties",
        "allowMajorSkip",
      )["type"],
    ).toBe("boolean");

    // helm upgrade: from the version the app Deployment runs, where lookup reads the cluster.
    const guard: string = source(`${CHART}/templates/major-version-guard.yaml`);

    expect(guard).toContain("{{- if not .Values.migrate.allowMajorSkip }}");
    expect(guard).toContain('lookup "apps/v1" "Deployment"');
    expect(guard).toContain("Refusing to skip multiple major versions");

    // The migration Job: told of the override as npm run update reads it, and checking before it migrates anything.
    expect(source(`${CHART}/templates/migrate-job.yaml`)).toContain(
      "- name: ONEUPTIME_ALLOW_MAJOR_SKIP",
    );
    expect(source("Scripts/Install/Update.js")).toContain(
      "isTruthy(environment.ONEUPTIME_ALLOW_MAJOR_SKIP)",
    );
    expect(
      source("packages/Common/Server/Utils/Database/MigratedVersion.ts"),
    ).toContain('environment["ONEUPTIME_ALLOW_MAJOR_SKIP"]');

    const migrate: string = source("packages/App/Migrate.ts");
    const check: number = migrate.indexOf(
      "await MigratedVersion.refuseMajorVersionSkip(",
    );

    expect(check).toBeGreaterThan(-1);
    expect(check).toBeLessThan(
      migrate.indexOf("await PostgresAppInstance.connect();"),
    );
  });

  it("makes the migrations a blocking pre-upgrade hook with migrate.hook: true", () => {
    expect(page).toContain(
      "On Helm with `migrate.hook: true`, `helm upgrade` waits for the migrations, by default for 5 minutes.",
    );

    const job: string = source(`${CHART}/templates/migrate-job.yaml`);

    expect(job).toContain("{{- $useHook := .Values.migrate.hook }}");
    expect(job).toContain(
      '{{- $hookEvent := include "oneuptime.migrate.hook" . }}',
    );
    expect(job).toContain('"helm.sh/hook": {{ $hookEvent }}');

    /*
     * post-install on an install and pre-upgrade on an upgrade, but
     * post-upgrade on one that brings the database the Job waits for, which
     * Helm applies only after every pre-upgrade hook (#13023): helm upgrade
     * waits for it all the same.
     */
    const helpers: string = source(
      `${CHART}/charts/oneuptime-partials/templates/_helpers.tpl`,
    );

    expect(
      helpers.slice(helpers.indexOf('{{- define "oneuptime.migrate.hook" -}}')),
    ).toMatch(
      /^\{\{- define "oneuptime\.migrate\.hook" -\}\}\n\{\{- if \.Values\.migrate\.hook -\}\}\n\{\{- if \.Release\.IsInstall -\}\}\npost-install\n\{\{- else if include "oneuptime\.migrate\.databaseComesLater" \. -\}\}\npost-upgrade\n\{\{- else -\}\}\npre-upgrade\n/,
    );
  });

  it("backs Kubernetes up with volume snapshots or the chart's CloudNativePG backups", () => {
    expect(page).toContain(
      "On Kubernetes, use your volume snapshots or the chart's CloudNativePG backups.",
    );

    const backup: Record<string, unknown> = objectAt(
      yamlOf(`${CHART}/values.yaml`),
      "postgresOperator",
      "cnpg",
      "backup",
    );

    expect(typeof backup["enabled"]).toBe("boolean");
    expect(typeof backup["volumeSnapshotClassName"]).toBe("string");

    const scheduledBackup: string = source(
      `${CHART}/templates/postgresql-cnpg-scheduledbackup.yaml`,
    );

    expect(scheduledBackup).toContain("kind: ScheduledBackup");
    expect(scheduledBackup).toContain(
      '{{- if and (include "oneuptime.postgres.onCnpg" .) $backup.enabled }}',
    );
  });
});

describe("Upgrading: the notes for each version", () => {
  const page: string = englishPage();
  const sections: Array<VersionSection> = versionSections(page);

  it("has a section for every major version, newest first, one major at a time", () => {
    expect(sections.length).toBeGreaterThanOrEqual(7);

    sections.forEach((section: VersionSection, index: number) => {
      expect(section.to).toBe(section.from + 1);

      if (index > 0) {
        expect(section.from).toBe(sections[index - 1]!.from - 1);
      }
    });
  });

  it("links every version section from the table, in the sections' order, under the versions each names", () => {
    expect(notesTableRows(page)).toEqual(sections);
  });

  it("opens with a card to the newest version section", () => {
    const newest: VersionSection = sections[0]!;

    expect(page).toContain(
      `- [Upgrading from OneUptime ${newest.from} → ${newest.to}](#${newest.anchor}): The newest major version.`,
    );
  });
});

/*
 * Breaking changes ship in minor releases too (RELEASING.md). npm run
 * update, helm upgrade and the Admin Dashboard list the ones between the
 * release that runs and the one an update brings (#12885).
 */
describe("Upgrading: breaking changes between releases, held to what lists them (#12885)", () => {
  const page: string = englishPage();
  const HEADING: string = "### Breaking changes between releases";
  const update: string = source("Scripts/Install/Update.js");
  const review: string = source("Scripts/Install/BreakingChanges.js");

  /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  const ledgerScript: { LEDGER_PATH: string; RELEASES_URL: string } = require(
    path.join(REPO_DIR, "Scripts", "Install", "BreakingChanges.js"),
  );
  /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

  it("is a section of How to upgrade, which the step to read the notes links", () => {
    const lines: Array<string> = page.split("\n");

    expect(
      lines.filter((line: string): boolean => {
        return line === HEADING;
      }),
    ).toHaveLength(1);
    expect(
      lines
        .slice(0, lines.indexOf(HEADING))
        .filter((line: string): boolean => {
          return line.startsWith("## ");
        })
        .pop(),
    ).toBe("## How to upgrade");
    expect(page).toContain(
      `Minor releases carry breaking changes too: [Breaking changes between releases](#${slugifyMarkdownHeading(HEADING.slice(4))}) says where OneUptime lists the ones between the release you run and the one you are moving to.`,
    );
  });

  it("has npm run update print them from the release it updates to, and ask, before the backup, the move and the pull", () => {
    const reviewAt: number = update.indexOf(
      "const review = reviewBreakingChanges({",
    );

    expect(reviewAt).toBeGreaterThan(-1);
    // The backup going forward: the Enterprise Edition's, or backup.sh's (#12908).
    expect(update.indexOf("await backUpBeforeUpdate(")).toBeGreaterThan(
      reviewAt,
    );
    // Read with git from the commit the checkout moves to, before it moves.
    expect(update).toContain("        commit: plan.move,\n");
    expect(review).toContain(
      'given.runGit(["show", `${given.commit}:${LEDGER_PATH}`], {',
    );
    // The images are pulled last, once the checkout has moved (#13109).
    expect(update.indexOf("!pullImages({")).toBeGreaterThan(
      update.indexOf("!moveCheckout(plan, {"),
    );
    expect(
      (
        JSON.parse(source("package.json")) as {
          scripts: Record<string, string>;
        }
      ).scripts["update"],
    ).toMatch(/^node \.\/Scripts\/Install\/Update\.js && /);
    /*
     * "n" stops it; nobody at the terminal goes on.
     * "Go on with the update?", or the upgrade for npm run upgrade (#13098).
     */
    expect(review).toContain(
      'const action = /\\bupgrade$/.test(command) ? "upgrade" : "update";',
    );
    expect(review).toContain(
      "given.prompt(`Go on with the ${action}? [Y/n]: `)",
    );
    expect(review).toContain(
      'if (answer === "" || answer === "y" || answer === "yes") {',
    );
    expect(review).toContain(
      'if (!given.isInteractive) {\n    return { ok: true, action: "listed" };',
    );
    expect(page).toContain(
      "| `npm run update` | Before it backs anything up, pulls an image or moves this folder's files. At a terminal it asks whether to go on, and `n` stops it with nothing changed. With nobody at the terminal, it goes on. | The list the release it updates to ships |",
    );
  });

  it("has helm upgrade print them in its notes, from the list the chart ships and the release the app ran", () => {
    expect(ledgerScript.LEDGER_PATH).toBe(
      `${CHART}/files/breaking-changes.json`,
    );
    expect(fs.existsSync(path.join(REPO_DIR, ledgerScript.LEDGER_PATH))).toBe(
      true,
    );
    expect(source(`${CHART}/templates/NOTES.txt`)).toContain(
      '{{- with (include "oneuptime.breakingChangesNotes" .) }}',
    );

    const template: string = source(
      `${CHART}/charts/oneuptime-partials/templates/_breaking-changes.tpl`,
    );

    expect(template).toContain(
      '{{- $ledger := .Files.Get "files/breaking-changes.json" | fromJson -}}',
    );
    expect(template).toContain(
      '{{- $deployment := lookup "apps/v1" "Deployment" .Release.Namespace $deploymentName -}}',
    );
    expect(page).toContain(
      "| `helm upgrade` | In the notes Helm prints at the end of the upgrade. `helm upgrade --dry-run=server` with the same values prints them before anything changes. | The list the chart ships, from the release the app ran |",
    );
  });

  it("has the Admin Dashboard list them from the notes the update check reads, and links each release's notes", () => {
    expect(
      source("packages/Common/Server/Utils/UpdateCheck/GitHubUpdateCheck.ts"),
    ).toContain(
      'breakingChanges: ReleaseNotesUtil.getBreakingChanges(json["body"]),',
    );
    expect(
      source("packages/Common/UI/Components/EditionLabel/EditionLabel.tsx"),
    ).toContain('data-testid="edition-breaking-changes"');
    expect(page).toContain(
      "| The edition label and OneUptime Health, in the Admin Dashboard | While a newer release is out | Each release's notes on GitHub, as the daily [update check](/docs/self-hosted/update-checks) reads them |",
    );
    expect(page).toContain(
      `read the notes of each release in between on [GitHub](${ledgerScript.RELEASES_URL}).`,
    );
  });
});

describe("Upgrading: settings whose default changed, held to the list npm run update reads (#12836)", () => {
  const page: string = englishPage();
  const HEADING: string = "### Settings whose default changed";

  // The table's rows: each cell, its inline code read as plain text.
  const rows: Array<Array<string>> = ((): Array<Array<string>> => {
    const lines: Array<string> = page.split("\n");
    const start: number = lines.indexOf(HEADING);

    expect(start).toBeGreaterThan(-1);

    const found: Array<Array<string>> = [];

    for (const line of lines.slice(start + 1)) {
      if (line.startsWith("#")) {
        break;
      }

      if (line.startsWith("| `")) {
        found.push(
          line
            .slice(2, -2)
            .split(" | ")
            .map((cell: string): string => {
              return cell.trim();
            }),
        );
      }
    }

    return found;
  })();

  it("lists every default npm run update knows, with its old and new value, the last release of the old one and what the update does", () => {
    for (const entry of changedDefaultsScript.CHANGED_DEFAULTS) {
      const row: Array<string> | undefined = rows.find(
        (cells: Array<string>): boolean => {
          return cells[0]!.split(", ").includes(`\`${entry.key}\``);
        },
      );

      expect({ key: entry.key, listed: row !== undefined }).toEqual({
        key: entry.key,
        listed: true,
      });
      expect(row![1]).toContain(`\`${entry.oldShipped[0]}\``);
      expect(row![1]).toContain(`up to ${entry.lastShippedIn}`);
      expect(row![2]).toBe(
        entry.newDefault === "" ? "empty" : `\`${entry.newDefault}\``,
      );
      expect(row![4]).toMatch(
        entry.migrate === "tell"
          ? /^Says so, and leaves (it|them)$/
          : entry.tellWhen
            ? /^Sets the new default, unless .+: then says so, and leaves (it|them)$/
            : /^Sets the new default$/,
      );
    }
  });

  it("lists no setting npm run update does not know", () => {
    const known: Array<string> = changedDefaultsScript.CHANGED_DEFAULTS.map(
      (entry: ChangedDefault): string => {
        return `\`${entry.key}\``;
      },
    );

    for (const cells of rows) {
      for (const setting of cells[0]!.split(", ")) {
        expect({ setting, known: known.includes(setting) }).toEqual({
          setting,
          known: true,
        });
      }
    }
  });

  it("keeps an old default with the setting npm run update and npm run doctor read, for good or for one update", () => {
    const keep: string = changedDefaultsScript.KEEP_SETTING;

    expect(keep).toBe("ONEUPTIME_KEEP_OLD_DEFAULTS");
    expect(page).toContain(
      `To keep an old default, name its setting in \`${keep}\` in \`config.env\``,
    );
    expect(page).toContain(`run \`${keep}=true npm run update\`.`);
    expect(source("Scripts/Install/Update.js")).toContain(
      `environment.${keep}`,
    );
  });

  it("is where OneUptime Health's warning on telemetry writes points", () => {
    expect(INSTALLATION_HEALTH_GUIDES.changedDefaults).toBe(
      `/docs/installation/upgrading#${slugifyMarkdownHeading(HEADING.slice(4))}`,
    );
  });
});

describe("Upgrading: datastore versions, held to the images each install runs (#12892)", () => {
  const page: string = englishPage();
  const HEADING: string = "### Datastore versions";
  const INSTALLS: Array<string> = [
    "Docker Compose",
    "Helm",
    "Helm with CloudNativePG",
  ];
  // A row of the table: "| 17.1.0 | ClickHouse | …".
  const RELEASE_ROW: RegExp = /^\| \d+\.\d+\.\d+ \|/;

  // Today's image of each of the release notes' datastores, as they read it.
  const today: Array<string | null> = releaseNotesScript.datastoreImagesIn({
    compose: source("docker-compose.base.yml"),
    chart: source(`${CHART}/values.yaml`),
  });

  const imageOf: (datastore: string, install: string) => string = (
    datastore: string,
    install: string,
  ): string => {
    const index: number = releaseNotesScript.DATASTORE_IMAGES.findIndex(
      (image: DatastoreImage): boolean => {
        return image.datastore === datastore && image.install === install;
      },
    );

    expect(index).toBeGreaterThan(-1);
    expect(today[index]).not.toBeNull();

    return today[index]!;
  };

  const tagOf: (image: string) => string = (image: string): string => {
    return image.slice(image.lastIndexOf(":") + 1);
  };

  // "PostgreSQL, ClickHouse and Redis" and "Docker Compose and Helm" alike.
  const namesIn: (cell: string) => Array<string> = (
    cell: string,
  ): Array<string> => {
    return cell.split(/, | and /);
  };

  // The table's rows, newest first: each cell as it is written.
  const rows: Array<Array<string>> = ((): Array<Array<string>> => {
    const lines: Array<string> = page.split("\n");
    const start: number = lines.indexOf(HEADING);

    expect(start).toBeGreaterThan(-1);

    const found: Array<Array<string>> = [];

    for (const line of lines.slice(start + 1)) {
      if (line.startsWith("#")) {
        break;
      }

      if (RELEASE_ROW.test(line)) {
        found.push(
          line
            .slice(2, -2)
            .split(" | ")
            .map((cell: string): string => {
              return cell.trim();
            }),
        );
      }
    }

    return found;
  })();

  it("is a section of How to upgrade, where every release's notes link", () => {
    const lines: Array<string> = page.split("\n");

    expect(
      lines.filter((line: string): boolean => {
        return line === HEADING;
      }),
    ).toHaveLength(1);
    expect(
      lines
        .slice(0, lines.indexOf(HEADING))
        .filter((line: string): boolean => {
          return line.startsWith("## ");
        })
        .pop(),
    ).toBe("## How to upgrade");
    expect(releaseNotesScript.DATASTORE_GUIDE).toBe(
      `https://oneuptime.com/docs/installation/upgrading#${slugifyMarkdownHeading(HEADING.slice(4))}`,
    );
    expect(page).toContain(
      "[Datastore versions](#datastore-versions) says which of those moves can go back on the same data.",
    );
  });

  it("lists the moves newest first, with the names the release notes give the datastores and the installs", () => {
    const versions: Array<Array<number>> = rows.map(
      (cells: Array<string>): Array<number> => {
        return cells[0]!.split(".").map(Number);
      },
    );

    expect(rows.length).toBeGreaterThan(10);
    versions.slice(1).forEach((version: Array<number>, index: number) => {
      const newer: Array<number> = versions[index]!;
      const order: number =
        newer[0]! - version[0]! ||
        newer[1]! - version[1]! ||
        newer[2]! - version[2]!;

      expect({ row: rows[index + 1]![0], newestFirst: order >= 0 }).toEqual({
        row: rows[index + 1]![0],
        newestFirst: true,
      });
    });

    for (const cells of rows) {
      expect(cells).toHaveLength(5);

      for (const datastore of namesIn(cells[1]!)) {
        expect(["PostgreSQL", "ClickHouse", "Valkey", "Redis"]).toContain(
          datastore,
        );
      }

      for (const install of namesIn(cells[2]!)) {
        expect(INSTALLS).toContain(install);
      }
    }
  });

  it("ends each datastore's moves on each install at the image it runs today", () => {
    for (const image of releaseNotesScript.DATASTORE_IMAGES) {
      if (!INSTALLS.includes(image.install)) {
        continue;
      }

      const row: Array<string> | undefined = rows.find(
        (cells: Array<string>): boolean => {
          return (
            namesIn(cells[1]!).includes(image.datastore) &&
            namesIn(cells[2]!).includes(image.install)
          );
        },
      );
      const running: string = imageOf(image.datastore, image.install);

      expect({ ...image, listed: row !== undefined }).toEqual({
        ...image,
        listed: true,
      });
      expect([`\`${running}\``, `\`${tagOf(running)}\``]).toContain(row![4]);
    }
  });

  it("moves the Altinity operator's ClickHouse with the chart's own", () => {
    expect(imageOf("ClickHouse", "Helm with the Altinity operator")).toBe(
      imageOf("ClickHouse", "Helm"),
    );
    expect(page).toContain(
      "On Helm, the Altinity operator's ClickHouse moves with the chart's own:",
    );
  });

  it("names today's versions for a datastore of your own, and the chart's settings for one", () => {
    const line: string | undefined = page.split("\n").find((text: string) => {
      return text.startsWith("An external PostgreSQL, ClickHouse or Valkey");
    });
    const postgres: string = tagOf(imageOf("PostgreSQL", "Docker Compose"));
    const clickhouse: string = tagOf(imageOf("ClickHouse", "Docker Compose"));
    const valkey: string = tagOf(imageOf("Valkey", "Docker Compose"));

    expect(line).toBeDefined();
    expect(tagOf(imageOf("PostgreSQL", "Helm"))).toBe(postgres);
    expect(line).toContain(`PostgreSQL ${postgres} or newer`);
    expect(tagOf(imageOf("ClickHouse", "Helm"))).toBe(clickhouse);
    expect(line).toContain(
      `ClickHouse \`${clickhouse}\` or a later ${clickhouse.split(".").slice(0, 2).join(".")}`,
    );
    expect(tagOf(imageOf("Valkey", "Helm"))).toBe(valkey);
    expect(line).toContain(`Valkey ${valkey.replace(/-alpine$/, "")},`);

    const values: Record<string, unknown> = yamlOf(`${CHART}/values.yaml`);

    for (const key of [
      "externalPostgres",
      "externalClickhouse",
      "externalValkey",
    ]) {
      expect(line).toContain(`\`${key}\``);
      expect(values[key]).toBeDefined();
    }
  });

  it("reads the major version of the chart's PostgreSQL data where the chart keeps it, and keeps it with the values the chart reads", () => {
    const statefulSet: string = source(
      `${CHART}/templates/postgresql-statefulset.yaml`,
    );

    expect(statefulSet).toContain(
      "kind: StatefulSet\nmetadata:\n  name: {{ .Release.Name }}-postgresql\n",
    );
    expect(statefulSet).toContain("      - name: postgresql\n");
    expect(statefulSet).toContain(
      '        - name: PGDATA\n          value: "/var/lib/postgresql/data/data"\n',
    );
    expect(page).toContain(
      "```bash\nkubectl exec -n <namespace> my-oneuptime-postgresql-0 -c postgresql -- cat /var/lib/postgresql/data/data/PG_VERSION\n```",
    );
    expect(page).toContain(
      '```yaml\npostgresql:\n  image:\n    tag: "17"\n```',
    );

    const values: Record<string, unknown> = yamlOf(`${CHART}/values.yaml`);

    expect(objectAt(values, "postgresql", "image")["tag"]).toBe(
      tagOf(imageOf("PostgreSQL", "Helm")),
    );
    expect(objectAt(values, "postgresOperator", "cnpg")["imageName"]).toBe(
      imageOf("PostgreSQL", "Helm with CloudNativePG"),
    );
    expect(page).toContain("and `postgresOperator.cnpg.imageName` keeps it");
  });
});

/*
 * Release channels (#12895): what the page says the stable channel is and how
 * an install follows it, held to the script that picks the release, the
 * workflow that promotes it once a day, npm run update, the server and the
 * chart.
 */
describe("Upgrading: release channels, held to what promotes and follows them (#12895)", () => {
  const page: string = englishPage();
  const HEADING: string = "### Release channels";
  const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
  const NOW: Date = new Date("2026-12-04T06:17:00Z");

  const daysAgo: (days: number) => Date = (days: number): Date => {
    return new Date(NOW.getTime() - days * DAY_IN_MS);
  };

  const proven: (version: string) => StableCandidate = (
    version: string,
  ): StableCandidate => {
    return { version: version, publishedAt: daysAgo(30) };
  };

  it("is a section of How to upgrade, at the address the Docker Compose guide links", () => {
    const lines: Array<string> = page.split("\n");

    expect(
      lines.filter((line: string): boolean => {
        return line === HEADING;
      }),
    ).toHaveLength(1);
    expect(
      lines
        .slice(0, lines.indexOf(HEADING))
        .filter((line: string): boolean => {
          return line.startsWith("## ");
        })
        .pop(),
    ).toBe("## How to upgrade");
    expect(readPage("en", "installation/docker-compose")).toContain(
      `[Release channels](/docs/installation/upgrading#${slugifyMarkdownHeading(HEADING.slice(4))})`,
    );
  });

  it("names each channel by the APP_TAG npm run update and the update check read for it, and leaves a pinned version where it is", () => {
    expect(page).toContain(
      "| `release` | Every release, as soon as it is out. The default. | `APP_TAG=release`, or `enterprise-release` | The newest chart |",
    );
    expect(page).toContain(
      "| `stable` | The newest release that has been out for a week with no fix release. Fewer updates, each one proven. | `APP_TAG=stable`, or `enterprise-stable` | The chart of the newest stable release, with `updateCheck.channel: stable` |",
    );
    expect(page).toContain(
      "`release` stays the newest release, and a pinned version, such as `APP_TAG=18.3.0`, stays where it is.",
    );

    for (const [appTag, branch, channel] of [
      ["release", "release", ReleaseChannel.Release],
      ["enterprise-release", "release", ReleaseChannel.Release],
      ["stable", "stable", ReleaseChannel.Stable],
      ["enterprise-stable", "stable", ReleaseChannel.Stable],
      ["18.3.0", null, ReleaseChannel.Release],
    ] as Array<[string, string | null, ReleaseChannel]>) {
      expect({
        appTag: appTag,
        branch: updateScript.channelBranchOf(appTag),
        channel: ReleaseChannelUtil.fromSetting(appTag),
      }).toEqual({ appTag: appTag, branch: branch, channel: channel });
    }
  });

  it("moves stable once a day to the newest release out 7 days with no fix release of its major and minor version", () => {
    expect(stableChannelScript.STABLE_SOAK_DAYS).toBe(7);
    expect(source(".github/workflows/stable-channel.yml")).toContain(
      '- cron: "17 6 * * *"',
    );
    expect(page).toContain(
      "Once a day, the stable channel moves to the newest release that has been out for 7 days with no fix release of its major and minor version.",
    );

    // 18.1.0 needed 18.1.1, which is not out 7 days; 18.3.0 is 2 days old.
    const releases: Array<StableCandidate> = [
      { version: "18.3.0", publishedAt: daysAgo(2) },
      { version: "18.2.0", publishedAt: daysAgo(8) },
      { version: "18.1.1", publishedAt: daysAgo(5) },
      { version: "18.1.0", publishedAt: daysAgo(10) },
    ];

    expect(
      stableChannelScript.pickStableRelease({
        releases: releases,
        current: "18.0.0",
        now: NOW,
      }).version,
    ).toBe("18.2.0");

    // Once 18.2.0 needs a fix release too, stable stays where it is.
    expect(
      stableChannelScript.pickStableRelease({
        releases: [{ version: "18.2.1", publishedAt: daysAgo(1) }, ...releases],
        current: "18.0.0",
        now: NOW,
      }).version,
    ).toBeNull();
  });

  it("never skips a major version, and moves into one only once its notes on this page say what to do for it", () => {
    const guide: string = readPage("en", PAGE);

    expect(page).toContain(
      "It never skips a major version, and it moves to a new major version only once that version's notes on this page say what you need to do for it.",
    );
    expect(
      stableChannelScript.pickStableRelease({
        releases: [proven("19.0.0")],
        current: "17.5.0",
        now: NOW,
      }).version,
    ).toBeNull();
    expect(stableChannelScript.hasMustDoList(guide, 18)).toBe(true);
    expect(
      stableChannelScript.pickStableRelease({
        releases: [proven("18.0.0")],
        current: "17.5.0",
        now: NOW,
        guideAt: (): string => {
          return guide;
        },
      }).version,
    ).toBe("18.0.0");
    expect(
      stableChannelScript.pickStableRelease({
        releases: [proven("18.0.0")],
        current: "17.5.0",
        now: NOW,
        guideAt: (): null => {
          return null;
        },
      }).version,
    ).toBeNull();
  });

  it("labels the release's notes, which the update check reads, and moves the stable branch and image tags to it, never release's", () => {
    const workflow: string = source(".github/workflows/stable-channel.yml");

    expect(page).toContain(
      "That release's notes on [GitHub](https://github.com/OneUptime/oneuptime/releases) then begin with \"Stable channel\", and the `stable` branch and the images' `stable` and `enterprise-stable` tags point at it.",
    );
    expect(stableChannelScript.STABLE_LABEL_MARKER).toBe(STABLE_RELEASE_LABEL);
    expect(
      stableChannelScript.labelNotes("## What's new", "2026-12-04"),
    ).toContain(
      `${STABLE_RELEASE_LABEL}\n> **Stable channel** since 2026-12-04:`,
    );
    expect(workflow).toContain(
      'node Scripts/Release/StableChannel.js label --notes "$RUNNER_TEMP/notes.md"',
    );

    expect(stableChannelScript.STABLE_BRANCH).toBe("stable");
    expect(stableChannelScript.STABLE_IMAGE_TAG).toBe("stable");
    expect(workflow).toContain('git push origin "${commit}:refs/heads/stable"');
    expect(workflow).toContain('--tag "oneuptime/${image}:stable"');
    expect(workflow).toContain('--tag "oneuptime/${image}:enterprise-stable"');
    expect(workflow).not.toContain("refs/heads/release");
    expect(workflow).not.toContain(':release"');
  });

  it("has npm run update move a Docker Compose folder to the stable branch, and stop where stable is older than what runs", () => {
    const update: string = source("Scripts/Install/Update.js");

    expect(page).toContain(
      "- On Docker Compose, set `APP_TAG=stable` in `config.env`, then run `npm run update`. It moves this folder to the `stable` branch and follows it from then on, as it follows `release` with `APP_TAG=release`.",
    );
    // ${command}: npm run update, or npm run upgrade that runs it (#13098).
    expect(update).toContain('const UPDATE_COMMAND = "npm run update";');
    expect(update).toContain(
      "Moved this checkout from the ${plan.switchFrom} branch to ${plan.branch}, which ${command} follows from now on.",
    );
    expect(page).toContain(
      "When the release that runs is newer than the newest stable release, it stops before it changes anything: set `APP_TAG` to the release that runs until the stable channel passes it.",
    );
    expect(update).toContain(
      "Going back to it would be a rollback, so nothing was updated or restarted, and the checkout is where it was. To stay on ${from.version} until the ${plan.branch} channel passes it, set APP_TAG to it",
    );
  });

  it("has Kubernetes follow it with the chart of the stable release, published under the release's version, and updateCheck.channel", () => {
    const schema: Record<string, unknown> = JSON.parse(
      source(`${CHART}/values.schema.json`),
    ) as Record<string, unknown>;

    expect(page).toContain(
      "- On Kubernetes, upgrade to the chart of the newest stable release, whose version is the release's, with `helm upgrade my-oneuptime oneuptime/oneuptime --version <stable release> -f values.yaml`, and set `updateCheck.channel: stable` in your values file.",
    );
    expect(source(".github/workflows/release.yml")).toContain(
      "oneuptime --version ${{needs.read-version.outputs.major_minor}} --app-version ${{needs.read-version.outputs.major_minor}}",
    );
    expect(
      objectAt(yamlOf(`${CHART}/values.yaml`), "updateCheck"),
    ).toHaveProperty("channel");
    expect(
      objectAt(schema, "properties", "updateCheck", "properties", "channel")[
        "enum"
      ],
    ).toContain("stable");
  });
});

describe("Upgrading: rolling back, held to what does it (#12887)", () => {
  const page: string = englishPage();
  const HEADING: string = "### Rolling back";
  const MAJOR_VERSIONS: string = "#### Going back across a major version";
  const BACKUP: string = "db-2026-12-01T0215Z-v17.3.0.backup";

  // The lines of the page from `heading` to the next heading.
  const sectionLines: (heading: string) => Array<string> = (
    heading: string,
  ): Array<string> => {
    const lines: Array<string> = page.split("\n");
    const start: number = lines.indexOf(heading);

    expect(start).toBeGreaterThan(-1);

    const end: number = lines.findIndex((line: string, index: number) => {
      return index > start && line.startsWith("#");
    });

    return lines.slice(start + 1, end);
  };

  it("is one section of How to upgrade, where npm run rollback and npm run update point", () => {
    const lines: Array<string> = page.split("\n");

    expect(
      lines.filter((line: string): boolean => {
        return line === HEADING;
      }),
    ).toHaveLength(1);
    expect(
      lines
        .slice(0, lines.indexOf(HEADING))
        .filter((line: string): boolean => {
          return line.startsWith("## ");
        })
        .pop(),
    ).toBe("## How to upgrade");
    expect(rollbackCheckScript.ROLLING_BACK_URL).toBe(
      `https://oneuptime.com/docs/installation/upgrading#${slugifyMarkdownHeading(HEADING.slice(4))}`,
    );
  });

  it("says what to run, what stays and when to restore instead for Docker Compose, Helm and Helm with CloudNativePG", () => {
    const rows: Array<Array<string>> = sectionLines(HEADING)
      .filter((line: string): boolean => {
        return line.startsWith("| ") && !line.startsWith("| ---");
      })
      .map((line: string): Array<string> => {
        return line
          .slice(2, -2)
          .split(" | ")
          .map((cell: string): string => {
            return cell.trim();
          });
      });

    expect(
      rows.map((cells: Array<string>): string => {
        return cells[0]!;
      }),
    ).toEqual([
      "Install",
      "Docker Compose",
      "Kubernetes with Helm",
      "Kubernetes with Helm and CloudNativePG",
    ]);
    expect(rows[0]).toEqual([
      "Install",
      "What to run",
      "What stays",
      "When to restore instead",
    ]);
    expect(rows[1]![1]).toBe("`npm run rollback`");
    expect(rows[1]![3]).toContain(
      "`ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`",
    );
    expect(rows[2]![1]).toBe("`helm rollback my-oneuptime`");
    expect(rows[3]![1]).toBe("`helm rollback my-oneuptime`");
  });

  it("goes back on Docker Compose with npm run rollback: npm run update's chain, with Rollback.js first, which reads the release or the backup to go back to", () => {
    const scripts: Record<string, string> = (
      JSON.parse(source("package.json")) as {
        scripts: Record<string, string>;
      }
    ).scripts;

    expect(scripts["rollback"]!.split(" && ")[0]).toBe(
      "node ./Scripts/Install/Rollback.js",
    );
    expect(scripts["rollback"]!.split(" && ").slice(1)).toEqual(
      scripts["update"]!.split(" && ").slice(1),
    );

    const rollback: string = source("Scripts/Install/Rollback.js");

    expect(page).toContain(
      "as in `ONEUPTIME_ROLLBACK_TO=17.3.0 npm run rollback`.",
    );
    expect(rollback).toContain("env.ONEUPTIME_ROLLBACK_TO");
    expect(page).toContain(
      `\`\`\`bash\nONEUPTIME_ROLLBACK_RESTORE=${BACKUP} npm run rollback\n\`\`\``,
    );
    expect(rollback).toContain("env.ONEUPTIME_ROLLBACK_RESTORE");
    // A backup named as backup.sh names one, by the release it names.
    expect(rollbackCheckScript.versionOfBackup(BACKUP)).toBe("17.3.0");
    expect(page).toContain("with `restore.sh --rollback`,");
    expect(source("restore.sh")).toContain('--rollback) ROLLBACK="true" ;;');

    /*
     * A pull that fails (#13109): npm run rollback again, or npm start where
     * the older release has no npm run rollback, or once restore.sh has
     * stopped OneUptime on the backup.
     */
    const pull: string = source("Scripts/Install/PullImages.js");

    // The checks before the pull, which ONEUPTIME_SKIP_PREFLIGHT skips, as it skips npm start's.
    expect(page).toContain(
      "Like `npm run update`, it checks what the pull needs before it changes anything, and `ONEUPTIME_SKIP_PREFLIGHT=true npm run rollback` skips those checks. When the older release's images cannot be pulled,",
    );
    expect(pull).toContain(
      "if (isTruthy(env[SKIP_SETTING]) || isTruthy(settings.get(SKIP_SETTING))) {",
    );
    expect(page).toContain(
      "When the older release's images cannot be pulled, it says so under Docker's error: the release that ran still runs, and this folder's files and `config.env` are the older release's. Once Docker can pull, run `npm run rollback` again, or `npm start` when the older release has no `npm run rollback`.",
    );
    expect(pull).toContain(
      "options.canRunAgain === false\n      ? `start ${to} with npm start`\n      : `run ${options.command} again`;",
    );
    expect(source("Scripts/Install/Update.js")).toContain(
      "canRunAgain: checkoutHasScript(cwd, scriptOf(command), fileSystem),",
    );
    expect(page).toContain(
      "When that release's images cannot be pulled then, OneUptime stays stopped on the backup, as `npm run rollback` says: once Docker can pull, `npm start` starts the release on it.",
    );
    expect(pull).toContain(
      "and OneUptime is stopped. Once Docker can pull them (it says why above), start ${to} on it: npm start",
    );
  });

  it("goes back as far as the oldest release npm run update moves to, and further by hand with the scripts every release has", () => {
    const update: string = source("Scripts/Install/Update.js");

    expect(update).toContain("(Scripts/Install/WithConfig.sh came in 14.0.94)");
    expect(update).toContain(
      'const OLDEST_FILE_NEEDED = "Scripts/Install/WithConfig.sh";',
    );
    expect(page).toContain(
      "`npm run rollback` goes back as far as 14.0.94. To go back to an older release, check out its tag, set `APP_TAG` to it, and run `npm run pull` and `npm start`.",
    );
    expect(page).toContain(
      "- **Docker Compose:** check out the 13 release you ran (`git checkout 13.0.8`), set `APP_TAG` to it (`13.0.8`, or `enterprise-13.0.8`), and run `npm run pull` and `npm start`: `npm run rollback` goes back only as far as 14.0.94.",
    );
  });

  it("follows the newest release again with the command a blocked npm run update prints for it", () => {
    const update: string = source("Scripts/Install/Update.js");

    expect(update).toContain(
      'const PIN_COMMAND = "node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG";',
    );
    // APP_TAG back at release on the release branch (stable on stable, #12895).
    expect(update).toContain('const RELEASE_BRANCH = "release";');
    expect(update).toContain(
      "step.branch === STABLE_BRANCH ? STABLE_BRANCH : RELEASE_BRANCH;",
    );
    // npm run update, or npm run upgrade where that release has it (#13098).
    expect(update).toContain(
      "line = `git checkout ${step.branch} && ${PIN_COMMAND} ${prefix}${channel} && ${commandWith(step.version)}`;",
    );
    expect(update).toContain(
      "if (scriptOf(command) === scriptOf(UPDATE_COMMAND)) {\n      return UPDATE_COMMAND;\n    }",
    );
    expect(page).toContain(
      "```bash\ngit checkout release\nnode ./Scripts/Install/ReplaceValueInConfig.js APP_TAG release\nnpm run update\n```",
    );
  });

  it("goes back on Kubernetes with helm rollback, whose images go back while the published chart pins them, and leaves the CloudNativePG cluster", () => {
    expect(page).toContain("```bash\nhelm rollback my-oneuptime\n```");
    expect(page).toContain(
      "The images go back while `image.tag` names a version, as the published chart sets it",
    );
    expect(source(".github/workflows/release.yml")).toContain(
      'sed -i "s/^  tag: release$/  tag: \\"${IMAGE_TAG}\\"/" oneuptime/values.yaml',
    );
    expect(source(`${CHART}/templates/postgresql-cnpg-cluster.yaml`)).toContain(
      "helm.sh/resource-policy: keep",
    );

    const runbook: string = source("HelmChart/Docs/Postgres.md");

    expect(runbook).toContain("### Backups (CloudNativePG volume snapshots)");
    expect(runbook).toContain("`bootstrap.recovery`");
    expect(page).toContain(
      "(https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#backups-cloudnativepg-volume-snapshots)",
    );
  });

  it("links each major version's notes on going back to a heading of the page", () => {
    const anchors: Array<string> = readMarkdownHeadings(
      readPage("en", PAGE),
    ).map((heading: MarkdownHeading): string => {
      return heading.anchor;
    });
    const linked: Array<string> = sectionLines(MAJOR_VERSIONS)
      .filter((line: string): boolean => {
        return line.startsWith("| From ");
      })
      .map((line: string): Array<string> => {
        return [...line.matchAll(/\]\(#([^)]+)\)/g)].map(
          (match: RegExpMatchArray): string => {
            return match[1]!;
          },
        );
      })
      .flat();

    expect(linked).toEqual([
      "what-you-need-to-do-for-16",
      "rolling-back-to-13",
      "kubernetes-agent-chart-the-kubernetes-ai-agent",
      "rolling-back-to-12",
      "upgrading-from-oneuptime-11-12",
      "before-upgrading-rename-the-old-tables",
    ]);

    for (const anchor of linked) {
      expect({ anchor, heading: anchors.includes(anchor) }).toEqual({
        anchor,
        heading: true,
      });
    }
  });
});

describe("Upgrading from 12 → 13: the cache rename, held to the code", () => {
  const page: string = englishPage();

  /*
   * The new cache starts empty whatever it is set to keep on disk now
   * (VALKEY_APPEND_ONLY on Compose, valkey.master.persistence and
   * valkey.queue on Helm, since #12628): nothing of 12's cache is carried
   * over, because the new one is another container with storage of its own.
   * On Compose that is the valkey service, whose only volume is the valkey
   * volume, with redis left as a network alias of it; on Helm the
   * <release>-valkey StatefulSet, whose volume claims are its own.
   */
  it("runs valkey/valkey:9.1-alpine on both deployment paths, in a new container that starts empty", () => {
    expect(page).toContain(
      "| Engine | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |",
    );
    expect(page).toContain(
      "because the container is replaced, and it comes back empty: nothing the old one held is carried over.",
    );
    expect(page).not.toContain("It holds nothing on disk");

    const compose: string = source("docker-compose.base.yml");
    const services: Record<string, unknown> = objectAt(
      yamlOf("docker-compose.base.yml"),
      "services",
    );

    expect(compose).toContain(
      "image: ${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}valkey/valkey:9.1-alpine",
    );
    expect(services["redis"]).toBeUndefined();
    expect(objectAt(services, "valkey")["volumes"]).toEqual(["valkey:/data"]);
    expect(
      objectAt(services, "valkey", "networks", "oneuptime")["aliases"],
    ).toContain("redis");

    const valkey: Record<string, unknown> = objectAt(
      yamlOf(`${CHART}/values.yaml`),
      "valkey",
    );
    const image: Record<string, unknown> = objectAt(valkey, "image");

    expect(`${image["repository"]}:${image["tag"]}`).toBe(
      "valkey/valkey:9.1-alpine",
    );

    const statefulSet: string = source(
      `${CHART}/templates/valkey-statefulset.yaml`,
    );

    expect(statefulSet).toContain(
      "kind: StatefulSet\nmetadata:\n  name: {{ $.ValkeyBase }}\n",
    );
    expect(statefulSet).toContain(
      '"ValkeyBase" (printf "%s-valkey" .Release.Name)',
    );
    expect(statefulSet).toContain(
      "  volumeClaimTemplates:\n  - metadata:\n      name: data\n",
    );
  });

  it("names the ten settings the update merge knows as renames, and keeps your old values where they are", () => {
    const renamed: Array<string> = codeOfLine(
      page,
      "The ten renamed settings are",
    ).filter((code: string): boolean => {
      // The settings by name, not the `VALKEY_*` spelling the line also names.
      return code.startsWith("VALKEY_") && !code.includes("*");
    });

    expect(renamed).toHaveLength(10);
    expect(renamed).toEqual(Object.keys(mergeEnvScript.RENAMED_FROM));

    for (const name of renamed) {
      expect(mergeEnvScript.RENAMED_FROM[name]).toBe(
        name.replace(/^VALKEY_/, "REDIS_"),
      );
    }

    expect(page).toContain(
      "but it recognises these ten as renames and leaves your values — including your `REDIS_PASSWORD` — exactly where they are. It prints which ones it kept.",
    );

    const merged: { contents: string; carriedOver: Array<string> } =
      mergeEnvScript.mergeEnvTemplate(
        `VALKEY_PASSWORD=${PLACEHOLDER_SECRET}`,
        "REDIS_PASSWORD=yours",
      );

    expect(merged.contents).toBe("REDIS_PASSWORD=yours");
    expect(merged.carriedOver).toEqual([
      "REDIS_PASSWORD (kept in place of VALKEY_PASSWORD)",
    ]);
    expect(source("Scripts/Install/MergeEnvTemplate.js")).toContain(
      "renamed setting(s) at their existing values",
    );
  });

  it("answers to the hostname redis too, and reads REDIS_HOST when VALKEY_HOST is unset", () => {
    expect(page).toContain(
      "| Compose service | `redis` | `valkey` — still answers to the hostname `redis` |",
    );
    expect(page).toContain(
      "The base file now sets `VALKEY_HOST` from your `REDIS_HOST`, and the app reads `VALKEY_HOST` first",
    );

    const services: Record<string, unknown> = objectAt(
      yamlOf("docker-compose.base.yml"),
      "services",
    );
    const networks: Record<string, unknown> = objectAt(
      services,
      "valkey",
      "networks",
      "oneuptime",
    );

    expect(networks["aliases"]).toContain("redis");
    expect(source("docker-compose.base.yml")).toContain(
      "VALKEY_HOST: ${VALKEY_HOST:-${REDIS_HOST:-}}",
    );
  });

  it("carries the password over from <release>-redis, keeps the old Secrets and serves the old Service name until legacyServiceAlias is off", () => {
    expect(page).toContain(
      "The chart reads the password out of your existing `<release>-redis` Secret and carries it into `<release>-valkey`, rather than minting a new one.",
    );
    expect(page).toContain("are annotated `helm.sh/resource-policy: keep`");
    expect(page).toContain(
      "Set `valkey.legacyServiceAlias: false` to drop it once every workload has rolled.",
    );

    /*
     * templates/_secrets.tpl names <release>-redis's redis-password as where
     * <release>-valkey's valkey-password is kept when it holds none, and
     * reads it there; templates/secrets.yaml writes what that finds.
     */
    const generated: string = source(
      `${CHART}/charts/oneuptime-partials/templates/_secrets.tpl`,
    );

    expect(generated).toContain(
      '{{- $entry := dict "key" "valkey-password" "setting" "valkey.auth.password" "fallback" (dict "secret" (printf "%s-redis" $release) "key" "redis-password") -}}',
    );
    expect(generated).toContain(
      '{{- $data = index (((lookup "v1" "Secret" .Namespace $entry.fallback.secret).data) | default dict) $entry.fallback.key -}}',
    );

    const secrets: string = source(`${CHART}/templates/secrets.yaml`);

    expect(secrets).toContain(
      '{{ $entry.key }}: {{ include "oneuptime.generatedSecretValue" (dict "Entry" $entry "Kept" $kept "Secret" $secret.name "Namespace" $secret.namespace) }}',
    );
    expect(secrets).toContain('"helm.sh/resource-policy": "keep"');

    expect(
      objectAt(yamlOf(`${CHART}/values.yaml`), "valkey")["legacyServiceAlias"],
    ).toBe(true);

    const service: string = source(`${CHART}/templates/valkey-service.yaml`);

    expect(service).toContain("{{- if $valkey.legacyServiceAlias }}");
    expect(service).toContain("-redis-master");
  });

  it("prints DEPRECATED VALUES for the old keys on helm upgrade", () => {
    expect(page).toContain(
      "and `helm upgrade` prints a `DEPRECATED VALUES` notice listing the old keys it found.",
    );
    expect(source(`${CHART}/templates/NOTES.txt`)).toContain(
      "DEPRECATED VALUES:",
    );
  });

  it("reads Connected and a memory figure on Admin Dashboard → OneUptime Health → Valkey", () => {
    expect(page).toContain(
      "**Admin Dashboard → OneUptime Health → Valkey** should read Connected, with a memory figure.",
    );

    const adminLocale: { breadcrumbs: Record<string, string> } = JSON.parse(
      source(`${ADMIN_DASHBOARD}/Locales/en.json`),
    ) as { breadcrumbs: Record<string, string> };

    expect(adminLocale.breadcrumbs["adminDashboard"]).toBe("Admin Dashboard");
    expect(source(`${ADMIN_DASHBOARD}/Components/NavBar/NavBar.tsx`)).toContain(
      'title: "OneUptime Health"',
    );

    const healthPage: string = source(
      `${ADMIN_DASHBOARD}/Pages/Health/HealthPage.tsx`,
    );

    expect(healthPage).toContain('title: t("breadcrumbs.adminDashboard")');
    expect(healthPage).toContain('title: "OneUptime Health"');
    expect(source(`${ADMIN_DASHBOARD}/Pages/Health/Redis.tsx`)).toContain(
      'title="Valkey"',
    );

    if (!hasEnterpriseEdition()) {
      return;
    }

    const valkeyHealth: string = source(
      `${ENTERPRISE_ADMIN_HEALTH}/RedisHealth.tsx`,
    );

    expect(valkeyHealth).toContain('connected ? "Connected" : "Unreachable"');
    expect(valkeyHealth).toContain('"Memory used"');
  });

  it("diagnoses the cache's memory and evictions under its old and new names", () => {
    expect(page).toContain(
      "`HelmChart/Public/diagnose.sh` reports cache memory, evictions and connectivity, and understands both the old and new object names.",
    );

    const diagnose: string = source("HelmChart/Public/diagnose.sh");

    expect(diagnose).toContain('first_ready_pod "app=${RELEASE}-valkey"');
    expect(diagnose).toContain('first_ready_pod "app=${RELEASE}-redis"');
    expect(diagnose).toContain(
      'secret_value "${RELEASE}-redis" "redis-password"',
    );
    expect(diagnose).toContain("used_memory");
    expect(diagnose).toContain("evicted_keys");
    expect(diagnose).toContain("Could not query the cache");
  });

  it("keeps the API's redis keys, route and Query Console engine", () => {
    expect(page).toContain(
      "`components.redis` and `summary.redis` in the instance health payload, the `/api/admin/health/redis` route, and the `redis` engine value in the admin Query Console are wire keys, not display text.",
    );

    expect(source("packages/App/API/AdminHealth.ts")).toMatch(
      /components: \{[\s\S]*?redis: redisStats,/,
    );

    if (!hasEnterpriseEdition()) {
      return;
    }

    const dashboards: string = source(
      `${ENTERPRISE_SERVER_HEALTH}/HealthDashboards.ts`,
    );

    expect(dashboards).toMatch(
      /redis: \{\s*connected: Boolean\(redis\["connected"\]\)/,
    );
    expect(dashboards).toMatch(/router\.get\(\s*"\/redis",/);
    expect(source(`${ENTERPRISE_SERVER_HEALTH}/QueryConsole.ts`)).toContain(
      'engine: "redis",',
    );
  });
});

describe("Upgrading from 11 → 12: the Runner merge's Compose and Helm steps", () => {
  const page: string = englishPage();

  it("appends ONEUPTIME_RUNNER_KEY with the placeholder, and does not carry AI_AGENT_KEY over", () => {
    expect(page).toContain(
      "The template merge appends it with the literal placeholder `please-change-this-to-random-value`; your old `AI_AGENT_KEY` value is **not** carried over.",
    );
    /*
     * From 14 the template ships no ONEUPTIME_RUNNER_KEY: the shared Runner
     * it was for is gone, and the 14 notes say its lines may be deleted.
     */
    expect(source("config.example.env")).not.toContain("ONEUPTIME_RUNNER_KEY=");
    expect(page).toContain(
      "and you may delete those three lines from `config.env`",
    );
    expect(mergeEnvScript.RENAMED_FROM["ONEUPTIME_RUNNER_KEY"]).toBeUndefined();

    const merged: { contents: string } = mergeEnvScript.mergeEnvTemplate(
      `ONEUPTIME_RUNNER_KEY=${PLACEHOLDER_SECRET}`,
      "AI_AGENT_KEY=yours",
    );

    // Appended under the header the merge puts above what it adds (#12878).
    expect(merged.contents.split("\n")).toEqual([
      "AI_AGENT_KEY=yours",
      "",
      "# --- Added from config.example.env ---",
      "",
      `ONEUPTIME_RUNNER_KEY=${PLACEHOLDER_SECRET}`,
    ]);
  });

  it("fails helm upgrade's validation on an aiAgent: block, and keeps the KEDA metric's name", () => {
    expect(page).toContain(
      "the chart schema rejects unknown keys, so `helm upgrade` **fails validation** while an `aiAgent:` block remains.",
    );
    expect(page).toContain(
      "the KEDA scaling metric is still named `oneuptime_ai_agent_queue_size`",
    );

    const schema: {
      additionalProperties: unknown;
      properties: Record<string, unknown>;
    } = JSON.parse(source(`${CHART}/values.schema.json`)) as {
      additionalProperties: unknown;
      properties: Record<string, unknown>;
    };

    expect(schema.additionalProperties).toBe(false);
    expect(Object.keys(schema.properties)).toContain("runner");
    expect(Object.keys(schema.properties)).not.toContain("aiAgent");
    // The metric scales the global Runner now, which took the code fixes.
    expect(source(`${CHART}/templates/keda-scaledobjects.yaml`)).toMatch(
      /\.Values\.globalRunner\.keda\.enabled[^\n]*"query" "oneuptime_ai_agent_queue_size"/,
    );
  });
});

describe("Upgrading: what the server prints, as the page quotes it", () => {
  const page: string = englishPage();

  it("quotes a refused move back up an episode's or a maintenance event's states as the state move refuses it", () => {
    const episode: string | null = StateMoveUtil.getMoveRefusal({
      record: StateMoveRecord.IncidentEpisode,
      from: { id: "resolved", name: "Resolved", order: 3 },
      to: { id: "acknowledged", name: "Acknowledged", order: 2 },
    });
    const maintenance: string | null = StateMoveUtil.getMoveRefusal({
      record: StateMoveRecord.ScheduledMaintenance,
      from: { id: "ongoing", name: "Ongoing", order: 2 },
      to: { id: "scheduled", name: "Scheduled", order: 1 },
    });

    expect(episode).toBe(
      "Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.",
    );
    expect(maintenance).toBe(
      "Scheduled Maintenance cannot transition to Scheduled state from Ongoing state because Scheduled is before Ongoing in the order of scheduled maintenance states.",
    );
    expect(page).toContain(`("${episode}")`);
    expect(page).toContain(`"${maintenance}"`);
  });

  /*
   * The other words the page quotes, each with the source file that prints
   * it and the template there it comes from.
   */
  it.each([
    {
      quoted: "... is already acknowledged.",
      file: "packages/Common/Utils/AcknowledgedState.ts",
      template: "${data.subject} is already acknowledged.",
    },
    {
      quoted: "There is no later state to move this incident to.",
      file: "packages/Common/Server/Utils/Workspace/WorkspaceMemberActions.ts",
      template:
        "There is no later state to move this ${this.getNoun(type)} to.",
    },
    {
      quoted: "All labels removed.",
      file: "packages/Common/Server/Utils/EventFieldChange.ts",
      template: "All labels removed.",
    },
    {
      quoted: "No other affected resources.",
      file: "packages/Common/Server/Utils/ScheduledMaintenance/ScheduledMaintenanceFieldChange.ts",
      template: "No other affected resources.",
    },
    {
      quoted:
        "Looking up phone numbers needs permission to read incoming call policies and call and SMS settings.",
      file: "packages/Common/Utils/IncomingCall/IncomingCallPhoneNumberAccess.ts",
      template:
        "Looking up phone numbers needs permission to read incoming call policies and call and SMS settings.",
    },
  ])(
    'quotes "$quoted" as $file prints it',
    (example: { quoted: string; file: string; template: string }) => {
      expect(page).toContain(`"${example.quoted}"`);
      expect(source(example.file)).toContain(example.template);
      expect(example.quoted.replace(/^\.\.\. /, "Alert ")).toMatch(
        templatePattern(example.template),
      );
    },
  );

  it("quotes the OTLP refusal as the ingest services answer it", () => {
    expect(page).toContain(
      "14 answers `503` with `Telemetry queue unavailable. Please retry.` instead",
    );

    for (const file of [
      "packages/App/FeatureSet/Telemetry/GrpcServer.ts",
      "packages/App/FeatureSet/Telemetry/Services/OtelMetricsIngestService.ts",
      "packages/App/FeatureSet/Telemetry/Services/OtelProfilesIngestService.ts",
    ]) {
      expect(source(file)).toContain(
        "Telemetry queue unavailable. Please retry.",
      );
    }
  });
});
