"use strict";

/*
 * File systems the install scripts' tests hand them in place of fs, for
 * what no test can make happen on its own: config.env as another user of
 * the server sees it.
 */

const fs = require("fs");
const path = require("path");

// The users of the server these file systems know of.
const USERS = { alice: 1000, bob: 1001 };
const PASSWD = [
  "root:x:0:0:root:/root:/bin/bash",
  "alice:x:1000:1000:Alice:/home/alice:/bin/bash",
  "bob:x:1001:1001::/home/bob:/bin/sh",
  "",
].join("\n");

const denied = (syscall, file) => {
  return Object.assign(
    new Error(`EACCES: permission denied, ${syscall} '${file}'`),
    { code: "EACCES", syscall: syscall, path: file },
  );
};

/*
 * fs, with config.env in `folder` alice's and private to her (mode 600),
 * as any other user sees it: stat names her, and reading it is denied
 * (#13038). Pass `uid: USERS.bob` beside it, as the user who runs the
 * script.
 */
const othersConfig = (folder) => {
  const configPath = path.join(folder, "config.env");

  return Object.assign({}, fs, {
    statSync: (file, options) => {
      const stats = fs.statSync(file, options);

      return file === configPath
        ? Object.assign(stats, { uid: USERS.alice, mode: 0o100600 })
        : stats;
    },
    accessSync: (file, mode) => {
      if (file === configPath) {
        throw denied("access", file);
      }

      return fs.accessSync(file, mode);
    },
    readFileSync: (file, options) => {
      if (file === "/etc/passwd") {
        return PASSWD;
      }

      if (path.resolve(String(file)) === configPath) {
        throw denied("open", file);
      }

      return fs.readFileSync(file, options);
    },
  });
};

module.exports = { USERS, othersConfig };
