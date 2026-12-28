"use strict";

/**
 * How config.env is rewritten (Scripts/Install/WriteConfig.js, #12826): a
 * copy of the old file first, then the new text whole or not at all, so a
 * full disk or a process stopped halfway never leaves config.env cut short.
 * Every test runs on real files in a folder of its own; a failing disk is a
 * file system that fails partway through, as a full one does.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  backupPathOf,
  backUpConfig,
  writeFileAtomically,
  rewriteConfig,
  configWriter,
  notWrittenReasonOf,
  notWrittenFixOf,
} = require("../../Scripts/Install/WriteConfig");

const NOW = new Date("2026-12-04T10:00:07.000Z");
const OLD = [
  "HOST=oneuptime.example.com",
  `DATABASE_PASSWORD=${"c".repeat(64)}`,
  `ENCRYPTION_SECRET=${"b".repeat(64)}`,
  "",
].join("\n");
const NEW = OLD.replace(
  "HOST=oneuptime.example.com",
  "HOST=status.example.com",
);

let folder;

beforeEach(() => {
  folder = fs.mkdtempSync(path.join(os.tmpdir(), "write-config-"));
});

afterEach(() => {
  fs.rmSync(folder, { recursive: true, force: true });
});

const configIn = (contents, mode) => {
  const file = path.join(folder, "config.env");

  fs.writeFileSync(file, contents);
  fs.chmodSync(file, mode === undefined ? 0o600 : mode);

  return file;
};

const modeOf = (file) => {
  return fs.statSync(file).mode & 0o777;
};

const filesIn = () => {
  return fs.readdirSync(folder).sort();
};

// The disk filling up: ENOSPC, as write(2) gives it.
const diskFull = (syscall) => {
  return Object.assign(
    new Error(`ENOSPC: no space left on device, ${syscall}`),
    { code: "ENOSPC", syscall: syscall },
  );
};

/*
 * fs, except that writing a file writes its first half and then fails as a
 * full disk does.
 */
const failingHalfway = () => {
  return Object.assign({}, fs, {
    writeFileSync: (target, contents) => {
      if (typeof target === "number") {
        fs.writeSync(target, String(contents).slice(0, contents.length / 2));
        throw diskFull("write");
      }

      return fs.writeFileSync(target, contents);
    },
    copyFileSync: (from, to, flags) => {
      fs.writeFileSync(to, fs.readFileSync(from, "utf8").slice(0, 10), {
        flag: flags & fs.constants.COPYFILE_EXCL ? "wx" : "w",
      });
      throw diskFull("copyfile");
    },
  });
};

describe("the backup", () => {
  test("is named for the time in UTC, beside config.env", () => {
    expect(backupPathOf("/srv/oneuptime/config.env", NOW)).toBe(
      "/srv/oneuptime/config.env.bak-20261204-100007",
    );
  });

  test("holds what config.env held, with its permissions", () => {
    const file = configIn(OLD, 0o600);
    const backup = backUpConfig(file, { now: NOW });

    expect(backup).toBe(path.join(folder, "config.env.bak-20261204-100007"));
    expect(fs.readFileSync(backup, "utf8")).toBe(OLD);
    expect(modeOf(backup)).toBe(0o600);
  });

  test("a second backup in the same second keeps the first", () => {
    const file = configIn(OLD);
    const first = backUpConfig(file, { now: NOW });

    fs.writeFileSync(file, NEW);

    const second = backUpConfig(file, { now: NOW });

    expect(second).toBe(`${first}-2`);
    expect(fs.readFileSync(first, "utf8")).toBe(OLD);
    expect(fs.readFileSync(second, "utf8")).toBe(NEW);
  });

  test("a full disk leaves no partial copy, and says so", () => {
    const file = configIn(OLD);

    expect(() => {
      backUpConfig(file, { now: NOW, fileSystem: failingHalfway() });
    }).toThrow(expect.objectContaining({ code: "ENOSPC" }));
    expect(filesIn()).toEqual(["config.env"]);
  });
});

