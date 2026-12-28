-- Drop 530 non-unique btree indexes that are strict leading-column prefixes of
-- another btree index (528 link-table PRIMARY KEY prefixes plus redundant
-- single-column projectId indexes on GoogleSecOpsConnectionRun and LlmLog).
-- Runs non-transactionally with CONCURRENTLY so no table is write-locked.

-- AIAgentLabel (covered by "PK_57429d04a63b8149ed4508543a2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6939139a0104e1b331c19f7ea6";
-- AIInvestigationRuleAlertSeverity (covered by "PK_9d6ad6076c7dc68d7448b832f21")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_141ac9ce844de561a2a415f076";
-- AIInvestigationRuleCodeRepository (covered by "PK_cbf13d7f1da7e2b72ecddffc1cd")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_327e0b27b7bc63c38ab575518b";
-- AIInvestigationRuleExternalMcpServer (covered by "PK_38fa1d7d6adc2e1f083b38233bd")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fc6ab7e1992276460b4f1fea97";
-- AIInvestigationRuleIncidentSeverity (covered by "PK_4f5f196c71227d3bad1b167b40b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f65a7cc025aacbe63398bc8c83";
-- AIInvestigationRuleLabel (covered by "PK_4b63157cebfb203a7c5fe5956d0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5161bf6f8214cc854b33874cf1";
-- AIInvestigationRuleMonitor (covered by "PK_0c4bef0dd3a6f061c7cf7fdd4c2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e4bdb4c2c1f9da7bc0b99d2f3f";
-- AIInvestigationRuleMonitorLabel (covered by "PK_76a5c20d2db59c46a20d9d41051")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_88b619ff8ce32766023f4e9cda";
-- AIPostmortemRuleIncidentPostmortemTemplate (covered by "PK_973b1e99fe7df3bbfcf60898b82")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a4ecd63c6f77864d3a1d1ba994";
-- AIPostmortemRuleIncidentSeverity (covered by "PK_500b040158bea9c81ffe182713c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7ebc9154f8023545cfe068a587";
-- AIPostmortemRuleLabel (covered by "PK_a3ecf257f1bcf6a3fbc26aee7d0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_eb3c0802b1b155ba5c85fa80b2";
-- AIPostmortemRuleMonitor (covered by "PK_4c7dc13c98496c27be8d19e21a5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b41cfcca5ab8cb58f16a40cdc6";
-- AIPostmortemRuleMonitorLabel (covered by "PK_497efe737cab8be4df38ec8bed1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_371ecd937dbab0b6322a681a77";
-- AlertCephCluster (covered by "PK_alert_ceph_cluster")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_07f55cbd5789397c8f15b88084";
-- AlertCloudResource (covered by "PK_b743a05ae2596cd4c4a4a212a37")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_968b33d5922f3e0e80206d3261";
-- AlertDatabaseServer (covered by "PK_8f5eb056ca4e140833ff410f529")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_df8b8a7d519969ccc95b461a97";
-- AlertDockerHost (covered by "PK_12c730ea1126a0cccde73ce819e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2b33c4643132be69e65dc48653";
-- AlertDockerResource (covered by "PK_60dbce6b63a1cac67178bbb3998")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8843cfc9ef7118e39a40d32548";
-- AlertDockerSwarmCluster (covered by "PK_1354ecf035aecd0f2c51b14b1e8")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_748fededf06332f3f6df0c466d";
-- AlertEpisodeInternalNoteFile (covered by "PK_da4c0328f4fdd41aa2361761ded")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2944093e5e375d021e2ad8b9e8";
-- AlertEpisodeLabel (covered by "PK_889ecdcbd147f7d667965979c53")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_3c21d8f93c62e3a7cd4e321ddc";
-- AlertEpisodeLabelRuleAlertSeverity (covered by "PK_8a562aa2e997f43aa27fbe41796")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_cd2f77822496a07e0496beadeb";
-- AlertEpisodeLabelRuleEpisodeLabel (covered by "PK_6d572c1298767911fcbefebf7b7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4c80f869437a89287f77f96c9f";
-- AlertEpisodeLabelRuleLabelToAdd (covered by "PK_9b795631544fd77bb247e2c2773")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_104d13482d7e15094635b1dadd";
-- AlertEpisodeOnCallDutyPolicy (covered by "PK_8fa29f51f3b6942f036d7ac1721")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fcbe4d926f19af8c15c6aed14e";
-- AlertEpisodeOnCallRuleAlertSeverity (covered by "PK_fe68215b318f3bd5587da49ba74")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_856551a415ba29bb09843d69e6";
-- AlertEpisodeOnCallRuleEpisodeLabel (covered by "PK_13515820ca0eca3ec89adb0d8fa")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0996d6dce4ff0d47c51cacf5e9";
-- AlertEpisodeOnCallRuleOnCallDutyPolicy (covered by "PK_2532683e5e4f42659719d11c3b1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0f779ecc3942d1964704437393";
-- AlertEpisodeOwnerRuleAlertSeverity (covered by "PK_ca905ae84f3bff0f28ab142a34d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0248df4f0b2133611edc97914c";
-- AlertEpisodeOwnerRuleEpisodeLabel (covered by "PK_f1f7a393360207f980a17f5375c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5d3f682913ac6c2b89a7729892";
-- AlertEpisodeOwnerRuleOwnerTeam (covered by "PK_5cc80c1b13c57949fd21afce80c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_cbbf9d464d753916004299fea3";
-- AlertEpisodeOwnerRuleOwnerUser (covered by "PK_1994e609e6200e419bdf54f591b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1c4fb4db0f3bb3acd22ce387f9";
-- AlertEpisodePrivacyRuleAlertSeverity (covered by "PK_a131a94469aa8ea96b9fd869954")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6373e739913d314ccd3dce64e2";
-- AlertEpisodePrivacyRuleEpisodeLabel (covered by "PK_15db0dcec30c2b7685850f30761")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a0cab8cdda5b9877879bf99bb8";
-- AlertGroupingRuleAlertLabel (covered by "PK_b01145322bb355d6817b9c99045")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fc256e6b1e63df61175380f97b";
-- AlertGroupingRuleAlertSeverity (covered by "PK_5178f1e1963b8496beda60f330d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0e7726fda2f3288da32acd33a1";
-- AlertGroupingRuleEpisodeLabel (covered by "PK_4e9ad795f04c3dcac6446a91c76")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_28abdcd3e91f1f4cdf21eec7dd";
-- AlertGroupingRuleEpisodeOwnerTeam (covered by "PK_07647854529478d8e894c7a1b6e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5226fd027c4672d28d65b1782d";
-- AlertGroupingRuleEpisodeOwnerUser (covered by "PK_f96bf78702ba9bfd88b8e8e8caa")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_51925b30ebf88f5bf1b38e8297";
-- AlertGroupingRuleMonitor (covered by "PK_2b6faf923556df2242a16b93fb7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_91b40cc6d343526075015f05a9";
-- AlertGroupingRuleMonitorLabel (covered by "PK_443ced6f783a0180e4eb8e0ce80")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8bb9e0543ad8ddb67480add741";
-- AlertGroupingRuleOnCallDutyPolicy (covered by "PK_22f9896710fffa9d5909011407f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_cfbd2e0aa4ba9bf5613cd1f0de";
-- AlertHost (covered by "PK_7d743416076d53cd4d3eb81e510")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_70537c0436813fa8056e5390e9";
-- AlertIncidentRuleAlertLabel (covered by "PK_ed2201aa3c45d70f413b553c11c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_547e6948a92f6fa8a1e1f3df4c";
-- AlertIncidentRuleAlertSeverity (covered by "PK_0bd1763840011608311f1484a5e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c8f7d2947121b3f4c460137ad9";
-- AlertIncidentRuleMonitor (covered by "PK_02cd98dbaa791eacf6b533de214")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_294d61029a66cc7d44b67cd344";
-- AlertIncidentRuleMonitorLabel (covered by "PK_57e84063dc86ddc91776f25425f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1e87b8fbe3de940b9c6ff0aa9c";
-- AlertInternalNoteFile (covered by "PK_a5370c68590b3db5c3635d364aa")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_09507cdab877a482edcc4c0593";
-- AlertIoTFleet (covered by "PK_alert_iot_fleet")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d5cded38b0426eb07d4c38e30c";
-- AlertKubernetesCluster (covered by "PK_36951c4b963d30a51d49db2f185")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9c59dd1fbaa2623c55147588fa";
-- AlertKubernetesContainer (covered by "PK_5004da87e6cee38c2cdce1c015b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e5e3b19d56842d98ad736f2451";
-- AlertKubernetesResource (covered by "PK_55c136562d0b3ca986eedd20344")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_09847045f3b90d01b5d5116a27";
-- AlertLabel (covered by "PK_fa2364f55ffe0e9077add397989")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_af62b88e73f56e8fcaffbbd965";
-- AlertLabelRuleAlertLabel (covered by "PK_d25d7db789de9235e45c5e035fb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_dd2307536c150e2ccdb50447dc";
-- AlertLabelRuleAlertSeverity (covered by "PK_aa6af65fa0522a28159c9a0ced6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_92fe13465f9cfb91ae0aca0c70";
-- AlertLabelRuleLabelToAdd (covered by "PK_76b29e23ad04c25ce3199535022")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_28113d24c49e5216cd06d4e4e0";
-- AlertLabelRuleMonitor (covered by "PK_3dda1e10935d7bd9062c47f8415")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_824f83e2927548b1b92de75243";
-- AlertLabelRuleMonitorLabel (covered by "PK_910e7d66ddaa5ffd6432f21413c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_169d584f753773404ae3ce83ff";
-- AlertNetworkDevice (covered by "PK_bc846cf815cf84c72d50b78e11a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2b74b1c81bb76bf1ed3440f74d";
-- AlertOnCallDutyPolicy (covered by "PK_adaff6d89a87bbe9c3cfb8f70fc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_359174b1e315a1600ddee16812";
-- AlertOnCallRuleAlertLabel (covered by "PK_de3bc36c0cb2afd10709a3efa7b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c9e575bf173c4023a6e9a87566";
-- AlertOnCallRuleAlertSeverity (covered by "PK_8529868a06397fbba2b9c5b0e73")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8d335d45bf081c0b71378cdef7";
-- AlertOnCallRuleMonitor (covered by "PK_595377de326048a43d794dd3c9b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_74773015ee78b13860cdf311ef";
-- AlertOnCallRuleMonitorLabel (covered by "PK_de62f66cd174565d7e0b6b75733")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c61d19e6904fd53ffbc520d0b8";
-- AlertOnCallRuleOnCallDutyPolicy (covered by "PK_7d3e574ec683c9d1a28ddad7b36")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_3fd6fc7b70b0769cd9c1a01224";
-- AlertOpenStackCloud (covered by "PK_0e1cd7d9fbdf75f117a7f98bb92")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fb63549f6c140694a681c67897";
-- AlertOwnerRuleAlertLabel (covered by "PK_543c5bef55298f6fd83897d8e3b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f2d7aeef3719d93d3a609c3e4e";
-- AlertOwnerRuleAlertSeverity (covered by "PK_657d655dbb0a4795a2799d17863")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0e7dbb953098bf164bae14f555";
-- AlertOwnerRuleCreatorTeam (covered by "PK_fcd8ae769ca4c88336933751c16")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e707ca754acb94356a2b01f2f4";
-- AlertOwnerRuleMonitor (covered by "PK_9a74dc2401c99ef12c374028468")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f86f136ef479d19f09b9b01428";
-- AlertOwnerRuleMonitorLabel (covered by "PK_50a370af491de23773d49c4cd37")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a8a6cbfe0d1e0dd2b0321479ad";
-- AlertOwnerRuleOwnerTeam (covered by "PK_77a8b96c2fe733bf59d7c44a827")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1f14bb5601bd692aecde56f9d6";
-- AlertOwnerRuleOwnerUser (covered by "PK_d32405e24254f88ea384be227cf")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_12fac4038e9621b609722d3149";
-- AlertPodmanHost (covered by "PK_2c3f8b7a9c4bd21a1e6df4b87be")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4cda1d6f5a80bc5bdd5bca3acf";
-- AlertPodmanResource (covered by "PK_398243d41785897b8150f977763")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_376e4cea18a6af797b7ea7ccd0";
-- AlertPrivacyRuleAlertLabel (covered by "PK_175118dc3588e4bc7f35564749e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7cd6b095286ab88baebeadae71";
-- AlertPrivacyRuleAlertSeverity (covered by "PK_0cd25f9483c02649faf6d0909f2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_3bd51e32c9abc8d8175e11f6f8";
-- AlertPrivacyRuleMonitor (covered by "PK_780a44bbe27400a2ff6fada8535")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9e25f24facf04c286541c31b5c";
-- AlertPrivacyRuleMonitorLabel (covered by "PK_25e11edfbc20c7cc67ac39845a3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_28f2746d6e08f4f1642028c768";
-- AlertProxmoxCluster (covered by "PK_alert_proxmox_cluster")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9c83996a399a3fbff47cac5afb";
-- AlertReminderRuleAlertSeverity (covered by "PK_b3f7abace9f62b11cba7b8398ca")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_615d6b959594c14b2fe7b28fae";
-- AlertReminderRuleLabel (covered by "PK_ab3c5d7e9f1027384a6b8c0d2e4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ae5faeec76bb9eae5350efad6f";
-- AlertService (covered by "PK_eb1648d9ffb96bf6c38d90c4293")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f250e1b41b406c65d007cc08a9";
-- AlertServiceLevelObjective (covered by "PK_ff60ef629700a1d524d0591d3bd")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8f7248d4d1690ead1310fd7180";
-- AlertStorageArray (covered by "PK_01612b4297cfb09926b49ab4ffa")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e96172141bf2c826e01efb4b25";
-- AlertVMwareVCenter (covered by "PK_2a52e89ee5c0936fef38dd7130d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a89c6401d1435a472a2beb5964";
-- AlertXcpNgPool (covered by "PK_c287894624df548e7bedc5fb54a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1e8ec487cb231878bc38630e93";
-- AnnouncementMonitor (covered by "PK_7acb54ddede76e67b5e2eb84519")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b43baa07f7be40b5cfb61153fd";
-- AnnouncementStatusPage (covered by "PK_d0372c7b16adafd18b8591980a1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f10f946bb8a5da2ef395557805";
-- AnnouncementTemplateMonitor (covered by "PK_ad19f2b65c1b6b77e7a8d80c028")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_46bee9106e631ebe9f6c95ff15";
-- AnnouncementTemplateStatusPage (covered by "PK_8434706f7e047041ee73a3e8b76")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_182e3a7c2c910755382971e473";
-- ApiKeyPermissionLabel (covered by "PK_264b4d74ff24861aafb0b8fa2ea")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0946f6b41113cd842ee69f69fb";
-- AutoRemediationRuleAlertSeverity (covered by "PK_1fde5867430ba6d96f2fe01a015")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f5603dd26b29001aa83107a25b";
-- AutoRemediationRuleCodeRepository (covered by "PK_032b1fcf95935df7d940e2d1049")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ab08f3a9972761cca2da18a9a0";
-- AutoRemediationRuleDataStoreLabel (covered by "PK_d77604e1c004c96e647c5869e40")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_da1c3c450521343a094f542e6d";
-- AutoRemediationRuleExternalMcpServer (covered by "PK_680614e74379c7e3cce2f1ba082")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_392a1e5f0dcf0fed9f2995c71f";
-- AutoRemediationRuleIncidentSeverity (covered by "PK_ec4639e525e747f08f831beeb9b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c51521fc2a533801daf32efd9e";
-- AutoRemediationRuleLabel (covered by "PK_14ebf5854417757c55becba3c97")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6210b65a53f0dc12902750b314";
-- AutoRemediationRuleMonitor (covered by "PK_55d399c198840f7e3e957fc4ddb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f69d26e7322b2e3fa10b07c386";
-- AutoRemediationRuleMonitorLabel (covered by "PK_ddbd36f62055ea9097f93c01cd7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_36995449cac3f73cf305bba824";
-- AutoRemediationRuleRunbook (covered by "PK_bdfacfcd708a392c2d5fc68471d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_03800017767033af03bfa51e55";
-- AutoRemediationRuleRunner (covered by "PK_AutoRemediationRuleRunner")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fdc125a172a2667a5a2b55cddd";
-- AutoRemediationRuleService (covered by "PK_2967e6d12f6e121bd9e428a545f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ed4f5538bb2e4e9244783a2497";
-- AutoRemediationRuleServiceLabel (covered by "PK_f2c83b9cf13b8d58cb91d01a04a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_05f7f975548060f054be8ad807";
-- CephClusterLabel (covered by "PK_ceph_cluster_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2cdd58ac0c75e015836665ac34";
-- CephClusterLabelRuleCephClusterLabel (covered by "PK_cclr_cluster_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b92ce422f7d8739ca64309a148";
-- CephClusterLabelRuleLabelToAdd (covered by "PK_cclr_label_to_add")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8e1f9045b0678004b38aadb209";
-- CephClusterOwnerRuleCephClusterLabel (covered by "PK_ccor_cluster_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_3b51e30fce3abd99edd751ea05";
-- CephClusterOwnerRuleOwnerTeam (covered by "PK_ccor_owner_team")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c8beb21b3a727c915bee26b3b0";
-- CephClusterOwnerRuleOwnerUser (covered by "PK_ccor_owner_user")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d42f9b12b651c609cafca1f3c4";
-- CloudAccountLabel (covered by "PK_f59034f9a055e13ceb6a940078c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_416b956a56a2d67036435d4837";
-- CloudBudgetNotifyTeam (covered by "PK_979ba9bace599cccc6ea890c701")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6634d814ff91910f56e093ebf0";
-- CloudBudgetNotifyUser (covered by "PK_812a0108ec8b87903612d36bb5f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6182365040f52eb4265ae2cc95";
-- CloudBudgetOnCallDutyPolicy (covered by "PK_a1ca45ea828ce11d60a0aad8f3c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_3b87132baebff74b11285508c1";
-- CloudCostReportTeam (covered by "PK_8f33c6ab7e191db3d95487be52b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_77f379c9429cb8eb8edc8783cd";
-- CloudCostReportUser (covered by "PK_d5ec2cf956281eac5da2a7d7227")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bdf13940c7ab91436e6faa61a8";
-- CloudCostSettingOnCallDutyPolicy (covered by "PK_75f853e2fbbbd446d7a71559457")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8bf6878e3fd9cdd939a868e674";
-- CloudCostSettingOwnerTeam (covered by "PK_9046198cfebea0e7710bbe7b5eb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b0037e4ec8248ed0da571fc7b1";
-- CloudCostSettingOwnerUser (covered by "PK_a7caf2de597fff7aec7df0a7f8c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8120d054c7443991ede96a59df";
-- CloudResLabelRuleAddLabel (covered by "PK_CloudResLabelRuleAddLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_defa63c4e8bf1bec34dd46aeb8";
-- CloudResLabelRuleMatchLabel (covered by "PK_CloudResLabelRuleMatchLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ffea71f6530a0fb9ec9e19694a";
-- CloudResOwnerRuleMatchLabel (covered by "PK_CloudResOwnerRuleMatchLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c7f89bc21b466ef49b3f5c14be";
-- CloudResOwnerRuleTeam (covered by "PK_CloudResOwnerRuleTeam")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2c1859520a617410a9625e4ca7";
-- CloudResOwnerRuleUser (covered by "PK_CloudResOwnerRuleUser")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c87fad064ffa77ef40bf0cdd4c";
-- CloudResourceLabel (covered by "PK_CloudResourceLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c89e98391c374e1b3378fe8425";
-- CloudTagSettingOnCallDutyPolicy (covered by "PK_c2c5bc94c30669bd1825377e920")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_80443ff511d7afd7a58cbef4c6";
-- CodeRepositoryLabel (covered by "PK_5adb09e0b5957488be8931f46bc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7710ab8ee47601f78f3a4b76b6";
-- CustomRolePermissionLabel (covered by "PK_fa7339bfbdaa7e5f828f96d5f63")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f60c227ea768ffdcabe6c8ecb7";
-- DashboardLabel (covered by "PK_bf2648028a4eab3f57aad76dab6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ce2113f43c6d88a632318414d0";
-- DashboardLabelRuleDashboardLabel (covered by "PK_fb1fbe60cd1319f41a39dbd8c3c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7d83b51bb0b57b839a35f4a31e";
-- DashboardLabelRuleLabelToAdd (covered by "PK_a47e4cfc20062e55f786550b141")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_eed4236756106080de1efe6282";
-- DashboardOwnerRuleDashboardLabel (covered by "PK_29d820ce21dffd5b2f307fe1a74")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a6fada943f6f58da540dead8cc";
-- DashboardOwnerRuleOwnerTeam (covered by "PK_a49c3fbfd08f27a828c19cffebc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_09ae257842df65933371722b92";
-- DashboardOwnerRuleOwnerUser (covered by "PK_dbe21ff7bd3a22b3a9ec7d90c03")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_16c565bf35c5ea335c732d4113";
-- DataAssetLabel (covered by "PK_609016449e2416981d635e6edb7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fec03d3657c10f43eafc60643d";
-- DataAssetLabelRuleAddLabel (covered by "PK_b843f5760ec6f674c737e1adc63")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b2fc90edeb3dd0bf814ccbe6a3";
-- DataAssetLabelRuleMatchLabel (covered by "PK_b83a2683096806f9c46ffe16c6c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a3d9a565d71d7cf235da8d9605";
-- DataAssetOwnerRuleMatchLabel (covered by "PK_de9ee88fed9048567ae95023396")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_69389bd71ee3e318516a38510c";
-- DataAssetOwnerRuleTeam (covered by "PK_8692bbfbfc6788b2a30e0dad488")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_02246965b3a23b36462257aec9";
-- DataAssetOwnerRuleUser (covered by "PK_8a0906119e8ca3198bd5fdfeaed")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_528ae0d9b5c5a7d5eb359741ff";
-- DataDashboardDataAsset (covered by "PK_15f8fda8bda00bfd4fd149542ea")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e5ef4c9b9154653372f5d53d1d";
-- DataPipelineOwnerRuleTeam (covered by "PK_c1e91a92703692ba7adecbdbf93")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4314429d411299a5f9180b10d7";
-- DataPipelineOwnerRuleUser (covered by "PK_e90023292a02b84b9fafa24abe9")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6ecf74754734df78b0f07ed821";
-- DataProductDataAsset (covered by "PK_961b51dcbf1b86525e6c5bcc1f6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1afd968ccc2a6309afa781b24d";
-- DataStoreLabel (covered by "PK_fe3653bf13ab0a7ab7ea4ecb6fc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a8991dad9d40cf0604b214de63";
-- DataStoreLabelRuleAddLabel (covered by "PK_e59f75202d0cc09e2ccb79b439b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9eee7e713e6b7fa88b9428721e";
-- DataStoreLabelRuleMatchLabel (covered by "PK_9828355353e36d8428dc8e6ec90")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_394207950a706724774708d260";
-- DataStoreOwnerRuleMatchLabel (covered by "PK_1f78b29c27e2ccb441ff228d46c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_550465bf89a95b19c785c76169";
-- DataStoreOwnerRuleTeam (covered by "PK_fd4448c2cad9900f0b78673aaa4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8271d3415f70cc14fa7f5aab42";
-- DataStoreOwnerRuleUser (covered by "PK_bdd0f59a14532e173f40b75b5f0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e10b7abd39b26f627ab9595943";
-- DatabaseServerLabel (covered by "PK_2f72283904a4db49aefad93e651")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f25bafd56f046d72ba7e7c30a9";
-- DatabaseServerLabelRuleDatabaseServerLabel (covered by "PK_929f191894ab2d152fe6ad38829")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0c28b71826d46667f398c380be";
-- DatabaseServerLabelRuleLabelToAdd (covered by "PK_fbf2d685bb0ab0e4aa77a3e179a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c64cc9c0dabd9ebd7d8c712669";
-- DatabaseServerOwnerRuleDatabaseServerLabel (covered by "PK_3ee84c85b4a5cf01bef7d1a9737")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_46a291cff46f7d22515cb1dead";
-- DatabaseServerOwnerRuleOwnerTeam (covered by "PK_384e69415772aed4f226380653d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_92aa230b9507748306317b795f";
-- DatabaseServerOwnerRuleOwnerUser (covered by "PK_6ab6155f2ac5f6f13a3a7874402")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b4db8158969f274c0c5fe69c41";
-- DockerHostLabel (covered by "PK_docker_host_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ac05a97602df6aab28ceac1c8d";
-- DockerHostLabelRuleDockerHostLabel (covered by "PK_67cfa127f61fae5741bd190893b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5cfd97b332e4c5dcfb319b5782";
-- DockerHostLabelRuleLabelToAdd (covered by "PK_be1ad95aa42d8e6b468e4348da7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2bbc4498416a644b164f500b6b";
-- DockerHostOwnerRuleDockerHostLabel (covered by "PK_d92397e9c7c649072aab69de6ea")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1d4b003bbdc41e6dab08248535";
-- DockerHostOwnerRuleOwnerTeam (covered by "PK_19903bba9d2e0b4fc6101bb8d22")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_07194172e1fe06ae8a84277643";
-- DockerHostOwnerRuleOwnerUser (covered by "PK_cc451673cf7a35ad4eff370f7cc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b7c90b2718976026ce7058e03c";
-- DockerSwarmClusterLabel (covered by "PK_db7e67f70b7f9e3bce8d7be1e0b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b7997e08a5243861e8fcf92736";
-- DockerSwarmClusterLabelRuleDockerSwarmClusterLabel (covered by "PK_5fa85b9e2ae9483963d2adc7f69")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ad36a264745163d6cc2443d7d1";
-- DockerSwarmClusterLabelRuleLabelToAdd (covered by "PK_e2e3ee802bc5ca006b02da5afe7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_73e41be2a180b4b7cd62acade9";
-- DockerSwarmClusterOwnerRuleDockerSwarmClusterLabel (covered by "PK_cb3483b7e0192815d2816eb4307")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b669ac4df3047328cc45537aa4";
-- DockerSwarmClusterOwnerRuleOwnerTeam (covered by "PK_1cad2354aa5eb57e5eef862792c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_aad5be7d54f997354c62f42f5e";
-- DockerSwarmClusterOwnerRuleOwnerUser (covered by "PK_cba7211f600fa3da773f8d2a4d2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_958ff23ca1e0eec6bf6a3cd232";
-- GlobalOIDCProjectTeam (covered by "PK_GlobalOIDCProjectTeam")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8c9b95c3d5d24e56c003467e82";
-- GlobalSSOProjectTeam (covered by "PK_GlobalSSOProjectTeam")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_390d2b4b9718741c13a9bf3646";
-- GoogleSecOpsConnectionRun (covered by "IDX_cd32cd9e57cde7e7d75d03457e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0037f8381daf86ddbe38e0b485";
-- HostCollectorConfigLabel (covered by "PK_0ca23b666f0a4701ae7198df409")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f6c866e23593dd475c1fe47498";
-- HostLabel (covered by "PK_86a7f1b9bc210b18c81113b5a33")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_59e952ca592c04398e3d64bfde";
-- HostLabelRuleHostLabel (covered by "PK_cf8bb6eed0aff4221d5132ebb6d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e4d526f7d9137a43b668f025dc";
-- HostLabelRuleLabelToAdd (covered by "PK_07650a54464820c6d0455a17036")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_58abd613de04a58bba2a4eee08";
-- HostOwnerRuleHostLabel (covered by "PK_871faff5d6ed0a45d079dafee4d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c0fb32fbfa99d282ec74e49307";
-- HostOwnerRuleOwnerTeam (covered by "PK_4ca9cfef73fe93787dec2cd2357")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_358d08dbf98130e4fcc481c2fa";
-- HostOwnerRuleOwnerUser (covered by "PK_550b5561b20e72b0d2b0f3c369b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bce5e7efc757d63e01ad4f9351";
-- IncidentCephCluster (covered by "PK_incident_ceph_cluster")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_860bf95d284d2576bfbf6b8282";
-- IncidentCloudResource (covered by "PK_cd2a69352c2b7581dd720b2b22a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_caca591a707999451eff9b9e85";
-- IncidentDatabaseServer (covered by "PK_c887998809df0e8b5bc1362c780")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f93d44f5ac3c7a1b29206065a8";
-- IncidentDockerHost (covered by "PK_56a970e60a6af0ae3bc03952a82")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_364b7b272015813b8ee02314c4";
-- IncidentDockerResource (covered by "PK_5c1f59bafc8278da53767c2aeae")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5a1cf0cb50fec5135cfd715e2c";
-- IncidentDockerSwarmCluster (covered by "PK_4b2ce1381454a41e2f4cf15e3c9")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_35e52af3b3b4a92ef493108eab";
-- IncidentEpisodeInternalNoteFile (covered by "PK_d69c57974507b6194cac918263e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_360fb3b60a50ef473081f36df9";
-- IncidentEpisodeLabel (covered by "PK_a6eb4fedb7b75dadb5699228590")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_da04ba51e4fb21c658a2048de3";
-- IncidentEpisodeLabelRuleEpisodeLabel (covered by "PK_56375ee2800f6dbe7ae64311a73")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_47a5453ffe3aef254d5fc5554e";
-- IncidentEpisodeLabelRuleIncidentSeverity (covered by "PK_83eaadd352cf6fc17c6c947ab0a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2393e5440553a16ca30e758646";
-- IncidentEpisodeLabelRuleLabelToAdd (covered by "PK_89bee61956daf8ba8a6000bb3e2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4e8f4a88bb2d33eb9c57e19f8b";
-- IncidentEpisodeOnCallDutyPolicy (covered by "PK_e50db03e23dc4ea1e0da71c33f1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e7bdb211320475fb6c6ea26901";
-- IncidentEpisodeOnCallRuleEpisodeLabel (covered by "PK_7d85dfa891fe7384fd7ae7ed2cf")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_313b07adec93ef5f1c346c9bfc";
-- IncidentEpisodeOnCallRuleIncidentSeverity (covered by "PK_d62539c78be48d79a2c1f033d2d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_97a38bfc379515275e8e47d6fd";
-- IncidentEpisodeOnCallRuleOnCallDutyPolicy (covered by "PK_615e15296ec75e1778bb78cc4ce")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0f9ac88f9223076f043d0b91d1";
-- IncidentEpisodeOwnerRuleEpisodeLabel (covered by "PK_c0845235163470982b4cdc5c955")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f9e72f562ec15bea1bd316a3dc";
-- IncidentEpisodeOwnerRuleIncidentSeverity (covered by "PK_26a54af547d79e0875b2ce0fafe")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0f38855e56d8dd50a81c958bb6";
-- IncidentEpisodeOwnerRuleOwnerTeam (covered by "PK_04a9a609f5098341b6677b3ce71")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6f9de7ff755c684d7344be8fd9";
-- IncidentEpisodeOwnerRuleOwnerUser (covered by "PK_c78c0cefb3a57d1a23726464566")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_78b6800b5e35b0addaf85a0cfb";
-- IncidentEpisodePrivacyRuleEpisodeLabel (covered by "PK_255521782c9604eceada84d8a3e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ca54d75adbe21e2827691b2092";
-- IncidentEpisodePrivacyRuleIncidentSeverity (covered by "PK_42a8204d082e6fd40d561c396e4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_96c73dd14b369aff51efa1eb0e";
-- IncidentEpisodePublicNoteFile (covered by "PK_546f0c2cf908ebf301fb164a1ed")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8e439d24c574141d9a66d74fa5";
-- IncidentGroupingRuleEpisodeLabel (covered by "PK_e0f2fe8a66b083f9e6c9c766428")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d5bc4e62ddb6143f3a86443c9e";
-- IncidentGroupingRuleEpisodeMemberRole (covered by "PK_e9568c14fda0f151210c447a114")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fc46e5f2b3f571415f5736fa75";
-- IncidentGroupingRuleEpisodeOwnerTeam (covered by "PK_4fdf83443d8eef360584980a925")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_42d2bf6cf9c970ff9ca5b8b41b";
-- IncidentGroupingRuleEpisodeOwnerUser (covered by "PK_6696e08589d401da95e805fd01e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_512cbd12562a86fd309d02ef51";
-- IncidentGroupingRuleIncidentLabel (covered by "PK_933daef4671d705d7830fec0fd1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_723a687aa549c95a0df19d8da8";
-- IncidentGroupingRuleIncidentSeverity (covered by "PK_6428963c1ee00831295b6f0d852")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a739768a8dac3516afe08743c0";
-- IncidentGroupingRuleMonitor (covered by "PK_733aff4e3760e917f30aeea6fef")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_306e6908e7e2ad0dd71be881ba";
-- IncidentGroupingRuleMonitorLabel (covered by "PK_7cc99b79bc44599600a5959b8c6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_77880aadd07a2ca077b648b40d";
-- IncidentGroupingRuleOnCallDutyPolicy (covered by "PK_34cbe036592b89b84bfb9838c85")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f2de7b843c3513ba7551dc1219";
-- IncidentHost (covered by "PK_af405a55232f0a9b86f8e61afc8")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_754c607846b4d3fed7812910af";
-- IncidentInternalNoteFile (covered by "PK_1e97a749db84f9dc65ee162dd6b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0edb0291ff3e97197269d77dc4";
-- IncidentIoTFleet (covered by "PK_incident_iot_fleet")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_013ea6dcf174b2d2f61bf513a5";
-- IncidentKubernetesCluster (covered by "PK_0706004605b87701df3fb2fc4fb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4d49468cbea4ece4fe7e2ecf3f";
-- IncidentKubernetesContainer (covered by "PK_96c823347cee097c4c99d60d472")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_318c277a133ab782087eee5a93";
-- IncidentKubernetesResource (covered by "PK_2d7d43459ccef0edddd433dab0f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_706dad5f9b04e57516310bb107";
-- IncidentLabel (covered by "PK_40289610e0edf423d01074471ec")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1084d1ddbabbcfcab7cd9d547a";
-- IncidentLabelRuleIncidentLabel (covered by "PK_2087faa21ac82cb23b25223c97f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e273eddb7c82c8b77de33ca3e0";
-- IncidentLabelRuleIncidentSeverity (covered by "PK_7a4e67632751ae2ed9dc5f0b2ee")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_395b0396d786d38b5669cd5f10";
-- IncidentLabelRuleLabelToAdd (covered by "PK_68063b84c02f9590af2f77ad524")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b753a38a6803b8606d4589f152";
-- IncidentLabelRuleMonitor (covered by "PK_7621383d4b596bc75993d5627e3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2af39d175af6b8e5723e7be7d4";
-- IncidentLabelRuleMonitorLabel (covered by "PK_2cff07ae9d4e573ec10a330bbd5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_477b8c930fa0bf2778ea9758d5";
-- IncidentMonitor (covered by "PK_0d50be2afc9e6b3182fa5d61bbe")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_55e3162c1259b1b092f0ac63ee";
-- IncidentNetworkDevice (covered by "PK_c358dc102b501e1ea17abcd70cd")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6707f86e36f3608503089b813b";
-- IncidentOnCallDutyPolicy (covered by "PK_185b450b39a568ea486b69df0df")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_47b1a29b40fc779495dd7ba407";
-- IncidentOnCallRuleIncidentLabel (covered by "PK_1dfbc216c252d7b152ab63878ef")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_dd7329905e711c0f1970bf81dc";
-- IncidentOnCallRuleIncidentSeverity (covered by "PK_74f4b0cb422eb4f4965b1a8541f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5e85d73514d380d015bc9807f0";
-- IncidentOnCallRuleMonitor (covered by "PK_2696d6c4f74b064f790ac022f30")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a6aedd891592ba2e85336d7c5b";
-- IncidentOnCallRuleMonitorLabel (covered by "PK_84272791db64d908291b12d6fc7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2abc579d157114fab68e2142b6";
-- IncidentOnCallRuleOnCallDutyPolicy (covered by "PK_be2d1c0e23497656b6326d405c3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_cd60df040584d6a92897aca297";
-- IncidentOpenStackCloud (covered by "PK_93f96afa03e2ad0e92bab5615ff")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_766e063440826bcbb707e23ad5";
-- IncidentOwnerRuleCreatorTeam (covered by "PK_5a5e7bd52c2788f6cd47e12b8fe")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_11e4d26601a6b257010e6b5122";
-- IncidentOwnerRuleIncidentLabel (covered by "PK_934e4bc2d18d8d25d461ecb7747")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_32a2517872204e6c5fbde27472";
-- IncidentOwnerRuleIncidentSeverity (covered by "PK_06a97d142c6a0d6f3e2f04b8ac4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e5a8e7054f2246afec8d15c3db";
-- IncidentOwnerRuleMonitor (covered by "PK_4c7a09209b4ab3b1e4738b620ea")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_64b4c4fccaf880bf5310efc477";
-- IncidentOwnerRuleMonitorLabel (covered by "PK_016d2c02c6e0cf6a5e2f67dc91c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d260bde468cf0ba26665ef1fe9";
-- IncidentOwnerRuleOwnerTeam (covered by "PK_007b4fc0c26d8f699d104b83f56")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_aa160f4ad436a7ab845b98a9da";
-- IncidentOwnerRuleOwnerUser (covered by "PK_5fa208f6432412cd94a0166a1b3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4f5d0485b251832c4c17e88fda";
-- IncidentPodmanHost (covered by "PK_701f494b9c7bd029e98811d2dda")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9eb9f35b16317b0dfa52559fb7";
-- IncidentPodmanResource (covered by "PK_fdb479ce52e6cd2173b1136a7e0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_eaf5254c3134daa3a9b6b4a739";
-- IncidentPostmortemAttachmentFile (covered by "PK_40b17c7d5bcfbde48d7ebab4130")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_62b9c09c42e05df3f134aa14a4";
-- IncidentPrivacyRuleIncidentLabel (covered by "PK_2511699545f0bda16ad7f52561f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4f36169800d7b3a51faaacf24c";
-- IncidentPrivacyRuleIncidentSeverity (covered by "PK_b1d5d3ba44c913b2b7b67ed26df")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5c9f6c2f971c92c76f04c112e6";
-- IncidentPrivacyRuleMonitor (covered by "PK_f29ee8a7bf5bbadc0a42e6d002b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6d2b629c61361f5ec5440bffe2";
-- IncidentPrivacyRuleMonitorLabel (covered by "PK_2864ac977b2aa7bde68e87b67a2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1ef6ca6dded4725e1b1caacd8e";
-- IncidentProxmoxCluster (covered by "PK_incident_proxmox_cluster")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5c785147c7c0f89c2d35f4b8e5";
-- IncidentPublicNoteFile (covered by "PK_42d2fe75b663f8fa20421f31e78")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e5c4a5671b2bb51a9918f1f203";
-- IncidentReminderRuleIncidentSeverity (covered by "PK_3ba81b8164395b2acc43004ec7d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d18e07c9933f71b4021aff78c1";
-- IncidentReminderRuleLabel (covered by "PK_ff2a1d0c9b5e4a7c8d3e1f6b204")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2c8a45bfcf02645455551c4edd";
-- IncidentService (covered by "PK_f4278c4ad966e1388f6aa832b98")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9b8061de368e0c38bf78fc1412";
-- IncidentServiceLevelObjective (covered by "PK_f480e9d35c6719f707a5b268394")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_76400f2f9b72cf93b48e6a0f4d";
-- IncidentSlaRuleIncidentLabel (covered by "PK_c3a28da9a45df8251bb25d5e8d6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a63cac299eedb0d44c1e937fc2";
-- IncidentSlaRuleIncidentSeverity (covered by "PK_2a68293adc48c01c8ef849ffefd")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9d7443c084cbde74e8ab77d6df";
-- IncidentSlaRuleMonitor (covered by "PK_5ca43621c3484d364bba1db0fdb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_330c3f5655149584f1918bf125";
-- IncidentSlaRuleMonitorLabel (covered by "PK_e20fa59ad1d35c2f3a9c45f0832")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c94cf6138ec340ae7c1976dbea";
-- IncidentStatusPage (covered by "PK_704cbe88e7fbb614b8276db4326")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a4ad6eb224d14cc17708420961";
-- IncidentStorageArray (covered by "PK_7f77f471ef6ad1c30f5da02b5dd")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6bc0d89036742ce80a63ae7ced";
-- IncidentTemplateDockerHost (covered by "PK_916cda583a4d2ea9c43f3859a3e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6e9836de076e5cc1bcffbc42fa";
-- IncidentTemplateHost (covered by "PK_a09ffd1532de0b8ac62f0da158f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e0ed6c1215420a0df3f3989110";
-- IncidentTemplateKubernetesCluster (covered by "PK_87003641007036d0571452da0c4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_724d178e8bc779c2812a8387dc";
-- IncidentTemplateLabel (covered by "PK_8c893e072c280f3ea36c40a4543")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d527ebc73a91eefcae4beaaf82";
-- IncidentTemplateMonitor (covered by "PK_9a793ac183fa115b23db033ae9f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_390a45e855282ae55ad56d1e1f";
-- IncidentTemplateOnCallDutyPolicy (covered by "PK_219e90dde24e7096fdaee3089c7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_99245f38769689fe8a172dcb81";
-- IncidentTemplatePodmanHost (covered by "PK_7a529965548913ec1a47c66a83e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_684416928f6c99c022a9fcb956";
-- IncidentTemplateService (covered by "PK_9bec5d60bc97350e293c484e2b7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5b05e9f29b65ce32619174f71a";
-- IncidentTemplateStatusPage (covered by "PK_24de18b6b85dd0baf4e0016a807")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_20db51def3a2086a8bf62294a1";
-- IncidentVMwareVCenter (covered by "PK_48ebdc56e14b4271a02e2b4bc8c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b72488863c2d20aa20cef3fddd";
-- IncidentXcpNgPool (covered by "PK_3206004912b07a80e91b7232abc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_005e9c9f5acdbce3367993308f";
-- IncomingCallPolicyLabel (covered by "PK_dbe36f4c556e85705e2ff19e4a5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fb7de9bbc395452347629e9131";
-- IncomingCallPolicyLabelRuleLabelToAdd (covered by "PK_20db7004b15d346f2208b8b1b91")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bd4e65bdcb1bd0493a15da117f";
-- IncomingCallPolicyLabelRuleMatchLabel (covered by "PK_04415a507d8ed0e208fcbaaf323")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d9407961ee89266fda35537d9a";
-- IncomingCallPolicyOwnerRuleMatchLabel (covered by "PK_960c371d20309e2f5a0e1a2a2e8")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6b80d4dd163d0ad86750afd901";
-- IncomingCallPolicyOwnerRuleOwnerTeam (covered by "PK_49cf8227eabca67fa376be8b7b0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_511965c9639cc4a23791674f75";
-- IncomingCallPolicyOwnerRuleOwnerUser (covered by "PK_8e7e77431640b77e5bbb26273d6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_10107e3d41340a14203e942034";
-- IncomingRequestSecretLabel (covered by "PK_98f07ed2791d9097800069ac773")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_59555a5b70c1df75c234772157";
-- IncomingRequestSecretMonitor (covered by "PK_95f1c88701edf8ed4012e65ff47")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_43a0185a639c0ead150e941299";
-- IoTFleetLabel (covered by "PK_iot_fleet_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a39f6d112d8ceade4f7457dc6e";
-- IoTFleetLabelRuleIoTFleetLabel (covered by "PK_iflr_fleet_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_46d1fcb4145b9fbfa1045bbe29";
-- IoTFleetLabelRuleLabelToAdd (covered by "PK_iflr_label_to_add")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4204c241c0c69f08a4a00b6959";
-- IoTFleetOwnerRuleIoTFleetLabel (covered by "PK_ifor_fleet_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_52221393486bae9c27502424f4";
-- IoTFleetOwnerRuleOwnerTeam (covered by "PK_ifor_owner_team")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_cfc37818cd1e9c7ffaba8c9c2a";
-- IoTFleetOwnerRuleOwnerUser (covered by "PK_ifor_owner_user")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a07632d270f7f3f1c7b808f789";
-- KubernetesClusterLabel (covered by "PK_kubernetes_cluster_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ed1b53bd041aa21b44ca8cdab5";
-- KubernetesClusterLabelRuleKubernetesClusterLabel (covered by "PK_99c5611ee183467c7cb14bb598d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6013498ef6e6b20f4728d37fee";
-- KubernetesClusterLabelRuleLabelToAdd (covered by "PK_ef132eb30cc36402cc3d4831faf")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ab815d5b181a4d4f0e197fe107";
-- KubernetesClusterOwnerRuleKubernetesClusterLabel (covered by "PK_9d0e3bd3cd47defe3b00e619546")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5ed97619e30bdc478a4ef902f0";
-- KubernetesClusterOwnerRuleOwnerTeam (covered by "PK_df580a69c41c0fe058cdde53513")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b0f64ff16ee31bd4ef0e9e4a95";
-- KubernetesClusterOwnerRuleOwnerUser (covered by "PK_e1c459fab7743c3fceff10a8757")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fe9ebc9a6452c84d8048a437d6";
-- LlmLog (covered by "IDX_LLM_LOG_PROJECT_CREATED_AT")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c3c061a924f368e2cc68a23308";
-- MessageQueueLabel (covered by "PK_8fa11f937732c5b7a78aeac7ea0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e0c0888a3bd97bd57337948d35";
-- MessageQueueLabelRuleLabelToAdd (covered by "PK_589aecd003e4cb65890d3109c76")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4120d034c18644a01582bac339";
-- MessageQueueLabelRuleMessageQueueLabel (covered by "PK_1b5d24d0c7dc28f4badbf377ef1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b5de0b0621bca674c42407e39f";
-- MessageQueueOwnerRuleMessageQueueLabel (covered by "PK_17f09f951601a59dc101315d3e9")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_19b77e48c19c6395465892c880";
-- MessageQueueOwnerRuleOwnerTeam (covered by "PK_3ae379fd7304f5ee55c0417e9df")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_58496c6c998cf313ce678fb8e7";
-- MessageQueueOwnerRuleOwnerUser (covered by "PK_421029d6b9e83c34a705f3e47e6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f7f06623b76a3a3d0e079f87f8";
-- MetricTypeService (covered by "PK_21b7a84eea5b71922ac5ccc92e9")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e6b6e365ad502b487cb63d2891";
-- MetricTypeTelemetryService (covered by "PK_ff3bdfa86c187345b15bf2d94e5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2e26ea92e9cb5693040fd0a65b";
-- MonitorCephCluster (covered by "PK_fd4f66dbbd3333f0e096844d281")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bf4540eaadea00442566aead1a";
-- MonitorCloudResource (covered by "PK_39e1813b0f622bcd89af5ab452b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9b91bff1f906a797018c03ee7c";
-- MonitorDatabaseServer (covered by "PK_e2ffcac4b4cc27ff11060ef4175")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ad3b4cfa1a0226dbe17d37ff17";
-- MonitorDependency (covered by "PK_26790391f134c5a87b2aa70a902")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_953533a93dba2f345283474c60";
-- MonitorDependencySuppressionStatus (covered by "PK_2889f58c301e8a07d46dd82382c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_747378c59669e4639c4209adc7";
-- MonitorDockerHost (covered by "PK_04acc74ef3e8f0f7a97bc715ffc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8a71084b8a1e7be46c6e94524e";
-- MonitorDockerSwarmCluster (covered by "PK_2eb87731115c3ebc580d85c5776")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6d121dfee4b5446e9673e7f629";
-- MonitorGroupLabel (covered by "PK_007b146dcc3053bcae3a480fc27")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2fed2a41449af9a9cf821b759d";
-- MonitorHost (covered by "PK_aa8611fe6794f825af8e6423903")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b85e80125d82a4dd758a94baf8";
-- MonitorIoTFleet (covered by "PK_6bc3638d64379c7048eab02a060")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d519afba0c021a6b353896ffb8";
-- MonitorKubernetesCluster (covered by "PK_13710d86d312d1ad48ac25260eb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ecdad99790492c798564b7d7db";
-- MonitorLabel (covered by "PK_7651b053ae253106356301ef280")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_3af64cebb5a7cc7f1ad0aa70c1";
-- MonitorLabelRuleLabelToAdd (covered by "PK_4d6dcf0bd188b879a3184043e65")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d9b7b840ff2902874a480391ee";
-- MonitorLabelRuleMonitorLabel (covered by "PK_8c8039e372757a3f34fe8c2b0b3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_359fee069a5cb9f4403dc3f6ac";
-- MonitorOpenStackCloud (covered by "PK_cb5d8c784e400800f0d16b50f7d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4ddb36e9c48d5857049ed9a5e7";
-- MonitorOwnerRuleMonitorLabel (covered by "PK_0bc521c514fff822cede41b937d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f2dc623cd66e54c84eba1b2621";
-- MonitorOwnerRuleOwnerTeam (covered by "PK_f7307f98969dbbe4108d7671ec1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e310644b2fe97b4d8bc95cdc82";
-- MonitorOwnerRuleOwnerUser (covered by "PK_ff2f90e551d7d7f2172d8d42bee")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9d2e540ac44ccbfd30fe54ebf9";
-- MonitorPodmanHost (covered by "PK_1511c5e9075fc9c6820d647330d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_86883fcc1cc799d8d63780d99b";
-- MonitorProxmoxCluster (covered by "PK_1c1f062326d718d48dd777be48d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a30aa2d5693bf1eaa4cdb3280d";
-- MonitorSecretLabel (covered by "PK_7bbefc5a8eb14ddb14a0c19d054")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_53812c47353639b995ba4772f4";
-- MonitorSecretMonitor (covered by "PK_bcabf4d30297287277c049e312f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fed65a7701822d21a66810bfe2";
-- MonitorService (covered by "PK_0c9d40b2eb1b3d7e1f2a84e8627")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a59a927b0a7e0f903716c9e195";
-- MonitorStorageArray (covered by "PK_e4d66701e5fe6d2cfd69be91785")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_97827be5dd251b93a15d3e704b";
-- MonitorTemplateLabel (covered by "PK_cb5b139e80d4b03cf1b5fbf6871")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0185217ee7d17f6acb7614ee2d";
-- MonitorVMwareVCenter (covered by "PK_e9e7ef1e030c9089803ba519191")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_069c024d5570b46d8a05d58410";
-- MonitorXcpNgPool (covered by "PK_a4423382b8f0c7a05feaf49a8b1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8571d304e69e765d85c1652af6";
-- NetworkDeviceLabel (covered by "PK_network_device_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9f9f521a00ad738c75409b5763";
-- NetworkDeviceLabelRuleLabelToAdd (covered by "PK_NetworkDeviceLabelRuleLabelToAdd")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ae1281598a798f4347b3c14a6b";
-- NetworkDeviceLabelRuleNetworkDeviceLabel (covered by "PK_NetworkDeviceLabelRuleNetworkDeviceLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e65fd5ddaec26a2551bf81b6dc";
-- NetworkDeviceLinkRuleChildLabel (covered by "PK_0fe51b1818df74cdbb691b2d014")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2cd62497b9d2eacd85a15ce959";
-- NetworkDeviceLinkRuleParentLabel (covered by "PK_9cd76252ff3e8b372eaa8ad8dc3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_34a873cf2a83fb4b9b1d953246";
-- NetworkDeviceNamingRuleSite (covered by "PK_f0cdce3c3bbcce204879dd766fc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b4e7eb1cb28de9e3fcb4b62dfb";
-- NetworkDeviceOwnerRuleNetworkDeviceLabel (covered by "PK_NetworkDeviceOwnerRuleNetworkDeviceLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5964312b9c73efd3b13e857c10";
-- NetworkDeviceOwnerRuleOwnerTeam (covered by "PK_NetworkDeviceOwnerRuleOwnerTeam")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1e5263dedddc9950776d108ea8";
-- NetworkDeviceOwnerRuleOwnerUser (covered by "PK_NetworkDeviceOwnerRuleOwnerUser")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_87cac5a7fdf13e7a868c700816";
-- NetworkSiteLabel (covered by "PK_10c93cfd7b51a9dfc34199028c1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ea5220c4a8f6cacc137ef9f6c5";
-- OnCallDutyPolicyLabel (covered by "PK_619f9dd19e4c9f2f0f695edb757")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d4a3f7dc4e33b896b0984e7316";
-- OnCallDutyPolicyLabelRuleLabelToAdd (covered by "PK_fc3ca052e775f21c76e91a84439")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ad322c59e1f11e4a0501754066";
-- OnCallDutyPolicyLabelRuleMatchLabel (covered by "PK_ab0c1ca3254fcf370acb16779da")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2daefd1c831fdfb7d7df0fa04e";
-- OnCallDutyPolicyOwnerRuleMatchLabel (covered by "PK_0bd82c6ed08ff2ff06f2b2f84b5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_57a588a047270f2741f067d234";
-- OnCallDutyPolicyOwnerRuleOwnerTeam (covered by "PK_e3ffa9544452350c48cb2ab5fa3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_66b2e34a2df3c78306d26f40ac";
-- OnCallDutyPolicyOwnerRuleOwnerUser (covered by "PK_6513555346296f8f2920122f0c0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2f43df184c048e81cd0cda13b5";
-- OnCallDutyPolicyScheduleLabel (covered by "PK_309b0a81c1dc85eb7adbf52b074")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_facb426dc0647d760bba573c2d";
-- OnCallScheduleLabelRuleLabelToAdd (covered by "PK_092b9579c7a3df1a60ab0eb0bfb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fffb50f195fea5d8a1e30e544a";
-- OnCallScheduleLabelRuleMatchLabel (covered by "PK_290567d51c5cf69392db6273015")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b54cc62d3879f130c4b913802b";
-- OnCallScheduleOwnerRuleMatchLabel (covered by "PK_2868b08ac47805b8f4b163269f7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_34d4d1fe30cbe0e8fc7e011db6";
-- OnCallScheduleOwnerRuleOwnerTeam (covered by "PK_bcf03f0f56bae011d2027c37c69")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6ec98e2006548e9c1093b9777e";
-- OnCallScheduleOwnerRuleOwnerUser (covered by "PK_3da2d121f37b56fdfe00c148f0e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c15f3a1a093bb3342e009555c5";
-- OpenStackBudgetOnCallDutyPolicy (covered by "PK_12aa2e085fab5764a61b80b16cb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e1c210afa300b1d09c980d69b0";
-- OpenStackCloudLabel (covered by "PK_43c6352cf839f67b2680939adcc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fa0152018bd786ec58bac1ff86";
-- OpenStackCloudLabelRuleLabelToAdd (covered by "PK_3fbd1b96527442be732c9febdff")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_71ea43307305730a8aad7589b4";
-- OpenStackCloudLabelRuleOpenStackCloudLabel (covered by "PK_37b3ec4fa470c14383e89eda95c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_af9adf588f7710b471f743499a";
-- OpenStackCloudOwnerRuleOpenStackCloudLabel (covered by "PK_98a8d1376a106e491f2df81cc1a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_eca8ac997d78d31bc1f05f3c68";
-- OpenStackCloudOwnerRuleOwnerTeam (covered by "PK_98b949453f3cb9380370bd5ee95")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_223fb9d85ff06155a2e5a33895";
-- OpenStackCloudOwnerRuleOwnerUser (covered by "PK_57f395bcd4cad486eb27a54f14e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_371922b5eab9b7ee021acbd72d";
-- PodmanHostLabel (covered by "PK_38b1bd752ff192553d2d50eefe7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_963be9e3b50017b2a557ca9e01";
-- PodmanHostLabelRuleLabelToAdd (covered by "PK_6a89d5833ae461cd559feea19ba")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ce2f37445d6b71cf493e26fcad";
-- PodmanHostLabelRulePodmanHostLabel (covered by "PK_df6764657896f6af70da2620633")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b48a7966e476621a21da591998";
-- PodmanHostOwnerRuleOwnerTeam (covered by "PK_5e7251176142d7d4cc811470e8d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6e8445007db31ef701a2248961";
-- PodmanHostOwnerRuleOwnerUser (covered by "PK_9cb9bb0a78030991c673e1af528")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fa038c593b2c42c23bc65c73cf";
-- PodmanHostOwnerRulePodmanHostLabel (covered by "PK_668bd2fdfa62fb857614fda5bda")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ef545387a8be6a10b08ca00bbf";
-- ProbeLabel (covered by "PK_4564a1667bf06e98f36c266e986")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_171fad9149ab82a7e83d12286b";
-- ProjectOidcDomain (covered by "PK_73be40b8c54b80e9a0662ccaf69")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_02a7fd40608c56045ea6d20362";
-- ProjectOidcTeam (covered by "PK_bdae022f28d23653e2aa4a40abb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8c317a3effac6698ad8dfbc82d";
-- ProjectScimTeam (covered by "PK_db724b66b4fa8c880ce5ccf820b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b9a28efd66600267f0e9de0731";
-- ProjectSsoDomain (covered by "PK_1891ac1dda28d0024d31bc56446")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f67706010f6935678735d741db";
-- ProjectSsoTeam (covered by "PK_0d5098a73b48af5e3bc6f04caf8")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_43c6fb265bd3b69e26f1d98b66";
-- ProjectUserAcceptedTeams (covered by "PK_93ca44f68c74f4a859f2bcf260f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_54f5c1c6cf385ffa6094430027";
-- ProjectUserInvitedTeams (covered by "PK_59cc028549a2c4e35005277a507")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_baa3a99d9c899e2e59c545e288";
-- ProxmoxClusterLabel (covered by "PK_proxmox_cluster_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0dac439700a797d57a3e435250";
-- ProxmoxClusterLabelRuleLabelToAdd (covered by "PK_pclr_label_to_add")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b9875bc3bb7ebede405623b416";
-- ProxmoxClusterLabelRuleProxmoxClusterLabel (covered by "PK_pclr_cluster_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8efffa71d1874f710d30caeeac";
-- ProxmoxClusterOwnerRuleOwnerTeam (covered by "PK_pcor_owner_team")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_590d66e6ab9c143812be3de8df";
-- ProxmoxClusterOwnerRuleOwnerUser (covered by "PK_pcor_owner_user")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_068678ab2a3311f44da5473123";
-- ProxmoxClusterOwnerRuleProxmoxClusterLabel (covered by "PK_pcor_cluster_label")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9bbe37882540332ba4cbf3890d";
-- PublicNoteApprovalStepTeam (covered by "PK_87959e3fb8098bd2ab3f3e541a8")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5652632944e3fe4d39a6de0e28";
-- PublicNoteApprovalStepUser (covered by "PK_854dc4dc8111b98989b8b2575fa")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0bc94ca4d51cb71ece09059660";
-- RumAppLabelRuleAddLabel (covered by "PK_RumAppLabelRuleAddLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_dd6d82ac7d81c88b65d697b17e";
-- RumAppLabelRuleMatchLabel (covered by "PK_RumAppLabelRuleMatchLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_10b4bb81d96e679c5395698d33";
-- RumAppOwnerRuleMatchLabel (covered by "PK_RumAppOwnerRuleMatchLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0d2cf7012c960b8bb254215bde";
-- RumAppOwnerRuleTeam (covered by "PK_RumAppOwnerRuleTeam")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_179bfed0ac10d20802b091375e";
-- RumAppOwnerRuleUser (covered by "PK_RumAppOwnerRuleUser")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9efa96eaef574540a4bad14ed2";
-- RumApplicationLabel (covered by "PK_RumApplicationLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9a37f628f4e1566d56c437445d";
-- RunbookCredentialRunner (covered by "PK_RunbookCredentialRunbookAgent")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5aa84c7f64afb3dd7187361dbb";
-- RunbookLabel (covered by "PK_8e1fad0e909b2abe4b4b01a93bf")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_280210b650cf9896fdf3a74b4b";
-- RunbookLabelRuleLabelToAdd (covered by "PK_ef3503b71e34bd176a2dcbb54be")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_511ee1cd845ffc899daa4cf348";
-- RunbookLabelRuleRunbookLabel (covered by "PK_57e452775c818690ea4f024b8b9")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_93d5c0fee379a53dae706240bf";
-- RunbookOwnerRuleOwnerTeam (covered by "PK_2b499f9dc92bc146eb82cf063f2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_218d4a7e39a8cbfb9f9b708bf2";
-- RunbookOwnerRuleOwnerUser (covered by "PK_02e63893b2c4a22a7d75e0e5ea2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d8fa6acf1eda12dd457baaabcf";
-- RunbookOwnerRuleRunbookLabel (covered by "PK_875699e0ad43c5ed368ac386e49")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8468d610506c520a9fcd703789";
-- RunbookRuleAlertSeverity (covered by "PK_2e5f9d0859282c9ba62f52b09e2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_639ca86757549eaf1b89815b77";
-- RunbookRuleIncidentSeverity (covered by "PK_4f1b1b7952f42dd02fc6255e7b2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ffff834fd429ad4cf44002984f";
-- RunbookRuleLabel (covered by "PK_6f3a620c7779b70d489a0236a98")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c3edc7356bd5ce4bd3214e6b8c";
-- RunbookRuleMonitor (covered by "PK_71f954e60c8eeec32f21173df60")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_aedc28e91cf9db0a1c8708492c";
-- RunbookRuleMonitorLabel (covered by "PK_b58f8750fda970f967fa7d53df1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a6e8eb29acae948f9a7bd10045";
-- RunbookRuleRunbook (covered by "PK_3e7edeb41d329776f6c817df36c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_89be4cc8e65a2c4f6fdd15fca7";
-- RunbookSecretRunner (covered by "PK_2a4703128457e9019b1eabf0a8f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_175e23650199160ea69e8205e0";
-- RunbookVariableRunner (covered by "PK_4c2e964d7b1f271b289af9b6b30")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0868a768d1aa6c22caccc93ef8";
-- RunnerLabel (covered by "PK_08bd9ba1a96b4b6ed259b7fe429")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e419c705eb2427a25ebbd25d2b";
-- ScheduledMaintenanceCephCluster (covered by "PK_sm_ceph_cluster")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_de2d7f0647ea22ea71a0715777";
-- ScheduledMaintenanceCloudResource (covered by "PK_f770af1d18b4c98063b2e39ceb6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2fc3f1beac13af6b1f9ea8454d";
-- ScheduledMaintenanceDatabaseServer (covered by "PK_94505183f1f54d598a75dd43cdb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d4f2f615e5dcd677f2ce3c7954";
-- ScheduledMaintenanceDockerHost (covered by "PK_4c10f5b6cdead6d26e655ade5b0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_398ae6ccf101951715fb786513";
-- ScheduledMaintenanceDockerSwarmCluster (covered by "PK_c3471dfe221eb87fe6e79b3647d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5c0abc005361dfa415d0d065fd";
-- ScheduledMaintenanceHost (covered by "PK_b2b1f12cd31c8f5fd8401b98573")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0baad25219fc2a901598d5eab7";
-- ScheduledMaintenanceInternalNoteFile (covered by "PK_fddb744dc7cf400724befe5ba91")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ac92a60535a6d598c9619fd199";
-- ScheduledMaintenanceIoTFleet (covered by "PK_scheduled_maintenance_iot_fleet")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7220f7e7b7eb6c77432f72fe02";
-- ScheduledMaintenanceKubernetesCluster (covered by "PK_0240058eae7fcc55378b7331064")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_15d5f15b92222716261dd515b6";
-- ScheduledMaintenanceLabel (covered by "PK_abb6424e4ce1a915ad291c98e7f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c88790ffdbb71aa66a5795be22";
-- ScheduledMaintenanceLabelRuleEventLabel (covered by "PK_cb2e5938a24f587c799aee7cf89")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1fb238794f11ab058e1179f013";
-- ScheduledMaintenanceLabelRuleLabelToAdd (covered by "PK_9c3de33fcbbd4b9a8b6dae7112b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bb01e92f038bf0d7b03d148c89";
-- ScheduledMaintenanceLabelRuleMonitor (covered by "PK_a2058ed7ca99369d1665c13c237")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4a567eb1e5b507528c74135145";
-- ScheduledMaintenanceLabelRuleMonitorLabel (covered by "PK_d63ffcea88f2f662d0199d85cd1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_34e04750215e709c5d74298d4c";
-- ScheduledMaintenanceMonitor (covered by "PK_c48a2ac3e9aa04d61c689416b92")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9f74e5e95ad88301cbc6e97da6";
-- ScheduledMaintenanceNetworkSite (covered by "PK_a681f30c9cb03c3bfa93d6d5037")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8b7cce916b128ceda5e9f8e273";
-- ScheduledMaintenanceOpenStackCloud (covered by "PK_65aea239c230e71eec8b0204f22")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bd54b8e600ae5f85fb3671d6cb";
-- ScheduledMaintenanceOwnerRuleEventLabel (covered by "PK_d851e3101fdd2f76849e521565b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ea9ebab035cd9bdabfd33f0449";
-- ScheduledMaintenanceOwnerRuleMonitor (covered by "PK_1d6e4fb5fabe30f02fce664d2be")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_33205e5a39ce7e8bf98ca38559";
-- ScheduledMaintenanceOwnerRuleMonitorLabel (covered by "PK_eab4cb25664e196dae16cc312f7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_24a2f62253ffaeae532e7090f0";
-- ScheduledMaintenanceOwnerRuleOwnerTeam (covered by "PK_16dfce6adea8899f703d0862ff1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4df06b1821bbd792aed37346fd";
-- ScheduledMaintenanceOwnerRuleOwnerUser (covered by "PK_53b347b4b644b68b36831eff2ef")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_10a0ce20eeb9716874128a234f";
-- ScheduledMaintenancePodmanHost (covered by "PK_a5bebf065578f278f2345f39b84")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_570b3e04f016052bf8ef7bf70a";
-- ScheduledMaintenanceProxmoxCluster (covered by "PK_sm_proxmox_cluster")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_4909077e8ee1c8b44c4df81f5b";
-- ScheduledMaintenancePublicNoteFile (covered by "PK_373f78b83aa76e5250df8ebaed7")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_af6905f89ca8108ed0f478fd37";
-- ScheduledMaintenanceReminderRuleLabel (covered by "PK_6e7e491d4e939bf3ce72e2bbdcf")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_89f3e38c024ff24dfd1c096071";
-- ScheduledMaintenanceService (covered by "PK_38132b4d0909d8916d1eeb8d16b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e7cbd165d5e0ced2db28547b7e";
-- ScheduledMaintenanceStatusPage (covered by "PK_1a8ec8af0d0f7d83627235f08f6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fcab6c2c59de7fa9e1a4ed52d3";
-- ScheduledMaintenanceStorageArray (covered by "PK_362c06853e5bc963c6ddeb7b9a2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_60d856255ae1978c8088ba3442";
-- ScheduledMaintenanceTemplateCephCluster (covered by "PK_2e172acf3abce0aba67a8a7d944")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_48364c576c50fcc6262ac3cede";
-- ScheduledMaintenanceTemplateCloudResource (covered by "PK_7d5257926efb4937ca70f44790e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8996df505f0473303e7c8e23f2";
-- ScheduledMaintenanceTemplateDatabaseServer (covered by "PK_2a7527e1992074174afcf3e1930")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b951abd651c6e59d78f5a47a6d";
-- ScheduledMaintenanceTemplateDockerHost (covered by "PK_bbf4d6cbf96a9bab4241a0632cc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_787050b28cf3c56407863ec97a";
-- ScheduledMaintenanceTemplateDockerSwarmCluster (covered by "PK_fcb2ead36c469792eee9be9ddce")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_054956618b4bacfa68a3d713b8";
-- ScheduledMaintenanceTemplateHost (covered by "PK_ef91c0875d72c2b7fd7deeba9f8")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_431ac695e4669acd3b4fa1c2ca";
-- ScheduledMaintenanceTemplateIoTFleet (covered by "PK_a1235d20348d66aa3e985da0f2d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7b1d2bca1bd9e2b1ad55bae726";
-- ScheduledMaintenanceTemplateKubernetesCluster (covered by "PK_947ade55ac0be5edc5646ac282a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_15e0668b1f3c69b7754925f69f";
-- ScheduledMaintenanceTemplateLabel (covered by "PK_04b58817e7f5914ee51715c8010")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fce937b99d63f0a489b94725af";
-- ScheduledMaintenanceTemplateMonitor (covered by "PK_02a4a6de799fb67ef398fa4a3c3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0eda8905ca25a3eec57cb19fab";
-- ScheduledMaintenanceTemplateNetworkSite (covered by "PK_dc491e82fb04b32b46e8dbb43d0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6974c625492812372a1e0c28ce";
-- ScheduledMaintenanceTemplateOpenStackCloud (covered by "PK_44782e4674ae424df1f591d9961")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ec18d4002faf27dbcf93243a72";
-- ScheduledMaintenanceTemplatePodmanHost (covered by "PK_d47f2f3090b220630ed8fee7e3d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c27b4872168d6e85283c622f77";
-- ScheduledMaintenanceTemplateProxmoxCluster (covered by "PK_2cbd28a52745986ae46f8433f8f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_951e3c0b95e1daa85d23170e19";
-- ScheduledMaintenanceTemplateService (covered by "PK_fd99036c10816b1f11a2048b2a1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_523b5124b7d1c95460a03beac6";
-- ScheduledMaintenanceTemplateStatusPage (covered by "PK_4e794eaefae58b86e93a53d8706")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b57f8cba41ee1e45fe68132565";
-- ScheduledMaintenanceTemplateStorageArray (covered by "PK_057ea8c117cebc0ae244bf581c6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bcb7ec3bd6996d29acd2989029";
-- ScheduledMaintenanceTemplateVMwareVCenter (covered by "PK_337e1aeabddb711fc2756c244c6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2a85f75f02502de609788e72ae";
-- ScheduledMaintenanceTemplateXcpNgPool (covered by "PK_f151d2091b9521d265e1eff7edc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f39d57c4fec5910b8820cec2a4";
-- ScheduledMaintenanceVMwareVCenter (covered by "PK_0aefe26d2acb0ecd7248e2d936e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d174c3e986ac59bd589b608a08";
-- ScheduledMaintenanceXcpNgPool (covered by "PK_fa00728c466fe0451cd72bcbac5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8a134f0b921f3cf3deb1146123";
-- SecurityCaseLabel (covered by "PK_87cfd50075fee8804543f937310")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6e6d91b4642db2f916444dc4e5";
-- SecurityHuntNotifyTeam (covered by "PK_495c5c79c29d5e78955f62a1102")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6467dea83f21f96e7e2d2e4b49";
-- SecurityHuntNotifyUser (covered by "PK_d2a59ebce93acf8b8c2894a2687")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_23e86f412406411e68b9088033";
-- ServerlessFunctionLabel (covered by "PK_ServerlessFunctionLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_27ac0e196f9399f000bb873ed2";
-- ServiceLabel (covered by "PK_a2c59f364d3bdb0d28307ad1d46")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d6d8507cd94721f63f2ba6f7b2";
-- ServiceLabelRuleLabelToAdd (covered by "PK_6a234c63169d740bf0bcf329743")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ea13ea6ce9933a648c6c232bf3";
-- ServiceLabelRuleServiceLabel (covered by "PK_f5294700d7870670e04eaa07741")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d5f975ab2d4c6811bd5256a260";
-- ServiceLevelObjectiveAutoAddedMonitor (covered by "PK_2a43ef3a0f312cd6a591838383b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f6f19994d02713e1f0021843ce";
-- ServiceLevelObjectiveBurnRateRuleAlertLabel (covered by "PK_8175ec2540583f8dbcaac0518be")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_139f0af5194ce028d6d59af5b8";
-- ServiceLevelObjectiveBurnRateRuleAlertOwnerTeam (covered by "PK_423e0e40ad27d17054e4f5b2bfb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f4e3b75748725989bf2abb7e76";
-- ServiceLevelObjectiveBurnRateRuleAlertOwnerUser (covered by "PK_6d34aa50cb3df8c4da78be84897")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_e5ff9fc2a9b85d9b98ab500515";
-- ServiceLevelObjectiveBurnRateRuleIncidentLabel (covered by "PK_ec5a1c10a7c830aaa9508f398ca")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_abdad9904dc46629e5cf73ca84";
-- ServiceLevelObjectiveBurnRateRuleIncidentOnCallDutyPolicy (covered by "PK_36d90c310063d3973c1a6b817d0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_081ac216caed6ca9890944f847";
-- ServiceLevelObjectiveBurnRateRuleIncidentOwnerTeam (covered by "PK_6568fd16f17b2117999a1d0205f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_54c28e68e28f15aeb6ddcc9ac7";
-- ServiceLevelObjectiveBurnRateRuleIncidentOwnerUser (covered by "PK_df4d0575167627759f5bfb9eb89")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c95b977b01ef5359125604e1ea";
-- ServiceLevelObjectiveBurnRateRuleOnCallDutyPolicy (covered by "PK_257b38158d7deed031fe0b37404")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0c70c0ce5ed34cf8908da9e014";
-- ServiceLevelObjectiveDownMonitorStatus (covered by "PK_3c64a2701713dc0b25fd196d1eb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6ab2bff0fe27125c20cc479178";
-- ServiceLevelObjectiveLabel (covered by "PK_2fed536b8e53af3208a9b604816")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_09469911554f1093b70999cc71";
-- ServiceLevelObjectiveLabelRuleLabelToAdd (covered by "PK_8ed516417c4aabb76de7f4082f6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6511777681392a31b0d8e3ad1d";
-- ServiceLevelObjectiveLabelRuleServiceLevelObjectiveLabel (covered by "PK_7118b5b1431e0c11443c93b7ee0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5a4fed4da4bd53243128e78ced";
-- ServiceLevelObjectiveMonitor (covered by "PK_e7cb42e7fd4d3bc31e7a308c1f4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a14890fd4cec9286468d001b22";
-- ServiceLevelObjectiveMonitorLabel (covered by "PK_daea26f6963106215a4fea2da89")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_cfda767c33fdbaa6ef9f268b8e";
-- ServiceLevelObjectiveMonitorRuleMonitorLabel (covered by "PK_9b77a42ae703f13dcc0c9ec3250")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_1fb16c7341a45f84f1b071f560";
-- ServiceLevelObjectiveOwnerRuleOwnerTeam (covered by "PK_beb34d84842d0daf68f77cfa1ae")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_12919a82600bbabd2ed7554526";
-- ServiceLevelObjectiveOwnerRuleOwnerUser (covered by "PK_815cbebe01771c4cb5391e6c746")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bb2984cb07f49c10c2b43a2a71";
-- ServiceLevelObjectiveOwnerRuleServiceLevelObjectiveLabel (covered by "PK_abc4ed3e95319b9eddda678fbf2")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_8f61365ab62fb2cda9cabfba6a";
-- ServiceLevelObjectiveService (covered by "PK_25b883da524031b52ece215593d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_44f62e913f36dfced9d5f9d1fc";
-- ServiceOwnerRuleOwnerTeam (covered by "PK_448fee67abee05271571a8b496c")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_3e3cec55ac11c0e91447c4f267";
-- ServiceOwnerRuleOwnerUser (covered by "PK_81886bbf784b31d02ff4fa940c3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7604d79495171e93de9892ed10";
-- ServiceOwnerRuleServiceLabel (covered by "PK_8ff4d06056e474e6c12605cddbb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f3b86dc0e8bd33fc4f3497c57b";
-- SloErrorBudgetPolicyTierAlertLabel (covered by "PK_9b8de700e193b462de5bcf5dd5b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7b8f2769656f1c1822bb5a6818";
-- SloErrorBudgetPolicyTierAlertOnCallDutyPolicy (covered by "PK_6a667e8e8a3371ba0eb6bca1258")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_64235237eee2922cc63d0f061a";
-- SloErrorBudgetPolicyTierAlertOwnerTeam (covered by "PK_e7bd0491c6b931308f7484979e5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_92a91b5c84294317d0b0b72330";
-- SloErrorBudgetPolicyTierAlertOwnerUser (covered by "PK_b5255130624a59c362d146e66cb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b04a4a3781a5e0cadaf75aace8";
-- SloErrorBudgetPolicyTierIncidentLabel (covered by "PK_ad2fcaa973a446fe0573c3765b3")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6b708c0bb7066da9a6cd80e74c";
-- SloErrorBudgetPolicyTierIncidentOnCallDutyPolicy (covered by "PK_95c39e709df76593466cf6f8747")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fd7922496e430b99c1c5dd811e";
-- SloErrorBudgetPolicyTierIncidentOwnerTeam (covered by "PK_3d518e2ce9ca7ffe7fadfd60ebc")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9fc509826add53dfae25de8137";
-- SloErrorBudgetPolicyTierIncidentOwnerUser (covered by "PK_b8110c798dec358b80b41ee5342")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0023c2a4c3178637b5e7c4ea30";
-- SrvlessFnLabelRuleAddLabel (covered by "PK_SrvlessFnLabelRuleAddLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0292257a0a77d326d3bc844658";
-- SrvlessFnLabelRuleMatchLabel (covered by "PK_SrvlessFnLabelRuleMatchLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_224209310828585e6a0b2e46e8";
-- SrvlessFnOwnerRuleMatchLabel (covered by "PK_SrvlessFnOwnerRuleMatchLabel")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a8a274f9e75238c0373ee478e7";
-- SrvlessFnOwnerRuleTeam (covered by "PK_SrvlessFnOwnerRuleTeam")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_78d35986d93bf9cdf240c782b9";
-- SrvlessFnOwnerRuleUser (covered by "PK_SrvlessFnOwnerRuleUser")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c30638ff7faab54c44ada4047b";
-- StatusPageAnnouncementFile (covered by "PK_1323a0215e608ece58a96816134")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b152a77a26a67d2e76160ba15e";
-- StatusPageDownMonitorStatus (covered by "PK_599e5298f4663a42124ef04819b")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5d5aa67b52755d47e81bb19feb";
-- StatusPageForm (covered by "PK_3c87060b1364cc2086f00569320")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5bc9668ca2a0533f2119d4d797";
-- StatusPageLabel (covered by "PK_511c59beeae2315d01f21848d34")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d409a46e63e25fbd4fcc9d5242";
-- StatusPageLabelRuleLabelToAdd (covered by "PK_a6081ee4be40e6d4811a24640d4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_42ce3973a7dc95a5748677fae5";
-- StatusPageLabelRuleStatusPageLabel (covered by "PK_0b152fa4100d0a6e1b32f800ada")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9a381ddffaf60a6ecd85fad0a0";
-- StatusPageMonitorGroupRuleMonitorGroupLabel (covered by "PK_f89638188306b281fadb6229364")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_daad1ffe14122156cd3cc5cf5e";
-- StatusPageMonitorRuleMonitorLabel (covered by "PK_59234d33b435d8e771cd3728ea4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0eb2b2a3601ea9813b8e162bd3";
-- StatusPageOwnerRuleOwnerTeam (covered by "PK_e0a48488dbab5410f4a481001f5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_f36413c4792e409c9dd8be8561";
-- StatusPageOwnerRuleOwnerUser (covered by "PK_d7f66070546ef193e3b61e6e6d4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_a28e99ce8b7a718a2b0e6937cc";
-- StatusPageOwnerRuleStatusPageLabel (covered by "PK_30b86e410bdb22a4360726cb6c8")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_9f1f5be18dd08f9e37a8fc68c5";
-- StatusPageSubscriberStatusPageResource (covered by "PK_1a244f904475ff50c824e0e565d")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_618293911d2e52dc3c6a6873b4";
-- StorageArrayLabel (covered by "PK_92ffe341950198630bd43c0d687")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_317541940f969e13a3d2c4eacb";
-- StorageArrayLabelRuleLabelToAdd (covered by "PK_335126fece614fe3bbe3a6e39ca")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fa3e90ddf051fb6eb48a677bbb";
-- StorageArrayLabelRuleStorageArrayLabel (covered by "PK_06a6cd8c8783119296f90b67e5f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_0c923027abf54dc46f53161be9";
-- StorageArrayOwnerRuleOwnerTeam (covered by "PK_498b3cd5a84c9a5204de4b18dc4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_113d3abdd2ba27459cc672fa58";
-- StorageArrayOwnerRuleOwnerUser (covered by "PK_81643e4ded9347b8f4e4a1ded48")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_51124909b547eb8817642b7961";
-- StorageArrayOwnerRuleStorageArrayLabel (covered by "PK_e1fbe092efbe6a616f1314b4027")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_dd2dffd5c5d1eb8207e174b67c";
-- TeamComplianceSettingAlertSeverity (covered by "PK_ba665b5e7d6413db2be11bf2f09")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c01a8eeea98cb41a45806fe5c7";
-- TeamComplianceSettingIncidentSeverity (covered by "PK_0071a6d21730a2ed9e098873b2e")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_013768788937d0e484fb3c1bcb";
-- TeamPermissionLabel (covered by "PK_977590cfe880ea88b607aca0ed6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_7281dda2d397d6d75c2f5285bb";
-- TelemetryServiceLabel (covered by "PK_69948538ec718918cb04dc06882")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ebf708a8d435442c8cb229eb4a";
-- VMwareVCenterLabel (covered by "PK_9b241d78f128b45e434d912efcb")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_614230d30da73ac922c82c3911";
-- VMwareVCenterLabelRuleLabelToAdd (covered by "PK_6b6162af2bb86c01b472d8e2bd0")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_137001fb6ddb16551535494a56";
-- VMwareVCenterLabelRuleVMwareVCenterLabel (covered by "PK_2336dd37552e305f87b63da0f10")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_dc28c62e3b91981f8438884860";
-- VMwareVCenterOwnerRuleOwnerTeam (covered by "PK_e556f09b44b539041efcfb8d8d1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_aee374a9155e5fede8adacef17";
-- VMwareVCenterOwnerRuleOwnerUser (covered by "PK_36c4b790a133f65912d02db4de6")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_bc9288e4b14a86cfc85319a695";
-- VMwareVCenterOwnerRuleVMwareVCenterLabel (covered by "PK_265b424fb6ed23f5317fd1090d1")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_214c2210650d7f16b6b81a58e9";
-- WorkflowLabel (covered by "PK_1c9a857f4e8cbba7c8ccbb911cd")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_3747a5f42be5c977e574abcd71";
-- WorkflowLabelRuleLabelToAdd (covered by "PK_83dff229d052e2068f8833df5bf")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c1ab375c84961c618a3956791a";
-- WorkflowLabelRuleWorkflowLabel (covered by "PK_8e333ccdc69e07c86de7e850a10")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ca547aeba41e13cf39f5860313";
-- WorkflowOwnerRuleOwnerTeam (covered by "PK_bb6a6434c58fa8a8f8622db5724")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_743240fe68c8225948cc257f41";
-- WorkflowOwnerRuleOwnerUser (covered by "PK_01956fb5e95761d16b5ea2670d5")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_5b828e74878f924763206954f8";
-- WorkflowOwnerRuleWorkflowLabel (covered by "PK_8d0cd7ec5afcc35864d1c30aa14")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_fecd531b175d7ae1c6ba8efbae";
-- WorkspaceUserGroupOnCallDutyPolicySchedule (covered by "PK_75e500aaf1bca4dffa88c77aaf8")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b13400479cbcfc8ce27d0c34f7";
-- XcpNgPoolLabel (covered by "PK_58f3b3d5fe9686af0592418986a")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6c407ad162786f7a8851593f57";
-- XcpNgPoolLabelRuleLabelToAdd (covered by "PK_2608d4ea0d0b2386fb12cf5500f")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_d7cb2b1e4a73eee06627ba5217";
-- XcpNgPoolLabelRuleXcpNgPoolLabel (covered by "PK_5f7b89c4f903f5687df982bcffa")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_2ee86e7798f001b3fdcf05de9f";
-- XcpNgPoolOwnerRuleOwnerTeam (covered by "PK_e6263ab8ab8935f3141128463a4")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_86fb7146f79c0cb5fc237625a3";
-- XcpNgPoolOwnerRuleOwnerUser (covered by "PK_6c3307834cc70806755a50dbb16")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_b29c2e0e197211e01dade02e18";
-- XcpNgPoolOwnerRuleXcpNgPoolLabel (covered by "PK_fada7bd46cb7b3d3e72750e4b93")
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ea1cd251a676b7fd9467020576";
