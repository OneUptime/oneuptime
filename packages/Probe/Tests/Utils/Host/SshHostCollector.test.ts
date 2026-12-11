import SshHostCollector, {
  ParsedSshHostTelemetry,
  RawCpuCounters,
  buildSshReadOnlyCommand,
  computeCpuUtilizationFromCounters,
  extractSshHostKeyIdentity,
  filterHostFilesystems,
  parseDfBytes,
  parseProcMeminfo,
  parseSshProbeOutput,
  resetSshHostCollectorState,
} from "../../../Utils/Host/SshHostCollector";
import {
  HostCpuUtilizationSnapshot,
  HostDiskSnapshot,
  HostFilesystemSnapshot,
} from "../../../Utils/Host/HostOtlpMetricBuilder";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "Common/Types/HostCollection/HostCredentialAuthMethod";
import {
  HostCollectionJob,
  HostCollectionReport,
  HostConnectionTestJob,
  HostConnectionTestReport,
  HostPresentedIdentity,
} from "Common/Types/HostCollection/HostProbeCollection";
import HostIdentityFingerprint from "Common/Utils/HostCollection/HostIdentityFingerprint";
import { afterEach, describe, expect, test } from "@jest/globals";
import crypto from "crypto";
import { AddressInfo } from "net";
import {
  AuthContext,
  Connection,
  Server,
  ServerChannel,
  Session,
  utils as sshUtils,
} from "ssh2";

const SAMPLE_LINUX_STDOUT: string = `===ONEUPTIME_SECTION:UNAME===
Linux
x86_64
6.8.0-45-generic
===ONEUPTIME_SECTION:HOSTNAME===
web-prod-01.internal
===ONEUPTIME_SECTION:IPS===
10.0.1.25 127.0.0.1
===ONEUPTIME_SECTION:OS_RELEASE===
NAME="Ubuntu"
VERSION_ID="24.04"
PRETTY_NAME="Ubuntu 24.04.1 LTS"
===ONEUPTIME_SECTION:NPROC===
4
===ONEUPTIME_SECTION:PROC_STAT===
cpu  1000 100 500 8000 200 50 50 100 0 0
===ONEUPTIME_SECTION:PROC_MEMINFO===
MemTotal:       16384000 kB
MemFree:         4096000 kB
MemAvailable:   10000000 kB
Buffers:          512000 kB
Cached:          3584000 kB
SReclaimable:     512000 kB
SUnreclaim:       256000 kB
SwapTotal:       2097152 kB
SwapFree:        1572864 kB
===ONEUPTIME_SECTION:PROC_LOADAVG===
1.25 0.90 0.75 2/180 12345
===ONEUPTIME_SECTION:PROC_UPTIME===
123456.78 400000.00
===ONEUPTIME_SECTION:DF_BYTES===
Filesystem     Type     1B-blocks        Used   Available Capacity Mounted on
/dev/nvme0n1p1 ext4  100000000000 45000000000 55000000000      45% /
/dev/loop0     squashfs  10000000    10000000           0     100% /snap/core/1
tmpfs          tmpfs   8000000000      100000  7999900000       1% /run
/dev/sdb1      xfs   200000000000 80000000000 120000000000     40% /data
===ONEUPTIME_SECTION:DF_INODES===
Filesystem     Type      Inodes  IUsed   IFree IUse% Mounted on
/dev/nvme0n1p1 ext4     6000000 300000 5700000    5% /
/dev/sdb1      xfs     10000000 500000 9500000    5% /data
===ONEUPTIME_SECTION:PROC_NET_DEV===
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 1000 10 0 0 0 0 0 0 1000 10 0 0 0 0 0 0
  eth0: 5000000 5000 0 0 0 0 0 0 2500000 3000 0 0 0 0 0 0
 veth1a: 9000 90 0 0 0 0 0 0 9000 90 0 0 0 0 0 0
===ONEUPTIME_SECTION:PROC_DISKSTATS===
 259       0 nvme0n1 100 0 2000 50 200 0 4000 80 0 100 130
 259       1 nvme0n1p1 100 0 2000 50 200 0 4000 80 0 100 130
   7       0 loop0 10 0 20 1 0 0 0 0 0 1 1
   8       0 sda 50 0 1000 10 60 0 1200 20 0 30 30
   8       1 sda1 50 0 1000 10 60 0 1200 20 0 30 30
===ONEUPTIME_SECTION:PROC_STATES===
R
Ss
S
D
Z
===ONEUPTIME_SECTION:TOP_PROCESSES===
101 postgres 40.0 524288 postgres postgres: writer process
202 www-data 10.0 65536 nginx nginx: worker process
===ONEUPTIME_SECTION:SYSTEMD_UNITS===
nginx.service loaded active running A high performance web server
backup.service loaded failed failed Nightly backup
`;

