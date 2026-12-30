/*
 * How sentences are joined, for the pages. It lives in Common/Utils, which
 * the published @oneuptime/common has and UI is no part of: what reads a
 * scan's line back joins sentences too (Utils/NetworkDiscovery).
 */
export {
  getSentenceSeparator,
  joinSentences,
} from "../../Utils/SentenceSeparator";
