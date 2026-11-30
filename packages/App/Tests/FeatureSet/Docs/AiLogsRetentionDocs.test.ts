import { describe, expect, test } from "@jest/globals";
import { LLM_LOG_CLOUD_RETENTION_IN_DAYS } from "Common/Server/Services/LlmLogService";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { AI_SRE, LLM_PROVIDERS } from "./AiDocsPages";
import { readPage } from "./DocsContentSupport";
import { toLatinDigits } from "./DocsTranslationChecks";

/*
 * Issue #10828: OneUptime Cloud keeps AI Logs (LlmLog) for 30 days and then
 * deletes them via the daily HardDelete:HardDeleteOlderItemsInDatabase job;
 * self-hosted installations keep them indefinitely. Both the LLM Providers
 * guide and the AI SRE guide say so in every docs language, matching
 * LLM_LOG_CLOUD_RETENTION_IN_DAYS.
 */

const RETENTION_SENTENCE: Readonly<Record<string, string>> = {
  en: "On OneUptime Cloud, AI Logs are kept for 30 days and then deleted; self-hosted installations keep them indefinitely.",
  da: "På OneUptime Cloud gemmes AI-logs i 30 dage og slettes derefter; selvhostede installationer beholder dem på ubestemt tid.",
  de: "In OneUptime Cloud werden KI-Protokolle 30 Tage lang aufbewahrt und dann gelöscht; selbst gehostete Installationen behalten sie unbegrenzt.",
  es: "En OneUptime Cloud, los registros de IA se conservan durante 30 días y luego se eliminan; las instalaciones autoalojadas los conservan de forma indefinida.",
  fa: "در OneUptime Cloud، گزارش‌های هوش مصنوعی ۳۰ روز نگه داشته می‌شوند و سپس حذف می‌شوند؛ نصب‌های خودمیزبان آن‌ها را به‌طور نامحدود نگه می‌دارند.",
  fr: "Sur OneUptime Cloud, les journaux IA sont conservés pendant 30 jours puis supprimés ; les installations auto-hébergées les conservent indéfiniment.",
  hi: "OneUptime Cloud पर AI लॉग 30 दिनों तक रखे जाते हैं और फिर हटा दिए जाते हैं; सेल्फ़-होस्टेड इंस्टॉलेशन इन्हें अनिश्चित काल तक रखते हैं।",
  it: "Su OneUptime Cloud, i log IA vengono conservati per 30 giorni e poi eliminati; le installazioni self-hosted li conservano a tempo indeterminato.",
  ja: "OneUptime Cloud では、AI ログは 30 日間保存された後に削除されます。セルフホストのインストールでは無期限に保存されます。",
  ko: "OneUptime Cloud에서는 AI 로그가 30일 동안 보관된 후 삭제되며, 자체 호스팅 설치에서는 무기한 보관됩니다.",
  nl: "Op OneUptime Cloud worden AI-logboeken 30 dagen bewaard en daarna verwijderd; zelf gehoste installaties bewaren ze voor onbepaalde tijd.",
  no: "På OneUptime Cloud lagres AI-logger i 30 dager og slettes deretter; selvhostede installasjoner beholder dem på ubestemt tid.",
  pt: "No OneUptime Cloud, os registros de IA são mantidos por 30 dias e depois excluídos; instalações auto-hospedadas os mantêm por tempo indeterminado.",
  ru: "В OneUptime Cloud журналы ИИ хранятся 30 дней, а затем удаляются; самостоятельно размещённые установки хранят их бессрочно.",
  sv: "På OneUptime Cloud sparas AI-loggar i 30 dagar och raderas sedan; självhostade installationer behåller dem på obestämd tid.",
  "zh-CN":
    "在 OneUptime Cloud 上，AI 日志会保留 30 天然后删除；自托管安装会无限期保留。",
  "zh-TW":
    "在 OneUptime Cloud 上，AI 日誌會保留 30 天然後刪除；自行託管的安裝會無限期保留。",
};

describe("AI Logs retention in the docs (#10828)", () => {
  test("covers every supported docs language and matches LlmLogService's Cloud window", () => {
    expect(LLM_LOG_CLOUD_RETENTION_IN_DAYS).toBe(30);
    expect(Object.keys(RETENTION_SENTENCE).sort()).toEqual(
      [...SUPPORTED_DOCS_LANGUAGE_CODES].sort(),
    );
  });

  test.each([...SUPPORTED_DOCS_LANGUAGE_CODES])(
    "%s: LLM Providers and AI SRE both state the 30-day Cloud AI Logs retention",
    (language: string) => {
      const sentence: string = RETENTION_SENTENCE[language] as string;

      expect(toLatinDigits(sentence)).toContain(
        String(LLM_LOG_CLOUD_RETENTION_IN_DAYS),
      );
      expect(readPage(language, LLM_PROVIDERS)).toContain(sentence);
      expect(readPage(language, AI_SRE)).toContain(sentence);
    },
  );
});
