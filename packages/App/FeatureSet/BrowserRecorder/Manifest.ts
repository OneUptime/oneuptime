/*
 * The SERVER's view of the built recorder artifacts.
 *
 * This is the single source of truth for "which recorder artifact is
 * published, and what is its SRI hash". Everything that needs to answer that
 * question - the config endpoint's recorderVersion and recorderIntegrity
 * fields, and whatever route serves public/dist - must read it from here.
 *
 * The version was previously answered twice, independently: esbuild stamped
 * package.json's version into the artifact and named the file after it, while
 * the config endpoint returned an env var that defaulted to "1.0.0". Those two
 * numbers have never matched, and Scripts/Install/SyncPackageVersions.js
 * rewrites the first on every release, so they could not be kept matching by
 * hand either. A loader told to fetch v1.0.0 requests an artifact that was
 * never published.
 *
 * NOT under src/. src/ is browser code that esbuild bundles and ships to
 * third-party origins; this file reads the filesystem and only ever runs in
 * the App server process. It is deliberately outside this package's own
 * tsconfig "include" for the same reason - @types/node is absent there on
 * purpose - so the handful of Node globals it needs are declared locally,
 * exactly as Tests/SourceHygiene.test.ts does.
 */

declare function require(id: string): unknown;
declare const __dirname: string;

interface FileSystemLike {
  existsSync: (file: string) => boolean;
  readFileSync: (file: string, encoding: string) => string;
}

interface PathModuleLike {
  join: (...parts: Array<string>) => string;
}

const fs: FileSystemLike = require("fs") as FileSystemLike;
const nodePath: PathModuleLike = require("path") as PathModuleLike;

/* Mount point for both artifacts. Mirrors ARTIFACT_PATH_PREFIX in src/Config.ts. */
export const ARTIFACT_ROUTE_PREFIX: string = "/telemetry/session-replay";

export const LATEST_RECORDER_VERSION: string = "latest";

/*
 * The loader stub lives at a FIXED "v1" path with a short cache, and the
 * recorder lives at a mutable `latest` path which must never be cached. A bad
 * recorder release is therefore replaced at one stable URL, and every page
 * load receives the SRI value for the bytes that deployment currently serves.
 */
export const LOADER_ROUTE_PATH: string = `${ARTIFACT_ROUTE_PREFIX}/v1/recorder.js`;

export const LATEST_RECORDER_ROUTE_PATH: string = `${ARTIFACT_ROUTE_PREFIX}/latest/recorder.js`;

export const LOADER_CACHE_CONTROL: string = "public, max-age=300";

export const RECORDER_CACHE_CONTROL: string = "no-store";

/*
 * Content-hashed recorder URLs (/telemetry/session-replay/latest/recorder.<hash>.js)
 * are immutable by construction: the hash is derived from the exact SHA-384
 * digest of the built recorder.js bytes, and the server only serves the file
 * when the requested hash matches the current manifest. Browsers and CDNs can
 * therefore cache the ~105 KB bundle for a year without ever mismatching SRI,
 * while /latest/recorder.js stays `no-store` for backward compatibility.
 */
export const IMMUTABLE_RECORDER_CACHE_CONTROL: string =
  "public, max-age=31536000, immutable";

export const IMMUTABLE_RECORDER_HASH_PATTERN: RegExp = /^[A-Za-z0-9_-]{12,64}$/;

export const ARTIFACT_CONTENT_TYPE: string =
  "application/javascript; charset=utf-8";

export interface RecorderArtifact {
  bytes: number;
  integrity: string;
}

export interface RecorderManifest {
  recorderVersion: string;
  rrwebVersion: string;
  files: Record<string, RecorderArtifact>;
}

const SHA384_INTEGRITY_PATTERN: RegExp = /^sha384-([A-Za-z0-9+/]{64})$/;

function isSha384Integrity(integrity: string): boolean {
  return SHA384_INTEGRITY_PATTERN.test(integrity);
}

const DIST_DIRECTORY: string = nodePath.join(__dirname, "public", "dist");

const MANIFEST_PATH: string = nodePath.join(DIST_DIRECTORY, "manifest.json");

/*
 * Read once and memoised. The artifacts are produced at image build time and
 * cannot change while the process is alive, and the config endpoint is on a
 * hot path that must not do a synchronous read per request.
 *
 * `null` means "not built", which is the normal state in a dev checkout that
 * has never run `npm run build-frontend:browser-recorder`. Callers must treat
 * it as "session replay cannot be served" rather than substituting a guess -
 * a guessed version is the exact defect this module exists to remove.
 */
let cached: RecorderManifest | null = null;
let hasRead: boolean = false;

export function getRecorderManifest(): RecorderManifest | null {
  if (hasRead) {
    return cached;
  }

  hasRead = true;
  cached = readManifest();

  return cached;
}

/* Test seam only. Production never has a reason to re-read. */
export function resetRecorderManifestCache(): void {
  hasRead = false;
  cached = null;
}

