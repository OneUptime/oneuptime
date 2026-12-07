import { readDsymSymbolFilesFromBytes } from "Common/Server/Utils/Telemetry/AppleDebugSymbols/DsymFiles";
import { ZipReadOptions } from "Common/Server/Utils/Telemetry/AppleDebugSymbols/ZipArchive";
import BadDataException from "Common/Types/Exception/BadDataException";
import ColumnLength from "Common/Types/Database/ColumnLength";
import { JSONObject } from "Common/Types/JSON";
import {
  AppleSymbol,
  AppleSymbolFile,
  AppleSymbolTable,
  StoredAppleSymbolFile,
  countStoredAppleSymbols,
  decodeAppleSymbols,
  encodeAppleSymbols,
  normalizeAppleDebugId,
} from "Common/Utils/Telemetry/AppleSymbols";

/*
 * WHAT A dSYM UPLOAD HOLDS (#9922), READ WHERE IT COSTS NO REQUEST (#12289).
 *
 * POST /dsyms/v1/upload (DsymIngestService) takes the CLI's symbol tables as
 * JSON, or the dSYMs themselves as multipart file parts. Reading either is
 * CPU alone: zips inflated and checked, each DWARF file's symbol table read
 * and sorted, every table checked and written as OneUptime stores it. That
 * is read() here, which the upload's thread runs (DsymUploadThread,
 * DsymUploadWorker.cjs) - so this module loads the readers and nothing
 * else: no database, no server.
 */

// The most symbol files one request may hold.
export const MAX_DSYM_FILES_PER_REQUEST: number = 200;

/*
 * What an uploaded zip may inflate to, one DWARF file and all of them: an
 * upload is at most 50 MB a file, and a zip that inflates past these is
 * refused rather than read into memory. A larger app's dSYMs go through the
 * CLI, which reads them where they are and sends their symbols alone.
 */
export const DSYM_UPLOAD_ZIP_LIMITS: ZipReadOptions = {
  maxEntryBytes: 256 * 1024 * 1024,
  maxTotalBytes: 512 * 1024 * 1024,
};

export interface UploadedFilePart {
  fieldname: string;
  originalname: string;
  buffer: Buffer;
}

// A binary the CLI sent, as much of it as is read: its fields that are text.
export interface DsymJsonSymbolFile {
  debugId?: string | undefined;
  binaryName?: string | undefined;
  architecture?: string | undefined;
  symbols?: string | undefined;
}

export interface DsymJsonUpload {
  symbolFiles: Array<DsymJsonSymbolFile>;
}

// An upload to read: the dSYMs as sent, or the CLI's symbol tables.
export type DsymUpload =
  | { parts: Array<UploadedFilePart> }
  | { json: DsymJsonUpload };

// Why a read failed, as the upload's thread tells it.
export interface DsymReadFailure {
  // The upload was wrong (a 400), not the reading of it.
  badData: boolean;
  message: string;
}

