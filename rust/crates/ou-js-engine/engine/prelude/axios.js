// axios, as far as a script can use it: the host makes the requests and holds them to its rules.
function refuseFunctions(value, name) {
  const seen = new Set();
  // `place` is what the value is called, and the place of what holds it.
  const look = (value, place) => {
    if (typeof value === 'function') {
      const names = [];
      for (let at = place; at; at = at.around) names.push(at.name);
      throw new Error(
        `Functions are not supported in axios config because of security. Found a function at "${names.reverse().join('')}". Please remove it or replace it with a plain value.`,
      );
    }
    if (!value || typeof value !== 'object' || ArrayBuffer.isView(value) || seen.has(value)) return;
    seen.add(value);
    const isList = Array.isArray(value);
    for (const key of isList ? value.keys() : Object.keys(value)) {
      const kind = typeof value[key];
      if (kind === 'object' || kind === 'function') look(value[key], { name: isList ? `[${key}]` : `.${key}`, around: place });
    }
  };
  if (typeof value === 'object') look(value, { name });
}

function writeConfig(config) {
  if (!config) return '';
  // axios takes a falsy one as "every status is fine".
  if (config.validateStatus && typeof config.validateStatus !== 'function') {
    throw new TypeError('validateStatus is not a function');
  }
  refuseFunctions(config, 'config');
  const { params } = config;
  return stringify(params instanceof URLSearchParams ? { ...config, params: String(params) } : config, writeBytes);
}

// The bytes of a value that is bytes, and nothing for any other.
function bytesOf(value) {
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  return ArrayBuffer.isView(value) ? new Uint8Array(value.buffer, value.byteOffset, value.byteLength) : undefined;
}

// Data that goes out as it is: bytes, or a form that the script has written with URLSearchParams.
function readyData(data) {
  if (data instanceof URLSearchParams) return { data: String(data), kind: 'form' };
  const body = bytesOf(data);
  return body && { data: body, kind: 'bytes' };
}

// Bytes inside a config or a form, such as a certificate, as Node writes a Buffer.
function writeBytes(name, value) {
  const data = bytesOf(value);
  return data ? { type: 'Buffer', data: Array.from(data) } : value;
}

function requestError(answer, response, { message, code, name }) {
  const error = new Error(message);
  error.name = name || 'AxiosError';
  error.code = code;
  error.config = response.config;
  error.request = response.request;
  error.response = response;
  error.isAxiosError = true;
  error.status = answer.status;
  return error;
}

// The answer's body, as `responseType` and `responseEncoding` ask for it.
function readBody(id, reads) {
  if (reads === 'bytes') return bytes('body', id);
  const body = text('body', id);
  if (reads === 'text' || body === '') return body;
  try {
    return parse(body);
  } catch (error) {
    if (reads === 'json') return body;
    error.code = 'ERR_BAD_RESPONSE';
    error.body = body;
    throw error;
  }
}

// `first` and `second` are the config, or the data and the config. Of these, `kind` is what the data is: 'bytes', 'form', or '' for JSON.
async function send(method, url, first, second, kind = '') {
  const answer = parse(await later('request', method, typeof url, url, first, second, kind));
  const { id, status, statusText, headers, config, reads, failure } = answer;
  const response = { status, statusText, headers, config, request: freeze({ __oneuptimeOpaqueRequest: true }) };
  try {
    response.data = readBody(id, reads);
  } catch (error) {
    if (error.body !== undefined) response.data = error.body;
    throw requestError(answer, response, error);
  }
  if (failure) throw requestError(answer, response, failure);
  return response;
}

function makeAxios(defaults) {
  function withDefaults(given) {
    if (!defaults || !given) return given || (defaults ? { ...defaults } : undefined);
    const config = { ...defaults, ...given };
    for (const part of ['headers', 'transitional']) {
      if (defaults[part] && given[part]) config[part] = { ...defaults[part], ...given[part] };
    }
    return config;
  }

  // A request whose config holds its data.
  async function sendConfig(method, url, given) {
    const config = withDefaults(given);
    const ready = readyData(config?.data);
    if (ready) return send(method, url, writeConfig({ ...config, data: undefined }), ready.data, ready.kind);
    return send(method, url, writeConfig(config), '');
  }
  const request = async (config) => sendConfig('request', '', config);
  const withoutBody = (method) => async (url, config) => sendConfig(method, url, config);
  const withBody = (method) => async (url, data, config) => {
    const ready = readyData(data);
    if (ready) return send(method, url, ready.data, writeConfig(withDefaults(config)), ready.kind);
    if (data) refuseFunctions(data, 'data');
    return send(method, url, data ? stringify(data, writeBytes) : '', writeConfig(withDefaults(config)));
  };

  // axios(config) and axios(url, config)
  const instance = async (target, config) => request(typeof target === 'object' ? target : { ...config, url: target });
  return Object.assign(instance, {
    request,
    get: withoutBody('get'),
    head: withoutBody('head'),
    options: withoutBody('options'),
    post: withBody('post'),
    put: withBody('put'),
    patch: withBody('patch'),
    delete: withoutBody('delete'),
    isAxiosError: (error) => Boolean(error && error.isAxiosError === true),
    create: (own) => {
      if (own) refuseFunctions(own, 'defaults');
      return makeAxios(withDefaults(own));
    },
  });
}

constant('axios', makeAxios(null));
