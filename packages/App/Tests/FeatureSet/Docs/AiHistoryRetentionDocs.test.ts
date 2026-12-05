import { describe, expect, test } from "@jest/globals";
import AIConversationService from "Common/Server/Services/AIConversationService";
import AIRunService from "Common/Server/Services/AIRunService";
import {
  AI_HISTORY_RETENTION,
  CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
  LogRetentionKind,
} from "Common/Types/Retention/LogRetention";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { AI_SRE } from "./AiDocsPages";
import { adminDashboardLabel } from "./DocsAdminDashboard";
import { readPage } from "./DocsContentSupport";
import { toLatinDigits } from "./DocsTranslationChecks";
import { DATA_RETENTION } from "./TelemetryAdminDocsPages";

/*
 * Issue #12205: OneUptime AI's runs - investigations, Code tasks' turns,
 * chat turns - with their steps, and its chats, are deleted by the daily
 * purge by age once older than the server keeps them: 90 days on OneUptime
 * Cloud, and on a self-hosted installation as long as its admin sets for AI
 * history in the Admin Dashboard, 90 days unless changed. The AI SRE
 * guide's Full audit trail says how long a run and its trail are kept, and
 * Data Retention's table names the field, in every docs language.
 */

const KEPT_SENTENCE: Readonly<Record<string, string>> = {
  en: "A run and its trail are kept for 90 days, or as long as a self-hosted installation's admin sets for AI history in the Admin Dashboard.",
  da: "En kørsel og dens spor gemmes i 90 dage, eller så længe en selvhostet installations administrator angiver for AI-historik i Admin Dashboard.",
  de: "Ein Lauf und seine Spur werden 90 Tage lang aufbewahrt oder so lange, wie der Administrator einer selbst gehosteten Installation es für den KI-Verlauf im Admin Dashboard festlegt.",
  es: "Una ejecución y su registro se conservan durante 90 días, o el tiempo que el administrador de una instalación autoalojada fije para el historial de IA en el Admin Dashboard.",
  fa: "یک اجرا و ردپایش ۹۰ روز نگه داشته می‌شوند، یا هر قدر که مدیر یک نصب خودمیزبان برای تاریخچه هوش مصنوعی در Admin Dashboard تعیین کند.",
  fr: "Une exécution et sa piste sont conservées pendant 90 jours, ou aussi longtemps que l'administrateur d'une installation auto-hébergée le fixe pour l'historique de l'IA dans l'Admin Dashboard.",
  hi: "कोई रन और उसका ट्रेल 90 दिनों तक रखे जाते हैं, या उतने समय तक जितना किसी सेल्फ़-होस्टेड इंस्टॉलेशन का एडमिन Admin Dashboard में एआई इतिहास के लिए तय करे।",
  it: "Un'esecuzione e la sua traccia vengono conservate per 90 giorni, o per il tempo che l'amministratore di un'installazione self-hosted imposta per la cronologia IA nell'Admin Dashboard.",
  ja: "実行とその証跡は 90 日間、またはセルフホストのインストールの管理者が Admin Dashboard で AI の履歴に設定した期間保存されます。",
  ko: "실행과 그 추적은 90일 동안, 또는 자체 호스팅 설치의 관리자가 Admin Dashboard에서 AI 기록에 설정한 기간 동안 보관됩니다.",
  nl: "Een run en zijn spoor worden 90 dagen bewaard, of zo lang als de beheerder van een zelf gehoste installatie voor AI-geschiedenis instelt in het Admin Dashboard.",
  no: "En kjøring og sporet dens lagres i 90 dager, eller så lenge administratoren av en selvhostet installasjon angir for KI-historikk i Admin Dashboard.",
  pt: "Uma execução e sua trilha são mantidas por 90 dias, ou pelo tempo que o administrador de uma instalação auto-hospedada definir para o histórico de IA no Admin Dashboard.",
  ru: "Запуск и его журнал хранятся 90 дней или столько, сколько администратор самостоятельно размещённой установки задаст для истории ИИ в Admin Dashboard.",
  sv: "En körning och dess spår sparas i 90 dagar, eller så länge som administratören för en självhostad installation anger för AI-historik i Admin Dashboard.",
  "zh-CN":
    "运行及其轨迹会保留 90 天，或保留自托管安装的管理员在 Admin Dashboard 中为 AI 历史记录设置的时长。",
  "zh-TW":
    "執行及其軌跡會保留 90 天，或保留自行託管安裝的管理員在 Admin Dashboard 中為 AI 歷程記錄設定的時長。",
};

// The field Data Retention's table names, as each language's Admin Dashboard draws it.
const FIELD: string = "Tasks, Investigations and Chats";

describe("OneUptime AI's history retention in the docs (#12205)", () => {
  test("covers every supported docs language and matches the servers' windows", () => {
    expect(AI_HISTORY_RETENTION.defaultInDays).toBe(90);
    expect(CLOUD_AI_HISTORY_RETENTION_IN_DAYS).toBe(90);
    // A self-hosted server keeps runs and chats as long as it keeps AI history.
    expect(AIRunService.serverLogRetention).toEqual({
      kind: LogRetentionKind.AIHistory,
      columnName: "createdAt",
    });
    expect(AIConversationService.serverLogRetention).toEqual({
      kind: LogRetentionKind.AIHistory,
      columnName: "createdAt",
    });
    expect(Object.keys(KEPT_SENTENCE).sort()).toEqual(
      [...SUPPORTED_DOCS_LANGUAGE_CODES].sort(),
    );
  });

  test.each([...SUPPORTED_DOCS_LANGUAGE_CODES])(
    "%s: AI SRE says how long a run and its trail are kept, and Data Retention names the field",
    (language: string) => {
      const sentence: string = KEPT_SENTENCE[language] as string;

      expect(toLatinDigits(sentence)).toContain(
        String(AI_HISTORY_RETENTION.defaultInDays),
      );
      expect(sentence).toContain("Admin Dashboard");

      const guide: string = readPage(language, AI_SRE);
      const auditTrail: string | undefined = guide
        .split("\n")
        .find((line: string): boolean => {
          return line.includes(sentence);
        });

      // On the Full audit trail's line, before what it says of AI Logs.
      expect(auditTrail).toBeDefined();
      expect(auditTrail?.startsWith("- **")).toBe(true);

      const field: string = `**${adminDashboardLabel(language, FIELD)}**`;
      const rows: Array<string> = readPage(language, DATA_RETENTION)
        .split("\n")
        .filter((line: string): boolean => {
          return line.startsWith("|") && line.includes(field);
        });

      expect(rows).toHaveLength(1);
      // 90 days unless changed, and 90 on OneUptime Cloud.
      expect(toLatinDigits(rows[0] as string)).toContain(
        `${AI_HISTORY_RETENTION.defaultInDays}`,
      );
      expect(rows[0]).toContain("OneUptime Cloud");
    },
  );
});
