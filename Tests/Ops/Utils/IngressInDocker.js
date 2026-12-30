"use strict";

/**
 * The ingress in a container, for the suites that run it in front of a
 * stand-in App: its template, rendered by its own envsubst-on-templates.sh in
 * the nginx image the ingress image is built FROM, with its nginx.conf.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");

const { REPO_ROOT } = require("./ComposePorts");

const NGINX_DIRECTORY = path.join(REPO_ROOT, "packages", "Nginx");
// What the stand-ins run in.
const NODE_IMAGE = "public.ecr.aws/docker/library/node:26-alpine3.24";

/** The nginx image the ingress image is built FROM (its base stage). */
function nginxImage() {
  const dockerfile = fs.readFileSync(
    path.join(NGINX_DIRECTORY, "Dockerfile.tpl"),
    "utf8",
  );
  const match = /^FROM\s+(nginx:\S+)\s+AS\s+base\s*$/m.exec(dockerfile);

  if (!match) {
    throw new Error(
      "packages/Nginx/Dockerfile.tpl has no FROM nginx:... AS base",
    );
  }

  return match[1];
}

function docker(args, options) {
  const result = spawnSync("docker", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    timeout: 5 * 60 * 1000,
    ...(options || {}),
  });

  return {
    status: result.status,
    stdout: result.stdout || "",
    output: `${result.stdout || ""}${result.stderr || ""}${result.error ? String(result.error) : ""}`,
  };
}

/** A pull that a registry's passing hiccup does not fail. */
function pull(image) {
  let last = null;

  for (let attempt = 1; attempt <= 3; attempt++) {
    last = docker(["pull", "--quiet", image]);

    if (last.status === 0) {
      return;
    }
  }

  throw new Error(`docker pull ${image} failed: ${last.output}`);
}

/** Starts the ingress in the background, with docker run's `options`. */
function runIngress(options) {
  const mounts = Object.entries({
    "default.conf.template": "/etc/nginx/templates/default.conf.template",
    "envsubst-on-templates.sh": "/etc/nginx/envsubst-on-templates.sh",
    "nginx.conf": "/etc/nginx/nginx.conf",
  }).flatMap(([file, target]) => {
    return ["-v", `${path.join(NGINX_DIRECTORY, file)}:${target}:ro`];
  });

  return docker([
    "run",
    "-d",
    ...options,
    ...mounts,
    nginxImage(),
    "sh",
    "-c",
    "sh /etc/nginx/envsubst-on-templates.sh && exec nginx -g 'daemon off;'",
  ]);
}

/**
 * A self-signed certificate for `name` in `directory`, named as the ingress
 * names them (Nginx/envsubst-on-templates.sh: <name>.crt and .key).
 */
function makeCertificate(directory, name) {
  const certificate = path.join(directory, `${name}.crt`);
  const key = path.join(directory, `${name}.key`);
  const result = spawnSync(
    "openssl",
    [
      "req",
      "-x509",
      "-newkey",
      "rsa:2048",
      "-nodes",
      "-subj",
      `/CN=${name}`,
      "-addext",
      `subjectAltName=DNS:${name}`,
      "-keyout",
      key,
      "-out",
      certificate,
      "-days",
      "1",
    ],
    { encoding: "utf8" },
  );

  if (result.status !== 0) {
    throw new Error(
      `openssl could not make a certificate for ${name}: ${result.stderr || result.error}`,
    );
  }

  // The container's nginx reads them as another user than the one who made them.
  fs.chmodSync(certificate, 0o644);
  fs.chmodSync(key, 0o644);
}

module.exports = {
  NODE_IMAGE,
  docker,
  makeCertificate,
  nginxImage,
  pull,
  runIngress,
};
