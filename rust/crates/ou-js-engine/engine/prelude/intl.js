// `Intl` and the methods that write for people. The host has the languages, the time zones and the formatters, and keeps the
// last ones it made, so that an object here is only its service, its languages and its options.
const services = new WeakMap();

const DIGIT_OPTIONS = ['minimumIntegerDigits', 'minimumFractionDigits', 'maximumFractionDigits', 'minimumSignificantDigits', 'maximumSignificantDigits', 'roundingIncrement', 'roundingMode', 'roundingPriority', 'trailingZeroDisplay'];
// Options that are numbers whatever a script gives for them.
const COUNTS = new Set(['minimumIntegerDigits', 'minimumFractionDigits', 'maximumFractionDigits', 'minimumSignificantDigits', 'maximumSignificantDigits', 'roundingIncrement', 'fractionalSecondDigits', 'fractionalDigits']);
const DURATION_UNITS = ['years', 'months', 'weeks', 'days', 'hours', 'minutes', 'seconds', 'milliseconds', 'microseconds', 'nanoseconds'];
const OPTIONS = {
  Collator: ['usage', 'localeMatcher', 'collation', 'numeric', 'caseFirst', 'sensitivity', 'ignorePunctuation'],
  DateTimeFormat: ['localeMatcher', 'calendar', 'numberingSystem', 'hour12', 'hourCycle', 'timeZone', 'weekday', 'era', 'year', 'month', 'day', 'dayPeriod', 'hour', 'minute', 'second', 'fractionalSecondDigits', 'timeZoneName', 'formatMatcher', 'dateStyle', 'timeStyle'],
  DisplayNames: ['localeMatcher', 'style', 'type', 'fallback', 'languageDisplay'],
  DurationFormat: ['localeMatcher', 'numberingSystem', 'style', ...DURATION_UNITS.flatMap((unit) => [unit, `${unit}Display`]), 'fractionalDigits'],
  ListFormat: ['localeMatcher', 'type', 'style'],
  Locale: ['language', 'script', 'region', 'variants', 'calendar', 'collation', 'firstDayOfWeek', 'hourCycle', 'caseFirst', 'numeric', 'numberingSystem'],
  NumberFormat: ['localeMatcher', 'numberingSystem', 'style', 'currency', 'currencyDisplay', 'currencySign', 'unit', 'unitDisplay', 'notation', ...DIGIT_OPTIONS, 'compactDisplay', 'useGrouping', 'signDisplay'],
  PluralRules: ['localeMatcher', 'type', 'notation', 'compactDisplay', ...DIGIT_OPTIONS],
  RelativeTimeFormat: ['localeMatcher', 'numberingSystem', 'style', 'numeric'],
  Segmenter: ['localeMatcher', 'granularity'],
};
const isObject = (value) => (typeof value === 'object' && value !== null) || typeof value === 'function';
const tagOf = (value) => (isObject(value) && services.get(value)?.[0] === 'Locale' ? services.get(value)[1] : value);

function writeLocales(locales) {
  if (locales === undefined) return '';
  if (locales === null || typeof locales === 'string') return stringify(locales);
  const tag = tagOf(locales);
  if (typeof tag === 'string') return stringify(tag);
  const list = Object(locales);
  const tags = [];
  for (let at = 0; at < list.length; at++) {
    if (at in list) tags.push(isObject(tagOf(list[at])) ? `${list[at]}` : tagOf(list[at]));
  }
  return stringify(tags);
}

// Options that are true or false, whatever stands there.
const isSwitch = (service, name) => name === 'hour12' || name === 'ignorePunctuation' || (name === 'numeric' && service !== 'RelativeTimeFormat');

function option(service, name, value) {
  if (isSwitch(service, name)) return Boolean(value);
  if (name === 'useGrouping' && !value) return false;
  const given = COUNTS.has(name) ? Number(value) : value;
  return typeof given === 'string' || typeof given === 'boolean' || Number.isFinite(given) ? given : `${given}`;
}

function writeOptions(service, options) {
  if (options === undefined) return '';
  if (!isObject(options)) return stringify(options) ?? '';
  const given = { __proto__: null };
  for (const name of OPTIONS[service]) {
    const value = options[name];
    if (value !== undefined) given[name] = option(service, name, value);
  }
  return stringify(given);
}

