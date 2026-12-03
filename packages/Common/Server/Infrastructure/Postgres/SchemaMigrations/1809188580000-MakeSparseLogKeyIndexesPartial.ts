import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The notification and on-call logs index only the keys a row sets (issue
 * #12207).
 *
 * A row of "EmailLog", "SmsLog", "CallLog", "WhatsAppLog", "TelegramLog",
 * "PushNotificationLog", "WebhookLog" or "WorkspaceNotificationLog" names
 * the record it was sent about - an incident, an alert, a status page - and
 * holds NULL in each of its other keys. A row of an on-call log names the
 * record that paged, and one of "UserOnCallLogTimeline" the one channel the
 * page went out on too. Each of those keys had a full index, and a B-tree
 * indexes NULL as well, so each row was written into every one of them: 26
 * indexes for an on-call notification, written again as its status moves,
 * and 18 for an email.
 *
 * Every read by one of these keys asks for a value - the database's own
 * when the record it names is deleted (ON DELETE CASCADE or SET NULL), the
 * logs of one record - never NULL. So each index becomes partial (WHERE
 * "<key>" IS NOT NULL) and holds only the rows that name one. And these go
 * with none in their place:
 *
 *   - "projectId" on the logs a ("projectId", ...) composite leads with,
 *     and "onCallDutyPolicyExecutionLogId" on the two timelines, which an
 *     ("onCallDutyPolicyExecutionLogId", ...) composite leads with: a
 *     B-tree serves every read by its leading column, the delete of a
 *     project or an execution log included;
 *   - the sender ("fromEmail", "fromNumber") and the cost
 *     ("whatsAppCostInUSDCents", "telegramCostInUSDCents"): nothing reads
 *     a log by them.
 *
 * The logs are written with every notification sent, so each partial index
 * is built online (CREATE INDEX CONCURRENTLY via OnlineDdl), outside a
 * transaction, and only then does each full index go, online too (DROP
 * INDEX CONCURRENTLY): no read by a key is left without an index on the
 * way. Safe to run again after a stop part way. down() keeps the generated
 * statements: TypeORM reverts a migration in a transaction whatever it
 * says.
 */
export class MakeSparseLogKeyIndexesPartial1809188580000
  implements MigrationInterface
{
  public name: string = "MakeSparseLogKeyIndexesPartial1809188580000";

  // CREATE and DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    // Each partial index first, so no read by a key is left without one.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_4bf1a1ed79d3dd46f9a584401b" ON "OnCallDutyPolicyExecutionLog" ("triggeredByIncidentEpisodeId") WHERE "triggeredByIncidentEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_5dc12dbf50e8598b9203e4f433" ON "OnCallDutyPolicyExecutionLog" ("triggeredByAlertEpisodeId") WHERE "triggeredByAlertEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_01e818639cb76de8718be81466" ON "OnCallDutyPolicyExecutionLog" ("triggeredByAlertId") WHERE "triggeredByAlertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_46f8b9b469ffdeb2b9dd20b209" ON "OnCallDutyPolicyExecutionLog" ("triggeredByIncidentId") WHERE "triggeredByIncidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c9ae293d7d262c2fe4c8f09d45" ON "OnCallDutyPolicyExecutionLogTimeline" ("triggeredByIncidentEpisodeId") WHERE "triggeredByIncidentEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_497b3dfe81301269dc905e9f7b" ON "OnCallDutyPolicyExecutionLogTimeline" ("triggeredByAlertEpisodeId") WHERE "triggeredByAlertEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_e083f001940332441868bfe1d6" ON "OnCallDutyPolicyExecutionLogTimeline" ("triggeredByAlertId") WHERE "triggeredByAlertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_448e6275147d5132ae627ab7a4" ON "OnCallDutyPolicyExecutionLogTimeline" ("triggeredByIncidentId") WHERE "triggeredByIncidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_1c8db7816e3a818e972d336af0" ON "UserOnCallLog" ("triggeredByIncidentEpisodeId") WHERE "triggeredByIncidentEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a5d62882c48f7d66734831cbc2" ON "UserOnCallLog" ("triggeredByAlertEpisodeId") WHERE "triggeredByAlertEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_80b372399b3feae59d3a66c68c" ON "UserOnCallLog" ("triggeredByAlertId") WHERE "triggeredByAlertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_40f13efabc946f616f07d0529b" ON "UserOnCallLog" ("triggeredByIncidentId") WHERE "triggeredByIncidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_da8488b77cdecfdf3f97011639" ON "UserOnCallLogTimeline" ("userPushId") WHERE "userPushId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_cdcbc00ea93b4ddf7f3b2970eb" ON "UserOnCallLogTimeline" ("userEmailId") WHERE "userEmailId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_cbbc2e3a57153aa3e42d4d900f" ON "UserOnCallLogTimeline" ("customNotificationChannelId") WHERE "customNotificationChannelId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c51ab71492dcd76944c5ec73a7" ON "UserOnCallLogTimeline" ("userWebhookId") WHERE "userWebhookId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_7a7c54f783e0cd770bc6f7b299" ON "UserOnCallLogTimeline" ("userMattermostId") WHERE "userMattermostId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_61d29e73fae866ba41334f33d4" ON "UserOnCallLogTimeline" ("userMicrosoftTeamsId") WHERE "userMicrosoftTeamsId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_4b9ae5ce06978868e48387ac7b" ON "UserOnCallLogTimeline" ("userSlackId") WHERE "userSlackId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_77ed9c9dbd08d189e33677307d" ON "UserOnCallLogTimeline" ("userTelegramId") WHERE "userTelegramId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_6bd267593c2207dd662b6a32a7" ON "UserOnCallLogTimeline" ("userWhatsAppId") WHERE "userWhatsAppId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_65e1acc6609b7c6b7586c351cd" ON "UserOnCallLogTimeline" ("userSmsId") WHERE "userSmsId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_67485f65de4a8faef1604369b5" ON "UserOnCallLogTimeline" ("userCallId") WHERE "userCallId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b5a8a793a6537d02bb5808f70f" ON "UserOnCallLogTimeline" ("triggeredByIncidentEpisodeId") WHERE "triggeredByIncidentEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_97d6eb3753fca0081089cdce12" ON "UserOnCallLogTimeline" ("triggeredByAlertEpisodeId") WHERE "triggeredByAlertEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_471c01b61a95e5cfe5ade5ce04" ON "UserOnCallLogTimeline" ("triggeredByAlertId") WHERE "triggeredByAlertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ec0521d856e9f098972fbcac98" ON "UserOnCallLogTimeline" ("triggeredByIncidentId") WHERE "triggeredByIncidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_da9f3c3b901d27292c6ed50946" ON "CallLog" ("userOnCallLogTimelineId") WHERE "userOnCallLogTimelineId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d136d65ced916e948e3a54d76b" ON "CallLog" ("onCallDutyPolicyScheduleId") WHERE "onCallDutyPolicyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_7750da902ba8e979cdc9ca98d4" ON "CallLog" ("onCallDutyPolicyEscalationRuleId") WHERE "onCallDutyPolicyEscalationRuleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_11d2cd28cf972c2f65087445ce" ON "CallLog" ("onCallDutyPolicyId") WHERE "onCallDutyPolicyId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8088d08e1abd7b04ba347e13db" ON "CallLog" ("teamId") WHERE "teamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_deda08ade143363a67919a0d5e" ON "CallLog" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_e83c7c4e55a2fa40c1d84fe9fa" ON "CallLog" ("statusPageAnnouncementId") WHERE "statusPageAnnouncementId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a1017bf40963a524cb2e02a009" ON "CallLog" ("statusPageId") WHERE "statusPageId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_98208dcaa6e6413cfa0deadbc7" ON "CallLog" ("scheduledMaintenanceId") WHERE "scheduledMaintenanceId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_63e069972710384ecd945978f7" ON "CallLog" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_33bae86c9bac01d8cce859c170" ON "CallLog" ("alertId") WHERE "alertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_821087aa8afc388328b95bfa11" ON "CallLog" ("incidentId") WHERE "incidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c73387e6aa473e72577c96ecea" ON "EmailLog" ("projectSmtpConfigId") WHERE "projectSmtpConfigId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_0c1e05810048bd5d11e6e39a33" ON "EmailLog" ("onCallDutyPolicyScheduleId") WHERE "onCallDutyPolicyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_3f72261721701273816bd1b152" ON "EmailLog" ("onCallDutyPolicyEscalationRuleId") WHERE "onCallDutyPolicyEscalationRuleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_552977337194e4dbaf6b3cc3bf" ON "EmailLog" ("onCallDutyPolicyId") WHERE "onCallDutyPolicyId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_90705d4566bae65bb5befaaaac" ON "EmailLog" ("teamId") WHERE "teamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_2711382b2b45a8c943d1dc31fe" ON "EmailLog" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_27fc752cd54b8486ec02675958" ON "EmailLog" ("statusPageAnnouncementId") WHERE "statusPageAnnouncementId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_970b1ae78710ad4d95aa2798e8" ON "EmailLog" ("statusPageId") WHERE "statusPageId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_5e701087094498974afccde201" ON "EmailLog" ("scheduledMaintenanceId") WHERE "scheduledMaintenanceId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a2dfbf8d95375431f305b59a4e" ON "EmailLog" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_11f049bbd4ac894448117dd001" ON "EmailLog" ("alertId") WHERE "alertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_9ed21a8e8eff369aa608d5574c" ON "EmailLog" ("incidentId") WHERE "incidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_27cccbf28af82e5d9ca52f6085" ON "SmsLog" ("userOnCallLogTimelineId") WHERE "userOnCallLogTimelineId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_12ba4ee96868d3882d74c679da" ON "SmsLog" ("onCallDutyPolicyScheduleId") WHERE "onCallDutyPolicyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c65d276425d0a8b7a91110e227" ON "SmsLog" ("onCallDutyPolicyEscalationRuleId") WHERE "onCallDutyPolicyEscalationRuleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_1b2504800444199091a6553972" ON "SmsLog" ("onCallDutyPolicyId") WHERE "onCallDutyPolicyId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_242d9caa6186fc57dc90568293" ON "SmsLog" ("teamId") WHERE "teamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_28d3bb7263c56e13bf6cfda47b" ON "SmsLog" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_2aee6b6a8592a1a69231b15c6b" ON "SmsLog" ("statusPageAnnouncementId") WHERE "statusPageAnnouncementId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a21a2d3d1e84b937d599c7d5fe" ON "SmsLog" ("statusPageId") WHERE "statusPageId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b25afc83844975821e0e9f2fdb" ON "SmsLog" ("scheduledMaintenanceId") WHERE "scheduledMaintenanceId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_5dc1b3da4be5fe7f815f9ba156" ON "SmsLog" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a9a2908020b1767564b6a78d9a" ON "SmsLog" ("alertId") WHERE "alertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_13c66c8bca224ec7c2e6ffd864" ON "SmsLog" ("incidentId") WHERE "incidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_78d98ab5c68ba41213501be2d4" ON "WhatsAppLog" ("userOnCallLogTimelineId") WHERE "userOnCallLogTimelineId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_fb4e98e902e768bf4fdf0c49ff" ON "WhatsAppLog" ("onCallDutyPolicyScheduleId") WHERE "onCallDutyPolicyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8e66ce3ff66e388ca968395763" ON "WhatsAppLog" ("onCallDutyPolicyEscalationRuleId") WHERE "onCallDutyPolicyEscalationRuleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ca91982e92f79e0c981bd5fe27" ON "WhatsAppLog" ("onCallDutyPolicyId") WHERE "onCallDutyPolicyId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_3a64fb2d1eb5c63804b939aeca" ON "WhatsAppLog" ("teamId") WHERE "teamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_73f773fbdca17068c24f870276" ON "WhatsAppLog" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8ed1e35659f573976a5397f3da" ON "WhatsAppLog" ("statusPageAnnouncementId") WHERE "statusPageAnnouncementId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_bbcacbfa348b1fc538f01e6b66" ON "WhatsAppLog" ("statusPageId") WHERE "statusPageId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_0e1392b0598f6389490d793abd" ON "WhatsAppLog" ("scheduledMaintenanceId") WHERE "scheduledMaintenanceId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_2452b89c33dfc11d8fc9b9c440" ON "WhatsAppLog" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c66316dc679b3011f2b250382d" ON "WhatsAppLog" ("alertId") WHERE "alertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_32f58692b47923c5804a3ecf22" ON "WhatsAppLog" ("incidentId") WHERE "incidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_bf089057eb5e175a81b0377aac" ON "TelegramLog" ("onCallDutyPolicyScheduleId") WHERE "onCallDutyPolicyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a9dd6fa8caf7db343b88195045" ON "TelegramLog" ("onCallDutyPolicyEscalationRuleId") WHERE "onCallDutyPolicyEscalationRuleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_22fdaf1e3a0a2c667c48f70627" ON "TelegramLog" ("onCallDutyPolicyId") WHERE "onCallDutyPolicyId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_1d6e7e00a4cae67fa18d7cbaab" ON "TelegramLog" ("teamId") WHERE "teamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_0d67d7508c019c6805e012c2f7" ON "TelegramLog" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_4e07fa6080d850a6c80780cfe9" ON "TelegramLog" ("statusPageAnnouncementId") WHERE "statusPageAnnouncementId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_141ce3c5ebfbde854e13211a0a" ON "TelegramLog" ("statusPageId") WHERE "statusPageId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_519495c282f6e1370d3f8a2a29" ON "TelegramLog" ("scheduledMaintenanceId") WHERE "scheduledMaintenanceId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a052c9c07bab4a390e7d28e06e" ON "TelegramLog" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_90b51175aba0fdbea2bc90f8f0" ON "TelegramLog" ("alertId") WHERE "alertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_4327bebb1756a47fb13e483937" ON "TelegramLog" ("incidentId") WHERE "incidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_5f7e1851040e357799dd70f08e" ON "WebhookLog" ("onCallDutyPolicyScheduleId") WHERE "onCallDutyPolicyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_28396590e7b47726ae3dab686b" ON "WebhookLog" ("onCallDutyPolicyEscalationRuleId") WHERE "onCallDutyPolicyEscalationRuleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b32140f985df612c1041922245" ON "WebhookLog" ("onCallDutyPolicyId") WHERE "onCallDutyPolicyId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_959a92aaa2f201a29d483ef050" ON "WebhookLog" ("teamId") WHERE "teamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_203506254182c473706c6da9fe" ON "WebhookLog" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_2127814f294069810c79cd9fe3" ON "WebhookLog" ("statusPageAnnouncementId") WHERE "statusPageAnnouncementId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c567c8ca60f506476f53a214fe" ON "WebhookLog" ("statusPageId") WHERE "statusPageId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_3e265f0f13bccc1e84bc12b032" ON "WebhookLog" ("scheduledMaintenanceId") WHERE "scheduledMaintenanceId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_11b8a88137d53205d4ab0ce9f1" ON "WebhookLog" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_33c40a22a3479952fd7b065d84" ON "WebhookLog" ("alertId") WHERE "alertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_94b4a562692df37c301c7c3ce4" ON "WebhookLog" ("incidentId") WHERE "incidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ba281ef979d269deb37405d32f" ON "PushNotificationLog" ("onCallDutyPolicyScheduleId") WHERE "onCallDutyPolicyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_79cd42a93b6c09079a81f7d546" ON "PushNotificationLog" ("onCallDutyPolicyEscalationRuleId") WHERE "onCallDutyPolicyEscalationRuleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b54956252bdddb3b09afdffb71" ON "PushNotificationLog" ("onCallDutyPolicyId") WHERE "onCallDutyPolicyId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c4bd9f02d71257f1484b67a54e" ON "PushNotificationLog" ("teamId") WHERE "teamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a33b11e993ec36885a58b6bc4e" ON "PushNotificationLog" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_f142ebd762f91b0e37422b88f2" ON "PushNotificationLog" ("statusPageAnnouncementId") WHERE "statusPageAnnouncementId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_0714b42837dab6557368d578f7" ON "PushNotificationLog" ("statusPageId") WHERE "statusPageId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_21fce266cad6ff06184c5c7a7e" ON "PushNotificationLog" ("scheduledMaintenanceId") WHERE "scheduledMaintenanceId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c6cc33b56aee4921837cae88c2" ON "PushNotificationLog" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_11e6b2bb8c9ad9b53f1771b32f" ON "PushNotificationLog" ("alertId") WHERE "alertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_bf3054e702c126d476b8e72114" ON "PushNotificationLog" ("incidentId") WHERE "incidentId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_12e247b8a7c1d8305d1785d232" ON "WorkspaceNotificationLog" ("incidentEpisodeId") WHERE "incidentEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_5ac01d0fb637ffdb3e3528d823" ON "WorkspaceNotificationLog" ("alertEpisodeId") WHERE "alertEpisodeId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_f54dade267076d6b59bfb082e4" ON "WorkspaceNotificationLog" ("onCallDutyPolicyScheduleId") WHERE "onCallDutyPolicyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_1ab3e8dfdea3e8638b88dedecb" ON "WorkspaceNotificationLog" ("onCallDutyPolicyEscalationRuleId") WHERE "onCallDutyPolicyEscalationRuleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_9af0aee90add8871f899c54cdb" ON "WorkspaceNotificationLog" ("onCallDutyPolicyId") WHERE "onCallDutyPolicyId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a55e1966156247799ee04bc52d" ON "WorkspaceNotificationLog" ("teamId") WHERE "teamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_0831338975d0c211caf342a428" ON "WorkspaceNotificationLog" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b1859aee852d872786f8872913" ON "WorkspaceNotificationLog" ("statusPageAnnouncementId") WHERE "statusPageAnnouncementId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a5e2e10ffdbe6554e7836942c9" ON "WorkspaceNotificationLog" ("statusPageId") WHERE "statusPageId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_de427c456cec40f017fd03004e" ON "WorkspaceNotificationLog" ("scheduledMaintenanceId") WHERE "scheduledMaintenanceId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b93a4d4f423a870c66bb274321" ON "WorkspaceNotificationLog" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8cbc6084fd3780e093aee40fcd" ON "WorkspaceNotificationLog" ("alertId") WHERE "alertId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_81ca312b01575e14d13e28f256" ON "WorkspaceNotificationLog" ("incidentId") WHERE "incidentId" IS NOT NULL`,
    );

    // Then each full index they replace, and each that goes.
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_71a74e4141a9de6626e3710f2d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bfa9ab686cd4c179d77e4ff7f6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a230899d6c2b16621954c46fb1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b495684ae5b9c2a5b8dba6c1d4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_591b7ed73c964e105bfecc6fd6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_90119ec7f77fa2efd82261e044"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_872c2f6a9739bab1b57b6d51ea"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_30358ab25e4c6c9ad72e74f201"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1fda33fffd89b95dafa537f3be"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_317bff3be6e5b028f44f405f49"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_eeb0dd05d1dec542c3de5fb507"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0ee3711cdc64957845d9d028c3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_114aa962f2bc3c6736a1469df3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_587fec46a331e53d72bb6c72fd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_79580470f34858375cae5d353a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_58a44736718a5ec4fe41526289"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6491952f9d8066aa5cfff92cd8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d5c3df01bbb2a9ce168b36b523"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_12ef8407b6359205df8339f849"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_815c728d905c44bc440ec91308"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_42d9916277fcbefa0cdd3904c6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d3e187a7828a990cdf6429a692"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0a67c82e4e093ae5c89d2d76bd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2c98f4eeddf1d00ec073b49352"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_472e0b233594872d0e08b33c66"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a61a74c006b54967cdba5e4f28"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_de891557845d64087311a45478"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d51ef7b2a8b813d37e94890ff7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a7206c19df5cdfe02cf3215a64"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_89ba6c7d5c32a8bf1f1c8ade98"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5698ca2daa7c8900c6b2504ee4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5648767682195afaeb09098a21"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_af110ffcec14a2770dada25c92"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a3c1be70374eb2d7bd4197b4e5"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_cbcb36c6bf371312ed3b4480d7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9b351b484c705ed28ff70c63da"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_52a2817222b04d171238c8d26f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c97514eeb34172cce672ebc4b4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_47f0ed650c5e09da943caea60c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6946bee33de8b45b86ebb0012e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_80d91b1551ba233574c0bcb622"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_cd59580cf3a63b448174a1137d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_05936c8c2d09e1d8b9e0ae4401"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_dae47ce94b4f0bd1e27f9c5b34"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_30706ded4048de3ce84e66b536"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7b72c5131b3dd1f3edf201a561"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c4d606cbaafbdbbf5130c97058"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_046364c162885b6ac65d5dd367"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a1b7625a277725b4dde4e6914b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_958516eeac015e262300985222"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_41488030fe07b21423bf85c905"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b9230ffb158999e3dc8809f522"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8f7cfcce7b39d0f82f6464eb4a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b7304fe2449af401fb07cc8b1c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e8c3faceca2821e87fcccd43d2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d1fb84d0e16365609457eb1c7b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_556a159f8352d88297a8d3e951"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e394d08e87fb40b3a5d0b91250"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_51bdfa7eca53b8fbd7e1de3557"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a30bbda7f5480e498ebc609663"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_68d0fe13df157c0a93d1ff6fa1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4ac2d86e7aa70bc0f7e56c29e8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9ba525289a633e16eacc9252ba"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_77668eecd28b8adb9bdef350b3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_515845fba2e880ab364efc3f41"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_42ee5d4d59b6d029610c45b375"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a2d58057bf9933c84b4fb0bafd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e40b9d395423a1f4426cf43bd8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_31ebe9573e70ab953299403142"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_45577c7db6091e91e99d492854"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ea4117e6437e6ea9a742dd978b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0df98915051e60a98a99db94de"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_77bd357cbaad40a136a36f5f1e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f9cf8acb2f63698431f4f18f48"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_98e71cf97956e7938195be8451"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_20e246495b31ec9720529ec13a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2f4c03d17243b8b3ddae2677ae"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_020a8349a02b6cfc79129a8deb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_431a6f11acfd2795b17c652fbb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_048963c43c534478290408bdd7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_16379405298dc2b312ff456fc8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4136974e8f1832f03df27057a7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a638be5c4d5e8551f7be91dd8b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_dc907429d63e2d860bb290124e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_486f56105b72ee019cd9634272"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f78a2014c70e4846df79f9e681"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6c9e7c1df0058db3cb6d9a6e96"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f6f9b9b3a51e0eee9b1bfa95b7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_446a8adf2a8c26e9cfe9c76c71"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_16996668b58a1136761abaec76"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5f24de2f7376d28d1fc003af7a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_78a501831da3b3bd09026f271e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ac1eb5a4f94d508dea52b687d6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_74d8579be62641f08e056311c3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b1e1160d30d108c1a34d3b2405"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fa93bd2f49066a1fd0947cf41c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5d20420ec35d6b20c195ac04be"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fcfea829364f765a3256596431"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_73d4a08358acbc3f18bb8cf6c2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_59948ea3c04951efe8fc1295b8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8e2a6f99b1b4a71cb55d58a543"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f25add443b218167cea96700df"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3f72afbb4b77f17ce9dcf87bc2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e5210a7081bc1ea3bf1aad779a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_76a097527742676669dc19fa43"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_77ca2f920c9c3fce2e135bd3f3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4ed307f7eb8b93597310359a5c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d625e8286c577c2f15391c3a38"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8721a253d2babe86ca2904c514"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0b12854b347864adb78bdda6f9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c340cb0653d553203a37f402e4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_73168664b6ffced71ffa731981"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_59a4b45ae83418ceef477ef459"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c684177471f5d1a9a3051f21bf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5ad3e66a90d721ac387a7da5ca"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c48d5589256ff128b0965ab9e7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c62bb260910d202548e36d7827"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6da1247dee5e3bfa4cfd4d11ed"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a2439761a3dbd16c5944743690"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a75ab085a0a948e113e120c468"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b7709c3c7792047a57c4e3c090"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_dba4c943614d8fa262ca2f39bf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_be5e4a65d5e061fa3e40dae6df"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_88e90b94233cbe8563a4bbfe45"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_872f735f983a70558c79c78ab7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_346cb35ed758bd44e1e6e7405e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_31bc9b6754310f914c30e074d0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ef2bf686464a74e9d759630b02"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bf6998abfbf0786aeeb870756f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0debc118df807b42cb4b274ff8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bfe40c4a4b25d4d68d53879f30"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8a1696a130d26efe72b215a1a7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b8212e8152d5b38c1d5d284fc9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3881ce57f0bb88894ea33b77b1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4eee6dbdf00be2aec7c6cdbcb3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5914d9e328ba4a3dd4f3bae848"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c8788e8f074fc4f8e9efd08af7"`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_81ca312b01575e14d13e28f256"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_8cbc6084fd3780e093aee40fcd"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_b93a4d4f423a870c66bb274321"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_de427c456cec40f017fd03004e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a5e2e10ffdbe6554e7836942c9"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_b1859aee852d872786f8872913"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0831338975d0c211caf342a428"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a55e1966156247799ee04bc52d"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_9af0aee90add8871f899c54cdb"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_1ab3e8dfdea3e8638b88dedecb"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f54dade267076d6b59bfb082e4"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_5ac01d0fb637ffdb3e3528d823"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_12e247b8a7c1d8305d1785d232"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_bf3054e702c126d476b8e72114"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_11e6b2bb8c9ad9b53f1771b32f"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c6cc33b56aee4921837cae88c2"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_21fce266cad6ff06184c5c7a7e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0714b42837dab6557368d578f7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f142ebd762f91b0e37422b88f2"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a33b11e993ec36885a58b6bc4e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c4bd9f02d71257f1484b67a54e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_b54956252bdddb3b09afdffb71"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_79cd42a93b6c09079a81f7d546"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_ba281ef979d269deb37405d32f"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_94b4a562692df37c301c7c3ce4"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_33c40a22a3479952fd7b065d84"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_11b8a88137d53205d4ab0ce9f1"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_3e265f0f13bccc1e84bc12b032"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c567c8ca60f506476f53a214fe"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_2127814f294069810c79cd9fe3"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_203506254182c473706c6da9fe"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_959a92aaa2f201a29d483ef050"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_b32140f985df612c1041922245"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_28396590e7b47726ae3dab686b"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_5f7e1851040e357799dd70f08e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_4327bebb1756a47fb13e483937"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_90b51175aba0fdbea2bc90f8f0"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a052c9c07bab4a390e7d28e06e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_519495c282f6e1370d3f8a2a29"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_141ce3c5ebfbde854e13211a0a"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_4e07fa6080d850a6c80780cfe9"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0d67d7508c019c6805e012c2f7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_1d6e7e00a4cae67fa18d7cbaab"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_22fdaf1e3a0a2c667c48f70627"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a9dd6fa8caf7db343b88195045"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_bf089057eb5e175a81b0377aac"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_32f58692b47923c5804a3ecf22"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c66316dc679b3011f2b250382d"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_2452b89c33dfc11d8fc9b9c440"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0e1392b0598f6389490d793abd"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_bbcacbfa348b1fc538f01e6b66"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_8ed1e35659f573976a5397f3da"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_73f773fbdca17068c24f870276"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_3a64fb2d1eb5c63804b939aeca"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_ca91982e92f79e0c981bd5fe27"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_8e66ce3ff66e388ca968395763"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_fb4e98e902e768bf4fdf0c49ff"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_78d98ab5c68ba41213501be2d4"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_13c66c8bca224ec7c2e6ffd864"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a9a2908020b1767564b6a78d9a"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_5dc1b3da4be5fe7f815f9ba156"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_b25afc83844975821e0e9f2fdb"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a21a2d3d1e84b937d599c7d5fe"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_2aee6b6a8592a1a69231b15c6b"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_28d3bb7263c56e13bf6cfda47b"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_242d9caa6186fc57dc90568293"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_1b2504800444199091a6553972"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c65d276425d0a8b7a91110e227"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_12ba4ee96868d3882d74c679da"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_27cccbf28af82e5d9ca52f6085"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_9ed21a8e8eff369aa608d5574c"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_11f049bbd4ac894448117dd001"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a2dfbf8d95375431f305b59a4e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_5e701087094498974afccde201"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_970b1ae78710ad4d95aa2798e8"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_27fc752cd54b8486ec02675958"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_2711382b2b45a8c943d1dc31fe"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_90705d4566bae65bb5befaaaac"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_552977337194e4dbaf6b3cc3bf"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_3f72261721701273816bd1b152"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0c1e05810048bd5d11e6e39a33"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c73387e6aa473e72577c96ecea"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_821087aa8afc388328b95bfa11"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_33bae86c9bac01d8cce859c170"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_63e069972710384ecd945978f7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_98208dcaa6e6413cfa0deadbc7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a1017bf40963a524cb2e02a009"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e83c7c4e55a2fa40c1d84fe9fa"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_deda08ade143363a67919a0d5e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_8088d08e1abd7b04ba347e13db"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_11d2cd28cf972c2f65087445ce"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_7750da902ba8e979cdc9ca98d4"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_d136d65ced916e948e3a54d76b"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_da9f3c3b901d27292c6ed50946"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_ec0521d856e9f098972fbcac98"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_471c01b61a95e5cfe5ade5ce04"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_97d6eb3753fca0081089cdce12"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_b5a8a793a6537d02bb5808f70f"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_67485f65de4a8faef1604369b5"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_65e1acc6609b7c6b7586c351cd"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_6bd267593c2207dd662b6a32a7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_77ed9c9dbd08d189e33677307d"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_4b9ae5ce06978868e48387ac7b"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_61d29e73fae866ba41334f33d4"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_7a7c54f783e0cd770bc6f7b299"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c51ab71492dcd76944c5ec73a7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_cbbc2e3a57153aa3e42d4d900f"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_cdcbc00ea93b4ddf7f3b2970eb"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_da8488b77cdecfdf3f97011639"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_40f13efabc946f616f07d0529b"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_80b372399b3feae59d3a66c68c"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a5d62882c48f7d66734831cbc2"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_1c8db7816e3a818e972d336af0"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_448e6275147d5132ae627ab7a4"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e083f001940332441868bfe1d6"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_497b3dfe81301269dc905e9f7b"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c9ae293d7d262c2fe4c8f09d45"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_46f8b9b469ffdeb2b9dd20b209"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_01e818639cb76de8718be81466"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_5dc12dbf50e8598b9203e4f433"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_4bf1a1ed79d3dd46f9a584401b"`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c8788e8f074fc4f8e9efd08af7" ON "WorkspaceNotificationLog" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5914d9e328ba4a3dd4f3bae848" ON "WorkspaceNotificationLog" ("incidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4eee6dbdf00be2aec7c6cdbcb3" ON "WorkspaceNotificationLog" ("alertEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3881ce57f0bb88894ea33b77b1" ON "WorkspaceNotificationLog" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b8212e8152d5b38c1d5d284fc9" ON "WorkspaceNotificationLog" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8a1696a130d26efe72b215a1a7" ON "WorkspaceNotificationLog" ("onCallDutyPolicyEscalationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bfe40c4a4b25d4d68d53879f30" ON "WorkspaceNotificationLog" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0debc118df807b42cb4b274ff8" ON "WorkspaceNotificationLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bf6998abfbf0786aeeb870756f" ON "WorkspaceNotificationLog" ("statusPageAnnouncementId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ef2bf686464a74e9d759630b02" ON "WorkspaceNotificationLog" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_31bc9b6754310f914c30e074d0" ON "WorkspaceNotificationLog" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_346cb35ed758bd44e1e6e7405e" ON "WorkspaceNotificationLog" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_872f735f983a70558c79c78ab7" ON "WorkspaceNotificationLog" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_88e90b94233cbe8563a4bbfe45" ON "WorkspaceNotificationLog" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_be5e4a65d5e061fa3e40dae6df" ON "PushNotificationLog" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_dba4c943614d8fa262ca2f39bf" ON "PushNotificationLog" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b7709c3c7792047a57c4e3c090" ON "PushNotificationLog" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a75ab085a0a948e113e120c468" ON "PushNotificationLog" ("onCallDutyPolicyEscalationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a2439761a3dbd16c5944743690" ON "PushNotificationLog" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6da1247dee5e3bfa4cfd4d11ed" ON "PushNotificationLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c62bb260910d202548e36d7827" ON "PushNotificationLog" ("statusPageAnnouncementId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c48d5589256ff128b0965ab9e7" ON "PushNotificationLog" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5ad3e66a90d721ac387a7da5ca" ON "PushNotificationLog" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c684177471f5d1a9a3051f21bf" ON "PushNotificationLog" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_59a4b45ae83418ceef477ef459" ON "PushNotificationLog" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_73168664b6ffced71ffa731981" ON "PushNotificationLog" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c340cb0653d553203a37f402e4" ON "WebhookLog" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0b12854b347864adb78bdda6f9" ON "WebhookLog" ("onCallDutyPolicyEscalationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8721a253d2babe86ca2904c514" ON "WebhookLog" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d625e8286c577c2f15391c3a38" ON "WebhookLog" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4ed307f7eb8b93597310359a5c" ON "WebhookLog" ("statusPageAnnouncementId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_77ca2f920c9c3fce2e135bd3f3" ON "WebhookLog" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_76a097527742676669dc19fa43" ON "WebhookLog" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e5210a7081bc1ea3bf1aad779a" ON "WebhookLog" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3f72afbb4b77f17ce9dcf87bc2" ON "WebhookLog" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f25add443b218167cea96700df" ON "WebhookLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8e2a6f99b1b4a71cb55d58a543" ON "WebhookLog" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_59948ea3c04951efe8fc1295b8" ON "TelegramLog" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_73d4a08358acbc3f18bb8cf6c2" ON "TelegramLog" ("onCallDutyPolicyEscalationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fcfea829364f765a3256596431" ON "TelegramLog" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5d20420ec35d6b20c195ac04be" ON "TelegramLog" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fa93bd2f49066a1fd0947cf41c" ON "TelegramLog" ("statusPageAnnouncementId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b1e1160d30d108c1a34d3b2405" ON "TelegramLog" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_74d8579be62641f08e056311c3" ON "TelegramLog" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ac1eb5a4f94d508dea52b687d6" ON "TelegramLog" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_78a501831da3b3bd09026f271e" ON "TelegramLog" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5f24de2f7376d28d1fc003af7a" ON "TelegramLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_16996668b58a1136761abaec76" ON "TelegramLog" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_446a8adf2a8c26e9cfe9c76c71" ON "TelegramLog" ("telegramCostInUSDCents") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f6f9b9b3a51e0eee9b1bfa95b7" ON "WhatsAppLog" ("userOnCallLogTimelineId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6c9e7c1df0058db3cb6d9a6e96" ON "WhatsAppLog" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f78a2014c70e4846df79f9e681" ON "WhatsAppLog" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_486f56105b72ee019cd9634272" ON "WhatsAppLog" ("onCallDutyPolicyEscalationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_dc907429d63e2d860bb290124e" ON "WhatsAppLog" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a638be5c4d5e8551f7be91dd8b" ON "WhatsAppLog" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4136974e8f1832f03df27057a7" ON "WhatsAppLog" ("statusPageAnnouncementId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_16379405298dc2b312ff456fc8" ON "WhatsAppLog" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_048963c43c534478290408bdd7" ON "WhatsAppLog" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_431a6f11acfd2795b17c652fbb" ON "WhatsAppLog" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_020a8349a02b6cfc79129a8deb" ON "WhatsAppLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2f4c03d17243b8b3ddae2677ae" ON "WhatsAppLog" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_20e246495b31ec9720529ec13a" ON "WhatsAppLog" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_98e71cf97956e7938195be8451" ON "WhatsAppLog" ("whatsAppCostInUSDCents") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f9cf8acb2f63698431f4f18f48" ON "WhatsAppLog" ("fromNumber") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_77bd357cbaad40a136a36f5f1e" ON "SmsLog" ("userOnCallLogTimelineId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0df98915051e60a98a99db94de" ON "SmsLog" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ea4117e6437e6ea9a742dd978b" ON "SmsLog" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_45577c7db6091e91e99d492854" ON "SmsLog" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_31ebe9573e70ab953299403142" ON "SmsLog" ("onCallDutyPolicyEscalationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e40b9d395423a1f4426cf43bd8" ON "SmsLog" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a2d58057bf9933c84b4fb0bafd" ON "SmsLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_42ee5d4d59b6d029610c45b375" ON "SmsLog" ("statusPageAnnouncementId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_515845fba2e880ab364efc3f41" ON "SmsLog" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_77668eecd28b8adb9bdef350b3" ON "SmsLog" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9ba525289a633e16eacc9252ba" ON "SmsLog" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4ac2d86e7aa70bc0f7e56c29e8" ON "SmsLog" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_68d0fe13df157c0a93d1ff6fa1" ON "SmsLog" ("fromNumber") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a30bbda7f5480e498ebc609663" ON "SmsLog" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_51bdfa7eca53b8fbd7e1de3557" ON "EmailLog" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e394d08e87fb40b3a5d0b91250" ON "EmailLog" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_556a159f8352d88297a8d3e951" ON "EmailLog" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d1fb84d0e16365609457eb1c7b" ON "EmailLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e8c3faceca2821e87fcccd43d2" ON "EmailLog" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b7304fe2449af401fb07cc8b1c" ON "EmailLog" ("onCallDutyPolicyEscalationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8f7cfcce7b39d0f82f6464eb4a" ON "EmailLog" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b9230ffb158999e3dc8809f522" ON "EmailLog" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_41488030fe07b21423bf85c905" ON "EmailLog" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_958516eeac015e262300985222" ON "EmailLog" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a1b7625a277725b4dde4e6914b" ON "EmailLog" ("statusPageAnnouncementId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_046364c162885b6ac65d5dd367" ON "EmailLog" ("projectSmtpConfigId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c4d606cbaafbdbbf5130c97058" ON "EmailLog" ("fromEmail") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7b72c5131b3dd1f3edf201a561" ON "EmailLog" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_30706ded4048de3ce84e66b536" ON "CallLog" ("userOnCallLogTimelineId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_dae47ce94b4f0bd1e27f9c5b34" ON "CallLog" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_05936c8c2d09e1d8b9e0ae4401" ON "CallLog" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_cd59580cf3a63b448174a1137d" ON "CallLog" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_80d91b1551ba233574c0bcb622" ON "CallLog" ("onCallDutyPolicyEscalationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6946bee33de8b45b86ebb0012e" ON "CallLog" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_47f0ed650c5e09da943caea60c" ON "CallLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c97514eeb34172cce672ebc4b4" ON "CallLog" ("statusPageAnnouncementId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_52a2817222b04d171238c8d26f" ON "CallLog" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9b351b484c705ed28ff70c63da" ON "CallLog" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_cbcb36c6bf371312ed3b4480d7" ON "CallLog" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a3c1be70374eb2d7bd4197b4e5" ON "CallLog" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_af110ffcec14a2770dada25c92" ON "CallLog" ("fromNumber") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5648767682195afaeb09098a21" ON "CallLog" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5698ca2daa7c8900c6b2504ee4" ON "UserOnCallLogTimeline" ("userMattermostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_89ba6c7d5c32a8bf1f1c8ade98" ON "UserOnCallLogTimeline" ("customNotificationChannelId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a7206c19df5cdfe02cf3215a64" ON "UserOnCallLogTimeline" ("userMicrosoftTeamsId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d51ef7b2a8b813d37e94890ff7" ON "UserOnCallLogTimeline" ("userSlackId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_de891557845d64087311a45478" ON "UserOnCallLogTimeline" ("userWebhookId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a61a74c006b54967cdba5e4f28" ON "UserOnCallLogTimeline" ("userTelegramId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_472e0b233594872d0e08b33c66" ON "UserOnCallLogTimeline" ("triggeredByIncidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2c98f4eeddf1d00ec073b49352" ON "UserOnCallLogTimeline" ("triggeredByAlertEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0a67c82e4e093ae5c89d2d76bd" ON "UserOnCallLogTimeline" ("userWhatsAppId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d3e187a7828a990cdf6429a692" ON "UserOnCallLogTimeline" ("userPushId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_42d9916277fcbefa0cdd3904c6" ON "UserOnCallLogTimeline" ("triggeredByAlertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_815c728d905c44bc440ec91308" ON "UserOnCallLogTimeline" ("userEmailId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_12ef8407b6359205df8339f849" ON "UserOnCallLogTimeline" ("userSmsId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d5c3df01bbb2a9ce168b36b523" ON "UserOnCallLogTimeline" ("userCallId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6491952f9d8066aa5cfff92cd8" ON "UserOnCallLogTimeline" ("onCallDutyPolicyExecutionLogId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_58a44736718a5ec4fe41526289" ON "UserOnCallLogTimeline" ("triggeredByIncidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_79580470f34858375cae5d353a" ON "UserOnCallLogTimeline" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_587fec46a331e53d72bb6c72fd" ON "UserOnCallLog" ("triggeredByIncidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_114aa962f2bc3c6736a1469df3" ON "UserOnCallLog" ("triggeredByAlertEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0ee3711cdc64957845d9d028c3" ON "UserOnCallLog" ("triggeredByAlertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_eeb0dd05d1dec542c3de5fb507" ON "UserOnCallLog" ("triggeredByIncidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_317bff3be6e5b028f44f405f49" ON "OnCallDutyPolicyExecutionLogTimeline" ("triggeredByIncidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1fda33fffd89b95dafa537f3be" ON "OnCallDutyPolicyExecutionLogTimeline" ("triggeredByAlertEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_30358ab25e4c6c9ad72e74f201" ON "OnCallDutyPolicyExecutionLogTimeline" ("triggeredByAlertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_872c2f6a9739bab1b57b6d51ea" ON "OnCallDutyPolicyExecutionLogTimeline" ("onCallDutyPolicyExecutionLogId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_90119ec7f77fa2efd82261e044" ON "OnCallDutyPolicyExecutionLogTimeline" ("triggeredByIncidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_591b7ed73c964e105bfecc6fd6" ON "OnCallDutyPolicyExecutionLogTimeline" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b495684ae5b9c2a5b8dba6c1d4" ON "OnCallDutyPolicyExecutionLog" ("triggeredByAlertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a230899d6c2b16621954c46fb1" ON "OnCallDutyPolicyExecutionLog" ("triggeredByIncidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bfa9ab686cd4c179d77e4ff7f6" ON "OnCallDutyPolicyExecutionLog" ("triggeredByIncidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_71a74e4141a9de6626e3710f2d" ON "OnCallDutyPolicyExecutionLog" ("triggeredByAlertEpisodeId") `,
    );
  }
}
