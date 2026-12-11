import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionAddress from "../../../Utils/HostCollection/HostCollectionAddress";
import { describe, expect, test } from "@jest/globals";

describe("HostCollectionAddress", () => {
  test("parses hostnames and applies protocol default ports", () => {
    expect(
      HostCollectionAddress.parse({
        rawAddress: "Web-01.Internal",
        protocol: HostCollectionProtocol.SSH,
      }).result,
    ).toEqual({
      address: "web-01.internal",
      port: 22,
      endpointKey: "web-01.internal:22",
      useTls: false,
    });

    expect(
      HostCollectionAddress.parse({
        rawAddress: "win-app-01.corp.local",
        protocol: HostCollectionProtocol.WinRM,
      }).result,
    ).toEqual({
      address: "win-app-01.corp.local",
      port: 5986,
      endpointKey: "win-app-01.corp.local:5986",
      useTls: true,
    });

    expect(
      HostCollectionAddress.parse({
        rawAddress: "win-app-01.corp.local",
        protocol: HostCollectionProtocol.WinRM,
        useTls: false,
      }).result,
    ).toEqual({
      address: "win-app-01.corp.local",
      port: 5985,
      endpointKey: "win-app-01.corp.local:5985",
      useTls: false,
    });

    expect(
      HostCollectionAddress.parse({
        rawAddress: "10.0.5.10",
        protocol: HostCollectionProtocol.SNMP,
      }).result,
    ).toEqual({
      address: "10.0.5.10",
      port: 161,
      endpointKey: "10.0.5.10:161",
      useTls: false,
    });

    expect(
      HostCollectionAddress.parse({
        rawAddress: "https://idrac-01.dc1.example.com/",
        protocol: HostCollectionProtocol.Redfish,
      }).result,
    ).toEqual({
      address: "idrac-01.dc1.example.com",
      port: 443,
      endpointKey: "idrac-01.dc1.example.com:443",
      useTls: true,
    });
  });

  test("extracts host:port and IPv6 addresses cleanly", () => {
    expect(
      HostCollectionAddress.parse({
        rawAddress: "10.20.30.40:2222",
        protocol: HostCollectionProtocol.SSH,
      }).result,
    ).toEqual({
      address: "10.20.30.40",
      port: 2222,
      endpointKey: "10.20.30.40:2222",
      useTls: false,
    });

    expect(
      HostCollectionAddress.parse({
        rawAddress: "[2001:db8::1]:2200",
        protocol: HostCollectionProtocol.SSH,
      }).result,
    ).toEqual({
      address: "2001:db8::1",
      port: 2200,
      endpointKey: "[2001:db8::1]:2200",
      useTls: false,
    });

    expect(
      HostCollectionAddress.parse({
        rawAddress: "2001:db8::1",
        protocol: HostCollectionProtocol.SSH,
      }).result,
    ).toEqual({
      address: "2001:db8::1",
      port: 22,
      endpointKey: "[2001:db8::1]:22",
      useTls: false,
    });
  });

  test("rejects plain HTTP for Redfish, credentials in URL, paths, and invalid ports", () => {
    expect(
      HostCollectionAddress.parse({
        rawAddress: "http://idrac-01.local",
        protocol: HostCollectionProtocol.Redfish,
      }).error,
    ).toContain("HTTPS");

    expect(
      HostCollectionAddress.parse({
        rawAddress: "root@10.0.0.1",
        protocol: HostCollectionProtocol.SSH,
      }).error,
    ).toBeDefined();

    expect(
      HostCollectionAddress.parse({
        rawAddress: "10.0.0.1/wsman",
        protocol: HostCollectionProtocol.WinRM,
      }).error,
    ).toBeDefined();

    expect(
      HostCollectionAddress.parse({
        rawAddress: "10.0.0.1",
        protocol: HostCollectionProtocol.SSH,
        port: 70000,
      }).error,
    ).toContain("65535");

    expect(
      HostCollectionAddress.parse({
        rawAddress: "host with spaces",
        protocol: HostCollectionProtocol.SSH,
      }).error,
    ).toBeDefined();
  });
});
