# OneUptime AI 與 API

OneUptime AI 了解你的資料：它從資料表的寫入者、執行和血緣著手調查資料警示，無論在哪裡被問到都能回答某個資料表是否新鮮、由什麼建置，還能根據用一句話說出的規則撰寫檢查。資料可觀測性顯示的一切，也都可以透過它的端點、指標和 MCP 伺服器提供給你自己的工具。

## OneUptime AI

- **資料警示的調查。** 當 OneUptime AI 調查某個資料表、管線或資料庫上的警示時，它會從與之相鄰的內容著手：資料表的新鮮度和開啟的警示、造成這個警示的那個警示、自前一天以來寫入該資料表的管線的執行（帶有錯誤的失敗執行，或從未到來的執行）、寫入該資料表的服務及其失敗的寫入、部署和其他變更、該資料表的血緣（建置該資料表的資料表和由該資料表建置的資料表，有問題的排在前面，以及造成這個警示的那個警示在其中的位置、它引發的警示位於哪些資料表上），以及變更過的欄。對於來自針對單一欄位的檢查的警示，它還會沿血緣追蹤該欄位：上游建置該欄位的欄位，以及下游由該欄位建置的欄位，逐一列出各資料表，名稱以血緣來源中的為準。它會指出警示背後的執行、部署或上游資料表。能看到該警示的每個人都會讀到它的報告，因此它只讀取他們所有人都能讀取的內容：在某個角色只按 **擁有者** 或 **標籤** 讀取資料表或管線時，不讀取被它們劃分出去的資料表和管線，警示自己的資料表或管線除外。無論是在它起步時讀取的內容中，還是在途中查詢的內容中，它都不會提及或計算其他任何資料表或管線。請參閱 [AI SRE](/docs/ai/ai-sre)。
- **這個資料表新鮮嗎？** 在 [詢問 AI](/docs/ai/ask-ai)、Slack 或 Microsoft Teams 中提問：「orders 資料表新鮮嗎？」。答案會提供依資料表本身節奏判斷的新鮮度、它最後一次變更的時間、開啟的警示、寫入者的最新執行，以及它所屬的資料產品。多個資料庫共用的名稱會針對每個資料庫分別回答，因此不會有人被告知錯誤的資料表是新鮮的。
- **這個資料表是由什麼建置的？** 提問：「什麼在供資料給 revenue 資料表？」或「如果 raw.orders 停止載入，什麼會壞掉？」。答案會沿著資料表的血緣每個方向走三步，依要求最多五步，並把有問題的放在前面：延遲、被刪除、有開啟的警示或其管線上次執行失敗的上游和下游資料表，由近而遠，每張資料表都附上相隔幾步以及中間的資料表。接著是其餘的資料表、從 OneUptime 監看範圍之外載入其來源的管線，以及以它為基礎建置的 BI 儀表板。開啟的警示只計數、從不點名，而且只計入提問者可以看到的警示。 對所述內容之外更遠處的資料表，無論與多少個已述的資料表相鄰，每個只計一次。在資料表的頁面上開啟時，詢問 AI 知道「此資料表」指的是哪個資料表，並會詢問該資料表，即使多個資料庫中都有同名的資料表。與每個血緣檢視一樣，它只告知提問者可以讀取的資料表和管道。
- **用一句話撰寫檢查。** 在資料表的 **檢查** 索引標籤上，**用一句話撰寫檢查** 會把一條規則轉換成使用你的引擎 SQL 的自訂 SQL 檢查。請參閱 [檢查與對帳](/docs/data-observability/checks)。

- **緩慢漂移。** 資料表的列數或檢查的值在一週內變動五分之一或更多，變動慢到不足以觸發任何警示時，會作為一則值得一看的提示進入 AI Insights。它不會呼叫任何人。
- **AI 應用程式背後的過時資料。** 既呼叫模型又讀取資料表的服務，就是該資料表的 AI 消費者。當這樣的資料表延遲時，AI 產品的 **對話** 頁面會說明這一點：根據舊資料回答的應用程式，在它自己的追蹤中看不出任何問題。

這些功能都需要為專案開啟 OneUptime AI，並以提問者的權限執行操作。

## AI 代理和 MCP 伺服器