function readText(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function textOrNothing(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

function asObject(value: unknown): JSONObject {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as JSONObject)
    : {};
}

export default class DsymUploadReader {
  /*
   * Each binary the upload names, read, checked and kept once
   * (normalizeSymbolFiles), its symbols written as OneUptime stores them.
   * What the request thread did for an upload before #12289, and what its
   * thread does now: the stored tables are the same, byte for byte.
   */
  public static read(upload: DsymUpload): Array<StoredAppleSymbolFile> {
    const files: Array<AppleSymbolFile> = DsymUploadReader.normalizeSymbolFiles(
      "parts" in upload
        ? DsymUploadReader.readSymbolFilesFromParts(upload.parts)
        : DsymUploadReader.readSymbolFilesFromJson(upload.json),
    );

    return files.map((file: AppleSymbolFile): StoredAppleSymbolFile => {
      const symbols: string = encodeAppleSymbols({
        symbols: file.symbols,
        textEndOffset: file.textEndOffset,
      });

      return {
        debugId: file.debugId,
        architecture: file.architecture,
        binaryName: file.binaryName,
        symbols: symbols,
        symbolCount: countStoredAppleSymbols(symbols),
      };
    });
  }

  /*
   * The CLI's upload as its thread is handed it: each binary's four fields
   * readSymbolFilesFromJson reads, where they are text. Anything else in the
   * body is never copied to the thread, and a body with no binaries, or
   * more than a request may hold, is refused here, as
   * readSymbolFilesFromJson refuses it.
   */
  public static jsonUploadOf(body: unknown): DsymJsonUpload {
    return {
      symbolFiles: DsymUploadReader.getSymbolFiles(body).map(
        (raw: unknown): DsymJsonSymbolFile => {
          const file: JSONObject = asObject(raw);

          return {
            debugId: textOrNothing(file["debugId"]),
            binaryName: textOrNothing(file["binaryName"]),
            architecture: textOrNothing(file["architecture"]),
            symbols: textOrNothing(file["symbols"]),
          };
        },
      ),
    };
  }

  /*
   * The symbol files a CLI upload holds, each checked: its UUID, its
   * architecture and binary, and a table as OneUptime stores one.
   */
  public static readSymbolFilesFromJson(body: unknown): Array<AppleSymbolFile> {
    return DsymUploadReader.getSymbolFiles(body).map(
      (raw: unknown, index: number): AppleSymbolFile => {
        const file: JSONObject = asObject(raw);
        const debugId: string | null = normalizeAppleDebugId(file["debugId"]);
        const binaryName: string = readText(file["binaryName"]);
        const architecture: string = readText(file["architecture"]);
        const table: AppleSymbolTable | null =
          typeof file["symbols"] === "string"
            ? decodeAppleSymbols(file["symbols"])
            : null;

        if (!debugId) {
          throw new BadDataException(
            `Symbol file ${index + 1} has no binary UUID: 32 hexadecimal digits, with or without dashes.`,
          );
        }

        if (!binaryName || !architecture) {
          throw new BadDataException(
            `Symbol file ${index + 1} needs its binaryName and architecture.`,
          );
        }

        if (!table) {
          throw new BadDataException(
            `The symbols of ${binaryName} (${debugId}) are not a table the OneUptime CLI writes. Upload them again with the CLI, or upload the dSYM itself.`,
          );
        }

        return {
          debugId,
          binaryName,
          architecture,
          textEndOffset: table.textEndOffset,
          symbols: table.offsets.map(
            (offset: number, symbolIndex: number): AppleSymbol => {
              return { offset, name: table.names[symbolIndex]! };
            },
          ),
        };
      },
    );
  }

  // The symbol files a multipart upload's dSYMs hold, each read in full.
  public static readSymbolFilesFromParts(
    parts: Array<UploadedFilePart>,
  ): Array<AppleSymbolFile> {
    if (parts.length === 0) {
      throw new BadDataException(
        "No dSYM was uploaded. Attach each dSYM's DWARF file, or a zip of .dSYM bundles, as a multipart file part.",
      );
    }

    const files: Array<AppleSymbolFile> = [];

    for (const part of parts) {
      const name: string = part.originalname || part.fieldname || "dSYM";

      if (!part.buffer || part.buffer.length === 0) {
        throw new BadDataException(`${name} is empty.`);
      }

      let read: Array<AppleSymbolFile>;

      try {
        read = readDsymSymbolFilesFromBytes(
          part.buffer,
          name,
          DSYM_UPLOAD_ZIP_LIMITS,
        );
      } catch (err) {
        throw new BadDataException(
          err instanceof Error ? err.message : `${name} could not be read.`,
        );
      }

      if (read.length === 0) {
        throw new BadDataException(
          `${name} holds no binary with a UUID and function symbols. Upload the .dSYM's DWARF file, or a zip of .dSYM bundles.`,
        );
      }

      files.push(...read);
    }

    return files;
  }

  /*
   * Each UUID once - the last given wins, as a re-upload does - bounded,
   * and every name fitting its column. A binary with no function symbols
   * (stripped before its dSYM was made) names no frame, so it is left out;
   * the answer lists what was stored, so the upload shows it is missing.
   */
  public static normalizeSymbolFiles(
    files: Array<AppleSymbolFile>,
  ): Array<AppleSymbolFile> {
    const byDebugId: Map<string, AppleSymbolFile> = new Map<
      string,
      AppleSymbolFile
    >();
    let withoutSymbols: AppleSymbolFile | null = null;

    for (const file of files) {
      const debugId: string | null = normalizeAppleDebugId(file.debugId);

      if (!debugId) {
        continue;
      }

      if (file.symbols.length === 0) {
        withoutSymbols = withoutSymbols || { ...file, debugId };
        continue;
      }

      byDebugId.delete(debugId);
      byDebugId.set(debugId, {
        ...file,
        debugId,
        binaryName: file.binaryName.slice(0, ColumnLength.ShortText),
        architecture: file.architecture.slice(0, ColumnLength.ShortText),
      });
    }

    const normalized: Array<AppleSymbolFile> = Array.from(byDebugId.values());

    if (normalized.length === 0 && withoutSymbols) {
      throw new BadDataException(
        `There are no function symbols in ${withoutSymbols.binaryName} (${withoutSymbols.debugId}): a binary stripped before its dSYM is made leaves none.`,
      );
    }

    if (normalized.length > MAX_DSYM_FILES_PER_REQUEST) {
      throw new BadDataException(
        `At most ${MAX_DSYM_FILES_PER_REQUEST} binaries can be uploaded in one request. Split the upload across requests.`,
      );
    }

    return normalized;
  }

  // Why a read failed, as its thread sends it back: a message, and whose fault.
  public static describeError(error: unknown): DsymReadFailure {
    const message: unknown =
      error && typeof error === "object"
        ? (error as { message?: unknown }).message
        : undefined;

    return {
      badData: error instanceof BadDataException,
      message: typeof message === "string" ? message : String(error),
    };
  }

  // The error a read failed with, back on the request thread.
  public static reviveError(failure: unknown): Error {
    const described: JSONObject = asObject(failure);
    const message: string =
      typeof described["message"] === "string"
        ? described["message"]
        : "The dSYMs could not be read.";

    return described["badData"] === true
      ? new BadDataException(message)
      : new Error(message);
  }

  /*
   * A CLI upload's binaries, before any is read: none, or more than a
   * request may hold, is refused.
   */
  private static getSymbolFiles(body: unknown): Array<unknown> {
    const symbolFiles: unknown = asObject(body)["symbolFiles"];

    if (!Array.isArray(symbolFiles) || symbolFiles.length === 0) {
      throw new BadDataException(
        "Send symbolFiles, as the OneUptime CLI reads them from your dSYMs, or the dSYMs themselves as multipart file parts.",
      );
    }

    if (symbolFiles.length > MAX_DSYM_FILES_PER_REQUEST) {
      throw new BadDataException(
        `At most ${MAX_DSYM_FILES_PER_REQUEST} symbol files can be uploaded in one request.`,
      );
    }

    return symbolFiles;
  }
}
