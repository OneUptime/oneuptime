/*
 * PURE-NODE ITU-T G.711 (PCMU μ-law & PCMA A-law) CODECS & WAV RESAMPLER.
 *
 * Telephony RTP streams operate at 8000 Hz, 8-bit companded G.711:
 *   - PCMU (Payload Type 0): μ-law (North America / Japan / global SIP default)
 *   - PCMA (Payload Type 8): A-law (Europe / international SIP trunks)
 */

const MULAW_BIAS: number = 0x84;
const MULAW_CLIP: number = 32635;

const EXP_LUT: ReadonlyArray<number> = [
  0, 0, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4,
  4, 4, 4, 4, 4, 4, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5,
  5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6,
  6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6,
  6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 7, 7,
  7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
  7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
  7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
  7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
  7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
];

export function linearToMulaw(sample: number): number {
  let s: number = sample | 0;
  const sign: number = (s >> 8) & 0x80;

  if (sign !== 0) {
    s = -s;
  }

  if (s > MULAW_CLIP) {
    s = MULAW_CLIP;
  }

  s += MULAW_BIAS;
  const exponent: number = EXP_LUT[(s >> 7) & 0xff]!;
  const mantissa: number = (s >> (exponent + 3)) & 0x0f;
  return ~(sign | (exponent << 4) | mantissa) & 0xff;
}

export function mulawToLinear(mulawByte: number): number {
  const inverted: number = ~mulawByte & 0xff;
  const sign: number = inverted & 0x80;
  const exponent: number = (inverted >> 4) & 0x07;
  const mantissa: number = inverted & 0x0f;
  let sample: number = ((mantissa << 3) + MULAW_BIAS) << exponent;
  sample -= MULAW_BIAS;
  return sign !== 0 ? -sample : sample;
}

export function linearToAlaw(sample: number): number {
  let s: number = sample | 0;
  let mask: number = 0xd5;

  if (s < 0) {
    s = -s - 1;
    mask = 0x55;
  }

  if (s > 32767) {
    s = 32767;
  }

  let seg: number = 0;

  if (s >= 256) {
    let val: number = s >> 8;
    seg = 1;
    while (val > 1 && seg < 7) {
      val >>= 1;
      seg++;
    }
  }

  let aval: number;

  if (seg === 0) {
    aval = (s >> 4) & 0x0f;
  } else {
    aval = (seg << 4) | ((s >> (seg + 3)) & 0x0f);
  }

  return (aval ^ mask) & 0xff;
}

export function alawToLinear(alawByte: number): number {
  const val: number = alawByte ^ 0x55;
  const sign: number = val & 0x80;
  const seg: number = (val & 0x70) >> 4;
  let t: number = (val & 0x0f) << 4;

  if (seg === 0) {
    t += 8;
  } else if (seg === 1) {
    t += 0x108;
  } else {
    t += 0x108;
    t <<= seg - 1;
  }

  return sign !== 0 ? t : -t;
}

export function encodeMulawBuffer(pcm16: Int16Array): Buffer {
  const out: Buffer = Buffer.allocUnsafe(pcm16.length);

  for (let i: number = 0; i < pcm16.length; i++) {
    out[i] = linearToMulaw(pcm16[i]!);
  }

  return out;
}

export function decodeMulawBuffer(encoded: Buffer): Int16Array {
  const out: Int16Array = new Int16Array(encoded.length);

  for (let i: number = 0; i < encoded.length; i++) {
    out[i] = mulawToLinear(encoded[i]!);
  }

  return out;
}

export function encodeAlawBuffer(pcm16: Int16Array): Buffer {
  const out: Buffer = Buffer.allocUnsafe(pcm16.length);

  for (let i: number = 0; i < pcm16.length; i++) {
    out[i] = linearToAlaw(pcm16[i]!);
  }

  return out;
}

export function decodeAlawBuffer(encoded: Buffer): Int16Array {
  const out: Int16Array = new Int16Array(encoded.length);

  for (let i: number = 0; i < encoded.length; i++) {
    out[i] = alawToLinear(encoded[i]!);
  }

  return out;
}