describe("writing config.env whole or not at all", () => {
  test("the new text replaces the old, with the file's permissions, and no file is left beside it", () => {
    const file = configIn(OLD, 0o640);
    const umask = process.umask(0o077);

    try {
      writeFileAtomically(file, NEW);
    } finally {
      process.umask(umask);
    }

    expect(fs.readFileSync(file, "utf8")).toBe(NEW);
    expect(modeOf(file)).toBe(0o640);
    expect(filesIn()).toEqual(["config.env"]);
  });

  test("a full disk partway through leaves config.env as it was, and no temporary file", () => {
    const file = configIn(OLD);

    expect(() => {
      writeFileAtomically(file, NEW, { fileSystem: failingHalfway() });
    }).toThrow(expect.objectContaining({ code: "ENOSPC" }));
    expect(fs.readFileSync(file, "utf8")).toBe(OLD);
    expect(filesIn()).toEqual(["config.env"]);
  });

  test.each([
    ["fsyncSync", "EIO"],
    ["renameSync", "EXDEV"],
    ["closeSync", "EIO"],
  ])("a %s that fails (%s) leaves config.env as it was", (method, code) => {
    const file = configIn(OLD);
    const fileSystem = Object.assign({}, fs, {
      [method]: (...args) => {
        // The folder's own fsync, after the rename, may fail quietly.
        if (method === "fsyncSync" || method === "closeSync") {
          fs[method](...args);
        }

        throw Object.assign(new Error(code), { code: code });
      },
    });

    expect(() => {
      writeFileAtomically(file, NEW, { fileSystem: fileSystem });
    }).toThrow(expect.objectContaining({ code: code }));
    expect(fs.readFileSync(file, "utf8")).toBe(OLD);
    expect(filesIn()).toEqual(["config.env"]);
  });

  test("a config.env that links to a file elsewhere is written there, and stays a link", () => {
    const elsewhere = fs.mkdtempSync(
      path.join(os.tmpdir(), "write-config-real-"),
    );

    try {
      const real = path.join(elsewhere, "oneuptime.env");
      const link = path.join(folder, "config.env");

      fs.writeFileSync(real, OLD);
      fs.chmodSync(real, 0o600);
      fs.symlinkSync(real, link);

      writeFileAtomically(link, NEW);

      expect(fs.lstatSync(link).isSymbolicLink()).toBe(true);
      expect(fs.readFileSync(real, "utf8")).toBe(NEW);
      expect(modeOf(real)).toBe(0o600);
      expect(fs.readdirSync(elsewhere)).toEqual(["oneuptime.env"]);
    } finally {
      fs.rmSync(elsewhere, { recursive: true, force: true });
    }
  });

  // root may write any file, so only another user can see the refusal.
  (process.getuid && process.getuid() === 0 ? test.skip : test)(
    "a config.env this user may not write is not replaced, even in a folder it may write",
    () => {
      const file = configIn(OLD, 0o400);

      expect(() => {
        writeFileAtomically(file, NEW);
      }).toThrow(expect.objectContaining({ code: "EACCES" }));
      expect(fs.readFileSync(file, "utf8")).toBe(OLD);
      expect(filesIn()).toEqual(["config.env"]);
    },
  );

  test("a new file is created as fs.writeFileSync creates one", () => {
    const file = path.join(folder, "config.env");

    writeFileAtomically(file, NEW);

    expect(fs.readFileSync(file, "utf8")).toBe(NEW);
    expect(filesIn()).toEqual(["config.env"]);
  });

  test("a new file takes the mode it is given, as fs.writeFileSync does: config.env made private from the start (#13029)", () => {
    const file = path.join(folder, "config.env");

    writeFileAtomically(file, NEW, { mode: 0o600 });

    expect(fs.readFileSync(file, "utf8")).toBe(NEW);
    expect(modeOf(file)).toBe(0o600);
  });

  test("a file that is there keeps its own mode, whatever mode is given", () => {
    const file = configIn(OLD, 0o640);

    writeFileAtomically(file, NEW, { mode: 0o600 });

    expect(modeOf(file)).toBe(0o640);
  });

  test("a new file is created privately with mode 0600 even under a permissive umask and ignores pre-existing predictable temp symlinks", () => {
    const file = path.join(folder, "config.env");
    const decoy = path.join(folder, "decoy.txt");
    const predictableTmp = path.join(folder, `config.env.tmp-${process.pid}`);

    fs.writeFileSync(decoy, "untouched");
    fs.symlinkSync(decoy, predictableTmp);

    const umask = process.umask(0o000);

    try {
      writeFileAtomically(file, NEW);
    } finally {
      process.umask(umask);
    }

    expect(fs.readFileSync(file, "utf8")).toBe(NEW);
    expect(modeOf(file)).toBe(0o600);
    expect(fs.readFileSync(decoy, "utf8")).toBe("untouched");
  });
});

