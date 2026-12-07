import {
  ExpressRequest,
  ExpressResponse,
  ExpressStatic,
  NextFunction,
  RequestHandler,
} from "./Express";
import fs from "fs";
import path from "path";

/*
 * FILES SENT AS THEY WERE COMPRESSED WHEN THEY WERE BUILT (#12392).
 *
 * A frontend's build writes, beside each script, stylesheet and the like, its
 * brotli (".br") and its gzip (".gz") - Common/UI/esbuild-precompress.js.
 * Here a request for such a file is answered with the one of those the
 * browser accepts (its Accept-Encoding), with Content-Encoding saying so,
 * the file's own Content-Type, and the headers `setHeaders` gives the file
 * itself - a hashed chunk is kept a year whichever is sent. Every answer for
 * a file that has them says Vary: Accept-Encoding, so a cache keeps one of
 * each. A request for any other file, or one whose browser takes neither,
 * goes on to `next`: the file as it is.
 *
 * nginx compresses no answer that already says Content-Encoding, so it
 * passes these through as they are, where it gzipped every one of them, on
 * every request, at level 5 (packages/Nginx/default.conf.template).
 *
 * An encoding older than its file is not used: a frontend rebuilt in watch
 * mode, which writes none, leaves its last production build's behind.
 *
 * sendFile does the same for one file a server names itself rather than
 * finds by a request's path: a site's Tailwind stylesheet, the session
 * recorder (#12519).
 */

export type PrecompressedEncoding = "br" | "gzip";

export type SetFileHeaders = (res: ExpressResponse, filePath: string) => void;

export interface PrecompressedFileToSend {
  req: ExpressRequest;
  res: ExpressResponse;
  // The file as it is: its encodings are beside it.
  filePath: string;
  // As PrecompressedFilesOptions' setHeaders.
  setHeaders: SetFileHeaders;
  /*
   * Sends the file as it is: where it has no encoding the request takes, or
   * the one chosen is gone by the time it is read.
   */
  sendAsItIs: () => void;
}

export interface PrecompressedFilesOptions {
  // The folder the files are in.
  root: string;
  /*
   * Sets an answer's headers - its Cache-Control above all - for the file it
   * is: called with the path of the file, never of its .br or .gz.
   */
  setHeaders: SetFileHeaders;
}

// A folder's address, which the file server does not answer with a file.
const FOLDER_ADDRESS: RegExp = /[\\/]$/;

interface Encoding {
  encoding: PrecompressedEncoding;
  // What the build adds to the file's name.
  suffix: string;
}

// A request's file under the root: where it is, and its path from the root.
interface RequestedFile {
  filePath: string;
  relativePath: string;
}

export default class PrecompressedFiles {
  // The encodings a build writes beside a file, in the order they are preferred.
  public static readonly ENCODINGS: ReadonlyArray<Encoding> = [
    { encoding: "br", suffix: ".br" },
    { encoding: "gzip", suffix: ".gz" },
  ];

  /*
   * The files a build compresses, by their extension: the build's own list
   * (Common/UI/esbuild-precompress.js). A test holds the two to each other.
   */
  public static readonly COMPRESSIBLE_EXTENSIONS: ReadonlyArray<string> = [
    ".js",
    ".mjs",
    ".css",
    ".json",
    ".map",
    ".svg",
    ".wasm",
    ".html",
    ".txt",
    ".xml",
    ".webmanifest",
  ];

  /*
   * The encodings a request's Accept-Encoding takes, of ENCODINGS, best
   * first: by their weights (q), brotli before gzip where they tie. None
   * for a request that names none, refuses them (q=0), or weighs the file
   * as it is (identity) above them. "*" stands for any it does not name,
   * and "x-gzip" for gzip.
   */
  public static acceptedEncodings(
    acceptEncoding: string | Array<string> | undefined,
  ): Array<PrecompressedEncoding> {
    const header: string = Array.isArray(acceptEncoding)
      ? acceptEncoding.join(",")
      : acceptEncoding || "";
    const weights: Map<string, number> = new Map<string, number>();

    for (const part of header.split(",")) {
      const [rawName, ...parameters] = part.split(";");
      const name: string = (rawName || "").trim().toLowerCase();

      if (!name) {
        continue;
      }

      let weight: number = 1;

      for (const parameter of parameters) {
        const [key, value] = parameter.split("=");

        if ((key || "").trim().toLowerCase() !== "q") {
          continue;
        }

        const parsed: number = Number((value || "").trim());

        // A weight that is no number is taken as a refusal.
        weight = Number.isFinite(parsed) ? Math.min(1, Math.max(0, parsed)) : 0;
      }

      const canonical: string = name === "x-gzip" ? "gzip" : name;

      weights.set(canonical, Math.max(weights.get(canonical) ?? 0, weight));
    }

    const weightOf: (encoding: string) => number = (
      encoding: string,
    ): number => {
      return weights.get(encoding) ?? weights.get("*") ?? 0;
    };

    const identity: number | undefined = weights.get("identity");

    return PrecompressedFiles.ENCODINGS.map(
      (encoding: Encoding): { encoding: PrecompressedEncoding; q: number } => {
        return { encoding: encoding.encoding, q: weightOf(encoding.encoding) };
      },
    )
      .filter((candidate: { q: number }): boolean => {
        return (
          candidate.q > 0 && (identity === undefined || candidate.q >= identity)
        );
      })
      .sort((a: { q: number }, b: { q: number }): number => {
        return b.q - a.q;
      })
      .map((candidate: { encoding: PrecompressedEncoding }) => {
        return candidate.encoding;
      });
  }

