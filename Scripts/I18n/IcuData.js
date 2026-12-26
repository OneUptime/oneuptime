/*
 * Reads ICU's data, which Node.js carries in its own program: the resource
 * bundles (format 2 and 3) of every language of the Unicode CLDR.
 *
 *   const data = new IcuData(process.execPath);
 *   data.read("curr", "de_CH").Currencies.CHF;
 *
 * The layout is described in ICU's source, icu4c/source/common/uresdata.h
 * (bundles) and ucmndata.h (the table of contents).
 */
const fs = require("fs");

const MAGIC = Buffer.from("CmnD", "latin1");

// A value that stands for another path ("/LOCALE/calendar/generic").
class Alias {
  constructor(path) {
    this.path = path;
  }
}

class IcuData {
  constructor(file) {
    this.bytes = fs.readFileSync(file);
    this.items = new Map();
    this.bundles = new Map();

    let at = this.bytes.indexOf(MAGIC);
    while (at >= 0 && this.bytes.readUInt16LE(at - 4 - 6) !== 0x27da) {
      at = this.bytes.indexOf(MAGIC, at + 4);
    }
    if (at < 0) {
      throw new Error(`${file} holds no ICU data.`);
    }

    const start = at - 12;
    const contents = start + this.bytes.readUInt16LE(start);
    const count = this.bytes.readUInt32LE(contents);
    for (let index = 0; index < count; index++) {
      const entry = contents + 4 + 8 * index;
      const name = this.text8(contents + this.bytes.readUInt32LE(entry));
      this.items.set(name, contents + this.bytes.readUInt32LE(entry + 4));
    }
    this.prefix = this.items.keys().next().value.split("/")[0];
  }

  text8(at) {
    return this.bytes.toString("latin1", at, this.bytes.indexOf(0, at));
  }

  // The names of a tree's bundles: "" for the languages' own data, or "curr",
  // "lang", "region", "unit", "zone".
  names(tree) {
    const start = `${this.prefix}/${tree ? `${tree}/` : ""}`;
    return [...this.items.keys()]
      .filter((name) => {
        return (
          name.startsWith(start) &&
          name.endsWith(".res") &&
          !name.slice(start.length).includes("/")
        );
      })
      .map((name) => {
        return name.slice(start.length, -".res".length);
      });
  }

  bundle(tree, name) {
    const key = `${this.prefix}/${tree ? `${tree}/` : ""}${name}.res`;
    if (!this.bundles.has(key)) {
      this.bundles.set(
        key,
        this.items.has(key)
          ? new Bundle(this, this.items.get(key), tree)
          : undefined,
      );
    }
    return this.bundles.get(key);
  }

  // The whole content of a bundle, or undefined where there is none.
  read(tree, name) {
    const bundle = this.bundle(tree, name);
    if (bundle && bundle.content === undefined) {
      bundle.content = bundle.value(bundle.rootResource);
    }
    return bundle?.content;
  }
}

class Bundle {
  constructor(data, start, tree) {
    const bytes = data.bytes;
    this.bytes = bytes;
    this.root = start + bytes.readUInt16LE(start);
    if (bytes.toString("latin1", start + 12, start + 16) !== "ResB") {
      throw new Error("not a resource bundle");
    }
    this.rootResource = bytes.readUInt32LE(this.root);

    const first = bytes.readUInt32LE(this.root + 4);
    const indexes = first & 0xff;
    const keysTop = bytes.readUInt32LE(this.root + 8);
    const attributes = indexes > 5 ? bytes.readUInt32LE(this.root + 24) : 0;
    this.units = this.root + keysTop * 4;
    this.ownKeys = this.root + (indexes + 1) * 4;
    this.keyLimit = keysTop > indexes + 1 ? keysTop * 4 : 0;
    this.poolStrings = (first >>> 8) | ((attributes & 0xf000) << 12);
    this.poolStrings16 = attributes >>> 16;
    this.pool = attributes & 4 ? data.bundle(tree, "pool") : undefined;
  }

  key(at) {
    return this.bytes.toString("latin1", at, this.bytes.indexOf(0, at));
  }

