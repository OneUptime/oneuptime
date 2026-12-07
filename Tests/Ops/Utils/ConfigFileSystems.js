"use strict";

/*
 * File systems the install scripts' tests hand them in place of fs, for
 * what no test can make happen on its own: config.env as another user of
 * the server sees it, and a disk that fills up as config.env is written.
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

// ENOSPC, as Node.js gives it: a write names no file, a copy both.
const noSpace = (syscall, from, to) => {
  return Object.assign(
    new Error(
      `ENOSPC: no space left on device, ${syscall}${to ? ` '${from}' -> '${to}'` : ""}`,
    ),
    { code: "ENOSPC", syscall: syscall },
  );
};

// What a full disk lets through of `data`: its first half.
const halfOf = (data) => {
  return typeof data === "string"
    ? data.slice(0, Math.floor(data.length / 2))
    : data.subarray(0, Math.floor(data.length / 2));
};

/*
 * fs on a disk that fills up as config.env is written (#13029): the first
 * `room` writes of config.env, of its copies and of its temporary files go
 * through - a copy (copyFileSync) or a write (writeFileSync, to a path or
 * to an open file) - and each after them writes the first half of what it
 * was given, as a full disk does, then fails with ENOSPC. Other files are
 * written as fs writes them. `failed` counts the writes that failed. fs's
 * own functions are taken as they are when it is made, so onFullDisk can
 * put these in their place.
 */
const fullDisk = (options) => {
  const given = options || {};
  const real = {
    openSync: fs.openSync,
    closeSync: fs.closeSync,
    copyFileSync: fs.copyFileSync,
    writeFileSync: fs.writeFileSync,
    readFileSync: fs.readFileSync,
  };
  const opened = new Map();
  const disk = { failed: 0 };
  let room = given.room === undefined ? 0 : given.room;

  const ofConfig = (file) => {
    return path.basename(String(file)).startsWith("config.env");
  };

  const fits = () => {
    if (room > 0) {
      room -= 1;
      return true;
    }

    disk.failed += 1;
    return false;
  };

  return Object.assign(disk, fs, {
    openSync: (file, flags, mode) => {
      const descriptor = real.openSync.call(fs, file, flags, mode);

      opened.set(descriptor, String(file));
      return descriptor;
    },
    closeSync: (descriptor) => {
      opened.delete(descriptor);
      return real.closeSync.call(fs, descriptor);
    },
    copyFileSync: (from, to, mode) => {
      if (!ofConfig(to) || fits()) {
        return real.copyFileSync.call(fs, from, to, mode);
      }

      real.writeFileSync.call(
        fs,
        to,
        halfOf(real.readFileSync.call(fs, from)),
        {
          flag: "wx",
        },
      );
      throw noSpace("copyfile", from, to);
    },
    writeFileSync: (file, data, writeOptions) => {
      const named = typeof file === "number" ? opened.get(file) : file;

      if (!ofConfig(named) || fits()) {
        return real.writeFileSync.call(fs, file, data, writeOptions);
      }

      real.writeFileSync.call(fs, file, halfOf(data), writeOptions);
      throw noSpace("write");
    },
  });
};

/*
 * Runs `body` with fs itself on a full disk (fullDisk), for the scripts
 * that write with fs rather than a file system they are given; fs is as it
 * was again after it. Returns what `body` returned, or resolves to it.
 */
const onFullDisk = (body, options) => {
  const disk = fullDisk(options);
  const names = ["openSync", "closeSync", "copyFileSync", "writeFileSync"];
  const before = {};

  for (const name of names) {
    before[name] = fs[name];
    fs[name] = disk[name];
  }

  const restore = () => {
    for (const name of names) {
      fs[name] = before[name];
    }
  };

  let result;

  try {
    result = body(disk);
  } catch (error) {
    restore();
    throw error;
  }

  if (result && typeof result.then === "function") {
    return result.then(
      (value) => {
        restore();
        return value;
      },
      (error) => {
        restore();
        throw error;
      },
    );
  }

  restore();
  return result;
};

/*
 * A stand-in file system that holds config.env in memory - readFileSync
 * and writeFileSync of a path - made to take the way WriteConfig.js writes
 * it, whole or not at all (#13029): what is written to a temporary file
 * reaches the stand-in's own writeFileSync, for config.env, as that file is
 * renamed over it. So what the stand-in records, and the failures it is
 * told to make, stay as they were. Returns the stand-in.
 */
const writtenWhole = (fileSystem) => {
  const writeFile = fileSystem.writeFileSync;
  const open = new Map();
  const closed = new Map();
  let descriptors = 100;

  return Object.assign(fileSystem, {
    realpathSync: (file) => {
      return String(file);
    },
    statSync: () => {
      return { mode: 0o100600, uid: 0, gid: 0 };
    },
    accessSync: () => {
      return undefined;
    },
    openSync: (file) => {
      descriptors += 1;
      open.set(descriptors, { file: String(file), text: "" });
      return descriptors;
    },
    fchmodSync: () => {
      return undefined;
    },
    fchownSync: () => {
      return undefined;
    },
    fsyncSync: () => {
      return undefined;
    },
    closeSync: (descriptor) => {
      const written = open.get(descriptor);

      open.delete(descriptor);

      if (written) {
        closed.set(written.file, written.text);
      }
    },
    writeFileSync: (target, text, options) => {
      if (typeof target === "number") {
        open.get(target).text += String(text);
        return undefined;
      }

      return writeFile(target, text, options);
    },
    renameSync: (from, to) => {
      const text = closed.get(String(from));

      closed.delete(String(from));
      return writeFile(to, text);
    },
    unlinkSync: (file) => {
      closed.delete(String(file));
    },
  });
};

module.exports = { USERS, othersConfig, fullDisk, onFullDisk, writtenWhole };
