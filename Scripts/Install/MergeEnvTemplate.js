// This script merges config.env.tpl to config.env

const fs = require("fs");
const path = require("path");
const { writeFileAtomically } = require("./WriteConfig");

/*
 * Settings that have been RENAMED, as newName -> the name they used to have.
 *
 * Without this, renaming a setting in config.example.env silently destroys the
 * running install. The merge below appends any template key the user's
 * config.env lacks, TAKING THE TEMPLATE'S VALUE -- so on the first
 * `npm run update` after a rename, VALKEY_PASSWORD would be appended as
 * `please-change-this-to-random-value`, that placeholder would outrank the real
 * REDIS_PASSWORD still in the file, and the instance would come back up with a
 * cache password published in this repository.
 *
 * So: a renamed key whose OLD name is still set is left alone entirely. The
 * user's config.env keeps the one copy of the secret it already has, and
 * docker-compose.base.yml resolves the new name to it via
 * `${VALKEY_PASSWORD:-${REDIS_PASSWORD:-}}`. Nothing is rewritten, so rolling back
 * to an older OneUptime release still works.
 */
const RENAMED_FROM = {
  VALKEY_HOST: "REDIS_HOST",
  VALKEY_PORT: "REDIS_PORT",
  VALKEY_DB: "REDIS_DB",
  VALKEY_USERNAME: "REDIS_USERNAME",
  VALKEY_PASSWORD: "REDIS_PASSWORD",
  VALKEY_IP_FAMILY: "REDIS_IP_FAMILY",
  VALKEY_TLS_CA: "REDIS_TLS_CA",
  VALKEY_TLS_CERT: "REDIS_TLS_CERT",
  VALKEY_TLS_KEY: "REDIS_TLS_KEY",
  VALKEY_TLS_SENTINEL_MODE: "REDIS_TLS_SENTINEL_MODE",
};

/*
 * Settings the template had and no longer has, because nothing reads them
 * any more: { name, lastShippedIn, why }, from the list of settings
 * OneUptime no longer reads (Scripts/Settings/Config/NoLongerRead.ts, in
 * SettingRegistry.json's notRead, #14400). The merge names each one a
 * config.env still holds, so the operator can delete its line, and never
 * deletes it; npm start and npm run doctor name one set to a value too
 * (ConfigSettings.js).
 */
const REMOVED_SETTINGS = (() => {
  let registry = null;

  try {
    registry = JSON.parse(
      fs.readFileSync(path.join(__dirname, "SettingRegistry.json"), "utf8"),
    );
  } catch (error) {
    registry = null;
  }

  return (registry && Array.isArray(registry.notRead) ? registry.notRead : [])
    .filter((setting) => {
      return !setting.listed && setting.lastShippedIn;
    })
    .map((setting) => {
      return {
        name: setting.name,
        lastShippedIn: setting.lastShippedIn,
        why: setting.why,
      };
    });
})();

// The settings among `names` a release removed, in REMOVED_SETTINGS' order.
const removedSettingsIn = (names) => {
  return REMOVED_SETTINGS.filter((entry) => {
    return names.indexOf(entry.name) !== -1;
  });
};

/*
 * The Enterprise Edition is the image APP_TAG pulls (enterprise-release,
 * enterprise-13.1.0, ...), not IS_ENTERPRISE_EDITION. Before the edition split
 * a Docker Compose Enterprise install was APP_TAG=release plus
 * IS_ENTERPRISE_EDITION=true, and APP_TAG=release is now the Community image:
 * `npm run update` would pull it, and the App refuses to start with
 * IS_ENTERPRISE_EDITION=true rather than silently stop SCIM provisioning and
 * audit logging (packages/App/Utils/EnterpriseLoader.ts).
 *
 * So while config.env still asks for the Enterprise Edition, the merge moves
 * APP_TAG to the Enterprise image of the same release (release ->
 * enterprise-release, 13.0.7 -> enterprise-13.0.7) and says so. Setting
 * IS_ENTERPRISE_EDITION=false opts out. The value is read the way the App reads
 * it (exactly "true"), and the last assignment wins, as it does when
 * `npm run update` exports config.env.
 */