  key16(offset) {
    return offset < this.keyLimit || !this.pool
      ? this.key(this.root + offset)
      : this.key(this.pool.ownKeys + (offset - this.keyLimit));
  }

  key32(offset) {
    return offset < 0x80000000
      ? this.key(this.root + offset)
      : this.key(this.pool.ownKeys + (offset - 0x80000000));
  }

  text16(units, offset) {
    let at = units + 2 * offset;
    const first = this.bytes.readUInt16LE(at);
    let length = 0;
    if (first >= 0xdc00 && first <= 0xdfff) {
      if (first < 0xdfef) {
        length = first & 0x3ff;
        at += 2;
      } else if (first < 0xdfff) {
        length = (first - 0xdfef) * 65536 + this.bytes.readUInt16LE(at + 2);
        at += 4;
      } else {
        length =
          this.bytes.readUInt16LE(at + 2) * 65536 +
          this.bytes.readUInt16LE(at + 4);
        at += 6;
      }
    } else {
      while (this.bytes.readUInt16LE(at + 2 * length) !== 0) {
        length += 1;
      }
    }
    return this.bytes.toString("utf16le", at, at + 2 * length);
  }

  string(offset, limit) {
    return offset < limit
      ? this.text16(this.pool.units, offset)
      : this.text16(this.units, offset - limit);
  }

  value(resource) {
    const type = resource >>> 28;
    const offset = resource & 0x0fffffff;
    const at = this.root + 4 * offset;
    const bytes = this.bytes;
    const list = (count, read) => {
      return Array.from({ length: count }, (_, index) => {
        return read(index);
      });
    };
    const table = (count, key, value) => {
      return Object.fromEntries(
        list(count, (index) => {
          return [key(index), value(index)];
        }),
      );
    };
    if (type === 6) {
      return this.string(offset, this.poolStrings);
    }

    // The types whose content begins with a count of 32 bits.
    const count32 =
      offset !== 0 && [0, 1, 3, 4, 8, 14].includes(type)
        ? bytes.readUInt32LE(at)
        : 0;

    switch (type) {
      case 0:
      case 3: {
        const text = bytes.toString("utf16le", at + 4, at + 4 + 2 * count32);
        return type === 3 ? new Alias(text) : text;
      }
      case 1:
        return bytes.subarray(at + 4, at + 4 + count32);
      case 7:
        return offset & 0x08000000 ? offset - 0x10000000 : offset;
      case 14:
        return list(count32, (index) => {
          return bytes.readInt32LE(at + 4 + 4 * index);
        });
      case 8:
        return list(count32, (index) => {
          return this.value(bytes.readUInt32LE(at + 4 + 4 * index));
        });
      case 9: {
        const start = this.units + 2 * offset;
        return list(bytes.readUInt16LE(start), (index) => {
          return this.string(
            bytes.readUInt16LE(start + 2 + 2 * index),
            this.poolStrings16,
          );
        });
      }
      case 2: {
        const count = offset === 0 ? 0 : bytes.readUInt16LE(at);
        const values = at + 2 + 2 * count + (count % 2 === 0 ? 2 : 0);
        return table(
          count,
          (index) => {
            return this.key16(bytes.readUInt16LE(at + 2 + 2 * index));
          },
          (index) => {
            return this.value(bytes.readUInt32LE(values + 4 * index));
          },
        );
      }
      case 5: {
        const start = this.units + 2 * offset;
        const count = bytes.readUInt16LE(start);
        return table(
          count,
          (index) => {
            return this.key16(bytes.readUInt16LE(start + 2 + 2 * index));
          },
          (index) => {
            return this.string(
              bytes.readUInt16LE(start + 2 + 2 * (count + index)),
              this.poolStrings16,
            );
          },
        );
      }
      case 4:
        return table(
          count32,
          (index) => {
            return this.key32(bytes.readUInt32LE(at + 4 + 4 * index));
          },
          (index) => {
            return this.value(
              bytes.readUInt32LE(at + 4 + 4 * (count32 + index)),
            );
          },
        );
      default:
        throw new Error(`a resource of the unknown type ${type}`);
    }
  }
}

module.exports = { Alias, IcuData };
