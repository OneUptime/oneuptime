// The disk Docker keeps OneUptime's data on: what npm start (Preflight.js)
// and the doctor say of it, and the guide's section that gives the data a
// disk of its own.

const { gigabytes } = require("./StartOutput");

/*
 * WHY (#12919)
 *
 * PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in named
 * volumes, under Docker's data root: /var/lib/docker unless it was moved.
 * On most cloud servers that is the small system disk, often 8 to 30 GB,
 * even when the 400 GB disk the guide asks for is attached beside it, so
 * OneUptime filled the system disk and left the other one empty. npm start
 * and the doctor said to free up space only once less than 20 GB was left,
 * 95% of the guide's disk in use, and never pointed at the larger disk. On
 * Compose, ClickHouse's disk is that same file system too: the images and
 * PostgreSQL growing beside it can make ClickHouse's pruning delete
 * telemetry early.
 *
 * So npm start says when Docker's data root is on a disk under 100 GB while
 * a larger one is mounted, and npm start and the doctor say when less than a
 * fifth of the disk is free, as ClickHouse's own finding does, each naming
 * the guide's section that moves the data to its own disk or grows the one
 * it is on. What df cannot tell is not said.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect is passed in: runCommand has
 * spawnSync's signature.
 */

// The guide's section that moves OneUptime's data to a disk of its own, or grows the one it is on.
const DATA_DISK_URL =
  "https://oneuptime.com/docs/installation/docker-compose#put-oneuptimes-data-on-its-own-disk";

// A disk under this is small for OneUptime's data: the guide asks for 400 GB.
const SMALL_DISK_BYTES = 100 * 1000 * 1000 * 1000;

// Less than this share of the disk free is said, as ClickHouse's finding says it (CLICKHOUSE_DISK_WARN_FREE_PERCENT).
const LOW_FREE_SHARE = 0.2;

/*
 * Pure: the file systems `df -Pk` (POSIX output, 1024-byte blocks) lists:
 * [{ device, totalBytes, freeBytes, mountPoint }], without the lines it
 * cannot read.
 */
const disksOf = (output) => {
  return String(output || "")
    .split("\n")
    .slice(1)
    .map((line) => {
      const fields = line.trim().split(/\s+/);

      if (
        fields.length < 6 ||
        !/^\d+$/.test(fields[1]) ||
        !/^\d+$/.test(fields[3])
      ) {
        return null;
      }

      return {
        device: fields[0],
        totalBytes: Number(fields[1]) * 1024,
        freeBytes: Number(fields[3]) * 1024,
        mountPoint: fields.slice(5).join(" "),
      };
    })
    .filter(Boolean);
};

/*
 * The disk `directory` is on, as df says: { device, totalBytes, freeBytes,
 * mountPoint }, or null when df cannot tell, as for Docker Desktop's data
 * root, which is inside its virtual machine.
 */
const diskAt = (runCommand, directory) => {
  if (!directory) {
    return null;
  }

  const result = runCommand("df", ["-Pk", "--", directory]);

  if (!result || result.error || result.status !== 0) {
    return null;
  }

  const disks = disksOf(result.stdout);

  return disks.length > 0 ? disks[disks.length - 1] : null;
};

/*
 * The local file systems on a disk of their own, as `df -Pkl` lists them: a
 * /dev device, not a loop device such as a snap's image, nor a tmpfs or
 * Docker's own overlay mounts. [] when df does not answer.
 */
const mountedDisks = (runCommand) => {
  const result = runCommand("df", ["-Pkl"]);

  if (!result || result.error || result.status !== 0) {
    return [];
  }

  return disksOf(result.stdout).filter((disk) => {
    return (
      disk.device.indexOf("/dev/") === 0 &&
      disk.device.indexOf("/dev/loop") !== 0
    );
  });
};

/*
 * Pure: when `disk` is under SMALL_DISK_BYTES, the one of `disks` with the
 * most free space of those larger than it and with more free; null
 * otherwise.
 */
const largerDiskOf = (disk, disks) => {
  if (!disk || !(disk.totalBytes < SMALL_DISK_BYTES)) {
    return null;
  }

  let larger = null;

  for (const other of disks) {
    if (
      other.device !== disk.device &&
      other.totalBytes > disk.totalBytes &&
      other.freeBytes > disk.freeBytes &&
      (!larger || other.freeBytes > larger.freeBytes)
    ) {
      larger = other;
    }
  }

  return larger;
};

/*
 * What npm start says of `disk`, the disk at Docker's data root
 * `rootDirectory` (diskAt's), beside the others mounted: df lists them only
 * when that disk is small.
 */
const dataDiskFindings = (runCommand, disk, rootDirectory) => {
  if (!disk || !(disk.totalBytes < SMALL_DISK_BYTES)) {
    return [];
  }

  const larger = largerDiskOf(disk, mountedDisks(runCommand));

  if (!larger) {
    return [];
  }

  return [
    {
      level: "warn",
      message: `Docker keeps its data at ${rootDirectory}, on a disk of ${gigabytes(disk.totalBytes)}, while ${larger.mountPoint} has ${gigabytes(larger.freeBytes)} free. OneUptime's databases grow with your data: give them the larger disk, as the guide says: ${DATA_DISK_URL}`,
    },
  ];
};

module.exports = {
  DATA_DISK_URL,
  SMALL_DISK_BYTES,
  LOW_FREE_SHARE,
  disksOf,
  diskAt,
  mountedDisks,
  largerDiskOf,
  dataDiskFindings,
};
