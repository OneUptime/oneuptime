"use strict";

/**
 * No image is built on a base its publisher has stopped updating.
 *
 * Nothing fails when a base ends: its tag stays, a build still works, and only
 * brings no fix any more. The server's image stood on distroless's Debian 12
 * build for months after Google had removed that build, and the release's
 * vulnerability gate let through what was found in it, because the next build
 * was expected to bring the fixes (#22098).
 *
 * So a base goes on the list below when its publisher ends it, and this holds
 * every Dockerfile and Dockerfile.tpl in git to it: each FROM, and each ARG a
 * FROM may take its image from.
 */

const { spawnSync } = require("child_process");
const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

const ENDED_BASES = [
  {
    base: /\bgcr\.io\/distroless\/[a-z0-9-]+-debian(?:9|1[0-2])\b/,
    instead:
      "distroless's Debian 13 images: Google removed the Debian 12 builds on 2026-09-10 (GoogleContainerTools/distroless#2156)",
  },
];

const IMAGE = /^\s*(?:FROM\s+(?:--\S+\s+)*|ARG\s+\w+=)["']?([^\s"']+)/i;

/** The images a Dockerfile names, each with its line: [["12", "alpine:3.24"]]. */
function imagesIn(dockerfile) {
  return dockerfile.split("\n").flatMap((line, index) => {
    const image = IMAGE.exec(line);
    return image ? [[index + 1, image[1]]] : [];
  });
}

function endedBase(image) {
  return ENDED_BASES.find(({ base }) => {
    return base.test(image);
  });
}

function dockerfiles() {
  const listing = spawnSync(
    "git",
    ["ls-files", "-z", "--", "*Dockerfile*", "*.dockerfile"],
    { cwd: REPO_ROOT, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );
  if (listing.status !== 0) {
    throw new Error(`git ls-files failed: ${listing.stderr}`);
  }
  return listing.stdout.split("\0").filter((file) => {
    return file && fs.statSync(path.join(REPO_ROOT, file)).isFile();
  });
}

describe("the bases our images are built on", () => {
  const files = dockerfiles();

  test("reads the images of a FROM and of an ARG, a platform and a stage's name aside", () => {
    expect(
      imagesIn(
        [
          "ARG BASE=gcr.io/distroless/cc-debian13:nonroot",
          "# FROM gcr.io/distroless/cc-debian12",
          "FROM --platform=$BUILDPLATFORM golang:1.27 AS build",
          "FROM ${BASE}",
          "COPY --from=build /out /out",
        ].join("\n"),
      ),
    ).toEqual([
      [1, "gcr.io/distroless/cc-debian13:nonroot"],
      [3, "golang:1.27"],
      [4, "${BASE}"],
    ]);
  });

  test("finds the server's image among the Dockerfiles in git", () => {
    expect(files).toContain("rust/Dockerfile.app");
  });

  test("tells an ended base from the one that took its place", () => {
    expect(
      endedBase("gcr.io/distroless/static-debian12:nonroot"),
    ).toBeDefined();
    expect(endedBase("gcr.io/distroless/cc-debian12@sha256:0a")).toBeDefined();
    expect(
      endedBase("gcr.io/distroless/static-debian13:nonroot"),
    ).toBeUndefined();
    expect(endedBase("mirror.gcr.io/library/debian:12-slim")).toBeUndefined();
  });

  test("none has ended", () => {
    const ended = files.flatMap((file) => {
      return imagesIn(fs.readFileSync(path.join(REPO_ROOT, file), "utf8"))
        .filter(([, image]) => {
          return endedBase(image);
        })
        .map(([line, image]) => {
          return `${file}:${line}: ${image} gets no more fixes; use ${endedBase(image).instead}`;
        });
    });

    expect(ended).toEqual([]);
  });
});
