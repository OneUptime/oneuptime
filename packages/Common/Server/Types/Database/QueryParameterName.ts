const ALPHABET: string = "abcdefghijklmnopqrstuvwxyz";
const MAX_COUNTER: number = 2_000_000_000;

let counter: number = 0;

/*
 * Generates a collision-free, pure-alphabetic SQL bind parameter identifier
 * without invoking the OS CSPRNG (`crypto.getRandomValues`) on every predicate.
 */
export default function nextQueryParameterName(): string {
  counter = (counter + 1) % MAX_COUNTER;

  if (counter === 0) {
    counter = 1;
  }

  let n: number = counter;
  let suffix: string = "";

  while (n > 0) {
    suffix = ALPHABET[n % 26]! + suffix;
    n = Math.floor(n / 26);
  }

  return `qp${suffix}`;
}