export function parseWavToPcm16Mono8k(wav: Buffer): Int16Array {
  if (
    wav.length < 44 ||
    wav.toString("ascii", 0, 4) !== "RIFF" ||
    wav.toString("ascii", 8, 12) !== "WAVE"
  ) {
    throw new Error("Invalid WAV header.");
  }

  let offset: number = 12;
  let channels: number = 1;
  let sampleRate: number = 8000;
  let bitsPerSample: number = 16;
  let dataStart: number = -1;
  let dataSize: number = 0;

  while (offset + 8 <= wav.length) {
    const chunkId: string = wav.toString("ascii", offset, offset + 4);
    const chunkSize: number = wav.readUInt32LE(offset + 4);
    offset += 8;

    if (chunkId === "fmt " && offset + 16 <= wav.length) {
      channels = wav.readUInt16LE(offset + 2);
      sampleRate = wav.readUInt32LE(offset + 4);
      bitsPerSample = wav.readUInt16LE(offset + 14);
    } else if (chunkId === "data") {
      dataStart = offset;
      dataSize = Math.min(chunkSize, wav.length - offset);
      break;
    }

    offset += chunkSize + (chunkSize % 2);
  }

  if (dataStart === -1 || dataSize <= 0) {
    return new Int16Array(0);
  }

  const bytesPerSample: number = Math.max(1, bitsPerSample / 8);
  const frameSize: number = bytesPerSample * Math.max(1, channels);
  const frameCount: number = Math.floor(dataSize / frameSize);
  const mono: Int16Array = new Int16Array(frameCount);

  for (let i: number = 0; i < frameCount; i++) {
    let sum: number = 0;

    for (let ch: number = 0; ch < channels; ch++) {
      const pos: number = dataStart + i * frameSize + ch * bytesPerSample;
      if (bitsPerSample === 16 && pos + 1 < wav.length) {
        sum += wav.readInt16LE(pos);
      } else if (bitsPerSample === 8 && pos < wav.length) {
        sum += (wav[pos]! - 128) << 8;
      }
    }

    mono[i] = Math.round(sum / Math.max(1, channels));
  }

  if (sampleRate === 8000) {
    return mono;
  }

  // Linear-interpolation resample to 8000 Hz telephony rate.
  const ratio: number = sampleRate / 8000;
  const outLength: number = Math.max(1, Math.floor(mono.length / ratio));
  const resampled: Int16Array = new Int16Array(outLength);

  for (let i: number = 0; i < outLength; i++) {
    const srcIdx: number = i * ratio;
    const lo: number = Math.floor(srcIdx);
    const hi: number = Math.min(lo + 1, mono.length - 1);
    const frac: number = srcIdx - lo;
    resampled[i] = Math.round(mono[lo]! * (1 - frac) + mono[hi]! * frac);
  }

  return resampled;
}

const DTMF_FREQS: Readonly<Record<string, [number, number]>> = {
  "1": [697, 1209],
  "2": [697, 1336],
  "3": [697, 1477],
  A: [697, 1633],
  "4": [770, 1209],
  "5": [770, 1336],
  "6": [770, 1477],
  B: [770, 1633],
  "7": [852, 1209],
  "8": [852, 1336],
  "9": [852, 1477],
  C: [852, 1633],
  "*": [941, 1209],
  "0": [941, 1336],
  "#": [941, 1477],
  D: [941, 1633],
};

export function generateSineTonePcm16(
  durationMs: number,
  freqHz: number = 440,
  sampleRate: number = 8000,
  amplitude: number = 10000,
): Int16Array {
  const numSamples: number = Math.max(
    1,
    Math.floor((durationMs * sampleRate) / 1000),
  );
  const out: Int16Array = new Int16Array(numSamples);

  for (let i: number = 0; i < numSamples; i++) {
    out[i] = Math.round(
      amplitude * Math.sin((2 * Math.PI * freqHz * i) / sampleRate),
    );
  }

  return out;
}

export function generateDtmfTonePcm16(
  digit: string,
  durationMs: number = 100,
  sampleRate: number = 8000,
): Int16Array {
  const pair: [number, number] | undefined = DTMF_FREQS[digit.toUpperCase()];

  if (!pair) {
    throw new Error(`Unsupported DTMF digit "${digit}".`);
  }

  const numSamples: number = Math.max(
    1,
    Math.floor((durationMs * sampleRate) / 1000),
  );
  const out: Int16Array = new Int16Array(numSamples);

  for (let i: number = 0; i < numSamples; i++) {
    const s1: number = Math.sin((2 * Math.PI * pair[0] * i) / sampleRate);
    const s2: number = Math.sin((2 * Math.PI * pair[1] * i) / sampleRate);
    out[i] = Math.round(8000 * (s1 + s2));
  }

  return out;
}