AI 代理應該在使用資料之前，先檢查資料是否新鮮，並在變更某個資料表之前，先查看由它建置了什麼。[MCP 伺服器](/docs/ai/mcp-server) 為此提供了唯讀工具：

| 工具 | 它回答什麼 |
| --- | --- |
| `get_data_table_freshness` | 受監看的資料表是否新鮮、它最後一次變更的時間、開啟的警示、寫入者的最新執行，以及它的資料產品。`table` 可以是 `schema.table`、單獨的資料表名稱或資料表的 ID |
| `get_data_table_lineage` | 受監看的資料表由什麼建置、由它建置了什麼，每個方向三步，最多五步：先列出有問題的資料表，由近而遠，然後是其餘的資料表、從外部載入其來源的管線，以及以它為基礎建置的 BI 儀表板。`table` 的寫法與查詢新鮮度相同，`depth` 為 1 到 5 |

兩者都可以使用唯讀登入運作，並以登入的使用者或 API 金鑰的身分回答。

## 端點

| 端點 | 用途 | 簽署方式 |
| --- | --- | --- |
| `POST /telemetry/openlineage/api/v1/lineage` | 來自 Airflow、Dagster、Spark、dbt 或 Flink 的 OpenLineage 事件 | 遙測擷取金鑰 |
| `POST /telemetry/dbt/v1/artifacts` | dbt 建置的 `manifest` 和 `run_results` | 遙測擷取金鑰 |
| `POST /telemetry/fivetran/v1/webhook/<ingestion key ID>` | Fivetran 的同步 Webhook | 擷取金鑰，作為 Fivetran 的簽署密碼 |
| `POST /telemetry/airbyte/v1/webhook/<ingestion key>` | Airbyte 的同步 Webhook | URL 中的擷取金鑰 |
| `POST /api/data-observability/tables/freshness` | 資料表的新鮮度，與 MCP 工具的回答相同，要求內容為 `{ "table": "public.orders" }` | API 金鑰 |
| `POST /api/data-observability/tables/lineage` | 資料表在每個方向上幾步的血緣，以及每張資料表的目前狀態，與其 **血緣** 索引標籤所畫的相同，要求內容為 `{ "dataAssetId": "<table ID>", "depth": 3 }`，加上 `"withColumns": true` 還會傳回每個箭頭承載的欄位 | API 金鑰 |
| `POST /api/data-observability/tables/lineage/answer` | 以文字講述的資料表血緣，有問題的資料表在前，與 MCP 工具的回答相同，要求內容為 `{ "table": "public.orders", "depth": 3 }` | API 金鑰 |
| `POST /api/data-observability/pipelines/lineage` | 管線讀取和寫入的資料表，以及每張資料表的目前狀態，與其頁面所畫的相同，要求內容為 `{ "dataPipelineId": "<pipeline ID>", "depth": 1 }`，如需其執行移動的欄位，加上 `"withColumns": true` | API 金鑰 |
| `POST /api/data-observability/circuit-breaker` | 依管道讀取的資料表，判斷它是否應該執行：`go`，或附帶每個失敗的檢查和每張延遲的資料表的 `stop`，使用 `{ "pipeline": "airflow://prod/orders_daily" }` 或 `{ "tables": ["public.orders"] }`，加上 `"failWithStatusCode": true` 可讓停止以 HTTP 412 回應 | API 金鑰 |
| `POST /api/data-observability/pipelines/<pipeline ID>/circuit-breaker` | 管道斷路器的狀態，與其 **斷路器** 頁面顯示的一致：上次被詢問的時間，以及從何時起、為何停止了該管道 | API 金鑰 |
| `POST /api/data-observability/alerts/<alert ID>/lineage` | 資料警示的血緣，以及通往造成它的警示和它造成的警示的路徑，與其頁面所畫的相同；對於來自針對單一欄位的檢查的警示，還有其 `column` 以及每個箭頭攜帶的欄位 | API 金鑰 |
| `POST /api/data-observability/lineage/expand` | 血緣圖中某張卡片未繪製的下一批資料表，與選取其數字時畫出的相同：以 `nodeId` 及其 `side` 指明卡片，以 `focusNodeId`、`tables` 和 `dataDashboardIds` 指明已畫的內容 | API 金鑰 |
| `POST /api/data-observability/lineage/map` | 專案的血緣地圖，與 **血緣地圖** 頁面繪製的內容一致：寫入和讀取你的資料的服務、資料表、管線和儀表板，未以任何受監看資料表為基礎的報表背後的 Power BI 資料集和資料來源，以及它們之間的箭頭，最近發現的排在前面；傳送 `{ "dataStoreId": "<database ID>" }` 或 `{ "search": "orders" }` 可從一個資料庫或整個專案的搜尋開始；還包括儀表板未以任何受監看資料表為基礎的每個 BI 工具及其原因（`biToolsOffTables`） | API 金鑰 |
| `POST /api/data-observability/checks/apply` | 讓專案的檢查與一個檔案一致，如同 `oneuptime data-checks apply` 所做的，要求內容為 `{ "manifest": "...", "isDryRun": true, "shouldPrune": false }` | API 金鑰 |
| `GET /api/data-observability/data-products/<data product ID>/badge?token=<badge token>` | 資料產品的「data as of」徽章 | 徽章本身的權杖 |