// A value for the host: a letter for its kind, then itself.
function write(value) {
  switch (typeof value) {
    case 'undefined': return 'u';
    case 'number': return Object.is(value, -0) ? 'n-0' : `n${value}`;
    case 'bigint': return `b${value}`;
    case 'string': return `t${value.toWellFormed()}`;
    default: return `j${stringify(value)}`;
  }
}

function read(answer) {
  const value = answer.slice(1);
  return answer[0] === 't' ? value : answer[0] === 'j' ? parse(value) : undefined;
}

const ask = (service, locales, options, method, ...args) => read(text('intl', service, locales, options, method, ...args.map(write)));

// The number or BigInt that a number formatter takes: a text stands for its own digits.
function numeric(value) {
  const primitive = isObject(value) ? value[Symbol.toPrimitive]?.('number') ?? Number(value) : value;
  return typeof primitive === 'bigint' || typeof primitive === 'string' ? primitive : Number(primitive);
}

const time = (date) => (date === undefined ? Date.now() : Number(date));

function range(first, second) {
  if (first === undefined || second === undefined) throw new TypeError('Invalid time value');
  return [Number(first), Number(second)];
}

// The two ends of a range of numbers, by the names that an error calls them.
const ends = (start, end, read) => (first, second) => {
  if (first === undefined) throw new TypeError(`Invalid ${start} : undefined`);
  if (second === undefined) throw new TypeError(`Invalid ${end} : undefined`);
  return [read(first), read(second)];
};

function listed(list) {
  const items = [];
  if (list === undefined) return items;
  for (const item of list) {
    if (typeof item !== 'string') throw new TypeError(`Iterable yielded ${shown(item)} which is not a string`);
    items.push(item);
  }
  return items;
}

function duration(value) {
  if (!isObject(value)) return typeof value === 'symbol' ? null : value;
  const units = { __proto__: null };
  for (const unit of DURATION_UNITS) {
    const given = value[unit];
    if (given === undefined) continue;
    units[unit] = Number(given);
    if (!Number.isFinite(units[unit])) throw new RangeError('Temporal error: Expected finite integer.');
  }
  return units;
}

// How the arguments of each method are read before the host gets them.
const dates = { format: (date) => [time(date)], formatToParts: (date) => [time(date)], formatRange: range, formatRangeToParts: range };
const numbers = {
  format: (value) => [numeric(value)],
  formatToParts: (value) => [numeric(value)],
  formatRange: ends('start', 'end', numeric),
  formatRangeToParts: ends('start', 'end', numeric),
};
const METHODS = {
  Collator: {},
  DateTimeFormat: dates,
  DisplayNames: { of: (code) => [`${code}`] },
  DurationFormat: { format: (value) => [duration(value)], formatToParts: (value) => [duration(value)] },
  ListFormat: { format: (list) => [listed(list)], formatToParts: (list) => [listed(list)] },
  NumberFormat: numbers,
  PluralRules: { select: (value) => [Number(value)], selectRange: ends('startRange', 'endRange', Number) },
  RelativeTimeFormat: { format: (value, unit) => [Number(value), `${unit}`], formatToParts: (value, unit) => [Number(value), `${unit}`] },
  Segmenter: {},
};
// These three work without `new`, and the first method is a property that gives a function of its own.
const BOUND = { Collator: 'compare', DateTimeFormat: 'format', NumberFormat: 'format' };

function specOf(object, service, method) {
  const spec = isObject(object) ? services.get(object) : undefined;
  if (spec?.[0] !== service) {
    throw new TypeError(`Method Intl.${service}.prototype.${method} called on incompatible receiver ${isObject(object) ? '#<Object>' : String(object)}`);
  }
  return spec;
}

const Intl = add({}, {
  [Symbol.toStringTag]: 'Intl',
  getCanonicalLocales: { getCanonicalLocales: (locales) => read(text('locales', '', writeLocales(locales), '')) }.getCanonicalLocales,
  supportedValuesOf: { supportedValuesOf: (key) => read(text('intl values', write(`${key}`))) }.supportedValuesOf,
});

// How many arguments a function says that it takes.
function takes(count, owner, name) {
  defineProperty(name === undefined ? owner : owner[name], 'length', { value: count });
}
const fixed = (owner, name) => defineProperty(owner, name, { writable: false });
fixed(Intl, Symbol.toStringTag);

