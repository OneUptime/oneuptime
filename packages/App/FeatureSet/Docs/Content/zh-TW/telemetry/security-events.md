# 安全性事件(SIEM)

OneUptime 把安全性事件與你的日誌、追蹤和指標存放在一起，並且無論它們以什麼格式抵達，都統一成同一種結構：[OCSF](https://schema.ocsf.io/)（Open Cybersecurity Schema Framework）。你可以從任何來源傳送事件、搜尋它們，並用 Sigma 偵測規則、威脅情資和監測器找出重要的事件。它們發現的問題會成為需要處理的 [案件](/docs/telemetry/security-cases)，並由劇本做出回應。

:::cards
- [傳送事件](#傳送安全性事件): 一個 HTTPS POST、一個 Fluent Bit 輸出，或與安全性產品的連線。
- [搜尋和關聯分析](#探索安全性事件): 事件探索器和關聯分析圖。
- [獵捕](#獵捕): 依排程執行、發現內容時通知相關人員的已儲存搜尋。
- [偵測規則](#偵測規則): 會開啟案件和警示的 Sigma 規則。
- [監測器](#安全性事件監測器): 滾動時間窗內的計數，以及會恢復的狀態。
:::

## 運作方式

```mermaid title="從安全性來源到警示"
flowchart TB
    subgraph sources["來源"]
        direction LR
        api["擷取 API"] ~~~ connections["連線：Sentinel、<br/>CrowdStrike 等"]
    end
    sources --> normalize["正規化為 OCSF，<br/>並加上威脅情資標籤"]
    normalize --> events["安全性事件"]
    events --> rules["偵測規則<br/>（Sigma）"]
    events --> monitors["安全性事件<br/>監測器"]
    rules --> act["案件、警示<br/>和偵測結果"]
    monitors --> act
```

在 **安全性** 下開啟 **產品 → 安全事件**。它的選單為安全性的每個部分設了一個區段，其中每一項都有自己的頁面：

| 頁面 | 區段 | 用途 |
| --- | --- | --- |
| **概覽** | 概覽 | 安全性的設定情況、現在需要有人處理的內容，以及案件處理的速度 |
| **未結案例** | 安全案例 | 佇列：每個尚未關閉的案件，依所涉及的對象分組 |
| **指派給我** | 安全案例 | 指派給你的未結案件 |
| **無人認領** | 安全案例 | 還沒有人認領的未結案件 |
| **已關閉案例** | 安全案例 | 已給出結論並關閉的案件，最近的在前 |
| **全部案例** | 安全案例 | 每個案件，無論未結還是已關閉 |
| **事件** | 事件 | 搜尋和篩選每個事件，並開啟某個事件查看它的所有欄位 |
| **獵捕** | 事件 | 從事件儲存的搜尋，一鍵再次開啟，或依排程執行，發現內容時通知相關人員 |
| **獵捕庫** | 事件 | 可在事件中試用或新增到你的獵捕的現成獵捕，每個都顯示它讀取的事件以及這些事件是否送達 |
| **攻擊活動** | 事件 | 每個傳送過攻擊請求的位址，以及它的請求中是否有任何一個通過 |
| **實體風險** | 事件 | 依本週發現評分的每個使用者、主機和位址，風險最高的在前 |
| **關聯分析** | 事件 | 共用同一主機、使用者或 IP 位址的事件構成的圖 |
| **偵測規則** | Detections | 依排程執行並開啟案件的 Sigma 規則 |
| **規則例外** | Detections | 規則刻意略過的內容，例如掃描器或計畫內的測試，每一筆都記著是誰新增的、為什麼新增 |
| **監看清單** | Detections | 規則所比對的清單，例如 VIP 使用者、關鍵主機、已知惡意檔案雜湊，以及管理員可以從哪些位址登入 |
| **規則庫** | Detections | 可直接新增的現成偵測規則，每條都會顯示它讀取的事件以及這些事件是否送達，建議的規則會加上標記 |
| **威脅情報** | Detections | 已知惡意指標的 STIX/TAXII 情資來源 |
| **ATT&CK 涵蓋範圍** | Detections | 你的規則涵蓋的 MITRE ATT&CK 技術 |
| **劇本** | Playbooks | 在案件上自動或手動執行的步驟 |
| **待核准** | Playbooks | 等待有人核准或拒絕的劇本步驟 |
| **劇本執行記錄** | Playbooks | 每個劇本逐步做了什麼 |
| **自動回應** | Playbooks | 在偵測產生時對發動攻擊的位址進行挑戰或封鎖的政策，每個都有自己的試行和護欄 |
| **封鎖清單** | Playbooks | 你的專案封鎖的位址、截止時間，以及每個封鎖在何處生效 |
| **封鎖清單來源** | Playbooks | 防火牆和代理從中讀取封鎖清單的秘密 URL，以及它們的擷取記錄 |
| **受保護的實體** | Playbooks | 任何劇本都不會圍堵、任何封鎖都不會觸及的使用者、主機和位址 |
| **設定** | 人工智慧 | OneUptime AI 是否研判每個新案件 |
| **連線** | Connections | 您的日誌、OneUptime 輪詢的安全產品，以及它傳送到的 SIEM |
| **設定指南** | Connections | 傳送事件的程式碼片段，已填入你的擷取金鑰 |
| **案例優先順序** | 設定 | 案件有多緊急：專案自己的優先順序，最緊急的在前 |
| **回應目標** | 設定 | 每個優先順序的案件必須多快被接手並遏制 |
| **案例狀態** | 設定 | 案件經歷的各個步驟，以及每個步驟中的案件被視為什麼 |
| **自訂欄位** | 設定 | 團隊在每個案件中填寫的欄位，例如案件涉及的業務部門 |
| **備註範本** | 設定 | 團隊為案件撰寫備註時使用的現成文字 |
| **編號規則** | 設定 | 案件編號前的文字，以及下一個案件將取得的編號 |
| **風險評分** | 設定 | 實體風險是否開啟案件、在多高風險時開啟，以及每個實體的重要程度 |
| **刪除請求** | 設定 | 應要求刪除的人，以及每次刪除所做的變更 |

只需設定一次的 **偵測**、**劇本**、**人工智慧**、**連線** 和 **設定** 會保持摺疊，直到你開啟它們。剛開始使用安全性功能？[安全性入門](/docs/telemetry/security-getting-started) 按兩下即可完成設定。

## 開始之前

只有專案擁有者和專案管理員角色，以及三個 Security 角色可以讀取安全性資料；其他角色在 安全事件 中什麼也看不到。請參閱 [角色](/docs/permissions/reference#角色)。

| 角色 | 能做什麼 |
| --- | --- |
| 安全性管理員 | 一切：事件、案件、劇本、偵測規則、威脅情資來源和連線 |
| 安全性成員 | 讀取事件和威脅情資，處理案件，執行劇本並核准其步驟，封鎖位址，以及建立、變更和刪除偵測規則和情資來源。不能設定劇本或連線，也不能刪除安全性資料。 |
| 安全性檢視者 | 讀取事件、案件、劇本、封鎖清單、規則、情資來源、指標和連線 |

## 傳送安全性事件

:::steps
### 建立擷取金鑰

開啟 **專案設定 → 遙測與 APM → 擷取金鑰** ，按一下 **建立擷取金鑰** 。安全性事件與其他遙測資料使用相同的金鑰。

### 傳送你的事件

把 JSON 傳送到 `/security-events/v1/ingest`，並在 `x-oneuptime-token` 中攜帶金鑰：

:::tabs
@tab OCSF
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=ocsf" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -H "x-oneuptime-service-name: my-security-source" \
  -d '{ "events": [ { "class_uid": 3002, "severity_id": 4, "status": "Failure", "message": "Failed logon for alice", "actor": { "user": { "name": "alice" } }, "src_endpoint": { "ip": "203.0.113.7", "hostname": "laptop-alice" } } ] }'
```
@tab Google UDM
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": "laptop-alice", "user": { "userid": "alice" }, "ip": ["203.0.113.7"] }, "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }] } ] }'
```
@tab Generic JSON
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "severity": "high", "event_type": "ssh_brute_force", "message": "12 failed SSH logins in 60s", "username": "root", "hostname": "web-01", "src_ip": "203.0.113.7" } ] }'
```
:::

事件進入佇列後，端點會回應 `200`。像這些範例一樣不帶時間的事件，會放在它到達的那一刻。

### 在事件中找到它們

開啟 **產品 → 安全事件 → 事件** 。幾秒鐘內事件就會出現，嚴重程度、類別、使用者、主機和 IP 位址都已填好。
:::

### 格式

| `format` | 讀取的內容 | 也接受 |
| --- | --- | --- |
| `ocsf` | OCSF 事件 JSON（`class_uid`、`severity_id` 等） | 無 |
| `udm` | Google SecOps（Chronicle）UDM 事件（`metadata.event_type` 等） | `chronicle`、`google-secops` |
| `google-secops-alert` | Google SecOps 偵測和警示：SOAR Webhook 和偵測串流 | `secops-alert`、`detection` |
| `crowdsec` | CrowdSec 的警示，即其 `http` 通知外掛程式傳送的內容（請參閱 [CrowdSec](/docs/integrations/crowdsec)） | `crowdsec-alert` |
| `neuvector` | NeuVector（SUSE Security）的 JSON Webhook 與 syslog 承載資料：執行階段威脅、事件、違規、CVE 掃描報告與合規發現（請參閱 [NeuVector](/docs/integrations/neuvector)） | `neuvector-webhook` |
| `generic` | 任何其他 JSON，依常見欄位名稱讀取 | 無 |

可以用 `?format=`、`x-oneuptime-security-event-format` 標頭，或最上層的 `"format"` 欄位指定格式。不指定時，每個事件的格式會個別判斷，所以一個 Webhook 可以混合傳送偵測和原始事件。

- 內文可以是一個事件、一個事件陣列，或 `{ "events": [...] }`。
- 一個批次可以用 gzip 壓縮，並帶上 `Content-Encoding: gzip` 傳送：它會被當作未壓縮的同一批次讀取。Fluent Bit 的 `http` 輸出用 `compress gzip` 壓縮，Vector 的 `http` 接收器用 `compression = "gzip"`，Logstash 的 `http` 輸出用 `http_compression => true`。只有 JSON 會以壓縮形式讀取：其他類型的壓縮內文會以 `400` 被拒絕。
- `x-oneuptime-service-name` 標頭指定事件所屬的遙測服務。沒有它時，事件屬於以第一個事件的產品或供應商命名的服務，或屬於 `Security Events`。
- 不會因為無法對應而捨棄任何內容：來源的每個欄位都會進入事件的屬性。

### 一般 JSON 欄位

一般事件依常見欄位名稱讀取：

| 事件的欄位 | 從下列第一個存在的欄位讀取 |
| --- | --- |
| `message` | `message`、`msg`、`summary`、`description`、`title` |
| `severityName` | `severity`、`severity_name`、`level`、`priority`、`risk_level` |
| `time` | `timestamp`、`time`、`@timestamp`、`event_time`、`created_at` |
| `principalUser` | `user`、`username`、`user_name`、`account`、`actor` |
| `principalHost` | `host`、`hostname`、`computer`、`device`、`machine` |
| `principalIp` | `source_ip`、`src_ip`、`client_ip`、`ip` |
| `targetIp` | `destination_ip`、`dest_ip`、`dst_ip`、`target_ip` |
| `className` | `event_type`、`category`、`type`、`action` |
| `ruleName` | `rule`、`rule_name`、`signature`、`detection` |
| `productName` | `product`、`product_name`、`source`、`log_source` |
| `processName` | `process_name`、`process.name`、`proc.name`、`comm` |
| `processPath` | `process_path`、`Image`、`NewProcessName`、`exe`、`process.executable` |
| `processCommandLine` | `command_line`、`CommandLine`、`cmdline`、`process.command_line`、`proc.cmdline`、`process` |
| `parentProcessName` | `parent_process_name`、`process.parent.name`、`proc.pname` |
| `parentProcessPath` | `parent_process_path`、`ParentImage`、`ParentProcessName`、`process.parent.executable` |
| `parentProcessCommandLine` | `parent_command_line`、`ParentCommandLine`、`process.parent.command_line`、`proc.pcmdline` |

表示嚴重程度的字詞會變成 OCSF 等級：`info` 讀作 Informational，`warning` 讀作 Low，`error` 讀作 Medium，`alert` 讀作 Critical，`emergency` 讀作 Fatal。

### 用 Fluent Bit 轉送

若要傳送你已經在收集的安全性日誌，例如 auditd、syslog 或 Falco，請為 Fluent Bit 新增一個 `http` 輸出：

```ini title="fluent-bit.conf"
[OUTPUT]
    Name             http
    Match            security.*
    Host             oneuptime.com
    Port             443
    tls              On
    URI              /security-events/v1/ingest
    Format           json
    compress         gzip
    Json_date_key    timestamp
    Json_date_format iso8601
    Header           x-oneuptime-token YOUR_INGESTION_TOKEN
    Header           x-oneuptime-service-name my-security-source
    Retry_Limit      5
```

**連線** 下的 **設定指南** 頁面提供這些程式碼片段，並已填入你自己的主機和金鑰。

### 在日誌中尋找安全性事件

**連線** 頂端的 **你的日誌** 會把您已經傳送到 OneUptime 的日誌變成一個來源。開啟 **在日誌中尋找安全事件** 後，專案的新日誌每分鐘都會被讀取，其中的每次 SSH 或 Windows 登入、sudo 命令、雲端稽核記錄、安全性產品的 CEF 或 LEEF 記錄、Palo Alto Networks、FortiGate 或 Cisco ASA 防火牆的記錄、Kubernetes 稽核記錄、Web 攻擊和敏感檔案請求都會儲存為安全性事件。各類內容的範圍請參閱 [安全性入門](/docs/telemetry/security-getting-started#在日誌中尋找安全性事件)。

每一類都以一般日誌的形式到達 OneUptime：

| 類型 | 從哪裡傳送 |
| --- | --- |
| SSH 登入、sudo | Linux 機器的 journal 或驗證日誌，使用 [OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 傳送 |
| Windows 事件 | 機器上收集器的 `windowseventlog` 接收器，或把每個事件寫成 JSON 的轉送程式，例如 NXLog 或 Winlogbeat。新增到 OneUptime 的 [主機](/docs/telemetry/hosts) 也會讀取它上面的 Sysmon、Microsoft Defender 與 PowerShell |
| AWS CloudTrail | 傳遞到 CloudWatch Logs 的追蹤，由收集器的 `awscloudwatch` 接收器讀取；對於在 **雲端** 下連線的帳戶，也可以用 [雲端稽核日誌](#讀取雲端帳戶的稽核日誌) |
| Google Cloud 稽核日誌 | 指向 Pub/Sub 的日誌接收器（sink），由收集器的 `googlecloudpubsub` 接收器以 `encoding: raw_text` 讀取；對於在 **雲端** 下連線的專案，也可以用它的 [串流](/docs/telemetry/cloud-streaming-google-cloud) 或 [雲端稽核日誌](#讀取雲端帳戶的稽核日誌) |
| Azure 活動與 Entra ID 日誌 | 串流到 Event Hub 的診斷設定，由收集器的 `azureeventhub` 接收器以 `format: raw` 讀取，或傳送到已連線訂用帳戶的 [串流](/docs/telemetry/cloud-streaming-azure) 的事件中樞；對於在 **雲端** 下連線的訂用帳戶的活動記錄，也可以用 [雲端稽核日誌](#讀取雲端帳戶的稽核日誌) |
| Azure Key Vault、Storage 與 SQL 日誌 | 資源上串流到 Event Hub 的診斷設定，由收集器的 `azureeventhub` 接收器以 `format: raw` 讀取；或已連線訂用帳戶的 [串流](/docs/telemetry/cloud-streaming-azure) 的診斷設定，需包含日誌。請參閱 [Azure 資源本身的稽核日誌](#azure-資源本身的稽核日誌) |
| OpenStack 稽核軌跡 | 雲端的通知與稽核過濾器以 `driver = log` 送到其日誌，由代理程式的 [日誌設定檔](/docs/telemetry/openstack#誰做了什麼) 讀取 |
| CEF、LEEF | 產品的 syslog，由 [rsyslog](/docs/telemetry/syslog) 轉送 |
| Palo Alto Networks、FortiGate、Cisco ASA | 防火牆本身的 syslog，由 [rsyslog](/docs/telemetry/syslog) 轉送 |
| Kubernetes 稽核日誌 | API 伺服器的稽核日誌檔案，由收集器的 `filelog` 接收器讀取 |
| Web 攻擊 | Web 伺服器的存取日誌，或 HAProxy 自己的日誌，由收集器的 `filelog` 接收器讀取 |

在 **你的日誌** 上，每一類都會顯示上次找到它的時間，**檢查一行日誌** 則會在任何日誌到達之前，顯示你貼上的一行會變成什麼。OneUptime 會像掃描讀取你的日誌那樣，結合你的[受信任的代理伺服器](#受信任的代理伺服器)和存取日誌的設定來讀取這一行，所以它指出的用戶端與儲存的事件將指出的相同，並且不儲存任何內容。

安全性產品寫入日誌的威脅，例如 CEF 或 LEEF 的發現，或 Palo Alto Networks、FortiGate 或 Cisco ASA 的威脅，會像已連線產品的警示一樣開啟 [案件](/docs/telemetry/security-cases)，並提高它所指的使用者、主機或位址的風險。**你的日誌** 上的 **從以下等級開啟案例** 決定從哪個嚴重程度開始：預設為 **高及以上**，你也可以選擇其他等級或 **從未**。該產品的登入和被封鎖的連線仍然是事件，供你的規則讀取。

透過兩條途徑到達 OneUptime 的記錄只會儲存一次：例如由其連線讀取、又由 Azure 匯出到您的日誌中的 Microsoft Entra ID 登入，同時出現在您的日誌和已連線 AWS 帳戶稽核日誌中的 CloudTrail 記錄，或由雲端帳戶的串流傳送、**雲端稽核日誌** 也會讀取的稽核記錄。

#### Azure 資源本身的稽核日誌

Key Vault、儲存體帳戶和 Azure SQL 資料庫各自保留一份自己的稽核日誌，記錄每個要求。只有安全性團隊會查看的內容才會成為安全性事件：

| 資源 | 會變成安全性事件的內容 |
| --- | --- |
| Key Vault（`AuditEvent`） | 保存庫拒絕的要求；被讀取的機密；機密、金鑰、憑證或保存庫本身被刪除、清除或備份；其存取原則被變更；以及其所保存內容的變更。不包括每個 Azure SDK 用戶端為了得知租用戶而在不帶權杖的第一次呼叫中收到的 401：Key Vault 會把它記錄在其 `Authentication` 作業下 |
| 儲存體帳戶（`StorageRead`、`StorageWrite`、`StorageDelete`） | 因缺少權限而被拒絕的要求；完全不帶任何認證而被處理的要求，靜態網站的頁面和 CORS 預檢除外；容器、檔案共用、佇列或資料表的存取清單被變更，或其中之一被整個刪除；以及由共用存取簽章（SAS）簽署的寫入或刪除。不包括成功的讀取，透過 SAS 的讀取也不例外 |
| Azure SQL（`SQLSecurityAuditEvents`） | 失敗的登入；新連線上的登入，而非集區連線的重複使用；權限的授予、拒絕或撤銷，角色成員或密碼的變更，模擬，以及登入名稱、使用者或角色的建立、變更或卸除；以及權限檢查失敗的動作。不包括批次，它佔了稽核的絕大部分 |

儲存體帳戶記錄的內容大多是成功的讀取：大多數應用程式都透過 SAS 把檔案交給瀏覽器。這些讀取會完整保留在日誌中，位於該帳戶的 **日誌** 索引標籤上：在那裡搜尋 `"type":"SAS"`，即可查看共用存取簽章讀取了什麼。每個事件都透過 ID 指向其資源，儲存體服務的事件還會指向其帳戶，因此它會顯示在該資源的 **安全事件** 頁面上；抵達兩次的記錄只會儲存一次。

### 讀取雲端帳戶的稽核日誌

[在 **雲端** 下連線的](/docs/telemetry/cloud-accounts) AWS 帳戶、Google Cloud 專案或 Azure 訂用帳戶不需要日誌管線。在 **連線** 的 **你的 OneUptime 資料** 下開啟 **雲端稽核日誌** 後，每次讀取帳戶都會把它的稽核日誌保存為安全性事件：

| 雲端 | 讀取的內容 |
| --- | --- |
| AWS | 帳戶使用的每個區域中會變更內容的 CloudTrail 管理事件：主控台登入、變更，以及被 AWS 拒絕的呼叫 |
| Google Cloud | Admin Activity 稽核日誌：對資源及其存取權限的變更，以及被 Google 拒絕的呼叫 |
| Azure | 活動記錄：訂用帳戶中的變更、失敗的作業、Azure Policy 的拒絕以及 Defender for Cloud 警示 |

- 每筆記錄的讀取方式與 **你的日誌** 從管線讀取它的方式相同，因此規則庫中的 CloudTrail、Google Cloud 與 Azure 規則都能比對它。
- 事件以儲存時的時間為時間戳記，記錄本身的時間保存在 `oneuptime.cloud.record_time` 中：稽核日誌會晚幾分鐘到達 OneUptime，而規則依事件的時間讀取事件。
- 帳戶本身的讀取只帶來這些：資料事件、Data Access 日誌與 Microsoft Entra ID 的日誌仍然需要 **你的日誌** 或 [連線](/docs/integrations/microsoft-entra-id)。
- 每個事件都透過雲端資源自己的 ID（ARN、Azure 資源 ID、Google Cloud 資源名稱）指向其記錄所涉及的雲端資源，因此會顯示在每個資源的 **安全事件** 頁面上；一旦無伺服器函式的遙測設定了 `cloud.account.id` 和 `cloud.region`，也會顯示在該函式的頁面上。

### 網路流量中 OneUptime 自有的探測器

在 **連線** 的 **你的 OneUptime 資料** 下開啟 **網路流量** 後，會從你的網路裝置匯出的流量中尋找連接埠掃描、網路掃描、與已知惡意位址的流量以及向外的大量傳輸。探測器自己的工作在那裡看起來像一次掃描：透過 SNMP 輪詢 40 台裝置，每五分鐘會觸及 40 台主機的 161 連接埠。因此，OneUptime 自有探測器的流量中，恰好是該探測器被設定去做的那部分會另行保存：

- 它輪詢的網路裝置：ping，以及到其連接埠的 SNMP；
- 它每次探索的範圍，在掃描執行期間；
- 它的監測器檢查的主機和連接埠。

這些流量保存為一個註明該探測器的資訊級事件 `oneuptime-probe-traffic`，沒有任何規則讀取它。**網路流量** 會顯示過去一天另行保存了多少，並附有 **查看**。來自探測器位址的其他流量都和任何人的流量一樣計數，超出探測器工作範圍的掃描會被回報，並註明該探測器。探測器由它簽入時使用的位址，以及它每次簽入時列出的自身網路介面位址來識別。不使用主機網路的自訂探測器，例如 Kubernetes Pod 或 Docker 橋接網路上的容器，也由 `PROBE_HOST_IP_ADDRESSES` 告訴它的主機位址來識別：在它取得這些位址之前，它的輪詢會從一個無法識別它的位址離開，並被回報為掃描。請參閱 [探測器回報時傳送的內容](/docs/probe/custom-probe#探測器回報時傳送的內容)。

### 連線安全性產品

**連線** 會替你輪詢安全性產品，並把它的新記錄匯入為安全性事件。連線會保存產品的設定和加密的認證資訊；工作程序會依你設定的間隔輪詢它，並略過已經匯入過的記錄。已儲存的憑證只會傳送到輸入時指定的位址：變更伺服器、區域或租用戶時會要求再次輸入。

| 產品 | 匯入內容 | 設定指南 |
| --- | --- | --- |
| Google SecOps (Chronicle) | 規則偵測、精選偵測和警示，作為 Detection Finding | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | 事件（incident），作為 Incident Finding | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | 警示，作為 Detection Finding | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | 警示，作為 Detection Finding | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable 事件或任意搜尋，作為 Detection Finding | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | 偵測警示，作為 Detection Finding | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Finding，作為 Detection Finding 和 Compliance Finding | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | 登入、MFA、帳戶和原則事件 | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | 登入、目錄變更和風險偵測，可選的失敗的背景和應用程式登入，以及 Microsoft 365 稽核日誌中的郵件轉寄、共用和網路釣魚判定 | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | 登入、Google 自身的偵測、管理員變更和應用程式授權，以及雲端硬碟中的共用 | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | 其防火牆在邊緣封鎖、質詢和記錄的請求，作為 HTTP Activity | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | 其通知外掛程式傳送的警示，作為 Detection Finding，以及對你封鎖的位址的封鎖 | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | 透過 JSON Webhook 推送的容器執行階段警示與 CVE 掃描報告，以及透過劇本隔離容器 | [NeuVector](/docs/integrations/neuvector) |

- 產品本身的警示，只要等級達到或高於 **開啟案例的起始嚴重程度**（預設為 **高及以上**，你也可以選擇其他等級或 **從未**），就會開啟 [案件](/docs/telemetry/security-cases)，並依它們涉及的使用者、主機或位址分組。
- 連線依產品建立記錄的時間讀取記錄，而不是依記錄所描述活動的時間。每小時執行一次的 SIEM 規則會在它符合的事件之後很久才建立偵測，這些偵測仍然會被匯入。
- 第一次輪詢會回溯 24 小時，所以新連線會立即顯示最近的記錄。
- CrowdSec 連線永遠不會被輪詢：CrowdSec 每產生一則警示，就透過連線所在列中 **傳送警示** 提供的通知立即傳送。
- 連線所在列中的 **測試連線** 會檢查對產品的存取，以及 OneUptime 自己的工作程序是否在執行，不會匯入任何內容。**立即執行** 會立即輪詢。

## 事件包含什麼

每個事件都會與型別化欄位和來源承載資料一起儲存：

| 群組 | 欄位 |
| --- | --- |
| 分類 | `categoryName`、`className`、`activityName`、`statusName`，以及它們的 OCSF ID（`categoryUid`、`classUid`） |
| 嚴重程度 | `severityName`，值為 Unknown、Informational、Low、Medium、High、Critical、Fatal 或 Other 之一，以及 `severityId` |
| 誰做的 | `principalUser`、`principalHost`、`principalIp`、`principalProcess` |
| 涉及了什麼 | `targetUser`、`targetHost`、`targetIp`、`targetPort`、`targetResource` |
| 處理程序 | `processName`、`processPath` 和 `processCommandLine`：在處理程序活動事件中是被啟動、開啟、注入或結束的處理程序，其他事件中是執行動作的處理程序。`parentProcessName`、`parentProcessPath` 和 `parentProcessCommandLine`：啟動它的處理程序 |
| 來源 | `productName`、`vendorName`、`ruleId`、`ruleName`、`eventUid` |
| 內容 | `message`、`mitreTactics`、`mitreTechniques` 和 `observables`：從事件中擷取出的每個使用者、主機、IP 位址、網域和雜湊 |
| 屬性 | 完整的來源承載資料，展平為以點分隔的鍵 |

在 OneUptime 14.0.84 之前儲存的事件，處理程序欄位為空，只以 `principalProcess`（執行動作的處理程序）記錄其處理程序。之後不會補齊：在保留期結束之前，它們保持儲存時的內容。

### 事件指明的位址

只有當請求的傳送者無法寫出某個位址時，事件才會把它指明為請求的來源。這個位址是經過驗證的，它會成為事件的 **來源 IP**：偵測規則會計算它，威脅情報會比對它，案件的 **回應計畫** 會建議封鎖它。請求指明的其他任何位址都只是聲稱的：事件把它保留為 **聲稱的 IP**，任何功能都不會計算或封鎖它。

- 連線本身的位址是經過驗證的：伺服器跨度的 `network.peer.address`、Web 伺服器存取日誌行的第一個欄位，或 HAProxy 在自己的日誌行中最先寫下的用戶端。沒有人能把它寫進請求。
- 在你信任的代理伺服器之後，連線的位址是代理伺服器的位址，用戶端是代理伺服器在 `X-Forwarded-For` 中轉送的位址。每個代理伺服器都會附加它接受連線時的位址，所以 OneUptime 從右往左讀取這個標頭，取第一個不是你信任的代理伺服器的位址。傳送者在標頭中寫的內容落在它的左邊，仍然只是聲稱。
- 請求對自身指明的位址是聲稱的：檢測從標頭左側填入的 `client.address`、`X-Forwarded-For` 的其餘部分，以及 `Forwarded`。

聲稱的位址永遠不會從案件中被封鎖：任何人都可以傳送 `X-Forwarded-For: 192.0.2.44`，封鎖會把 192.0.2.44 背後的人擋在外面。只有聲稱位址的事件，其 **回應計畫** 會請你到負載平衡器或防火牆的日誌中尋找真實位址。

如果事件的用戶端是由你信任的代理伺服器轉送的，事件會以 **轉送代理伺服器** 列出它經過的代理伺服器：按 `X-Forwarded-For` 列出的順序，連線本身的位址排在最後。它們記錄在 `oneuptime.request.forwarded_by` 中，**檢查一行日誌** 會說明每一個受信任的原因。

為了讓位址經過驗證，請在應用程式的伺服器跨度上記錄兩樣東西：連線本身的位址 `network.peer.address`，OpenTelemetry 的 HTTP 檢測會設定它；以及在代理伺服器之後的 `X-Forwarded-For` 標頭，把它加入 `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST` 後，檢測會把它記錄為 `http.request.header.x-forwarded-for`。JSON 存取日誌的讀取方式相同：它的用戶端欄位（例如 `remote_addr`）是連線的位址，它的 `http_x_forwarded_for` 欄位是標頭。

#### 受信任的代理伺服器

當代理伺服器的位址屬於以下之一時，安全事件會信任它所說的用戶端：

| 受信任的 | 原因 |
| --- | --- |
| 列在 **受信任的代理伺服器** 中 | 你列出了它 |
| 在你連線的邊緣網路公布的位址範圍中，例如 [Cloudflare](/docs/integrations/cloudflare) | 連線存在期間 |
| 你自己的應用程式負載平衡器之一：它的公開位址、AWS 負載平衡器自己的私有位址、Azure Application Gateway 的子網路，或者只有你的 Application Load Balancer 從中連線的 Google Cloud 僅限代理的子網路 | 除非你關閉 **你的負載平衡器** |
| 你的 Google Cloud Application Load Balancer 之後的 Google 前端之一 | 隨你的負載平衡器一起信任，除非你的某個 TCP 或 SSL 代理負載平衡器也從這些前端連線 |
| 私有、迴路或連結本機位址，例如 `10.0.0.5` | **私有位址** 開啟期間 |

你的負載平衡器中在 TCP 層運作的那些，其連線來源位址一律不受信任，即使已列出也是如此：請參閱[在 TCP 層運作的代理伺服器](#在-tcp-層運作的代理伺服器)。

**安全事件 → 連線 → 更多設定** 中有 **受信任的代理伺服器**（你填寫的清單）和 **自動信任**（顯示其餘受信任的項目及原因）。當沒有其他項目信任某個代理伺服器時，請把它列在 **受信任的代理伺服器** 中，每行一個位址或範圍：例如你沒有連線的 CDN、經由網際網路到達你的應用程式的負載平衡器、在有公開位址的伺服器上位於你的應用程式前面的 nginx 等反向代理伺服器，或者在 **私有位址** 關閉期間，你網路內的 HTTP 代理伺服器，例如你的入口。在你列出之前，經過它的每次攻擊都會被歸咎於代理伺服器。比代理伺服器的範圍更寬的範圍（例如 `0.0.0.0/0`）會被拒絕：它會信任所有位址，這樣任何人都能選擇攻擊被歸咎於哪個位址。專案擁有者、專案管理員或安全性管理員可以編輯該清單，每次變更都會記錄在專案的[稽核日誌](/docs/configuration/audit-logs)中。

你自己的應用程式負載平衡器是你[連線的雲端帳戶](/docs/telemetry/cloud-accounts)列出的那些：AWS Application Load Balancer、所有接聽程式都是 HTTP 或 HTTPS 的 AWS Classic Load Balancer、Google Cloud Application Load Balancer 和 Azure Application Gateway。每一個都會把它轉送的用戶端加到 `X-Forwarded-For`，並且每一個都依它存取你的應用程式時所用的位址受到信任，這樣經過它的攻擊就一律不會被歸咎於負載平衡器：

- 它的公開位址。Google Cloud 負載平衡器會在用戶端位址之後附加自己的位址，Application Gateway 會從自己的位址連線公開後端。
- AWS 負載平衡器自己的私有位址，它從這些位址存取你的應用程式：即它在其子網路中的網路介面。這些子網路中的其他任何東西都不受信任。OneUptime 以 `ec2:DescribeNetworkInterfaces` 讀取它們；如果 **自動信任** 顯示某個負載平衡器的私有位址無法讀取，請重新執行你的 AWS 連線的設定指令。負載平衡器的新位址會在下一次讀取其雲端帳戶後受到信任。
- Azure Application Gateway 的子網路，其中只能放應用程式閘道，並且只在其中的每個閘道都轉送 HTTP 時才受信任。具有 TCP 或 TLS 接聽程式的閘道會原樣傳遞用戶端寫入的內容，所以它的子網路和公開位址都不受信任。

**自動信任** 中的 **你的負載平衡器** 會列出它們，專案擁有者、專案管理員或安全性管理員可以關閉它。

在 Google Cloud 全球外部應用程式負載平衡器或傳統版負載平衡器之後，到你的應用程式的連線來自 Google 的前端，而不是負載平衡器自己的位址。因此，只要某個已連線的 Google Cloud 專案中有這樣的負載平衡器，安全事件也會信任這些前端的位址範圍：`35.191.0.0/16`、`130.211.0.0/22` 和 `2600:2d00:1:1::/64`，與 Google 的[負載平衡防火牆規則](https://cloud.google.com/load-balancing/docs/firewall-rules)列出的一致。**你的負載平衡器** 會在清單的最後一行顯示它們，以及帶來它們的負載平衡器，它的開關也會關閉它們。Google 之外沒有人會從這些範圍連線，信任它們也不會讓任何人能冒稱用戶端：經過別人負載平衡器的請求，其 `X-Forwarded-For` 以該負載平衡器的位址結尾，而它不是你的，所以事件會指出這個位址。但 Google 的 TCP 和 SSL 代理負載平衡器也從相同的範圍連線，並按用戶端傳送的原樣傳遞請求，所以只要你有這樣的負載平衡器，或者沒能列出全部負載平衡器，這些範圍就不受信任，該行會說明原因。如果這樣的負載平衡器位於你尚未連線的 Google Cloud 專案中，請連線該專案，或關閉 **你的負載平衡器**。本文件的舊版本曾建議把 `35.191.0.0/16` 和 `130.211.0.0/22` 列在 **受信任的代理伺服器** 中：只要你的某個 TCP 或 SSL 代理負載平衡器從這些範圍連線，即使已列出，它們也不受信任，**受信任的代理伺服器** 會針對你列出的每個包含它們的範圍發出警告。你可以把它們從清單中移除：在安全的時候，**你的負載平衡器** 會信任它們。

你的其他任何東西都不會被自動信任：不包括你的主機、Kubernetes 節點、探測器或虛擬機器、NAT 閘道，以及 Network、Gateway 或 Azure 負載平衡器。它們不轉送任何人，或者原樣傳遞請求，所以在上面執行的任何東西都可能冒稱任何用戶端：監控帶著自己的標頭發出的請求、一個 Pod、閘道後面的一台筆記型電腦。如果其中一個是你的代理伺服器，請把它加入 **受信任的代理伺服器**。Kubernetes 入口會作為它實際所是的負載平衡器受到信任：GKE 入口是 Google Cloud Application Load Balancer，AKS 的 Application Gateway 入口是 Application Gateway，類別為 `alb` 的 EKS 入口是 AWS Application Load Balancer。叢集內的入口控制器從私有位址轉送，私有位址在 **私有位址** 開啟期間受信任；關閉期間，請列出它的位址。

對其中任何一項的變更會在一分鐘內生效，新的負載平衡器會在五分鐘內受到信任。

#### 在 TCP 層運作的代理伺服器

在 TCP 層運作的代理伺服器不會向 `X-Forwarded-For` 加入任何內容：它會傳遞用戶端寫入的標頭，而你的應用程式看到的連線來自該代理伺服器。如果信任它，用戶端就可以選擇攻擊被歸咎於哪個位址，並讓別人的位址被封鎖。例如未啟用用戶端 IP 保留的 AWS Network Load Balancer、Google Cloud 的代理 Network Load Balancer、`mode tcp` 下的 HAProxy、nginx 的 `stream` 模組，以及使用 `externalTrafficPolicy: Cluster` 的 Kubernetes Service，後者會從某個節點的位址把每個連線交給你的入口。

OneUptime 會找出你的[連線的雲端帳戶](/docs/telemetry/cloud-accounts)中列出的這類代理伺服器，並且一律不信任它們連線所用的位址，即使 **受信任的代理伺服器** 列出了這些位址：

- Google Cloud 區域或跨區域代理 Network Load Balancer：其所在區域和 VPC 網路的僅限代理的子網路，那裡的所有負載平衡器共用該子網路，依它的 IPv4 範圍，以及子網路為雙重堆疊時它的 IPv6 範圍。只要只有你的 Application Load Balancer 使用某個僅限代理的子網路，其中就不可能有其他東西，它會作為它們的子網路受到信任。
- Google Cloud 全球外部或傳統版代理 Network Load Balancer：Google 的前端。
- 不保留用戶端自己位址的 AWS Network Load Balancer，從它自己的位址連線，它的每個子網路中各有一個這樣的位址，因此這些子網路中你的其他任何代理伺服器仍受信任：其目標群組以 TCP 或 TLS 指向執行個體或 IP 位址，並且關閉了用戶端 IP 保留（除非你開啟，IP 目標預設為關閉）；雙重堆疊的，會從自己的位址把 IPv6 用戶端交給 IPv4 目標；或者 OneUptime 無法讀取其目標群組的。在無法讀取它自己的位址期間，它的子網路都不受信任。
- 具有 TCP 或 SSL 接聽程式的 AWS Classic Load Balancer，從它所在的子網路連線。
- 具有 TCP 或 TLS 接聽程式的 Azure Application Gateway：它的子網路和公開位址。

**自動信任** 會在 **即使列出也不受信任** 下列出它們，並逐一說明原因。在這樣的負載平衡器之後，請在連線上保留用戶端自己的位址：開啟用戶端 IP 保留，或在前面放置 Application Load Balancer。AWS 負載平衡器會隨你的雲端帳戶的資產清單一起讀取，所以變更會在下一次讀取後顯示。

對於 OneUptime 看不到的代理伺服器，請在 **自動信任** 中關閉 **私有位址**。關閉後，只有列在 **受信任的代理伺服器** 中或屬於你的某個負載平衡器的私有位址才受信任，所以請先列出你網路內的 HTTP 代理伺服器：在你列出之前，經過它的每次攻擊都會被歸咎於它。新專案開始時 **私有位址** 是關閉的。在此之前建立的專案會像以前一樣繼續信任私有位址：**自動信任** 會說明這樣做的風險，安全事件的 **概覽** 也會向有權變更它的人說明一次，直到它被關閉或有人隱藏該通知。專案擁有者、專案管理員或安全性管理員可以切換它，每次變更都會記錄在專案的稽核日誌中。

無論你如何選擇，如果某個位址經由一個既未列出、也不屬於你的負載平衡器的私有位址而來，它就一律不會被自動封鎖：[自動回應](/docs/telemetry/security-automatic-response)會把它交給人來處理，劇本的 **封鎖位址** 步驟會等待核准（即使該步驟關閉了核准），並指出該位址經由的代理伺服器。案例的 **回應計畫** 會在該位址的封鎖旁說明這一點：它經由哪個代理伺服器而來、OneUptime 為什麼不信任該代理伺服器，以及如何列出它。從那裡封鎖它的人自行決定。如果你的應用程式前面是你自己的私有 HTTP 代理伺服器，請把它列在 **受信任的代理伺服器** 中，自動回應就會依據它轉送的內容採取行動。

#### 以 X-Forwarded-For 結尾的存取日誌

在負載平衡器之後，許多 Web 伺服器會把轉送的位址記錄在最後，就像 nginx 自己的 `main` 格式那樣：

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

一行日誌從不說明它的欄位是什麼，所以只有在你開啟 **更多設定** 下 **存取日誌** 中的 **日誌以 X-Forwarded-For 結尾** 之後，它的最後一個欄位才會被讀作 `X-Forwarded-For`，而且只在以下情況下：

- 該行的第一個欄位是你信任的代理伺服器：直接到達你的 Web 伺服器的用戶端的行屬於該用戶端；
- 採用 combined 格式，使用者代理程式之後恰好有一個帶引號的欄位，且其後沒有任何內容；
- 該欄位是 `-`，或者是最後一個位址不帶連接埠的位址清單。

如果你的格式以另一個包含位址的標頭結尾（例如 `X-Real-IP`），或者你的 Web 伺服器寫入標頭時不跳脫其中的引號（例如 Express 的 `morgan`），請保持關閉：否則請求自己的使用者代理程式就能加入一個欄位。JSON 存取日誌不需要這個開關，因為它的欄位是有名稱的。

#### 你自己的日誌格式

如果你的 Web 伺服器沒有把 `X-Forwarded-For` 放在最後，請提供它們的格式：**更多設定** 下 **存取日誌** 中的 **日誌格式**。依照 `nginx.conf` 中的寫法貼上你的 nginx `log_format`，或從已知格式開始：nginx 的 `main` 或 ingress-nginx 的 `upstreaminfo`。例如，下面的格式在標頭之後記錄每個請求花費的時間：

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

符合你的格式的每一行都按欄位讀取：發起連線的位址取自 `$remote_addr`，`X-Forwarded-For` 取自 `$http_x_forwarded_for`，無論格式把它放在哪裡。它的讀取方式與任何 `X-Forwarded-For` 相同：只有在 `$remote_addr` 是你信任的代理伺服器時才讀取，並且從右往左讀。任何其他欄位都不會被當作這兩者之一，不符合你的格式的行照舊讀取，由 **日誌以 X-Forwarded-For 結尾** 決定其最後一個欄位。

- nginx 會把用戶端傳送的引號跳脫為 `\x22`，所以一行中的每個引號都屬於你的格式。引號比你的格式多的行（不跳脫引號的伺服器會寫出這樣的行，例如 `escape=none`、Express 的 `morgan`）不是你的格式的行，其中的任何內容都不會按格式讀取。
- **日誌格式** 會拒絕其 `X-Forwarded-For` 或 `$remote_addr` 無法與相鄰欄位區分開的格式，例如位於用戶端寫入的兩個欄位之間、沒有引號的標頭，並提示你替它加上引號，寫成 `"$http_x_forwarded_for"`。
- ingress-nginx 的 `upstreaminfo` 不記錄 `X-Forwarded-For`，所以每行的用戶端就是它的 `$remote_addr`。如果它前面有 Application Load Balancer 或其他 HTTP 代理伺服器，請在你的 `log-format-upstream` 中加入 `"$http_x_forwarded_for"`，以讀取它轉送的用戶端。在會原樣傳遞用戶端所寫標頭的 Network Load Balancer 之後，則不要加入。
- 當 nginx 透過它的 realip 模組或 ingress-nginx 的 `use-forwarded-headers`，自己根據 `X-Forwarded-For` 設定 `$remote_addr` 時，它會相信 `set_real_ip_from` 或 `proxy-real-ip-cidr` 指定的任何人，而 ingress-nginx 的預設值指定了所有人。請在 `$http_x_forwarded_for` 旁邊記錄真正發起連線的位址 `$realip_remote_addr`：安全事件隨後會把 `$realip_remote_addr` 讀作連線，把 `$remote_addr` 只讀作聲稱的位址，並依據你的受信任的代理伺服器作出判斷。

專案擁有者、專案管理員或安全性管理員可以提供該格式，每次變更都會記錄在專案的稽核日誌中。

#### HAProxy 自己的日誌

HAProxy 的 `option httplog` 和 `option httpslog` 日誌行會依照 HAProxy 寫下的樣子讀取，即使前面有 rsyslog 在 `/var/log/haproxy.log` 中加上的 syslog 標頭，也不需要 **日誌格式**：你為 Web 伺服器提供的格式不會改變它們的讀取方式。每個事件都會寫明用戶端、HAProxy 的回應和請求，並把前端、後端和伺服器儲存在 `haproxy.frontend_name`、`haproxy.backend_name` 和 `haproxy.server_name` 中。

- HAProxy 寫下的是連線到它的位址。在負載平衡器之後，請讓 HAProxy 改為寫下用戶端：接受負載平衡器傳來的 PROXY 協定（在其 `bind` 行上加 `accept-proxy`），或僅針對負載平衡器的連線，用 `http-request set-src` 從負載平衡器的 `X-Forwarded-For` 設定用戶端。請求攜帶的任何內容，例如 HAProxy 擷取的標頭，都不會被當作用戶端讀取。
- HAProxy 記錄的大小包含標頭，所以對 `/.env` 這類含有機密資訊的檔案回傳的 200 無法說明傳送了什麼，也不會成為事件。HAProxy 後面的 Web 伺服器的存取日誌會記錄它傳送內容的大小。

### 已被清除規則隱藏

清除或遮蓋你的日誌或追蹤的 IP 位址清理規則，會在安全性事件讀取它們之前隱藏攻擊的來源位址。事件仍會被保存，只是沒有位址；凡是原本應顯示位址的地方，它都會說明是某條清理規則隱藏了位址：

- 事件面板中的 **來源 IP** 會在可能時指出隱藏位址的規則，並連結到日誌或追蹤的 **清理規則**。旁邊的篩選器會顯示位址被清理規則隱藏的所有事件。
- **目標 IP** 在規則隱藏了連線的去向時也會這樣說明（例如防火牆的目標，或資料傳送到的地方）。旁邊的篩選器會顯示目標位址被清理規則隱藏的所有事件。
- **後續情況** 會說明請求來自被清理規則隱藏的位址，**攻擊活動** 則把這類請求歸為單獨的一列。
- 如果某個案件的所有事件都遺失了位址，它會在 **回應計畫** 中說明：它不會讓你封鎖該位址，而是讓你在負載平衡器或防火牆的日誌中找到該位址並在那裡封鎖，並提供 **開啟清理規則**。
- **概覽** 會指出隱藏安全性事件所讀取位址的規則，同樣提供 **開啟清理規則**。

執行雜湊的規則會為安全性事件保存位址，因此事件會指出該位址，除非其權杖已超過 30 天，或是在權杖有金鑰之前產生的：請參閱[清理敏感資料](/docs/telemetry/drop-filters-and-scrub-rules#清理敏感資料)。要找到這些事件，請搜尋 `@oneuptime.request.client_address_hidden:scrub-rule`。規則在位址處留下的內容（例如 `[REDACTED]`）保存在 `oneuptime.request.client_address_scrubbed` 中。對於目標位址，請搜尋 `@oneuptime.target_address_hidden:scrub-rule`。

按位址計數的偵測規則應按 `principalIp` 或 `targetIp` 計數，就像規則庫中的規則那樣：它們會指出執行雜湊的規則所產生權杖背後的位址。某種格式自身的位址欄位，例如 `openstack.audit.initiator_address` 或 `asa.src_ip`，只保存日誌寫下的位址，因此在清理規則隱藏了位址的地方，它會保持為空。

清除或遮蓋使用者的規則也會以同樣的方式隱藏使用者：凡是事件原本應指出使用者的地方，**來源使用者** 或 **目標使用者** 都會說明是某條清理規則隱藏了該使用者。在安全性事件讀取使用者的位置，執行雜湊的規則會為安全性事件保存該使用者：請求的 `enduser.id` 或 `user.id` 、AI 呼叫的使用者，以及日誌行指出的使用者，例如雲端稽核記錄的主體。因此，事件會指出權杖背後的使用者，關於該使用者的案件會指出該帳戶，劇本也可以像對待其他任何使用者一樣對該帳戶採取行動。規則留下的內容保存在 `oneuptime.principal_user_hashed_as` 或 `oneuptime.target_user_hashed_as` 中，方便你在只包含權杖的日誌和追蹤中找到該使用者。沒有保存使用者的權杖，例如在權杖有金鑰之前產生的權杖，仍是事件的使用者：規則會把它算作一個帳戶，任何劇本都不會對它採取行動。如果某個案件所有事件的使用者都被隱藏，它會在 **回應計畫** 中說明：它不會讓你停用該帳戶，而是讓你在身分提供者或你自己應用程式的日誌中找到該帳戶，並提供 **開啟清理規則**。

事件面板會在 **來源使用者** 和 **目標使用者** 所列使用者的下方說明這一點：日誌顯示「在日誌中雜湊為 …」，從追蹤讀取的使用者顯示「在追蹤中雜湊為 …」，其中 … 為權杖。權杖是一個連結，會在事件發生前一天到後一天的日誌或追蹤中，在讀取該使用者的欄位裡搜尋該權杖：日誌行的內文或其某個屬性，或是跨度的屬性，例如 `user.id` 或 AI 呼叫的使用者。該欄位記錄在 `oneuptime.principal_user_hashed_field` 或 `oneuptime.target_user_hashed_field` 中。應要求刪除的使用者會改為顯示 **已應請求刪除**，事件則顯示其權杖：請參閱[刪除個人](#刪除個人)。

## 探索安全性事件

**事件** 是一個與日誌和追蹤探索器類似的遙測探索器：一張依嚴重程度顯示時間窗內事件的圖表、一個面向側邊欄、事件清單，以及一個顯示所開啟事件每個欄位和屬性的面板。時間窗、篩選條件和搜尋都保存在 URL 中，所以篩選後的檢視可以分享，重新整理後也不會遺失。

### 搜尋

搜尋列使用與其他遙測探索器相同的語法（請參閱 [搜尋語法](/docs/telemetry/search-syntax)）：

| 語法 | 意思 | 範例 |
| --- | --- | --- |
| 自由文字 | 訊息中包含它 | `failed logon` |
| `"quoted phrase"` | 這些字詞連在一起 | `"brute force"` |
| `<field>:<value>` | 型別化欄位 | `severity:Critical` |
| `@<attribute>:<value>` | 來源屬性 | `@threat.matched:true` |
| `-<filter>` | 排除這一項 | `-severity:Informational` |
| `<field>:(a OR b)` | 這些值中的任一個 | `severity:(High OR Critical)` |
| `<field>:a*` | `*` 代表任意文字，`?` 代表一個字元 | `host:web-*` |
| `@<attribute>:*` | 存在該屬性 | `@threat.indicator_id:*` |
| `@<attribute>:~text` | 屬性包含該文字 | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | 該欄位在某份[監看清單](#監看清單)中 | `user:%vip_users%` |

欄位要麼是簡稱（`severity`、`class`、`category`、`activity`、`status`、`vendor`、`product`、`rule`、`user`、`host`、`ip`、`targetuser`、`targethost`、`targetip`、`processname`、`commandline`、`parentprocessname`、`observable`、`tactic`、`technique`、`requestoutcome`、`trace`、`session`），要麼是欄位本身的名稱，例如 `severityName` 或 `principalHost`。任何其他名稱都會被讀作來源屬性。`observable:<value>` 會找出提到某個值的每個事件，無論該值出現在活動的哪一方。

### 面向

側邊欄依 **來源**、**嚴重程度**、**要求結果**、**事件類別**、**類別**、**活動**、**狀態**、**供應商**、**產品**、**偵測規則**、**來源使用者**、**來源主機**、**處理程序** 和 **父處理程序** 統計時間窗內的事件。按一下某個值只保留它的事件，按一下旁邊的減號則排除它們。再按一下即可復原。圖表和每個計數描述的正是清單中的事件。

### 之後發生了什麼

從已追蹤請求中寫入的日誌行讀取的事件，會被一路追進該請求中。它的面板會說明請求走到了哪一步（**已拒絕**、**到達應用程式**、**出錯** 或 **到達資料庫**）以及是誰傳送的，並連結到它的追蹤、例外、工作階段重播以及日誌行本身。屬於某次攻擊的日誌行、追蹤和例外，也會在它們自己的頁面上說明這一點。

### 你的網站提供出去的敏感檔案

對含有機密資訊的檔案的請求，例如 `/.env`、`/.git/config`、`/.aws/credentials` 或 `wp-config.php` 的副本，如果你的網站用檔案本身回應，就是外洩：提出請求的人拿到了其中的密碼、金鑰和權杖。單頁應用程式會用自己的頁面和 200 回應它沒有的每個路徑，所以單憑 200 永遠說明不了這一點。OneUptime 會讀取回應中帶了什麼：

- 任何網頁都不會有的類型，例如 `text/plain` 或 `application/octet-stream`：檔案本身。
- 網頁，或是對並非 JSON 的檔案回傳的 JSON：你的網站自己的頁面。
- 回應是空的：沒有任何東西被拿走。
- 只有大小而沒有類型，就像 Web 伺服器存取日誌所記錄的那樣：如果沒有其他路徑得到這個大小，而且你的網站對它沒有的路徑回傳 404，就是檔案本身；如果同一個大小回應了兩個不同的路徑，就是你的網站自己的頁面。旁邊沒有其他請求的單一請求（例如掃描器單獨請求的 `/.env`），會依你的網站在過去一天內的回應來判斷。如果無法判斷，該請求不會成為事件。

被提供出去的檔案為 Critical，規則庫中的 **Sensitive file served** 會為它開啟一個案件，並提供下架該檔案、輪替其中機密資訊的步驟。這些請求每一個也都會計入 **Scanning for sensitive files**，單頁應用程式的請求也包括在內。你的網站提供的管理頁面（例如 WordPress 的）永遠不算，而 WordPress 執行的 `wp-config.php` 是你的網站自己的。Cloudflare 的防火牆事件不會說明你的來源伺服器傳送了什麼，因此 Cloudflare 放行的請求只計入掃描。事件面板會在 **後續情況** 下說明你的網站傳送了什麼。在 **Sensitive file served** 成為建議的規則之前就開啟了建議的規則、並執行其他所有建議規則的專案，已在升級時取得這條規則，**概覽** 也會說明這一點。

### Campaigns

**攻擊活動** 把每個傳送過攻擊請求的位址列為一列，包括攻擊類型、工具、傳送的請求，以及有多少請求通過。請求到達了你的應用程式的位址排在最前面。你的封鎖清單已涵蓋的列會顯示封鎖或挑戰持續到何時，並寫明涵蓋它的範圍或網路。

若要一次封鎖多個攻擊者，請選取它們所在的列並按一下 **封鎖位址**。一個對話方塊會列出它封鎖的每個位址和排除的每個位址，並說明原因：已被封鎖、你自己的位址或受保護的位址、已登入使用者在最近 30 天內用過的位址，或 OneUptime 無法檢查的位址。除非你選擇其他時長，否則封鎖 24 小時，也可以用 **改為挑戰** 改為挑戰；每個封鎖都會以你的名義進入你的[封鎖清單](/docs/telemetry/security-cases#封鎖清單)。

**依網路分組** 把同一網路的位址放在一列：如果你的 [Cloudflare](/docs/integrations/cloudflare) 連線的事件提供 ASN，就依 ASN 分組，否則 IPv4 依 /24、IPv6 依 /48 分組。ASN 的列會列出其位址傳送請求時所用的範圍。**挑戰此網路** 會在執行前說明它將做什麼、在哪裡以及持續多久：除非你選擇其他時長，否則為 24 小時；對之前挑戰過的網路，則使用階梯中的下一級。Cloudflare 把範圍放進它的挑戰清單，把 ASN 作為 IP Access Rule 保存，每個方案都有這項功能。網路所在列的 **檢視請求** 會在 **事件** 中開啟該網路傳送的內容：ASN 的列依其 Cloudflare 事件所帶的 ASN 開啟，範圍的列則以對其位址的搜尋開啟，例如 `ip:203.0.113.*`，你可以修改這個搜尋。

- 包含已登入使用者在最近 30 天內用過的位址或你自己位址的網路永遠不會被挑戰，對話方塊會寫明是誰或什麼。
- 比 /24 更寬的範圍（IPv6 為 /48）和整個 ASN 需要安全性管理員、專案管理員或專案擁有者。ASN 的列也會列出它的每個範圍，任何可以封鎖的人都可以挑戰這些範圍。
- 當 OneUptime 無法判斷誰在使用某個網路時（因為它是整個 ASN，或清理規則隱藏了用戶端位址），只有安全性管理員、專案管理員或專案擁有者在勾選表示知情後才能挑戰它。
- 當伺服器上關閉了安全性事件時，不會封鎖或挑戰任何內容。

### 關聯分析

**關聯分析** 會圍繞一個主機、使用者或 IP 位址繪製事件：在你搜尋的值周圍顯示它們的事件類別，並依最嚴重的嚴重程度標示，同一批事件中出現的其他值則顯示在外圈。按一下某個類別可以列出它的事件，按一下某個值可以接著依它進行關聯分析。**事件** 中事件面板裡的每個 observable 都可以直接在 **關聯分析** 中開啟。

## 獵捕

獵捕是對安全性事件的一次搜尋，以名稱儲存：包括搜尋列的文字、側邊欄的篩選條件，以及回溯的時間範圍。你可以一鍵再次開啟它，依排程執行它並在發現內容時通知相關人員，還可以把它找到的事件保存到案件中。

### 將搜尋儲存為獵捕

在 **事件** 中搜尋和篩選，直到清單顯示你要找的內容，然後開啟工具列上的 **獵捕** 並選擇 **另存為獵捕**。為它命名，選擇是否依排程執行，隨後會開啟它的頁面。**事件 → 獵捕** 列出專案的所有獵捕，每個都顯示其搜尋、執行頻率、通知對象，以及上次執行發現的內容；那裡的 **建立獵捕** 依你在 **事件** 中輸入的方式接收搜尋。一個專案最多可儲存 200 個獵捕。搜尋可以像 `user:%vip_users%` 那樣讀取[監看清單](#監看清單)；讀取專案中不存在的清單的獵捕會在儲存時被拒絕。

獵捕的頁面就是它的搜尋，在事件探索器中開啟。在那裡變更搜尋或篩選條件後，獵捕的頁首會提供 **儲存變更** 和 **捨棄變更**。**編輯** 可以變更它的名稱、搜尋、回溯範圍、排程和通知對象，**刪除獵捕** 在它的選單中。安全性成員以上的角色可以儲存、變更和刪除獵捕，安全性檢視者可以開啟它們。

使用事件側欄中的篩選條件儲存的獵捕，會在 **編輯** 的 **篩選器** 下依事件的樣式顯示它們，每個都帶有一個用於移除的 x。在獵捕頁面上透過側欄新增篩選條件。

### 從獵捕庫開始

**事件 → 獵捕庫** 列出針對安全團隊最常查找內容的現成獵捕，例如登入失敗、編碼的 PowerShell、AWS root 帳戶，以及在 Kubernetes Pod 中開啟的 shell。每個獵捕都會顯示它查找的內容、依你在 **事件** 中輸入的方式寫出的搜尋，以及它讀取的事件是否送達，就像 **規則庫** 對其規則所顯示的那樣。可依 **獵捕分類**、**資料** 和 **狀態** 縮小範圍，或進行搜尋。

**試試看** 會在 **事件** 中依獵捕的時間範圍開啟該搜尋，不儲存任何內容。**新增** 會立即將其儲存為專案的一個獵捕，名稱和描述使用你的語言，並且與每個新獵捕一樣不依排程執行。之後會顯示 **已新增**，**開啟** 會開啟它，你可以在那裡為它設定排程。

### 依排程執行獵捕

| 排程 | 執行方式 |
| --- | --- |
| **未排程** | 僅在你開啟時 |
| **每小時**、**每 6 小時**、**每天**、**每週** | 依該頻率自動執行 |

依排程執行的獵捕會通知你在 **通知** 中選擇的人員和團隊：至少一個，總共最多 50 個。每次執行：

- 讀取上一次執行之後、截至兩分鐘前到達的事件，無論它們何時發生，因此每個事件只會被搜尋一次，遲到的事件也一樣。第一次執行從設定排程或上次變更搜尋的時刻開始讀取；中斷之後，一次執行最多補讀比其間隔多一天的內容。發生一天多之後才到達的事件會被儲存且可以搜尋，但不會被任何執行計入。
- 依照 **事件** 列出事件的方式，精確計算其搜尋在該範圍內找到的事件，並且只讀取執行身分所屬的人員可以讀取的內容。
- 發現事件時，通知獵捕指定的人員以及其指定團隊中的成員，前提是他們可以讀取獵捕和安全性事件。

執行不會開啟案件，也不會觸發警示：應開啟案件的內容請寫成 [偵測規則](#偵測規則)。搜尋耗時過長或無法讀取事件的執行，會在獵捕上說明原因，並在一小時內從停下的位置重試。

依排程執行的獵捕以最後一次設定其排程、變更其搜尋或透過 **編輯** 儲存它的人員身分執行。API 金鑰無法設定排程。當該人員離開專案或無法再讀取安全性事件時，獵捕會顯示這個情況：開啟 **編輯** 並儲存，即可改為以你的身分執行。

### 執行歷史

每次排程執行都會保留 90 天。**執行歷史** 位於說明獵捕執行發現了什麼的那一行末尾，依從新到舊列出執行：每次執行的時間和所搜尋事件的到達時間，然後是發現了多少，並帶有 **顯示** 以在獵捕頁面上開啟正是這些事件；或者沒有發現任何內容；或者無法執行的原因。能開啟獵捕的人都能讀取它的執行。

### 誰會收到通知

通知 **獵捕發現了安全事件** 會寫明獵捕及其搜尋、執行發現的事件數量及其到達時間（使用你的時區和你在 [個人資料](/docs/introduction/your-account#編輯你的資訊) 中選擇的時間格式），並連結到正好顯示這些事件的獵捕頁面：在它們之前一天的時間範圍上加上 **到達** 篩選，移除它即可看到這段時間裡的其他所有事件；其中不包含任何事件本身的內容。每個人預設透過電子郵件和推播接收，並可在 **使用者設定 → 通知設定** 中選擇管道。與其他例行郵件一樣，它可能會被歸入 [郵件彙整](/docs/emails/notification-rollup)。

要將獵捕的發現張貼到 Slack、Microsoft Teams、Mattermost 或 Matrix，請在 **產品 → 安全事件 → 工作區 → Slack**（或 **Microsoft Teams**、**Mattermost**、**Matrix**）中，在張貼[安全案件](/docs/telemetry/security-cases#張貼到-slackmicrosoft-teamsmattermost-和-matrix-頻道)的規則下方，向 **獵捕規則** 新增規則。規則指定要張貼到的頻道（在 Microsoft Teams 中還包括聊天），以及（如有需要）它適用的獵捕，依 **獵捕名稱** 比對：名稱等於、包含、以你的文字開頭或以你的文字結尾。每當排程執行發現事件時，它會張貼該獵捕、其搜尋、事件數量和時間，並附上指向這些事件的連結，不含事件本身的任何內容。獵捕規則由可以設定安全劇本的角色設定，例如專案擁有者、專案管理員或安全性管理員。

### 將事件保存到案件

在 **事件** 或獵捕頁面中選取事件，然後選擇 **批次動作 → 新增至案例**；或者開啟一個事件並選擇 **新增至案例**。依編號或標題選擇一個未結案件。一次最多可新增 100 個事件。

OneUptime 會以你的身分重新讀取每個事件，並依原樣保存在案件的 **證據** 頁面上，因此即使事件的保留期結束，案件仍會顯示它。你無法讀取的事件不會被保存，案件中已保存的事件維持不變。從獵捕中找到的事件會註明該獵捕，**檢視事件** 會依保存時的樣子開啟它。

獵捕擁有與 OneUptime 其他部分相同的 REST API，位於 `/security-hunt` 下，`POST /security-case-evidence/add-events` 用於將事件保存到案件。獵捕的執行可在 `/security-hunt-run` 下讀取。請參閱 [API 參考](/docs/api-reference/api-reference)。

## 偵測規則

偵測規則是一條 [Sigma](https://sigmahq.io/) 規則，一種描述可疑活動的開放 YAML 格式，OneUptime 會依排程對你的事件執行它，或在每個事件到達時對它執行。符合時，它會開啟或併入一個 [案件](/docs/telemetry/security-cases)、開啟一個警示，可選擇開啟一個事件（incident），並把一個 Detection Finding 寫回安全性事件中。**規則庫** 提供可作為起點的現成規則。

```mermaid title="偵測規則如何觸發"
flowchart TB
    tick["每分鐘：執行到期的<br/>規則"] --> query["自規則上次執行<br/>以來的事件"]
    query --> count["依 Group By Field<br/>的每個值計數"]
    count --> check{"計數達到<br/>Match Count Threshold？"}
    check -->|"是"| fire["案件、警示、<br/>選用的事件<br/>和 Detection Finding"]
    check -->|"否"| wait["什麼也不做，<br/>直到下次執行"]
```

### 建立規則

:::steps
1. 開啟 **產品 → 安全事件 → 偵測 → 偵測規則** ，按一下 **建立偵測規則** 。
2. 在 **Sigma 規則** 中，把規則的 YAML 貼到 **Sigma 規則（YAML）** 中。儲存時會剖析它，所以錯誤會顯示在表單中。
3. **名稱** 會用規則的 `title` 填好：改寫它即可給規則取別的名字。新規則會直接執行；**已啟用** 在它的編輯表單中。
4. 在 **符合時** 中讓 **符合時開啟案例** 保持開啟，依規則的分組值把它的符合項目歸入案件。
5. 在 **警示和事件** 下選擇符合還會引發什麼：**建立警示**（預設）、**宣告事件**、**兩者** 或 **都不**，以及選用的 **警示嚴重性** 或 **事件嚴重性**。
6. **更多欄位** 中有 **描述**、**符合時寫入 Detection Finding**（開啟）、**即時執行**（關閉）、符合的計數方式以及 **回應步驟**：規則開啟案件時要做的事，每個步驟歸入你所選的案件回應計畫部分，最多 10 個。拖曳步驟的拖曳控點，或使用 **上移** 和 **下移**：案件的計畫會依你給定的順序顯示每個部分的步驟。請參閱 [評估設定](#評估設定)。
:::

第一條規則，符合來自 `10.x.x.x` 以外的登入失敗：

```yaml title="failed-logon-burst.yml"
title: Failed logon burst
description: Repeated authentication failures from one source.
level: high
tags:
  - attack.t1110
  - attack.ta0006
detection:
  selection:
    className: Authentication
    statusName: Failure
  filter_internal:
    principalIp|startswith: '10.'
  condition: selection and not filter_internal
```

### 規則能表達什麼

OneUptime 會執行 Sigma 的布林核心：

- 選取項目是欄位對應（每個欄位都必須符合；值清單符合其中任一個即可），或是關鍵字清單，在訊息中的任何位置符合。
- 條件用 `and`、`or`、`not` 和括號，或用 `1 of selection_*`、`all of selection_*`、`any of them` 和 `all of them` 組合選取項目。
- 欄位修飾詞：`contains`、`startswith`、`endswith`、`all`、`re`、`cased`、`gt`、`gte`、`lt`、`lte`、`cidr`、`exists`、`windash` 和讀取 [監看清單](#監看清單) 的 `expand`。除非你加上 `cased`，否則文字比較不區分大小寫。像 `observables` 這樣包含多個值的欄位，只要其中任一個比對成功就會比對成功。
- 欄位可以是型別化欄位（`principalUser`）、它在 Sigma 中的常見寫法（`CommandLine`、`src_ip`、`Hostname`），或任何屬性鍵，依它在事件中的寫法拼寫（`threat.matched`）。
- `Image` 和 `CommandLine` 讀取事件所涉及的處理程序，在處理程序啟動事件中即被啟動的處理程序（`processPath`、`processCommandLine`），`ParentImage` 和 `ParentCommandLine` 讀取啟動它的處理程序（`parentProcessPath`、`parentProcessCommandLine`）。`principalProcess` 是執行動作的處理程序，在處理程序啟動中即父處理程序。
- `level` 設定嚴重程度：`informational`、`low`、`medium`、`high` 或 `critical`，缺少時為 `medium`。`tags` 中的 ATT&CK ID（`attack.t1110`、`attack.ta0006`）會填入偵測結果的 MITRE 欄位。

像 `| count() by principalIp > 5` 這樣的彙總會在儲存時遭到拒絕：請改用 [關聯規則](#關聯規則)，或 **分組欄位** 和 **符合次數閾值** 。`logsource` 只有說明作用，不會縮小任何範圍：請把這種篩選放進選取項目，例如 `className: Authentication`。`timeframe` 會被忽略，因為規則的間隔決定了它的時間窗。

### 關聯規則

[Sigma 關聯](https://sigmahq.io/docs/meta/correlations.html) 在多個事件一起出現時觸發，而不是在單一事件上。把它和它讀取的規則一起貼到 **Sigma 規則（YAML）** 中，作為以 `---` 分隔的 YAML 文件，或依 Sigma 的 `name` 或 `id` 指定專案中已有的規則。**規則庫** 中有現成的規則，例如登入失敗後緊接一次成功登入。

| 類型 | 觸發條件 | 顯示為 |
| --- | --- | --- |
| `event_count` | 一個群組在 `timespan` 內達到一定數量的事件 | 事件數 |
| `value_count` | 一個群組在 `timespan` 內出現某欄位一定數量的不同值 | 不同值 |
| `temporal` | 在 `timespan` 內同一群組的每條規則都符合，順序不限 | 同時發生的事件 |
| `temporal_ordered` | 在 `timespan` 內同一群組的規則依順序符合 | Sequence |
| `new_value` | 一個群組出現了它在 `timespan` 內沒有出現過的欄位值 | First seen |

```yaml title="failed-then-success.yml"
title: Failed sign-ins, then a success from the same address
level: high
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
```

- 群組是 `group-by` 欄位的值，例如一個位址。計數是滾動的：被兩次執行分開的一陣突發，在其 `timespan` 內仍會被完整計數，該時間跨度最長 24 小時。
- `new_value` 是 OneUptime 自有的類型，因為 Sigma 沒有「首次出現」關聯：它會與最多 30 天的歷史比較。`value_sum`、`value_avg`、`value_percentile` 和 `value_median` 會在儲存時遭到拒絕。
- **偵測規則** 的 **類型** 欄會寫出每條規則的種類，表單會用一句話說明規則在找什麼。

### 評估設定

| 欄位 | 作用 |
| --- | --- |
| **評估間隔（分鐘）** | 規則執行的頻率：整數分鐘，1 到 1440。新規則的表單從 5 開始。即時執行時，它是計數規則所讀時間窗的長度。 |
| **即時執行** | 新規則預設關閉。開啟後，規則在每個事件到達時檢查它，而不是每個間隔檢查一次；請參閱 [即時規則](#即時規則)。 |
| **分組欄位** | 選用。此欄位值相同的符合，例如 `principalHost`，會一起計數、一起發出警示、一起去重：每台主機一個警示，而不是成百上千個。 |
| **去重計數欄位** | 選用。統計此欄位不同值的數量，而不是符合的事件數。空值不計入。 |
| **符合次數閾值** | 只有當一個群組在規則間隔的一個時間窗中的計數達到這個數字時才會觸發：1 到 1000000，設為 1 時任何符合都會觸發。 |

Group By 和 Distinct Count 使用與規則相同的欄位名稱。有了它們，閾值的意思就是「同一個對象、在一個時間窗中、達到這麼多」，不需要再在上面疊加監測器：

| 目標 | Group By Field | Distinct Count Field | 閾值 |
| --- | --- | --- | --- |
| 對任何符合發出警示 | 空白 | 空白 | 1 |
| 每台主機一個警示 | `principalHost` | 空白 | 1 |
| 暴力破解：來自同一個 IP 的 5 次登入失敗 | `principalIp` | 空白 | 5 |
| 密碼噴灑：同一個 IP 在 5 個不同帳戶上失敗 | `principalIp` | `principalUser` | 5 |
| 連接埠掃描：同一個 IP 存取 20 個不同連接埠 | `principalIp` | `targetPort` | 20 |

設定了 **分組欄位**、並且一個群組中需要不只一個事件的規則（閾值大於 1，或設定了 **去重計數欄位**），會排除其欄位沒有值的事件：如果計算它們，它們會全部合計為同一個值，每次沒有位址的登入失敗都會算作同一個 IP 位址。對每個事件觸發的規則會繼續對它們觸發。**偵測規則** 會在規則名稱下方顯示過去一天符合的事件中有多少無法計算，這一行可以開啟原因：多少沒有值，其中多少被清理規則隱藏，並附有 **開啟清理規則**。符合的事件一個都無法計算的規則無法觸發，其 **狀態** 顯示 **需要注意**。**在過去的事件上執行** 會對它讀取的時間範圍說明同樣的情況。

### 規則何時執行

OneUptime 每分鐘檢查一次已啟用、且自上次執行以來已經過了間隔時間的規則。每次執行會讀取在上次執行與兩分鐘前之間抵達 OneUptime 的事件，無論它們發生在何時，然後繼續往前。這兩分鐘為仍在寫入的事件保留餘裕：

- 計數規則與關聯規則在與間隔一樣長的時間窗中計數，時間窗依時鐘首尾相接：間隔為 10 分鐘時，09:58 和 10:01 的失敗落在不同的時間窗中、被分開計數，所以選擇閾值時請保留餘裕。
- 出現空檔之後，例如工作程序中斷或規則重新開啟，下一次執行會涵蓋整個空檔，最多涵蓋最近 24 小時。
- 當已抵達的事件還在等待保存時，例如 ClickHouse 暫時不接收新資料時，規則只讀取在其中最早的事件之前抵達的內容，等它保存後再從那裡繼續，因此不會漏掉任何事件。對於落後的伺服器，只要另一台伺服器仍在保存，規則最多等待一小時；沒有任何伺服器在保存時，最多等待一天。之後規則會繼續，規則的 **最近的錯誤** 會在一天內說明哪段時間沒有完整讀取。威脅情資檢查、獵捕、轉送，以及對日誌、追蹤和網路流量的檢查也以同樣的方式等待。
- 執行失敗時（例如耗時過長，或無法寫入案件、警示或事件），規則停留在原處：其 **狀態** 顯示 **執行失敗**，並在下一個間隔重試，若間隔更長則在一小時內重試。成功的那次執行會讀取自上次成功執行以來到達的所有內容，無論多久以前，每次一天。無論執行重做多少次，每個相符項目只會開啟一次案件、警示和事件。經過三次或更多次執行仍無法寫入的內容會被放棄，規則繼續執行，其 **最近的錯誤** 會在一天內說明缺少什麼。
- 遲到的事件仍會被下一次執行讀取一次，並計入它發生時所在的時間窗：群組的時間窗達到計數時才會觸發，每個時間窗最多觸發一次。在發生一天多以後才抵達的事件會被儲存並可以搜尋，但規則的執行不會讀取它；**在過去的事件上執行** 會讀取。這是刻意的設計，這樣匯入歷史資料不會開啟關於過去的警示：如果過去 7 天內有事件這麼晚才到達，規則上方的通知會說明數量、來源以及它們發生的時間，並按那段期間開啟 **在過去的事件上執行**。
- 每個達到門檻的群組都會成為一個 Detection Finding，每次執行最多 10,000 個。警示、事件和案件只為計數最高的 100 個群組開啟；其餘群組共用一個關於該規則的案件，規則的 **最近的錯誤** 會說明有多少群組符合。

### 即時規則

除使用 `re` 修飾詞的規則外，任何規則都可以即時執行，而不是依間隔執行：在 **符合時** 步驟的 **更多欄位** 中開啟 **即時執行**。之後，OneUptime 從任何來源收到的每個事件都會在到達時與該規則比對：

- 單一事件即觸發的規則（ **符合次數閾值** 為 1 且沒有 **去重計數欄位** ）會在每次符合後幾秒內開啟它的案件、警示與發現，並且沒有間隔。
- 計數規則與關聯規則在其排程所讀的時間窗中計數：時間窗依時鐘首尾相接，每個都與 **評估間隔（分鐘）** 一樣長。群組的時間窗達到計數的那一刻就會觸發，即使促成它的事件遲到也一樣；每個時間窗最多觸發一次，因此持續的突發會在下一個時間窗再次觸發。關聯規則的 `timespan` 仍會跨時間窗滾動。
- 由於每個事件都要與每條規則比對，一個專案最多即時執行 50 條規則。
- 在 **偵測規則** 中，即時規則的 **狀態** 顯示 **即時**，間隔欄位也是如此，計數規則會在間隔之後顯示。失敗的檢查，或無法寫入所符合內容的檢查，會像一次執行那樣顯示在 **最近的錯誤** 中，並在約 40 分鐘內重試。
- 開啟後，規則會先讀取自上次執行以來到達的內容，因此在排程與即時之間不會漏掉任何事件。關閉後，它回到依間隔執行，從兩分鐘前開始。
- 停用後再啟用的即時規則會像排程規則一樣，先讀取它關閉期間的事件，最多讀取最近 24 小時。
- 例外與監看清單對它的作用與對任何規則相同，**在過去的事件上執行** 也像對待其他規則一樣讀取它。

### 嚴重程度

規則的 `level` 就是它的偵測結果的嚴重程度：`informational`、`low`、`medium`、`high` 和 `critical` 分別變為 Informational、Low、Medium、High 和 Critical。它的警示和事件會依下列順序取用你專案中的某個嚴重程度：

1. 規則的 **警示嚴重性**（或 **事件嚴重性** ），如果已設定。
2. 與等級同名的嚴重程度，例如 High，不區分大小寫。
3. 依等第：`critical` 和 `high` 規則取用你最嚴重的嚴重程度，其他規則取用最輕的。

> [!TIP]
> 依 Sigma 等級（Critical、High、Medium、Low、Informational）為你的警示嚴重程度命名，每條規則不需個別設定就會落在正確的嚴重程度上。

### 警示和偵測結果

每個觸發的群組都會開啟一個標題為 `[Detection] <rule name> — <group value>` 的警示，沒有 Group By Field 的規則則為 `[Detection] <rule name>`。警示開啟期間，該群組的更多符合不會再開啟新的警示。規則只看得到符合，無法判斷攻擊是否已經停止，所以它的警示會一直保持開啟，直到有人解決。

Detection Finding 是來自產品 `OneUptime Detections`、類別為 `Detection Finding`（OCSF 類別 2004）的安全性事件，帶有規則的 MITRE 標籤、位於 `observables` 第一位的群組值，以及下列屬性：

| 屬性 | 值 |
| --- | --- |
| `oneuptime.detection.rule_id` | 觸發的規則的 ID |
| `oneuptime.detection.rule_name` | 規則的名稱 |
| `oneuptime.detection.match_count` | 這個偵測結果背後有多少個事件 |
| `oneuptime.detection.distinct_count` | 背後有多少個不同的值，適用於設定了 Distinct Count Field 的規則 |
| `oneuptime.detection.group_value` | 群組的值，適用於設定了 Group By Field 的規則 |
| `oneuptime.detection.sigma_id` | Sigma 規則自己的 `id` |

偵測結果就是一般的事件：可以在 **事件** 中搜尋它們，在 **關聯分析** 中以它們為中心展開分析。若要低調試用一條新規則，請在信任它之前關閉偵測結果以外的所有動作。

### 例外

例外是規則因為你已經預料到而略過的內容，例如弱點掃描器、夜間備份工作或計畫內的滲透測試。它只讓規則對這一項保持安靜，而不會關閉規則，規則的其他符合仍會觸發。所有例外都列在 **產品 → 安全事件 → 偵測 → 規則例外** 中：可以在那裡用 **新增規則例外** 新增，也可以用規則所在列的 **新增例外** ，或用案件中某筆偵測所在列的 **新增例外** 新增，後者會以該偵測的規則和它觸發的對象作為起點。

| 規則略過的內容 | 它符合的內容 |
| --- | --- |
| **一個實體** | 事件中無論在哪裡提到的使用者、主機或 IP 位址：作為執行動作的一方（ `principalUser` 、 `principalHost` 、 `principalIp` ），作為被執行動作的一方（ `targetUser` 、 `targetHost` 、 `targetIp` ），或在它的 `observables` 中 |
| **一個值** | 一個欄位的值，欄位依規則中的名稱指定： `processName` 、 `principalUser` ，或 `http.user_agent` 這樣的屬性鍵 |
| **一段時間範圍** | 從 **開始** 到 **結束** 之間的每個事件，兩者最多相隔 30 天 |

- 值的比對不分大小寫， `*` 代表任意一串字元： `svc-*` 會略過每個服務帳戶， `*.lab.example.com` 會略過某個網域的每台主機。IP 位址可以是一個範圍，例如 `10.20.0.0/16` 。只有 `*` 的值會被拒絕：要停止一條規則，請關閉它。
- OneUptime 自身稽核記錄中的事件會在 `principalUser` 中以 `api-key:` 加上 ID 來指稱專案 API 金鑰，因此兩個同名的金鑰是兩個不同的執行者，任何劇本都不會把金鑰當作可停用的使用者提供。金鑰的名稱仍保留在事件的訊息和 `audit.api_key_name` 中。針對金鑰名稱的例外，無論是作為使用者還是作為 `principalUser` 的值，仍會略過所有同名金鑰；針對 `api-key:` 加上金鑰 ID 的例外只略過那一個金鑰。
- 每個例外都在 **原因** 中說明原因，讀這份清單的每個人都看得到，並且會記錄是誰在什麼時候新增的。實體或值可以設定 **到期於** ，到期之後規則會重新看到它；時間範圍會自行結束。
- **狀態** 說明每個例外所處的狀態： **使用中** 、尚未開始的時間範圍為 **即將開始** 、 **已過期** 或 **已結束** 。在 **偵測規則** 中，規則名稱下方的一行會統計它使用中的例外，規則所在列的 **檢視例外** 會開啟依該規則篩選的清單。
- 被略過的事件會在規則計數之前被排除，因此它們永遠不會計入 **符合次數閾值** ，也不會開啟任何案件、警示、事件或偵測結果。例外適用於規則的每一次執行，包括關聯規則，也適用於 **在過去的事件上執行** ，但絕不適用於測試攻擊，因為測試攻擊用來檢查事件能否送達。
- 一條規則最多有 100 個例外。能編輯偵測規則的人可以新增、修改和刪除例外，每個 Security 角色都能讀取它們，每次修改都會記入專案的稽核記錄。

### 監看清單

監看清單是團隊只需維護一次、任何規則都能讀取的清單，例如 VIP 使用者、關鍵主機、已知惡意檔案雜湊，或管理員可以從哪些位址登入。所有清單都在 **產品 → 安全事件 → 偵測 → 監看清單** 下：在那裡用 **建立監看清單** 建立一份，填寫名稱並選擇它包含的內容，或從 **從常用清單開始** 新增一份常用清單。清單頁面會顯示它的值， **使用此清單** 提供一個讀取該清單的選取項目（可複製到規則中），以及在 **事件** 或獵捕中讀取它的搜尋。

規則用 `expand` 加上寫在兩個 `%` 之間的清單名稱來讀取清單。下面這條規則會在管理員從不在允許清單中的位址登入時觸發：

```yaml title="admin-sign-in-from-outside.yml"
title: Admin sign-in from outside the allowed addresses
detection:
  admin_sign_in:
    className: Authentication
    principalUser|expand: '%admins%'
  allowed:
    principalIp|expand: '%admin_addresses%'
  condition: admin_sign_in and not allowed
level: high
```

- 清單包含使用者、主機、IP 位址、檔案雜湊、網域、URL、處理程序或其他值，在建立時選定。值的比對不分大小寫， `*` 代表任意一串字元： `svc-*` 會比對到每個服務帳戶。IP 位址清單也接受範圍，例如 `10.20.0.0/16` ，檔案雜湊清單接受 MD5、SHA-1、SHA-256 和 SHA-512 雜湊。
- 用 **新增值** 逐一新增值，或用 **匯入值** 一次新增許多值：貼上它們，或選擇一個 `.txt` 或 `.csv` 檔案，每行一個值，逗號後可以接一則備註。 **新增到清單** 保留清單中已有的值， **取代清單** 會移除匯入內容中沒有的值。
- 值可以設定 **到期於**：從那時起，任何規則、監測器、獵捕或搜尋都不再讀取它，OneUptime 會在一分鐘內將其從清單中移除。留空則一直保留，直到有人移除它。
- **匯出值** 會將清單的值下載為包含 `value`、`note` 和 `expires` 欄的 CSV 檔案， **匯入值** 可以再讀回它。第一行指明這些欄的檔案會為每個值提供備註和到期時間：寫成 `2026-12-31` 這樣的日期，或 UTC 的日期和時間。
- 清單也可以改為從 https 位址上的檔案讀取，並依 **每小時**、**每 6 小時** 或 **每天** 重新讀取：建立時在 **更多欄位** 下選擇 **某個位址上的檔案**。每次讀取都會讓清單變成檔案中的內容，讀取方式與匯入相同。讀取失敗不會變更任何值，清單頁面會說明原因；**立即讀取** 會馬上讀取。
- IP 位址、檔案雜湊、網域或 URL 清單可以不自行維護值，而是跟隨一個威脅情報來源：此時它的值就是情報來源中與清單類型相同的有效指標，並在讀取情報來源時保持更新。
- `expand` 需單獨使用，因為如何比對由清單的值決定。像 `observables` 這樣包含多個值的欄位，只要其中任一個在清單中就會比對成功。 **讀取方** 列出讀取每份清單的規則、安全事件 監測器和獵捕，規則表單中 YAML 下方也會列出該規則讀取的清單。
- 規則依名稱引用清單，不區分大小寫。引用了專案中不存在的清單的規則、監測器或獵捕會在儲存時被拒絕；只要還有任何項目讀取某份清單，就不能重新命名或刪除它。
- 對清單的變更會在每條讀取它的規則下次執行時生效。關聯規則和 **在過去的事件上執行** 也會讀取清單。
- 安全事件 監測器在其 **依監看清單篩選** 中讀取清單， **事件** 或獵捕中的搜尋則像 `user:%vip_users%` 這樣讀取清單。在前面加上減號（如 `-ip:%admin_addresses%`）會保留欄位不在清單中的事件。
- 一份清單最多包含 5,000 個值，其中含 `*` 的值最多 100 個、範圍最多 100 個；一個專案最多有 200 份清單，更長的清單請跟隨威脅情報來源。能建立、編輯或刪除偵測規則的人，也能對清單做同樣的操作；能編輯偵測規則的人可以新增、修改和移除清單中的值。每個 Security 角色都能讀取它們，每次修改都會記入專案的稽核記錄。

### 在過去的事件上執行

**在過去的事件上執行** 顯示一條規則如果一直在執行會找到什麼，而不會開啟、傳送或寫入任何東西。它位於規則所在的列，針對已儲存的規則；也位於規則表單的 **Sigma 規則（YAML）** 下方，針對表單中目前的規則，在你儲存之前即可執行。可選擇 **過去 24 小時** 、 **過去 7 天** 或 **過去 30 天** 。

- 規則依它的執行方式計數：依與 **評估間隔（分鐘）** 等長的時間窗計數，某個群組在一個時間窗中的計數達到 **符合次數閾值** 時就在該時間窗觸發。關聯規則會在整個期間上讀取，並列出它原本會符合的群組，每個群組附上發生了什麼。
- 結果會說明規則原本會觸發幾次、每天幾次、針對多少使用者、主機或位址，以及有多少事件符合。觸發最多的 50 個群組會被列出，每個群組附上它的事件和最後一次觸發的時間。
- 已儲存規則的例外會生效，結果會說明它們略過了多少事件、阻止了幾次觸發。原本不會觸發的規則會說明它有多接近：有多少事件符合，以及沒有任何群組在一個時間窗內達到的閾值。
- 每天會觸發超過 20 次的規則，觸發次數超出一個人能檢視的範圍，結果會指出這一點，並提供讓它安靜下來的方法。
- 它只讀取你能讀取的來源。執行超過 45 秒會被停止並說明原因：請選擇較短的期間。

## 安全性事件監測器

安全性事件監測器會在滾動時間窗內統計符合其篩選條件的事件，並對計數執行一般的監測器條件：它會改變監測器的狀態、開啟警示或事件，並呼叫待命人員。請在 **監測器 → 建立監測器** 下建立，類型選擇 **安全事件** ；它會和您的其他監測器一起列在那裡。

它的表單會顯示 **Monitor events that include this text**、**Monitor Security Events for (time)**、**Event Severity** 和 **事件類別** 。**依服務篩選**、**依屬性篩選** 和 **依監看清單篩選** 位於 **更多欄位** 下，其標題會顯示監測器正在使用哪些。**依監看清單篩選** 會保留欄位在（或不在）某份[監看清單](#監看清單)中的事件。它的條件會檢查 **安全事件數量** 。

事件從到達時開始計數，時長與時間窗相同，即使它發生得更早。發生超過一天後才到達的事件不計入。連線每次輪詢都會一次匯入幾分鐘的事件：若要依事件數量發出警示，或在沒有事件到達時發出警示，請選擇至少與連線的間隔一樣長的時間窗。

| | 偵測規則 | 安全性事件監測器 |
| --- | --- | --- |
| 符合依據 | 一條 Sigma 規則 | 針對嚴重程度、類別、訊息、服務、屬性和監看清單的篩選條件 |
| 時間窗 | 首尾相接，每次執行一個 | 滾動：最近 5 秒到 24 小時 |
| 依群組計數 | 是，透過 **分組欄位** | 否：所有符合合計一個計數 |
| 開啟的內容 | 警示、事件和偵測結果 | 狀態、警示和事件 |
| 會恢復 | 否：警示會保持開啟直到被解決 | 是：計數恢復時狀態也隨之恢復 |

請把偵測本身寫成規則，並帶上它的閾值。當你需要滾動時間窗、能自行恢復的狀態、狀態頁面，或依條件使用不同的待命策略時，再使用監測器。

### 監看你的偵測

偵測結果就是事件，所以監測器可以監看規則本身：

- 風暴：在 `Detection Finding` 類別上建立一個監測器，統計每個偵測結果。一小時內有二十條不同的規則觸發，是任何單一規則都看不到的訊號。
- 頻率變化：依某條規則的 `oneuptime.detection.rule_id` 篩選。一條每週觸發一次的規則突然每小時觸發五十次，需要不同的因應方式。
- 沉默：平常總能看到幾個的偵測結果降到零，通常代表某個來源停止傳送了。請使用檢查計數是否低於某個數字的條件。

規則所在列中的 **建立監測器** 動作會開啟一個已經這樣設定好的新監測器：`Detection Finding` 類別、規則的 ID（絕不用名稱，因為重新命名會改變名稱），以及最近一小時。這樣的監測器統計的是偵測結果，每次執行每個群組一個，而不是它們背後的事件。若要在任何東西觸發之前要求一定數量的事件，請使用規則的 **符合次數閾值** 。

## 威脅情資

**威脅情報** 會訂閱已知惡意 IP 位址、網域、URL、電子郵件地址和檔案雜湊的 STIX/TAXII 情資來源。提到其中之一的事件會在抵達時被加上 `threat.*` 屬性，規則和監測器可以依這些屬性篩選；此外每分鐘都會把最近的事件與情資來源比對，像規則一樣開啟警示和偵測結果。請參閱 [威脅情資](/docs/telemetry/threat-intelligence)。

## 保留和計費

與其他遙測資料一樣，安全性事件依擷取的 GB 計費，並依你的遙測保留期保存：也就是專案在 **專案設定 → 遙測與 APM → 資料保留** 下的 **預設保留期（天）** ，或在其所屬遙測服務上設定的保留期。事件的保留期結束時，它就會被刪除。

安全事件中所有讀取過去事件的功能都只讀取仍被保留的事件，並在需要更多時說明：

- 時間跨度長於事件保留期的 **首次出現** 規則會依保留的天數判斷值是否為新值：時間跨度為 30 天、保留 15 天時，它的警示和案例會顯示 `First awsRegion in 15 days` ，最後一次出現於 20 天前的值會被視為新值。它所在的列顯示 **需要注意** ， **檢視錯誤** 會說明該改什麼。規則表單和規則庫中規則的詳細資料會在儲存或新增之前說明這一點。窗口長於事件保留期的計數或序列只計算被保留的事件。
- 在開始於保留事件之前的期間上 **在過去的事件上執行** 時，會說明安全事件保留 15 天，因此回溯了 15 天，未找到的內容只針對這些天。更早發生但遲到的事件仍被保留，也仍會被讀取。 **首次出現** 規則會說明它能看到期間之前 30 天中的多少。
- **時間範圍** 長於事件保留期的獵捕找不到更早的內容，其表單會說明這一點。

**專案設定 → 遙測與 APM → 資料保留** 會列出回溯時間超過其 **預設保留期（天）** 的已啟用規則。要涵蓋它們，可以透過規則下方的 **變更保留期** 延長事件保留期，或把規則的時間跨度縮短到保留期以內。除非你變更，OneUptime 保留 15 天，因為保留期決定了遙測資料的成本，以及事件中的個人資料（例如地址和使用者名稱）保存多久。新的保留期適用於此後到達的事件，因此隨著這些事件變舊，規則能回溯得更遠。

## 刪除個人

當有人要求您刪除其資料（例如依據 GDPR 第 17 條）時，請在 **安全事件 → 設定 → 刪除請求** 中刪除此人。選擇 **刪除人員**，輸入此人的使用者 ID 或電子郵件地址（依 Hash 清除規則隱藏之前日誌中的寫法），或事件在其位置顯示的權杖。電子郵件地址也會以小寫形式刪除。在 **參考來源** 中填寫您自己的參考資訊，例如請求的工單號碼，切勿填寫此人的姓名。

請求會做什麼：

- 一分鐘內，此人的名字不再顯示。此後使用者保管庫會拒絕此人的權杖，因此即使之後的事件帶有相同的權杖，也不會有事件、案例或劇本再次顯示此人：該事件會將權杖保留為其使用者，與任何未保存使用者的權杖一樣。保存再次出現的權杖會再次顯示此人，而這正是此人要求您停止的事。
- 幾分鐘內，它會刪除保管庫中關於此人的項目，並在透過保管庫顯示此人的事件中把權杖放回原處：**來源使用者**、**目標使用者**、可觀測值和屬性。對於偵測規則或威脅情資來源針對此人寫入的 Detection Finding，它也會在其訊息、可觀測值和屬性中這樣做，並為每個這樣的 Finding 標記 `oneuptime.finding_user_erased`。它會將此人從案例和偵測的標題、實體和保留事件中移除，並從實體風險中移除，也包括關聯規則將此人與另一個值拼接在一起的地方，例如 `alice@example.com / 203.0.113.7`。
- 顯示過此人的內容，其指紋也會改變。偵測規則或威脅情資來源會以您專案自己的金鑰，為其分組值（例如使用者）產生指紋，因此沒有人能從猜測推算出指紋。此人在 Detection Finding 的事件 ID、偵測，以及偵測開啟的警示和事故中的指紋，會變為權杖的指紋：也就是規則下次符合此人時產生的指紋，因此仍處於開啟狀態的警示會繼續歸併這些符合項目。這也包括不寫入 Detection Finding、也不開啟案例的關聯規則：刪除會從它開啟的警示和事故的標題，以及其分組中其他實體的風險中讀取它的值，並只保留由指紋證實的值。
- 當威脅情資來源列出此人的電子郵件地址時，OneUptime 針對該符合項目寫下的任何內容都不再指向該情資來源的指標。在 Detection Finding、情資來源符合的事件、偵測和案例，以及該符合項目開啟的警示或事故中，指標的 ID 會變為 `[INDICATOR:…]`，即權杖的一個指紋，指標的名稱和 confidence 則會被移除：`(email-addr, confidence 80)` 會變為 `(email-addr)`。在一個只有少數地址且每個地址都有自己 confidence 的小型情資來源中，僅憑 confidence 就可能指回某一個地址，其區間也一樣，因此兩者都不保留。基於同樣的原因，Detection Finding 和偵測會採用符合沒有 confidence 的指標時的嚴重程度 **中**，而不論指標的 confidence 原本使它們成為什麼嚴重程度。情資來源和指標的類型會保留。事件也會失去情資來源符合的地址：`threat.indicator_value` 會改為權杖。
- 該 confidence 原本決定的內容，會在無人手動設定的情況下，依指標沒有 confidence 的情況重新計算。該符合項目開啟的案例會採用其偵測現在給出的最緊急優先順序，人們收到通知時的優先順序永遠不會比它更緊急，其尚未達成或錯過的回應目標也會像變更優先順序時那樣移動。該符合項目開啟的警示或事故會採用沒有 confidence 的符合項目所得到的嚴重程度，宣布它的那一行也會寫明該嚴重程度，其提醒和事故的 SLA 截止時間也會隨之調整。不會再次呼叫或通知任何人：不會執行任何待命策略，也不會發布任何內容。案例的時間軸上，或警示或事故的動態中，會有一行說明它因刪除而被重新計算，但從不說明它原來是什麼。由人開啟的案例，或其優先順序被人、劇本或 OneUptime AI 變更過的案例，會保留其優先順序；嚴重程度被變更過，或不是 confidence 所給出的嚴重程度的警示或事故，會保留其嚴重程度。
- 等待核准以對此人執行動作的劇本執行或 OneUptime AI 動作會被撤回，並說明原因。

每個請求都會顯示其狀態（**排隊中**、**正在刪除**、**已刪除** 或 **失敗**）以及它所做的變更：刪除的保管庫項目、不再顯示此人的事件和案例，以及撤回的提議。請求顯示 **正在刪除** 時，其下方的一行會說明進展到哪一步：將此人從案例和事件中移除、等待這些變更生效、讀取 Detection Finding（第幾輪，以及已讀到哪個 Finding 的時間）、最終檢查何時開始，以及最終檢查本身。刪除在請求提交兩分鐘後開始，此時所有 OneUptime 伺服器都已不再顯示此人；只有在每項變更都已套用，並且最後一次讀取專案的 Detection Finding 時沒有發現任何仍需變更的內容後，請求才會顯示 **已刪除**。這次讀取會等到所有讀取過此人名字的偵測都不可能仍在執行時才進行，因此請求通常在提交約 15 分鐘後顯示 **已刪除**。如果專案的事件或 Detection Finding 多於一次執行能讀取的數量，就會分多次執行讀取，每次都從上一次停下的地方繼續。失敗的請求會重試，五次嘗試後會顯示 **失敗** 及原因，並向專案擁有者傳送電子郵件。此人的名字仍不會顯示，再次提交請求即可重試。

請求會保留什麼：

- 人們寫下的內容：備註、結案備註、任務、證據、自訂欄位，以及 OneUptime AI 關於案例寫的內容。
- 因日誌或您連接的產品以明文包含此人而顯示此人的事件，以及只包含權杖的日誌和追蹤本身。
- 已傳送的通知、偵測開啟的事故和警示的標題和描述（威脅情資來源的指標 ID 和 confidence 除外）、案例的活動、匯出、備份和稽核日誌。
- 手動設定的案例優先順序，或警示或事故的嚴重程度，如上所述。以及該警示或事故所加入片段的嚴重程度：片段的嚴重程度只會隨其成員的嚴重程度上升，並維持不變。
- 威脅情資來源自身的指標。情資來源會繼續列出該地址，其指標也維持情資來源中的原樣。哪個情資來源符合、指標的類型以及符合的時間也會保留，因此只列出一個電子郵件地址的情資來源，或在不同時間列出其少數地址的情資來源，仍可能指向此人。
- 關聯規則為其分組中其他實體計入的風險，前提是該關聯規則還依一個不帶風險的值（例如處理程序）分組，並且不開啟任何警示、事故或案例。由於沒有任何留存的內容能說明那個值是什麼，該分組的指紋會維持不變。
- 在 `ENCRYPTION_SECRET` 已變更的自行代管 OneUptime 上，變更之前產生的權杖：請依事件顯示的權杖逐一刪除。

請求會保留提交人及提交時間、您的參考資訊和此人的權杖，保管庫正是靠這些權杖繼續拒絕此人。使用者 ID 或電子郵件地址，以及刪除過程用來找到此人的名稱，都以加密方式儲存，任何頁面、匯出或 API 都無法讀取，並在刪除完成後清除；傳送給 ClickHouse 的始終只有權杖。請求無法編輯或刪除：它們是您刪除作業的紀錄。

專案擁有者、專案管理員、安全性管理員，以及擁有 Create Security Erasure Request 權限的任何人（例如您的隱私長）都可以在頁面上或透過 API 的 `/security-user-erasure-request` 提交請求。所有安全性角色都可以讀取請求。

## 疑難排解

:::details 事件沒有出現
檢查 `x-oneuptime-token` 中的金鑰和路徑 `/security-events/v1/ingest`。接著檢查 **事件** 中的時間窗，除非你變更過，它是過去一天：事件依它自己的時間放置，所以時間戳記較早的事件會落在時間窗之外。
:::

:::details 規則從不符合
檢查它的 **狀態** ： **已停用** 的規則不會執行；顯示 **執行失敗** 時，可以透過它所在列的 **檢視錯誤** 查看原因。開啟一個你預期會符合的事件，逐一欄位與規則比對：一般值必須等於整個欄位，所以要符合其中一部分時，請使用 `contains` 或 `*`。屬性依它在事件中的名稱書寫（寫 `threat.matched`，而不是 `attributes.threat.matched`）。閾值大於 1 時，這些符合必須落在同一次執行中，即時規則則必須落在同一個時間窗中。
:::

:::details 無法開啟即時執行
該規則本身或其關聯規則所讀的規則讀取了規則運算式，表單會說明這一點：用 `contains`、`startswith` 或 `endswith` 取代 `re`。一個專案最多即時執行 50 條規則：請先在另一條規則上關閉它。
:::

:::details 即時計數規則在一次長時間突發中只觸發了一次
當一個群組在時間窗中達到計數的那一刻，它就會觸發，而且每個時間窗最多觸發一次：同一時間窗中之後到達的事件不會形成新的偵測。如果突發持續，下一個時間窗會再次觸發。依排程執行時，它在這個時間窗也只會觸發一次，只是晚幾分鐘。
:::

:::details 規則符合了，但沒有開啟警示
**警示和事件** 設為 **宣告事件** 或 **都不**，或者同一規則和群組值的警示仍處於開啟狀態，之後的符合都會併入其中。專案至少需要一個警示嚴重程度，規則才能開啟警示。
:::

:::details 規則開啟的警示太多
**分組欄位** 的每個值都會有自己的警示：請依較粗的粒度分組、提高閾值，或新增一個 Distinct Count Field。如果你在意的是頻率而不是每一次符合，請把 **警示和事件** 設為 **都不** ，並在規則的偵測結果上設定一個監測器。
:::

:::details 規則在你預料之中的內容上觸發
請為它新增例外，而不是關閉規則：案件中偵測所在列的 **新增例外** 會以該規則和它觸發的對象作為起點。如果要修改規則本身，YAML 下方的 **在過去的事件上執行** 會在你儲存之前顯示修改後的規則原本會找到什麼。
:::

:::details 例外沒有略過它應略過的內容
在 **規則例外** 中檢查它的 **狀態** ：處於 **已過期** 狀態的例外不會略過任何內容，時間範圍只略過它開始與結束之間的事件。實體會在執行動作的一方、被執行動作的一方以及事件的 `observables` 中尋找；要略過其他欄位的值，請新增一個指定該欄位的 **一個值** 例外。沒有 `*` 時，值必須等於整個欄位： `svc-*` 會略過 `svc-backup` ，而 `svc-` 不會。
:::

:::details 讀取監看清單的規則沒有比對成功
開啟清單檢查它的值：不含 `*` 的值必須與整個欄位相同（不分大小寫），而跟隨威脅情報來源的清單只包含情報來源中與其類型相同的有效指標。檢查規則讀取的是否是你的事件會填寫的欄位： **使用此清單** 以這類清單通常所在的欄位開頭。對清單的變更會在規則下次執行時生效。
:::

:::details 無法重新命名或刪除監看清單
仍有規則、監測器或獵捕依名稱讀取它，提示訊息會列出它們。先在其中修改名稱或移除該清單，然後再重新命名或刪除它。
:::

:::details 從位址讀取的清單顯示錯誤
它的頁面會在 **從位址讀取** 中說明原因以及該位址的回應，清單會保留上次成功讀取的值。位址必須以 `https` 開頭，無需登入即可從網際網路存取，並且下載的是不超過 4 MB 的文字或 CSV 檔案，而不是網頁。在 **編輯** 中修正後，再選擇 **立即讀取**。
:::

:::details 在過去的事件上執行什麼也沒找到
它只讀取你選擇的期間和你能讀取的來源。如果有事件符合，但沒有任何群組在一個時間窗內達到 **符合次數閾值** ，結果會說明符合了多少：請降低閾值，或用更長的 **評估間隔（分鐘）** 計數。
:::

## 後續步驟

:::cards
- [威脅情資](/docs/telemetry/threat-intelligence): 將你的事件與 STIX/TAXII 情資來源比對。
- [安全案件與劇本](/docs/telemetry/security-cases): 處理規則發現的問題，並用劇本做出回應。
- [Google SecOps](/docs/integrations/google-secops): 匯入 Chronicle 的偵測和事件。
- [搜尋語法](/docs/telemetry/search-syntax): 搜尋列能理解的一切。
- [權限參考](/docs/permissions/reference): Security 角色以及每個角色能做什麼。
:::