function readManifest(): RecorderManifest | null {
  if (!fs.existsSync(MANIFEST_PATH)) {
    return null;
  }

  let parsed: unknown = null;

  try {
    parsed = JSON.parse(fs.readFileSync(MANIFEST_PATH, "utf8"));
  } catch {
    /*
     * A truncated or half-written manifest must not take down App boot. The
     * caller sees "not built" and session replay stays off.
     */
    return null;
  }

  return validateManifest(parsed);
}

export function validateManifest(parsed: unknown): RecorderManifest | null {
  if (!parsed || typeof parsed !== "object") {
    return null;
  }

  const raw: Record<string, unknown> = parsed as Record<string, unknown>;

  const recorderVersion: unknown = raw["recorderVersion"];
  const rrwebVersion: unknown = raw["rrwebVersion"];
  const files: unknown = raw["files"];

  if (recorderVersion !== LATEST_RECORDER_VERSION) {
    return null;
  }

  if (typeof rrwebVersion !== "string" || !rrwebVersion) {
    return null;
  }

  if (!files || typeof files !== "object") {
    return null;
  }

  const rawFiles: Record<string, unknown> = files as Record<string, unknown>;
  const validated: Record<string, RecorderArtifact> = {};

  for (const name of Object.keys(rawFiles)) {
    const entry: unknown = rawFiles[name];

    if (!entry || typeof entry !== "object") {
      return null;
    }

    const file: Record<string, unknown> = entry as Record<string, unknown>;
    const bytes: unknown = file["bytes"];
    const integrity: unknown = file["integrity"];

    if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) {
      return null;
    }

    /*
     * SHA-384 specifically: it is what the build emits, and accepting a
     * weaker or unrecognised algorithm here would silently downgrade the
     * integrity attribute the loader puts on the injected script tag.
     */
    if (typeof integrity !== "string" || !isSha384Integrity(integrity)) {
      return null;
    }

    validated[name] = { bytes: bytes, integrity: integrity };
  }

  if (!validated["recorder.js"] || !validated["loader.js"]) {
    return null;
  }

  return {
    recorderVersion: recorderVersion,
    rrwebVersion: rrwebVersion,
    files: validated,
  };
}

/*
 * The version the config endpoint must advertise. Null when nothing is built,
 * in which case the endpoint has to report the feature as disabled: telling a
 * recorder to load an artifact that does not exist gets it a 404 and a silent
 * no-op on the customer's page.
 */
export function getRecorderVersion(): string | null {
  const manifest: RecorderManifest | null = getRecorderManifest();

  return manifest ? manifest.recorderVersion : null;
}

/* SRI hash for the latest artifact, for the config response's recorderIntegrity. */
export function getRecorderIntegrity(): string | null {
  const manifest: RecorderManifest | null = getRecorderManifest();
  const file: RecorderArtifact | undefined = manifest
    ? manifest.files["recorder.js"]
    : undefined;

  return file ? file.integrity : null;
}

/*
 * Absolute path of an artifact on disk, or null when the name is not one this
 * build published. Name-based rather than path-based on purpose: the caller
 * passes a URL segment, and joining an unvalidated segment onto a directory
 * is a path traversal.
 */
export function getArtifactFilePath(fileName: string): string | null {
  const manifest: RecorderManifest | null = getRecorderManifest();

  if (!manifest || !manifest.files[fileName]) {
    return null;
  }

  return nodePath.join(DIST_DIRECTORY, fileName);
}

/*
 * The mutable latest artifact, or null when this deployment did not build it.
 * No caller-controlled path segment is accepted or joined to the filesystem.
 */
export function getLatestRecorderPath(): string | null {
  return getArtifactFilePath("recorder.js");
}

/*
 * Derive a short, URL-safe content hash from a validated SHA-384 SRI string
 * ("sha384-<base64>"). 16 base64url chars = 96 bits of SHA-384 digest, which
 * changes on any byte change to recorder.js and needs no Node crypto import.
 */
export function deriveRecorderContentHash(integrity: string): string | null {
  const match: RegExpMatchArray | null =
    SHA384_INTEGRITY_PATTERN.exec(integrity);

  if (!match || !match[1]) {
    return null;
  }

  return match[1]
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/[=]/g, "")
    .slice(0, 16);
}

/* Content hash for the currently built recorder.js artifact, or null if not built. */
export function getRecorderContentHash(): string | null {
  const integrity: string | null = getRecorderIntegrity();

  return integrity ? deriveRecorderContentHash(integrity) : null;
}

/*
 * Resolve the immutable content-hashed recorder artifact only when the
 * requested hash exactly matches the current build's content hash. Returning
 * null on any mismatch ensures a pod during a rolling deploy answers 404
 * (no-store) instead of serving different bytes under an immutable cache URL.
 */
export function getImmutableRecorderPath(hash: string): string | null {
  if (!IMMUTABLE_RECORDER_HASH_PATTERN.test(hash)) {
    return null;
  }

  const currentHash: string | null = getRecorderContentHash();

  if (!currentHash || hash !== currentHash) {
    return null;
  }

  return getLatestRecorderPath();
}
