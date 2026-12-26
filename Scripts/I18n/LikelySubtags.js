/*
 * The script and the region most people mean who name only a language ("sr" is
 * "sr_Cyrl_RS"), as ICU keeps them: a trie of bytes (icu4c/source/common/
 * unicode/bytestrie.h) that leads from the parts of a tag to a number, and the
 * three parts each number stands for (icu4c/source/common/likelysubtags.cpp).
 */

const LETTERS = 27;
const LANGUAGES = LETTERS ** 3;

// Every string of a trie of bytes with its value.
function readTrie(bytes) {
  const found = [];

  // The value a node's lead byte begins, and where its bytes end.
  const valueAt = (at, lead) => {
    if (lead < 0x51) {
      return [lead - 0x10, at];
    }
    if (lead < 0x6c) {
      return [((lead - 0x51) << 8) | bytes[at], at + 1];
    }
    if (lead < 0x7e) {
      return [((lead - 0x6c) << 16) | bytes.readUInt16BE(at), at + 2];
    }
    return lead === 0x7e
      ? [bytes.readUIntBE(at, 3), at + 3]
      : [bytes.readUInt32BE(at), at + 4];
  };

  // How far a branch jumps, and where the number ends.
  const deltaAt = (at) => {
    const lead = bytes[at];
    if (lead < 0xc0) {
      return [lead, at + 1];
    }
    if (lead < 0xf0) {
      return [((lead - 0xc0) << 8) | bytes[at + 1], at + 2];
    }
    if (lead < 0xfe) {
      return [((lead - 0xf0) << 16) | bytes.readUInt16BE(at + 1), at + 3];
    }
    return lead === 0xfe
      ? [bytes.readUIntBE(at + 1, 3), at + 4]
      : [bytes.readUInt32BE(at + 1), at + 5];
  };

  const branch = (start, count, before) => {
    let at = start;
    let length = count;
    while (length > 5) {
      const [delta, next] = deltaAt(at + 1);
      branch(next + delta, length >> 1, before);
      length -= length >> 1;
      at = next;
    }
    for (; length > 1; length--) {
      const text = [...before, bytes[at]];
      const node = bytes[at + 1];
      const [value, next] = valueAt(at + 2, node >> 1);
      if (node & 1) {
        found.push([text, value]);
      } else {
        walk(next + value, text);
      }
      at = next;
    }
    walk(at + 1, [...before, bytes[at]]);
  };

  const walk = (start, before) => {
    const node = bytes[start];
    if (node < 0x10) {
      return node === 0
        ? branch(start + 2, bytes[start + 1] + 1, before)
        : branch(start + 1, node + 1, before);
    }
    if (node < 0x20) {
      const end = start + 1 + (node - 0x0f);
      return walk(end, [...before, ...bytes.subarray(start + 1, end)]);
    }
    const [value, next] = valueAt(start + 1, node >> 1);
    found.push([before, value]);
    return node & 1 ? undefined : walk(next, before);
  };

  walk(0, []);
  return found;
}

// The parts of a trie's string: a part ends at the byte whose top bit is set,
// and "*" is a part left out.
function partsOf(text) {
  const parts = [];
  let part = "";
  for (const byte of text) {
    if (byte === 0x2a) {
      parts.push("");
    } else {
      part += String.fromCharCode(byte & 0x7f);
      if (byte & 0x80) {
        parts.push(part);
        part = "";
      }
    }
  }
  return parts;
}

function lettersOf(number, first) {
  let letters = "";
  for (let rest = number; rest > 0; rest = Math.floor(rest / LETTERS)) {
    letters += String.fromCharCode(first.charCodeAt(0) + (rest % LETTERS) - 1);
  }
  return letters;
}

// "sr" and "sr_ME" to "sr_Cyrl_RS" and "sr_Latn_ME", "und_DE" to "de_Latn_DE".
function likelySubtags(data) {
  const { lsrnum: numbers, m49, trie } = data.read("", "langInfo").likely;
  const scripts = new Map();
  const full = numbers.map((number) => {
    const language = lettersOf((number & 0xffffff) % LANGUAGES, "a");
    const region = Math.floor((number & 0xffffff) / LANGUAGES);
    return {
      language,
      region: region < LETTERS ? m49[region] : lettersOf(region, "A"),
      script: number >> 24,
    };
  });
  const entries = readTrie(trie)
    .filter(([, value]) => {
      return value > 1;
    })
    .map(([text, value]) => {
      const [language, ...rest] = partsOf(text);
      const script = rest.find((part) => {
        return part.length === 4;
      });
      const region = rest.find((part) => {
        return part.length === 2 || part.length === 3;
      });
      return { language: language || "und", script, region, full: full[value] };
    });
  // ICU numbers the scripts. A tag that names its script keeps it, and of the
  // others Node.js says it.
  for (const { script, full: likely } of entries) {
    if (script !== undefined) {
      scripts.set(likely.script, script);
    }
  }
  for (const { language, region, script } of full.slice(2)) {
    if (!scripts.has(script)) {
      const tag = new Intl.Locale(`${language}-${region}`).maximize();
      if (tag.language === language && tag.region === region) {
        scripts.set(script, tag.script);
      }
    }
  }
  const table = {};
  for (const { language, script, region, full: likely } of entries) {
    const key = [language, script, region].filter(Boolean).join("_");
    const name = scripts.get(likely.script);
    if (name === undefined) {
      throw new Error(`the script number ${likely.script} has no name`);
    }
    table[key] = [likely.language, name, likely.region].join("_");
  }
  return table;
}

module.exports = { likelySubtags };
