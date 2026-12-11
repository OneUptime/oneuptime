import {
  DIAGNOSE_SCRIPT_FILE,
  INSTALL_SCRIPTS,
  INSTALL_SCRIPTS_ROUTE,
  InstallScriptEntry,
  InstallScriptName,
  getInstallScriptEntry,
  getInstallScriptFile,
} from "Common/Types/InstallScripts/InstallScripts";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import fs from "fs";
import path from "path";

/*
 * Serves the install scripts in Common/Types/InstallScripts, and the files
 * they download, from the App image:
 *
 *   GET /install/<name>          the entry's install script
 *   GET /install/<name>/<file>   one of its files
 *
 * These are piped into a root shell on customers' machines, so:
 *
 *   - the body is the file as the image holds it, read-only and owned by
 *     root (packages/App/Dockerfile.tpl): nothing a request says reaches it.
 *     Every listed file is read once, when the router is made (a few hundred
 *     kilobytes in all), so a request never touches the disk; for diagnose.sh
 *     alone, this OneUptime's own release (APP_VERSION) is stamped once then
 *     (#13126), so the copy people download says which release it came from;
 *   - a request picks an entry and a file by their exact names in the
 *     list, never a path on disk, so "../" and absolute paths are no file
 *     of any entry and answer 404;
 *   - every answer is plain text (a browser shows the script to read
 *     before it runs, and nothing sniffs it as anything else) and is never
 *     stored by a browser or a proxy, so the day OneUptime is upgraded every
 *     download is the new release's;
 *   - the release the files are from is in X-OneUptime-Version, so
 *     `curl -sI` says which script someone ran.
 *
 * The scripts tell an older OneUptime by its answer: one that does not
 * serve these answers 404 (or its own page, as HTML), and the scripts then
 * download their files from GitHub. So an entry or file this release lacks
 * is a 404, but a listed file this image cannot read is a 500: the scripts
 * stop there instead of quietly taking another release's files.
 */

export interface InstallFilesRouterOptions {
  /*
   * The folder each entry's sourceDirectory is in: /usr/src in the image,
   * where the Dockerfile copies agents/<Agent> to /usr/src/agents/<Agent>.
   */
  root: string;
  // The release the image is (APP_VERSION). Empty when unknown.
  version: string;
}

// The release, as X-OneUptime-Version carries it: none for "unknown".
export function getServedVersion(version: string | null | undefined): string {
  const trimmed: string = (version || "").trim();

  return trimmed && trimmed !== "unknown" ? trimmed : "";
}

const DIAGNOSE_RELEASE_LINE: RegExp = /^SCRIPT_RELEASE=""$/m;
const SAFE_RELEASE_VERSION: RegExp = /^[0-9A-Za-z][0-9A-Za-z._+-]*$/;

/*
 * Stamps this OneUptime's release into HelmChart/Public/diagnose.sh when
 * /install/diagnose serves it (#13126), so the downloaded copy knows which
 * release it came from. Left untouched when the server has no release
 * version (unknown or blank) or when the value is not a plain version token
 * safe inside bash double quotes.
 */
export function stampDiagnoseScript(
  content: Buffer,
  version: string | null | undefined,
): Buffer {
  const served: string = getServedVersion(version);

  if (!served || !SAFE_RELEASE_VERSION.test(served)) {
    return content;
  }

  const text: string = content.toString("utf8");

  if (!DIAGNOSE_RELEASE_LINE.test(text)) {
    return content;
  }

  const stamped: string = text.replace(DIAGNOSE_RELEASE_LINE, (): string => {
    return `SCRIPT_RELEASE="${served}"`;
  });

  return Buffer.from(stamped, "utf8");
}

function setCommonHeaders(
  res: ExpressResponse,
  options: InstallFilesRouterOptions,
): void {
  res.setHeader("Content-Type", "text/plain; charset=utf-8");
  res.setHeader("Cache-Control", "no-store");
  res.setHeader("X-Content-Type-Options", "nosniff");

  const version: string = getServedVersion(options.version);

  if (version) {
    res.setHeader("X-OneUptime-Version", version);
  }
}

/*
 * What a request that names no entry or file of one is told: the scripts
 * this OneUptime serves. Nothing from the request is in it, and no product
 * name either: a licence can rename the product, and this text knows no
 * project's branding.
 */
export const NOT_FOUND_HEADLINE: string =
  "Not found. These install scripts are served here:";

