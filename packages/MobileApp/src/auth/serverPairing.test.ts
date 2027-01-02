import {
  buildServerPairingUrl,
  isServerPairingUrl,
  normalizePairingServerUrl,
  parseServerPairingUrl,
} from "./serverPairing";

describe("serverPairing", () => {
  test("normalizes valid http and https URLs", () => {
    expect(normalizePairingServerUrl("https://ops.example.com/")).toBe(
      "https://ops.example.com",
    );
    expect(normalizePairingServerUrl("  http://localhost:3000///  ")).toBe(
      "http://localhost:3000",
    );
    expect(
      normalizePairingServerUrl("https://ops.example.com/oneuptime/"),
    ).toBe("https://ops.example.com/oneuptime");
  });

  test("rejects non-http schemes and empty/malformed values", () => {
    expect(normalizePairingServerUrl("")).toBeNull();
    expect(normalizePairingServerUrl(null)).toBeNull();
    expect(normalizePairingServerUrl("javascript:alert(1)")).toBeNull();
    expect(normalizePairingServerUrl("oneuptime://connect")).toBeNull();
    expect(normalizePairingServerUrl("https://")).toBeNull();
    expect(normalizePairingServerUrl("ops.example.com")).toBeNull();
  });

  test("recognizes oneuptime://connect pairing URLs", () => {
    expect(
      isServerPairingUrl("oneuptime://connect?server=https://ops.example.com"),
    ).toBe(true);
    expect(
      isServerPairingUrl(
        "ONEUPTIME://CONNECT/?server=https%3A%2F%2Fops.example.com",
      ),
    ).toBe(true);
    expect(isServerPairingUrl("oneuptime://sso-callback?code=abc")).toBe(false);
    expect(isServerPairingUrl("https://oneuptime.com/connect")).toBe(false);
  });

  test("parses server, serverUrl, and url query parameters", () => {
    expect(
      parseServerPairingUrl(
        "oneuptime://connect?server=https%3A%2F%2Fstatus.acme.io%2F",
      ),
    ).toEqual({ serverUrl: "https://status.acme.io" });

    expect(
      parseServerPairingUrl(
        "oneuptime://connect?serverUrl=https://oneuptime.internal:8443/",
      ),
    ).toEqual({ serverUrl: "https://oneuptime.internal:8443" });

    expect(
      parseServerPairingUrl("oneuptime://connect?url=https://ops.acme.dev"),
    ).toEqual({ serverUrl: "https://ops.acme.dev" });
  });

  test("rejects pairing URLs without a valid server parameter", () => {
    expect(parseServerPairingUrl("oneuptime://connect")).toBeNull();
    expect(parseServerPairingUrl("oneuptime://connect?server=")).toBeNull();
    expect(
      parseServerPairingUrl("oneuptime://connect?server=ftp://ops.acme.dev"),
    ).toBeNull();
  });

  /*
   * The app asks "Connect to server?" with the address as it is written: one that begins with a
   * server the person knows must not lead to another.
   */
  test.each([
    "https://oneuptime.com@ops.example.com",
    "https://oneuptime.com:443@ops.example.com/",
    "https://ops.example.com\\.oneuptime.com",
  ])(
    "rejects an address that reads as another server's: %s",
    (address: string) => {
      expect(normalizePairingServerUrl(address)).toBeNull();
      expect(
        parseServerPairingUrl(
          `oneuptime://connect?server=${encodeURIComponent(address)}`,
        ),
      ).toBeNull();
      expect(buildServerPairingUrl(address)).toBeNull();
    },
  );

  // An at sign after the host is part of the path, and changes nothing.
  test("keeps an address whose path has an at sign", () => {
    expect(normalizePairingServerUrl("https://ops.example.com/@ops")).toBe(
      "https://ops.example.com/@ops",
    );
  });

  test("round-trips through buildServerPairingUrl", () => {
    const uri: string | null = buildServerPairingUrl("https://status.acme.io/");
    expect(uri).toBe("oneuptime://connect?server=https%3A%2F%2Fstatus.acme.io");
    expect(parseServerPairingUrl(uri)).toEqual({
      serverUrl: "https://status.acme.io",
    });
    expect(buildServerPairingUrl("not-a-url")).toBeNull();
  });
});
