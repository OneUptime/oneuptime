import HostIdentityFingerprint from "../../../Utils/HostCollection/HostIdentityFingerprint";
import { describe, expect, test } from "@jest/globals";
import crypto from "crypto";

describe("HostIdentityFingerprint", () => {
  const sampleBytes: Buffer = crypto
    .createHash("sha256")
    .update("oneuptime-test-host-key")
    .digest();

  const expectedHexColon: string = Array.from(sampleBytes)
    .map((b: number): string => {
      return b.toString(16).toUpperCase().padStart(2, "0");
    })
    .join(":");

  const expectedSshDisplay: string = `SHA256:${sampleBytes
    .toString("base64")
    .replace(/[=]+$/, "")}`;

  test("normalizes TLS hex colon, openssl prefix, and bare 64-char hex", () => {
    expect(HostIdentityFingerprint.normalize(expectedHexColon)).toBe(
      expectedHexColon,
    );
    expect(
      HostIdentityFingerprint.normalize(
        `SHA256 Fingerprint=${expectedHexColon.toLowerCase()}`,
      ),
    ).toBe(expectedHexColon);
    expect(
      HostIdentityFingerprint.normalize(expectedHexColon.replace(/:/g, "")),
    ).toBe(expectedHexColon);
  });

  test("normalizes OpenSSH SHA256:<base64> host-key fingerprints", () => {
    expect(HostIdentityFingerprint.normalize(expectedSshDisplay)).toBe(
      expectedHexColon,
    );
    expect(HostIdentityFingerprint.normalize(`${expectedSshDisplay}=`)).toBe(
      expectedHexColon,
    );
    expect(
      HostIdentityFingerprint.areEqual(expectedSshDisplay, expectedHexColon),
    ).toBe(true);
  });

  test("formats canonical fingerprints into OpenSSH SHA256:<base64> display form", () => {
    expect(HostIdentityFingerprint.toSshDisplay(expectedHexColon)).toBe(
      expectedSshDisplay,
    );
    expect(HostIdentityFingerprint.toSshDisplay(expectedSshDisplay)).toBe(
      expectedSshDisplay,
    );
  });

  test("rejects empty or malformed fingerprints", () => {
    expect(HostIdentityFingerprint.normalize("")).toBeNull();
    expect(HostIdentityFingerprint.normalize("   ")).toBeNull();
    expect(HostIdentityFingerprint.normalize("not-a-fingerprint")).toBeNull();
    expect(HostIdentityFingerprint.normalize("SHA256:short")).toBeNull();
    expect(HostIdentityFingerprint.isValid("AB:CD")).toBe(false);
    expect(HostIdentityFingerprint.areEqual(null, expectedHexColon)).toBe(
      false,
    );
    expect(HostIdentityFingerprint.toSshDisplay("bad")).toBeNull();
  });
});