const ENTERPRISE_TAG_PREFIX = "enterprise-";

const keyOf = (line) => {
  return line.split("=")[0];
};

const isCommentLine = (line) => {
  const trimmed = line.trim();
  return trimmed.startsWith("#") || trimmed.startsWith("//");
};

/*
 * The KEY of a KEY=value line, or null, as WithConfig.sh reads it for
 * Compose and ReplacePlaceholderSecrets.js's readSettings for every other
 * step of npm start: the whitespace around it dropped, and an "export "
 * before it too. A copy, not an import: packages/Common/test-setup.sh and
 * the tests run this file on its own (MergeEnvTemplateRenames.test.js holds
 * the copy to readSettings).
 */
const assignedKeyOf = (line) => {
  if (isCommentLine(line) || !line.includes("=")) {
    return null;
  }

  return keyOf(line)
    .trim()
    .replace(/^export[ \t]+/, "");
};

// The value of a KEY=value line, without surrounding whitespace or quotes.
const unquotedValueOf = (line) => {
  const value = line.slice(line.indexOf("=") + 1).trim();

  if (
    value.length >= 2 &&
    (value[0] === '"' || value[0] === "'") &&
    value[value.length - 1] === value[0]
  ) {
    return value.slice(1, -1);
  }

  return value;
};

/*
 * Pure: config.env's lines in, the lines with every APP_TAG moved to its
 * enterprise- tag out, plus what changed. Nothing changes unless
 * IS_ENTERPRISE_EDITION is "true"; an empty APP_TAG and one that already
 * starts with "enterprise-" are left alone, so a second run changes nothing.
 * Comments and every other line are returned untouched.
 */
const pinEnterpriseImageTag = (lines) => {
  let isEnterpriseEditionRequested = false;

  for (const line of lines) {
    if (assignedKeyOf(line) === "IS_ENTERPRISE_EDITION") {
      isEnterpriseEditionRequested = unquotedValueOf(line) === "true";
    }
  }

  const changes = [];

  if (!isEnterpriseEditionRequested) {
    return { lines: [...lines], changes };
  }

  const pinnedLines = lines.map((line) => {
    if (assignedKeyOf(line) !== "APP_TAG") {
      return line;
    }

    const tag = unquotedValueOf(line);

    if (!tag || tag.toLowerCase().startsWith(ENTERPRISE_TAG_PREFIX)) {
      return line;
    }

    // Insert the prefix in front of the value, inside any opening quote.
    const valueStart = line.indexOf("=") + 1;
    const rawValue = line.slice(valueStart);
    const leadingWhitespace = rawValue.length - rawValue.trimStart().length;
    const opening = rawValue[leadingWhitespace];
    const insertAt =
      valueStart +
      leadingWhitespace +
      (opening === '"' || opening === "'" ? 1 : 0);

    changes.push({ from: tag, to: `${ENTERPRISE_TAG_PREFIX}${tag}` });

    return `${line.slice(0, insertAt)}${ENTERPRISE_TAG_PREFIX}${line.slice(insertAt)}`;
  });

  return { lines: pinnedLines, changes };
};

// The notice printed when pinEnterpriseImageTag changed APP_TAG.
const describeEnterpriseImageTagChanges = (changes) => {
  const changed = changes
    .map((change) => {
      return `${change.from} to ${change.to}`;
    })
    .join(", ");

  return (
    `IS_ENTERPRISE_EDITION=true in config.env, so APP_TAG was changed from ${changed} to keep the Enterprise Edition. ` +
    "The image APP_TAG pulls now decides the edition, and the Community image (APP_TAG=release) refuses to start with " +
    "IS_ENTERPRISE_EDITION=true rather than silently stop SCIM provisioning and audit logging. " +
    "The Enterprise Edition is licensed under the OneUptime Enterprise License (ee/LICENSE): production use requires " +
    "a subscription, and an unlicensed install runs a 14-day trial for evaluation. " +
    "To run the Community Edition instead, set IS_ENTERPRISE_EDITION=false and APP_TAG=release in config.env."
  );
};

