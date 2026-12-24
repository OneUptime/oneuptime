# Runbook 設定與安全

這是給維運人員和安全審查人員的參考：每類步驟在哪裡執行、步驟受哪些限制和逾時約束、誰可以做什麼，以及 Runbook 如何經過強化。

:::cards
- [每種步驟類型的執行位置](#每種步驟類型的執行位置): Worker、Runner 或人員。
- [輸出上限與逾時](#輸出上限與逾時): 步驟受到的每一項限制。
- [權限](#權限): 細部權限、三個 Runbook 角色，以及角色能觸及哪些 Runbook。
- [強化說明](#強化說明): 沙箱、網路存取和 Runner 驗證。
:::

## 每種步驟類型的執行位置

```mermaid title="哪些步驟在哪裡執行"
flowchart TB
    subgraph ou["OneUptime"]
        worker["Worker"]
        onworker["HTTP request 步驟<br/>AI 步驟"]
    end
    subgraph yours["您的基礎架構"]
        runner["Runner"]
        onrunner["JavaScript 和 Bash 步驟<br/>SSH 和 kubectl 步驟"]
    end
    person["人員"]
    worker --> onworker
    worker -->|"Manual<br/>步驟和核准"| person
    worker --->|"為步驟的<br/>Runner<br/>放入工作"| runner
    runner --> onrunner
```

| 步驟類型 | 執行位置 | 方式 |
| --- | --- | --- |
| Manual | 人員 | 執行會一直等待，直到有人完成或略過該步驟。 |
| JavaScript | Runner | 在 Runner 自己的 JavaScript 沙箱中。 |
| HTTP request | OneUptime Worker | 一次對外 HTTP 呼叫。 |
| Bash | Runner | `bash -c <script>`。 |
| SSH | Runner | 用機密 [變數](/docs/runbooks/variables) 登入、在機器上以 bash 執行指令碼的 SSH 連線。 |
| kubectl | Runner | `bash -c <script>`，`KUBECONFIG` 指向該叢集。 |
| AI | OneUptime Worker | 呼叫專案的 LLM 提供者。 |

## Runner 步驟如何分派

JavaScript、Bash、SSH 和 kubectl 步驟 **絕不在 OneUptime Worker 上執行** 。它們會以工作的形式分派給特定的 [Runbook 代理程式](/docs/runbooks/agents)：一個您安裝在自己基礎架構中某台主機上的小型處理程序。 未選擇 Runner 的步驟會交給 [專案預設 Runner](/docs/runbooks/agents#專案預設-runner) （如果專案有）；否則 JavaScript 步驟會交給 OneUptime 為所有專案執行的 [全域 Runner](/docs/runbooks/agents#全域-runner)。

分派模型：

1. Runbook 步驟的作者在撰寫步驟時從下拉式清單中選擇一個 Runner。
2. 步驟執行時，Worker 在 `RunnerJob` 中插入一列，`targetAgentId` 設為該 Runner 的 ID（未選擇 Runner 的步驟則設為專案預設 Runner 的 ID），狀態為 `Pending`。 在沒有預設 Runner 且使用全域 Runner 的專案中，未選擇 Runner 的 JavaScript 步驟會改為取得 `runsOnGlobalRunner`。
3. 正是這個 Runner（而且只有它）以不可分割的方式認領工作，在本機執行——Bash 和 kubectl 透過 `bash -c <script>`，JavaScript 在其自己的 JavaScript 沙箱中，SSH 透過到機器的連線，每種都填入其引用的變數——並傳回結果。 任何全域 Runner 都可以認領帶有 `runsOnGlobalRunner` 的工作。
4. Worker 以該結果繼續執行 Runbook。

不再有 `RUNBOOK_BASH_ENABLED` 環境旗標。這些步驟在某個部署中能否運作，完全取決於專案中是否有已連線且開啟了 **執行運行手冊** 的 Runner。 JavaScript 步驟也可以在全域 Runner 上執行。

## 輸出上限與逾時

| 限制 | 值 | 適用於 |
| --- | --- | --- |
| 每個步驟的輸出 | **50 KB** 。更長的輸出會被截斷並加上標記。 | 每個自動步驟 |
| 執行逾時 | 預設 **30 秒** | JavaScript、Bash、SSH 和 kubectl 步驟 |
| 請求逾時 | 預設 **30 秒** | HTTP request 步驟 |
| 每個請求的回應 | **10 MB** 。更大的回應不會被讀取，步驟會失敗。 | HTTP request 步驟 |
| 認領逾時 | 預設 **2 分鐘** ：Worker 等待所選 Runner 認領工作、超過即判定失敗的時間 | JavaScript、Bash、SSH 和 kubectl 步驟 |
| 逾時範圍 | **1 秒到 1 小時** | 每種逾時 |
| 等待人員 | 無限制 | Manual 步驟和核准 |

在 Runbook 的 **步驟** 頁面上，依步驟在其 **更多欄位** 中設定逾時；欄位留空即保留預設值。超出範圍的值會在步驟執行時被限制在範圍內，因此輸入錯誤的設定既無法關閉逾時，也無法無限期佔用 Worker 的位置。

## 權限

Runbook 權限位於 `Runbook` 權限群組中：

- `CreateRunbook`、`EditRunbook`、`DeleteRunbook`、`ReadRunbook` —— 管理 Runbook 範本。
- `CreateRunbookExecution`、`EditRunbookExecution`、`DeleteRunbookExecution`、`ReadRunbookExecution` —— 啟動、勾選、刪除和讀取執行。
- `CreateRunbookRule`、`EditRunbookRule`、`DeleteRunbookRule`、`ReadRunbookRule` —— 管理自動觸發規則。
- `CreateRunner`、`EditRunner`、`DeleteRunner`、`ReadRunner` —— 管理在您自己基礎架構中執行步驟的 Runner。（在更名為 Runner 之前它們叫做 `*RunbookAgent`；現有的授權已經遷移，無需重新指派。）
- `RunbookAdmin`、`RunbookMember`、`RunbookViewer`（角色）—— `RunbookAdmin` 建構 Runbook、其規則以及執行它們的 Runner，並執行 Runbook。`RunbookMember` 開啟 Runbook 及其執行並執行它們（啟動執行、完成或略過其步驟、取消執行），但不建立、變更或刪除任何 Runbook 或 Runner。`RunbookViewer` 只讀取 Runbook 及其執行，不執行任何東西。`RunbookAdmin` 包含上述所有細部權限。

角色會執行其範圍所及的 Runbook。限定於某些標籤的 `RunbookMember`、`RunbookAdmin` 或 `ProjectMember` 授權，可以啟動並推進帶有這些標籤之 Runbook 的執行；限定於 **Owned** 的授權，可以啟動並推進其團隊擁有之 Runbook 的執行。`CreateRunbookExecution` 和 `EditRunbookExecution` 針對的是沒有標籤的執行，因此能觸及專案中的每個 Runbook；限定於 **Owned** 時，能觸及其團隊擁有的 Runbook。核准一項會啟動 Runbook 的修復建議，也以同樣方式檢查。

在上述任一權限上設定帶標籤的封鎖，都會排除帶有這些標籤的 Runbook，無論由哪個權限來執行它們；`EditRunbookExecution` 上的封鎖只阻止推進其執行，不阻止啟動。因封鎖而無法執行某個 Runbook 的人，也不能讓 Runbook 規則、AI 規則、工作流程或劇本來啟動它，也不能核准劇本中執行它的步驟。已經啟動它的規則、工作流程或劇本，在修改其餘部分時會保留它。

Runbook 的排程和 Webhook 會在無人在場時啟動執行，因此設定其中任何一個都需要編輯並執行該 Runbook 的權限，檢視其 Webhook URL 也是如此。關閉它們只需要編輯權限。請參閱 [Runbook 觸發器](/docs/runbooks/triggers#誰可以設定觸發器)。

Runbook 變數不在 `RunbookAdmin` 的範圍內，該角色只讀取變數，以便在自己撰寫的步驟中選擇它們。管理變數需要 `ProjectOwner` 或 `ProjectAdmin`，或者 `CreateRunbookSecret`, `EditRunbookSecret`, `DeleteRunbookSecret` 和 `ReadRunbookSecret` 權限：這些是 Runbook 機密的權限，在機密變成變數時保留了原來的名稱。請參閱 [Runbook 變數](/docs/runbooks/variables)。

**運行手冊 → 設定** 下的擁有者規則和標籤規則同樣不在 `RunbookAdmin` 的範圍內。管理它們需要 `ProjectOwner` 或 `ProjectAdmin`，或者 `CreateRunbookOwnerRule` 和 `CreateRunbookLabelRule` 權限及其對應的編輯、刪除和讀取權限。

關於角色和細部權限如何組合，請參閱 [使用者、團隊與權限](/docs/permissions/index)。

## 佇列與 Worker

運行手冊執行在 PostgreSQL 中的 `Runbook` 佇列上執行。每個 Worker 處理程序預設同時執行最多 25 個執行；設定 `RUNBOOK_CONCURRENCY` 可調高或調低該數量。

透過 API 勾選手動步驟後，執行會重新加入佇列，從下一個步驟繼續。它會以 `Scheduled` 狀態等待，直到 Worker 再次認領，而佇列中的執行永遠不會因為等待而失敗。

已排入佇列的執行，其工作可能在 Worker 接手之前遺失，例如工作在執行被標記為 Running 之前就失敗了。OneUptime 每五分鐘會為每個已等待五分鐘以上的執行尋找其工作。工作不見時，執行會被重新排入佇列，因此會在十分鐘內開始，其頁面也會說明時間。重新排入佇列三次後工作又遺失的執行，或到那時已等待一天的執行，會連同原因被標記為失敗，因此不會再拖住其運行手冊的排程。工作仍在佇列中的執行則不受影響，無論等待多久。

## 強化說明

- **JavaScript、Bash、SSH 和 kubectl** 在您掌控的 Runner 主機上執行，而不是在 OneUptime Worker 上。JavaScript 在 Runner 自己的 JavaScript 沙箱中執行，這是一個獨立的直譯器，擁有 128 MB 記憶體，無法存取 Runner 的檔案系統或處理程序；它可以用 `axios` 發出 HTTP 請求，但發往私人網路、回送和鏈路本機位址的請求會被拒絕。Bash 以 `bash -c` 執行，其逾時在 Runner 上強制執行。 未選擇 Runner 的 JavaScript 步驟會在專案預設 Runner 上執行；如果沒有設定，則在全域 Runner 上執行。
- **SSH 步驟** 只有在機器出示步驟填寫的某把主機金鑰時才會登入。未填寫主機金鑰的步驟接受任何金鑰，並在輸出中註明機器出示的金鑰，以便填寫到步驟中。
- **HTTP 步驟** 使用寬鬆的狀態驗證，因此 4xx 或 5xx 回應會被記錄為失敗的步驟，而不是作為例外擲回，記錄的輸出也會反映上游實際傳回的內容。不會追蹤重新導向。Worker 絕不呼叫回送或鏈路本機位址，例如雲端中繼資料端點；在 OneUptime Cloud 上，它也會拒絕私人網路位址，自行託管的 OneUptime 則在設定 `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true` 時拒絕。
- **AI 步驟** 永遠看不到事件的私人備註，也看不到 Slack 和 Microsoft Teams 的訊息；前面步驟的輸出會被掃描是否含有機密資訊，並在到達模型之前被遮蔽。內嵌圖片和很長的編碼資料不會進入提示詞。請參閱 [AI](/docs/runbooks/authoring#ai)。
- **全域 Runner** 只執行 JavaScript 步驟，每個步驟都在為它建立、結束後丟棄的沙箱中執行，只能存取公用網際網路位址，最長 5 分鐘，而且同一專案同時最多執行三個步驟。它們只會取得步驟所屬專案中已為全域 Runner 開啟的機密變數；內建的全域 Runner 持有自己的金鑰，不持有伺服器的任何其他東西。請參閱 [全域 Runner](/docs/runbooks/agents#全域-runner)。
- **Runner 驗證** 使用 ID 和秘密金鑰，以環境變數設定在 Runner 容器上。在伺服器端，Runner 的權威身分來自與所提供的 ID 和金鑰對應的資料庫列：即使金鑰外洩，用戶端也無法冒充另一個 Runner。
- **機密變數** 靜態加密儲存，API 從不傳回，只在其列出的 Runner 認領引用它們的步驟時交給這些 Runner。當機密變數允許全域 Runner 使用時，它也會交給認領了該變數所屬專案中步驟的全域 Runner。Runner 會把步驟收到的每個機密在步驟輸出中取代為 `[REDACTED]`，OneUptime 在儲存輸出之前還會再取代一次。由 OneUptime 自己發送的 HTTP 請求步驟，會得到它引用的、屬於自己專案的每個機密，並在它記錄的回應中隱藏這些機密。

## 資料庫資料表

| 資料表 | 內容 |
| --- | --- |
| `Runbook` | 範本：名稱、slug、描述、`isEnabled`、標籤，以及以 JSON 儲存的步驟。 |
| `RunbookExecution` | 每次執行一列，具有可為空值的外鍵 `incidentId`、`alertId` 和 `scheduledMaintenanceId`，以及一個 JSON 陣列 `stepExecutions`，保存步驟和每個步驟狀態的快照。 |
| `RunbookRule` | 自動觸發規則，具有判別欄位 `triggerEntityType`（Incident、Alert、ScheduledMaintenance）、與要啟動之 Runbook 的多對多關聯，以及比對依據：JSON 欄 `criteria`（條件），加上指向監測器、事件嚴重性、警示嚴重性、標籤和監測器標籤的多對多連結，以及標題、描述、監測器名稱和監測器描述的比對模式。 |
| `Runner` | 每個已安裝的 Runner 一列：名稱、秘密金鑰、`lastAlive`、`connectionStatus`、主機資訊和功能。 全域 Runner 設定了 `isGlobalRunner`，且不屬於任何專案；專案預設 Runner 設定了 `isProjectDefault`。 |
| `RunnerJob` | 每個分派給 Runner 的步驟一列：`targetAgentId`（步驟作者選擇的 Runner）、步驟類型、指令碼或酬載、狀態（`Pending` → `Claimed` → `Running` → `Succeeded`、`Failed`、`TimedOut` 或 `Cancelled`）、認領期限、租約、輸出和結束代碼。 `runsOnGlobalRunner` 標記任何全域 Runner 都可以認領的步驟。 |
| `RunbookVariable` | Runbook 變數：專案的全域變數，以及在 `runbookId` 中指明所屬 Runbook 的 Runbook 自有變數；機密的值已加密，以及可以接收機密的 Runner。 |

## 維運建議

- **確保您在步驟上選擇的 Runner 是健康的。** 如果需要備援，可以再執行一個 Runner 並把步驟分配給兩者，或者準備一個指向另一個 Runner 的備用 Runbook。
- **記錄 URL，而不是大量資料。** 如果某個步驟產生超過幾 KB 的輸出，請把它寫入物件儲存或記錄系統，並傳回 URL。
- **冪等性很重要。** 如果 Worker 在步驟進行中重新啟動而執行隨後恢復，HTTP request 或 AI 步驟會再次執行。Runner 上的步驟每次執行最多分派一次，但指令碼可能在失敗前已部分執行，而您也可能再次執行 Runbook。請把步驟設計成可以安全重試。

## 後續步驟

:::cards
- [Runbook 代理程式](/docs/runbooks/agents): 安裝、維運 Runner 並排解問題。
- [Runbook 變數](/docs/runbooks/variables): 步驟使用的值和機密，以及接收它們的 Runner。
- [使用者、團隊與權限](/docs/permissions/index): 角色、標籤和團隊如何決定誰能執行什麼。
:::
