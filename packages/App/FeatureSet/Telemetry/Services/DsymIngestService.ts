import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import TelemetryDsymService from "Common/Server/Services/TelemetryDsymService";
import TelemetryDsym from "Common/Models/DatabaseModels/TelemetryDsym";
import BadDataException from "Common/Types/Exception/BadDataException";
import NotAuthorizedException from "Common/Types/Exception/NotAuthorizedException";
import ColumnLength from "Common/Types/Database/ColumnLength";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  AppleSymbolFile,
  StoredAppleSymbolFile,
} from "Common/Utils/Telemetry/AppleSymbols";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import logger from "Common/Server/Utils/Logger";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import DsymUploadReader, {
  UploadedFilePart,
} from "../Utils/Dsym/DsymUploadReader";
import DsymUploadThread, {
  DsymUploadBusyError,
} from "../Utils/Dsym/DsymUploadThread";

export {
  DSYM_UPLOAD_ZIP_LIMITS,
  MAX_DSYM_FILES_PER_REQUEST,
} from "../Utils/Dsym/DsymUploadReader";

/*
 * POST /dsyms/v1/upload (#9922): an iOS app's dSYMs, after a build, with a
 * telemetry ingestion key, so its crash and hang stacks read by function.
 *
 * Two ways in, one result:
 *
 *   - the OneUptime CLI (`oneuptime dsym upload`) reads the dSYMs on the
 *     build machine and sends only their symbol tables, as JSON:
 *     { appName, symbolFiles: [{ debugId, architecture, binaryName,
 *     symbols }] }, each table as Utils/Telemetry/AppleSymbols stores it. A
 *     large app's dSYM is hundreds of megabytes of DWARF; its symbols are a
 *     few;
 *   - curl sends the dSYMs as they are, as multipart file parts: each a
 *     dSYM's DWARF file (MyApp.app.dSYM/Contents/Resources/DWARF/MyApp) or
 *     a zip of .dSYM bundles, as Xcode archives and App Store Connect hand
 *     them out, with an optional appName field.
 *
 * Every file is read before any is saved, so a failed request leaves
 * nothing half uploaded; each UUID uploaded again replaces its rows, so a
 * CI re-run is safe. The answer lists every binary stored.
 *
 * Reading an upload - inflating its zips, reading each DWARF file's symbol
 * table, writing every table as OneUptime stores it - is done in a thread
 * of its own (DsymUploadThread, #12289), one upload at a time: this thread,
 * which serves the pod's other requests, only hands the upload over and
 * stores what comes back.
 *
 * A key pinned to one service is refused. A dSYM names the frames of every
 * app of the project that ships its binary, and replaces what was uploaded
 * for its UUID - while the key pinned to an app's service.name is the one
 * the docs have the app ship, which anyone can take out of it. A build
 * uploads with a key of its own.
 */

export const PINNED_KEY_DSYM_REFUSAL: string =
  "This telemetry ingestion key is pinned to a single service, so it cannot upload dSYMs: a dSYM names the frames of every app in the project that ships its binary. Upload with an unpinned server ingestion key, your build's, not the key your app ships with.";

function readText(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

// When a refused upload may come back, for clients that wait as told (curl --retry).
function setRetryAfter(res: ExpressResponse, retryAfterSeconds: number): void {
  const setHeader: unknown = (res as unknown as Record<string, unknown>)[
    "setHeader"
  ];

  if (typeof setHeader === "function") {
    (setHeader as (name: string, value: string) => void).call(
      res,
      "Retry-After",
      String(retryAfterSeconds),
    );
  }
}

export default class DsymIngestService {
  /*
   * The symbol files a CLI upload holds, each checked: its UUID, its
   * architecture and binary, and a table as OneUptime stores one. The
   * upload's thread reads them (DsymUploadReader); these are the same
   * readers, for a caller with the upload in hand.
   */
  public static readSymbolFilesFromJson(body: unknown): Array<AppleSymbolFile> {
    return DsymUploadReader.readSymbolFilesFromJson(body);
  }

  // The symbol files a multipart upload's dSYMs hold, each read in full.
  public static readSymbolFilesFromParts(
    parts: Array<UploadedFilePart>,
  ): Array<AppleSymbolFile> {
    return DsymUploadReader.readSymbolFilesFromParts(parts);
  }

  /*
   * Each UUID once - the last given wins, as a re-upload does - bounded,
   * and every name fitting its column; a binary with no function symbols
   * left out (DsymUploadReader.normalizeSymbolFiles).
   */
  public static normalizeSymbolFiles(
    files: Array<AppleSymbolFile>,
  ): Array<AppleSymbolFile> {
    return DsymUploadReader.normalizeSymbolFiles(files);
  }

  @CaptureSpan()
  public static async uploadDsyms(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const projectId: ObjectID | undefined = (req as TelemetryRequest)
        .projectId;

      if (!projectId) {
        throw new BadDataException(
          "Invalid request - projectId not found in request.",
        );
      }

      if ((req as TelemetryRequest).ingestionKeyPolicy?.pinnedServiceName) {
        throw new NotAuthorizedException(PINNED_KEY_DSYM_REFUSAL);
      }

      const body: JSONObject =
        req.body && typeof req.body === "object" && !Array.isArray(req.body)
          ? (req.body as JSONObject)
          : {};
      const appName: string = readText(body["appName"]).slice(
        0,
        ColumnLength.ShortText,
      );

      /*
       * The route's multipart middleware puts the parts on req.files, read
       * as what this service knows of them (as SourceMapIngestService does).
       */
      const uploaded: unknown = (req as ExpressRequest & { files?: unknown })
        .files;
      const parts: Array<UploadedFilePart> = Array.isArray(uploaded)
        ? (uploaded as Array<UploadedFilePart>)
        : [];

      /*
       * Read in the upload's thread: here, only the CLI's binaries are
       * picked out of its JSON first - each one's fields that are text, and
       * refused here when there are none or too many.
       */
      const files: Array<StoredAppleSymbolFile> = await DsymUploadThread.read(
        parts.length > 0
          ? { parts: parts }
          : { json: DsymUploadReader.jsonUploadOf(body) },
      );

      const stored: Array<JSONObject> = [];

      for (const file of files) {
        const dsym: TelemetryDsym =
          await TelemetryDsymService.replaceSymbolFile({
            projectId,
            file,
            appName: appName || undefined,
          });

        stored.push({
          _id: dsym.id?.toString() || "",
          debugId: file.debugId,
          architecture: file.architecture,
          binaryName: file.binaryName,
          symbolCount: dsym.symbolCount ?? file.symbolCount,
        });
      }

      logger.debug(
        `Stored ${stored.length} dSYM(s) in project ${projectId.toString()}`,
      );

      return Response.sendJsonObjectResponse(req, res, {
        appName: appName,
        dsyms: stored,
      });
    } catch (err) {
      if (err instanceof DsymUploadBusyError) {
        setRetryAfter(res, err.retryAfterSeconds);
      }

      return next(err);
    }
  }
}