/*
 * The template's comment that explains the setting on line `index`: the
 * run of comment lines right above it, past the settings of its group
 * between them. { start, end }, end not included; start === end for none.
 */
const commentAboveOf = (lines, index) => {
  let at = index - 1;

  while (at >= 0 && lines[at].trim() !== "" && !isCommentLine(lines[at])) {
    at--;
  }

  const end = at + 1;

  while (at >= 0 && isCommentLine(lines[at])) {
    at--;
  }

  return { start: at + 1, end: end };
};

/*
 * The lines the merge appends for the template's lines at `indexes`: a
 * header naming the release, then each setting under the template's
 * comment that explains it, said once for settings that share it.
 */
const addedLinesOf = (templateLines, indexes, release) => {
  const lines = [
    release
      ? `# --- Added by npm run update to ${release} ---`
      : "# --- Added from config.example.env ---",
  ];
  let lastComment = null;

  for (const index of indexes) {
    const comment = commentAboveOf(templateLines, index);
    const commentKey = `${comment.start}:${comment.end}`;

    if (commentKey !== lastComment) {
      // A blank line before each group, the first one's apart from the header.
      lines.push("");
      lines.push.apply(lines, templateLines.slice(comment.start, comment.end));
      lastComment = commentKey;
    }

    lines.push(templateLines[index]);
  }

  return lines;
};

/*
 * Pure: the template's and config.env's contents in, the merged config.env
 * out, plus what the merge carried over, added or changed. init() below
 * does the file I/O. `options.release`: the release npm run update is
 * updating to, which the header above the added settings names.
 *
 * Each setting the template gained is appended under one header, with the
 * comment the template explains it by (#12878), and its name is returned in
 * `added`, so npm run update can say what it added. `noLongerRead`: the
 * settings config.env holds that a release removed (REMOVED_SETTINGS),
 * reported and never deleted: the line is the operator's.
 */
const mergeEnvTemplate = (templateContents, envContents, options) => {
  const release = (options && options.release) || null;
  const linesInTemplate = templateContents.split("\n");
  const linesInEnv = envContents.split("\n");

  /*
   * Whether config.env sets `key`, under the name Compose reads it by:
   * "HOST = x", "  HOST=x" and "export HOST=x" all set HOST. Compared as
   * written, such a line was no HOST, so the merge appended the template's
   * HOST=localhost after it, and WithConfig.sh, where the last line of a
   * name wins, handed Compose localhost: npm run update reset the address
   * of an install that had one.
   */
  const hasKey = (key) => {
    return linesInEnv.some((envLine) => {
      return (
        keyOf(envLine) === key || (key !== "" && assignedKeyOf(envLine) === key)
      );
    });
  };

  const carriedOver = [];
  const added = [];
  const addedIndexes = [];

  for (let index = 0; index < linesInTemplate.length; index++) {
    const line = linesInTemplate[index];

    // this is a comment, ignore.
    if (line.startsWith("//")) {
      continue;
    }

    // comment. Ignore.
    if (line.startsWith("#")) {
      continue;
    }

    // if the line is present in template but is not present in env file then add it to the env file. We assume, values in template file are default values.
    if (line.split("=").length > 0) {
      const key = keyOf(line);

      // A blank line, or one that sets nothing, is no setting to add.
      if (
        key.trim() === "" ||
        !line.includes("=") ||
        hasKey(key) ||
        added.indexOf(key) !== -1
      ) {
        continue;
      }

      /*
       * The key is missing under its new name but present under its old one:
       * the user already has a value, and it is not ours to overwrite with a
       * template default.
       */
      const oldName = RENAMED_FROM[key];

      if (oldName && hasKey(oldName)) {
        carriedOver.push(`${oldName} (kept in place of ${key})`);
        continue;
      }

      added.push(key);
      addedIndexes.push(index);
    }
  }

  const noLongerRead = removedSettingsIn(
    linesInEnv.map(assignedKeyOf).filter((key) => {
      return key !== null;
    }),
  );

  if (addedIndexes.length > 0) {
    // After config.env's last line, with its final newline kept.
    const endsWithNewline =
      linesInEnv.length > 0 && linesInEnv[linesInEnv.length - 1] === "";

    if (endsWithNewline) {
      linesInEnv.pop();
    }

    if (
      linesInEnv.length > 0 &&
      linesInEnv[linesInEnv.length - 1].trim() !== ""
    ) {
      linesInEnv.push("");
    }

    linesInEnv.push.apply(
      linesInEnv,
      addedLinesOf(linesInTemplate, addedIndexes, release),
    );

    if (endsWithNewline) {
      linesInEnv.push("");
    }
  }

  /*
   * After the merge, so an APP_TAG the merge just appended from the template
   * is moved to the Enterprise image too.
   */
  const pinned = pinEnterpriseImageTag(linesInEnv);

  return {
    contents: pinned.lines.join("\n"),
    carriedOver,
    added,
    noLongerRead,
    imageTagChanges: pinned.changes,
  };
};

