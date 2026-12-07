import { describe, expect, test } from "@jest/globals";
import LlmLogService, {
  LLM_LOG_CLOUD_RETENTION_IN_DAYS,
} from "Common/Server/Services/LlmLogService";
import {
  LogRetentionKind,
  RUN_LOG_RETENTION,
} from "Common/Types/Retention/LogRetention";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { AI_SRE, LLM_PROVIDERS } from "./AiDocsPages";
import { readPage } from "./DocsContentSupport";
import { toLatinDigits } from "./DocsTranslationChecks";

/*
 * Issue #10828: OneUptime Cloud keeps AI Logs (LlmLog) for 30 days and then
 * deletes them via the daily HardDelete:HardDeleteOlderItemsInDatabase job.
 * Issue #12202: a self-hosted installation keeps them as long as its admin
 * sets for run logs in the Admin Dashboard, 90 days unless changed. Both the
 * LLM Providers guide and the AI SRE guide say so in every docs language,
 * matching LLM_LOG_CLOUD_RETENTION_IN_DAYS and RUN_LOG_RETENTION.
 */

const RETENTION_SENTENCE: Readonly<Record<string, string>> = {
  en: "On OneUptime Cloud, AI Logs are kept for 30 days and then deleted; a self-hosted installation keeps them for 90 days, or as long as its admin sets for run logs in the Admin Dashboard.",
  da: "På OneUptime Cloud gemmes AI-logs i 30 dage og slettes derefter; en selvhostet installation beholder dem i 90 dage, eller så længe dens administrator angiver for kørselslogs i Admin Dashboard.",
  de: "In OneUptime Cloud werden KI-Protokolle 30 Tage lang aufbewahrt und dann gelöscht; eine selbst gehostete Installation behält sie 90 Tage lang oder so lange, wie ihr Administrator es für Ausführungsprotokolle im Admin Dashboard festlegt.",
  es: "En OneUptime Cloud, los registros de IA se conservan durante 30 días y luego se eliminan; una instalación autoalojada los conserva durante 90 días, o el tiempo que su administrador fije para los registros de ejecución en el Admin Dashboard.",
  fa: "در OneUptime Cloud، گزارش‌های هوش مصنوعی ۳۰ روز نگه داشته می‌شوند و سپس حذف می‌شوند؛ یک نصب خودمیزبان آن‌ها را ۹۰ روز نگه می‌دارد، یا هر قدر که مدیرش برای گزارش‌های اجرا در Admin Dashboard تعیین کند.",
  fr: "Sur OneUptime Cloud, les journaux IA sont conservés pendant 30 jours puis supprimés ; une installation auto-hébergée les conserve pendant 90 jours, ou aussi longtemps que son administrateur le fixe pour les journaux d'exécution dans l'Admin Dashboard.",
  hi: "OneUptime Cloud पर AI लॉग 30 दिनों तक रखे जाते हैं और फिर हटा दिए जाते हैं; सेल्फ़-होस्टेड इंस्टॉलेशन इन्हें 90 दिनों तक रखता है, या उतने समय तक जितना उसका एडमिन Admin Dashboard में रन लॉग के लिए तय करे।",
  it: "Su OneUptime Cloud, i log IA vengono conservati per 30 giorni e poi eliminati; un'installazione self-hosted li conserva per 90 giorni, o per il tempo che il suo amministratore imposta per i log di esecuzione nell'Admin Dashboard.",
  ja: "OneUptime Cloud では、AI ログは 30 日間保存された後に削除されます。セルフホストのインストールでは 90 日間、または管理者が Admin Dashboard で実行ログに設定した期間保存されます。",
  ko: "OneUptime Cloud에서는 AI 로그가 30일 동안 보관된 후 삭제되며, 자체 호스팅 설치에서는 90일 동안, 또는 관리자가 Admin Dashboard에서 실행 로그에 설정한 기간 동안 보관됩니다.",
  nl: "Op OneUptime Cloud worden AI-logboeken 30 dagen bewaard en daarna verwijderd; een zelf gehoste installatie bewaart ze 90 dagen, of zo lang als de beheerder voor uitvoeringslogboeken instelt in het Admin Dashboard.",
  no: "På OneUptime Cloud lagres AI-logger i 30 dager og slettes deretter; en selvhostet installasjon beholder dem i 90 dager, eller så lenge administratoren angir for kjøringslogger i Admin Dashboard.",
  pt: "No OneUptime Cloud, os registros de IA são mantidos por 30 dias e depois excluídos; uma instalação auto-hospedada os mantém por 90 dias, ou pelo tempo que seu administrador definir para os logs de execução no Admin Dashboard.",
  ru: "В OneUptime Cloud журналы ИИ хранятся 30 дней, а затем удаляются; самостоятельно размещённая установка хранит их 90 дней или столько, сколько её администратор задаст для журналов запусков в Admin Dashboard.",
  sv: "På OneUptime Cloud sparas AI-loggar i 30 dagar och raderas sedan; en självhostad installation behåller dem i 90 dagar, eller så länge som dess administratör anger för körningsloggar i Admin Dashboard.",
  "zh-CN":
    "在 OneUptime Cloud 上，AI 日志会保留 30 天然后删除；自托管安装会保留 90 天，或保留管理员在 Admin Dashboard 中为运行日志设置的时长。",
  "zh-TW":
    "在 OneUptime Cloud 上，AI 日誌會保留 30 天然後刪除；自行託管的安裝會保留 90 天，或保留管理員在 Admin Dashboard 中為執行日誌設定的時長。",
};

