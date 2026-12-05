import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * A COLUMN THAT SAYS WHO DID SOMETHING KEEPS NO KEY TO THE PERSON'S ACCOUNT
 * (#12212).
 *
 * 683 relations on 580 tables record who did something to a record: every
 * `<act>ByUserId` (UserAttribution: who created, archived, acknowledged,
 * approved, triggered it...), the author of each of the 27 feeds' items
 * (`userId`), and the person and the assignee of an exception's activity
 * (TelemetryExceptionActivity). Each had a foreign key to "User", and none
 * an index, so deleting an account ran each key's own statement - clear the
 * column (ON DELETE SET NULL) where it names the person - as a read of its
 * whole table, inside the one DELETE: every feed, timeline, log and note in
 * the database, the largest tables there are, read from end to end. On 10
 * million feed and timeline rows (5.5 GB) one deletion took 3.1 to 4.2
 * seconds and read 667 tables; OneUptime Cloud measured 12 seconds a person
 * with more keys (1809180800000-RemoveSampleProject); past the app's 30
 * second statement timeout, deleting an account fails. With the keys gone
 * it takes 15 ms and reads no table that holds a row.
 *
 * And what the keys did was wrong for these columns. Emptied, the column
 * said nobody did it - which reads as OneUptime having done it
 * (UserAttribution) - in projects the person had left before their account
 * could go (UserService.onBeforeDelete): their state changes and notes
 * stopped counting as a person's work, the stores they added read as added
 * by Data Observability. Two keys deleted outright: the exceptions a person
 * had marked resolved or archived went with their account. Now the record
 * keeps naming the person, as `lastModifiedByUserId`, which never had a
 * key, does: the relation finds no user, and what acts as the person reads
 * their account and their membership again, as it does for someone who
 * left. The models give these relations createForeignKeyConstraints: false,
 * and KeysToUser.test.ts holds every model to it.
 *
 * Generated with npm run generate-postgres-migration, as one DROP
 * CONSTRAINT per key, and gathered into one ALTER TABLE per table. Dropping
 * a key drops its triggers on the table it references, so each statement
 * takes ACCESS EXCLUSIVE on its own table and on "User", and scans nothing:
 * 580 statements took 3.5 seconds in all, none over 18 ms, on the database
 * above. In one transaction they would hold every one of those tables,
 * "User" among them, until the last was altered. So it runs outside one
 * (transaction = false), a statement per table, and the runner bounds the
 * wait for each lock and tries again in the gaps (SchemaMigrationRunner).
 *
 * Not in a transaction, a stop part way leaves the tables before it altered,
 * and the runner starts it again from the top: it reads which of these keys
 * are still there first, so a table that has none left is passed by without
 * asking for its locks. A key is found by its table and its column - the
 * name it was made with need not be the one below - and IF EXISTS makes
 * each statement one a table can be given twice.
 *
 * TypeORM reverts a migration in a transaction whatever its `transaction`
 * says, so down() puts every key back in one, as generated - each after
 * clearing the column where it names an account deleted since.
 */

/*
 * Each table's columns that say who did something, by the name of its key
 * to "User" as the generator writes it.
 */
export const WHO_DID_IT_KEYS: {
  readonly [table: string]: { readonly [column: string]: string };
} = {
  AIAgent: { createdByUserId: "FK_083a49a5f23f71c4aa26a754a06" },
  AIAgentOwnerTeam: { createdByUserId: "FK_e3321a602f9d091a5e8c21dd581" },
  AIAgentOwnerUser: { createdByUserId: "FK_72cdcfce1cdb4ee65262dcbac69" },
  AIAgentTaskPullRequest: { createdByUserId: "FK_3e4f087b88bb1127540d01df8f6" },
  AIConversation: { createdByUserId: "FK_19e03fd4c8ae71e0a5c64a87013" },
  AIConversationMessage: { createdByUserId: "FK_bbb0e64455f8db0cf88a1a6e41c" },
  AIInsight: { createdByUserId: "FK_6b465218068f61f3ea86e2f6ab1" },
  AIPostmortemRule: { createdByUserId: "FK_49d37b628cc1eadc303bdad963e" },
  AIRun: { createdByUserId: "FK_81b7bd8f4b697f16ff85dbe0b19" },
  AIRunEvent: { createdByUserId: "FK_a11507527559882e51476fff1fe" },
  Alert: { createdByUserId: "FK_b15c80ee3b9d22bc675c6c5caf0" },
  AlertCustomField: { createdByUserId: "FK_19ea4088de9a1b73a50ea819c75" },
  AlertEpisode: { createdByUserId: "FK_58d264daa6693c3ee9e59a42953" },
  AlertEpisodeFeed: {
    createdByUserId: "FK_74e7ff46a5bbbecc1be93bc52a1",
    userId: "FK_0a2917a7fa5853a2174a19983a4",
  },
  AlertEpisodeInternalNote: {
    createdByUserId: "FK_eaf6c93cfac5dfa742337dfc8cc",
  },
  AlertEpisodeLabelRule: { createdByUserId: "FK_cfce6d114b405b2c0482506bd2c" },
  AlertEpisodeMember: {
    addedByUserId: "FK_231127e3cfd3caee50d5852e1be",
    createdByUserId: "FK_1756f31f87314129a7003d727e0",
  },
  AlertEpisodeOnCallRule: { createdByUserId: "FK_db42cdbbd0b63863491c4db2f81" },
  AlertEpisodeOnCallRuleOwningTeam: {
    createdByUserId: "FK_ee7750cb261b35d340db14067d7",
  },
  AlertEpisodeOwnerRule: { createdByUserId: "FK_5110729b8979b447d6ce46c19d5" },
  AlertEpisodeOwnerTeam: { createdByUserId: "FK_37cc09e358934c5be8ff7856615" },
  AlertEpisodeOwnerUser: { createdByUserId: "FK_093ca468ee1e7458065295f9432" },
  AlertEpisodePrivacyRule: {
    createdByUserId: "FK_03b9e9e18c8ad864583a7da40ff",
  },
  AlertEpisodeStateTimeline: {
    createdByUserId: "FK_7ba13caf6c7f089019b77e2e14b",
  },
  AlertFeed: {
    createdByUserId: "FK_2eda7dbbc78de28f653812b5e3d",
    userId: "FK_97b19fbc90b6105614cc0cba300",
  },
  AlertGroupingRule: { createdByUserId: "FK_c2e138d694dfff4e3e86e6cfc6b" },
  AlertIncidentRule: { createdByUserId: "FK_ce32de0d81181798fed4dd60a62" },
  AlertInternalNote: { createdByUserId: "FK_b1aa4299b8f1544197ac8b77c1a" },
  AlertLabelRule: { createdByUserId: "FK_bb6a1f91d50555fac166a65efe9" },
  AlertMeasurement: { createdByUserId: "FK_6e8dfe6c9bb387d5fbfc48d3b4c" },
  AlertNoteTemplate: { createdByUserId: "FK_d1be4ede264845aea13ed630d54" },
  AlertOnCallRule: { createdByUserId: "FK_7fd55b457fc60d29b3e8734090b" },
  AlertOnCallRuleOwningTeam: {
    createdByUserId: "FK_900df05930bba4acf901552d0e3",
  },
  AlertOwnerRule: { createdByUserId: "FK_10f38fe190e7612fe6f1f1ce722" },
  AlertOwnerTeam: { createdByUserId: "FK_19a1e046b8e057579ccbcbee35b" },
  AlertOwnerUser: { createdByUserId: "FK_f94f0f3993386069d0fb91b3f91" },
  AlertPrivacyRule: { createdByUserId: "FK_c3a5320711003dc5c33bdfbe6ca" },
  AlertReminderRule: { createdByUserId: "FK_0c72c230a632c0be1ebc0061f6c" },
  AlertSeverity: {
    archivedByUserId: "FK_68a480f89231ff24bc0dcd9fba9",
    createdByUserId: "FK_c9e714da15a75b6fdfdeaf1d0ec",
  },
  AlertState: {
    archivedByUserId: "FK_e9edde48db8cf3deae6ad952bd2",
    createdByUserId: "FK_fa9909aa59e53665dae7273462c",
  },
  AlertStateTimeline: { createdByUserId: "FK_e5c618f2c34dab1b89411cfd293" },
  AlertVideoCall: { createdByUserId: "FK_ec0091fc2ae879ef3d764c39098" },
  ApiKey: { createdByUserId: "FK_891c55549057af9a0c90c925ebb" },
  ApiKeyCustomRole: { createdByUserId: "FK_77f30d9e6c034c578bfe2dbd3c3" },
  ApiKeyPermission: { createdByUserId: "FK_dc8eb846ffbceafbc9c60bbfaa5" },
  AuditLogExport: { createdByUserId: "FK_8605312c6db19554061c152e790" },
  AutoRemediationRule: { createdByUserId: "FK_5b882b2356c3cca9f6386aadf63" },
  AutoRemediationSuggestion: {
    approvedByUserId: "FK_f3584bcd6dd1b1a9e772d4b1dbc",
    dismissedByUserId: "FK_1bba2d4805f5d8a7bbefb72f01d",
    firstApprovedByUserId: "FK_a9cc7b1abe27dd67f3e18a31919",
  },
  BackupRun: { createdByUserId: "FK_3c2679cbf8332c90fff2b406adb" },
  BackupSetting: { createdByUserId: "FK_b356022313362907a1efd8e1d62" },
  BillingInvoice: { createdByUserId: "FK_15b8130f5378f2079ed5b2fe7d1" },
  BillingPaymentMethod: { createdByUserId: "FK_55c3c9a9fc28000262b811cebc8" },
  CephCluster: {
    archivedByUserId: "FK_820e4a8bb82d829b2dd4780436e",
    createdByUserId: "FK_6ce38fbca245d24d9c9291bc0aa",
  },
  CephClusterFeed: {
    createdByUserId: "FK_3b2ba3ec99aad14b711401e55b2",
    userId: "FK_9f581fe818d55c8a618a6ff9222",
  },
  CephClusterLabelRule: { createdByUserId: "FK_2e7a1cac52b095d57cec0881ca5" },
  CephClusterOwnerRule: { createdByUserId: "FK_53b94ec0ab89b4d60e325cf07cb" },
  CephClusterOwnerTeam: { createdByUserId: "FK_7884ae0bd6a8c0275bc22dc6bde" },
  CephClusterOwnerUser: { createdByUserId: "FK_ecb1a61d6dabc7f348f9e15b82c" },
  CephResource: { createdByUserId: "FK_7efa5d5d3342549b926cb236524" },
  CloudAccount: { createdByUserId: "FK_9df77c35d0f9b17aff704990854" },
  CloudAccountFeed: {
    createdByUserId: "FK_a5315df7ba1d36178d78cf8fd3e",
    userId: "FK_5843a1bd734b45fb34c13f1d403",
  },
  CloudBudget: { createdByUserId: "FK_fa4499210261d53ea0e439db473" },
  CloudConnection: { createdByUserId: "FK_536b3a8bf7b6ec72c8976ee6eda" },
  CloudCostGroup: { createdByUserId: "FK_147ac2f492f8ad08ef1a6626cae" },
  CloudCostLineItem: { createdByUserId: "FK_13a8945677028685488fdcf3436" },
  CloudCostReport: {
    createdByUserId: "FK_d1e2620ab6a0eecd16dba6a9379",
    outsideRecipientsSetByUserId: "FK_6a0e4ca09ab74756e6ce0523a9a",
  },
  CloudCostView: { createdByUserId: "FK_b18cf811c23eea5f54a572fc3f6" },
  CloudOffHoursSchedule: { createdByUserId: "FK_92acd975584290f0e5a8598684e" },
  CloudRequiredTag: { createdByUserId: "FK_4023634e8c360c80859c41b8f42" },
  CloudResource: {
    archivedByUserId: "FK_a70f673d44b95123116d4d363f6",
    createdByUserId: "FK_71509884ac134b4a71a360de157",
  },
  CloudResourceFeed: {
    createdByUserId: "FK_18ce7be4e171964884f6ecb304d",
    userId: "FK_d975a5f7188a81b0744fdb3618d",
  },
  CloudResourceLabelRule: { createdByUserId: "FK_77b758257f62b14dd51060ed1d1" },
  CloudResourceOwnerRule: { createdByUserId: "FK_741cd41cd623757722046fd4794" },
  CloudResourceOwnerTeam: { createdByUserId: "FK_6758f45945d19ed51b1007a6a4b" },
  CloudResourceOwnerUser: { createdByUserId: "FK_6ff8050d1357261ae3a937e088c" },
  CloudSavingsAction: {
    approvedByUserId: "FK_69121645083933824d549b67429",
    dismissedByUserId: "FK_086de42ff13c5203969d96ae9bf",
    firstApprovedByUserId: "FK_f9bbbc80d40ba732e51c3133843",
    requestedByUserId: "FK_4daf6631c0c06a14b4bf763def4",
    undoneByUserId: "FK_7739249e96a2e60ac95a2c94b99",
  },
  CodeRepository: { createdByUserId: "FK_a870b71b99c87ea658c11421490" },
  CodeRepositoryConnection: {
    createdByUserId: "FK_5b6e8f9e1e9d7ba135521a61982",
  },
  CustomNotificationChannel: {
    createdByUserId: "FK_17be525e87e2a97f6967aab6443",
  },
  CustomRole: { createdByUserId: "FK_650f7ccb2455ce754df5ee134a8" },
  CustomRolePermission: { createdByUserId: "FK_99a6e61602eeef45460f23bea91" },
  Dashboard: {
    archivedByUserId: "FK_a1238cc4415cdf9b099a755fac2",
    createdByUserId: "FK_501b2bb8e0cb03f309211cbfa5f",
  },
  DashboardDomain: { createdByUserId: "FK_de80950ba9f0d034f5c47940b3c" },
  DashboardLabelRule: { createdByUserId: "FK_1075c742fa21007a25047f5c7d2" },
  DashboardOIDC: { createdByUserId: "FK_f2c9adbe7a04cdb13613259b412" },
  DashboardOwnerRule: { createdByUserId: "FK_e5fdc2ca4c8c58a6485c6cef792" },
  DashboardOwnerTeam: { createdByUserId: "FK_04b6ec69101372e104d920baeef" },
  DashboardOwnerUser: { createdByUserId: "FK_41b50e7dfa7c5c243d882361619" },
  DashboardPlaylist: { createdByUserId: "FK_7f81ce2894c92eae1fe146460b4" },
  DashboardPrivateUser: { createdByUserId: "FK_f34d24e39213872776dbe7916ea" },
  DashboardSSO: { createdByUserId: "FK_8139301691cb8ca817f0b506b98" },
  DataAlert: { createdByUserId: "FK_3255de4d4d84d9095451c956be9" },
  DataAsset: { createdByUserId: "FK_afa4c4991a6772e0cf53a1cb6fd" },
  DataAssetFeed: {
    createdByUserId: "FK_1ab81545fb57ef4353c042fca8c",
    userId: "FK_05c1e1c0d8fc1a7862a1d03eeea",
  },
  DataAssetLabelRule: { createdByUserId: "FK_a4ce1e229b3df75143e0e279ec2" },
  DataAssetLineage: { createdByUserId: "FK_dee5c60215a6f573e59f42354a5" },
  DataAssetOwnerRule: { createdByUserId: "FK_f802c65dda63d8dcd308a764ee5" },
  DataAssetOwnerTeam: { createdByUserId: "FK_b416937baf4b7332b8b77d4c449" },
  DataAssetOwnerUser: { createdByUserId: "FK_b2ed9bb54014a45e9ba2f594f4f" },
  DataAssetUsage: { createdByUserId: "FK_a8923111a12effdf15826151634" },
  DataBiConnection: { createdByUserId: "FK_74662cafe019c91c91cda94ecc3" },
  DataCheck: { createdByUserId: "FK_620559d3f5b789ad726b3c3595f" },
  DataDashboard: { createdByUserId: "FK_a67ddebdef510ab8d3a9aa9b586" },
  DataIssueReport: { createdByUserId: "FK_dc01cba2627a1134fd31d28dd44" },
  DataMigrations: { createdByUserId: "FK_1619179d46a4411e1bb4af5d342" },
  DataPipeline: { createdByUserId: "FK_6846902dacb9f0e17e0fbd46913" },
  DataPipelineOwnerRule: { createdByUserId: "FK_056cb2f58126de03c450ff4cc00" },
  DataPipelineOwnerTeam: { createdByUserId: "FK_f056303eb1d2dce3b72a0a3b16b" },
  DataPipelineOwnerUser: { createdByUserId: "FK_af80b0d5cbaa1d29890effd9e0c" },
  DataPipelineRun: { createdByUserId: "FK_65cd607513e36af50ab05e3a910" },
  DataProduct: { createdByUserId: "FK_2e36baffa9c9d17f18b79d4cd22" },
  DataReconciliation: { createdByUserId: "FK_b9c7db65fb2d4762e85f6156cb1" },
  DataSecurityAiProposal: {
    approvedByUserId: "FK_8fd9cc20bc5c9d4c857d5eaa155",
    dismissedByUserId: "FK_0f014d69bebaef26b53a2cad674",
    firstApprovedByUserId: "FK_dd0f5a1b967da6e9b88b9ce3aea",
    undoneByUserId: "FK_4d41037322c5f8c54723190ff56",
  },
  DataSecurityCheckSetting: {
    createdByUserId: "FK_545d6963f7c6c7e729c4098fd9e",
  },
  DataSecurityComplianceSetting: {
    createdByUserId: "FK_859e4b0e32211d22dcaca67346e",
    turnedOffByUserId: "FK_71bfa8bb0d9ac1d8d57f7cf4bb2",
  },
  DataSecurityCustomDataType: {
    createdByUserId: "FK_c9e64029168229d6741667b3f2f",
  },
  DataSecurityIssue: { acceptedByUserId: "FK_050ca7360f898a939c1de2b4aec" },
  DataSecurityIssueFeed: {
    createdByUserId: "FK_32e7fc2da5cc4b44a9cb3c35ae4",
    userId: "FK_bb51cbbb9a54117f794ea04609d",
  },
  DataSecurityIssueGroup: {
    fixRequestedByUserId: "FK_fa3e09a2df285253a9c5a11bedf",
  },
  DataSecurityIssuePullRequest: {
    createdByUserId: "FK_e57a01b2accfe92e586c03bf402",
  },
  DataSecurityResidencyRule: {
    createdByUserId: "FK_95b0f991206a622cd5d0cd30e70",
  },
  DataSecuritySetting: { createdByUserId: "FK_d68864559a848aef0985ed89537" },
  DataSource: { createdByUserId: "FK_38843f53e5ca0ce0bf4de525d6f" },
  DataStore: { createdByUserId: "FK_468df3ec3887a1e227728bbd186" },
  DataStoreFeed: {
    createdByUserId: "FK_c0d7df6d0e52ebbe7e0f4113862",
    userId: "FK_98aa54e732a07025069988bdf3a",
  },
  DataStoreLabelRule: { createdByUserId: "FK_3410db59cd4bced80d461fc347e" },
  DataStoreOwnerRule: { createdByUserId: "FK_d4841c015aede1f30b35cb6954a" },
  DataStoreOwnerTeam: { createdByUserId: "FK_0d8439788c23a8e6a690d1b7d0a" },
  DataStoreOwnerUser: { createdByUserId: "FK_a46aab7814032fdf1aa68e5b414" },
  DataWarehouseJob: { createdByUserId: "FK_6be63828134f7e2d3a7e11cb465" },
  DatabaseServer: {
    archivedByUserId: "FK_9570842e7f33469d6fdb54accab",
    createdByUserId: "FK_b73d1498c30b7ca7a161949e593",
  },
  DatabaseServerEndpoint: { createdByUserId: "FK_c3614c80541a406a86fe1ace810" },
  DatabaseServerFeed: {
    createdByUserId: "FK_8aabfa28eb7310bcfdf2beb2a45",
    userId: "FK_c47c87625b82632f90a424e790d",
  },
  DatabaseServerLabelRule: {
    createdByUserId: "FK_0bc35577caabd3a897e51553024",
  },
  DatabaseServerOwnerRule: {
    createdByUserId: "FK_8cdc61d93bb119d9e18df3fa441",
  },
  DatabaseServerOwnerTeam: {
    createdByUserId: "FK_9ad1d47464baccc88104ccd5f72",
  },
  DatabaseServerOwnerUser: {
    createdByUserId: "FK_e6a4ca53c766bfab1109f3c5036",
  },
  DeletedProject: {
    projectCreatedByUserId: "FK_084492367421031e80cd0fdbf1e",
    projectDeletedByUserId: "FK_bb76f7ebe3ee418ffd79346f203",
  },
  DetectionRule: { createdByUserId: "FK_81bc91fe3e02553aad48fc2785f" },
  DetectionRuleException: { createdByUserId: "FK_f1234b2871ae0f3faa31cce001c" },
  DeviceManagementConnection: {
    createdByUserId: "FK_9a46f897d4355933e21e94ec3cf",
  },
  DockerHost: {
    archivedByUserId: "FK_c798bcf4ecc488fffbff2532554",
    createdByUserId: "FK_a9466fa226aeffe460e9134655a",
  },
  DockerHostFeed: {
    createdByUserId: "FK_a4d75a8fbef8c50364b914fc877",
    userId: "FK_cfbff3fb7cfbbbfb196ece6615d",
  },
  DockerHostLabelRule: { createdByUserId: "FK_a886855f09a236ddbf86d806320" },
  DockerHostOwnerRule: { createdByUserId: "FK_d2e6c043c4833fa3f42e46142ab" },
  DockerHostOwnerTeam: { createdByUserId: "FK_5071986b436142416ba3123dd3c" },
  DockerHostOwnerUser: { createdByUserId: "FK_62a4b021f9a6282b95f4a6065a0" },
  DockerResource: { createdByUserId: "FK_a9223bb731acb6a93f503978184" },
  DockerSwarmCluster: {
    archivedByUserId: "FK_287be1bac3e53f2c0057bf8dc5b",
    createdByUserId: "FK_8b49a7928b1e024a95b5d867f2d",
  },
  DockerSwarmClusterFeed: {
    createdByUserId: "FK_37e0ffe26f5feb8848f28ffd553",
    userId: "FK_f14509264eee72155c3e9c6fb09",
  },
  DockerSwarmClusterLabelRule: {
    createdByUserId: "FK_2bd80c032859ea0647c9765b04d",
  },
  DockerSwarmClusterOwnerRule: {
    createdByUserId: "FK_25ca09d7c8f677e1e2e13643cea",
  },
  DockerSwarmClusterOwnerTeam: {
    createdByUserId: "FK_505c1de8cb3863f2d8e49986349",
  },
  DockerSwarmClusterOwnerUser: {
    createdByUserId: "FK_da5d8aba1298eb2ae1df3c89744",
  },
  DockerSwarmResource: { createdByUserId: "FK_3c1e1d255dbe7567ab54443e004" },
  Domain: { createdByUserId: "FK_12e6ebc5c806263d562045e9282" },
  ExceptionSavedView: { createdByUserId: "FK_adacd9206f894f9b2973073d90a" },
  ExternalMcpServer: { createdByUserId: "FK_3dc281ea60d292b4d5d4c0ad260" },
  ExternalMcpToolReadOnlyMark: {
    createdByUserId: "FK_85fa44b59bdbb597fac77c91ba9",
  },
  Form: { createdByUserId: "FK_4415a95efb3ac8e88da34970871" },
  FormDomain: { createdByUserId: "FK_e4521b8353105a19092ac740cb7" },
  FormOIDC: { createdByUserId: "FK_16a5fcd3f1c71df57314b952e42" },
  FormPrivateUser: { createdByUserId: "FK_634e3453555d4f94dd92fa238a5" },
  FormSSO: { createdByUserId: "FK_0080e4de14815c2f651e283979c" },
  FormSubmissionMessage: { createdByUserId: "FK_127c05136e36524ff9a6a6802cc" },
  GlobalOIDC: { createdByUserId: "FK_b04eac8e1886aefae5e2b16cddc" },
  GlobalOIDCProject: { createdByUserId: "FK_63f1d796f2f259be00f402e936c" },
  GlobalSSO: { createdByUserId: "FK_1003cf4114a89a4ff7ec16e7406" },
  GlobalSSOProject: { createdByUserId: "FK_91f47fc5d7c0f09bec7c9dd3e86" },
  Host: {
    archivedByUserId: "FK_9955d46d73b0a64abaaa23f2a20",
    createdByUserId: "FK_d49356815c565cb9d8daddbb673",
  },
  HostCollectorConfig: { createdByUserId: "FK_ce51db7b020916032c2bcc9af14" },
  HostCollectorConfigVersion: {
    createdByUserId: "FK_301a7e4cd6a6310088756217b36",
  },
  HostFeed: {
    createdByUserId: "FK_c67196812f0ffea5b57e9ec78a6",
    userId: "FK_907ed38febab6d3721102397021",
  },
  HostLabelRule: { createdByUserId: "FK_0fed764ec045ad3bfccbb070ef3" },
  HostLogSession: { createdByUserId: "FK_614e4398f13bfc41854e0e21de0" },
  HostOwnerRule: { createdByUserId: "FK_14b9d14ebf8f34cf419c394d283" },
  HostOwnerTeam: { createdByUserId: "FK_ee4a1b1c2c24c1b2e9a75aa16c9" },
  HostOwnerUser: { createdByUserId: "FK_77c8d3ccc2887cd21f6fee2e283" },
  Incident: { createdByUserId: "FK_9b101f023b5db6491203d5c9951" },
  IncidentAlert: { createdByUserId: "FK_ad078609e5bacad1f7861f92176" },
  IncidentCustomField: { createdByUserId: "FK_5c1c7369e696f580186a4ff12de" },
  IncidentEpisode: { createdByUserId: "FK_64397a5496adff80ede7524a2cf" },
  IncidentEpisodeFeed: {
    createdByUserId: "FK_072ae75f1f85fe819ebd79d2a9b",
    userId: "FK_869efffd9aecd83ed8f56ed02b0",
  },
  IncidentEpisodeInternalNote: {
    createdByUserId: "FK_7e701e0494450759129b06a57f8",
  },
  IncidentEpisodeLabelRule: {
    createdByUserId: "FK_6241e909357c13b9f4222f35824",
  },
  IncidentEpisodeMember: {
    addedByUserId: "FK_6ffe7f2c28a2207aca950a8abb1",
    createdByUserId: "FK_3e0abfe38b4ea500e53f504576e",
  },
  IncidentEpisodeOnCallRule: {
    createdByUserId: "FK_a375541150734ff9d20fdf8bd94",
  },
  IncidentEpisodeOnCallRuleOwningTeam: {
    createdByUserId: "FK_5cead0fe9807b028fa77ead3c82",
  },
  IncidentEpisodeOwnerRule: {
    createdByUserId: "FK_8bddfda1720fa1c8414564529ae",
  },
  IncidentEpisodeOwnerTeam: {
    createdByUserId: "FK_ae2c29b4881a5c69508a14083e2",
  },
  IncidentEpisodeOwnerUser: {
    createdByUserId: "FK_bc161f5c0ccba0ffd20eea0503d",
  },
  IncidentEpisodePrivacyRule: {
    createdByUserId: "FK_b9ec874395b9ba8b2ba16d73203",
  },
  IncidentEpisodePublicNote: {
    createdByUserId: "FK_7711bde5254d7c1021bbbb0f944",
  },
  IncidentEpisodeRoleMember: {
    createdByUserId: "FK_7a122bd7fa9d7b9c7ddd3aba72e",
  },
  IncidentEpisodeStateTimeline: {
    createdByUserId: "FK_483dc4c024b65d6b275d0cdf9e4",
  },
  IncidentFeed: {
    createdByUserId: "FK_4458fd00d52521ae4333e74ddbd",
    userId: "FK_010577090e59583da93c867f541",
  },
  IncidentGroupingRule: { createdByUserId: "FK_6ec3a9100f6af789dc869b18220" },
  IncidentInternalNote: { createdByUserId: "FK_c798e09321f06d8a180916d7a5e" },
  IncidentLabelRule: { createdByUserId: "FK_2219fd8e5e77e2cf8827a1525d6" },
  IncidentMeasurement: { createdByUserId: "FK_84efaebce32b0b58d41c2ff2f46" },
  IncidentMember: { createdByUserId: "FK_bbcd6caa5ecb3a2331e030f548c" },
  IncidentNoteTemplate: { createdByUserId: "FK_515b6970fdd528d4c9f85a5e9a4" },
  IncidentOnCallRule: { createdByUserId: "FK_25b13fbc8d2de7d884281035c73" },
  IncidentOnCallRuleOwningTeam: {
    createdByUserId: "FK_9e9d5ae2ce1b6c640287eda390f",
  },
  IncidentOwnerRule: { createdByUserId: "FK_1d9b96f50d19aef0dfd8ab1eeaa" },
  IncidentOwnerRuleOwningTeam: {
    createdByUserId: "FK_24adde66efd64a9845b693b327a",
  },
  IncidentOwnerTeam: { createdByUserId: "FK_278f483fc81c21b1bd1311ee289" },
  IncidentOwnerUser: { createdByUserId: "FK_52591665c92658ef82944d63d26" },
  IncidentPostmortemActionItem: {
    closedByUserId: "FK_d63e3f24d78c38ae3d4f0204394",
    createdByUserId: "FK_0828efb2d93e50cb42946c0b69b",
  },
  IncidentPostmortemComment: {
    createdByUserId: "FK_18d8ec24894bd5dc0c671a0acb2",
    resolvedByUserId: "FK_318351e5fd86fe9305aea1cb386",
  },
  IncidentPostmortemDocument: {
    lastEditedByUserId: "FK_234352fa9e8eee2244081f61a4f",
  },
  IncidentPostmortemStatus: {
    archivedByUserId: "FK_c29948ee8c827dee724d96d9945",
    createdByUserId: "FK_dae8760149d89c29881b0a5618e",
  },
  IncidentPostmortemTemplate: {
    createdByUserId: "FK_961ac93c4d7ea881170692333d0",
  },
  IncidentPostmortemVersion: {
    createdByUserId: "FK_86dff2db217c585944835653ff6",
  },
  IncidentPrivacyRule: { createdByUserId: "FK_a71a16eb749305c4aca3b9712cd" },
  IncidentPublicNote: { createdByUserId: "FK_691a99e582fcddcc892d8573afc" },
  IncidentReminderRule: { createdByUserId: "FK_7c3ec2e35e501188341feab0cd2" },
  IncidentRole: {
    archivedByUserId: "FK_8ca6cb493ab1babc8bb2e81fa6c",
    createdByUserId: "FK_03d983341743218aa455c9cb897",
  },
  IncidentSeverity: {
    archivedByUserId: "FK_1c523ebcb77b541cb035757081f",
    createdByUserId: "FK_2677e0a9dbf97ba0f4a7849eac6",
  },
  IncidentSla: { createdByUserId: "FK_9771f22534ed092c59f55198c5a" },
  IncidentSlaRule: { createdByUserId: "FK_26e788cca21b14940116395350f" },
  IncidentState: {
    archivedByUserId: "FK_138c8e28d687133cdfeda718728",
    createdByUserId: "FK_eb33bd015e0e57ee96b60f8d773",
  },
  IncidentStateTimeline: { createdByUserId: "FK_16d198b59f3416a8ddc630a90d2" },
  IncidentTemplate: { createdByUserId: "FK_b03e46665e4c075ed1398fcc409" },
  IncidentTemplateOwnerTeam: {
    createdByUserId: "FK_3e8a4bd1594da3438d8fb8a6687",
  },
  IncidentTemplateOwnerUser: {
    createdByUserId: "FK_a53f8aab99766a87c73c52b9037",
  },
  IncidentVideoCall: {
    createdByUserId: "FK_d1641931531aee0f177e5f847f0",
    rootCauseSuggestionReviewedByUserId: "FK_77c2a11e31a23826f7d1d65dd4c",
    transcriptAddedByUserId: "FK_a266b1ee7d197f69c0ff4b5d069",
  },
  IncomingCallLog: { answeredByUserId: "FK_fb2531b7d8c44e4cad026fb8662" },
  IncomingCallPolicy: { createdByUserId: "FK_fb8001e77d8907b8e089afa6193" },
  IncomingCallPolicyEscalationRule: {
    createdByUserId: "FK_c0726b90365656bd869ad821b3b",
  },
  IncomingCallPolicyLabelRule: {
    createdByUserId: "FK_94ffbff72f68b683f7bf5a79642",
  },
  IncomingCallPolicyOwnerRule: {
    createdByUserId: "FK_974496d0995af3111a7be0ae233",
  },
  IncomingCallPolicyOwnerTeam: {
    createdByUserId: "FK_9b52c626f1b32841ad7d2371bf8",
  },
  IncomingCallPolicyOwnerUser: {
    createdByUserId: "FK_ee7b5d75c6267e6e2fe7284378f",
  },
  IncomingRequestSecret: { createdByUserId: "FK_e3919663aa874d7ffb26aa05e5b" },
  InventoryItem: {
    archivedByUserId: "FK_8567c6339bf4889d00d121b3047",
    createdByUserId: "FK_56782122cd3d6c3571b6aecb630",
  },
  InventoryItemCustomField: {
    createdByUserId: "FK_8f121d4daca9d74f5f948511aef",
  },
  InventoryItemRelationship: {
    createdByUserId: "FK_66d2a100b0bb0d0fe4c76b415f1",
  },
  IoTDevice: { createdByUserId: "FK_ec5cccfbe638ca64f48e3a5d66d" },
  IoTDeviceCredential: { createdByUserId: "FK_2492befebdb67cb0d3da1f4c844" },
  IoTFleet: {
    archivedByUserId: "FK_45e3d6ac41181d4454a94fe865a",
    createdByUserId: "FK_eaa84aaaf581230844e06f94980",
  },
  IoTFleetLabelRule: { createdByUserId: "FK_137b309bb72f5c4c6664907fbb7" },
  IoTFleetOwnerRule: { createdByUserId: "FK_072a6a7b47d368fd6750bfdfed7" },
  IoTFleetOwnerTeam: { createdByUserId: "FK_e7249efffe6cddf7d5f4d324197" },
  IoTFleetOwnerUser: { createdByUserId: "FK_779bcae8cb2d6458cbc38c21eb7" },
  KubernetesCluster: {
    archivedByUserId: "FK_db7407d6c9ad5db6925987bf06a",
    createdByUserId: "FK_1bee392c44b1aebe754932133a8",
  },
  KubernetesClusterFeed: {
    createdByUserId: "FK_731db82fb2211587da1a5969ae1",
    userId: "FK_a8ee18623036d679ab65a063937",
  },
  KubernetesClusterLabelRule: {
    createdByUserId: "FK_6ab49a828e2202e5eb47b359236",
  },
  KubernetesClusterOwnerRule: {
    createdByUserId: "FK_39ec2004a9e7cbf6e90ec02694e",
  },
  KubernetesClusterOwnerTeam: {
    createdByUserId: "FK_ae592ae3b0955a7eaf2ce74cc9e",
  },
  KubernetesClusterOwnerUser: {
    createdByUserId: "FK_a0f521334eb132e3d85a44cbc57",
  },
  KubernetesContainer: { createdByUserId: "FK_d0f740eb8fc87c2426d78babf6b" },
  KubernetesResource: { createdByUserId: "FK_648fa46113b326f1a5b97f773fc" },
  Label: {
    archivedByUserId: "FK_68b07db354428cfb32485b5d57c",
    createdByUserId: "FK_84520cbda97d2a9cb9da7ccb18c",
  },
  LlmCostBudget: { createdByUserId: "FK_1b9d9408f33a0915ba0351d0040" },
  LlmModelPrice: { createdByUserId: "FK_0955d9d3b7b49d0dbeb2011610f" },
  LlmObservabilityConnection: {
    createdByUserId: "FK_968424aa474fb2de5b54f5e8979",
  },
  LlmProvider: { createdByUserId: "FK_6d1f986fccda177f98ec3549629" },
  LogDropFilter: { createdByUserId: "FK_b613c2da8abed05bb4d1a94a277" },
  LogPipeline: { createdByUserId: "FK_460794d1df27630235f2d543ba6" },
  LogPipelineProcessor: { createdByUserId: "FK_b2e03f9db1555a4f5ff6bc7778c" },
  LogRecordingRule: { createdByUserId: "FK_20dcf156cb71b1894ac9f087af7" },
  LogSavedView: { createdByUserId: "FK_93663ad4128292e6a57f5950ab9" },
  LogScrubRule: { createdByUserId: "FK_cec04acd064a11bf98c2eae3819" },
  MessageQueue: {
    archivedByUserId: "FK_10b1329b3f3ae3ab72de764696e",
    createdByUserId: "FK_53fac546b509c2edd3c4f8e84f6",
  },
  MessageQueueLabelRule: { createdByUserId: "FK_71b322853594a08e2e09580e2af" },
  MessageQueueOwnerRule: { createdByUserId: "FK_8006bf67a49aa2e996ce5089881" },
  MessageQueueOwnerTeam: { createdByUserId: "FK_12929913f87e80a79f25852bede" },
  MessageQueueOwnerUser: { createdByUserId: "FK_35896080dcc9c8bc810d1769bcd" },
  MetricPipelineRule: { createdByUserId: "FK_8818020752998f385dab57f33d0" },
  MetricRecordingRule: { createdByUserId: "FK_3bb94b2180cac96e239b4fd00d6" },
  MetricSavedView: { createdByUserId: "FK_5d6c800c0070ca19e75e664b46b" },
  MetricType: { createdByUserId: "FK_0662070948eed6110c5e108e77f" },
  Monitor: {
    archivedByUserId: "FK_3e1a5a33af8c38b49ff26a08688",
    createdByUserId: "FK_a84bbba0dbad47918136d4dfb43",
  },
  MonitorCustomField: { createdByUserId: "FK_93a4da4182f93ba24ab958c1b73" },
  MonitorFeed: {
    createdByUserId: "FK_211b1c90f65e6f121771964039c",
    userId: "FK_0bbe0d94cdca54573f3f9860619",
  },
  MonitorGroup: { createdByUserId: "FK_abaf236c1877143fe160991cc45" },
  MonitorGroupOwnerTeam: { createdByUserId: "FK_7ce36c144e83082213587e19c23" },
  MonitorGroupOwnerUser: { createdByUserId: "FK_9267db147738caed0ccfdc3af22" },
  MonitorGroupResource: { createdByUserId: "FK_cf595b683e26e560526404663fe" },
  MonitorLabelRule: { createdByUserId: "FK_f5942a435d751907f1522068196" },
  MonitorOwnerRule: { createdByUserId: "FK_5572b5b7bf3ed17470c8e1497d9" },
  MonitorOwnerTeam: { createdByUserId: "FK_58610249ec4cf593e36210dcb84" },
  MonitorOwnerUser: { createdByUserId: "FK_e2cf60b88171dfe5fdd0e4fe6c1" },
  MonitorProbe: { createdByUserId: "FK_4399ab64a5c00d55e5ce254deeb" },
  MonitorSecret: { createdByUserId: "FK_a886cd3bbdfd84d01167f92cb65" },
  MonitorStatus: {
    archivedByUserId: "FK_33d796695f6cbbf8e53c5f73ae0",
    createdByUserId: "FK_bdda7fecdf44ed43ef2004e7be5",
  },
  MonitorStatusTimeline: { createdByUserId: "FK_d7f555ef162fe878e4ed62a3e23" },
  MonitorTemplate: { createdByUserId: "FK_c137132ee431237b4fd12c3fcb6" },
  MonitorTemplateChange: { createdByUserId: "FK_668ac9825fd14b54edacb46e084" },
  MonitorTest: { createdByUserId: "FK_f94c5a7356b7b55785e3a3dac5b" },
  NetworkAddressName: { createdByUserId: "FK_1bfa74d145934921213b2ebd5b1" },
  NetworkAlertPolicy: { createdByUserId: "FK_10debf45ebcfe435a30185a6c0c" },
  NetworkControllerConnection: {
    createdByUserId: "FK_7dd46e9362156a325bfa5f93353",
  },
  NetworkDevice: {
    archivedByUserId: "FK_175f29a8013cb3af200397289d3",
    createdByUserId: "FK_e039fa032dbaa1534c1ef77dcec",
  },
  NetworkDeviceAutoImportRule: {
    createdByUserId: "FK_nd_auto_import_rule_createdByUserId",
  },
  NetworkDeviceDiagnostic: {
    createdByUserId: "FK_0844a7513a2f2d6ccf50e16d320",
  },
  NetworkDeviceDiscoveryImport: {
    createdByUserId: "FK_f1ed771fb467a77ac93386f9aea",
  },
  NetworkDeviceDiscoveryScan: {
    createdByUserId: "FK_8fcdb52b616afb4672c2d1b6365",
    runRequestedByUserId: "FK_2983705c44fc5403d90f47ee14b",
  },
  NetworkDeviceLabelRule: { createdByUserId: "FK_835a289f4bf53d0988bed555259" },
  NetworkDeviceLink: { createdByUserId: "FK_1c0841ce17c095d7dc06f1bdb73" },
  NetworkDeviceLinkRule: { createdByUserId: "FK_3e743cfde6ab41d3231d87e2313" },
  NetworkDeviceNamingRule: {
    createdByUserId: "FK_e344d0e2c8383c2d3de45a3c892",
  },
  NetworkDeviceOidTemplate: {
    createdByUserId: "FK_9d0cb53f1ee2e900434772c19a8",
  },
  NetworkDeviceOwnerRule: { createdByUserId: "FK_3ec23f67dda8756349c9efcb99a" },
  NetworkDeviceOwnerTeam: { createdByUserId: "FK_f6c636f254f4c6f7f9ad945b4c1" },
  NetworkDeviceOwnerUser: { createdByUserId: "FK_32b774550d4fd426b18ceb07003" },
  NetworkDeviceRole: { createdByUserId: "FK_9860e7a5b4d23cf1c4192c468cd" },
  NetworkEndpoint: { createdByUserId: "FK_531a978b8052ccaeea7b3e371a4" },
  NetworkSite: { createdByUserId: "FK_279bbf16862fa565b60350a883c" },
  NetworkSiteAssignmentRule: {
    createdByUserId: "FK_4941b467bd26ff302181c0c38cd",
  },
  NetworkSiteLink: { createdByUserId: "FK_88b6918c967d2d562b55a6e2ec6" },
  NetworkSiteOwnerTeam: { createdByUserId: "FK_a7442bad0d67a80dc05061b95cd" },
  NetworkSiteOwnerUser: { createdByUserId: "FK_a7b40645f40ae36fb3d3b2ce80b" },
  NetworkSiteStatusTimeline: {
    createdByUserId: "FK_5fcadf902f4fe3d91393f8e7081",
  },
  NetworkSiteType: { createdByUserId: "FK_e55f1301b15db2a9a1881b82e0a" },
  NetworkSnmpCredentialProfile: {
    createdByUserId: "FK_0c011dba595b5a41a90a899728c",
  },
  NetworkTopologySuppression: {
    createdByUserId: "FK_614e5f6ec61c79bf9beec90aeb5",
  },
  OnCallDutyPolicy: {
    archivedByUserId: "FK_30540eb00f5264500c246a4656f",
    createdByUserId: "FK_c0c63ac58f97fd254bb5c2813dc",
  },
  OnCallDutyPolicyCustomField: {
    createdByUserId: "FK_456bff32fd0428134ef7396385f",
  },
  OnCallDutyPolicyEscalationRule: {
    createdByUserId: "FK_ad8097a9359965d02ccbb16358b",
  },
  OnCallDutyPolicyEscalationRuleSchedule: {
    createdByUserId: "FK_90700af75cbe8129db898ac8adb",
  },
  OnCallDutyPolicyEscalationRuleTeam: {
    createdByUserId: "FK_da2e065de293a14b69964fb3233",
  },
  OnCallDutyPolicyEscalationRuleUser: {
    createdByUserId: "FK_f9a45cea88022a9cf5b96c13e65",
  },
  OnCallDutyPolicyExecutionLog: {
    acknowledgedByUserId: "FK_63f6618df216b74b72e62491b09",
    createdByUserId: "FK_16b426d34ff2c5cbd6ecfd70820",
    triggeredByUserId: "FK_0ed55adc637e8ed7a524f942b18",
  },
  OnCallDutyPolicyExecutionLogTimeline: {
    createdByUserId: "FK_43f833a79cf4201b3fa1deed023",
    overridedByUserId: "FK_356ab0badd7e70f4d25045dcbf3",
  },
  OnCallDutyPolicyFeed: {
    createdByUserId: "FK_d737aa24ece081e02eaaf743ab7",
    userId: "FK_3f6e3942931ca67e6fdc8c77cba",
  },
  OnCallDutyPolicyLabelRule: {
    createdByUserId: "FK_026485afffd940982a5140c2502",
  },
  OnCallDutyPolicyOwnerRule: {
    createdByUserId: "FK_59ef3f3714e01348097f6509dc6",
  },
  OnCallDutyPolicyOwnerTeam: {
    createdByUserId: "FK_6dce1c2951ff6e979d2af68a4c9",
  },
  OnCallDutyPolicyOwnerUser: {
    createdByUserId: "FK_6525fe960624274ae771860c088",
  },
  OnCallDutyPolicySchedule: {
    createdByUserId: "FK_ecb5141b27e85674c294a2541b3",
  },
  OnCallDutyPolicyScheduleCalendarFeed: {
    createdByUserId: "FK_134727b2768b63de3c85408399c",
  },
  OnCallDutyPolicyScheduleLabelRule: {
    createdByUserId: "FK_b4de5d4a08a784cdc85effe3397",
  },
  OnCallDutyPolicyScheduleLayer: {
    createdByUserId: "FK_1db1083a896b0f77a0e87f26463",
  },
  OnCallDutyPolicyScheduleLayerUser: {
    createdByUserId: "FK_b2ccbfcc3964caf3dfd89243f8f",
  },
  OnCallDutyPolicyScheduleOwnerRule: {
    createdByUserId: "FK_a71fa09610eb4232d9060731b4a",
  },
  OnCallDutyPolicyScheduleOwnerTeam: {
    createdByUserId: "FK_5ed3837c07ed37cd6a803078686",
  },
  OnCallDutyPolicyScheduleOwnerUser: {
    createdByUserId: "FK_149c46aeb6eea203cbe286aa3ef",
  },
  OnCallDutyPolicyTimeLog: {
    createdByUserId: "FK_99c1e72b99f1fbedeb650357026",
  },
  OnCallDutyPolicyUserOverride: {
    createdByUserId: "FK_c21b1df32e40e739a66d638a3c7",
  },
  OpenStackBudget: { createdByUserId: "FK_e71a7d93508348621c6a062199d" },
  OpenStackCloud: {
    archivedByUserId: "FK_a8830ea80b5cf324c9cd7d5eff3",
    createdByUserId: "FK_05873c74d1fb3ac5c85b8f00f4d",
  },
  OpenStackCloudCheck: { createdByUserId: "FK_42b08de14d7ab5b68bbfbfa7093" },
  OpenStackCloudConnectionTest: {
    createdByUserId: "FK_336794820803518bae4bf576bc2",
  },
  OpenStackCloudFeed: {
    createdByUserId: "FK_66c27b76e706fca2fb94a72b8a0",
    userId: "FK_856ef78967f9a3c1ff8598825e5",
  },
  OpenStackCloudLabelRule: {
    createdByUserId: "FK_a57fa121187220ceff925b5447d",
  },
  OpenStackCloudOwnerRule: {
    createdByUserId: "FK_bfbd80d1f0642a6ff35d3c3d249",
  },
  OpenStackCloudOwnerTeam: {
    createdByUserId: "FK_ac9791390a4e3c350310ecfd88b",
  },
  OpenStackCloudOwnerUser: {
    createdByUserId: "FK_3ee2001821b5ad6d45ab593016a",
  },
  OpenStackProjectNotice: { createdByUserId: "FK_bc08386aae3ed122ad77286ca92" },
  OpenStackProjectNoticeDelivery: {
    createdByUserId: "FK_d4be9d9671dad56d13e7e636c0e",
  },
  OpenStackProjectUsage: { createdByUserId: "FK_d021d652ccbbcae11f0ff9e5ca0" },
  OpenStackResource: { createdByUserId: "FK_cd83d6fc994890d8a330230d386" },
  PacketCapture: { createdByUserId: "FK_5acd8022586676feee963f83abd" },
  PodmanHost: {
    archivedByUserId: "FK_e8419fd09ba908d63ae0b24384c",
    createdByUserId: "FK_226968cb67b75a269fd4afc8e21",
  },
  PodmanHostFeed: {
    createdByUserId: "FK_eea38611c7abb7c7fe36cd828f8",
    userId: "FK_673de31f84fdc73c3da3ccc1c25",
  },
  PodmanHostLabelRule: { createdByUserId: "FK_83cc82fa981ec2cd84029bbe609" },
  PodmanHostOwnerRule: { createdByUserId: "FK_30ce3c714e334beed1bb626f501" },
  PodmanHostOwnerTeam: { createdByUserId: "FK_4afb8e67cb5091d0516f5367838" },
  PodmanHostOwnerUser: { createdByUserId: "FK_71ebaf0b0f13eaa695364809620" },
  PodmanResource: { createdByUserId: "FK_455a9f7e73013478864ec09b245" },
  Probe: { createdByUserId: "FK_272ece82a96099041b93c9141e3" },
  ProbeOwnerTeam: { createdByUserId: "FK_5f7e1a1dfc8380824e10d83f124" },
  ProbeOwnerUser: { createdByUserId: "FK_011c2a132409253ceb1234695c6" },
  Project: { createdByUserId: "FK_639312a8ef82cbd5cee77c5b1ba" },
  ProjectCallSMSConfig: { createdByUserId: "FK_e873aa20a371bd92e220332a992" },
  ProjectOIDC: { createdByUserId: "FK_df47207e1005bef42ca062f7a4b" },
  ProjectOnCallCalendarFeed: {
    createdByUserId: "FK_2ac5d726e5e78bd43628d3bcb32",
  },
  ProjectSCIM: { createdByUserId: "FK_5d5d587984f156e5215d51daff7" },
  ProjectSMTPConfig: { createdByUserId: "FK_3b7ed2d3bd1a2ee9638cccef5b0" },
  ProjectSSO: { createdByUserId: "FK_28011315533e2d819295d261ee4" },
  ProjectUserProfile: { createdByUserId: "FK_b9db61caf3923a882e09943f367" },
  PromoCode: { createdByUserId: "FK_90e44f45272c0da256951183086" },
  ProxmoxCluster: {
    archivedByUserId: "FK_21ec00575b9a1066ca080cd1613",
    createdByUserId: "FK_024306bb97b69b0e2ce31e72af0",
  },
  ProxmoxClusterFeed: {
    createdByUserId: "FK_c108755b315afc261df5ae1e25d",
    userId: "FK_cfd72f66e103f372e3e3efd07e2",
  },
  ProxmoxClusterLabelRule: {
    createdByUserId: "FK_d9165315ae1e802ea4fbd45c362",
  },
  ProxmoxClusterOwnerRule: {
    createdByUserId: "FK_4b7e6b09ea7040671e2a24b1197",
  },
  ProxmoxClusterOwnerTeam: {
    createdByUserId: "FK_1ca2afe281a8321d013d28ef494",
  },
  ProxmoxClusterOwnerUser: {
    createdByUserId: "FK_15585b88e233fc149f706268b0f",
  },
  ProxmoxResource: { createdByUserId: "FK_73d0f066c4322a19cd3da9dd8f9" },
  PublicNoteApprovalStep: { createdByUserId: "FK_eb3f241837d75ac4cf96b54e346" },
  RecommendationDismissal: {
    createdByUserId: "FK_c81cd63783d39af4d9b690e3df0",
  },
  Reseller: { createdByUserId: "FK_fe790bb94630d701a8ad93287ce" },
  ResellerPlan: { createdByUserId: "FK_34cdc5e0500513f321f0da35a64" },
  RumApplication: {
    archivedByUserId: "FK_85b1c18f1bf26abcb9e64ea0f60",
    createdByUserId: "FK_5d1615b2466b12a52b463511725",
  },
  RumApplicationLabelRule: {
    createdByUserId: "FK_84d7c31ca8724b3d3d3d73a0ef4",
  },
  RumApplicationOwnerRule: {
    createdByUserId: "FK_382e8fbae0bb2a3445f920c553f",
  },
  RumApplicationOwnerTeam: {
    createdByUserId: "FK_64069956fcfc43ed52a8ef6500b",
  },
  RumApplicationOwnerUser: {
    createdByUserId: "FK_0963f7e2c6050ec8299ef2b9a60",
  },
  RumProductAnalyticsSavedView: {
    createdByUserId: "FK_4cff73c21e4a53a4a67353ab2d7",
  },
  RumSessionErasureRequest: {
    requestedByUserId: "FK_300b8818e9807028a7cd1f5249d",
  },
  RumSessionPin: { pinnedByUserId: "FK_87a59a087d7b582e4495986901b" },
  RumSessionReplayView: { viewedByUserId: "FK_2ea4dcd898f20102dcb8cbe9500" },
  Runbook: { createdByUserId: "FK_f425e1dd0415a3c34d4a849926a" },
  RunbookExecution: { triggeredByUserId: "FK_92be5881badeb5b8338f1d495de" },
  RunbookLabelRule: { createdByUserId: "FK_b8d39ddfdf0984c4b28178b682e" },
  RunbookOwnerRule: { createdByUserId: "FK_eeec96e31f268f8aa9f50a4cb82" },
  RunbookOwnerTeam: { createdByUserId: "FK_fbea271da331c78775942948d97" },
  RunbookOwnerUser: { createdByUserId: "FK_82b4f02eec75ea52d6b16325cd6" },
  RunbookRule: { createdByUserId: "FK_281b84d05a5ee57c3920bad60d3" },
  RunbookVariable: { createdByUserId: "FK_5714b929bc202c2a52ee52f558d" },
  Runner: { createdByUserId: "FK_41205fd908fa5fd2a8787ca282d" },
  RunnerOwnerTeam: { createdByUserId: "FK_5f368198815fa9fb962368056b8" },
  RunnerOwnerUser: { createdByUserId: "FK_af97b803a230416ef84ee7215cb" },
  ScheduledMaintenance: { createdByUserId: "FK_5442fd86c96d45e062d5ee1f093" },
  ScheduledMaintenanceCalendarFeed: {
    createdByUserId: "FK_82024aaa612f7719fc079ceeafa",
  },
  ScheduledMaintenanceCustomField: {
    createdByUserId: "FK_c7cdb245d3d98be14482f092eca",
  },
  ScheduledMaintenanceExternalCalendar: {
    createdByUserId: "FK_148bfc3ad7eea6c57f64de604e1",
  },
  ScheduledMaintenanceFeed: {
    createdByUserId: "FK_fc34cf1a5eb488310bbe7c6a46a",
    userId: "FK_541c2b40579cbf342c8850ced2b",
  },
  ScheduledMaintenanceInternalNote: {
    createdByUserId: "FK_69757967d2ee696f487fb8ac37e",
  },
  ScheduledMaintenanceLabelRule: {
    createdByUserId: "FK_105a513812610b4df6e08cc2c02",
  },
  ScheduledMaintenanceMeasurement: {
    createdByUserId: "FK_b9930166086a2ece02297bcdeb5",
  },
  ScheduledMaintenanceNoteTemplate: {
    createdByUserId: "FK_e38c1102001ae0b70c22e046424",
  },
  ScheduledMaintenanceOwnerRule: {
    createdByUserId: "FK_035e9e064716d0054bc0888eac8",
  },
  ScheduledMaintenanceOwnerTeam: {
    createdByUserId: "FK_cc0e8ca9e9065ca0cc24bf6275b",
  },
  ScheduledMaintenanceOwnerUser: {
    createdByUserId: "FK_c91d4d420e3faaf15fa928fd214",
  },
  ScheduledMaintenancePublicNote: {
    createdByUserId: "FK_1f67cfb63bd3488b7c5c5b7fac7",
  },
  ScheduledMaintenanceReminderRule: {
    createdByUserId: "FK_bb22a2cf85eca2123f07ba88d68",
  },
  ScheduledMaintenanceState: {
    archivedByUserId: "FK_45af43ba512b087b9bfb1df2eb5",
    createdByUserId: "FK_88044fd50006f1897e8c760d136",
  },
  ScheduledMaintenanceStateTimeline: {
    createdByUserId: "FK_2392299477cfc4f612ecb73e839",
  },
  ScheduledMaintenanceTemplate: {
    createdByUserId: "FK_f4c80315f60dcc694fd21777787",
  },
  ScheduledMaintenanceTemplateOwnerTeam: {
    createdByUserId: "FK_b49e225394926114327cc3ad7ca",
  },
  ScheduledMaintenanceTemplateOwnerUser: {
    createdByUserId: "FK_1c3750c2c2128cf912fa580a45f",
  },
  SecurityAutomaticResponsePolicy: {
    createdByUserId: "FK_f03dca848a6cb67773d1d32d684",
    modeChangedByUserId: "FK_075c55be261c45bb363f98fc89a",
    trialSkippedByUserId: "FK_711c913a8a02fc250290bb0f543",
    turnedOnByUserId: "FK_7965fdbe80f8d02c5192ded72a8",
  },
  SecurityBlock: {
    createdByUserId: "FK_192d1624b11f7b86c954e480201",
    liftedByUserId: "FK_ebdd6ba00d603fc6465451fbba5",
  },
  SecurityBlockCloudWaf: { createdByUserId: "FK_a17bab429b3c1ad1ea2d583d0f2" },
  SecurityCase: {
    closedByUserId: "FK_ccaff17a7d194cd3818f205e678",
    createdByUserId: "FK_115b35fbd6068c6334128a2a132",
  },
  SecurityCaseAiAction: { createdByUserId: "FK_c6a8de96b66f741f44396065dde" },
  SecurityCaseCustomField: {
    createdByUserId: "FK_cf125f4030dfcbb7a854ab14d19",
  },
  SecurityCaseEvidence: { createdByUserId: "FK_ced3224f5866956aa884eddc072" },
  SecurityCaseFeed: {
    createdByUserId: "FK_dad88672d78f55208d1057c5ff3",
    userId: "FK_e805ead1b0f97b2b9f83aeac38c",
  },
  SecurityCaseNote: { createdByUserId: "FK_c7dd504d5d665365f4e6be9ccd9" },
  SecurityCaseNoteTemplate: {
    createdByUserId: "FK_b74feb8e3f2f75adac49edf12c4",
  },
  SecurityCasePriority: {
    archivedByUserId: "FK_796ccda10de15c0c4d9be63ef67",
    createdByUserId: "FK_e97acad296e748d93a341f7d84c",
  },
  SecurityCasePullRequest: {
    createdByUserId: "FK_7843dad59b695db27e1c86c88df",
  },
  SecurityCaseStatus: {
    archivedByUserId: "FK_747d0c28cc80529417fa1cfd058",
    createdByUserId: "FK_8a7e06954a615df93c18fbe2e83",
  },
  SecurityCaseStepCheck: { createdByUserId: "FK_7cfbe25964406f07824444dd20f" },
  SecurityCaseTask: {
    createdByUserId: "FK_87481440121b94dccf51794a47e",
    doneByUserId: "FK_a1cc24c6c7ff3e98aa45985147e",
  },
  SecurityEntityCriticality: {
    createdByUserId: "FK_a2f87f571b0ba70361be2298134",
  },
  SecurityEventConnection: {
    createdByUserId: "FK_a1c9e6213897547fbbfcc557180",
  },
  SecurityEventConnectionRun: {
    requestedByUserId: "FK_137b78490b6f7b138e9aee63f20",
  },
  SecurityEventDestination: {
    createdByUserId: "FK_c83da9c557e276c407f63e80059",
  },
  SecurityHunt: {
    createdByUserId: "FK_b66c411ff452659e71873ffb6aa",
    scheduledByUserId: "FK_47c756a54b4f469bf9a4cb68214",
  },
  SecurityLogSource: { createdByUserId: "FK_cf74a509bc607d4e0e495d28009" },
  SecurityPlaybook: { createdByUserId: "FK_b1166d8cb0ccbd3e06d5f56d2fa" },
  SecurityPlaybookRun: {
    createdByUserId: "FK_5bfc3a5c397e6b6cce61cb2fb7c",
    triggeredByUserId: "FK_b1730daebf1d04172f5534862ff",
  },
  SecurityProtectedEntity: {
    createdByUserId: "FK_c219542e85f8b61a42e396637e4",
  },
  SecurityTelemetrySource: {
    createdByUserId: "FK_7fe1ef7f5604ed23391b1599ae5",
  },
  SecurityUserErasureRequest: {
    requestedByUserId: "FK_bef18e1519065cf5f8a561e20d2",
  },
  SecurityWatchlist: { createdByUserId: "FK_6408a25ed74e7f3e03306caef6c" },
  SecurityWatchlistItem: { createdByUserId: "FK_118a409f3a757208ffa6653e9ef" },
  ServerlessFunction: {
    archivedByUserId: "FK_320c19144bd79a91c0c163771a5",
    createdByUserId: "FK_e57c59b51a524087aee73f9bf38",
  },
  ServerlessFunctionLabelRule: {
    createdByUserId: "FK_b566753dca8d8dfd519c026f403",
  },
  ServerlessFunctionOwnerRule: {
    createdByUserId: "FK_5502c0539c59ed776f3296f7509",
  },
  ServerlessFunctionOwnerTeam: {
    createdByUserId: "FK_24ee34a78bc2a3af0cf44d143c8",
  },
  ServerlessFunctionOwnerUser: {
    createdByUserId: "FK_81552cc473aabaa7a07a41c60f6",
  },
  Service: {
    archivedByUserId: "FK_a765077833343efb3b10cdb7b89",
    createdByUserId: "FK_73d0dda0cfa1edb9ae4fa2edb65",
  },
  ServiceAINote: { createdByUserId: "FK_928b5df498a38801b27ac2c7dfa" },
  ServiceCustomField: { createdByUserId: "FK_bf26842de0f43b3b7109020eb55" },
  ServiceFeed: {
    createdByUserId: "FK_f53dbd8d854ca5c7fc9d1940d32",
    userId: "FK_178ee5840893ca85c60d7833d9c",
  },
  ServiceLabelRule: { createdByUserId: "FK_774e8a8db75bc30c4d78d1293ee" },
  ServiceLevelObjective: {
    archivedByUserId: "FK_21dc2a9bdc09c1583b064e56da9",
    createdByUserId: "FK_974aafc5e3a66a3a7368d485ffa",
  },
  ServiceLevelObjectiveBurnRateRule: {
    createdByUserId: "FK_38825b71e3f4460758f32c8ad2b",
  },
  ServiceLevelObjectiveErrorBudgetPolicyTier: {
    createdByUserId: "FK_50b19cb0d4bf28fdcc4770bb303",
  },
  ServiceLevelObjectiveFeed: {
    createdByUserId: "FK_f525798ae3bb505e1fda7d41373",
    userId: "FK_d435e17714b61fc91c9dcd921b7",
  },
  ServiceLevelObjectiveLabelRule: {
    createdByUserId: "FK_1de61bef2e13d1e25394360ba2e",
  },
  ServiceLevelObjectiveMonitorRule: {
    createdByUserId: "FK_52790d16b2ad4cad8ab5fcf09e8",
  },
  ServiceLevelObjectiveOwnerRule: {
    createdByUserId: "FK_60f95ff7a6d32473e16dd7a9d96",
  },
  ServiceLevelObjectiveOwnerTeam: {
    createdByUserId: "FK_e2f3df46a03efffd9e1a9029e67",
  },
  ServiceLevelObjectiveOwnerUser: {
    createdByUserId: "FK_8546f9976d6b0c60a6cf94d2993",
  },
  ServiceOwnerRule: { createdByUserId: "FK_9aed11debecc4f7415ba447174e" },
  ServiceOwnerTeam: { createdByUserId: "FK_50d71c373bb442613139ffb4776" },
  ServiceOwnerUser: { createdByUserId: "FK_13458e8b37ec9b964cfebc46773" },
  StatusPage: {
    archivedByUserId: "FK_30e313a8df89c8b4e904913a2de",
    createdByUserId: "FK_da54bb2c4997ee1a3b73026d7f5",
  },
  StatusPageAnnouncement: { createdByUserId: "FK_1491bd0895d515969eee2a08c80" },
  StatusPageAnnouncementTemplate: {
    createdByUserId: "FK_9f1b244a75d53bd2d208934551a",
  },
  StatusPageCustomField: { createdByUserId: "FK_e0abd7540f860de19607dc25bc0" },
  StatusPageDomain: { createdByUserId: "FK_106e359f945432d6583bd30ff4b" },
  StatusPageFooterLink: { createdByUserId: "FK_bd6f15ab951095e624ea664d9a6" },
  StatusPageGroup: { createdByUserId: "FK_0a63a8ee804658921edf1e870af" },
  StatusPageHeaderLink: { createdByUserId: "FK_88048566089097605e26fdb2893" },
  StatusPageHistoryChartBarColorRule: {
    createdByUserId: "FK_5d973aa991ba9f06b642d3fc9d7",
  },
  StatusPageLabelRule: { createdByUserId: "FK_299aeed4113dc1a66ba02892096" },
  StatusPageMonitorRule: { createdByUserId: "FK_60d22031be1695cbd1405376cbf" },
  StatusPageOIDC: { createdByUserId: "FK_8e3b6fea29c79c99389893961f1" },
  StatusPageOwnerRule: { createdByUserId: "FK_e677abbcb0bf0fd54f967946cce" },
  StatusPageOwnerTeam: { createdByUserId: "FK_7c1168daf53c46678045ff39d31" },
  StatusPageOwnerUser: { createdByUserId: "FK_4ecb38fa1941bb0961641803f21" },
  StatusPagePrivateUser: { createdByUserId: "FK_e47c85ead36095d040493775a3f" },
  StatusPageResource: { createdByUserId: "FK_51e0fbc6d460394b1cd38959790" },
  StatusPageSCIM: { createdByUserId: "FK_adb05dd1cbe0e734a76b3dbdcf1" },
  StatusPageSSO: { createdByUserId: "FK_8e2cbcf07eba956fe976ca3d043" },
  StatusPageSubscriber: { createdByUserId: "FK_61cecfd27c2d41eb58330df1d8c" },
  StatusPageSubscriberNotificationTemplate: {
    createdByUserId: "FK_bf757acb0d1e9fc9fa8275e9253",
  },
  StatusPageSubscriberNotificationTemplateStatusPage: {
    createdByUserId: "FK_0a2c2209fd6900274784ca6e0ec",
  },
  StorageArray: {
    archivedByUserId: "FK_86667125b50c232fa7098fd9154",
    createdByUserId: "FK_f7984cc0b5caf6b0311e186a36c",
  },
  StorageArrayConnection: { createdByUserId: "FK_841b30a45eecfd74e32cd3f1698" },
  StorageArrayConnectionTest: {
    createdByUserId: "FK_777a1bec2b4605bc9a0f0c603e2",
  },
  StorageArrayFeed: {
    createdByUserId: "FK_9414ae890ed0957c3a659e61752",
    userId: "FK_9df5490f0c0bc17da12c0058d56",
  },
  StorageArrayLabelRule: { createdByUserId: "FK_812251516094362fd5f9f667edc" },
  StorageArrayOwnerRule: { createdByUserId: "FK_8fb8220fe224a64a9bd99d8c3d7" },
  StorageArrayOwnerTeam: { createdByUserId: "FK_e2b685158310478196378286a71" },
  StorageArrayOwnerUser: { createdByUserId: "FK_b5eccf8d664b72504289a401009" },
  StorageArrayResource: { createdByUserId: "FK_97c43af2938d74a4874c1b8875f" },
  TableView: { createdByUserId: "FK_2f2b7d1e199910951a0b5933d92" },
  Team: { createdByUserId: "FK_4be4aa023ba1c6d6443b81b3b91" },
  TeamComplianceSetting: { createdByUserId: "FK_a639b6b7654f5b6ee6eb431a036" },
  TeamCustomField: { createdByUserId: "FK_ee19a4ef5f6bb2a580539234476" },
  TeamCustomRole: { createdByUserId: "FK_0206479014c992973290c8b8e74" },
  TeamMember: { createdByUserId: "FK_a9e764a6ad587e6e386abe3b9de" },
  TeamMemberCustomField: { createdByUserId: "FK_5ea46786eae26e125d07bbfddfa" },
  TeamOwnerTeam: { createdByUserId: "FK_e3ce8763f263f9cf6dc3d928b03" },
  TeamOwnerUser: { createdByUserId: "FK_272f014c85c63f490caaed38b69" },
  TeamPermission: { createdByUserId: "FK_e2c33d5f98cb42f8c1f76a85095" },
  TelemetryDsym: { createdByUserId: "FK_d5f4b0119fab4cbd591888e7ddd" },
  TelemetryException: {
    createdByUserId: "FK_d2e1b4f5dcaebbf14ed6cbd303d",
    markedAsArchivedByUserId: "FK_3def22373f0cb84e16cb355b5e5",
    markedAsResolvedByUserId: "FK_10c7733499d5afa9b857f4a00c5",
    mergedByUserId: "FK_5180c2dd43f2046f3fc3d97dc9b",
  },
  TelemetryExceptionActivity: {
    assigneeUserId: "FK_230999cf35c2b24779e69636d8b",
    createdByUserId: "FK_301a5251a5b82a9873d9d8ad818",
    userId: "FK_c1f796d7a32f586ebe4da4eada3",
  },
  TelemetryIngestionKey: { createdByUserId: "FK_3f05c2120ab58bbd23883a7bc26" },
  TelemetryIngestionTeamLabelBudget: {
    createdByUserId: "FK_364345b69cc386109416c0841ea",
  },
  TelemetrySourceMap: { createdByUserId: "FK_a1290792648323d6a34ef9df28c" },
  TelemetryUsageBilling: { createdByUserId: "FK_d71562eb0c2861797502bd99917" },
  ThreatIntelFeed: { createdByUserId: "FK_faced98393bfb0882cd8929ac8a" },
  ToolImportRun: { createdByUserId: "FK_f3914857a825c7fe8c327cbace7" },
  TraceDropFilter: { createdByUserId: "FK_37764830aa40cbac94b67833686" },
  TracePipeline: { createdByUserId: "FK_f9c844df496031308a2d8412ee8" },
  TracePipelineProcessor: { createdByUserId: "FK_b6f5e902012ef7c26c084c99a24" },
  TraceRecordingRule: { createdByUserId: "FK_ac30917bbb32f86d3469bc2c918" },
  TraceSavedView: { createdByUserId: "FK_e22965c32f7cb0e154d2fa76d24" },
  TraceScrubRule: { createdByUserId: "FK_c653a1b9319756fa34749f01c47" },
  User: { createdByUserId: "FK_cd94f8dd722e4d9e890b68ea262" },
  UserCall: { createdByUserId: "FK_1b46d8793ef542c059369481d42" },
  UserEmail: { createdByUserId: "FK_06413c119aae9c3f75154c2346c" },
  UserIncomingCallNumber: { createdByUserId: "FK_4565a75d2ff8c3f363ac2a9c056" },
  UserMattermost: { createdByUserId: "FK_0916c40b56539f984bbb6c2fe40" },
  UserMicrosoftTeams: { createdByUserId: "FK_81443b1ab79d63b7700f3d16c84" },
  UserNotificationEmailRollupSetting: {
    createdByUserId: "FK_b3e85e262ece458665f3b67ec9c",
  },
  UserNotificationRule: { createdByUserId: "FK_85b73b64802058915df58fa013b" },
  UserNotificationSetting: {
    createdByUserId: "FK_aee7abeffd1c60d49f710fb3749",
  },
  UserOnCallLog: {
    acknowledgedByUserId: "FK_b70804c755c008c15794b6cc18d",
    createdByUserId: "FK_91488d7d3341bf1113902f4786c",
    overridedByUserId: "FK_702b8c74c8f0d7fb220bc407776",
  },
  UserOnCallLogTimeline: { createdByUserId: "FK_03d67a4d7fa9f087327ab0f74a7" },
  UserPush: { createdByUserId: "FK_2d2819503cd8a8517e9ce502bd8" },
  UserSMS: { createdByUserId: "FK_99fc3cdf366fd3d266fbf2d657c" },
  UserSlack: { createdByUserId: "FK_fd38a9ee050702437ed323f21fb" },
  UserTelegram: { createdByUserId: "FK_fdc04a15efa381b1951ce952dad" },
  UserWebhook: { createdByUserId: "FK_5ef3baab14ef8ea04b1bf14ac3e" },
  UserWhatsApp: { createdByUserId: "FK_57d2f22db228562775e3274975a" },
  VMwareResource: { createdByUserId: "FK_2c1d8565561a1a421fcb41ab849" },
  VMwareVCenter: {
    archivedByUserId: "FK_2579451ec1a164e0a0e72f49b8c",
    createdByUserId: "FK_6447bf354373d4bc93ad97096ee",
  },
  VMwareVCenterConnectionTest: {
    createdByUserId: "FK_c59d3bf21e9a0784f1ae5950fd9",
  },
  VMwareVCenterFeed: {
    createdByUserId: "FK_268ab8a94ea1845ca51686f2f3f",
    userId: "FK_db3722c108b8ec6e8b6a6683b95",
  },
  VMwareVCenterLabelRule: { createdByUserId: "FK_d6f446503d11600573a07020c13" },
  VMwareVCenterOwnerRule: { createdByUserId: "FK_f2086e1b5342bb2fe731ffc356b" },
  VMwareVCenterOwnerTeam: { createdByUserId: "FK_19f919c2517f9b8fdc5142e04d9" },
  VMwareVCenterOwnerUser: { createdByUserId: "FK_5dc8f7325fa7de7edbeef98b175" },
  VideoCallConnection: { createdByUserId: "FK_e50673fb2e6227f3523e36c6a8f" },
  Workflow: {
    archivedByUserId: "FK_a3645d531917a7236432c7caeb4",
    createdByUserId: "FK_13c42a014f8c10862f23d02eb49",
    runAsGivenByUserId: "FK_8f14f215221edcbbf0f4504ab21",
  },
  WorkflowLabelRule: { createdByUserId: "FK_f182edbed7ba5948936aeece8ee" },
  WorkflowLog: {
    runAsGivenByUserId: "FK_536db0d5c3930fb89a4499d92b9",
    startedByUserId: "FK_5ec2cc2bd5a20e34795ebf4bb89",
  },
  WorkflowOwnerRule: { createdByUserId: "FK_c02b0d7a2ff0a6d687e1520d004" },
  WorkflowOwnerTeam: { createdByUserId: "FK_f8615cb68c46e2a90d633e0b368" },
  WorkflowOwnerUser: { createdByUserId: "FK_df6b7ef9ddbd17ac95caaeacaf9" },
  WorkflowVariable: { createdByUserId: "FK_92fbc4d230accb3d12c098ca4d2" },
  WorkflowVersion: { createdByUserId: "FK_605f4a8e906dde5be1d4be559b3" },
  WorkspaceNotificationRule: {
    createdByUserId: "FK_55f4e43427fc217ed32cf640a28",
  },
  WorkspaceNotificationRuleOwningTeam: {
    createdByUserId: "FK_b6204efa06983243901585a34d6",
  },
  WorkspaceNotificationSummary: {
    createdByUserId: "FK_f9c24022445dbea5d8b2d104302",
  },
  WorkspaceProjectAuthToken: {
    createdByUserId: "FK_8aa5804c7a728039564bf5d967d",
  },
  WorkspaceSetting: { createdByUserId: "FK_c8fdd61b95bfd0a2ca268b8c602" },
  WorkspaceUserAuthToken: { createdByUserId: "FK_ec5cbf4536681fe4bea883c98ea" },
  WorkspaceUserGroup: { createdByUserId: "FK_0bc6339a8ba0d737672731b4e4a" },
  XcpNgConnection: { createdByUserId: "FK_08e671060c7ac6ea3ffd90a4cfa" },
  XcpNgConnectionTest: { createdByUserId: "FK_fac24c59d6faced23ed498969fe" },
  XcpNgPool: {
    archivedByUserId: "FK_c2cf9cf6877b9532938339f2c48",
    createdByUserId: "FK_ea70a3305eb6f98af781eef1862",
  },
  XcpNgPoolFeed: {
    createdByUserId: "FK_e46891064219e7f855f82dbc3c8",
    userId: "FK_62a9556cabfdc593aaa69a6473e",
  },
  XcpNgPoolLabelRule: { createdByUserId: "FK_083ed03c5356cd7e5a01c05fa8e" },
  XcpNgPoolOwnerRule: { createdByUserId: "FK_e6ab1a3d4791222bfd453c1fe71" },
  XcpNgPoolOwnerTeam: { createdByUserId: "FK_ba01cd085e2fb536181623d0bcb" },
  XcpNgPoolOwnerUser: { createdByUserId: "FK_063684f840f9a0504fa35c22a61" },
  XcpNgResource: { createdByUserId: "FK_21871e78112644b7c4c3ba942a8" },
};

// The two keys that deleted the record with the person, not cleared it.
export const WHO_DID_IT_KEYS_THAT_CASCADED: ReadonlySet<string> =
  new Set<string>([
    "FK_10c7733499d5afa9b857f4a00c5", // TelemetryException.markedAsResolvedByUserId
    "FK_3def22373f0cb84e16cb355b5e5", // TelemetryException.markedAsArchivedByUserId
  ]);

// What a statement drops from a table: its keys, by name.
export function getDropWhoDidItKeysStatement(
  table: string,
  foreignKeys: Array<string>,
): string {
  return `ALTER TABLE "${table}" ${foreignKeys
    .map((foreignKey: string): string => {
      return `DROP CONSTRAINT IF EXISTS "${foreignKey}"`;
    })
    .join(", ")}`;
}

interface KeyToUserRow {
  table: string;
  column: string;
  name: string;
}

export class DropWhoDidItKeysToUser1809189200000 implements MigrationInterface {
  public name: string = "DropWhoDidItKeysToUser1809189200000";

  // One table and "User" locked at a time, each for its own statement. See above.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    const remaining: Map<string, Array<KeyToUserRow>> | null =
      await this.getKeysToUser(queryRunner);

    for (const table of Object.keys(WHO_DID_IT_KEYS)) {
      const keys: { readonly [column: string]: string } =
        WHO_DID_IT_KEYS[table]!;

      const foreignKeys: Array<string> = remaining
        ? (remaining.get(table) || [])
            .filter((row: KeyToUserRow): boolean => {
              return Object.prototype.hasOwnProperty.call(keys, row.column);
            })
            .map((row: KeyToUserRow): string => {
              return row.name;
            })
        : Object.values(keys);

      if (foreignKeys.length === 0) {
        continue;
      }

      await queryRunner.query(getDropWhoDidItKeysStatement(table, foreignKeys));
    }
  }

  /*
   * Every key back, as generated: last table first. A column that names a
   * person whose account has gone since is cleared first, as the key would
   * have cleared it, or the key could not be added. The two keys that
   * deleted the exception clear it too: a revert deletes no record.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    for (const table of Object.keys(WHO_DID_IT_KEYS).reverse()) {
      const keys: { readonly [column: string]: string } =
        WHO_DID_IT_KEYS[table]!;

      for (const column of Object.keys(keys)) {
        const foreignKey: string = keys[column]!;
        const onDelete: string = WHO_DID_IT_KEYS_THAT_CASCADED.has(foreignKey)
          ? "CASCADE"
          : "SET NULL";

        await queryRunner.query(
          `UPDATE "${table}" SET "${column}" = NULL WHERE "${column}" IS NOT NULL AND NOT EXISTS (SELECT 1 FROM "User" WHERE "User"."_id" = "${table}"."${column}")`,
        );
        await queryRunner.query(
          `ALTER TABLE "${table}" ADD CONSTRAINT "${foreignKey}" FOREIGN KEY ("${column}") REFERENCES "User"("_id") ON DELETE ${onDelete} ON UPDATE NO ACTION`,
        );
      }
    }
  }

  /*
   * The keys to "User" still there, by table, each with its one column and
   * its name: a run before this one that stopped part way dropped the
   * others. Null from a runner that answers nothing - one that records the
   * statements a migration makes, as the migration tests run every
   * migration that alters a table - and then every table is given its
   * statement, with the keys' generated names.
   */
  private async getKeysToUser(
    queryRunner: QueryRunner,
  ): Promise<Map<string, Array<KeyToUserRow>> | null> {
    const rows: unknown = await queryRunner.query(
      `SELECT cls."relname" AS "table", att."attname" AS "column", con."conname" AS "name" FROM "pg_catalog"."pg_constraint" con JOIN "pg_catalog"."pg_class" cls ON cls."oid" = con."conrelid" JOIN "pg_catalog"."pg_namespace" ns ON ns."oid" = cls."relnamespace" JOIN "pg_catalog"."pg_attribute" att ON att."attrelid" = con."conrelid" AND att."attnum" = con."conkey"[1] WHERE con."contype" = 'f' AND cardinality(con."conkey") = 1 AND con."confrelid" = '"User"'::regclass AND ns."nspname" = current_schema()`,
    );

    if (!Array.isArray(rows)) {
      return null;
    }

    const byTable: Map<string, Array<KeyToUserRow>> = new Map<
      string,
      Array<KeyToUserRow>
    >();

    for (const row of rows as Array<KeyToUserRow>) {
      const keys: Array<KeyToUserRow> = byTable.get(row.table) || [];
      keys.push(row);
      byTable.set(row.table, keys);
    }

    return byTable;
  }
}