interface GeneratedHostKey {
  privatePem: string;
  fingerprint256: string;
  sshFingerprint: string;
}

function generateRsaHostKeyPem(): GeneratedHostKey {
  const { privateKey } = crypto.generateKeyPairSync("rsa", {
    modulusLength: 2048,
    privateKeyEncoding: { type: "pkcs1", format: "pem" },
    publicKeyEncoding: { type: "pkcs1", format: "pem" },
  });

  const parsed: ReturnType<typeof sshUtils.parseKey> =
    sshUtils.parseKey(privateKey);

  if (parsed instanceof Error || Array.isArray(parsed)) {
    throw new Error("Failed to parse generated test SSH key");
  }

  const pubBlob: Buffer = parsed.getPublicSSH();
  const identity: HostPresentedIdentity = extractSshHostKeyIdentity(pubBlob);

  return {
    privatePem: privateKey,
    fingerprint256: identity.fingerprint256,
    sshFingerprint: identity.sshFingerprint!,
  };
}

describe("SshHostCollector parsers and command safety", () => {
  afterEach(() => {
    resetSshHostCollectorState();
  });

  test("buildSshReadOnlyCommand never invokes sudo and clamps maxProcesses", () => {
    const cmd: string = buildSshReadOnlyCommand({
      collectProcesses: true,
      maxProcesses: 9999,
      collectServices: true,
    });

    expect(cmd.toLowerCase()).not.toContain("sudo");
    expect(cmd).toContain("head -n 100");
    expect(cmd).toContain("systemctl list-units");
  });

  test("parseSshProbeOutput parses Linux /proc, filters pseudo filesystems, and summarizes host", () => {
    const parsed: ParsedSshHostTelemetry = parseSshProbeOutput({
      stdout: SAMPLE_LINUX_STDOUT,
      hostIdentifier: "web-prod-01",
      collectedAtMs: 1_750_000_000_000,
    });

    expect(parsed.summary.hostname).toBe("web-prod-01.internal");
    expect(parsed.summary.osType).toBe("linux");
    expect(parsed.summary.osDescription).toBe("Ubuntu 24.04.1 LTS");
    expect(parsed.summary.arch).toBe("x86_64");
    expect(parsed.summary.cpuCores).toBe(4);
    expect(parsed.summary.ipAddresses).toEqual(["10.0.1.25"]);
    expect(parsed.summary.filesystemCount).toBe(2);
    expect(parsed.summary.serviceCount).toBe(2);

    // Pseudo filesystems (squashfs, tmpfs) are filtered out.
    expect(
      parsed.snapshot.filesystems?.map((f: HostFilesystemSnapshot) => {
        return f.mountpoint;
      }),
    ).toEqual(["/", "/data"]);
    expect(parsed.snapshot.filesystems?.[0]?.inodesUsed).toBe(300_000);
    expect(parsed.snapshot.filesystems?.[0]?.inodesFree).toBe(5_700_000);

    // Loopback and veth interfaces excluded; eth0 kept.
    expect(parsed.snapshot.networkInterfaces).toHaveLength(1);
    expect(parsed.snapshot.networkInterfaces?.[0]?.device).toBe("eth0");

    // Partitions (nvme0n1p1, sda1) and loop0 excluded; whole disks kept.
    expect(
      parsed.snapshot.disks?.map((d: HostDiskSnapshot) => {
        return d.device;
      }),
    ).toEqual(["nvme0n1", "sda"]);
    expect(parsed.snapshot.disks?.[0]?.readBytes).toBe(2000 * 512);

    expect(parsed.snapshot.processCountsByStatus).toEqual({
      running: 1,
      sleeping: 2,
      blocked: 1,
      zombie: 1,
    });

    expect(parsed.snapshot.processes).toHaveLength(2);
    // 40% across 4 cores = 0.10 of total host CPU
    expect(parsed.snapshot.processes?.[0]?.cpuUtilization).toBeCloseTo(0.1, 4);

    expect(parsed.snapshot.systemdUnits).toEqual([
      { name: "nginx.service", activeState: "active" },
      { name: "backup.service", activeState: "failed" },
    ]);
  });

  test("computeCpuUtilizationFromCounters computes interval deltas and falls back cleanly on reboot", () => {
    const first: RawCpuCounters = {
      user: 1000,
      nice: 0,
      system: 500,
      idle: 8500,
      iowait: 0,
      irq: 0,
      softirq: 0,
      steal: 0,
    };
    const second: RawCpuCounters = {
      user: 1600, // +600
      nice: 0,
      system: 700, // +200
      idle: 8700, // +200
      iowait: 0,
      irq: 0,
      softirq: 0,
      steal: 0,
    };

    const delta: HostCpuUtilizationSnapshot = computeCpuUtilizationFromCounters(
      second,
      first,
    )!;
    expect(delta.user).toBeCloseTo(0.6, 4);
    expect(delta.system).toBeCloseTo(0.2, 4);
    expect(delta.idle).toBeCloseTo(0.2, 4);

    // After reboot counters drop below previous -> falls back cleanly to current totals.
    const rebooted: HostCpuUtilizationSnapshot =
      computeCpuUtilizationFromCounters(
        { ...first, user: 200, system: 100, idle: 700 },
        second,
      )!;
    expect(rebooted.user).toBeCloseTo(0.2, 4);
    expect(rebooted.system).toBeCloseTo(0.1, 4);
  });

  test("parseProcMeminfo disjoint states sum exactly to MemTotal", () => {
    const { memory, swap } = parseProcMeminfo(`
MemTotal:       10000 kB
MemFree:         2000 kB
Buffers:          500 kB
Cached:          1500 kB
SReclaimable:     500 kB
SUnreclaim:       500 kB
SwapTotal:       4000 kB
SwapFree:        1000 kB
`);

    expect(memory).toBeDefined();
    const sumBytes: number =
      memory!.usedBytes +
      memory!.freeBytes +
      (memory!.bufferedBytes || 0) +
      (memory!.cachedBytes || 0) +
      (memory!.slabReclaimableBytes || 0) +
      (memory!.slabUnreclaimableBytes || 0);
    expect(sumBytes).toBe(memory!.totalBytes);
    expect(memory!.usedBytes).toBe(5000 * 1024);
    expect(swap?.usedBytes).toBe(3000 * 1024);
    expect(swap?.freeBytes).toBe(1000 * 1024);
  });

  test("filterHostFilesystems respects includeMountpoints and excludeMountpoints", () => {
    const all: Array<HostFilesystemSnapshot> = parseDfBytes(`
Filesystem Type 1B-blocks Used Available Capacity Mounted on
/dev/sda1 ext4 1000 500 500 50% /
/dev/sdb1 xfs 2000 400 1600 20% /var/lib/pg
/dev/loop0 squashfs 100 100 0 100% /snap/core/1
`);

    expect(
      filterHostFilesystems(all, { excludeMountpoints: ["/var/lib/pg"] }).map(
        (f: HostFilesystemSnapshot) => {
          return f.mountpoint;
        },
      ),
    ).toEqual(["/"]);

    expect(
      filterHostFilesystems(all, { includeMountpoints: ["/var/lib/pg"] }).map(
        (f: HostFilesystemSnapshot) => {
          return f.mountpoint;
        },
      ),
    ).toEqual(["/var/lib/pg"]);
  });
});

