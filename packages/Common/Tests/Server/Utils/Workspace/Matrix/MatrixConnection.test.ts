import { describe, expect, test } from "@jest/globals";
import MatrixConnection, {
  MatrixConnectionData,
} from "../../../../../Server/Utils/Workspace/Matrix/MatrixConnection";

describe("MatrixConnection", () => {
  test("normalizes valid HTTPS and HTTP homeserver URLs and strips trailing slashes", () => {
    expect(
      MatrixConnection.normalizeHomeserverUrl(
        "https://matrix.internal.gov:8448///",
      ),
    ).toBe("https://matrix.internal.gov:8448");
    expect(
      MatrixConnection.normalizeHomeserverUrl("http://synapse.local:8008/"),
    ).toBe("http://synapse.local:8008");
  });

  test("rejects invalid homeserver URLs, credentials, or query strings", () => {
    for (const invalid of [
      "",
      "ftp://matrix.internal.gov",
      "javascript://alert(1)",
      "https://user:pass@matrix.internal.gov",
      "https://matrix.internal.gov?foo=bar",
      "https://matrix.internal.gov#frag",
      "http://[invalid",
    ]) {
      expect(() => {
        MatrixConnection.normalizeHomeserverUrl(invalid);
      }).toThrow();
    }
  });

  test("validates Matrix user IDs, room IDs, and room aliases", () => {
    expect(MatrixConnection.isMatrixUserId("@bot:matrix.internal.gov")).toBe(
      true,
    );
    expect(MatrixConnection.isMatrixUserId("bot:matrix.internal.gov")).toBe(
      false,
    );
    expect(MatrixConnection.isMatrixUserId("@bot")).toBe(false);

    expect(MatrixConnection.isMatrixRoomId("!abc123:matrix.internal.gov")).toBe(
      true,
    );
    expect(MatrixConnection.isMatrixRoomId("#ops:matrix.internal.gov")).toBe(
      false,
    );

    expect(MatrixConnection.isMatrixRoomAlias("#ops:matrix.internal.gov")).toBe(
      true,
    );
    expect(MatrixConnection.isMatrixRoomAlias("!abc:matrix.internal.gov")).toBe(
      false,
    );
  });

  test("extracts localpart from a Matrix user ID", () => {
    expect(
      MatrixConnection.extractLocalpart("@oneuptime-bot:tchap.gouv.fr"),
    ).toBe("oneuptime-bot");
    expect(MatrixConnection.extractLocalpart("plain-user")).toBe("plain-user");
  });

  test("round-trips MatrixConnectionData through authToken JSON with optional fields", () => {
    const input: MatrixConnectionData = {
      homeserverUrl: "https://matrix.internal.gov/",
      accessToken: "syt_secret_bot_token_123456",
      botUserId: "@oneuptime-bot:matrix.internal.gov",
      defaultRoomVisibility: "private",
      webClientUrl: "https://element.internal.gov/",
      appserviceHsToken: "hs_secret_token_987654",
    };

    const packed: string = MatrixConnection.toAuthToken(input);
    const unpacked: MatrixConnectionData =
      MatrixConnection.fromAuthToken(packed);

    expect(unpacked).toEqual({
      homeserverUrl: "https://matrix.internal.gov",
      accessToken: "syt_secret_bot_token_123456",
      botUserId: "@oneuptime-bot:matrix.internal.gov",
      defaultRoomVisibility: "private",
      webClientUrl: "https://element.internal.gov",
      appserviceHsToken: "hs_secret_token_987654",
    });
  });

  test("omits blank optional fields and rejects malformed auth tokens", () => {
    const packed: string = MatrixConnection.toAuthToken({
      homeserverUrl: "https://matrix.internal.gov",
      accessToken: "syt_token_value",
      botUserId: "@bot:matrix.internal.gov",
      defaultRoomVisibility: "public",
      webClientUrl: "   ",
      appserviceHsToken: "",
    });
    const unpacked: MatrixConnectionData =
      MatrixConnection.fromAuthToken(packed);

    expect(unpacked).toEqual({
      homeserverUrl: "https://matrix.internal.gov",
      accessToken: "syt_token_value",
      botUserId: "@bot:matrix.internal.gov",
      defaultRoomVisibility: "public",
    });

    expect(() => {
      MatrixConnection.fromAuthToken("not-json");
    }).toThrow();
    expect(() => {
      MatrixConnection.fromAuthToken(JSON.stringify({ homeserverUrl: "x" }));
    }).toThrow();
  });
});
