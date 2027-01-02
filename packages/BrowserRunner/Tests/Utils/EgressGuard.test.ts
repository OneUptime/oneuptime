import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import DataSourceEgressGuard, {
  AddressVerdict,
  ResolvedAddress,
} from "../../src/Utils/EgressGuard";
import EgressGuardException, {
  EgressFailureReason,
} from "../../src/Utils/EgressGuardException";

/*
 * The addresses and host names the Rust guards are tested with (ou-http-kit,
 * ou-probe): a monitor is refused the same targets whichever of them asks.
 */
interface EgressTargets {
  addresses: Array<{
    address: string;
    tier: "forbidden" | "private" | "public";
    reason?: string | undefined;
  }>;
  names: Array<{ name: string; tier: "private" | "public" }>;
}

const TARGETS: EgressTargets = JSON.parse(
  fs.readFileSync(
    path.join(
      __dirname,
      "../../../../rust/crates/ou-http-kit/tests/fixtures/egress_targets.json",
    ),
    "utf8",
  ),
) as EgressTargets;

describe("DataSourceEgressGuard (standalone)", () => {
  test.each([
    { label: "blocked", blockPrivateAddresses: true },
    { label: "allowed", blockPrivateAddresses: false },
  ])(
    "judges every address as the Rust guards do, private networks $label",
    ({ blockPrivateAddresses }: { blockPrivateAddresses: boolean }) => {
      expect(
        TARGETS.addresses.map(
          ({
            address,
          }: EgressTargets["addresses"][number]): [string, AddressVerdict] => {
            return [
              address,
              DataSourceEgressGuard.checkAddress(address, {
                blockPrivateAddresses,
              }),
            ];
          },
        ),
      ).toEqual(
        TARGETS.addresses.map(
          ({
            address,
            tier,
            reason,
          }: EgressTargets["addresses"][number]): [string, AddressVerdict] => {
            if (
              tier === "public" ||
              (tier === "private" && !blockPrivateAddresses)
            ) {
              return [address, { blocked: false }];
            }
            return [
              address,
              {
                blocked: true,
                reason,
                isPrivateNetwork: tier === "private" ? true : undefined,
              },
            ];
          },
        ),
      );
    },
  );

  test("refuses the names of a cluster's own hosts without looking them up, where private networks are blocked", async () => {
    for (const { name, tier } of TARGETS.names) {
      for (const blockPrivateAddresses of [true, false]) {
        const asked: Array<string> = [];
        let outcome: string = "allowed";
        try {
          await DataSourceEgressGuard.assertHostnameAllowed(name, {
            blockPrivateAddresses,
            targetLabel: "Monitor target",
            includeResolvedAddressInError: false,
            // A cluster may give its Services addresses that are public elsewhere.
            resolveFunction: async (
              hostname: string,
            ): Promise<Array<ResolvedAddress>> => {
              asked.push(hostname);
              return [{ address: "93.184.215.14", family: 4 }];
            },
          });
        } catch (error: unknown) {
          outcome = (error as Error).message;
        }

        const isRefused: boolean = tier === "private" && blockPrivateAddresses;
        expect({ name, blockPrivateAddresses, outcome, asked }).toEqual({
          name,
          blockPrivateAddresses,
          outcome: isRefused
            ? `Monitor target host ${name} could not be reached.`
            : "allowed",
          asked: isRefused ? [] : [name],
        });
      }
    }
  });

  test("never allows the Kubernetes API server of the probe's own cluster, in any spelling", () => {
    for (const [kubernetesServiceHost, addresses] of [
      [
        "10.96.0.1",
        [
          "10.96.0.1",
          "::ffff:10.96.0.1",
          "::10.96.0.1",
          "64:ff9b::a60:1",
          "2002:a60:1::1",
          // Teredo: its server, and its client, which is written inverted.
          "2001:0:a60:1::39cc:9bfe",
          "2001:0:c633:6401::f59f:fffe",
        ],
      ],
      ["fd00::1", ["fd00::1", "FD00:0:0::0:1"]],
    ] as Array<[string, Array<string>]>) {
      for (const address of addresses) {
        for (const blockPrivateAddresses of [true, false]) {
          expect([
            address,
            DataSourceEgressGuard.checkAddress(address, {
              blockPrivateAddresses,
              kubernetesServiceHost,
            }),
          ]).toEqual([
            address,
            { blocked: true, reason: "Kubernetes API server address" },
          ]);
        }
      }
      for (const other of ["10.96.0.2", "fd00::2"]) {
        expect(
          DataSourceEgressGuard.checkAddress(other, {
            blockPrivateAddresses: false,
            kubernetesServiceHost,
          }).blocked,
        ).toBe(false);
      }
    }
  });

  test("always blocks loopback, link-local, cloud metadata, and unspecified addresses", () => {
    for (const address of [
      "127.0.0.1",
      "169.254.169.254",
      "100.100.100.200",
      "168.63.129.16",
      "0.0.0.0",
      "::1",
      "::",
      "::ffff:127.0.0.1",
      "fe80::1",
      "fd00:ec2::254",
    ]) {
      expect(
        DataSourceEgressGuard.checkAddress(address, {
          blockPrivateAddresses: false,
        }).blocked,
      ).toBe(true);
    }
  });

  test("gates RFC1918 and IPv6 ULA addresses on blockPrivateAddresses", () => {
    for (const address of [
      "10.0.0.1",
      "172.16.0.1",
      "192.168.1.1",
      "fc00::1",
    ]) {
      expect(
        DataSourceEgressGuard.checkAddress(address, {
          blockPrivateAddresses: true,
        }).blocked,
      ).toBe(true);
      expect(
        DataSourceEgressGuard.checkAddress(address, {
          blockPrivateAddresses: false,
        }).blocked,
      ).toBe(false);
    }
  });

  test("allows public IPv4 and IPv6 addresses", () => {
    expect(
      DataSourceEgressGuard.checkAddress("93.184.215.14", {
        blockPrivateAddresses: true,
      }).blocked,
    ).toBe(false);
    expect(
      DataSourceEgressGuard.checkAddress(
        "2606:2800:21f:cb07:6820:80da:af6b:8b2c",
        {
          blockPrivateAddresses: true,
        },
      ).blocked,
    ).toBe(false);
  });

  test("throws EgressGuardException with Unreachable when detail is suppressed", async () => {
    let caught: unknown;
    try {
      await DataSourceEgressGuard.assertHostnameAllowed("internal.example", {
        blockPrivateAddresses: true,
        includeResolvedAddressInError: false,
        resolveFunction: async (): Promise<
          Array<{ address: string; family: number }>
        > => {
          return [{ address: "10.0.0.5", family: 4 }];
        },
      });
    } catch (error: unknown) {
      caught = error;
    }

    expect(caught).toBeInstanceOf(EgressGuardException);
    expect((caught as EgressGuardException).reason).toBe(
      EgressFailureReason.Unreachable,
    );
    expect((caught as EgressGuardException).isTargetUnreachable()).toBe(true);
  });
});
