import { describe, expect, test } from "@jest/globals";
import { ExpressRequest, ExpressResponse } from "../../../Server/Utils/Express";
import ResponseUtil from "../../../Server/Utils/Response";
import PositiveNumber from "../../../Types/PositiveNumber";

interface CapturedResponse {
  statusCode: number | null;
  headers: Record<string, string>;
  body: unknown;
}

function createMockResponse(initialHeaders?: Record<string, string>): {
  res: ExpressResponse;
  captured: CapturedResponse;
} {
  const captured: CapturedResponse = {
    statusCode: null,
    headers: { ...(initialHeaders || {}) },
    body: null,
  };

  const res: Record<string, unknown> = {
    setHeader: (name: string, value: string): void => {
      captured.headers[name.toLowerCase()] = value;
    },
    getHeader: (name: string): string | undefined => {
      return captured.headers[name.toLowerCase()];
    },
    status: (code: number) => {
      captured.statusCode = code;
      return res;
    },
    send: (body: unknown): void => {
      captured.body = body;
    },
  };

  return {
    res: res as unknown as ExpressResponse,
    captured,
  };
}

describe("Response CSV and text security headers", () => {
  test("sendJsonArrayResponse with ?output-type=csv sets text/csv, attachment, nosniff, and sandbox CSP", () => {
    const { res, captured } = createMockResponse();
    const req: ExpressRequest = {
      query: { "output-type": "csv" },
    } as unknown as ExpressRequest;

    ResponseUtil.sendJsonArrayResponse(
      req,
      res,
      [{ title: "<img src=x>", formula: "=1+1" }],
      new PositiveNumber(1),
    );

    expect(captured.statusCode).toBe(200);
    expect(captured.headers["content-type"]).toBe("text/csv; charset=utf-8");
    expect(captured.headers["content-disposition"]).toBe(
      'attachment; filename="export.csv"',
    );
    expect(captured.headers["x-content-type-options"]).toBe("nosniff");
    expect(captured.headers["content-security-policy"]).toBe(
      "sandbox; default-src 'none'; frame-ancestors 'none'",
    );
    expect(String(captured.body)).toContain(`"'=1+1"`);
  });

  test("sendJsonObjectResponse with ?output-type=csv sets text/csv, attachment, nosniff, and sandbox CSP", () => {
    const { res, captured } = createMockResponse();
    const req: ExpressRequest = {
      query: { "output-type": "csv" },
    } as unknown as ExpressRequest;

    ResponseUtil.sendJsonObjectResponse(req, res, {
      name: "<b>Status</b>",
      formula: "+2+2",
    });

    expect(captured.statusCode).toBe(200);
    expect(captured.headers["content-type"]).toBe("text/csv; charset=utf-8");
    expect(captured.headers["content-disposition"]).toBe(
      'attachment; filename="export.csv"',
    );
    expect(captured.headers["x-content-type-options"]).toBe("nosniff");
    expect(captured.headers["content-security-policy"]).toBe(
      "sandbox; default-src 'none'; frame-ancestors 'none'",
    );
    expect(String(captured.body)).toContain(`"'+2+2"`);
  });

  test("sendTextResponse defaults Content-Type to text/plain; charset=utf-8 with nosniff", () => {
    const { res, captured } = createMockResponse();

    ResponseUtil.sendTextResponse(
      {} as ExpressRequest,
      res,
      "challenge-token-<b>literal</b>",
    );

    expect(captured.statusCode).toBe(200);
    expect(captured.headers["content-type"]).toBe("text/plain; charset=utf-8");
    expect(captured.headers["x-content-type-options"]).toBe("nosniff");
    expect(captured.body).toBe("challenge-token-<b>literal</b>");
  });

  test("sendTextResponse preserves an explicit Content-Type header set by the caller", () => {
    const { res, captured } = createMockResponse({
      "content-type": "application/x-pem-file",
    });

    ResponseUtil.sendTextResponse(
      {} as ExpressRequest,
      res,
      "-----BEGIN CERTIFICATE-----",
    );

    expect(captured.statusCode).toBe(200);
    expect(captured.headers["content-type"]).toBe("application/x-pem-file");
    expect(captured.headers["x-content-type-options"]).toBe("nosniff");
  });
});
