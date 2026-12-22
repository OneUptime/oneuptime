/**
 * Stand-ins for the nginx envsubst-on-templates.sh asks whether it takes
 * NGINX_SSL_ECDH_CURVE (#13985): the script runs `nginx -t` on a small
 * config of its own, whose server answers no TLS handshake, and keeps the
 * list nginx takes.
 *
 * The suites that render the template run the real script with the PATH
 * they give it, where it finds whatever nginx the machine has: the ingress
 * image's, which takes the default list, or a CI runner's older one, whose
 * OpenSSL may know none of its ML-KEM groups and would have the script
 * leave them out. So they hand the script scriptPath(): theirs, with an
 * nginx first that takes every list, as the image's takes the default.
 * NginxTlsPqc.test.js hands it ones that take less (stubNginx).
 */

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

/*
 * A folder holding an `nginx` that answers `nginx -t ... -c <config>` as one
 * whose OpenSSL knows `knownGroups` would: it takes a config whose
 * ssl_ecdh_curve names only groups among them (split at ":" and "/"), or
 * `auto`, and refuses any other, as OpenSSL refuses a list for one group it
 * does not know. `knownGroups` null takes every list; `brokenConfigs` true
 * refuses every config, as an nginx that cannot test one. It records each
 * call's arguments and config in `log` ({ directory, log }).
 */
function stubNginx(options) {
  const given = options || {};
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-nginx-stub-"),
  );
  const log = path.join(directory, "calls.log");
  const known =
    given.knownGroups === null || given.knownGroups === undefined
      ? null
      : `:${given.knownGroups.join(":")}:`;
  const script = [
    "#!/bin/sh",
    "# A stand-in nginx (packages/Nginx/Tests/StubNginx.js).",
    'config=""',
    `printf 'args: %s\\n' "$*" >> '${log}'`,
    'while [ "$#" -gt 0 ]; do',
    '  case "$1" in',
    '    -c) config="$2"; shift 2 ;;',
    "    *) shift ;;",
    "  esac",
    "done",
    `if [ -n "$config" ]; then cat "$config" >> '${log}'; fi`,
    `printf '%s\\n' '----' >> '${log}'`,
    given.brokenConfigs ? "exit 1" : "",
    known === null ? "exit 0" : "",
    "list=$(sed -n 's/^[[:space:]]*ssl_ecdh_curve[[:space:]]*\\(.*\\);[[:space:]]*$/\\1/p' \"$config\")",
    '[ "$list" = auto ] && exit 0',
    `known='${known}'`,
    'rest="$list:"',
    'while [ -n "$rest" ]; do',
    '  group="${rest%%[/:]*}"',
    '  rest="${rest#*[/:]}"',
    '  [ -n "$group" ] || continue',
    '  case "$known" in',
    '    *":$group:"*) ;;',
    '    *) echo "nginx: [emerg] SSL_CTX_set1_curves_list(\\"$list\\") failed" >&2; exit 1 ;;',
    "  esac",
    "done",
    "exit 0",
    "",
  ].join("\n");

  fs.writeFileSync(path.join(directory, "nginx"), script, { mode: 0o755 });

  return { directory, log };
}

// `directory` first, then the PATH the tests run with.
function pathWith(directory) {
  return `${directory}${path.delimiter}${process.env.PATH || ""}`;
}

// The PATH the tests run with, less every folder that holds an nginx.
function pathWithoutNginx() {
  return (process.env.PATH || "")
    .split(path.delimiter)
    .filter((directory) => {
      return directory && !fs.existsSync(path.join(directory, "nginx"));
    })
    .join(path.delimiter);
}

let everyList = null;

// The PATH to run envsubst-on-templates.sh with: an nginx that takes every group list first, as the image's takes the default.
function scriptPath() {
  if (!everyList) {
    everyList = stubNginx({ knownGroups: null });
    process.on("exit", () => {
      fs.rmSync(everyList.directory, { recursive: true, force: true });
    });
  }

  return pathWith(everyList.directory);
}

module.exports = { pathWith, pathWithoutNginx, scriptPath, stubNginx };
