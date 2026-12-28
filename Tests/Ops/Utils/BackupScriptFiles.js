"use strict";

/**
 * The Scripts/Install files backup.sh and restore.sh need beside them in a
 * throwaway copy of an install: those they source (`.
 * ./Scripts/Install/BackupDumps.sh`), run (`sh ./Scripts/Install/WithConfig.sh`)
 * or hand a container (`< ./Scripts/Install/ClearPermissionCaches.sh`), and
 * those that these name in turn. Read from the scripts themselves, so a
 * script that starts sourcing another file needs no suite changed.
 *
 * RestoreRuntime.test.js and ClickhouseBackupRuntime.test.js each copied a
 * list of their own, which went without BackupVerify.sh once backup.sh
 * sourced it (#12907): backup.sh stopped there, before it dumped anything.
 * They skip without RUN_COMPOSE_DATABASE_RUNTIME_TESTS, so only Ops Config
 * Test ran them. BackupRestoreScripts.test.js, which runs on every run,
 * copies with this too, so what its tests run in is what those get.
 *
 * The Node.js scripts the two run (the report to OneUptime, the backup's key
 * check) are not copied: each suite stubs node.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const SCRIPTS = ["backup.sh", "restore.sh"];
// A shell script of Scripts/Install, named from the install's folder.
const INSTALL_SCRIPT = /\.\/Scripts\/Install\/([\w.-]+\.sh)\b/g;
// A line that is only a comment, such as a `# shellcheck source=` directive.
const COMMENT_LINE = /^\s*#/;

/** The Scripts/Install files backup.sh and restore.sh need, in order of name. */
function backupScriptFiles() {
  const found = new Set();
  const pending = SCRIPTS.slice();

  while (pending.length > 0) {
    const text = fs.readFileSync(path.join(REPO_ROOT, pending.pop()), "utf8");

    for (const line of text.split("\n")) {
      if (COMMENT_LINE.test(line)) {
        continue;
      }

      for (const match of line.matchAll(INSTALL_SCRIPT)) {
        if (!found.has(match[1])) {
          found.add(match[1]);
          pending.push(path.join("Scripts", "Install", match[1]));
        }
      }
    }
  }

  return Array.from(found).sort();
}

/** Copies them into the throwaway install at `directory`, under Scripts/Install. */
function copyBackupScriptFiles(directory) {
  const target = path.join(directory, "Scripts", "Install");

  fs.mkdirSync(target, { recursive: true });

  for (const file of backupScriptFiles()) {
    fs.copyFileSync(
      path.join(REPO_ROOT, "Scripts", "Install", file),
      path.join(target, file),
    );
  }
}

module.exports = {
  backupScriptFiles,
  copyBackupScriptFiles,
};
