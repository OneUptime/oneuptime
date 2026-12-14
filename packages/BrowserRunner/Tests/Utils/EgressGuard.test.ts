import { describe, expect, test } from "@jest/globals";
import DataSourceEgressGuard from "../../src/Utils/EgressGuard";
import EgressGuardException, {
  EgressFailureReason,
} from "../../src/Utils/EgressGuardException";

describe("DataSourceEgressGuard (standalone)", () => {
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
