# NeuVector

在 [NeuVector](https://open-docs.neuvector.com/)（SUSE Security）產生容器執行階段警示與 CVE 掃描報告時，即時在 OneUptime 的安全性事件中接收它們，將發現結果關聯到你監控的 Kubernetes 叢集和節點，並透過安全劇本隔離受感染的容器。NeuVector 的 JSON Webhook 使用 HTTP Basic Auth 透過傳出 HTTPS 將事件推送至 NeuVector 連線，因此無需進行任何輪詢，除非你啟用容器隔離，否則你的控制器絕不需要傳入網際網路存取。

:::cards
- [設定連線](#設定連線): 建立 NeuVector 連線、設定其 JSON Webhook 並附加回應規則。
- [接收的內容](#接收的內容): NeuVector 威脅、事件、違規、CVE 報告與合規發現如何對應至 OCSF 事件與實體風險。
- [使用劇本隔離容器](#使用劇本隔離容器): 透過核准、受保護的實體與一鍵解除隔離，隔離受感染的容器與 Kubernetes Pod。
- [疑難排解](#疑難排解): 每個錯誤的含義以及修正方式。
:::

## 運作方式

```mermaid title="從 NeuVector 事件到安全案例與隔離"
flowchart TB
    nv["NeuVector 發出<br/>警示或 CVE 報告"] --> rule["回應規則觸發<br/>oneuptime Webhook"]
    rule --> ingest["以 Basic Auth<br/>POST 至 OneUptime"]
    ingest --> event["存為 OCSF 事件<br/>關聯至叢集"]
    event --> play["開啟案例或更新<br/>實體風險"]
```

NeuVector 的回應規則會透過 JSON Webhook，將符合條件的安全性事件與 CVE 掃描報告傳送至 OneUptime 的安全性事件擷取端點（`/security-events/v1/ingest?connection=<id>&format=neuvector`）。由於 NeuVector Webhook 是以 HTTP Basic Auth 而非自訂標頭進行驗證，OneUptime 接受使用者名稱 `oneuptime`，並以你的伺服器遙測擷取金鑰作為密碼，避免密鑰出現在 URL 中。

- 執行階段威脅、事件、網路原則違規與被拒絕的准入控制事件會儲存為 [OCSF](https://schema.ocsf.io/) Detection Finding 事件（類別 `2004`），並在達到連線的 **開啟案例的起始嚴重程度** 時開啟案例。
- CVE 掃描報告（`Container.Scan.Report`、`Host.Scan.Report`、`Registry.Scan.Report`、`Platform.Scan.Report`）會儲存為 Vulnerability Finding 事件（類別 `2002`）。它們不會在每次掃描時都開啟雜訊案例；相反地，每種報告類型只會向受影響節點的 **實體風險** 加上一次風險分數，使高嚴重性 CVE 能與執行階段警示結合，在風險超過閾值時開啟案例。
- 合規違規會儲存為 Compliance Finding 事件（類別 `2003`），並以相同方式計入 **實體風險**。
- `Container.Quarantined` 與 `Container.Unquarantined` 事件會儲存為 Informational 事件，絕不開啟案例，避免 OneUptime 隔離工作負載時產生回饋迴圈。

## 開始之前

- 在 OneUptime 中擁有專案擁有者、專案管理員或安全性管理員角色。安全性成員和安全性檢視者可以檢視連線，但不能更改它們。
- NeuVector 5.x（以 NeuVector v5.7.0 為準撰寫），並具備 `Settings > Configuration > Webhooks` 與 `Policy > Response Rules` 的存取權限。
- 從 NeuVector 控制器到你的 OneUptime 安裝的傳出 HTTPS。
- 如果還要透過劇本隔離容器：OneUptime 能夠連到 NeuVector 控制器 REST API（通常為連接埠 `10443`），以及具備檢視與隔離工作負載權限的 NeuVector API 金鑰（或使用者帳號）。

## 設定連線

:::steps
### 在 OneUptime 中新增連線

開啟 **產品 → 安全事件 → 連線**（`/dashboard/{projectId}/security-events/connections`），點擊 **新增連線**，選擇 **NeuVector**，然後點擊 **下一步**。如果只接收警示與 CVE 報告，請將所有控制器設定留空；如果要啟用容器隔離，請填寫下方的控制器設定。

### 儲存之前先測試

點擊 **儲存前測試** 下的 **測試這些設定**。未設定控制器 URL 時，測試會確認僅推送模式，且不會發出任何傳出要求。設定了控制器 URL 時，OneUptime 會檢查連線能力、TLS 驗證、身分驗證與工作負載讀取存取權限。點擊 **下一步**，在 **警示** 步驟中為連線填寫 **名稱**，選擇 **開啟案例的起始嚴重程度**，然後儲存。

### 在 NeuVector 中新增 JSON Webhook

儲存連線後會開啟 **傳送警示**（之後你也可以從連線所在列重新開啟它）。選擇一個伺服器擷取金鑰，然後在 NeuVector 主控台中開啟 `Settings > Configuration > Webhooks`，點擊 `Add`，啟用 `Use Basic Auth`，並輸入：

| NeuVector 欄位 | 值 |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | 你的 OneUptime 伺服器遙測擷取金鑰 |

### 附加回應規則

開啟 `Policy > Response Rules` 並新增規則，使其 `Actions` 包含指向 `oneuptime` 的 `webhook`：

- `Security Event` 規則：比對執行階段威脅、程序/檔案/權限事件與網路原則違規。
- `CVE Report` 規則（選用）：轉送容器、主機、登錄檔與平台弱點掃描報告。

只要有符合條件的事件觸發，**傳送警示** 就會回報到達時間並直接連結至 **檢視警示**。
:::

| 設定 | 填寫什麼 |
| --- | --- |
| **控制器 URL** | 僅用於隔離容器：OneUptime 透過 `https` 存取 NeuVector 控制器 REST API 的位址（通常為 `10443` 連接埠），例如 `https://neuvector-controller.example.com:10443`。 |
| **使用者名稱** | 位於 **更多欄位** 下，選用：僅在使用 NeuVector 使用者帳號而非 API 金鑰登入時填寫。需要具有隔離工作負載權限的角色。 |
| **API 金鑰** | 僅用於隔離容器：`name:secret` 格式的 NeuVector API 金鑰，具有檢視與隔離工作負載的權限。建議優先於使用者名稱與密碼使用；靜態加密儲存，API 從不傳回。 |
| **密碼** | 位於 **更多欄位** 下，選用：不使用 API 金鑰時，上述 NeuVector 使用者帳號的密碼。靜態加密儲存，API 從不傳回。 |
| **CA 憑證** | 位於 **更多欄位** 下，選用：當叢集或私有 CA 簽發了控制器的憑證時，填寫該 CA 的 PEM 格式憑證。OneUptime 會據此驗證控制器的 TLS 憑證，且絕不略過 TLS 驗證。 |

## 接收的內容

每筆 NeuVector 事件都會以供應商和產品 `NeuVector` 儲存，並對應至 OCSF：

| NeuVector 承載資料 | OCSF 類別 | 開啟案例 | 計入實體風險 |
| --- | --- | --- | --- |
| 威脅（`threat_id`、IPS/WAF/DLP） | Detection Finding（`2004`） | 達到 **開啟案例的起始嚴重程度** 時 | 是 |
| 執行階段事件（程序、權限、檔案、通道、套件） | Detection Finding（`2004`） | 達到 **開啟案例的起始嚴重程度** 時 | 是 |
| 網路原則違規（`policy_action`） | Detection Finding（`2004`） | 達到 **開啟案例的起始嚴重程度** 時 | 是 |
| 准入控制（`Denied`、`Violation`） | Detection Finding（`2004`） | 達到 **開啟案例的起始嚴重程度** 時 | 是 |
| CVE 掃描報告（`*.Scan.Report`） | Vulnerability Finding（`2002`） | 透過實體風險閾值 | 是（每種報告類型一次） |
| 合規違規（`Compliance.*.Violation`、CIS） | Compliance Finding（`2003`） | 透過實體風險閾值 | 是（每種檢查類型一次） |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding（`2004`，Informational） | 從不 | 否 |
| `Exposure.Report`（如果透過 JSON syslog 轉送） | Network Activity（`4001`，Informational） | 從不 | 否 |

每筆事件都會關聯回 OneUptime 已經在監控的基礎架構：

- `host_name` 會填入 **來源主機** 與 **目標主機**，直接連結至 OneUptime 的 **主機**、**Kubernetes 節點** 與 **實體風險**。
- `cluster_name` 會儲存在可觀察項目（observables）與 `k8s.cluster.name` 中，連結至你的 **Kubernetes叢集** 以及影響它的任何 **事件**。
- 容器與 Pod 工作負載會附加為 **容器** 實體，格式為 `<namespace>/<workload_name>`（獨立容器為 `<workload_name>`），因此案例會依受感染的 Pod 分組，而不會將同一節點上不相關的 Pod 合併在一起。
- 掃描報告中的嚴重與高風險 CVE ID 會儲存在 `neuvector.cve.*` 屬性與可觀察項目中，讓你可以跨叢集搜尋任何 CVE。

## 使用劇本隔離容器

當你的 NeuVector 連線已設定 **控制器 URL** 與憑證後，安全劇本即可隔離受感染的容器並解除隔離：

- **在 NeuVector 中隔離容器** — 在 NeuVector 中解析案例的 **容器** 實體，並以 `{"config": {"quarantine": true}}` 呼叫 `PATCH /v1/workload/{id}`，封鎖進出該 Pod 的所有網路流量。由於這是具中斷性的動作，預設會等待核准。
- **在 NeuVector 中解除容器隔離** — 解除隔離（`{"config": {"quarantine": false}}`），也可直接在劇本執行記錄上透過一鍵 **釋出** 復原操作觸發。

重要的安全行為：

- **僅限容器與 Pod：** NeuVector 的 REST API 只隔離容器與 Pod 工作負載，不隔離 Kubernetes 工作節點或 Linux 主機。僅涉及主機的警示絕不會傳送至 NeuVector 隔離操作。
- **Pod 容器解析：** 在 Kubernetes 中，NeuVector 只接受對 Pod 容器（`share_ns_with` 為空）執行隔離。如果容器 ID 指向子應用程式容器，OneUptime 會自動沿著 `share_ns_with` 隔離對應的 Pod 容器。
- **模糊防護：** 如果不含命名空間的純容器名稱比對到多個命名空間中的多個執行中 Pod，OneUptime 會拒絕猜測並明確讓該步驟失敗，而不是錯誤隔離其他 Pod。
- **受保護的實體：** 在 **安全事件 → 受保護的實體** 下新增類型為 **容器** 的關鍵命名空間或工作負載（例如 `kube-system/*` 或 `neuvector/*`），使劇本絕不會隔離它們。

## 疑難排解

| 症狀 | 原因與修正方式 |
| --- | --- |
| Webhook 傳回 HTTP `401` | 檢查 NeuVector 中是否已啟用 `Use Basic Auth`，使用者名稱是否為 `oneuptime`，密碼是否為有效的伺服器遙測擷取金鑰。 |
| Webhook 傳回 HTTP `400` | 確認 URL 包含從 **傳送警示** 複製的 `?connection=<id>&format=neuvector`，且 NeuVector Webhook 的 `Type` 設為 `JSON`。 |
| 控制器測試因不受信任的憑證錯誤而失敗 | NeuVector 控制器在 `10443` 連接埠上通常使用自我簽署憑證或叢集 CA 憑證。請將簽發憑證的 CA 憑證（PEM 格式）貼上至 **更多欄位 → CA 憑證** 下。 |
| 隔離傳回 HTTP `401` 或 `403` | 確認 **API 金鑰** 的格式為 `name:secret`、尚未過期，且屬於獲准檢視與隔離工作負載的 NeuVector 角色。 |
| 隔離回報該工作負載無法隔離 | 使用主機網路的 Pod（`hostNetwork: true`）以及 NeuVector 自身的系統容器在 NeuVector 中的 `cap_quarantine: false`，無法被隔離。 |

:::details NeuVector 傳送了警示，但沒有儲存任何警示
NeuVector 傳送的內容由背景工作程序儲存：在應用程式上設定了 `DISABLE_QUEUE_WORKERS=true` 且沒有單獨工作程序部署的自行託管安裝中，警示會被接收，卻永遠不會被儲存。**測試連線** 會把它顯示為失敗的 **Background workers** 檢查。把它設為 `false`，或執行工作程序部署（Helm：`worker.enabled: true`）。
:::

## 後續步驟

:::cards
- [安全性事件](/docs/telemetry/security-events): 搜尋、關聯分析 NeuVector 傳送的內容，並據此發出警示。
- [安全案例](/docs/telemetry/security-cases): 處理 NeuVector 的偵測開啟的案例，並透過劇本隔離容器。
- [整合總覽](/docs/integrations/index): 你可以連接的其他工具。
:::
