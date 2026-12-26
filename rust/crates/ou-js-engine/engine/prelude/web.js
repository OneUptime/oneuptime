// The classes of the web that scripts have besides the language: addresses, and texts as bytes.
class URLSearchParams {
  #pairs = [];
  #url;

  constructor(init = '', url) {
    this.#url = url;
    if (typeof init !== 'object' || init === null) {
      this.#pairs = parse(text('query', String(init).replace(/^\?/, '').toWellFormed()));
    } else if (typeof init[Symbol.iterator] === 'function') {
      for (const pair of init) {
        const [name, value, ...more] = pair;
        if (value === undefined || more.length) throw new TypeError('Each query pair must be an iterable [name, value] tuple');
        this.#pairs.push([String(name), String(value)]);
      }
    } else {
      this.#pairs = Object.keys(init).map((name) => [name, String(init[name])]);
    }
  }
  #changed() {
    if (this.#url) this.#url.search = String(this);
  }
  get size() {
    return this.#pairs.length;
  }
  append(name, value) {
    this.#pairs.push([String(name), String(value)]);
    this.#changed();
  }
  delete(name, value) {
    this.#pairs = this.#pairs.filter((pair) => pair[0] !== String(name) || (value !== undefined && pair[1] !== String(value)));
    this.#changed();
  }
  get(name) {
    return this.#pairs.find((pair) => pair[0] === String(name))?.[1] ?? null;
  }
  getAll(name) {
    return this.#pairs.filter((pair) => pair[0] === String(name)).map((pair) => pair[1]);
  }
  has(name, value) {
    return this.#pairs.some((pair) => pair[0] === String(name) && (value === undefined || pair[1] === String(value)));
  }
  set(name, value) {
    const first = this.#pairs.findIndex((pair) => pair[0] === String(name));
    if (first < 0) {
      this.#pairs.push([String(name), String(value)]);
    } else {
      this.#pairs[first][1] = String(value);
      this.#pairs = this.#pairs.filter((pair, at) => at <= first || pair[0] !== String(name));
    }
    this.#changed();
  }
  sort() {
    this.#pairs.sort(([first], [second]) => (first < second ? -1 : first > second ? 1 : 0));
    this.#changed();
  }
  forEach(callback, thisArg) {
    for (const [name, value] of this.#pairs) callback.call(thisArg, value, name, this);
  }
  *entries() {
    for (const [name, value] of this.#pairs) yield [name, value];
  }
  *keys() {
    for (const [name] of this.#pairs) yield name;
  }
  *values() {
    for (const [, value] of this.#pairs) yield value;
  }
  toString() {
    return text('query of', stringify(this.#pairs));
  }
}
defineProperty(URLSearchParams.prototype, Symbol.iterator, { value: URLSearchParams.prototype.entries, writable: true, configurable: true });

const URL_PARTS = ['protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'];

class URL {
  #parts;
  #params;

  constructor(url, base) {
    this.#parts = parse(text('url', String(url).toWellFormed(), base === undefined ? '' : `b${base}`.toWellFormed()));
  }
  static canParse(url, base) {
    try {
      return Boolean(new URL(url, base));
    } catch {
      return false;
    }
  }
  static parse(url, base) {
    return URL.canParse(url, base) ? new URL(url, base) : null;
  }
  static part(url, name) {
    return url.#parts[name];
  }
  static change(url, name, value) {
    url.#parts = parse(text('url part', url.#parts.href, name, String(value).toWellFormed()));
  }
  get href() {
    return this.#parts.href;
  }
  set href(value) {
    this.#parts = parse(text('url', String(value).toWellFormed(), ''));
    this.#params = undefined;
  }
  get origin() {
    return this.#parts.origin;
  }
  get searchParams() {
    return (this.#params ??= new URLSearchParams(this.search, this));
  }
  toString() {
    return this.href;
  }
  toJSON() {
    return this.href;
  }
}
const { part, change } = URL;
delete URL.part;
delete URL.change;
for (const name of URL_PARTS) {
  defineProperty(URL.prototype, name, {
    get() {
      return part(this, name);
    },
    set(value) {
      change(this, name, value);
    },
    enumerable: true,
    configurable: true,
  });
}
// Node lists the parts of an address where a program loops over them.
for (const name of ['href', 'origin', 'searchParams', 'toString', 'toJSON']) defineProperty(URL.prototype, name, { enumerable: true });

class TextEncoder {
  get encoding() {
    return 'utf-8';
  }
  encode(input = '') {
    return bytes('utf-8', String(input).toWellFormed());
  }
  encodeInto(source, destination) {
    let read = 0;
    let written = 0;
    for (const character of String(source)) {
      const encoded = this.encode(character);
      if (written + encoded.length > destination.length) break;
      destination.set(encoded, written);
      written += encoded.length;
      read += character.length;
    }
    return { read, written };
  }
}

class TextDecoder {
  #encoding;
  #flags;

  constructor(label = 'utf-8', { fatal = false, ignoreBOM = false } = {}) {
    this.#encoding = text('encoding', String(label));
    this.#flags = `${fatal ? 'f' : ''}${ignoreBOM ? 'b' : ''}`;
  }
  get encoding() {
    return this.#encoding;
  }
  get fatal() {
    return this.#flags.includes('f');
  }
  get ignoreBOM() {
    return this.#flags.includes('b');
  }
  decode(input) {
    if (input === undefined) return '';
    const view = ArrayBuffer.isView(input) ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength) : new Uint8Array(input);
    return text('decode', this.#encoding, this.#flags, view);
  }
}

for (const [name, constructor] of Object.entries({ URL, URLSearchParams, TextEncoder, TextDecoder })) {
  defineProperty(constructor.prototype, Symbol.toStringTag, { value: name, configurable: true });
  add(globalThis, { [name]: constructor });
}
