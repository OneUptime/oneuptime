import zlib from "zlib";

/*
 * Reads the tables of a WOFF2 font, for the tests of the fonts OneUptime
 * serves (Server/Views/ArabicScriptFont, Server/Views/InterFontSubsets).
 *
 * WOFF2 (https://www.w3.org/TR/WOFF2/) names each table in a directory after
 * its 48-byte header, by an index into the tags it knows or, for any other
 * table, with its tag written out, and keeps every table in one Brotli
 * stream after that directory, in the directory's order, with no padding.
 * A table it transforms (glyf, loca, and hmtx at version 1) is stored in its
 * transformed form, which none of these readers needs.
 */

const WOFF2_HEADER_LENGTH: number = 48;

// The tags a WOFF2 directory names by index ("Known Table Tags").
const KNOWN_TABLE_TAGS: Array<string> = [
  "cmap",
  "head",
  "hhea",
  "hmtx",
  "maxp",
  "name",
  "OS/2",
  "post",
  "cvt ",
  "fpgm",
  "glyf",
  "loca",
  "prep",
  "CFF ",
  "VORG",
  "EBDT",
  "EBLC",
  "gasp",
  "hdmx",
  "kern",
  "LTSH",
  "PCLT",
  "VDMX",
  "vhea",
  "vmtx",
  "BASE",
  "GDEF",
  "GPOS",
  "GSUB",
  "EBSC",
  "JSTF",
  "MATH",
  "CBDT",
  "CBLC",
  "COLR",
  "CPAL",
  "SVG ",
  "sbix",
  "acnt",
  "avar",
  "bdat",
  "bloc",
  "bsln",
  "cvar",
  "fdsc",
  "feat",
  "fmtx",
  "fvar",
  "gvar",
  "hsty",
  "just",
  "lcar",
  "mort",
  "morx",
  "opbd",
  "prop",
  "trak",
  "Zapf",
  "Silf",
  "Glat",
  "Gloc",
  "Feat",
  "Sill",
];

// The index that says the table's own tag follows.
const OWN_TAG: number = 0x3f;

export type FontTables = Map<string, Buffer>;

// Every table of a WOFF2 font, by tag.
export const woff2Tables: (font: Buffer) => FontTables = (
  font: Buffer,
): FontTables => {
  if (font.subarray(0, 4).toString("latin1") !== "wOF2") {
    throw new Error("Not a WOFF2 font");
  }

  const tableCount: number = font.readUInt16BE(12);
  const compressedLength: number = font.readUInt32BE(20);
  let offset: number = WOFF2_HEADER_LENGTH;

  const readBase128: () => number = (): number => {
    let value: number = 0;

    for (let index: number = 0; index < 5; index++) {
      const byte: number = font[offset++]!;

      value = value * 128 + (byte & 0x7f);

      if ((byte & 0x80) === 0) {
        return value;
      }
    }

    throw new Error("Not a WOFF2 UIntBase128 number");
  };

  const directory: Array<{ tag: string; length: number }> = [];

  for (let table: number = 0; table < tableCount; table++) {
    const flags: number = font[offset++]!;
    const known: number = flags & OWN_TAG;
    let tag: string = KNOWN_TABLE_TAGS[known] || "";

    if (known === OWN_TAG) {
      tag = font.subarray(offset, offset + 4).toString("latin1");
      offset += 4;
    }

    const transformVersion: number = flags >> 6;
    const originalLength: number = readBase128();
    // glyf and loca are left as they are at version 3, every other table at 0.
    const isTransformed: boolean =
      tag === "glyf" || tag === "loca"
        ? transformVersion !== 3
        : transformVersion !== 0;

    directory.push({
      tag,
      length: isTransformed ? readBase128() : originalLength,
    });
  }

  const stream: Buffer = zlib.brotliDecompressSync(
    font.subarray(offset, offset + compressedLength),
  );
  const tables: FontTables = new Map<string, Buffer>();
  let start: number = 0;

  for (const entry of directory) {
    tables.set(entry.tag, stream.subarray(start, start + entry.length));
    start += entry.length;
  }

  return tables;
};

const tableOf: (font: Buffer, tag: string) => Buffer = (
  font: Buffer,
  tag: string,
): Buffer => {
  const table: Buffer | undefined = woff2Tables(font).get(tag);

  if (!table) {
    throw new Error(`The font has no ${tag} table`);
  }

  return table;
};

/*
 * The strings of a font's name table, by name ID: 0 is its copyright notice,
 * 1 its family, 14 the address of its licence.
 */
export const fontNames: (font: Buffer) => Map<number, Array<string>> = (
  font: Buffer,
): Map<number, Array<string>> => {
  const names: Map<number, Array<string>> = new Map<number, Array<string>>();
  const nameTable: Buffer | undefined = woff2Tables(font).get("name");

  if (!nameTable) {
    return names;
  }

  const recordCount: number = nameTable.readUInt16BE(2);
  const stringsStart: number = nameTable.readUInt16BE(4);

  for (let record: number = 0; record < recordCount; record++) {
    const at: number = 6 + record * 12;
    const platform: number = nameTable.readUInt16BE(at);
    const nameId: number = nameTable.readUInt16BE(at + 6);
    const length: number = nameTable.readUInt16BE(at + 8);
    const textStart: number = stringsStart + nameTable.readUInt16BE(at + 10);
    const bytes: Buffer = Buffer.from(
      nameTable.subarray(textStart, textStart + length),
    );
    // Windows and Unicode names are UTF-16 big-endian, Mac names one byte each.
    const text: string =
      platform === 0 || platform === 3
        ? bytes.swap16().toString("utf16le")
        : bytes.toString("latin1");
    const known: Array<string> = names.get(nameId) || [];

    if (!known.includes(text)) {
      known.push(text);
    }

    names.set(nameId, known);
  }

  return names;
};

