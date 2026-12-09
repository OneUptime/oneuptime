/*
 * PURE-NODE GOERTZEL IN-BAND DTMF DETECTOR.
 *
 * Fallback DTMF detector when an on-premises PBX sends in-band G.711 audio
 * tones instead of RFC 4733 telephone-event RTP packets.
 */

const ROW_FREQS: ReadonlyArray<number> = [697, 770, 852, 941];
const COL_FREQS: ReadonlyArray<number> = [1209, 1336, 1477, 1633];

const DTMF_GRID: ReadonlyArray<ReadonlyArray<string>> = [
  ["1", "2", "3", "A"],
  ["4", "5", "6", "B"],
  ["7", "8", "9", "C"],
  ["*", "0", "#", "D"],
];

function goertzelPower(
  samples: Int16Array,
  targetFreq: number,
  sampleRate: number,
): number {
  const n: number = samples.length;

  if (n === 0) {
    return 0;
  }

  const omega: number = (2 * Math.PI * targetFreq) / sampleRate;
  const coeff: number = 2 * Math.cos(omega);
  let sPrev: number = 0;
  let sPrev2: number = 0;

  for (let i: number = 0; i < n; i++) {
    const s: number = samples[i]! / 32768 + coeff * sPrev - sPrev2;
    sPrev2 = sPrev;
    sPrev = s;
  }

  return sPrev2 * sPrev2 + sPrev * sPrev - coeff * sPrev * sPrev2;
}

export function detectDtmfFromPcm16(
  samples: Int16Array,
  sampleRate: number = 8000,
): string | null {
  if (samples.length < 80) {
    return null;
  }

  let totalEnergy: number = 0;

  for (let i: number = 0; i < samples.length; i++) {
    const norm: number = samples[i]! / 32768;
    totalEnergy += norm * norm;
  }

  // Silence floor check
  if (totalEnergy < 0.05) {
    return null;
  }

  const rowPowers: Array<number> = ROW_FREQS.map((f: number): number => {
    return goertzelPower(samples, f, sampleRate);
  });
  const colPowers: Array<number> = COL_FREQS.map((f: number): number => {
    return goertzelPower(samples, f, sampleRate);
  });

  let bestRowIdx: number = 0;
  let secondRowPower: number = 0;

  for (let i: number = 0; i < rowPowers.length; i++) {
    if (rowPowers[i]! > rowPowers[bestRowIdx]!) {
      secondRowPower = rowPowers[bestRowIdx]!;
      bestRowIdx = i;
    } else if (i !== bestRowIdx && rowPowers[i]! > secondRowPower) {
      secondRowPower = rowPowers[i]!;
    }
  }

  let bestColIdx: number = 0;
  let secondColPower: number = 0;

  for (let i: number = 0; i < colPowers.length; i++) {
    if (colPowers[i]! > colPowers[bestColIdx]!) {
      secondColPower = colPowers[bestColIdx]!;
      bestColIdx = i;
    } else if (i !== bestColIdx && colPowers[i]! > secondColPower) {
      secondColPower = colPowers[i]!;
    }
  }

  const bestRowPower: number = rowPowers[bestRowIdx]!;
  const bestColPower: number = colPowers[bestColIdx]!;

  // Dominance check: winner must strongly beat runners-up and carry significant frame energy.
  const minPeakPower: number = samples.length * 0.4;

  if (bestRowPower < minPeakPower || bestColPower < minPeakPower) {
    return null;
  }

  if (secondRowPower > 0 && bestRowPower / secondRowPower < 4) {
    return null;
  }

  if (secondColPower > 0 && bestColPower / secondColPower < 4) {
    return null;
  }

  // Twist ratio check (row and col powers must be reasonably balanced).
  const twist: number =
    Math.max(bestRowPower, bestColPower) /
    Math.max(1e-9, Math.min(bestRowPower, bestColPower));

  if (twist > 12) {
    return null;
  }

  return DTMF_GRID[bestRowIdx]?.[bestColIdx] || null;
}

export class GoertzelDtmfStream {
  private lastCandidate: string | null = null;
  private consecutiveHits: number = 0;
  private activeEmitted: string | null = null;
  private readonly requiredHits: number;

  public constructor(requiredHits: number = 2) {
    this.requiredHits = Math.max(1, requiredHits);
  }

  public pushFrame(
    pcm16Frame: Int16Array,
    sampleRate: number = 8000,
  ): string | null {
    const detected: string | null = detectDtmfFromPcm16(pcm16Frame, sampleRate);

    if (!detected) {
      this.lastCandidate = null;
      this.consecutiveHits = 0;
      this.activeEmitted = null;
      return null;
    }

    if (detected === this.lastCandidate) {
      this.consecutiveHits++;
    } else {
      this.lastCandidate = detected;
      this.consecutiveHits = 1;
    }

    if (
      this.consecutiveHits >= this.requiredHits &&
      this.activeEmitted !== detected
    ) {
      this.activeEmitted = detected;
      return detected;
    }

    return null;
  }
}
