"use strict";

/**
 * Scripts/Install/ConfigFileAccess.js: who can read config.env, which holds
 * every password and key of a Docker Compose install (#12881).
 *
 * npm start, npm run update and the install script make config.env private
 * (mode 600). npm start and npm run doctor warn about one other users of the
 * server can read or change, and npm run doctor -- --fix makes it private
 * when the user running it may: its owner, or root. One the user running
 * them cannot read stops them, saying whose it is and what to run.
 *
 * The file system is passed in, so owners and users no test can be are run
 * too; real files are used for what the user running the tests can do.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  CONFIG_FILE,
  PRIVATE_MODE,
  userNameOf,
  accessOf,
  unreadableFindingOf,
  sharedFindingOf,
  makePrivate,
} = require("../../Scripts/Install/ConfigFileAccess");

const PASSWD = [
  "root:x:0:0:root:/root:/bin/bash",
  "alice:x:1000:1000:Alice:/home/alice:/bin/bash",
  "bob:x:1001:1001::/home/bob:/bin/sh",
  "",
].join("\n");

const ROOT = 0;
const ALICE = 1000;
const BOB = 1001;
// A user /etc/passwd does not name, as a container's or an LDAP user can be.
const STRANGER = 4242;

const CONFIG_PATH = `/home/alice/oneuptime/${CONFIG_FILE}`;
const IS_ROOT = typeof process.getuid === "function" && process.getuid() === 0;

function failure(code, message) {
  const error = new Error(`${code}: ${message}`);
  error.code = code;
  return error;
}

/*
 * A Linux server holding config.env alone, owned by `owner` with `mode`, as
 * `uid` sees it: its owner reads it by the owner's bits, root always, and
 * everybody else by the group's and the others' bits.
 */
function server(given) {
  const state = { mode: given.mode, chmods: [] };
  const readable = () => {
    if (given.uid === ROOT) {
      return true;
    }

    if (given.uid === given.owner) {
      return (state.mode & 0o400) !== 0;
    }

    return (state.mode & 0o044) !== 0;
  };
  const fileSystem = {
    readFileSync: (filePath) => {
      if (filePath === "/etc/passwd" && given.passwd !== null) {
        return given.passwd === undefined ? PASSWD : given.passwd;
      }

      throw failure("ENOENT", `no such file or directory, open '${filePath}'`);
    },
    statSync: (filePath) => {
      if (filePath !== CONFIG_PATH) {
        throw failure(
          "ENOENT",
          `no such file or directory, stat '${filePath}'`,
        );
      }

      return {
        mode: 0o100000 | state.mode,
        uid: given.owner,
        isFile: () => {
          return true;
        },
      };
    },
    accessSync: (filePath) => {
      if (!readable()) {
        throw failure("EACCES", `permission denied, access '${filePath}'`);
      }
    },
    chmodSync: (filePath, mode) => {
      state.chmods.push(mode);

      if (given.chmodFails) {
        throw failure("EPERM", `operation not permitted, chmod '${filePath}'`);
      }

      // A Windows drive under WSL takes the call and keeps no mode.
      if (!given.keepsNoModes) {
        state.mode = mode;
      }
    },
  };

  return {
    state: state,
    options: { fileSystem: fileSystem, platform: "linux", uid: given.uid },
  };
}

// A real config.env with `mode`, in a folder of its own, and the folder.
function realConfig(mode) {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-config-access-"),
  );
  const configPath = path.join(directory, CONFIG_FILE);

  fs.writeFileSync(configPath, "HOST=localhost\n");
  fs.chmodSync(configPath, mode);

  return { directory: directory, configPath: configPath };
}

function modeOf(filePath) {
  return fs.statSync(filePath).mode & 0o777;
}

// The user running the tests, as the script names them.
function currentUserLabel() {
  const uid = process.getuid();

  return userNameOf(uid, fs) || `the user with id ${uid}`;
}

describe("the user a uid is", () => {
  test("named from /etc/passwd", () => {
    const fileSystem = server({ uid: ALICE, owner: ALICE, mode: 0o600 }).options
      .fileSystem;

    expect(userNameOf(ALICE, fileSystem)).toBe("alice");
    expect(userNameOf(BOB, fileSystem)).toBe("bob");
    expect(userNameOf(ROOT, fileSystem)).toBe("root");
  });

  test("nameless when /etc/passwd does not name them, or cannot be read", () => {
    expect(
      userNameOf(
        STRANGER,
        server({ uid: ALICE, owner: ALICE, mode: 0o600 }).options.fileSystem,
      ),
    ).toBeNull();
    expect(
      userNameOf(
        ALICE,
        server({ uid: ALICE, owner: ALICE, mode: 0o600, passwd: null }).options
          .fileSystem,
      ),
    ).toBeNull();
    expect(userNameOf(null, fs)).toBeNull();
  });
});

