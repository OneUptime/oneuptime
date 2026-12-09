import SaltedAES from "../SaltedAES";

/*
 * WHICH OF TWO KEYS A CIPHERTEXT WAS WRITTEN WITH (#12875).
 *
 * While ENCRYPTION_SECRET is rotated, the database holds values the
 * previous secret (ENCRYPTION_SECRET_PREVIOUS) encrypted next to values the
 * current one (ENCRYPTION_SECRET) did: the rotation re-encrypts them table
 * by table, and OneUptime writes with the current one meanwhile. A value is
 * read with the key that reads it strictly (SaltedAES.decryptStrict): a key
 * reads a value it did not write as null all but always - the value's last
 * block ends in valid padding about once in 256, and the text before it is
 * UTF-8 far less often still.
 *
 * When both keys read a value - a wrong key's chance, about once in some
 * millions of values - the one that reads it as text is the one: a wrong
 * key's bytes hold control characters all but always. When both read it as
 * text, nothing tells them apart: a read takes the current key's text, as it
 * would with no previous key, and the rotation leaves the value as it is and
 * says so.
 */
export enum CiphertextKey {
  Current = "current",
  Previous = "previous",
  Both = "both",
  Neither = "neither",
}

export interface CiphertextReading {
  key: CiphertextKey;
  // The text, read with the key that wrote it; the current key's for Both.
  text: string | null;
}

// What no text a value holds ever has: control characters but tab and line breaks.
const CONTROL_CHARACTER: RegExp =
  // eslint-disable-next-line no-control-regex
  /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/;

export function isPlausibleText(text: string): boolean {
  return !CONTROL_CHARACTER.test(text);
}

export default class KeyOfCiphertext {
  /*
   * Which key wrote `ciphertext`, of the current and the previous one (the
   * passphrases SaltedAES.passphraseOf makes of them), and its text. Never
   * throws.
   */
  public static read(data: {
    ciphertext: string;
    current: Buffer;
    previous: Buffer;
  }): CiphertextReading {
    const current: string | null = KeyOfCiphertext.readWith(
      data.ciphertext,
      data.current,
    );
    const previous: string | null = KeyOfCiphertext.readWith(
      data.ciphertext,
      data.previous,
    );

    if (current === null && previous === null) {
      return { key: CiphertextKey.Neither, text: null };
    }

    if (previous === null) {
      return { key: CiphertextKey.Current, text: current };
    }

    if (current === null) {
      return { key: CiphertextKey.Previous, text: previous };
    }

    const isCurrentText: boolean = isPlausibleText(current);
    const isPreviousText: boolean = isPlausibleText(previous);

    if (isCurrentText !== isPreviousText) {
      return isCurrentText
        ? { key: CiphertextKey.Current, text: current }
        : { key: CiphertextKey.Previous, text: previous };
    }

    return { key: CiphertextKey.Both, text: current };
  }

  /*
   * The text read() reads, for a reader that needs no more than the text
   * (Encryption.decrypt): read with the current key, and with the previous
   * one only when the current one does not read it as text - so a value the
   * current key wrote costs one read, as it does with no previous key. Null
   * when neither key reads it.
   */
  public static textOf(data: {
    ciphertext: string;
    current: Buffer;
    previous: Buffer;
  }): string | null {
    const current: string | null = KeyOfCiphertext.readWith(
      data.ciphertext,
      data.current,
    );

    if (current !== null && isPlausibleText(current)) {
      return current;
    }

    const previous: string | null = KeyOfCiphertext.readWith(
      data.ciphertext,
      data.previous,
    );

    if (previous !== null && (current === null || isPlausibleText(previous))) {
      return previous;
    }

    return current;
  }

  private static readWith(
    ciphertext: string,
    passphrase: Buffer,
  ): string | null {
    try {
      return SaltedAES.decryptStrict(ciphertext, passphrase);
    } catch {
      return null;
    }
  }
}