export function getNotFoundText(): string {
  const scripts: Array<InstallScriptEntry> = INSTALL_SCRIPTS.filter(
    (entry: InstallScriptEntry): boolean => {
      return Boolean(entry.script);
    },
  );

  const addressOf: (entry: InstallScriptEntry) => string = (
    entry: InstallScriptEntry,
  ): string => {
    return `${INSTALL_SCRIPTS_ROUTE}/${entry.name}`;
  };

  // A table in a terminal: every agent's name starts in the same column.
  const width: number = Math.max(
    ...scripts.map((entry: InstallScriptEntry): number => {
      return addressOf(entry).length;
    }),
  );

  const lines: Array<string> = scripts.map(
    (entry: InstallScriptEntry): string => {
      return `  ${addressOf(entry).padEnd(width)}   ${entry.title}`;
    },
  );

  return [NOT_FOUND_HEADLINE, "", ...lines, ""].join("\n");
}

function sendNotFound(
  res: ExpressResponse,
  options: InstallFilesRouterOptions,
): void {
  setCommonHeaders(res, options);
  res.status(404).send(getNotFoundText());
}

// The key of an entry's file in the files read when the router was made.
function fileKey(entry: InstallScriptEntry, file: string): string {
  return `${entry.name}/${file}`;
}

/*
 * Every listed file, read from the image once. A file the image lacks is
 * logged here and kept as null: its address then answers 500, never 404,
 * which the scripts would take for an older OneUptime.
 */
export function readInstallFiles(
  root: string,
  version?: string,
): Map<string, Buffer | null> {
  const files: Map<string, Buffer | null> = new Map();

  for (const entry of INSTALL_SCRIPTS) {
    for (const file of entry.files) {
      try {
        let content: Buffer = fs.readFileSync(
          path.join(root, entry.sourceDirectory, file),
        );

        if (
          entry.name === InstallScriptName.Diagnose &&
          file === DIAGNOSE_SCRIPT_FILE
        ) {
          content = stampDiagnoseScript(content, version);
        }

        files.set(fileKey(entry, file), content);
      } catch (err) {
        logger.error(
          `Install scripts: cannot read ${entry.sourceDirectory}/${file} under ${root}, which ${INSTALL_SCRIPTS_ROUTE}/${entry.name} serves. The image should carry it (packages/App/Dockerfile.tpl).`,
        );
        logger.error(err);
        files.set(fileKey(entry, file), null);
      }
    }
  }

  return files;
}

function sendInstallFile(data: {
  res: ExpressResponse;
  entry: InstallScriptEntry;
  file: string;
  files: Map<string, Buffer | null>;
  options: InstallFilesRouterOptions;
}): void {
  const { res, entry, file, files, options } = data;
  const content: Buffer | null = files.get(fileKey(entry, file)) || null;

  setCommonHeaders(res, options);

  if (!content) {
    res
      .status(500)
      .send(
        `This OneUptime cannot read ${INSTALL_SCRIPTS_ROUTE}/${entry.name}/${file}. Its logs say why.\n`,
      );
    return;
  }

  res.setHeader(
    "Content-Disposition",
    `inline; filename="${path.posix.basename(file)}"`,
  );
  res.status(200).send(content);
}

export function createInstallFilesRouter(
  options: InstallFilesRouterOptions,
): ExpressRouter {
  const router: ExpressRouter = Express.getRouter();
  const files: Map<string, Buffer | null> = readInstallFiles(
    options.root,
    options.version,
  );

  // An entry's install script: /install/proxmox-agent.
  router.get("/:name", (req: ExpressRequest, res: ExpressResponse): void => {
    const entry: InstallScriptEntry | null = getInstallScriptEntry(
      req.params["name"],
    );

    if (!entry || !entry.script) {
      return sendNotFound(res, options);
    }

    return sendInstallFile({
      res,
      entry,
      file: entry.script,
      files,
      options,
    });
  });

  // One of its files: /install/database-agent/configs/postgresql.yaml.
  router.get("/:name/*", (req: ExpressRequest, res: ExpressResponse): void => {
    const entry: InstallScriptEntry | null = getInstallScriptEntry(
      req.params["name"],
    );
    const file: string | null = entry
      ? getInstallScriptFile(entry, req.params[0])
      : null;

    if (!entry || !file) {
      return sendNotFound(res, options);
    }

    return sendInstallFile({ res, entry, file, files, options });
  });

  // Anything else under /install is no file either.
  router.get("*", (_req: ExpressRequest, res: ExpressResponse): void => {
    return sendNotFound(res, options);
  });

  return router;
}
