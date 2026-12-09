import BadDataException from "../../../../Types/Exception/BadDataException";

/*
 * WHAT A MATRIX HOMESERVER ANSWERED A REFUSED CALL WITH.
 *
 * Matrix Client-Server API errors return an HTTP status code plus a JSON body
 * `{ errcode: "M_UNKNOWN_TOKEN" | "M_FORBIDDEN" | "M_NOT_FOUND" | ..., error: "..." }`.
 * Both MatrixRequestError and MatrixChannelRefusedException carry `statusCode`
 * and `errcode` so WorkspacePostRefusal can classify connection-level failures
 * (401 / M_UNKNOWN_TOKEN) vs. single-room refusals (403 M_FORBIDDEN / 404 M_NOT_FOUND).
 */
export interface MatrixAnswer {
  statusCode: number;
  errcode: string;
}

export class MatrixChannelRefusedException extends BadDataException {
  public readonly statusCode: number;
  public readonly errcode: string;

  public constructor(data: {
    message: string;
    statusCode: number;
    errcode: string;
  }) {
    super(data.message);
    this.statusCode = data.statusCode;
    this.errcode = data.errcode;
  }
}

export default class MatrixRefusal {
  public static getAnswer(error: unknown): MatrixAnswer | null {
    if (!error || typeof error !== "object") {
      return null;
    }

    const statusCode: unknown = (error as { statusCode?: unknown }).statusCode;
    const errcode: unknown = (error as { errcode?: unknown }).errcode;

    if (
      typeof statusCode !== "number" ||
      !Number.isInteger(statusCode) ||
      typeof errcode !== "string"
    ) {
      return null;
    }

    return {
      statusCode: statusCode,
      errcode: errcode.trim(),
    };
  }
}
