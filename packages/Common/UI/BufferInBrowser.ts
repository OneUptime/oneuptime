/*
 * Injects the browser Buffer polyfill via esbuild's `inject` option so any
 * frontend module referencing `Buffer` receives it without loading TypeORM,
 * and bundles that never reference `Buffer` tree-shake it out completely.
 */
export { Buffer } from "buffer";