資料表、檢查、對帳、管線、資料產品、BI 連線和倉儲作業也是 [API](/docs/api-reference/api-reference) 中的一般資源，可以使用具有相應權限的 API 金鑰讀取和變更，也屬於 MCP 伺服器和工作流程。在那裡儲存檢查、對帳或資料產品時，也會像在儀表板中儲存一樣建立與之配套的內容：監測器、對帳的兩個檢查、資料產品的 SLO，並使用儲存者的權限。開啟了 **Alert on Failed Refreshes** 的 Power BI 連線也會以同樣的方式獲得其監測器。如果其中某項無法建立，記錄仍會儲存：回應在 `X-OneUptime-Write-Warning` 標頭中說明原因，工作流程則將其寫入日誌。

## 工作流程

**資料檢查**、**管道**、**資料產品** 和 **對帳** 是工作流程觸發器，各有 **建立時**、**更新時**、**建立或更新時** 和 **刪除時**。請在 **新增觸發器** 面板的 **OneUptime 資源** 下選擇它們。

- **資料檢查 → 更新時**，在 **要關注的欄位** 選擇 **健康狀況** 時，會在某個檢查開始失敗、無法再執行或重新通過時執行。
- **管道 → 更新時**，在 **要關注的欄位** 選擇 **最近執行的狀態** 時，會在每次執行開始時和結束時執行。關注 **斷路器停止時間**，就能得知斷路器停止了管線，或讓它重新執行。
- **資料產品 → 更新時**，在 **要關注的欄位** 選擇 **狀態** 時，會在某個資料產品延遲或恢復準時時執行。
- **對帳 → 更新時**，在 **要關注的欄位** 選擇 **狀態** 時，會在兩個資料表出現偏差或重新一致時執行。

OneUptime 會反覆查看你的資料。每次執行都會變動的內容，只會啟動關注該欄位本身的工作流程：檢查上次執行的時間、讀取到的值和結果，管線執行的狀態、次數、時間和長度，資料產品的資料有多舊以及上次核對的時間，以及對帳比較的值。沒有設定 **要關注的欄位** 的工作流程會在任何其他變更時執行，也會在管線的執行在一次完成的執行之後失敗，或在一次失敗的執行之後完成時執行。

每個觸發器傳遞的欄位，請參閱 [工作流程觸發器](/docs/workflows/triggers)。

## 指標

資料可觀測性保存的每個數字都是一個指標，你可以為它繪製圖表、放到儀表板上或據此發出警示：每個資料表的 `oneuptime.data.table.*`、每個檢查的 `oneuptime.data.check.value`、每個對帳的 `oneuptime.data.reconciliation.*`、每個管線的 `oneuptime.data.pipeline.*`，以及每個資料產品的 `oneuptime.data.product.*`。它們是 OneUptime 本身的營運資料，不以遙測計費。

## 後續步驟

:::cards
- [MCP 伺服器](/docs/ai/mcp-server): 將 AI 代理連接到 OneUptime。
- [資料可觀測性](/docs/data-observability/index): 返回概覽。
:::