function addService(service, members) {
  const constructor = {
    [service]: function (locales, options) {
      if (!new.target) {
        if (BOUND[service]) return new constructor(locales, options);
        throw new TypeError(`Constructor Intl.${service} requires 'new'`);
      }
      const spec = [service, writeLocales(locales), writeOptions(service, options)];
      ask(...spec, '');
      services.set(this, spec);
    },
  }[service];
  add(constructor, {
    supportedLocalesOf(locales, options) {
      return read(text('locales', service, writeLocales(locales), writeOptions(service, options)));
    },
  });
  takes(service === 'DisplayNames' ? 2 : 0, constructor);
  takes(1, constructor, 'supportedLocalesOf');
  fixed(constructor, 'prototype');
  add(constructor.prototype, { [Symbol.toStringTag]: `Intl.${service}`, ...members });
  fixed(constructor.prototype, Symbol.toStringTag);
  add(Intl, { [service]: constructor });
  return constructor.prototype;
}

for (const [service, methods] of Object.entries(METHODS)) {
  const members = {
    resolvedOptions() {
      return ask(...specOf(this, service, 'resolvedOptions'), 'resolvedOptions');
    },
  };
  for (const [name, readArguments] of Object.entries(methods)) {
    if (BOUND[service] === name) continue;
    Object.assign(members, {
      [name](first, second) {
        const spec = specOf(this, service, name);
        return ask(...spec, name, ...readArguments(first, second));
      },
    });
    takes(readArguments.length, members, name);
  }
  const prototype = addService(service, members);
  const bound = BOUND[service];
  if (!bound) continue;
  const kept = new WeakMap();
  add(prototype, {
    get [bound]() {
      const spec = specOf(this, service, bound);
      if (!kept.has(this)) {
        kept.set(this, bound === 'compare'
          ? (first, second) => order(spec[0], spec[1], spec[2], first, second)
          : (value) => ask(...spec, bound, ...methods[bound](value)));
      }
      return kept.get(this);
    },
  });
}

// The languages in which the engine orders two texts of ASCII itself.
const ENGLISH = new Set(['', '"en"', '"en-US"', '"en-GB"']);
function order(service, locales, options, first, second) {
  const [one, other] = [`${first}`, `${second}`];
  const known = options === '' && ENGLISH.has(locales) ? asciiOrder(one, other) : undefined;
  return known ?? number('order', service, locales, options, one.toWellFormed(), other.toWellFormed());
}

