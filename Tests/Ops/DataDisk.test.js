"use strict";

/**
 * Scripts/Install/DataDisk.js: the disk Docker keeps OneUptime's data on.
 * npm start says when Docker's data root is on a disk under 100 GB while a
 * larger one is mounted, and names the guide's section that gives the data
 * a disk of its own (#12919). Preflight.test.js runs it through npm start's
 * checks, with the share of the disk free that npm start and the doctor
 * say; these hold its parts.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  DATA_DISK_URL,
  SMALL_DISK_BYTES,
  LOW_FREE_SHARE,
  disksOf,
  diskAt,
  mountedDisks,
  largerDiskOf,
  dataDiskFindings,
} = require("../../Scripts/Install/DataDisk");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const GUIDE = path.join(
  REPO_ROOT,
  "packages",
  "App",
  "FeatureSet",
  "Docs",
  "Content",
  "en",
  "installation",
  "docker-compose.md",
);
const GB = 1000 * 1000 * 1000;
const HEADER = "Filesystem 1024-blocks Used Available Capacity Mounted on";

// A df -Pk line for a disk of `total` GB with `free` GB free.
const dfLine = (device, total, free, mountPoint) => {
  const totalKb = Math.round((total * GB) / 1024);
  const freeKb = Math.round((free * GB) / 1024);

  return `${device} ${totalKb} ${totalKb - freeKb} ${freeKb} ${Math.round(((totalKb - freeKb) / totalKb) * 100)}% ${mountPoint}`;
};

const answered = (lines) => {
  return {
    status: 0,
    stdout: `${[HEADER].concat(lines).join("\n")}\n`,
    stderr: "",
  };
};

// A runCommand stub answering `df <args>` from `answers`, recording each call.
const df = (answers) => {
  const calls = [];
  const runCommand = (command, args) => {
    const line = [command].concat(args).join(" ");

    calls.push(line);

    return (
      answers[line] || {
        status: 1,
        stdout: "",
        stderr: `no answer for ${line}`,
      }
    );
  };

  return { runCommand, calls };
};

const ROOT = dfLine("/dev/nvme0n1p1", 30, 18, "/");
const DATA = dfLine("/dev/nvme1n1", 500, 490, "/data");
const OTHERS = [
  "tmpfs 3274240 0 3274240 0% /dev/shm",
  "overlay 30831524 12000000 18831524 39% /var/lib/docker/overlay2/a1/merged",
  dfLine("/dev/loop3", 900, 900, "/snap/core22/1"),
];

describe("df's answers", () => {
  test("each line is a disk, a mount point with a space in it whole, and a line df's columns do not fit is left out", () => {
    expect(
      disksOf(
        [
          HEADER,
          "/dev/sdb1 1024 24 1000 3% /mnt/my disk",
          "not a line",
          "/dev/sdc1 - - - - /broken",
        ].join("\n"),
      ),
    ).toEqual([
      {
        device: "/dev/sdb1",
        totalBytes: 1024 * 1024,
        freeBytes: 1000 * 1024,
        mountPoint: "/mnt/my disk",
      },
    ]);
    expect(disksOf("")).toEqual([]);
  });

  test("the disk at a directory, and none where df cannot read it, as for Docker Desktop's data root", () => {
    const answers = df({ "df -Pk -- /var/lib/docker": answered([ROOT]) });

    expect(diskAt(answers.runCommand, "/var/lib/docker")).toEqual({
      device: "/dev/nvme0n1p1",
      totalBytes: Math.round((30 * GB) / 1024) * 1024,
      freeBytes: Math.round((18 * GB) / 1024) * 1024,
      mountPoint: "/",
    });
    expect(answers.calls).toEqual(["df -Pk -- /var/lib/docker"]);
    expect(diskAt(df({}).runCommand, "/var/lib/docker")).toBeNull();
    expect(diskAt(answers.runCommand, "")).toBeNull();
  });

  test("the disks mounted are those on a device of their own: not a tmpfs, Docker's own overlays or a snap's image", () => {
    const answers = df({ "df -Pkl": answered([ROOT, DATA].concat(OTHERS)) });

    expect(
      mountedDisks(answers.runCommand).map((disk) => {
        return disk.mountPoint;
      }),
    ).toEqual(["/", "/data"]);
    expect(mountedDisks(df({}).runCommand)).toEqual([]);
  });

  test("the real df answers on this machine", () => {
    const real = (command, args) => {
      return spawnSync(command, args, { encoding: "utf8" });
    };
    const root = diskAt(real, "/");

    expect(root.mountPoint).toBe("/");
    expect(root.totalBytes).toBeGreaterThanOrEqual(root.freeBytes);

    for (const disk of mountedDisks(real)) {
      expect(disk.device.startsWith("/dev/")).toBe(true);
    }
  });
});

describe("a data root on a small disk while a larger one is mounted (#12919)", () => {
  const disk = {
    device: "/dev/sda1",
    totalBytes: 30 * GB,
    freeBytes: 18 * GB,
    mountPoint: "/",
  };
  const data = {
    device: "/dev/sdb1",
    totalBytes: 500 * GB,
    freeBytes: 490 * GB,
    mountPoint: "/data",
  };
  const home = {
    device: "/dev/mapper/rl-home",
    totalBytes: 400 * GB,
    freeBytes: 395 * GB,
    mountPoint: "/home",
  };

  test("the larger disk is the one with the most free of those larger than the data root's, with more free", () => {
    expect(largerDiskOf(disk, [home, data])).toEqual(data);
    expect(largerDiskOf(disk, [home])).toEqual(home);
    // Not the data root's own disk, mounted elsewhere too.
    expect(
      largerDiskOf(disk, [Object.assign({}, data, { device: "/dev/sda1" })]),
    ).toBeNull();
    // Not one with less free, nor a smaller one.
    expect(
      largerDiskOf(disk, [Object.assign({}, data, { freeBytes: 10 * GB })]),
    ).toBeNull();
    expect(
      largerDiskOf(disk, [
        Object.assign({}, data, { totalBytes: 20 * GB, freeBytes: 19 * GB }),
      ]),
    ).toBeNull();
    // A data root on a disk of 100 GB or more is not small.
    expect(SMALL_DISK_BYTES).toBe(100 * GB);
    expect(
      largerDiskOf(Object.assign({}, disk, { totalBytes: 100 * GB }), [data]),
    ).toBeNull();
    expect(largerDiskOf(null, [data])).toBeNull();
  });

  test("npm start names the larger disk, what it has free, and the guide's section", () => {
    const answers = df({ "df -Pkl": answered([ROOT, DATA].concat(OTHERS)) });

    expect(
      dataDiskFindings(
        answers.runCommand,
        diskAt(
          df({ "df -Pk -- /var/lib/docker": answered([ROOT]) }).runCommand,
          "/var/lib/docker",
        ),
        "/var/lib/docker",
      ),
    ).toEqual([
      {
        level: "warn",
        message: `Docker keeps its data at /var/lib/docker, on a disk of 30 GB, while /data has 490 GB free. OneUptime's databases grow with your data: give them the larger disk, as the guide says: ${DATA_DISK_URL}`,
      },
    ]);
  });

  test("df is asked for every disk only when the data root's is small; nothing is said without a larger one", () => {
    const big = df({ "df -Pkl": answered([DATA]) });

    expect(
      dataDiskFindings(
        big.runCommand,
        { device: "/dev/sda1", totalBytes: 200 * GB, freeBytes: 150 * GB },
        "/var/lib/docker",
      ),
    ).toEqual([]);
    expect(big.calls).toEqual([]);

    const alone = df({ "df -Pkl": answered([ROOT].concat(OTHERS)) });

    expect(dataDiskFindings(alone.runCommand, disk, "/var/lib/docker")).toEqual(
      [],
    );
    expect(alone.calls).toEqual(["df -Pkl"]);
    // A df that cannot list them, as BusyBox's without -l, says nothing either.
    expect(
      dataDiskFindings(df({}).runCommand, disk, "/var/lib/docker"),
    ).toEqual([]);
    expect(
      dataDiskFindings(df({}).runCommand, null, "/var/lib/docker"),
    ).toEqual([]);
  });

  test("the section the lines name is in the guide, and the share of the disk free said is ClickHouse's", () => {
    const url = new URL(DATA_DISK_URL);

    expect(`${url.origin}${url.pathname}`).toBe(
      "https://oneuptime.com/docs/installation/docker-compose",
    );
    expect(url.hash).toBe("#put-oneuptimes-data-on-its-own-disk");
    expect(fs.readFileSync(GUIDE, "utf8").split("\n")).toContain(
      "## Put OneUptime's data on its own disk",
    );

    const health = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages",
        "Common",
        "Types",
        "InstallationHealth",
        "InstallationHealth.ts",
      ),
      "utf8",
    );

    expect(health).toContain(
      `export const CLICKHOUSE_DISK_WARN_FREE_PERCENT: number = ${LOW_FREE_SHARE * 100};`,
    );
  });
});
