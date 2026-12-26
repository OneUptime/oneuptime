// The part of Node's crypto that scripts have.
const TEXT_ENCODINGS = new Set(['hex', 'base64', 'base64url', 'latin1', 'binary', 'ascii', 'utf8', 'utf-8', 'utf16le', 'utf-16le', 'ucs2', 'ucs-2']);

// Bytes as the door takes them; the host says what is wrong with anything else.
function chunk(value, name) {
  if (typeof value === 'string') return value.toWellFormed();
  if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  const kind = value === null || value === undefined ? String(value)
    : Object.is(value, -0) ? 'type number (-0)'
    : typeof value === 'object' ? `an instance of ${value.constructor?.name || 'Object'}`
    : typeof value === 'function' ? `function ${value.name}`
    : `type ${typeof value} (${typeof value === 'bigint' ? `${value}n` : String(value)})`;
  const kinds = name === 'key'
    ? 'ArrayBuffer, Buffer, TypedArray, DataView, KeyObject, or CryptoKey'
    : 'Buffer, TypedArray, or DataView';
  throw new TypeError(`The "${name}" argument must be of type string or an instance of ${kinds}. Received ${kind}`);
}

// All chunks as one text or one array of bytes.
function joined(chunks) {
  const given = chunks.map((value) => chunk(value, 'data'));
  if (given.every((value) => typeof value === 'string')) return given.join('');
  const parts = given.map((value) => (typeof value === 'string' ? bytes('utf-8', value) : value));
  const all = new Uint8Array(parts.reduce((length, part) => length + part.length, 0));
  let at = 0;
  for (const part of parts) {
    all.set(part, at);
    at += part.length;
  }
  return all;
}

const charactersOf = (value) => (typeof value === 'string' ? value.length : 0);

// Size, key, algorithm, chunks: what is wrong is said in this order.
function hasher(...how) {
  const chunks = [];
  return {
    update(value) {
      chunks.push(value);
      return this;
    },
    digest(encoding) {
      const [algorithm, key] = how;
      const kind = how.length > 1 ? 'hmac' : 'hash';
      const characters = chunks.reduce((sum, value) => sum + charactersOf(value), 0);
      text('hash size', kind, Math.max(characters, charactersOf(key)));
      const secret = how.length > 1 ? chunk(key, 'key') : '';
      text('hash name', kind, String(algorithm));
      const name = String(encoding || 'hex').toLowerCase();
      const answer = TEXT_ENCODINGS.has(name) ? text : bytes;
      return answer(kind, String(algorithm), name, joined(chunks), secret);
    },
  };
}

constant('crypto', {
  createHash: (algorithm) => hasher(algorithm),
  createHmac: (algorithm, key) => hasher(algorithm, key),
  randomBytes: (size) => ({
    toString: () => text('random bytes', Number(String(size))),
  }),
  randomUUID: () => text('random uuid'),
  randomInt: (first, second) => {
    const [least, most] = second === undefined ? [0, first] : [first, second];
    return number('random number', parseInt(least), parseInt(most));
  },
});