describe("configWriter: one command's writes, with one copy (#13029)", () => {
  test("the first write keeps a copy of config.env as the command found it; the ones after it keep none", () => {
    const file = configIn(OLD);
    const writer = configWriter({ now: NOW });
    const NEWER = NEW.replace("status.example.com", "oneuptime.example.org");

    expect(writer.backupPath).toBeNull();

    writer.write(file, NEW);
    writer.write(file, NEWER);

    expect(writer.backupPath).toBe(`${file}.bak-20261204-100007`);
    expect(fs.readFileSync(writer.backupPath, "utf8")).toBe(OLD);
    expect(fs.readFileSync(file, "utf8")).toBe(NEWER);
    expect(filesIn()).toEqual(["config.env", "config.env.bak-20261204-100007"]);
  });

  test("a first write that fails keeps no copy, and throws what failed", () => {
    const file = configIn(OLD);
    const writer = configWriter({
      now: NOW,
      fileSystem: Object.assign({}, failingHalfway(), {
        copyFileSync: fs.copyFileSync,
      }),
    });

    expect(() => {
      writer.write(file, NEW);
    }).toThrow(expect.objectContaining({ code: "ENOSPC" }));
    expect(writer.backupPath).toBeNull();
    expect(fs.readFileSync(file, "utf8")).toBe(OLD);
    expect(filesIn()).toEqual(["config.env"]);
  });
});

describe("why config.env could not be written, and what to do (#13029)", () => {
  const failed = (code, message) => {
    return Object.assign(new Error(message || `${code}: it failed`), {
      code: code,
    });
  };

  test.each([
    [
      "ENOSPC",
      "the disk it is on is full (ENOSPC)",
      "Free up space on that disk, then run npm run update again.",
    ],
    [
      "EDQUOT",
      "the disk quota of this user is used up (EDQUOT)",
      "Free up space on that disk, then run npm run update again.",
    ],
    [
      "EACCES",
      "this user may not write it (EACCES)",
      "Run npm run update again as the user that owns config.env and its folder.",
    ],
    [
      "EPERM",
      "this user may not write it (EPERM)",
      "Run npm run update again as the user that owns config.env and its folder.",
    ],
    [
      "EROFS",
      "it is on a file system that is read-only (EROFS)",
      "Make config.env writable, then run npm run update again.",
    ],
  ])("%s: %s", (code, reason, fix) => {
    expect(notWrittenReasonOf(failed(code))).toBe(reason);
    expect(notWrittenFixOf(failed(code), "npm run update")).toBe(fix);
  });

  test("anything else: what the error says", () => {
    expect(notWrittenReasonOf(failed("EIO", "EIO: i/o error, write"))).toBe(
      "EIO: i/o error, write",
    );
    expect(notWrittenFixOf(failed("EIO"), "npm run config -- set")).toBe(
      "Make config.env writable, then run npm run config -- set again.",
    );
  });
});

describe("rewriteConfig: a backup, then the new text", () => {
  test("keeps the old text in the backup and writes the new", () => {
    const file = configIn(OLD);
    const written = rewriteConfig(file, NEW, { now: NOW });

    expect(written.backupPath).toBe(`${file}.bak-20261204-100007`);
    expect(fs.readFileSync(written.backupPath, "utf8")).toBe(OLD);
    expect(fs.readFileSync(file, "utf8")).toBe(NEW);
  });

  test("on a full disk, config.env is as it was and no backup or temporary file is left", () => {
    const file = configIn(OLD);
    // The copy fits; the new text does not.
    const fileSystem = Object.assign({}, failingHalfway(), {
      copyFileSync: fs.copyFileSync,
    });

    expect(() => {
      rewriteConfig(file, NEW, { now: NOW, fileSystem: fileSystem });
    }).toThrow(expect.objectContaining({ code: "ENOSPC" }));
    expect(fs.readFileSync(file, "utf8")).toBe(OLD);
    expect(filesIn()).toEqual(["config.env"]);
  });
});
