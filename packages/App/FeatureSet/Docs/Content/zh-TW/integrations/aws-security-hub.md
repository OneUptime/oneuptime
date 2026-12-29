# AWS Security Hub

把 [AWS Security Hub](https://aws.amazon.com/security-hub/) 的發現結果匯入 OneUptime 的安全性事件：GuardDuty、Inspector、Macie 和 IAM Access Analyzer 的發現結果，Security Hub 自己的控制檢查，以及合作夥伴產品的發現結果。在那裡，你可以把它們與日誌、追蹤和指標放在一起搜尋，與其他所有來源進行關聯分析，並為重要的發現結果呼叫待命人員。OneUptime 使用你只允許一個唯讀操作的存取金鑰或 IAM 角色讀取它們，不會在 AWS 中更改任何內容。無需設定代理、EventBridge 規則或 S3 匯出。

:::cards
- [設定連線](#設定連線): 一個 IAM 政策、一個存取金鑰，以及連線的表單。
- [登入 IAM 角色](#登入-iam-角色): 讀取另一個 AWS 帳戶，或者不在 OneUptime 中儲存任何金鑰。
- [匯入的內容](#匯入的內容): 每個發現結果如何成為一個安全性事件。
- [輪詢的運作方式](#輪詢的運作方式): 每次輪詢讀取的時間窗，以及它為何與上一個時間窗重疊 10 分鐘。
- [疑難排解](#疑難排解): 每個錯誤的含義，以及需要更改什麼。
:::

## 運作方式

```mermaid title="從發現結果到安全性事件"
flowchart TB
    finding["服務或控制檢查<br/>建立發現結果"] --> poll["OneUptime 按<br/>連線的間隔<br/>輪詢"]
    poll --> sign["用你的金鑰或角色<br/>為請求簽名"]
    sign --> list["列出上次以來<br/>建立的發現結果"]
    list --> event["每個都儲存為<br/>Detection 或<br/>Compliance Finding"]
```

OneUptime 每分鐘輪詢一次已過輪詢間隔的每個已啟用連線。一次輪詢會在你的地區中呼叫 Security Hub 的 `GetFindings`，並用 [Signature Version 4](https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html) 簽名，取得自上次輪詢以來建立的發現結果。它把每個發現結果儲存為一個 [OCSF](https://schema.ocsf.io/) 事件：控制檢查儲存為 Compliance Finding（類 `2003`），其他所有發現結果儲存為 Detection Finding（類 `2004`）。之後，偵測規則、監測器和儀表板會像對待其他任何來源的安全性事件一樣對待它。

## 開始之前

- 在 OneUptime 中擁有專案擁有者、專案管理員或安全性管理員角色。安全性成員和安全性檢視者可以檢視連線及其執行歷史，但不能更改它們。
- 一個在你要連線的地區中啟用了 Security Hub 的 AWS 帳戶。Security Hub 是地區性的：一個連線讀取的是一個帳戶在一個地區中持有的發現結果。
- 要透過一個連線讀取每個帳戶和每個地區的發現結果，需要使用 Security Hub 的委派管理員帳戶，在其主地區中並開啟[跨地區聚合](https://docs.aws.amazon.com/securityhub/latest/userguide/finding-aggregation.html)。**Security Hub → Settings → Regions** 會顯示主地區。
- 從 OneUptime 應用程式和工作程序到 `securityhub.<region>.amazonaws.com`（中國地區為 `securityhub.<region>.amazonaws.com.cn`）的傳出 HTTPS，以及這些主機上準確的時鐘：AWS 會拒絕簽名時間偏差超過 5 分鐘的請求。
- 要登入 IAM 角色，還需要到 AWS STS 的傳出 HTTPS：`sts.us-east-1.amazonaws.com`；GovCloud 地區為 `sts.us-gov-west-1.amazonaws.com`，中國地區為 `sts.cn-north-1.amazonaws.com.cn`。

## 設定連線

連線使用 IAM 存取金鑰為它的請求簽名。金鑰的身分只需要一個操作 `securityhub:GetFindings`，不需要其他任何權限：連線從不更改發現結果。它也可以在讀取之前[登入一個 IAM 角色](#登入-iam-角色)；在你自己的伺服器上，還可以[完全不儲存金鑰](#不在-oneuptime-中儲存金鑰)。

:::steps
### 允許讀取發現結果

在 [IAM 控制台](https://console.aws.amazon.com/iam/)中，開啟 **Policies → Create policy**，選擇 **JSON**，然後貼上這個政策。為它命名，例如 `OneUptimeSecurityHubRead`：

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "securityhub:GetFindings",
      "Resource": "*"
    }
  ]
}
```

`GetFindings` 無法限制到某個資源，所以 `Resource` 保持為 `*`。託管政策 `AWSSecurityHubReadOnlyAccess` 也可以使用，但允許的操作更多。

### 建立存取金鑰

1. 開啟 **Users → Create user**，為使用者命名，例如 `oneuptime-security-hub`，保持控制台存取關閉，並附加該政策。要讀取其他帳戶的發現結果，請在委派管理員帳戶中執行此操作。
2. 開啟該使用者，然後開啟 **Security credentials → Access keys → Create access key**，並選擇 **Third-party service**。
3. 複製 **存取金鑰 ID** 和 **秘密存取金鑰**。AWS 只顯示一次金鑰。

### 在 OneUptime 中新增連線

開啟 **產品 → 安全事件 → 連線**（`/dashboard/{projectId}/security-events/connections`），點選 **新增連線**，選擇 **AWS Security Hub**，然後點選 **下一步**。填寫下表中的設定，點選 **下一步**，然後把金鑰貼上到 **秘密存取金鑰** 中。

### 儲存之前先測試

點選 **儲存前測試** 下的 **測試這些設定**。測試會用表單中的值為一個請求簽名，不儲存任何內容，所以錯誤的金鑰或缺少的權限會在連線建立之前就暴露出來。然後點選 **下一步**，為連線設定一個 **名稱** 並建立它。
:::

| 設定 | 填寫什麼 |
| --- | --- |
| **地區** | 地區代碼，例如 `us-east-1`、`eu-central-1` 或 `us-gov-west-1`：讀取其他帳戶的發現結果時，填寫管理員帳戶的主地區。 |
| **OneUptime 的登入方式** | 使用 **存取金鑰**，或者以 **此伺服器的 AWS 身分** 登入，後者不儲存任何金鑰。只有在[允許這樣做](#不在-oneuptime-中儲存金鑰)的伺服器上，表單才會詢問此項。 |
| **存取金鑰 ID** | 金鑰的 ID：16 到 128 個字母或數字，通常是以 `AKIA` 開頭的 20 個字元，臨時認證資訊則以 `ASIA` 開頭。 |
| **IAM 角色 ARN** | 選填：OneUptime 在讀取之前[登入](#登入-iam-角色)的角色。使用存取金鑰時，它位於 **更多欄位** 下。 |
| **秘密存取金鑰** | 金鑰的秘密部分。它會被加密，API 從不傳回它，也不會再次顯示。要替換它，請在連線上使用 **更新憑證**。 |
| **工作階段權杖** | 僅用於需要它的臨時認證資訊：沒有它時 `ASIA` 金鑰會被拒絕，有它時 `AKIA` 金鑰會被拒絕。 |

來自 `aws sts assume-role` 或 `aws sts get-session-token` 的臨時認證資訊會過期，對於代入的角色最多 12 小時，之後輪詢會停止，直到你用 **更新憑證** 貼上新的認證資訊。要讓輪詢無人值守地持續進行，可以讓 OneUptime [自己登入該角色](#登入-iam-角色)，或者使用帶有這個範圍很窄的政策的長期金鑰，按你自己的排程輪換。要從臨時認證資訊切換到長期金鑰，請在 **更新憑證** 中輸入新金鑰，並開啟 **移除已儲存的工作階段權杖**。

**輪詢** 步驟還有選用的 **描述**、**輪詢間隔（分鐘）**（`1` 到 `1440` 之間的整數，初始為 `5`），以及初始為開啟的 **已啟用**。

## 登入 IAM 角色

連線可以在讀取之前登入一個 IAM 角色，例如當你的存取金鑰屬於另一個帳戶時，登入 Security Hub 管理員帳戶中的角色。該角色的每個工作階段持續一小時，OneUptime 會在工作階段結束之前取得下一個。

:::steps
### 建立角色

在你要讀取其發現結果的帳戶中，建立一個角色，使用 [設定連線](#設定連線) 中的政策 `OneUptimeSecurityHubRead`，以及類似下面的信任政策：

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

表單中已經準備好可供複製的信任政策，其中帶有你專案自己的外部 ID：在 **IAM 角色 ARN** 下開啟 **在 AWS 中設定角色**。使用存取金鑰時，請用該金鑰所屬的 AWS 帳戶取代 `123456789012`。

### 允許 OneUptime 登入該角色

把下面的政策（換成你的角色的 ARN）附加到存取金鑰的使用者，或者附加到你的 OneUptime 伺服器執行所用的角色：

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "sts:AssumeRole",
      "Resource": "arn:aws:iam::123456789012:role/OneUptimeSecurityHub"
    }
  ]
}
```

它不需要其他任何權限：讀取發現結果的是該角色。

### 輸入角色

在連線的表單中，把該角色的 ARN 填入 **IAM 角色 ARN**，然後點擊 **測試這些設定**。**Sign in to the IAM role** 是一項單獨的檢查，因此你能看出需要修正哪一邊。
:::

外部 ID 屬於你的專案，並不是機密。當 OneUptime 以它自己的伺服器身分登入時，它會拒絕信任政策不要求該 ID 的角色：伺服器上的所有專案都以同一個身分登入，因此任何知道該角色 ARN 的專案都可能讀取你的帳戶。這項檢查大約每天進行一次，並在該角色的 CloudTrail 中顯示為一筆針對 `sts:AssumeRole` 的 `AccessDenied`。

## 不在 OneUptime 中儲存金鑰

在你自己執行的伺服器上，連線可以用伺服器已有的 AWS 身分登入，例如它在 Amazon EKS 上的 Pod 的 IAM 角色。不會儲存任何金鑰，認證資訊會自動更新。[使用伺服器的 IAM 角色登入](/docs/emails/email-providers#使用伺服器的-iam-角色登入) 介紹了如何在 Amazon EKS、ECS 和 EC2 上以及 AWS 之外以某個角色執行 OneUptime。

> [!WARNING]
> 伺服器的所有專案共用一個 AWS 身分。一旦允許這樣做，任何能在任一專案中新增連線的人，都可以讀取該身分能讀取的發現結果。如果伺服器上有些專案屬於不應看到這些內容的人，請保持關閉。OneUptime Cloud 從不允許這樣做。

在執行伺服器的人允許之前，它是關閉的：

:::tabs
@tab Docker Compose
在 `config.env` 中設定它，然後執行 `npm start`：

```bash title="config.env"
SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY=true
```
@tab Kubernetes
在你的 Helm values 中設定它，然後執行 `helm upgrade`：

```yaml title="values.yaml"
securityEventConnections:
  allowServerAwsIdentity: true
```
:::

連線的表單現在會詢問 **OneUptime 的登入方式**。選擇 **此伺服器的 AWS 身分**，表單就不會要求任何金鑰。如果沒有 **IAM 角色 ARN**，讀取發現結果的是伺服器自己的角色，它需要政策 `OneUptimeSecurityHubRead`。如果有，OneUptime 會先登入該角色。當伺服器在 `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` 中有 [Cloud Connect](/docs/telemetry/cloud-accounts) 存取金鑰時，登入該角色的是這個金鑰的使用者。

再次關閉該設定後，這些連線會在下一次輪詢時停止。要繼續使用，請為它們各自設定存取金鑰。

### 使用 Terraform

[Terraform 提供者](/docs/terraform/index) 中的同一個連線。沒有需要儲存的金鑰，因此 `secrets` 是一個空物件：

```hcl title="security-hub.tf"
resource "oneuptime_security_event_connection" "security_hub" {
  name           = "Security Hub"
  provider_value = "aws-security-hub"

  config = jsonencode({
    region     = "us-east-1"
    authMethod = "server-identity"
    roleArn    = "arn:aws:iam::123456789012:role/OneUptimeSecurityHub"
  })
  secrets = jsonencode({})
}
```

要使用存取金鑰登入，請省略 `authMethod`，在 `config` 中新增 `accessKeyId`，並把 `secretAccessKey` 放入 `secrets`。無論哪種方式，`roleArn` 都是選填的。

## 匯入的內容

每個發現結果都會成為一個事件，供應商為 `Amazon Web Services`，產品為 `AWS Security Hub`。帶有 `Compliance` 物件的發現結果，即針對 AWS Foundational Security Best Practices 或 CIS 等標準的控制檢查，會成為 Compliance Finding（OCSF 類 `2003`）。其他所有發現結果會成為 Detection Finding（OCSF 類 `2004`）。

| 發現結果欄位 | OneUptime 欄位 |
| --- | --- |
| `Id`，對於 AWS 建立的發現結果是一個 ARN | 事件 UID，也是去除重複所依據的值 |
| `CreatedAt`，否則 `UpdatedAt`，否則 `FirstObservedAt` | 事件時間 |
| `Title` | 規則名稱 |
| `GeneratorId`，例如 GuardDuty 發現結果類型或控制的 ID | 規則 ID |
| `Title`，否則 `Description` | 訊息 |
| `Severity.Label`，否則按 `Severity.Normalized` 分檔 | 嚴重程度 |
| `Workflow.Status`：`NEW`、`NOTIFIED`、`RESOLVED` 或 `SUPPRESSED`，否則使用較舊的 `WorkflowState` | 狀態 |
| `TTPs/` 下的 `Types`：`TTPs/Initial Access/...` 變為 `TA0001` | MITRE ATT&CK 戰術和技術 |
| 存取金鑰或使用者資源的 IAM 使用者，`Network.SourceIpV4` 或 `SourceIpV6`，`Process.Name` 或 `Process.Path` | 內文的使用者、IP 和程序 |
| `Process.Name` 和 `Process.Path` | 程序名稱和路徑。發現結果既不包含命令列，也不包含父程序。 |
| `AwsEc2Instance` 資源的執行個體 ID，`Network.DestinationIpV4` 或 `DestinationIpV6`，`Network.DestinationPort`，第一個 `Resources[].Id` | 目標的主機、IP、連接埠和資源 |
| 以上這些，以及每個 `Resources[].Id`、`AwsAccountId`、網路的網域、惡意軟體名稱和威脅情報值 | Observable |
| 整個發現結果，展平為點分隔的鍵，例如 `Compliance.Status` 和 `Remediation.Recommendation.Url` | `attributes` |

當發現結果沒有 `Severity.Label` 時，由 `Severity.Normalized` 決定：`0` 為 Informational，`1` 到 `39` 為 Low，`40` 到 `69` 為 Medium，`70` 到 `89` 為 High，`90` 到 `100` 為 Critical。Security Hub 之後更新的發現結果（新的 `Workflow.Status`，或現在透過的控制）會保留它的 `Id`，所以不會被再次匯入：事件保留的是匯入時的發現結果。

## 輪詢的運作方式

每次輪詢列出在它的時間窗中建立的發現結果，從最早的開始，每頁 100 個，並跟隨 `NextToken`，直到讀完整個時間窗：

```text
POST https://securityhub.{region}.amazonaws.com/findings
    {"Filters": {"CreatedAt": [{"Start": "{window start}", "End": "{window end}"}]},
     "SortCriteria": [{"Field": "CreatedAt", "SortOrder": "asc"}],
     "MaxResults": 100}
```

- **建立時間就是游標。** 發現結果按 `CreatedAt` 列出，從不按 `FirstObservedAt` 列出。GuardDuty 在觀察到足夠的活動後才建立發現結果，控制檢查則在 Security Hub 首次檢查資源時建立，可能是活動開始後幾小時甚至幾天。基於觀察時間的游標會把它們跳過。
- **第一次輪詢會回溯 24 小時**，所以新連線會立刻顯示最近的發現結果。
- **之後的每次輪詢都從儲存的游標之前 10 分鐘開始。** `CreatedAt` 由發現問題的服務設定，而發現結果到達 Security Hub 的時間更晚：GuardDuty 在五分鐘內傳送新的發現結果，透過 EventBridge 傳遞失敗時最多會重試 24 小時。重疊部分會在下一次輪詢中讀取這類發現結果。每小時會有一次輪詢重新讀取游標之前的 3 小時，它的 **Read late records** 檢查會說明找到了什麼，因此最多晚 2 小時才到達 Security Hub 的發現結果都會在大約 1 小時內讀取。在其 `CreatedAt` 之後超過 2 小時才到達的發現結果可能會落在游標後面：匯入它的時間範圍即可找回。
- **一次輪詢最多讀取游標之後 24 小時。** 游標落後的連線會透過一連串 24 小時的時間窗追趕，此時它的 **健康狀況** 顯示為 **正在趕上進度**。
- **重複項按發現結果的 `Id` 去除重複**，範圍是整個專案，所以重疊部分、重試的時間窗和匯入都不會把同一個發現結果儲存兩次。

### 當一個時間窗包含的內容超過一次輪詢能讀取的量時

一次輪詢最多傳送 20 個請求，每個請求 100 個發現結果，也就是 2,000 個發現結果。當時間窗中的發現結果更多時，這次執行為 **部分**，並帶有如下警告：

```text
Stopped after 20 findings requests (the per-run request limit) before the window was fully read. The last finding read was created at 2026-09-14T08:12:44.000Z.
```

發現結果從最早的開始讀取，所以 OneUptime 會把游標移到它讀取的最後一個發現結果的建立時間，下一次輪詢就從那裡開始，不帶 10 分鐘的重疊，時間窗長度不變。繁忙的帳戶每次輪詢追趕大約 2,000 個發現結果，而不是重複讀取同樣的內容。當游標越過那個點 10 分鐘之後，重疊會恢復。

當一次執行完全無法越過儲存的游標時，例如僅 10 分鐘的重疊部分就包含超過 2,000 個發現結果，OneUptime 會改為縮短時間窗：

1. **縮小。** 下一次輪詢從同一個起點讀取長度減半的時間窗，並不斷減半，直到某個時間窗能被完整讀取，最短為一分鐘。執行的警告會說明這一點：`This window holds more records than one poll can read; the next poll reads a {n} minute window from the same starting point.`
2. **恢復。** 一個時間窗被完整讀取後，下一個時間窗的長度會再次加倍，最長為 24 小時。
3. **越過單獨的一分鐘。** 如果連一分鐘內的內容都超過一次輪詢能讀取的量，輪詢會越過這一分鐘，讓更新的發現結果繼續到達，之後輪詢的重疊部分也不會再回到這一分鐘。這次執行仍為 **部分**，**最近的錯誤** 顯示 `More records were created in the one minute from {cursor} to {end} than one poll can read. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to recover what one run can read.` 用 **匯入此時間範圍** 匯入這一分鐘，就能找回一次執行能讀取的內容。

因 AWS 的錯誤而徹底失敗的執行，會保留游標和時間窗長度，下一次輪詢會再次讀取同一個時間窗。唯一的例外是請求逾時：游標保持不變，但下一個時間窗的長度減半，因為重到無法及時得到回應的時間窗每次嘗試都會逾時。更改 **輪詢間隔（分鐘）** 不會改變這些：它決定的是輪詢多久開始一次，而不是時間窗從哪裡開始。

### 按需執行、預覽和匯入

在連線上點選 **診斷**，可以檢視它最近的執行，並手動操作它。能更改該連線的人都可以啟動這些操作；能檢視它的人都可以閱讀歷史記錄。

- **立即執行** 會立即開始一次輪詢，使用通常的游標，即使連線未處於 **已啟用** 狀態也可以。
- **預覽發現** 讀取最長 7 天的時間範圍，不匯入任何內容。
- **匯入此時間範圍** 在你確認後匯入最長 7 天的範圍，不會移動游標。已匯入的發現結果會被跳過。
- 執行上的 **複製診斷資訊** 會複製它的報告以便提供給支援人員。報告從不包含認證資訊。

## 測試連線

連線所在列中的 **測試連線** 和表單中的 **測試這些設定** 在 API 程序中執行，而不是在背景工作程序中執行，所以即使工作程序出了問題，測試仍然會給出結果。它按順序執行以下檢查：

| 檢查 | 檢查的內容 |
| --- | --- |
| **設定** | 每項設定都存在且格式正確。此項失敗時不會連線到任何地方。 |
| **Authenticate with AWS** | AWS 接受一個針對過去 24 小時內建立的某個發現結果的已簽名 `GetFindings` 請求。AWS 先檢查簽名，再檢查 IAM 政策，所以即使被政策拒絕，這項檢查也會通過：金鑰是正確的。使用角色時：AWS 接受登入該角色的身分。 |
| **Sign in to the IAM role** | 僅在有角色時：它的信任政策允許 OneUptime 使用你專案的外部 ID 登入。 |
| **Read findings** | Security Hub 回應了該請求：該身分可以呼叫 `securityhub:GetFindings`，並且該地區中已啟用 Security Hub。 |
| **Findings available to import** | 過去 24 小時和過去 7 天內建立了多少個發現結果，各統計一頁（100 個），所以 `100+` 表示更多。7 天內一個都沒有是警告，而不是失敗。 |
| **Background workers**、**Poll scheduler**、**Security event storage** | OneUptime 自身的一側：有程序在處理 Worker 佇列的作業，輪詢作業每分鐘執行一次，安全性事件儲存能夠回應。 |
| **排定的輪詢** | 針對已儲存的連線：輪詢已開啟，沒有執行卡在等待工作程序的狀態，並且輪詢按時執行。 |

測試中的每個請求都有 20 秒的期限。測試從不匯入任何內容，也不移動游標，每個失敗的檢查都會說明需要更改什麼。

## 疑難排解

連線的 **最近的錯誤** 會保留完整的錯誤訊息（認證資訊已隱去），前面帶有一個指明失敗步驟的字首。連線出錯時，在它的 **操作** 欄中選擇 **檢視錯誤** 來閱讀，並在對話方塊中用 **複製錯誤** 複製。以 `AWS Security Hub findings request` 開頭的訊息與讀取發現結果有關：請在下面尋找它後面的內容。其他訊息與登入角色或以伺服器身分登入有關。

:::details 最近的錯誤提到角色、存取金鑰或伺服器的 AWS 身分
- `AWS did not let the access key sign in to the role` 或 `AWS did not let OneUptime sign in to the role`：該角色不存在，它的信任政策寫的是另一個帳戶或另一個外部 ID，或者登入的身分沒有對它執行 `sts:AssumeRole` 的權限。請將兩個政策與 [登入 IAM 角色](#登入-iam-角色) 進行比較。
- `The role lets OneUptime sign in without your project's external ID`：把 **在 AWS 中設定角色** 裡的 `sts:ExternalId` 條件新增到該角色的信任政策中。然後執行 **測試連線**，它會立即再次檢查該角色。
- `AWS did not accept the access key`：金鑰輸入有誤、已被刪除或停用，或者它的臨時認證資訊已過期。請用 **更新憑證** 儲存新的金鑰。
- `This OneUptime does not let connections sign in as its own AWS identity`：伺服器的設定已關閉。請讓執行伺服器的人[允許這樣做](#不在-oneuptime-中儲存金鑰)，或者為連線設定存取金鑰。
- `This server has no AWS credentials of its own that work` 或 `AWS did not accept this server's own AWS credentials`：伺服器沒有以任何 IAM 角色執行，或者它的認證資訊不正確。伺服器的日誌會說明它嘗試了什麼。
- `AWS did not answer while OneUptime signed in to the role`：檢查 OneUptime 應用程式和工作程序與 AWS STS 之間的 DNS、防火牆和代理，AWS STS 的位址見 [開始之前](#開始之前)。
:::

:::details 最近的錯誤顯示 `failed (HTTP 401)` 或 `failed (HTTP 403)`
AWS 拒絕了請求。訊息會引用 AWS 的錯誤代碼，如果 AWS 沒有傳送代碼，則引用 AWS 自己的說法：

- `AccessDeniedException`，或 `is not authorized to perform`：金鑰是正確的，但它的身分不能呼叫 `securityhub:GetFindings`。請附加 [設定連線](#設定連線) 中的政策。權限邊界或服務控制政策也可能拒絕它。
- `InvalidAccessException`，或 `is not subscribed to AWS Security Hub`：在 **地區** 指定的地區中，此帳戶沒有啟用 Security Hub，或者此帳戶不是那裡的管理員。
- `InvalidSignatureException` 或 `SignatureDoesNotMatch`，或 `The request signature we calculated does not match`：**秘密存取金鑰** 不屬於 **存取金鑰 ID**。請建立一個新的存取金鑰，並用 **更新憑證** 儲存。
- `UnrecognizedClientException` 或 `InvalidClientTokenId`，或 `The security token included in the request is invalid`：AWS 不認識這個 **存取金鑰 ID**。它輸錯了、已刪除、已停用或來自另一個分割槽，或者是缺少 **工作階段權杖** 的臨時金鑰。
- `ExpiredTokenException`，或 `The security token included in the request is expired`：臨時認證資訊已過期。請簽發新的認證資訊，或者改用長期金鑰。
- `RequestTimeTooSkewed` 或 `RequestExpired`，或 `Signature expired`：OneUptime 主機的時鐘偏差超過 5 分鐘。請修復應用程式和工作程序主機上的 NTP。
- 完全沒有代碼：AWS 沒有說明是金鑰還是政策拒絕了它。請先檢查金鑰，再檢查政策。
:::

:::details 最近的錯誤顯示 `failed (HTTP ...)` 和其他狀態
- `HTTP 404`：在 **地區** 指定的地區中，沒有 Security Hub 端點作出回應。請與 AWS 控制台的地區選單進行比較：應該是 `us-east-1`，而不是 `us-east1` 或 `N. Virginia`。
- `HTTP 429`：帳戶達到了 Security Hub 的限制，即每個地區每秒 3 個 `GetFindings` 請求。下一次輪詢會重試。如果這種情況持續發生，請找找是否有其他工具或連線在讀取同一個帳戶和地區。
- `HTTP 5xx`：Security Hub 自身出現了問題。下一次輪詢會重試。
- `HTTP 400`：Security Hub 拒絕了查詢，而查詢是由 OneUptime 建置的，與你的設定無關。請把訊息傳送給 OneUptime 支援團隊。
:::

:::details 最近的錯誤顯示 `returned` 或 `did not complete`
- `returned a non-JSON body` 或 `returned an unrecognized response shape`：回應的不是 Security Hub，而是其他東西，例如代理的登入頁面或會改寫回應的閘道器。這會被報告出來，而不是當作空時間窗處理，所以游標永遠不會越過沒人讀過的發現結果。
- `did not complete`：請求沒有得到回應：逾時、無法解析的名稱、OneUptime 不信任的證書，或者被拒絕的位址。Security Hub 的端點是公開的，所以請檢查 OneUptime 應用程式和工作程序與 `securityhub.<region>.amazonaws.com` 之間的 DNS、防火牆和代理。
:::

:::details 最近輪詢為從未且最近的錯誤為空
這個連線還沒有完成過任何輪詢。執行 **測試連線**：它的 **Background workers** 和 **Poll scheduler** 檢查會指出原因。在自行託管安裝中，常見原因是應用程式上設定了 `DISABLE_QUEUE_WORKERS=true`，卻沒有單獨的工作程序部署來處理作業：把它設為 `false`，或執行工作程序部署（Helm：`worker.enabled: true`）。
:::

:::details 執行為 部分
- `Stopped after 20 findings requests`：時間窗中的發現結果超過了一次執行能讀取的 2,000 個。不會遺失任何內容：下一次輪詢會從讀取的最後一個發現結果之後開始。一次又一次輪詢都保持 **部分** 的連線正在追趕積壓的內容，它的 **最近輪詢** 和 **最近匯入的事件** 會不斷前進。如果它始終追不上，說明該帳戶在每個輪詢間隔內建立的發現結果超過 2,000 個：請縮短 **輪詢間隔（分鐘）**。
- `More records were created in the one minute from ... than one poll can read`：輪詢越過了這一分鐘。請在 **診斷** 中用 **匯入此時間範圍** 匯入它。一次匯入讀取的量與一次輪詢相同。
:::

:::details 測試通過，但沒有匯入任何內容
閱讀測試報告中的 **Findings available to import**。過去 7 天為 `0` 表示 Security Hub 在這個帳戶和地區中沒有建立任何發現結果：請檢查那裡是否開啟了 GuardDuty、Inspector 或某個安全標準。要檢視其他帳戶和地區的發現結果，請在管理員帳戶的主地區中連線該帳戶。
:::

:::details Security Hub 控制台中的某個發現結果始終沒有到達
比較它的 `CreatedAt` 和 `ProcessedAt`（Security Hub 收到它的時間）。在其 `CreatedAt` 之後超過 2 小時才到達的發現結果可能會落在游標後面：請用 **匯入此時間範圍** 匯入它的 `CreatedAt`。
:::

## 你會得到什麼

- **搜尋。** 在安全性事件探索器中，與其他所有來源放在一起，按嚴重程度、狀態、規則、帳戶、資源或任何 observable 篩選發現結果。
- **關聯分析。** 每個發現結果的使用者、執行個體、IP、資源 ARN 和帳戶 ID 都會作為 observable 建立索引，所以一次搜尋就能找到提到它們的所有內容。
- **偵測規則。** 按排程對你的安全性事件執行的 Sigma 規則，會開啟呼叫待命人員的警示。
- **監測器。** 安全性事件監測器統計符合的事件，例如新的嚴重 GuardDuty 發現結果或失敗的控制，並在超過閾值時開啟事件或警示。

安全性事件與其他遙測資料一樣，按擷取的 GB 數計費。請參閱 [定價](https://oneuptime.com/pricing)。

## 後續步驟

:::cards
- [安全性事件](/docs/telemetry/security-events): 搜尋、關聯分析你匯入的內容，並據此發出警示。
- [Okta System Log](/docs/integrations/okta): 同時匯入身分提供方的登入。
- [角色](/docs/permissions/reference#角色): Security 角色可以檢視和更改的內容。
- [整合總覽](/docs/integrations/index): 你可以連接的其他工具。
:::
