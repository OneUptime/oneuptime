# OneUptime API 參考

你在 OneUptime 儀表板上能做的一切，也都可以透過它的 REST API 完成：自動化重複性的工作、把 OneUptime 連接到你的其他工具，或建置你自己的整合。本頁說明如何送出第一個請求，以及每個請求都遵循的規則。每個端點和欄位都列在 [完整的 API 參考](/reference) 中。

:::cards
- [送出第一個請求](#送出第一個請求): 一把 API 金鑰、一個標頭和一條 curl 指令。
- [請求與回應](#請求與回應): 每個資源都有的六種請求，以及每個狀態碼的意義。
- [方案與 API](#方案與-api): 方案提供什麼，以及低於方案時仍可使用什麼。
- [指定與寫入記錄](#指定與寫入記錄): ID、參照、開關，以及由 OneUptime 設定的欄位。
- [狀態與片段](#狀態與片段): 記錄的初始狀態以及它經歷的狀態。
- [請求能觸及的範圍](#請求能觸及的範圍): 讀取、變更和刪除，一次一個專案。
:::

## 請求如何獲得回應

這個 API 圍繞 REST 組織：標準的 HTTP 方法和狀態碼，輸入 JSON，輸出 JSON。每個請求都帶有一把 API 金鑰，並經過幾項檢查。請求未通過的第一項檢查會以一個狀態碼和 `{ "message": "..." }` 回應，因此訊息會說明是什麼擋下了它。

```mermaid title="請求要經過的檢查"
flowchart TB
    R["帶 ApiKey 標頭<br/>的請求"] --> K["API 金鑰有效嗎？<br/>否則：400"]
    K --> P["專案在相應的<br/>方案上嗎？<br/>否則：402"]
    P --> A["金鑰可以執行<br/>此操作嗎？<br/>否則：404 或 422"]
    A --> V["指定的每筆記錄<br/>都屬於你嗎？<br/>否則：400"]
    V --> OK["回應，狀態碼 200"]
```

## 送出第一個請求

所有 API 請求都使用 API 金鑰進行驗證。一把金鑰屬於一個專案，並執行其權限允許的操作。

:::steps
### 建立 API 金鑰

開啟 **專案設定 → 進階 → API 金鑰**，然後點選 **建立API 金鑰**。為它填寫 **名稱**，並在 **存取** 下選擇它可以做什麼：**專案管理員**、**專案成員**、**檢視者**，或選擇 **稍後選擇權限** 以在金鑰的頁面上新增個別權限。除非你在 **進階** 下選擇其他日期，否則金鑰會在一年後到期。

### 複製金鑰

OneUptime 只在 **複製你的 API 金鑰** 對話方塊中顯示一次金鑰：請在按下 **完成** 之前複製它，因為之後沒有任何頁面會再顯示它。不要把它寫進程式碼：

```bash
export ONEUPTIME_API_KEY="your-api-key"
```

### 傳送請求

列出前十個監測器。金鑰讀取的是它自己的專案，因此請求不需要指明專案：

```bash
curl -X POST 'https://oneuptime.com/api/monitor/get-list?skip=0&limit=10' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "select": { "name": true } }'
```

回應為 `{ "data": [...], "count": ... }`：監測器，以及它們的總數。在自行託管的安裝中，請用你自己的 OneUptime 位址取代 `https://oneuptime.com`。
:::

### 每個資源的範例

OneUptime 儀表板中的每個資源在側邊選單中都有一個 **開發者** 區段，在你開啟之前是收合的。其中的 **API** 頁面提供了該資源可直接執行的 `curl` 指令，指向你的 OneUptime 並已填入你自己專案的資料：在資源自己的頁面上讀取、變更和刪除它，或在清單頁面（例如 **監測器**）上列出、計數和建立。這些指令從環境變數 `ONEUPTIME_API_KEY` 讀取你的 API 金鑰。

範例是針對該資源撰寫的。例如在 **事件** 清單上，清單請求會用你的第一個事件展示其回應；篩選器會使用你自己的狀態、嚴重程度和監測器，找出未解決的事件、某一嚴重程度的事件、與某個監測器相關的事件或最近七天內的事件；建立請求會用你的某個嚴重程度宣告一個事件，並用一行文字說明每個欄位的用途。事件自己的頁面會用真實的回應讀取它、把它改為你的另一個嚴重程度，並提供常用的工作：確認並解決它（使用你專案自己的狀態），以及新增內部或公開備註。每個 API 頁面的最後都會列出該資源的端點。

## 請求與回應

每個資源都有相同的請求，位於 `https://oneuptime.com/api` 加上資源路徑之下，例如 `/monitor` 或 `/incident`：

| 請求 | 方法與路徑 | 請求本文包含什麼 |
| --- | --- | --- |
| 列出 | `POST /api/<resource>/get-list` | `query`、`select` 和 `sort` |
| 計數 | `POST /api/<resource>/count` | `query` |
| 讀取單筆 | `POST /api/<resource>/<id>/get-item` | `select` |
| 建立 | `POST /api/<resource>` | `{ "data": { ... } }` |
| 變更單筆 | `PUT /api/<resource>/<id>` | `{ "data": { ... } }`，即要變更的欄位 |
| 刪除單筆 | `DELETE /api/<resource>/<id>` | 無 |

`POST /api/<resource>/<id>/update-item` 和 `POST /api/<resource>/<id>/delete-item` 也可以變更和刪除單筆記錄，供只能傳送 `POST` 的用戶端使用。

### 篩選、排序與分頁

清單或計數接受一個 `query`。帶值的欄位比對該值；帶 `_type` 的物件則進行比較：

| `_type` | 符合 |
| --- | --- |
| `Search` | 包含 `value` 的文字 |
| `NotEqual` | 除了 `value` 之外的任何內容 |
| `GreaterThan`、`LessThan` | 較晚的日期或較大的數字，或者較早、較小的 |
| `InBetween` | 介於 `startValue` 和 `endValue` 之間的日期或數字 |
| `Includes` | `value` 中的任一個值 |
| `IsNull`、`NotNull` | 沒有值，或有任何值 |

資源所指定記錄的欄位在其關聯下篩選：`"user": { "name": { "_type": "Search", "value": "ada" } }` 會找出其使用者名稱包含「ada」的團隊成員。依某個欄位篩選需要讀取該欄位的權限，經由關聯時與在資源本身上一樣：對你無權讀取的欄位進行篩選會被拒絕，回傳指明該欄位的 `422`。經由關聯時，只有本人可以讀取的欄位，例如使用者的時區或其通知方式和待命日誌，無論用於篩選還是排序，對所有人都會被拒絕，因為關聯可以指定任何人的記錄。

有擁有者的資源——監測器、事件、待命策略以及其他任何有使用者和團隊擁有者的資源——也可以在 `owners` 下依擁有者篩選：`"owners": { "_type": "OwnedBy", "userIds": ["..."], "teamIds": ["..."] }` 會找出由這些使用者和團隊中任一個或多個擁有的記錄。`match` 未設定時為 `AnyOf`：`NoneOf` 找出不屬於其中任何一個的記錄，包括沒有擁有者的記錄；`AnyOwner` 和 `NoOwner` 不指定任何人，分別找出有擁有者和沒有擁有者的記錄。團隊的成員不是團隊所擁有內容的擁有者。一個篩選條件合計最多指定 1,000 個使用者和團隊；沒有擁有者的資源會以 `400` 拒絕該篩選，沒有讀取擁有者的權限而依擁有者篩選會被拒絕，傳回 `422`。

篩選條件也可以不寫 ID，而是指定送出請求的人及其團隊：`"me": true` 代表你自己，`"myTeams": true` 代表你在專案中所屬的團隊，因此 `"owners": { "_type": "OwnedBy", "me": true, "myTeams": true }` 會找出由你或你的某個團隊擁有的記錄。它們在每次請求時讀取，所以儲存下來的查詢由其他人再次送出時，找出的是那個人的記錄；`myTeams` 也會隨你加入和離開團隊而變化。它們和 ID 一樣，可以與 `userIds`、`teamIds` 和 `NoneOf` 一起使用。API 金鑰不是人，也沒有團隊：用 API 金鑰送出帶有其中任一個的篩選條件，會以 `400` 被拒絕。

`select` 指明要傳回的欄位，`_id` 一律會傳回。`sort` 依 `ASC` 或 `DESC` 排序；未指定時，最新的記錄排在最前。除非設定 `limit`，清單會傳回 10 筆記錄，最多可達 10,000 筆；`skip` 會先略過這麼多筆：持續依 `limit` 增加 `skip`，直到取得 `count` 筆為止。清單很長時，統計每一筆相符的記錄需要時間：加上 `countUpTo`，例如 `10000`，統計就停在這裡；如果本頁的末尾更遠，就停在本頁末尾。相符的記錄更多時，`count` 是統計停下的數目，回應還會帶上 `"isCountCapped": true`：設為 `"countUpTo": 1` 時，它表示本頁之後是否還有記錄。在清單請求中加上 `?output-type=csv` 即可取得 CSV 而不是 JSON。若 `select` 指明了你的權限不允許你讀取的欄位，請求會被拒絕，回傳指明該欄位的 `422`；在清單或 `get-item` 請求中加上 `"readableColumnsOnly": true`，則改為在回應中略去這些欄位。

欄位的排序還可以指定該欄位沒有值的記錄放在哪裡：`{ "declaredAt": { "direction": "DESC", "nulls": "LAST" } }` 把最新的放在最前，把沒有值的放在最後，而 `FIRST` 把它們放在最前。指向一筆記錄的關聯依其所指定記錄的某個欄位排序：`{ "incidentSeverity": { "order": "ASC" } }` 依嚴重程度的順序列出事件。只給出方向的關聯，如 `{ "incidentSeverity": "DESC" }`，會被拒絕，回傳指明可改用哪個欄位排序的 `400`；指向多筆記錄的關聯也是如此，例如事件的 `labels`：每個事件都有一個它們的清單，而清單沒有一個可用來為事件排序的值。依某個欄位排序同樣需要讀取該欄位的權限，經由關聯時與在資源本身上一樣：依你無權讀取的欄位排序會被拒絕，回傳 `422`。

例如，名稱包含「checkout」、自 2026 年初以來建立的監測器，最新的排在最前：

```bash
curl -X POST 'https://oneuptime.com/api/monitor/get-list' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "query": {
      "name": { "_type": "Search", "value": "checkout" },
      "createdAt": { "_type": "GreaterThan", "value": "2026-01-01T00:00:00.000Z" }
    },
    "select": { "name": true, "createdAt": true },
    "sort": { "createdAt": "DESC" },
    "limit": 100
  }'
```

日期和 `_id` 以外的 ID 會經過包裝後傳回，形如 `{ "_type": "DateTime", "value": "..." }` 和 `{ "_type": "ObjectID", "value": "..." }`：請從 `value` 中讀取。

請求用來篩選或寫入的每個 ID——`_id`、`monitorId` 這樣的欄位，以及關聯列出的每筆記錄，例如 `"labels": [{ "_id": "..." }]`——都是 UUID，以文字形式傳送，或像傳回時那樣包裝後傳送。其他任何內容，例如不是 UUID 的文字，或代替 ID 的物件，都會被拒絕，並傳回一個指明欄位的 `400`，說明它在 `query` 還是 `data` 中，而且不會讀取或寫入任何內容：

```text
Invalid ID for "currentIncidentStateId" in the query: "resolved". An ID is a UUID, such as "550e8400-e29b-41d4-a716-446655440000".
```

### 依群組計數

`POST /api/<resource>/count-by-group` 以一次請求說明 `query` 比對到的記錄中，一到三個欄位的每個值各有多少筆：例如每種狀態的監測器有多少個，其中有多少個已暫停。在 `groupBy` 中列出這些欄位，每個只列一次：

```bash
curl -X POST 'https://oneuptime.com/api/monitor/count-by-group' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "query": {}, "groupBy": ["currentMonitorStatusId", "disableActiveMonitoring"] }'
```

回應為 `{ "groups": [{ "values": { ... }, "count": 12 }], "hasMore": false }`：每個群組在每個欄位上的值，以及有多少筆記錄具有這些值。值是 JSON：ID 為文字，日期為 ISO 文字，沒有值時為 `null`。最大的群組排在最前，最多 1,000 個；還有更多群組時，`hasMore` 為 `true`。

值較少的欄位可以分組：另一筆記錄的 ID、開關、狀態或類型之類的短文字，或數字。記錄本身的 `_id`、每筆記錄唯一的欄位、機密和日期不行，列出其中之一的 `groupBy` 會以 `400` 被拒絕，沒有列出欄位、列出超過三個或把一個欄位列了兩次的也一樣。你無權讀取的欄位會以 `422` 被拒絕，就像選取它的清單會被拒絕一樣。與 `/count` 一樣，它只計數你可以讀取的記錄：私人事件只對可以看到它的人計數。一些資源會以 `400` 拒絕依群組計數，警示就是其中之一：它們的讀取以依群組計數無法跟隨的方式對部分讀者隱藏記錄。請用 `/count` 一次一個值地計數。[完整的 API 參考](/reference)列出了每個資源可以依哪些欄位分組。

### 狀態碼

| 狀態碼 | 意義 | 深入了解 |
| --- | --- | --- |
| `200` | 請求成功。清單或計數會以你可以讀取的記錄回應，沒有時則為空。 | [依 ID 讀取單筆記錄](#依-id-讀取單筆記錄) |
| `400` | 請求有誤：API 金鑰無效、某個值不被允許、某個欄位無法寫入、它指定的某筆記錄不屬於你，或者它一次變更多個專案。訊息會說明哪裡出錯。 | [請求所指定的記錄](#請求所指定的記錄) |
| `402` | 專案的方案不包含請求所使用的功能。訊息會指明方案。 | [你的方案不包含的功能](#你的方案不包含的功能) |
| `404` | 記錄不存在、位於另一個專案中，或是你無權讀取的記錄：每種情況的回應都相同。 | [變更或刪除你無權讀取的記錄](#變更或刪除你無權讀取的記錄) |
| `413` | 請求內文超過了 OneUptime 在該請求中接受的上限：大多數請求為 1 MB，最多 100,000 個 JSON 值；傳送檔案、儀表板或狀態頁的請求為 50 MB。訊息會說明上限。在你自己執行的伺服器上，`REQUEST_BODY_MAX_BYTES` 和 `REQUEST_BODY_MAX_JSON_VALUES` 可以提高大多數請求的上限。 | [請求與回應](#請求與回應) |
| `422` | 你無權這麼做：API 金鑰沒有這類記錄的權限，你可以讀取該記錄但不能變更它，或者某項權限的標籤排除了它。訊息會說明原因。 | [變更或刪除你無權讀取的記錄](#變更或刪除你無權讀取的記錄) |
| `500` | 伺服器上發生了錯誤。當新記錄的擁有者無法寫入時，該記錄會被再次移除，以便可以重試建立。 | [請求所指定的記錄](#請求所指定的記錄) |

## 方案與 API

### 你的方案不包含的功能

在 OneUptime Cloud 上，有些資源隨方案提供：單一登入提供者和 SCIM 連線在 **Scale** 中；API 金鑰、待命排班，以及 Slack 和 Microsoft Teams 的通知規則和摘要等在 **Growth** 中。建立、變更或啟用這類資源需要相應的方案。低於該方案時，請求會被拒絕並傳回 `402 Payment Required`，訊息會指明方案。

資源的某些設定也以同樣的方式隨方案提供。例如：私人的狀態頁面、隱藏其某個清單的狀態頁面，或帶有自訂 HTML、CSS 或 JavaScript、電子郵件報告、簡訊、Slack、Microsoft Teams 或 Webhook 訂閱者、IP 允許清單的狀態頁面；公開分享的儀表板或其 IP 允許清單；表單的 IP 允許清單；專案的稽核日誌。每項設定的指南以及儀表板中該設定旁的說明都會指明它所需的方案。這樣的設定每次寫入時都需要其方案——無論是帶著它建立資源，還是之後變更它——因此低於方案時啟用某項設定的建立也會以 `402` 被拒絕。維持預設值或恢復為預設值的設定在任何方案上都可用：不觸碰這些設定的建立可以通過，不設定它們的 Terraform 設定也可以。

專案已經擁有的東西，無論方案為何都仍可管理，例如試用期結束或方案降級之後：

- 你可以刪除這些記錄；
- 對於帶有 `isEnabled` 欄位的資源，你可以只傳送 `"isEnabled": false` 來關閉它；
- 你可以列出並讀取方案降級後專案需要找到的內容——以便關閉它們，或查看哪些已停止運作：單一登入提供者、SCIM 連線、API 金鑰及其權限、待命排班，以及 Slack 和 Microsoft Teams 的通知規則和摘要。

和在方案內時完全一樣，仍由一般權限決定誰可以做什麼。讀取方案提供的其他資源，例如範本、自訂欄位、監測器群組、待命日誌和表單提交，仍然需要方案：讀取它們就是在使用該功能。低於 **Growth** 時，API 金鑰的權限不會被逐一刪除，因為刪除一項封鎖權限會讓金鑰獲得更多存取權；請改為刪除金鑰。

### 低於其方案時的 API 金鑰和 SCIM

在 OneUptime Cloud 上，專案的 API 金鑰僅在專案處於 **Growth** 以上時可用，而它的 SCIM 連線（專案自己的以及其狀態頁面的）僅在處於 **Scale** 以上時才能完全運作。當專案降到該方案以下時：

- 使用專案某把 API 金鑰送出的每個請求，無論要求什麼，都會被拒絕並傳回 `402 Payment Required`：REST API，以及所有用 API 金鑰呼叫它的東西——Terraform、`oneuptime` CLI、用 API 金鑰連線的 MCP 用戶端、在請求標頭中傳送金鑰的工作流程，以及你自己的指令碼。訊息會指明方案：`API keys need the Growth plan. This project's plan does not include them, so its API keys stopped working. The keys are kept: upgrade the project to Growth in Project Settings > Billing and Invoices > Billing and they work again.`
- 它的 SCIM 連線只能移除人員。停用和刪除人員以及把他們移出群組仍然有效，因此離開的人仍會失去存取權；每個會新增或變更人員或群組的 SCIM 請求都會以 SCIM 錯誤格式傳回 `402` 並被拒絕，以便你的身分提供者顯示原因（[低於 Scale 方案時](/docs/identity/scim#低於-scale-方案時)）。

不會刪除或關閉任何內容。金鑰和連線都會保留，專案一回到該方案，它們就會原樣完全恢復運作：不需要建立新金鑰，也不需要在身分提供者中重新設定任何內容。方案變更會在一分鐘內生效。

低於 **Growth** 時，**專案設定** > **進階** > **API 金鑰** 會列出專案仍有的金鑰並說明它們已停止運作，因此在任何方案上都可以刪除（撤銷）其中任何一把。建立或變更金鑰需要 **Growth**。**專案設定** > **帳單與發票** > **帳單** 會針對你可以選擇的每個方案，說明較低方案會停止多少把 API 金鑰、限制多少個 SCIM 連線，以及專案的方案已停止了什麼；當方案變更使它們停止時，專案擁有者會收到一封電子郵件。在此機制開始時專案就已低於這些方案的擁有者，會收到一封電子郵件，說明哪些已停止以及如何重新啟用。

只有專案的 API 金鑰和 SCIM 連線受影響。人員不受影響：登入儀表板以及透過登入連線的 MCP 用戶端照常運作。遙測擷取金鑰、探測器金鑰和代理程式金鑰不是 API 金鑰，會繼續運作。自行託管的安裝沒有方案，因此對它們沒有任何變化。

## 指定與寫入記錄

### 尋找資源的 ID

讀取、變更或刪除單一資源的請求會以其 ID（一個 UUID）指定它。在資源自己的頁面上，其詳細資料卡片的末尾有一行小小的 **ID**，顯示 ID 的開頭：點選 ID 或旁邊的複製按鈕即可複製完整的 ID。支援此功能的清單會在列的 **⋯** 選單中提供 **顯示 ID**，ID 也是頁面位址的最後一部分。你的專案的 ID 是 **專案設定 → 專案** 中 **專案詳細資訊** 卡片上的第一項。

### 請求所指定的記錄

許多資源會指定其他記錄：監測器指定其標籤和探測器，狀態頁面訂閱者指定其狀態頁面，網路裝置指定其站點，事件成員指定事件和角色。以下每條規則對 API、Terraform 和工作流程同樣適用：

| 當請求 | 它必須 | 否則 |
| --- | --- | --- |
| 依 ID 指定記錄 | 指定你專案中的記錄 | `400` |
| 建立透過另一筆記錄讀取的記錄，例如備註 | 在你可以讀取的記錄下建立 | `400`，或在沒有讀取該類記錄的權限時傳回 `422` |
| 把記錄移到另一筆記錄之下 | 移到你可以讀取的記錄之下 | `400` |
| 列出記錄，或在專用的欄位中指定一筆記錄 | 指定你的讀取權限能觸及的記錄 | `400` |
| 指定存放憑證的設定 | 來自可以讀取該類設定的人 | `400` |
| 在限定於標籤的權限下建立記錄或重新設定其標籤 | 為記錄加上其中一個標籤 | `422` |
| 以兩種方式指定同一筆記錄 | 兩次都指定同一筆記錄 | `400` |

#### 每個 ID 都必須屬於你的專案

你為資源所指定的記錄傳送的每個 ID，都必須是你專案中的記錄——儀表板的選擇器不會提供其他選項——來自 Terraform 和工作流程的請求也遵循同樣的規則。另一個專案的記錄的 ID 和不存在的 ID 會以同樣的方式被拒絕，傳回一個指明欄位和 ID 的 `400`：

```text
This network device references records that are not in this project: Network Site "…". Please pick values from this project and try again.
```

人員依成員資格檢查：不是專案成員的人也會以同樣方式被拒絕。每個專案都能使用的全域探測器被視為屬於你的專案。變更資源時只檢查變更所新增的 ID，因此指定了某個後來已不存在之物的資源仍然可以儲存。

#### 透過另一筆記錄讀取的記錄

透過另一筆記錄讀取的記錄——事件或警示的備註和狀態時間軸，狀態頁面的公告、網域和群組——也必須依照讀取它時所遵循的規則，指定一筆你可以讀取的記錄：一個事件，如果位於你讀取事件的權限所能觸及的標籤或擁有者之外，或帶有讀取事件的封鎖所移除的標籤，或被標記為私人而你既不直接也不透過團隊位於其擁有者之中（專案擁有者和專案管理員可以看到每個私人的事件、警示和片段），都會以同樣的 `400` 被拒絕，並且不會寫入任何內容。公告所指定的每個狀態頁面都必須是你可以讀取的，而讀取狀態頁面的權限只能觸及其中一部分的金鑰，必須至少指定一個。建立這類記錄的權限需要一項讀取其所屬記錄的權限；沒有時，建立會被拒絕，並傳回一個指明能讓它通過之權限的 `422`：

```text
You do not have permissions to create Incident Internal Note. It is read through its Incident, and you need one of these permissions to read Incidents: …
```

移動這類記錄的變更也遵循同樣的規則：它作為上層新增的每筆記錄——公告的另一個狀態頁面、透過其服務讀取之記錄的另一個服務——都必須是你可以讀取的，否則變更會以同樣的 `400` 被拒絕，並且不會寫入任何內容。記錄已有的上層不會再次檢查；而讓記錄不再位於任何上層之下的變更，和不指定任何上層的建立一樣，需要一項能觸及所有該類記錄的讀取權限。

#### 擁有者

資源的擁有者——監測器、待命策略、儀表板以及其他任何有擁有者之資源的使用者和團隊擁有者記錄——也以同樣的方式透過其所擁有的資源讀取：列出、讀取、新增和移除它們，需要在該資源的標籤和擁有者範圍內讀取該資源的權限；對於你無權讀取的資源，其擁有者記錄會被當作不存在來回應。新增和移除它們同樣遵循允許此操作的權限的範圍：`Owned` 範圍的權限只觸及你或你的某個團隊擁有的資源的擁有者，向其他任何資源新增擁有者都會被拒絕，並傳回說明原因的 `422`。

#### 寫入所列出或指定的記錄

建立或變更所列出的記錄——事件的監測器和待命策略、警示的服務、維護事件的狀態頁面、規則的 Runbook——在你有讀取該類記錄的權限時遵循該權限，並且無論如何都遵循對其讀取設定的帶標籤封鎖：超出範圍的記錄會以同樣的 `400` 被拒絕。變更只檢查它新增到清單中的記錄，因此清單中已有的記錄會保留。

建立或變更在專用欄位中指定的那一筆記錄——警示的監測器、狀態頁面資源所顯示的監測器、成本預算的服務、Runbook 執行所連結的事件——無論用它的哪個名稱，都遵循同樣的規則：超出你讀取該類記錄權限的記錄，或帶有讀取封鎖所移除之標籤的記錄，會以同樣的 `400` 被拒絕。變更只在指定了與欄位已有記錄不同的記錄時才檢查它。OneUptime 的全域探測器和 AI 代理程式供每個專案使用，對每個專案保持開放。範本替你填入的記錄在填入後、儲存任何內容之前也以同樣方式檢查：事件範本向由它宣告的事件新增的監測器、狀態頁面和待命策略，必須是你可以讀取的，就像是你親自選擇的一樣。

#### 存放憑證的設定

存放憑證的設定——SMTP 伺服器、電話和簡訊提供者、SNMP 憑證、視訊通話連線、API 金鑰、外部 MCP 伺服器——只能由可以讀取該類設定的呼叫者指定：狀態頁面的 `smtpConfig` 和 `callSmsConfig`、來電策略的 `projectCallSMSConfig`、網路裝置或站點的 `snmpCredentialProfile`、事件或警示的視訊通話 `videoCallConnection`、API 金鑰權限的 `apiKey`，以及 AI 規則的 `externalMcpServers`。在沒有讀取該類設定的權限時指定其中之一——或使用被不帶標籤之封鎖所移除的權限——無論用哪個名稱，都會以同樣的 `400` 被拒絕；保留記錄已指定之設定的變更不會被檢查。來電策略的號碼搜尋和已擁有號碼清單，需要對其所指定的電話和簡訊設定有同樣的讀取權限。

#### 建立時的標籤和擁有者

限定於標籤的建立權限只會建立帶有其中一個標籤的記錄——對於沒有自己標籤的記錄，則是帶有標籤之記錄底下的記錄——除非另一項建立該類記錄的權限涵蓋整個專案；而建立權限上帶標籤的封鎖會拒絕帶有其中某個標籤的記錄。超出範圍的建立會被拒絕，並傳回一個指明這些標籤的 `422`：

```text
Your access lets you create Status Pages only with one of these labels: Production. Add one of them and try again.
```

範圍為 **Owned** 的建立權限，只會為某個人建立監測器、狀態頁面或其他有自己擁有者的記錄，此人會成為其擁有者之一；而備註或其他從所屬記錄繼承擁有者的記錄，只會建立在你或你的某個團隊所擁有的記錄之下。

建立者會在記錄儲存後、發生任何其他事情之前立即成為擁有者。如果無法寫入擁有者列，記錄會被再次移除，建立會以 `500` 被拒絕，因此不會留下建立者無法存取的記錄。

#### 標籤的變更

對記錄所帶標籤的變更——它自己的標籤，或者對於沒有自己標籤的記錄，它所指定的記錄——同樣遵循你變更該類記錄的權限：在限定於標籤的權限下，記錄至少要保留其中一個標籤，除非另一項變更它的權限涵蓋整個專案；而變更權限上帶標籤的封鎖會拒絕為記錄加上其中某個標籤。這樣的變更會被拒絕，並傳回一個指明這些標籤的 `422`：

```text
Your access lets you change Monitors only with one of these labels: Production. Keep one of them and try again.
```

#### 以兩種方式指定記錄

一筆記錄可以用兩種方式指定：用它的 ID 欄位（`monitorId`），或用關聯（`"monitor": { "_id": "…" }`），後者正是儀表板表單傳送的方式。請只傳送其中一個。如果請求同時傳送兩者，它們必須指定同一筆記錄：兩者不一致的請求——兩個不同的 ID，或一個 ID 和一個空值——會被拒絕，並傳回一個指明兩個欄位的 `400`：

```text
Conflicting Monitor references were provided. monitorId and monitor are names for the same field and must hold the same value: send only one of them, or the same id in each.
```

兩個名稱以同樣方式檢查。關於你所指定之記錄的規則，無論你用哪個名稱傳送都適用：狀態頁面群組的上層群組必須位於同一個狀態頁面上，一個狀態頁面最多有三個頁首連結，群組名稱在其狀態頁面上必須唯一。

#### 其他記錄已在使用的名稱

團隊、標籤、待命策略和待命排班在專案中各自擁有獨一無二的名稱，不分大小寫和空格：`Primary`、` primary` 和 `PRIMARY` 是同一個名稱。以同類其他記錄已有的名稱建立記錄，或透過更新重新命名為這樣的名稱，都會被拒絕，並傳回一個說明此情況的 `400`：

```text
There is already an on-call policy called Primary in this project. Pick another name.
```

許多其他類型也各自擁有獨一無二的名稱，例如事件嚴重程度、監測器狀態、狀態頁面和工作流程，無論是建立還是重新命名，它們都會以同樣的方式拒絕已被占用的名稱：

```text
Incident Severity with the same name already exists.
```

除訊息外，每個這類拒絕還包含一個 `refusalCode`，說明是什麼占用了該名稱。請憑這個代碼辨識拒絕，而不是憑措辭可能改變的句子：

- `"refusalCode": "name_taken"`：一筆正在使用的記錄占用了該名稱。由於沒有寫入任何內容，一旦這筆記錄讓出該名稱，就可以再次傳送同一請求：Terraform 提供者會在最多 30 秒內再次請求。
- `"refusalCode": "name_taken_by_archived"`：只有一筆已封存的記錄占用了該名稱。請取消封存這筆記錄，或另選一個名稱：再次傳送請求無濟於事，Terraform 提供者也不會再次傳送。

每個這類拒絕還包含 `takenById`，即占用該名稱的記錄的 ID，前提是你的金鑰可以讀取該記錄，這樣程式就可以直接開啟該記錄，或將其匯入 Terraform，而不必去尋找它。對於你的金鑰無法讀取的記錄，拒絕只會說明該名稱已被占用。

以任意大小寫再次傳送記錄自身名稱的更新不算重新命名，因此先前同名的記錄仍然可以修改，也可以重新命名以區分開來，但絕不能改成其他記錄的名稱。對於團隊、標籤、待命策略和待命排班，`GET /api/shared-names/team`（或 `label`、`on-call-policy`、`on-call-schedule`）會回答哪些記錄同名：`{"groups": [["<id>", "<id>"]]}`，每個群組是名稱讀起來相同的記錄中你的金鑰可以讀取的那些記錄的 ID。已封存的標籤和待命策略不計在內。

要求名稱唯一的專案（新專案預設如此）會以相同的代碼對你命名的大多數其他類型執行同樣的規則，包括監測器、監測器群組、探測器、範本、API 金鑰和管道。專案的 `requireUniqueNames` 說明是否如此，專案擁有者或專案管理員可以在儀表板的專案設定中變更它：

```text
Another monitor in this project is already called API Health Check, and the project requires unique names. Pick another name.
```

在專案要求名稱唯一之前就已同名的記錄會保留名稱，直到被重新命名；一次更新也不能為多筆同類記錄設定同一個名稱。`GET /api/unique-names/check?tableName=Monitor&name=API%20Health%20Check` 會在你傳送之前回答名稱是否已被占用，`GET /api/unique-names/duplicates` 依類型列出專案中被多次使用的名稱。`GET /api/shared-names/Monitor`（或該設定涵蓋的任何其他類型的資料表名稱）會像儀表板中的清單標示它們那樣，回答該類型的哪些記錄同名：`{"groups": [["<id>", "<id>"]], "createdAt": {"<id>": "<date>"}}`，每個群組是你的金鑰可以讀取的兩筆或更多記錄，並附有每筆記錄的建立時間。已封存的記錄與正在使用的記錄分開分組。

#### 其他記錄已在使用的值

一些不是名稱的值也各自只屬於一筆記錄，其中包括狀態頁面、儀表板或表單的網域、專案網域、主機或 Kubernetes 叢集的識別碼以及 API 金鑰的權限。建立記錄，或變更其中某個值的更新，如果使用了其他記錄已有的值，就會被拒絕，並傳回一個說明這一點的 `400`：

```text
Status Page Domain with the same fullDomain already exists.
```

除訊息外，這類拒絕還包含一個 `refusalCode`，說明是什麼占用了該值，以及一個 `field`，指出值被占用的欄位，例如 `"field": "fullDomain"`。由多個欄位共同組成的值不帶 `field`。請憑這個代碼辨識拒絕，而不是憑措辭可能改變的句子：

- `"refusalCode": "value_taken"`：一筆正在使用的記錄占用了該值。由於沒有寫入任何內容，一旦這筆記錄讓出該值，就可以再次傳送同一請求：Terraform 提供者會在最多 30 秒內再次請求。如果一個密鑰以前屬於另一個專案（例如監測器的密鑰），也會傳回此代碼：這時請另選一個密鑰。
- `"refusalCode": "value_taken_by_archived"`：只有一筆已封存的記錄占用了該值。請取消封存這筆記錄，或另選一個值：再次傳送請求無濟於事，Terraform 提供者也不會再次傳送。

以任意大小寫再次傳送記錄自身值的更新不算變更，因此先前共用一個值的記錄仍然可以修改，也可以改成各不相同的值。

### 開關

開或關的欄位——`isEnabled`、`isVisibleOnStatusPage`、`isArchived` 以及其他所有 `true` 或 `false` 欄位——接受 `true` 或 `false`。資料庫會讀作其中之一的文字和數字會被當作該值接受，對 API、Terraform 和工作流程都一樣：`"true"`、`"yes"`、`"on"`、`"1"` 和 `1` 是 `true`，`"false"`、`"no"`、`"off"`、`"0"` 和 `0` 是 `false`，不區分大小寫。OneUptime 對該記錄所做的一切也都把它當作該值處理：以 `"isVisibleOnStatusPage": "true"` 傳送的維護事件會在狀態頁面上顯示其圖片，而 `"isEnabled": "false"` 會像 `false` 一樣在低於方案時關閉資源。任何其他值，例如 `"maybe"`、`""` 或 `2`，都會被拒絕，並傳回一個指明欄位的 `400`：

```text
isVisibleOnStatusPage must be true or false.
```

以記錄現有的值寫入的更新不會改變任何東西：它不會啟動記錄的 **On Update** 工作流程，不會傳送即時更新，也不會新增稽核日誌項目。寫在 `false` 上的 `false` 算作相同的值，寫在 `false` 上的 `"false"`、以文字寫入的數字、以另一種格式寫入的同一時刻，以及以任意順序寫入的相同標籤也都一樣。當更新變更了一些值、又把另一些值按原樣寫回時，其稽核日誌項目只會列出變更了的值，工作流程的 **要關注的欄位** 也只會收到這些值。

### 以 JSON 撰寫的值

有些欄位保存具有自身結構的 JSON 值，例如待命排班中層的 `rotation` 和 `restrictionTimes`；API 參考在其資料類型中列出了每種結構。OneUptime 只讀取該結構中的鍵，因此一個值如果漏掉了說明其含義的鍵、以別的拼法寫了該鍵，或給了 OneUptime 不認識的值，就會被拒絕並回傳指明該鍵的 `400`，而不是被儲存為一個毫無作用的值：

```text
restrictionTimes.value.restrictionType is missing. Set it to None (on call around the clock), Daily or Weekly.
```

改名的鍵仍會依舊名讀取：層的限制類型寫在 `restrictionType` 下，或寫在其舊拼法 `restictionType` 下，回應中兩者都有。舊拼法在回應中已淘汰：回應會一直帶有它，直到 2027 年 6 月 1 日當天或之後發布的第一個主要版本。寫入時一律會讀取它。

值也必須與其所述相符。層的每週時段在其指定的星期幾待命，因此依排班的時區，其 `startTime` 和 `endTime` 必須分別落在 `startDay` 和 `endDay` 上。日期落在其他日子的時段會被拒絕，回傳的 `400` 會指明該時段，並提供可改為傳送的、落在指定那天的時間：

```text
restrictionTimes.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the schedule's time zone, but its startDay is Monday. A window is on call on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.
```

待命規則的 `workingHours` 和監測器條件的 `activeHours` 儲存的是形狀相同的每週時段，同樣必須與其指定的日子相符：依規則的 `workingHoursTimezone`，或依條件的 `activeHoursTimezone` 判斷。條件的拒絕訊息會先指明該條件。規則的拒絕訊息如下：

```text
workingHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the rule's time zone, but its startDay is Monday. A window of working hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.
```

SLO 和狀態頁面的 `serviceHours` 儲存的是同樣的時段，並且必須在 `serviceHoursTimezone` 中與其指定的日子相符。`null` 表示全天候衡量，而從不開始的時間會被拒絕。

### 專案的購買管道

專案的經銷商、經銷商方案和經銷商授權（`resellerId`、`resellerPlanId`、`resellerLicenseId`，以及關聯 `reseller` 和 `resellerPlan`）只由 OneUptime 設定：在用經銷商的優惠碼建立專案時，以及經銷商變更方案時。傳送其中任何一個的專案建立或變更，無論由誰傳送，都會被拒絕，並傳回一個指明欄位的 `400`：

```text
User is not allowed to create on resellerId column of Project. No permission allows it: the column is set by the server, not by a request.
```

### 記錄的建立者

OneUptime 根據請求本身記錄是誰建立了記錄——以及是誰封存、解決、確認或觸發了它：已登入的人，或者在請求來自 API 金鑰或工作流程時為無人。這些欄位（`createdByUserId` 以及其他以 `ByUserId` 結尾的欄位，連同 `createdByUser` 等關聯）是唯讀的，記錄被封存或解決的時間（`archivedAt`、`markedAsResolvedAt`、`markedAsArchivedAt`）也是唯讀的：開啟 `isArchived` 或 `isResolved` 會記錄是誰、在何時做的，關閉則會清除兩者。依開關現有的狀態傳送它，會保留是誰、在何時切換的它。

API 參考將這些欄位標示為唯讀。請求在其他變更之外為其中某個欄位傳送的值會被忽略，因此其餘變更可以通過；除此之外什麼都不傳送的更新會被拒絕，並傳回一則指明這些欄位的訊息。OneUptime 代表某人自行建立的記錄——從 Slack 或 Microsoft Teams 發布的備註、透過邀請建立的帳戶——會指明那個人。

### 只有 OneUptime 才會寫入的欄位

有些欄位只由 OneUptime 寫入：遙測監測器上次執行和下次執行的時間、代理程式上次回報的內容、SLA 的截止時間、SCIM 用戶端密鑰失效的時間。API 參考將它們標示為唯讀，並且不把它們放入建立和更新的請求本文。傳送其中某個欄位的建立（例如複製一筆你讀取的記錄時就會如此）會去掉該欄位後通過，新記錄取得 OneUptime 的值。傳送其中某個欄位的更新會被拒絕，回應會指明它傳送的每一個此類欄位：

```text
User is not allowed to update on telemetryMonitorLastMonitorAt column of Monitor. No permission allows it: the column is changed by the server, not by a request.
```

更新時請不要傳送這些欄位。少數由人變更的欄位各有專屬的請求：輪替 SCIM 用戶端密鑰會設定它失效的時間，`POST /api/host/:id/try-collector-config-again` 會把在主機上失敗的收集器設定再次傳送給該主機。你和 OneUptime 都會變更的欄位，例如記錄的 `labels`（標籤規則會在其中加上標籤），仍由你像以前一樣設定。

省略了欄位的建立會在回應的 `X-OneUptime-Fields-Left-Out` 標頭中指明這些欄位，欄位之間以逗號分隔；沒有省略任何內容的回應沒有這個標頭。CLI 會在一則提示中輸出這些欄位，MCP 伺服器的回應會在 `fieldsLeftOut` 中列出它們，Terraform 提供者會在一則警告中顯示它們。

### 在清單中新增項目和移除項目

變更可以在清單中新增記錄，或移除其中一些，而不必傳送整個清單：`addToList` 和 `removeFromList` 依清單指明要新增和要移除的 ID。變更沒有指明的每個項目都會保留，包括其他人或標籤規則在同一時刻新增的項目：

```json
{
  "data": { "name": "Checkout API" },
  "addToList": { "labels": ["<label-id>"] },
  "removeFromList": { "labels": ["<other-label-id>"] }
}
```

把它傳送到 `PUT /api/monitor/<id>`，會重新命名該監測器，為它新增一個標籤並移除另一個標籤。如果變更只新增和移除項目，請省略 `data`。項目是記錄的 ID，或帶有其 `_id` 的物件，與 `data` 中相同；新增清單中已有的項目，或移除清單中沒有的項目，不會變更任何內容。

變更可以指明的清單，就是完整的 API 參考在該資源的 `PUT` 請求下 `addToList` 中列出的清單。以這種方式進行的變更，會依上面的規則，像它留下的整個清單那樣接受檢查：你變更該清單的權限、它新增的每筆記錄都是你專案中你可以讀取的記錄，以及限於標籤的權限所保留的標籤。同時在 `data` 中整體傳送、又在 `addToList` 或 `removeFromList` 中傳送的清單，會以 `400` 被拒絕：

```text
labels is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList.
```

Terraform 和 Crossplane 提供者就是這樣變更記錄的標籤，因此規則在它們執行期間新增的標籤會保留：請參閱[標籤和 OneUptime 也會新增的其他清單](/docs/terraform/complete-guide#標籤和-oneuptime-也會新增的其他清單)。

## 狀態與片段

### 新記錄的初始狀態

事件、警示、事件片段和警示片段都可以在你專案的任何狀態下建立，就像它們的建立表單中 **初始狀態** 欄位所做的那樣：傳送 `currentIncidentStateId`（事件和事件片段）或 `currentAlertStateId`（警示和警示片段），或者傳送關聯。記錄從該狀態開始，其狀態時間軸也從它開始。省略時，記錄會從你專案的建立狀態開始，即帶有 `isCreatedState` 標記的狀態——或者，對於從帶有初始狀態之範本宣告的事件，則從範本的狀態開始。另一個專案的狀態會像其他任何記錄一樣被拒絕。Terraform 的 `current_incident_state_id` 和 `current_alert_state_id` 的運作方式相同。在你的已確認狀態或之後的狀態下建立的記錄不會呼叫任何人，而以已解決狀態建立的記錄還不會被分組、自動修復或由 AI 調查，也不會取得 Slack 或 Microsoft Teams 頻道——請參閱 [宣告時即已確認或已解決](/docs/incidents/declaring-incidents#宣告時即已確認或已解決)。

### 變更記錄的狀態

記錄的狀態透過其狀態時間軸中的一列來變更——`POST /api/incident-state-timeline`、`/api/alert-state-timeline`、`/api/incident-episode-state-timeline`、`/api/alert-episode-state-timeline` 或 `/api/scheduled-maintenance-state-timeline`——或者透過寫入其目前狀態（`currentIncidentStateId`、`currentAlertStateId`、`currentScheduledMaintenanceStateId` 或關聯）的更新來變更，後者會記錄同樣的一列。無論哪種方式，都由一條規則約束狀態轉換，對片段和對事件、警示或維護事件都一樣：在你專案的順序中早於記錄目前狀態的狀態，會在儲存任何內容之前被拒絕，記錄已處於的狀態也一樣：

```text
Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.
```

誤設的狀態可以透過從記錄的狀態時間軸中刪除對應的列來修正。請參閱 [順序是真正的限制，而不是顯示偏好](/docs/incidents/states-and-severities#順序是真正的限制而不是顯示偏好)。

### 事件或警示所在的片段

事件的 `incidentEpisodeId` 和警示的 `alertEpisodeId`——以及它們的關聯 `incidentEpisode` 和 `alertEpisode`——指明它最近被加入且仍是其成員的片段，或者為空。它們是唯讀的：OneUptime 會根據片段的成員來設定它們。要把事件放入片段，請建立一個 Incident Episode Member（`POST /api/incident-episode-member`，帶 `incidentEpisodeId` 和 `incidentId`）；要把它移出，請刪除該成員，之後事件會指明它仍所在的最新片段，或者為空。警示透過 Alert Episode Members（`/api/alert-episode-member`，帶 `alertEpisodeId` 和 `alertId`）以同樣方式運作。分組規則也以同樣方式把事件和警示加入片段。傳送其片段的事件或警示的建立或更新會被拒絕，無論傳送者是誰——API、Terraform、MCP 工具還是工作流程。在 Terraform 中，`incident_episode_id` 和 `alert_episode_id` 可以讀取但不能設定；成員資格由 `oneuptime_incident_episode_member` 和 `oneuptime_alert_episode_member` 資源管理。

## 請求能觸及的範圍

### 變更或刪除你無權讀取的記錄

變更或刪除只會觸及 API 金鑰（或已登入的人）有權讀取的記錄。位於其標籤或擁有者之外的記錄、被讀取封鎖擋住的記錄，或透過另一筆它無權讀取的記錄來讀取的記錄（事件的備註、狀態頁面的公告），也都無法變更或刪除。變更或刪除某類記錄的權限要與讀取它的權限一起發揮作用，變更事件備註的權限要與讀取事件的權限一起發揮作用。

依 ID 變更或刪除單筆記錄的請求——`PUT /api/<resource>/<id>` 或 `POST /api/<resource>/<id>/update-item`、`DELETE /api/<resource>/<id>` 或 `POST /api/<resource>/<id>/delete-item`——如果什麼都沒有觸及，會這樣回應：

- `404`：當記錄不存在、位於另一個專案中，或是你無權讀取的記錄時——每種情況的回應都相同：

```text
Incident not found.
```

- `422`：當你可以讀取該記錄但不能變更或刪除它時，並附上原因：

```text
You do not have permission to update this incident.
```

過去，什麼都沒有觸及的刪除會傳回 `200`。依查詢進行的更新和刪除，例如工作流程的更新和刪除步驟，會以它們變更的記錄數回應，什麼都沒有觸及時為 `0`。Terraform 會把 `terraform destroy` 時的 `404` 當作已不存在的資源。

遙測遵循同樣的規則。刪除日誌、追蹤、指標、例外、效能剖析或工作階段重播時，會觸及那些你既可以讀取又可以刪除其遙測之資源（服務、主機、叢集等）的列，並且一次在一個專案中進行：跨你所有專案的請求會被拒絕。依 ID 刪除單一列而什麼都沒有觸及時，會如上所述傳回 `404` 或 `422`。

### 變更一次在一個專案中進行

對專案記錄的更新或刪除會在請求所指定的專案中進行：透過 `tenantid` 標頭，或者對於 API 金鑰，則是金鑰自己的專案。已登入使用者的更新或刪除，如果沒有指定專案，或透過 `is-multi-tenant-query` 標頭跨其所有專案進行，會被拒絕並傳回 `400`：

```text
Changes to incidents are made in one project at a time. Please pass the project ID in the 'tenantid' header.
```

這樣的請求過去會以 `500` 失敗。讀取仍然可以跨你的所有專案進行。

### 依 ID 讀取單筆記錄

依 ID 讀取單筆記錄——`POST /api/<resource>/<id>/get-item`——在記錄不存在、位於另一個專案中或是你無權讀取的記錄時傳回 `404`，每種情況的回應都相同：

```text
Incident not found.
```

它過去會傳回 `200` 和空的回應本文。清單（`get-list`）和計數仍然以 `200` 和你可以讀取的記錄回應，沒有時則為空。Terraform 提供者會把重新整理時的 `404` 當作已不存在的資源，並將其從 state 中移除，因此下一次 plan 會重新建立它：請給它所使用的 API 金鑰授予讀取它所管理之每個資源的權限和標籤。MCP 工具對 `404` 的回應是一個指向對應清單工具的錯誤，而 CLI 會以代碼 `3` 結束。

### 記錄的 Markdown 中的圖片

貼到 Markdown 中的圖片，例如事件描述、Markdown 自訂欄位或備註中的螢幕截圖，是一個私人檔案。它的位址（`/file/image/access-token/...`）只對已登入專案、且能讀取顯示它的某筆記錄的人或新增它的人開啟，所以 API 金鑰改為透過顯示它的記錄來讀取：

```bash
curl 'https://oneuptime.com/api/incident/<incident ID>/markdown-files' \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

記錄以該金鑰的身分讀取，和 `get-item` 的讀取方式相同：金鑰需要讀取它的權限，以及它的標籤。回應包含記錄的 Markdown 顯示的每張圖片，依顯示順序排列：它的 `name`、`mimeType`、`sizeInBytes`、`base64` 格式的資料、用於電子郵件內嵌附件的 `contentId`、Markdown 顯示它時所用的 `urls`，以及它所在的 `fields`。`leftOut` 下是 Markdown 顯示但沒有交出的檔案，每個都帶有 `reason`：

```json
{
  "files": [
    {
      "name": "screenshot.png",
      "mimeType": "image/png",
      "sizeInBytes": 48213,
      "base64": "iVBORw0KGgoAAAANSUhEUgAA...",
      "contentId": "image-3f9a1c0d5e7b2a4c6d8e0f12",
      "urls": ["https://oneuptime.com/file/image/access-token/9e1c..."],
      "fields": ["description"]
    }
  ],
  "leftOut": [
    {
      "name": "diagram.svg",
      "urls": ["https://oneuptime.com/file/image/access-token/4b7d..."],
      "fields": ["description"],
      "reason": "NotAPicture",
      "message": "Only pictures such as PNG, JPEG, GIF and WebP are handed out. An SVG can carry script, so it is left out."
    }
  ]
}
```

只交出上傳到記錄自身所在專案的圖片，最多 20 張、總共 10 MB，而且從不交出 SVG。每種帶 Markdown 的記錄都有同樣的請求，例如 `/api/incident-public-note/<id>/markdown-files` 或 `/api/alert/<id>/markdown-files`。不存在的記錄，或金鑰無權讀取的記錄，會像 `get-item` 一樣回應 `404`；金鑰完全不能讀取該類記錄時回應 `422`。工作流程用 [從 Markdown 取得檔案](/docs/workflows/components#get-files-from-markdown) 讀取同樣的圖片，並用 [從記錄取得附件](/docs/workflows/components#get-attachments-from-record) 讀取記錄所含的檔案，例如備註的附件和它的檔案類型自訂欄位。

## 完整的端點參考

每個資源、端點和欄位都列在 [OneUptime API 參考](/reference) 中。它提供多種語言：語言會依你的瀏覽器選擇，你也可以隨時用頁面頂端的選擇器切換。

## 疑難排解

:::details 每個請求都傳回 400 Invalid API Key
`ApiKey` 標頭為空、不是金鑰，或指定了已到期或已重設的金鑰。請在 **專案設定 → 進階 → API 金鑰** 下依金鑰的結尾字元找到它，並查看它的 **到期** 日期。你已不再持有的金鑰無法再次顯示：請在它的頁面上重設它，以取得一個新金鑰。
:::

:::details 每個請求都傳回 402 Payment Required
在 OneUptime Cloud 上，只有當專案處於 **Growth** 以上的方案時，API 金鑰才能運作。金鑰會保留，專案回到該方案後會原樣恢復運作：請參閱 [低於其方案時的 API 金鑰和 SCIM](#低於其方案時的-api-金鑰和-scim)。
:::

:::details 每個請求都傳回 422 You do not have permission
該 API 金鑰沒有這類記錄的權限。用 **稍後選擇權限** 建立的金鑰在取得權限之前什麼也做不了：在 **專案設定 → 進階 → API 金鑰** 中開啟它，然後點選 **新增角色** 或 **新增權限**。訊息會列出能讓請求通過的權限，以及誰可以授予其中一項。
:::

:::details 我在儀表板中看得到的記錄傳回 404
API 金鑰只會讀取其權限及其標籤所能觸及的內容，而金鑰能觸及的範圍可能比你自己的帳戶更小。請給金鑰授予能觸及該記錄的權限：請參閱 [依 ID 讀取單筆記錄](#依-id-讀取單筆記錄)。
:::

:::details 更新傳回 400 Invalid request body
更新要把需要變更的欄位放在 `data` 中傳送，例如 `{ "data": { "name": "New name" } }`。不帶它的請求本文會被拒絕，而不是傳回 `200` 卻什麼都不變更：

```text
Invalid request body. The update payload should be an object of the form { "data": { ...fields to update... } }.
```
:::

:::details 寫入傳回 400 並指明一個欄位和一個 ID
該 ID 指定的是另一個專案的記錄、不存在的記錄，或你的權限無法觸及的記錄。請參閱 [請求所指定的記錄](#請求所指定的記錄)。
:::

## 後續步驟

:::cards
- [使用者、團隊與權限](/docs/permissions/index): API 金鑰的權限和標籤能觸及什麼。
- [Terraform 提供者](/docs/terraform/index): 透過同一個 API，以程式碼方式管理 OneUptime 資源。
- [OneUptime CLI](/docs/cli/index): 從終端機和指令碼呼叫 API。
- [MCP 伺服器](/docs/ai/mcp-server): 讓 AI 助理處理你的專案。
:::
