import { describe, expect, test } from "@jest/globals";
import { TotpAlgorithm } from "../../src/Utils/TotpParameters";
import { generateTotpCode, getTotpWaitInMs } from "../../src/Utils/TotpSecret";

/*
 * RFC 6238 Appendix B test vectors for SHA1 (20-byte ASCII "12345678901234567890"),
 * SHA256 (32-byte), and SHA512 (64-byte).
 */
const SHA1_SECRET_BASE32: string = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const SHA256_SECRET_BASE32: string =
  "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA";
const SHA512_SECRET_BASE32: string =
  "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNA";

describe("TotpSecret (RFC 6238)", () => {
  test.each([
    [59, TotpAlgorithm.SHA1, SHA1_SECRET_BASE32, "94287082"],
    [1111111109, TotpAlgorithm.SHA1, SHA1_SECRET_BASE32, "07081804"],
    [1234567890, TotpAlgorithm.SHA1, SHA1_SECRET_BASE32, "89005924"],
    [2000000000, TotpAlgorithm.SHA1, SHA1_SECRET_BASE32, "69279037"],
    [59, TotpAlgorithm.SHA256, SHA256_SECRET_BASE32, "46119246"],
    [1111111109, TotpAlgorithm.SHA256, SHA256_SECRET_BASE32, "68084774"],
    [1234567890, TotpAlgorithm.SHA256, SHA256_SECRET_BASE32, "91819424"],
    [59, TotpAlgorithm.SHA512, SHA512_SECRET_BASE32, "90693936"],
    [1111111109, TotpAlgorithm.SHA512, SHA512_SECRET_BASE32, "25091201"],
    [1234567890, TotpAlgorithm.SHA512, SHA512_SECRET_BASE32, "93441116"],
  ])(
    "matches RFC 6238 vector at t=%ds for %s",
    (
      epochSeconds: number,
      algorithm: TotpAlgorithm,
      secret: string,
      expected8Digits: string,
    ) => {
      const code8: string = generateTotpCode(
        { secret, algorithm, digits: 8, periodInSeconds: 30 },
        epochSeconds * 1000,
      );
      expect(code8).toBe(expected8Digits);

      const code6: string = generateTotpCode(
        { secret, algorithm, digits: 6, periodInSeconds: 30 },
        epochSeconds * 1000,
      );
      expect(code6).toBe(expected8Digits.slice(-6));
    },
  );

  test("waits only when less than minimum validity remains in the period", () => {
    const params: {
      secret: string;
      algorithm: TotpAlgorithm;
      digits: number;
      periodInSeconds: number;
    } = {
      secret: SHA1_SECRET_BASE32,
      algorithm: TotpAlgorithm.SHA1,
      digits: 6,
      periodInSeconds: 30,
    };

    expect(getTotpWaitInMs(params, 10_000)).toBe(0);
    expect(getTotpWaitInMs(params, 25_000)).toBe(0);
    expect(getTotpWaitInMs(params, 27_500)).toBe(2500);
  });
});