describe("config.env as the user running this sees it", () => {
  test("its mode, its owner, and whether they can read it", () => {
    const real = realConfig(0o640);

    try {
      expect(accessOf(real.configPath)).toEqual({
        mode: 0o640,
        ownerUid: process.getuid(),
        readable: true,
      });
    } finally {
      fs.rmSync(real.directory, { recursive: true, force: true });
    }
  });

  test("nothing when there is no config.env, or a folder by its name", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-config-access-"),
    );

    try {
      expect(accessOf(path.join(directory, CONFIG_FILE))).toBeNull();

      fs.mkdirSync(path.join(directory, CONFIG_FILE));

      expect(accessOf(path.join(directory, CONFIG_FILE))).toBeNull();
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("nothing on Windows, whose files have no such mode", () => {
    const windows = server({ uid: ALICE, owner: ALICE, mode: 0o666 });

    windows.options.platform = "win32";

    expect(accessOf(CONFIG_PATH, windows.options)).toBeNull();
    expect(sharedFindingOf(CONFIG_PATH, windows.options)).toBeNull();
    expect(
      unreadableFindingOf(CONFIG_PATH, "npm start", windows.options),
    ).toBeNull();
    expect(makePrivate(CONFIG_PATH, windows.options)).toBeNull();
    expect(windows.state.chmods).toEqual([]);
  });
});

describe("a config.env the user running this cannot read", () => {
  test("is nothing to say when they can", () => {
    expect(
      unreadableFindingOf(
        CONFIG_PATH,
        "npm start",
        server({ uid: ALICE, owner: ALICE, mode: 0o600 }).options,
      ),
    ).toBeNull();
    // Root reads every file.
    expect(
      unreadableFindingOf(
        CONFIG_PATH,
        "npm start",
        server({ uid: ROOT, owner: ALICE, mode: 0o600 }).options,
      ),
    ).toBeNull();
  });

  test("another user's: says whose it is, and that its owner runs the command, or the user takes it", () => {
    expect(
      unreadableFindingOf(
        CONFIG_PATH,
        "npm start",
        server({ uid: BOB, owner: ALICE, mode: 0o600 }).options,
      ),
    ).toEqual({
      level: "stop",
      message:
        "config.env is here, but bob cannot read it: it belongs to alice, with mode 600. It holds OneUptime's passwords and keys, so only its owner reads it.",
      fix: "Run npm start as alice, or make config.env yours: sudo chown bob config.env",
    });
  });

  test("a user /etc/passwd does not name is named by their id", () => {
    expect(
      unreadableFindingOf(
        CONFIG_PATH,
        "npm run doctor",
        server({ uid: BOB, owner: STRANGER, mode: 0o600 }).options,
      ),
    ).toEqual({
      level: "stop",
      message:
        "config.env is here, but bob cannot read it: it belongs to the user with id 4242, with mode 600. It holds OneUptime's passwords and keys, so only its owner reads it.",
      fix: "Run npm run doctor as the user with id 4242, or make config.env yours: sudo chown bob config.env",
    });
    expect(
      unreadableFindingOf(
        CONFIG_PATH,
        "npm start",
        server({ uid: STRANGER, owner: ALICE, mode: 0o600 }).options,
      ).fix,
    ).toBe(
      "Run npm start as alice, or make config.env yours: sudo chown 4242 config.env",
    );
  });

  test("the user's own, with a mode that lets nobody read it: chmod 600", () => {
    expect(
      unreadableFindingOf(
        CONFIG_PATH,
        "npm start",
        server({ uid: ALICE, owner: ALICE, mode: 0o200 }).options,
      ),
    ).toEqual({
      level: "stop",
      message: "config.env is here, but its mode, 200, lets nobody read it.",
      fix: "Run chmod 600 config.env: then only you can.",
    });
  });

  (IS_ROOT ? test.skip : test)(
    "a real one, mode 000, as its owner sees it",
    () => {
      const real = realConfig(0o000);

      try {
        expect(unreadableFindingOf(real.configPath, "npm start").message).toBe(
          "config.env is here, but its mode, 000, lets nobody read it.",
        );
      } finally {
        fs.rmSync(real.directory, { recursive: true, force: true });
      }
    },
  );
});

describe("a config.env other users of this server can read or change", () => {
  test.each([
    [0o600, null],
    [0o400, null],
    [0o700, null],
    [
      0o644,
      "Other users of this server can read config.env (mode 644), and it holds OneUptime's passwords and keys.",
    ],
    [
      0o640,
      "Other users of this server can read config.env (mode 640), and it holds OneUptime's passwords and keys.",
    ],
    [
      0o664,
      "Other users of this server can read and change config.env (mode 664), and it holds OneUptime's passwords and keys.",
    ],
    [
      0o666,
      "Other users of this server can read and change config.env (mode 666), and it holds OneUptime's passwords and keys.",
    ],
    [
      0o620,
      "Other users of this server can change config.env (mode 620), and it holds OneUptime's passwords and keys.",
    ],
  ])("mode %o, as its owner sees it: %p", (mode, message) => {
    const found = sharedFindingOf(
      CONFIG_PATH,
      server({ uid: ALICE, owner: ALICE, mode: mode }).options,
    );

    if (message === null) {
      expect(found).toBeNull();
      return;
    }

    expect(found).toEqual({
      level: "warn",
      message: message,
      fix: "Run chmod 600 config.env, or npm run doctor -- --fix, so only you can.",
    });
  });

  test("as root sees another user's: root can make it private, and then only its owner and root run npm start", () => {
    expect(
      sharedFindingOf(
        CONFIG_PATH,
        server({ uid: ROOT, owner: ALICE, mode: 0o644 }).options,
      ),
    ).toEqual({
      level: "warn",
      message:
        "Users of this server other than alice can read config.env (mode 644), and it holds OneUptime's passwords and keys.",
      fix: "Run chmod 600 config.env, or npm run doctor -- --fix, so only alice and root can, then run npm start as alice or root.",
    });
  });

  test("as another user sees it: only its owner or root can change that, and then that user cannot run npm start here", () => {
    expect(
      sharedFindingOf(
        CONFIG_PATH,
        server({ uid: BOB, owner: ALICE, mode: 0o664 }).options,
      ),
    ).toEqual({
      level: "warn",
      message:
        "Users of this server other than alice can read and change config.env (mode 664), and it holds OneUptime's passwords and keys.",
      fix: "Only alice or root can change that: as alice, run chmod 600 config.env. Then only alice and root can run npm start here.",
    });
  });

  test("is not said of one the user cannot read: that stops the command, and says so", () => {
    expect(
      sharedFindingOf(
        CONFIG_PATH,
        server({ uid: BOB, owner: ALICE, mode: 0o620 }).options,
      ),
    ).toBeNull();
  });

  test("a real one, mode 644", () => {
    const real = realConfig(0o644);

    try {
      expect(sharedFindingOf(real.configPath).message).toBe(
        "Other users of this server can read config.env (mode 644), and it holds OneUptime's passwords and keys.",
      );
    } finally {
      fs.rmSync(real.directory, { recursive: true, force: true });
    }
  });
});

describe("making config.env private", () => {
  test("a real one others can read becomes its owner's alone, mode 600", () => {
    const real = realConfig(0o664);

    try {
      expect(makePrivate(real.configPath)).toEqual({
        changed: true,
        line: `Made config.env private: only ${currentUserLabel()} can read and change it now (mode 600).`,
      });
      expect(modeOf(real.configPath)).toBe(PRIVATE_MODE);
      expect(fs.readFileSync(real.configPath, "utf8")).toBe("HOST=localhost\n");
      expect(sharedFindingOf(real.configPath)).toBeNull();
    } finally {
      fs.rmSync(real.directory, { recursive: true, force: true });
    }
  });

  test("one already private, or none, is left alone, and nothing is said", () => {
    const real = realConfig(0o600);

    try {
      expect(makePrivate(real.configPath)).toBeNull();
      expect(modeOf(real.configPath)).toBe(0o600);
      expect(
        makePrivate(path.join(real.directory, "no-such-config.env")),
      ).toBeNull();
    } finally {
      fs.rmSync(real.directory, { recursive: true, force: true });
    }
  });

  test("another user's is not touched: only its owner or root may", () => {
    const bob = server({ uid: BOB, owner: ALICE, mode: 0o644 });

    expect(makePrivate(CONFIG_PATH, bob.options)).toBeNull();
    expect(bob.state.chmods).toEqual([]);
  });

  test("root makes another user's private, and it stays theirs", () => {
    const root = server({ uid: ROOT, owner: ALICE, mode: 0o644 });

    expect(makePrivate(CONFIG_PATH, root.options)).toEqual({
      changed: true,
      line: "Made config.env private: only alice can read and change it now (mode 600).",
    });
    expect(root.state.chmods).toEqual([0o600]);
    expect(root.state.mode).toBe(0o600);
  });

  test("says why when chmod fails", () => {
    const alice = server({
      uid: ALICE,
      owner: ALICE,
      mode: 0o644,
      chmodFails: true,
    });

    expect(makePrivate(CONFIG_PATH, alice.options)).toEqual({
      changed: false,
      line: `config.env could not be made private (EPERM: operation not permitted, chmod '${CONFIG_PATH}').`,
    });
  });

  test("says so when the file system keeps no permissions, as a Windows drive under WSL", () => {
    const alice = server({
      uid: ALICE,
      owner: ALICE,
      mode: 0o777,
      keepsNoModes: true,
    });

    expect(makePrivate(CONFIG_PATH, alice.options)).toEqual({
      changed: false,
      line: "chmod 600 config.env changed nothing: the file system it is on keeps no permissions, as a Windows drive under WSL does. Keep the oneuptime folder on a Linux file system.",
    });
    expect(alice.state.chmods).toEqual([0o600]);
  });
});
