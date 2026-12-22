/*
 * HOW A VALUE KEPT ENCRYPTED AT REST BEGINS.
 *
 * DatabaseService keeps a column marked `encrypted: true` encrypted at rest
 * (Server/Utils/Encryption): every value it stores there is OpenSSL's
 * salted AES, base64 (Server/Utils/SaltedAES, as crypto-js wrote it), which
 * begins with OpenSSL's "Salted__" header written in base64 - this prefix. Nothing else a column holds starts with it: a
 * webhook address starts with its scheme, a community string or a token is
 * never base64 of that header. So a stored value that does not start with
 * it was written before its column was encrypted, and is read as it is
 * until its data migration encrypts it (EncryptColumnInPlace).
 *
 * In Types, not beside the cipher, because a column's own TypeORM
 * transformer has to tell a ciphertext apart too: a URL column hands one on
 * untouched (DatabaseProperty.getEncryptedDatabaseTransformer), where
 * parsing it as a URL would refuse it on its way in and read it as a broken
 * address on its way out.
 */
export const ENCRYPTED_VALUE_PREFIX: string = "U2FsdGVkX1";

// Whether `value` is a ciphertext DatabaseService stored.
export function isEncryptedValue(value: unknown): value is string {
  return typeof value === "string" && value.startsWith(ENCRYPTED_VALUE_PREFIX);
}

/*
 * SQL true where `columnSql` holds a value stored as written: no ciphertext.
 * An empty column is left out too, as NULL NOT LIKE anything is NULL.
 *
 * The WHERE of the index of a presented key stored as written (#12210).
 * DatabaseService.findOneByPresentedKey finds such a key by its value while
 * one may be stored so (QueryHelper.equalsStoredAsWritten). Nothing finds a
 * ciphertext by its value: each is salted at random. So the index holds only
 * those keys, and nothing once every key is protected at rest.
 *
 * Postgres reads a partial index only for a query whose WHERE says the
 * index's own: from the equality alone it cannot tell that a key is no
 * ciphertext. So the lookup says this too.
 */
export function getNotEncryptedSql(columnSql: string): string {
  return `${columnSql} NOT LIKE '${ENCRYPTED_VALUE_PREFIX}%'`;
}