// What the merge added, by name, for npm run update and init() to say.
const describeAddedSettings = (added) => {
  const names =
    added.length <= 1
      ? added.join("")
      : `${added.slice(0, -1).join(", ")} and ${added[added.length - 1]}`;

  return added.length === 1
    ? `Added the setting config.example.env gained to config.env, with its default and the comment that explains it: ${names}. Your own values stay.`
    : `Added ${added.length} settings config.example.env gained to config.env, each with its default and the comment that explains it: ${names}. Your own values stay.`;
};

// A setting config.env holds that a release removed (REMOVED_SETTINGS).
const describeNoLongerRead = (removed) => {
  return `${removed.name} in config.env does nothing any more: ${removed.why} ${removed.lastShippedIn} was the last release with it. You can delete its line.`;
};

/*
 * Merges config.example.env into config.env, in `options.cwd` (the folder
 * it runs in), and says what it added. config.env is written only when the
 * merge changed it, and whole or not at all (WriteConfig.js, #13029): a
 * full disk throws, and leaves it as it was.
 */
const init = (options) => {
  const given = options || {};
  const cwd = given.cwd || ".";
  const log = given.log || console.log;
  const configPath = path.join(cwd, "config.env");
  const template = fs.readFileSync(
    path.join(cwd, "config.example.env"),
    "utf8",
  );
  const env = fs.readFileSync(configPath, "utf8");

  const merged = mergeEnvTemplate(template, env);

  if (merged.carriedOver.length > 0) {
    log(
      `Kept ${merged.carriedOver.length} renamed setting(s) at their existing values: ${merged.carriedOver.join(", ")}.`,
    );
  }

  if (merged.imageTagChanges.length > 0) {
    log(describeEnterpriseImageTagChanges(merged.imageTagChanges));
  }

  if (merged.added.length > 0) {
    log(describeAddedSettings(merged.added));
  }

  for (const removed of merged.noLongerRead) {
    log(describeNoLongerRead(removed));
  }

  if (merged.contents !== env) {
    writeFileAtomically(configPath, merged.contents);
  }
};

/*
 * Run as a script (`node ./Scripts/Install/MergeEnvTemplate.js` from the
 * repository root, by Scripts/Install/configure.sh and
 * packages/Home/Scripts/Install.sh). Requiring it, as the tests do, only
 * exports the functions.
 */
if (require.main === module) {
  init();
}

module.exports = {
  RENAMED_FROM,
  REMOVED_SETTINGS,
  removedSettingsIn,
  ENTERPRISE_TAG_PREFIX,
  pinEnterpriseImageTag,
  describeEnterpriseImageTagChanges,
  describeAddedSettings,
  describeNoLongerRead,
  mergeEnvTemplate,
  init,
};
