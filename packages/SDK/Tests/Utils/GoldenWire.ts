import fs from "fs";
import path from "path";

/*
 * The wire format as Node writes it: the fixture
 * Scripts/RustCodegen/GenerateWireFixtures.js records from Common's
 * JSONFunctions, which the Rust codec (ou-wire) is held to as well. What the
 * SDK writes must be these documents, and what it reads from them the plain
 * values.
 */
export interface GoldenVariant {
  wire: unknown;
  roundTripped: unknown;
}

export interface GoldenWire {
  objectTypes: Array<string>;
  variants: Record<string, GoldenVariant>;
}

export const GOLDEN_WIRE_PATH: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "rust",
  "crates",
  "ou-wire",
  "fixtures",
  "golden_wire.json",
);

export const GOLDEN: GoldenWire = JSON.parse(
  fs.readFileSync(GOLDEN_WIRE_PATH, "utf8"),
) as GoldenWire;

// The document Node writes for the fixture's variant `name`.
export function wireOf(name: string): unknown {
  const variant: GoldenVariant | undefined = GOLDEN.variants[name];

  if (!variant) {
    throw new Error(`The golden fixture has no ${name}.`);
  }

  return variant.wire;
}