/*
 * The characters a font draws: those its cmap gives a glyph other than
 * .notdef. Read from the Unicode subtable fontTools' getBestCmap reads: the
 * one for every plane - (3, 10) or (0, 4) - when the font has characters
 * past U+FFFF, else the one for the first, (3, 1) or (0, 3).
 */
const CMAP_PREFERENCE: Array<[number, number]> = [
  [3, 10],
  [0, 6],
  [0, 4],
  [3, 1],
  [0, 3],
];

export const fontCodePoints: (font: Buffer) => Set<number> = (
  font: Buffer,
): Set<number> => {
  const cmap: Buffer = tableOf(font, "cmap");
  const subtableCount: number = cmap.readUInt16BE(2);
  const subtables: Map<string, number> = new Map<string, number>();

  for (let index: number = 0; index < subtableCount; index++) {
    const at: number = 4 + index * 8;

    subtables.set(
      `${cmap.readUInt16BE(at)},${cmap.readUInt16BE(at + 2)}`,
      cmap.readUInt32BE(at + 4),
    );
  }

  for (const [platform, encoding] of CMAP_PREFERENCE) {
    const offset: number | undefined = subtables.get(`${platform},${encoding}`);

    if (offset === undefined) {
      continue;
    }

    const format: number = cmap.readUInt16BE(offset);
    const drawn: Set<number> = new Set<number>();

    if (format === 4) {
      const segmentCount: number = cmap.readUInt16BE(offset + 6) / 2;
      const endCodes: number = offset + 14;
      const startCodes: number = endCodes + segmentCount * 2 + 2;
      const deltas: number = startCodes + segmentCount * 2;
      const rangeOffsets: number = deltas + segmentCount * 2;

      for (let segment: number = 0; segment < segmentCount; segment++) {
        const start: number = cmap.readUInt16BE(startCodes + segment * 2);
        const end: number = cmap.readUInt16BE(endCodes + segment * 2);
        const delta: number = cmap.readInt16BE(deltas + segment * 2);
        const rangeOffsetAt: number = rangeOffsets + segment * 2;
        const rangeOffset: number = cmap.readUInt16BE(rangeOffsetAt);

        for (let codePoint: number = start; codePoint <= end; codePoint++) {
          let glyph: number = 0;

          if (rangeOffset === 0) {
            glyph = (codePoint + delta) & 0xffff;
          } else {
            glyph = cmap.readUInt16BE(
              rangeOffsetAt + rangeOffset + (codePoint - start) * 2,
            );

            if (glyph !== 0) {
              glyph = (glyph + delta) & 0xffff;
            }
          }

          if (glyph !== 0) {
            drawn.add(codePoint);
          }
        }
      }

      return drawn;
    }

    if (format === 12) {
      const groupCount: number = cmap.readUInt32BE(offset + 12);

      for (let group: number = 0; group < groupCount; group++) {
        const at: number = offset + 16 + group * 12;
        const start: number = cmap.readUInt32BE(at);
        const end: number = cmap.readUInt32BE(at + 4);
        const startGlyph: number = cmap.readUInt32BE(at + 8);

        for (let codePoint: number = start; codePoint <= end; codePoint++) {
          if (startGlyph + (codePoint - start) !== 0) {
            drawn.add(codePoint);
          }
        }
      }

      return drawn;
    }

    throw new Error(`A cmap subtable of format ${format}: not read here`);
  }

  throw new Error("The font has no Unicode cmap subtable");
};

export type FontAxis = {
  tag: string;
  minimum: number;
  default: number;
  maximum: number;
};

// A variable font's axes (its fvar table), in the font's order.
export const fontAxes: (font: Buffer) => Array<FontAxis> = (
  font: Buffer,
): Array<FontAxis> => {
  const fvar: Buffer = tableOf(font, "fvar");
  const axesStart: number = fvar.readUInt16BE(4);
  const axisCount: number = fvar.readUInt16BE(8);
  const axisSize: number = fvar.readUInt16BE(10);
  const axes: Array<FontAxis> = [];

  for (let axis: number = 0; axis < axisCount; axis++) {
    const at: number = axesStart + axis * axisSize;

    axes.push({
      tag: fvar.subarray(at, at + 4).toString("latin1"),
      minimum: fvar.readInt32BE(at + 4) / 65536,
      default: fvar.readInt32BE(at + 8) / 65536,
      maximum: fvar.readInt32BE(at + 12) / 65536,
    });
  }

  return axes;
};

// The OpenType features a font's GSUB or GPOS table offers, by tag.
export const fontFeatures: (
  font: Buffer,
  tableTag: "GSUB" | "GPOS",
) => Set<string> = (font: Buffer, tableTag: "GSUB" | "GPOS"): Set<string> => {
  const table: Buffer = tableOf(font, tableTag);
  const featureList: number = table.readUInt16BE(6);
  const featureCount: number = table.readUInt16BE(featureList);
  const features: Set<string> = new Set<string>();

  for (let feature: number = 0; feature < featureCount; feature++) {
    const at: number = featureList + 2 + feature * 6;

    features.add(table.subarray(at, at + 4).toString("latin1"));
  }

  return features;
};