  /*
   * Answers a GET or HEAD for a file under `root` with its .br or .gz when
   * it has one the browser accepts, and hands every other request to `next`.
   */
  public static getHandler(options: PrecompressedFilesOptions): RequestHandler {
    const root: string = path.resolve(options.root);

    return (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): void => {
      PrecompressedFiles.answer({
        req,
        res,
        next,
        root,
        setHeaders: options.setHeaders,
      }).catch((error: unknown) => {
        next(error);
      });
    };
  }

  /*
   * `root`'s files, with `setHeaders`: each sent as it was compressed when
   * it was built where it can be (getHandler), and as it is otherwise.
   */
  public static getStaticFilesHandler(
    options: PrecompressedFilesOptions,
  ): RequestHandler {
    const precompressed: RequestHandler =
      PrecompressedFiles.getHandler(options);
    const asTheyAre: RequestHandler = ExpressStatic(options.root, {
      setHeaders: options.setHeaders,
    }) as RequestHandler;

    return (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): void => {
      precompressed(req, res, (error?: unknown): void => {
        if (error) {
          return next(error);
        }

        return asTheyAre(req, res, next);
      });
    };
  }

  /*
   * The file a request's path names under `root`, when it is one a build
   * compresses: null for any other, and for a path that leaves the root or
   * names a dotfile (which the file server does not serve either).
   */
  public static getRequestedFile(
    root: string,
    requestPath: string,
  ): RequestedFile | null {
    let decoded: string;

    try {
      decoded = decodeURIComponent(requestPath);
    } catch {
      return null;
    }

    if (
      decoded.includes("\0") ||
      FOLDER_ADDRESS.test(decoded) ||
      !PrecompressedFiles.COMPRESSIBLE_EXTENSIONS.includes(
        path.extname(decoded).toLowerCase(),
      )
    ) {
      return null;
    }

    const segments: Array<string> = decoded
      .split(/[\\/]/)
      .filter((segment: string): boolean => {
        return segment.length > 0;
      });

    if (
      segments.length === 0 ||
      segments.some((segment: string): boolean => {
        return segment.startsWith(".");
      })
    ) {
      return null;
    }

    const resolvedRoot: string = path.resolve(root);
    const filePath: string = path.join(resolvedRoot, ...segments);

    if (!filePath.startsWith(`${resolvedRoot}${path.sep}`)) {
      return null;
    }

    return { filePath, relativePath: segments.join("/") };
  }

  /*
   * Sends `filePath` as the .br or .gz beside it that the request's
   * Accept-Encoding takes, with the file's own Content-Type and the headers
   * `setHeaders` gives the file, and Vary: Accept-Encoding where it has
   * either. `sendAsItIs` sends it otherwise.
   */
  public static async sendFile(data: PrecompressedFileToSend): Promise<void> {
    const { req, res, filePath, sendAsItIs } = data;

    const [file, ...encodedFiles] = await Promise.all(
      [
        filePath,
        ...PrecompressedFiles.ENCODINGS.map((encoding: Encoding): string => {
          return `${filePath}${encoding.suffix}`;
        }),
      ].map(PrecompressedFiles.statOrNull),
    );

    if (!file || !file.isFile()) {
      return sendAsItIs();
    }

    const available: Array<Encoding> = PrecompressedFiles.ENCODINGS.filter(
      (_encoding: Encoding, index: number): boolean => {
        const encoded: fs.Stats | null | undefined = encodedFiles[index];

        return Boolean(
          encoded && encoded.isFile() && encoded.mtimeMs >= file.mtimeMs,
        );
      },
    );

    if (available.length === 0) {
      return sendAsItIs();
    }

    // Which is sent depends on the request's Accept-Encoding.
    res.vary("Accept-Encoding");

    const chosen: Encoding | undefined = PrecompressedFiles.acceptedEncodings(
      req.headers["accept-encoding"],
    )
      .map((name: PrecompressedEncoding): Encoding | undefined => {
        return available.find((encoding: Encoding): boolean => {
          return encoding.encoding === name;
        });
      })
      .find((encoding: Encoding | undefined): boolean => {
        return encoding !== undefined;
      });

    if (!chosen) {
      return sendAsItIs();
    }

    res.setHeader("Content-Encoding", chosen.encoding);
    res.type(path.extname(filePath));
    data.setHeaders(res, filePath);

    // From its own folder, so no folder above it is read as a dotfile's.
    res.sendFile(
      `${path.basename(filePath)}${chosen.suffix}`,
      { root: path.dirname(filePath), cacheControl: false },
      (error?: NodeJS.ErrnoException): void => {
        if (!error || res.headersSent || error.code === "ECONNABORTED") {
          return;
        }

        // Gone since it was looked at (a deploy replacing it): the file as it is.
        res.removeHeader("Content-Encoding");
        res.removeHeader("Content-Type");
        sendAsItIs();
      },
    );
  }

  private static async answer(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    next: NextFunction;
    root: string;
    setHeaders: SetFileHeaders;
  }): Promise<void> {
    const { req, res, next, root } = data;

    if (req.method !== "GET" && req.method !== "HEAD") {
      return next();
    }

    const requested: RequestedFile | null = PrecompressedFiles.getRequestedFile(
      root,
      req.path,
    );

    if (!requested) {
      return next();
    }

    return PrecompressedFiles.sendFile({
      req,
      res,
      filePath: requested.filePath,
      setHeaders: data.setHeaders,
      sendAsItIs: (): void => {
        next();
      },
    });
  }

  private static async statOrNull(filePath: string): Promise<fs.Stats | null> {
    try {
      return await fs.promises.stat(filePath);
    } catch {
      return null;
    }
  }
}