describe("SshHostCollector loopback SSH server security & collection", () => {
  const activeServers: Array<Server> = [];

  afterEach(async () => {
    resetSshHostCollectorState();

    for (const srv of activeServers.splice(0, activeServers.length)) {
      await new Promise<void>((resolve: () => void) => {
        srv.close(() => {
          resolve();
        });
      });
    }
  });

  async function startMockSshServer(opts: {
    hostKeyPem: string;
    expectedUser: string;
    expectedPassword?: string | undefined;
    stdout?: string | undefined;
    onAuthAttempt?: () => void;
    onExecCommand?: (cmd: string) => void;
  }): Promise<number> {
    const server: Server = new Server(
      { hostKeys: [opts.hostKeyPem] },
      (client: Connection) => {
        client.on("error", () => {
          // Expected when client aborts handshake on untrusted/rotated host key.
        });
        client.on("authentication", (ctx: AuthContext) => {
          opts.onAuthAttempt?.();

          if (
            ctx.method === "password" &&
            ctx.username === opts.expectedUser &&
            ctx.password === opts.expectedPassword
          ) {
            ctx.accept();
            return;
          }

          ctx.reject();
        });

        client.on("ready", () => {
          client.on("session", (accept: () => Session) => {
            const session: Session = accept();
            session.on(
              "exec",
              (
                acceptExec: () => ServerChannel,
                _rejectExec: () => void,
                info: { command: string },
              ) => {
                opts.onExecCommand?.(info.command);
                const channel: ServerChannel = acceptExec();
                channel.write(opts.stdout ?? SAMPLE_LINUX_STDOUT);
                channel.exit(0);
                channel.end();
              },
            );
          });
        });
      },
    );

    activeServers.push(server);

    await new Promise<void>(
      (resolve: () => void, reject: (err: Error) => void) => {
        server.once("error", reject);
        server.listen(0, "127.0.0.1", () => {
          resolve();
        });
      },
    );

    return (server.address() as AddressInfo).port;
  }

  test("rejects untrusted SSH host key BEFORE sending credentials (TOFU)", async () => {
    const hostKey: GeneratedHostKey = generateRsaHostKeyPem();
    let authAttempted: boolean = false;

    const port: number = await startMockSshServer({
      hostKeyPem: hostKey.privatePem,
      expectedUser: "oneuptime",
      expectedPassword: "secret-password",
      onAuthAttempt: () => {
        authAttempted = true;
      },
    });

    const job: HostConnectionTestJob = {
      hostConnectionTestId: "test-1",
      protocol: HostCollectionProtocol.SSH,
      address: "127.0.0.1",
      port,
      useTls: false,
      credentials: {
        protocol: HostCollectionProtocol.SSH,
        authMethod: HostCredentialAuthMethod.SshPassword,
        username: "oneuptime",
        password: "secret-password",
      },
      // No trustedIdentityFingerprint yet!
    };

    const report: HostConnectionTestReport = await SshHostCollector.test(job);

    expect(report.succeeded).toBe(false);
    expect(report.errorCode).toBe(HostCollectionErrorCode.HostKeyUntrusted);
    expect(report.presentedIdentity?.kind).toBe("ssh-host-key");
    expect(report.presentedIdentity?.fingerprint256).toBe(
      hostKey.fingerprint256,
    );
    expect(report.presentedIdentity?.sshFingerprint).toBe(
      hostKey.sshFingerprint,
    );
    expect(authAttempted).toBe(false);
  });

  test("rejects rotated/changed SSH host key BEFORE sending credentials", async () => {
    const hostKey: GeneratedHostKey = generateRsaHostKeyPem();
    const otherKey: GeneratedHostKey = generateRsaHostKeyPem();
    let authAttempted: boolean = false;

    const port: number = await startMockSshServer({
      hostKeyPem: hostKey.privatePem,
      expectedUser: "oneuptime",
      expectedPassword: "secret-password",
      onAuthAttempt: () => {
        authAttempted = true;
      },
    });

    const job: HostCollectionJob = {
      hostId: "host-1",
      hostIdentifier: "web-prod-01",
      hostName: "web-prod-01",
      protocol: HostCollectionProtocol.SSH,
      address: "127.0.0.1",
      port,
      useTls: false,
      credentials: {
        protocol: HostCollectionProtocol.SSH,
        authMethod: HostCredentialAuthMethod.SshPassword,
        username: "oneuptime",
        password: "secret-password",
      },
      trustedIdentityFingerprint: otherKey.fingerprint256,
      collectionIntervalInMinutes: 1,
      settingsVersion: 1,
    };

    const report: HostCollectionReport = await SshHostCollector.collect(job);

    expect(report.succeeded).toBe(false);
    expect(report.errorCode).toBe(HostCollectionErrorCode.HostKeyChanged);
    expect(report.presentedIdentity?.fingerprint256).toBe(
      hostKey.fingerprint256,
    );
    expect(authAttempted).toBe(false);
  });

  test("maps rejected credentials to AuthenticationFailed cleanly", async () => {
    const hostKey: GeneratedHostKey = generateRsaHostKeyPem();
    let authAttempts: number = 0;

    const port: number = await startMockSshServer({
      hostKeyPem: hostKey.privatePem,
      expectedUser: "oneuptime",
      expectedPassword: "correct-password",
      onAuthAttempt: () => {
        authAttempts += 1;
      },
    });

    const job: HostCollectionJob = {
      hostId: "host-2",
      hostIdentifier: "web-prod-02",
      hostName: "web-prod-02",
      protocol: HostCollectionProtocol.SSH,
      address: "127.0.0.1",
      port,
      useTls: false,
      credentials: {
        protocol: HostCollectionProtocol.SSH,
        authMethod: HostCredentialAuthMethod.SshPassword,
        username: "oneuptime",
        password: "wrong-password",
      },
      trustedIdentityFingerprint: hostKey.sshFingerprint,
      collectionIntervalInMinutes: 1,
      settingsVersion: 1,
    };

    const report: HostCollectionReport = await SshHostCollector.collect(job);

    expect(report.succeeded).toBe(false);
    expect(report.errorCode).toBe(HostCollectionErrorCode.AuthenticationFailed);
    // Only a single password auth attempt (plus SSH's initial "none" probe) — no retry loop.
    expect(authAttempts).toBeLessThanOrEqual(2);
  });

  test("collects full OTLP metrics when SSH host key matches pinned fingerprint", async () => {
    const hostKey: GeneratedHostKey = generateRsaHostKeyPem();
    let executedCommand: string = "";

    const port: number = await startMockSshServer({
      hostKeyPem: hostKey.privatePem,
      expectedUser: "oneuptime",
      expectedPassword: "secret-password",
      onExecCommand: (cmd: string) => {
        executedCommand = cmd;
      },
    });

    const job: HostCollectionJob = {
      hostId: "host-3",
      hostIdentifier: "web-prod-03",
      hostName: "web-prod-03",
      protocol: HostCollectionProtocol.SSH,
      address: "127.0.0.1",
      port,
      useTls: false,
      credentials: {
        protocol: HostCollectionProtocol.SSH,
        authMethod: HostCredentialAuthMethod.SshPassword,
        username: "oneuptime",
        password: "secret-password",
      },
      // Verify OpenSSH SHA256:... display format is accepted by pinned verifier too!
      trustedIdentityFingerprint: HostIdentityFingerprint.toSshDisplay(
        hostKey.fingerprint256,
      )!,
      collectionIntervalInMinutes: 1,
      options: {
        collectProcesses: true,
        maxProcesses: 10,
        collectServices: true,
      },
      settingsVersion: 3,
    };

    const report: HostCollectionReport = await SshHostCollector.collect(job);

    expect(report.succeeded).toBe(true);
    expect(report.settingsVersion).toBe(3);
    expect(report.resourceMetrics?.length).toBeGreaterThanOrEqual(1);
    expect(report.summary?.hostname).toBe("web-prod-01.internal");
    expect(report.summary?.cpuCores).toBe(4);
    expect(report.summary?.datapointCount).toBeGreaterThan(10);
    expect(executedCommand).not.toContain("sudo");
  });
});
