"use strict";

/**
 * Reads a .tar.gz as tar does: the files it holds, by their paths, as the
 * support bundles of `npm run doctor -- --bundle` (Scripts/Install/
 * SupportBundle.js) and `diagnose.sh --bundle` write them (#12797). It
 * takes each way a tar names a long path: ustar's name prefix, GNU's
 * ././@LongLink before the entry (GNU's and BusyBox's tar), and pax's path
 * record (macOS's tar).
 */

const zlib = require("zlib");

// A text field of a header: up to its first NUL.
const field = (block, start, length) => {
  const text = block.toString("utf8", start, start + length);
  const end = text.indexOf("\0");

  return end === -1 ? text : text.slice(0, end);
};

// A number field of a header: octal digits.
const octal = (block, start, length) => {
  return parseInt(field(block, start, length).trim() || "0", 8);
};

/*
 * The entries of a tar, in order: { path, type ("file" or "folder"), mode
 * (its permission bits), bytes, text }.
 */
const entriesOfTar = (tar) => {
  const entries = [];
  let longName = null;
  let paxPath = null;
  let offset = 0;

  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);

    if (
      header.every((byte) => {
        return byte === 0;
      })
    ) {
      break;
    }

    const size = octal(header, 124, 12);
    // A NUL type is a file, as in the tar before ustar.
    const type = String.fromCharCode(header[156] || 48);
    const body = tar.subarray(offset + 512, offset + 512 + size);

    offset += 512 + Math.ceil(size / 512) * 512;

    if (type === "L") {
      longName = body.toString("utf8").replace(/\0+$/, "");
      continue;
    }

    if (type === "x") {
      const record = /(?:^|\n)\d+ path=([^\n]*)\n/.exec(body.toString("utf8"));

      paxPath = record ? record[1] : null;
      continue;
    }

    if (type === "g") {
      continue;
    }

    // ustar's prefix; GNU's tar keeps other fields there.
    const prefix =
      header.toString("latin1", 257, 263) === "ustar\0"
        ? field(header, 345, 155)
        : "";
    const name = field(header, 0, 100);
    const entryPath =
      paxPath || longName || (prefix ? `${prefix}/${name}` : name);

    paxPath = null;
    longName = null;
    entries.push({
      path: entryPath.replace(/\/$/, ""),
      type: type === "5" ? "folder" : "file",
      mode: octal(header, 100, 8) & 0o7777,
      bytes: body,
      text: body.toString("utf8"),
    });
  }

  return entries;
};

const entriesOfTarGz = (archive) => {
  return entriesOfTar(zlib.gunzipSync(archive));
};

module.exports = { entriesOfTar, entriesOfTarGz };
