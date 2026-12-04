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
