# 命令參考

`oneuptime` CLI 的每個命令，以及它的引數、選項和預設值。在任何命令後加上 `--help`，即可在終端機中看到相同的內容。

:::cards
- [全域選項](#全域選項): 每個命令都接受的選項。
- [登入與情境](#登入與情境): login 和 context 命令。
- [資源命令](#資源命令): 每個資源的操作、欄位和動作。
- [其他命令](#其他命令): deploy、dbt upload、dsym upload、data-checks apply、whoami、resources、version 和 help。
:::

## 命令總覽

```mermaid title="oneuptime CLI 的命令"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident、monitor<br/>等每種資源"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## 全域選項

| 選項 | 作用 | 預設值 |
| --- | --- | --- |
| `--api-key <key>` | 此命令使用的 API 金鑰 | `ONEUPTIME_API_KEY`，然後是情境的金鑰 |
| `--url <url>` | 此命令使用的 OneUptime 位址 | `ONEUPTIME_URL`，然後是情境的 URL |
| `--context <name>` | 此命令使用的已儲存情境 | 目前情境 |
| `-o, --output <format>` | `json`、`table`、`wide` 或 `yaml` | 終端機中為 `table`，管道中為 `json` |
| `--json` | 等同於 `-o json` | |
| `-q, --quiet` | 僅輸出資源 ID，每行一個 | |
| `--no-color` | 不帶顏色地印出 | 帶顏色，除非設定了 `NO_COLOR` |
| `-V, --version` | 印出 CLI 的版本 | |
| `-h, --help` | 顯示命令的說明 | |

選項可以寫在命令前後：`oneuptime --context staging incident list` 和 `oneuptime incident list --context staging` 的效果相同。

每個命令都接受 `-o` 和 `--json`，因此下面的表格省略了它們。回應是一句話的命令（例如 `delete`）會印出這句話，除非 `-o json` 或 `--json` 要求 JSON：請參閱 [輸出格式](/docs/cli/output-formats#json)。

## 登入與情境

### `oneuptime login`

驗證並將 API 金鑰和位址儲存為情境，同時將其設為目前情境。請參閱 [登入](/docs/cli/authentication#登入)。

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| 引數或選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `[api-key]` | 否 | 你專案的 API 金鑰（省略時將提示輸入） | |
| `[instance-url]` | 否 | 你的 OneUptime 位址，例如 `https://oneuptime.com` | |
| `--context-name <name>` | 否 | 儲存情境所用的名稱 | `default` |
| `--api-key-stdin` | 否 | 從標準輸入讀取 API 金鑰 | |
| `--skip-verify` | 否 | 不向 OneUptime 驗證直接儲存憑證 | |

### `oneuptime context list`

列出已儲存的情境；`*` 標出目前的情境。API 金鑰從不列出：JSON 給出每個情境的 `name`、`apiUrl` 和 `isCurrent`。

```bash
oneuptime context list
```

### `oneuptime context use`

將已儲存的情境設為目前情境。

```bash
oneuptime context use <name>
```

| 引數 | 必要 | 說明 |
| --- | --- | --- |
| `<name>` | 是 | 已儲存情境的名稱 |

### `oneuptime context current`

顯示目前情境的名稱和 URL，以及除前四個和後四個字元外都被隱藏的 API 金鑰。

```bash
oneuptime context current
```

### `oneuptime context delete`

刪除已儲存的情境。如果它是目前情境，剩下的第一個情境成為目前情境。

```bash
oneuptime context delete <name>
```

| 引數 | 必要 | 說明 |
| --- | --- | --- |
| `<name>` | 是 | 已儲存情境的名稱 |

## 資源命令

`<resource>` 是某種記錄的命令，來自 [資源](#資源) 表格，例如 `incident` 或 `monitor`。資源帶有 API 為它接受的操作，大多數是全部七種，`oneuptime <resource> --help` 會列出它自己的操作。範例請參閱 [資源操作](/docs/cli/resource-operations)。

### `oneuptime <resource> list`

列出記錄，最新的在前。標籤則依名稱排列，帶編號的標籤在前（`2. Team` 在 `10. Owner` 之前）。透過拖曳排序的記錄（例如事件狀態）依該順序列出。

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| 選項 | 作用 | 預設值 |
| --- | --- | --- |
| `--query <json>` | JSON 形式的篩選 | 金鑰可讀取的所有記錄 |
| `--limit <n>` | 最多傳回的記錄數，最多 10,000 | `10` |
| `--skip <n>` | 先跳過多少筆記錄 | `0` |
| `--sort <json>` | JSON 形式的順序：`{"<field>":"ASC"}` 或 `{"<field>":"DESC"}` | 最新的在前 |
| `--fields <names>` | 要傳回的欄位，以逗號分隔；關聯記錄的欄位寫在點號後面，例如 `currentIncidentState.name` | 金鑰可讀取的所有欄位 |
| `--all` | 每次 100 筆、最多 100,000 筆地傳回所有符合的記錄，取代 `--limit` 和 `--skip`。僅限記錄：遙測資料沒有 `--all` | |

### `oneuptime <resource> get`

讀取一筆記錄。

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| 引數或選項 | 必要 | 說明 |
| --- | --- | --- |
| `<id>` | 是 | 記錄的 ID，一個 UUID |
| `--fields <names>` | 否 | 要傳回的欄位，以逗號分隔。預設：金鑰可讀取的所有欄位 |

### `oneuptime <resource> create`

建立一筆記錄並印出它。

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| 選項 | 必要 | 說明 |
| --- | --- | --- |
| `--<field> <value>` | 建立時必須提供的欄位 | 欄位的值：`--title <text>`、`--incident-severity-id <id>`、`--labels <ids>`。`oneuptime <resource> create --help` 會列出它們。僅限記錄 |
| `--data <json>` | 否 | 以 JSON 表示的記錄 |
| `--file <path>` | 否 | 包含該記錄的 JSON 檔案。與 `--data` 一起給出時使用檔案 |

旗標會疊加在 `--data` 或 `--file` 之上。以使用者 ID 指定某人的欄位還有一個以電子郵件地址指定此人的旗標：`--user-email` 對應 `--user-id`。

### `oneuptime <resource> update`

更改你給出的欄位。

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| 引數或選項 | 必要 | 說明 |
| --- | --- | --- |
| `<id>` | 是 | 記錄的 ID |
| `--<field> <value>` | 否 | 要更改的欄位：`oneuptime <resource> update --help` 會列出它們。僅限記錄 |
| `--data <json>` | 否 | 以 JSON 表示的要更改的欄位 |
| `--file <path>` | 否 | 包含要更改欄位的 JSON 檔案。與 `--data` 一起給出時使用檔案 |

### `oneuptime <resource> delete`

刪除一筆記錄。在終端機中會要求確認，在非互動模式下需要 `--force` 或 `-y`。

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| 引數或選項 | 必要 | 說明 |
| --- | --- | --- |
| `<id>` | 是 | 記錄的 ID |
| `--force` | 否 | 略過確認（非互動模式下必要） |
| `-y, --yes` | 否 | 略過確認（`--force` 的別名） |
| `--workflows-run-as <value>` | 否 | 僅限自訂角色：刪除角色後，以該角色身分執行的工作流程改以什麼身分執行，`Default` 或 `CustomRole`。工作流程以其身分執行的角色，只有加上它才會被刪除 |
| `--workflows-run-as-custom-role-id <id>` | 否 | 僅限自訂角色：與 `--workflows-run-as CustomRole` 一起，提供它們改以其身分執行的另一個自訂角色 |

### `oneuptime <resource> count`

統計記錄並印出數字。

```bash
oneuptime <resource> count [--query <json>]
```

| 選項 | 必要 | 說明 |
| --- | --- | --- |
| `--query <json>` | 否 | JSON 形式的篩選。不給出時為金鑰可讀取的所有記錄 |

### `oneuptime <resource> count-by-group`

依一到三個欄位的值統計記錄，每個值印出一列及其數量，數量最多的在前，最多 1,000 列。

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| 選項 | 必要 | 說明 |
| --- | --- | --- |
| `--group-by <fields>` | 是 | 一到三個欄位，以逗號分隔，例如 `currentIncidentStateId`。`oneuptime <resource> count-by-group --help` 會列出資源可以分組的欄位 |
| `--query <json>` | 否 | JSON 形式的篩選。不給出時為金鑰可讀取的所有記錄 |

### `oneuptime <resource> fields`

列出資源的欄位：每個欄位的用途、類型、建立時是否必須提供，以及設定它的旗標。它直接從 CLI 本身讀取這些資訊，不需要 API 金鑰，也不傳送請求。

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

像儀表板按鈕那樣，把事件、警示或它們的片段移到專案的已確認狀態。已確認或處於之後狀態的記錄保持不變。

```bash
oneuptime <resource> acknowledge <id>
```

| 引數 | 必要 | 說明 |
| --- | --- | --- |
| `<id>` | 是 | 記錄的 ID |

### `oneuptime <resource> resolve`

把事件、警示或它們的片段移到專案的已解決狀態。

```bash
oneuptime <resource> resolve <id>
```

| 引數 | 必要 | 說明 |
| --- | --- | --- |
| `<id>` | 是 | 記錄的 ID |

### `oneuptime <resource> start`

把維護事件移到專案的進行中狀態。

```bash
oneuptime <resource> start <id>
```

| 引數 | 必要 | 說明 |
| --- | --- | --- |
| `<id>` | 是 | 該事件的 ID |

### `oneuptime <resource> end`

把維護事件移到專案的已結束狀態。

```bash
oneuptime <resource> end <id>
```

| 引數 | 必要 | 說明 |
| --- | --- | --- |
| `<id>` | 是 | 該事件的 ID |

### `oneuptime <resource> add-note`

為事件、警示、它們的片段或維護事件新增備註。

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| 引數或選項 | 必要 | 說明 |
| --- | --- | --- |
| `<id>` | 是 | 記錄的 ID |
| `--note <markdown>` | 是 | 以 Markdown 撰寫的備註 |
| `--public` | 否 | 在記錄的狀態頁面上發布備註，並通知其訂閱者。僅限事件、它們的片段和排定維護 |

### `oneuptime <resource> breakdown`

僅限 `cloud-cost`。某個期間內各個雲端的成本，依 **雲端 → 支出 → 成本** 的方式拆分，每一列旁邊並列上一時段：依服務、區域、帳戶、資源、應用程式平台環境、應用程式、標記的值或成本檢視的群組。它依金鑰有權讀取成本的方式讀取。請參閱 [報告與匯出](/docs/telemetry/cloud-costs#報告與匯出)。

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--by <dimension>` | 否 | 依什麼拆分支出：`service`、`region`、`account`、`resource`、`environment`、`app`、`tag` 或 `group` | `service` |
| `--tag-key <key>` | 搭配 `--by tag` 時 | 依其值拆分支出的標記，例如 `team` | |
| `--view <id>` | 搭配 `--by group` 時 | 依其群組拆分支出的成本檢視 | |
| `--period <period>` | 否 | 要讀取的日期：`this-month`、`last-month`、`last-week` 或 `last-30-days`，依 UTC 日曆 | `this-month` |
| `--start-date <date>` | 否 | 第一天，例如 `2026-11-01`，取代 `--period` | |
| `--end-date <date>` | 否 | 最後一天，例如 `2026-11-30`，搭配 `--start-date` 使用 | |
| `--account <id...>` | 否 | 僅限此雲端帳戶的成本；可重複以指定多個 | 所有帳戶 |
| `--currency <code>` | 否 | 幣別，例如 `USD` | 大多數帳戶的計費幣別 |
| `--basis <basis>` | 否 | 成本基準：`billed`、`amortized` 或 `net` | 專案的基準 |
| `--no-compare` | 否 | 不顯示上一時段 | |
| `--csv` | 否 | 輸出「成本」頁面上 **下載 CSV** 提供的 CSV | |

### `oneuptime <resource> export`

僅限 `cloud-cost`。某個期間的所有成本，作為 FOCUS 1.2 檔案，供讀取 FOCUS 的財務工具使用。一次最多 93 天。請參閱 [FOCUS](/docs/telemetry/cloud-costs#focus)。

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--period <period>` | 否 | 要匯出的日期：`this-month`、`last-month`、`last-week` 或 `last-30-days` | `last-month` |
| `--start-date <date>` | 否 | 第一天，例如 `2026-10-01`，取代 `--period` | |
| `--end-date <date>` | 否 | 最後一天，例如 `2026-12-31`，搭配 `--start-date` 使用 | |
| `--account <id...>` | 否 | 僅限此雲端帳戶的成本；可重複以指定多個 | 所有帳戶 |
| `--file <path>` | 否 | 把檔案寫到這裡 | 標準輸出 |

### 資源

OneUptime API 的每個資源都是一個命令，帶有 API 為它接受的操作、`fields`，以及具備動作的記錄的那些動作：

{{CLI_RESOURCE_COMMANDS}}

CLI 與 OneUptime 一同發布，因此 `oneuptime resources` 列出的是你所安裝版本的命令。

### API 請求

每個操作都是對 API 的一次請求，金鑰放在 `APIKey` 標頭中。`<path>` 是資源的 API 路徑，由 `oneuptime resources` 給出：`incident` 對應 `/incident`，`on-call-policy` 對應 `/on-call-duty-policy`。

| 操作 | 請求 | 請求內文 |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`、`select`、`skip`、`limit` 和 `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | 無，或在提供 `--workflows-run-as` 時為 `miscDataProps` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` 和 `groupBy` |

動作會讀取專案的各個狀態和該記錄，然後像儀表板按鈕那樣在記錄的狀態時間軸上建立一列：對事件執行 `acknowledge` 會建立一個 `incident-state-timeline`。`add-note` 建立一個 `incident-internal-note`，加上 `--public` 時則建立一個 `incident-public-note`。電子郵件旗標會先列出專案中使用該地址的團隊成員。當 OneUptime 拒絕金鑰無法讀取的欄位時，列出或讀取會去掉該欄位重新請求。

## 其他命令

### `oneuptime deploy`

從管線記錄一次部署或其他變更：它會繪製在服務的圖表上，OneUptime AI 調查事件時也會讀取它。它使用遙測擷取金鑰寫入，而不是 API 金鑰。請參閱 [部署與變更](/docs/telemetry/change-events)。

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--service <name>` | 否 | 被部署的服務 | 作用於整個專案的變更 |
| `--service-version <version>` | 否 | 部署的版本 | |
| `--previous-version <version>` | 否 | 它所取代的版本 | |
| `--commit <sha>` | 否 | 部署的提交 | |
| `--repository <url>` | 否 | 該提交所在的儲存庫 | |
| `--branch <name>` | 否 | 部署的分支 | |
| `--pull-request <number>` | 否 | 部署的拉取請求 | |
| `--environment <name>` | 否 | 部署到的環境 | |
| `--title <title>` | 否 | 變更的標題；部署以外的其他類型需要提供 | `Deploy <version>` |
| `--description <text>` | 否 | 變更的詳細資訊 | |
| `--type <type>` | 否 | 變更的類型，例如 `config-change` 或 `rollback` | `deployment` |
| `--time <time>` | 否 | 變更發生的時間，例如 `2026-10-19T10:00:00Z` | 現在 |
| `--attribute <key=value...>` | 否 | 更多屬性，形式為 `key=value`，一個或多個 | |
| `--ingestion-key <key>` | 否 | 專案的遙測擷取金鑰 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

在一次建置之後，從 CI 或 dbt Cloud 作業把 dbt 專案的產物傳送到資料可觀測性。它的模型顯示在它們建置的資料表上，並附有血緣；它的測試顯示在 OneUptime 的檢查旁邊，並且可以觸發警示；每次建置都是該專案管道的一次執行。它從 dbt 的目標資料夾讀取 `manifest.json` 和 `run_results.json`，只傳送資料可觀測性會讀取的內容，並使用遙測擷取金鑰寫入，而不是 API 金鑰。你的儀表板中資料可觀測性的文件頁面展示了如何在 CI 作業中使用它。

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--target-path <dir>` | 否 | dbt 寫入其產物的資料夾 | `target` |
| `--manifest <file>` | 否 | 要傳送的清單 | 目標資料夾中的 `manifest.json` |
| `--run-results <file>` | 否 | 要傳送的執行結果 | 目標資料夾中的 `run_results.json` |
| `--project <name>` | 否 | dbt 專案的名稱，僅在不傳送清單時需要 | 清單中的專案 |
| `--ingestion-key <key>` | 否 | 專案的遙測擷取金鑰 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

在一次建置之後，從 CI 或 Xcode 建置階段傳送 iOS 應用程式的 dSYM，讓 **例外** 中它的當機和卡頓的框架以其函式命名，並在不同版本之間按函式分組。它在你的電腦上讀取每個 dSYM：一個 `.dSYM` 套件、包含它們的資料夾（例如封存的 `dSYMs` 資料夾）、App Store Connect 提供的包含它們的 zip，或 dSYM 的 DWARF 檔案。它只傳送每個二進位檔的 UUID、架構和函式名稱，並使用遙測擷取金鑰寫入，而不是 API 金鑰。函式已被移除的二進位檔會被略過，並發出警告。當 OneUptime 忙碌並要求它等待時，它會依要求等待（最長 1 分鐘）後重新傳送；第 5 次嘗試仍被拒絕時，它會失敗。請參閱 [上傳 dSYM](/docs/rum/mobile-setup#上傳-dsym)。

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--app <name>` | 否 | 這些 dSYM 所屬的應用程式，以其 `service.name` 表示，與它們一起保存 | |
| `--ingestion-key <key>` | 否 | 專案的遙測擷取金鑰 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

讓專案的資料檢查與一個 YAML 檔案一致，因此檢查可以保存在儲存庫中，並像程式碼一樣接受審查。檔案中任何一處有錯誤，就不會套用任何內容，並以錯誤結束。檔案的格式請參閱 [檢查與對帳](/docs/data-observability/checks)。

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--dry-run` | 否 | 說明會有哪些變更，但不做任何變更 | 關閉 |
| `--prune` | 否 | 刪除先前的 apply 所建立、但檔案中已不再提到的檢查 | 關閉 |

### `oneuptime whoami`

顯示下一個命令將使用的 URL 和 API 金鑰（金鑰已遮蔽），以及它們來自的情境。不加 `--check` 時，它不呼叫 OneUptime。請參閱 [檢查 CLI 將使用什麼](/docs/cli/authentication#檢查-cli-將使用什麼)。

```bash
oneuptime whoami [--check]
```

| 選項 | 必要 | 說明 |
| --- | --- | --- |
| `--check` | 否 | 詢問 OneUptime 是否接受該金鑰，並顯示金鑰所屬的專案、你的 OneUptime 的版本和 CLI 的版本 |

### `oneuptime resources`

列出 CLI 為之提供命令的每種記錄：它的命令、單數和複數名稱、類型和 API 路徑，以及總數。JSON 給出每種記錄的 `name`、`singularName`、`pluralName`、`modelType`、`apiPath`、`operations` 和 `actions`。

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--type <type>` | 否 | 記錄用 `database`，遙測資料用 `analytics` | 兩者都有 |
| `--search <term>` | 否 | 依命令名稱、單複數名稱或 API 路徑篩選資源 | |

### `oneuptime doctor`

檢查 CLI 憑證、伺服器可達性、CLI 與伺服器版本一致性、驗證狀態；使用主 API 金鑰時，還會檢查伺服器自身的檢查所發現的問題：也就是 Admin Dashboard 中 OneUptime 健康狀態所列出的問題，來自 `/api/admin/health/doctor`。

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

當伺服器列出需要修正的問題（例如 PostgreSQL 沒有回應）時，`server-health` 檢查會失敗，命令隨後以代碼 1 結束。當某個問題只值得查看，或伺服器的某項檢查無法執行時，它會發出警告；只有在伺服器沒有發現任何問題時，它才會通過。每個問題都會連同修正方式列在該檢查之下。使用任何其他 API 金鑰時，會略過此檢查。

使用 `--json` 時，`server-health` 檢查會有一份 `findings` 清單，每一項都有伺服器的固定 `id`（例如 `postgres` 或 `setup-email`）、`level`（`fix` 或 `warn`）、`title`、`sentence`、`fix` 和 `link`（修正它的 Admin Dashboard 頁面或指南），以及一份 `unchecked` 清單，列出無法執行的檢查，每一項都有 `check`、`title` 和 `sentence`。

使用 `--compose` 或 `--kubernetes` 時，它會直接檢查安裝本身，不需要 API 金鑰。`--compose` 會在以 Docker Compose 安裝 OneUptime 的資料夾（指定的資料夾或目前的資料夾）中執行 `npm run doctor` 的檢查：也就是該資料夾自己的檢查，因此一律是安裝在那裡的版本的檢查。它會使用你 `PATH` 中的 `node` 執行這些檢查，與 `npm run doctor` 相同。`--kubernetes` 會在任何裝有 `kubectl` 的電腦上（包括 Windows，不需要 bash、jq 或 curl）檢查 `kubectl` 能連到的 Helm 發行：每個 Pod 以及某個 Pod 無法啟動或不斷重新啟動的原因、它們執行所在的節點、升級的 migrate Job、PersistentVolumeClaim、自動調整規模、chart 在你的 values 中發現的內容、在 app Pod 內詢問 OneUptime 認為自身出了什麼問題，以及從你的電腦能否以它信任的憑證，透過大家開啟的位址連到這個 OneUptime。`--context` 在那裡指定 kubectl 情境，作用與 `--kube-context` 相同。`diagnose.sh` 仍會從資料庫的 Pod 內部檢查資料庫，並檢查資源使用量和 ingress，以及寫出支援套件。

兩者都會先列出最嚴重的發現，每項發現都附有修正方法，使用 `npm run doctor` 和 `diagnose.sh` 給它們的 ID，並以相同的說法列出 OneUptime 認為自身出了什麼問題。使用 `--json` 時，兩者都會把這次執行輸出為一份格式固定的 JSON 文件，也就是 `Scripts/Install/DoctorReport.schema.json` 所描述的格式，其中的 `tool` 在 `--compose` 時為 `npm-run-doctor`，在 `--kubernetes` 時為 `oneuptime-doctor`。使用 `-q` 時，一切正常就不會輸出任何內容，否則只輸出需要注意的事項。沒有需要修正的問題時，兩者都以 `0` 結束；有需要修正的問題時以 `1` 結束。`--compose` 就像 `npm run doctor` 一樣，只在 doctor 本身無法執行或無法完成時以 `2` 結束：它不接受的選項、沒有安裝任何 OneUptime 的資料夾、無法寫出的支援套件，或它本身的錯誤。OneUptime 自身無法執行的檢查會列在那裡，但不會改變結束代碼。`--kubernetes` 就像 `diagnose.sh` 一樣，在沒有需要修正的問題、但某項檢查無法執行或所有檢查都無法執行時以 `2` 結束：收到了它不接受的選項、沒有 `kubectl`、無法連到叢集、無法判斷 OneUptime 執行所在的命名空間、Kubernetes 沒有給予某項檢查所需的權限、`kubectl` 無法讀取某項檢查所需的內容、`--component` 指定了 OneUptime 沒有執行的元件，或 OneUptime 自身的某項檢查無法執行。

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--compose [folder]` | 否 | 以 `npm run doctor` 的檢查，檢查在此資料夾中以 Docker Compose 安裝的 OneUptime | 目前的資料夾 |
| `--kubernetes` | 否 | 檢查 `kubectl` 能連到的 OneUptime Helm 發行 | |
| `-n, --namespace <namespace>` | 否 | 搭配 `--kubernetes`：OneUptime 執行所在的命名空間 | 帶有 `appname=oneuptime` 標籤的 Pod 所在的命名空間 |
| `-r, --release <release>` | 否 | 搭配 `--kubernetes`：Helm 發行 | 從 app Pod 的標籤讀取 |
| `--kube-context <context>` | 否 | 搭配 `--kubernetes`：要使用的 kubectl 情境 | 目前的情境 |
| `--component <component>` | 否 | 搭配 `--kubernetes`：只讀取此元件的日誌，例如 `app` 或 `nginx` | 每個元件 |
| `--all` | 否 | 也列出通過的檢查 | |
| `--logs` | 否 | 顯示每個元件記錄的錯誤 | |
| `--since <duration>` | 否 | 搭配 `--logs`：要往回讀取多久，例如 `30m`、`6h` 或 `2d` | `1h` |
| `--reference <reference>` | 否 | 搭配 `--compose`：顯示提及錯誤訊息所給參考編號的日誌行 | |
| `--fix` | 否 | 搭配 `--compose`：提供它能進行的每項修正，並在你回答是時進行 | |
| `--yes` | 否 | 搭配 `--fix`：不經詢問就進行它提供的每項修正 | |
| `--bundle` | 否 | 搭配 `--compose`：另外寫出一個可附加到支援請求的封存檔。在 Kubernetes 上，由 `diagnose.sh --bundle` 寫出 | |

### `oneuptime logs`

使用便於維運的服務、嚴重等級、時間範圍與文字搜尋篩選條件查詢並追蹤應用程式日誌。

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| 選項 | 必要 | 說明 | 預設值 |
| --- | --- | --- | --- |
| `--service <name>` | 否 | 依服務名稱或 UUID 篩選 | |
| `--severity <level>` | 否 | 依嚴重等級篩選：`Trace`、`Debug`、`Information`、`Warning`、`Error` 或 `Fatal` | |
| `--since <duration>` | 否 | 相對時間如 `15m`、`1h`、`24h`、`7d`，或 ISO 時間戳記 | `1h` |
| `--search <text>` | 否 | 篩選符合此文字的日誌內容 | |
| `--limit <n>` | 否 | 每次查詢傳回的最大日誌筆數 | `50` |
| `-f, --follow` | 否 | 持續輪詢新日誌直到中斷 | |
| `--interval <seconds>` | 否 | 啟用 `--follow` 時的輪詢間隔（秒）。每次輪詢沒有新日誌時，等待時間加倍，最長 30 秒；有新日誌到達時恢復為此間隔 | `2` |

### `oneuptime completion`

產生適用於 `bash`、`zsh`、`fish` 或 `powershell` 的 Shell 補全指令碼。 The script completes the commands, a resource's subcommands, each command's flags, the formats `-o` takes and the shells. After `--context`, `context use` and `context delete` it offers the contexts saved in `~/.oneuptime/config.json`, read as you complete with `jq`, or with `node` where there is no `jq`, so a context saved after you loaded the script is offered too.

```bash
oneuptime completion <shell>
```

| 引數 | 必要 | 說明 |
| --- | --- | --- |
| `<shell>` | 是 | 目標 Shell：`bash`、`zsh`、`fish` 或 `powershell` |

Load the script in your shell's startup file:

| Shell | Line to add |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

印出 CLI 的版本，與 `oneuptime --version` 相同。

```bash
oneuptime version
```

### `oneuptime help`

顯示 CLI 或某個命令的說明。

```bash
oneuptime help [command]
```

## 環境變數

| 變數 | 作用 |
| --- | --- |
| `ONEUPTIME_API_KEY` | 沒有 `--api-key` 旗標提供金鑰時使用的 API 金鑰 |
| `ONEUPTIME_URL` | 沒有 `--url` 旗標提供位址時使用的 OneUptime 位址 |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | 沒有 `--ingestion-key` 旗標提供金鑰時，`oneuptime deploy`、`oneuptime dbt upload` 和 `oneuptime dsym upload` 寫入所用的遙測擷取金鑰 |
| `NO_COLOR` | 設為任意值即關閉顏色 |

## 檔案

| 檔案 | 儲存的內容 |
| --- | --- |
| `~/.oneuptime/config.json` | 已儲存的情境、它們的 API 金鑰和目前情境 |

## 結束代碼

| 代碼 | 含義 |
| --- | --- |
| `0` | 成功 |
| `1` | 失敗：OneUptime 拒絕了請求，或命令有誤 |
| `2` | 沒有可用的 API 金鑰：找不到、無效，或低於其方案 |
| `3` | 未找到：OneUptime 傳回 `404` |

範例請參閱 [結束代碼](/docs/cli/scripting#結束代碼)。

## 後續步驟

:::cards
- [CLI 概觀](/docs/cli/index): 安裝 CLI 並執行你的第一批命令。
- [資源操作](/docs/cli/resource-operations): 每個操作的範例。
- [指令碼與 CI/CD](/docs/cli/scripting): 在指令碼和管線中使用 CLI。
:::