// What the pages said before #12202, when a self-hosted installation kept every AI Log.
const KEPT_INDEFINITELY: Readonly<Record<string, string>> = {
  en: "self-hosted installations keep them indefinitely",
  de: "selbst gehostete Installationen behalten sie unbegrenzt",
  fr: "les installations auto-hébergées les conservent indéfiniment",
  ja: "セルフホストのインストールでは無期限に保存されます",
};

describe("AI Logs retention in the docs (#10828, #12202)", () => {
  test("covers every supported docs language and matches LlmLogService's windows", () => {
    expect(LLM_LOG_CLOUD_RETENTION_IN_DAYS).toBe(30);
    // A self-hosted server keeps AI Logs as long as it keeps run logs.
    expect(LlmLogService.serverLogRetention).toEqual(
      expect.objectContaining({ kind: LogRetentionKind.RunLogs }),
    );
    expect(RUN_LOG_RETENTION.defaultInDays).toBe(90);
    expect(Object.keys(RETENTION_SENTENCE).sort()).toEqual(
      [...SUPPORTED_DOCS_LANGUAGE_CODES].sort(),
    );
  });

  test.each([...SUPPORTED_DOCS_LANGUAGE_CODES])(
    "%s: LLM Providers and AI SRE both state the 30-day Cloud window and the self-hosted run log length",
    (language: string) => {
      const sentence: string = RETENTION_SENTENCE[language] as string;
      const digits: string = toLatinDigits(sentence);

      expect(digits).toContain(String(LLM_LOG_CLOUD_RETENTION_IN_DAYS));
      expect(digits).toContain(String(RUN_LOG_RETENTION.defaultInDays));
      expect(sentence).toContain("Admin Dashboard");
      expect(readPage(language, LLM_PROVIDERS)).toContain(sentence);
      expect(readPage(language, AI_SRE)).toContain(sentence);
    },
  );

  test.each(Object.entries(KEPT_INDEFINITELY))(
    "%s: no page still says a self-hosted installation keeps them indefinitely",
    (language: string, old: string) => {
      expect(readPage(language, LLM_PROVIDERS)).not.toContain(old);
      expect(readPage(language, AI_SRE)).not.toContain(old);
    },
  );
});