// `for (const { segment } of segmenter.segment(text))`
class Segments {
  #input;
  #ends;
  constructor(spec, input) {
    this.#input = input;
    this.#ends = ask(...spec, 'segment', input);
  }
  #piece([start, end, isWordLike]) {
    const piece = { segment: this.#input.slice(start, end), index: start, input: this.#input };
    if (isWordLike !== undefined) piece.isWordLike = isWordLike;
    return piece;
  }
  containing(index) {
    const at = Math.trunc(+index) || 0;
    const found = this.#ends.find(([start, end]) => start <= at && at < end);
    return found && this.#piece(found);
  }
  *[Symbol.iterator]() {
    for (const piece of this.#ends) yield this.#piece(piece);
  }
}
add(Intl.Segmenter.prototype, {
  segment(input) {
    return new Segments(specOf(this, 'Segmenter', 'segment'), `${input}`);
  },
});

const LOCALE_VALUES = ['baseName', 'calendar', 'caseFirst', 'collation', 'firstDayOfWeek', 'hourCycle', 'language', 'numberingSystem', 'numeric', 'region', 'script', 'variants'];
const LOCALE_LISTS = ['getCalendars', 'getCollations', 'getHourCycles', 'getNumberingSystems', 'getTextInfo', 'getTimeZones', 'getWeekInfo'];
const Locale = {
  Locale: function (tag, options) {
    if (!new.target) throw new TypeError("Constructor Intl.Locale requires 'new'");
    if (typeof tag !== 'string' && !isObject(tag)) throw new TypeError('First argument to Intl.Locale constructor can\'t be empty or missing');
    const given = tagOf(tag);
    services.set(this, ['Locale', ask('Locale', stringify(typeof given === 'string' ? given : String(given)), writeOptions('Locale', options), 'toString')]);
  },
}.Locale;
takes(1, Locale);
fixed(Locale, 'prototype');
const askLocale = (locale, name) => ask('Locale', stringify(specOf(locale, 'Locale', name)[1]), '', name);
add(Locale.prototype, {
  [Symbol.toStringTag]: 'Intl.Locale',
  toString() {
    return specOf(this, 'Locale', 'toString')[1];
  },
  maximize() {
    return new Locale(askLocale(this, 'maximize'));
  },
  minimize() {
    return new Locale(askLocale(this, 'minimize'));
  },
});
fixed(Locale.prototype, Symbol.toStringTag);
for (const name of LOCALE_VALUES) {
  add(Locale.prototype, {
    get [name]() {
      return askLocale(this, name);
    },
  });
}
for (const name of LOCALE_LISTS) {
  add(Locale.prototype, {
    [name]() {
      return askLocale(this, name);
    },
  });
}
add(Intl, { Locale });
add(globalThis, { Intl });

// The methods of dates, numbers, lists and texts that write for people.
const timeOf = Date.prototype.getTime;
const numberOf = Number.prototype.valueOf;
const bigintOf = BigInt.prototype.valueOf;
const written = (method, service, value, locales, options) => ask(method, writeLocales(locales), writeOptions(service, options), 'format', value);

for (const name of ['toLocaleString', 'toLocaleDateString', 'toLocaleTimeString']) {
  const method = `Date.prototype.${name}`;
  add(Date.prototype, {
    [name](locales, options) {
      const at = timeOf.call(this);
      return Number.isNaN(at) ? 'Invalid Date' : written(method, 'DateTimeFormat', at, locales, options);
    },
  });
}
add(Number.prototype, {
  toLocaleString(locales, options) {
    return written('Number.prototype.toLocaleString', 'NumberFormat', numberOf.call(this), locales, options);
  },
});
add(BigInt.prototype, {
  toLocaleString(locales, options) {
    return written('BigInt.prototype.toLocaleString', 'NumberFormat', bigintOf.call(this), locales, options);
  },
});
const typedArray = Object.getPrototypeOf(Uint8Array.prototype);
for (const owner of [Array.prototype, typedArray]) {
  const inside = new Set();
  add(owner, {
    toLocaleString(locales, options) {
      if (owner === typedArray && !(ArrayBuffer.isView(this) && 'BYTES_PER_ELEMENT' in this)) {
        const given = isObject(this) ? Object.prototype.toString.call(this).replace('[object Object]', '#<Object>') : String(this);
        throw new TypeError(`Method %TypedArray%.prototype.toLocaleString called on incompatible receiver ${given}`);
      }
      if (this === null || this === undefined) throw new TypeError('Cannot convert undefined or null to object');
      const list = Object(this);
      if (inside.has(list)) return '';
      inside.add(list);
      try {
        const texts = [];
        for (let at = 0, { length } = list; at < length; at++) {
          const item = list[at];
          texts.push(item === null || item === undefined ? '' : `${item.toLocaleString(locales, options)}`);
        }
        return texts.join(',');
      } finally {
        inside.delete(list);
      }
    },
  });
}

function receiver(value, method) {
  if (value === null || value === undefined) throw new TypeError(`String.prototype.${method} called on null or undefined`);
  return String(value);
}
add(String.prototype, {
  localeCompare(other, locales, options) {
    if (locales === undefined && options === undefined && typeof this === 'string' && typeof other === 'string') {
      const known = asciiOrder(this, other);
      if (known !== undefined) return known;
    }
    return order('String.prototype.localeCompare', writeLocales(locales), writeOptions('Collator', options), receiver(this, 'localeCompare'), String(other));
  },
  toLocaleLowerCase(locales) {
    const given = receiver(this, 'toLocaleLowerCase');
    return locales === undefined ? given.toLowerCase() : read(text('lower case', writeLocales(locales), given.toWellFormed()));
  },
  toLocaleUpperCase(locales) {
    const given = receiver(this, 'toLocaleUpperCase');
    return locales === undefined ? given.toUpperCase() : read(text('upper case', writeLocales(locales), given.toWellFormed()));
  },
});
for (const name of ['toLocaleString', 'toLocaleDateString', 'toLocaleTimeString']) takes(0, Date.prototype, name);
for (const owner of [Number.prototype, BigInt.prototype, Array.prototype, typedArray]) takes(0, owner, 'toLocaleString');
takes(1, String.prototype, 'localeCompare');
takes(0, String.prototype, 'toLocaleLowerCase');
takes(0, String.prototype, 'toLocaleUpperCase');
