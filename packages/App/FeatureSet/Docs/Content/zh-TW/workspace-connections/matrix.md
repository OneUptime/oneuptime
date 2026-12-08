# Matrix

將 OneUptime 連線至任意 Matrix 主伺服器（Synapse、Dendrite、Conduit）以及 Element、Tchap、BwMessenger 等主權 Matrix 生態。將事件、警示、彙整事件、排定維護、監測器、SLO 與值班更新發佈到 Matrix 聊天室，自動建立私人事件應變室，並讓回應人員透過機器人指令或表情反應直接操作。

:::cards
- [連線 Matrix](#連線-matrix): 在主伺服器建立機器人帳號並連線專案。
- [連線個人帳號](#連線您的個人-matrix-帳號): 連結您的 Matrix 使用者 ID，以本人身分執行指令。
- [通知規則](#通知規則): 發佈至現有聊天室，或為每個事件自動建立專用聊天室。
- [機器人指令與 Appservice](#機器人指令與-appservice): 設定 Synapse 或 Dendrite 以支援 `!ack`、`!resolve`、`!note` 與表情反應。
- [網路、內部 CA 與 E2EE](#網路內部-ca-與-e2ee): 自架網路、自訂 CA 信任與聊天室加密指引。
:::

## 運作方式

```mermaid title="從 OneUptime 事件到 Matrix 聊天室"
flowchart TB
    event["事件、警示或維護<br/>建立或更新"] --> rules{"符合條件的<br/>通知規則"}
    rules -->|"為每筆紀錄<br/>建立聊天室"| own["邀請回應人員的<br/>私人應變室"]
    rules -->|"發佈至<br/>現有聊天室"| existing["現有 Matrix 聊天室"]
    own --> message["透過 Client-Server API v3<br/>傳送格式化訊息"]
    existing --> message
    message -->|"回覆 !ack、!resolve、<br/>!note 或表情反應"| change["Appservice 以該使用者身分<br/>更新 OneUptime"]
```

此整合由兩層連線協同運作：

- **專案連線**, 僅需設定一次：在 Matrix 主伺服器建立專用機器人（例如 `@oneuptime-bot:matrix.internal.gov`），存取權杖會靜態加密儲存於 OneUptime 伺服器端，透過 `/_matrix/client/v3` 發佈訊息、建立聊天室並邀請成員。
- **個人連線**: 每位成員透過私人訊息中的一次性驗證連結連結自己的 Matrix 使用者 ID（`@alice:matrix.internal.gov`）。所有指令與反應皆以本人專案權限執行。

## 開始之前

- **所需角色:** **Project Owner**、**Project Admin** 或 **Project Member**。中斷連線需要 **Project Owner** 或 **Project Admin**。
- **Matrix 主伺服器** （Synapse、Dendrite、Conduit，或 Element、Tchap、BwMessenger 執行個體），可建立專用機器人帳號並核發存取權杖。
- **未加密事件聊天室** （建議用於機器人管理的事件聊天室），若安全政策要求全面 E2EE，請部署 Pantalaimon 等本機加密代理。

OneUptime 直接與您的 Matrix 主伺服器通訊，不依賴任何外部雲端中繼服務。

## 連線 Matrix

:::steps
### 在主伺服器建立專用機器人帳號

註冊專用機器人使用者（例如 `@oneuptime-bot:matrix.internal.gov`）並核發長期存取權杖。請勿共用個人帳號。

### 將機器人邀請至現有聊天室

將機器人邀請至 OneUptime 要發佈通知的所有現有 Matrix 聊天室。自動建立的事件聊天室由機器人建立並常駐其中。

### 在 OneUptime 中測試並連線

開啟 **專案設定** > **工作區** > **Matrix**。點擊 **測試連線** 即可在不儲存的情況下透過 `/_matrix/client/v3/account/whoami` 驗證主伺服器 URL（`https://matrix.internal.gov`）與權杖。接著點擊 **連線 Matrix**，輸入 URL 與權杖，並依需求展開 **更多欄位**：

- **預設聊天室可見性**: 自動建立聊天室預設為 **私人（僅限邀請）**，亦可選 **公開**。
- **網頁用戶端 URL**: 選用的 Element、Tchap 或 BwMessenger 網址（`https://element.internal.gov`），讓 **在 Matrix 中開啟** 改為開啟自有客戶端而非 `matrix.to`。
- **Appservice HS 權杖**: 來自 Matrix Appservice 註冊檔的 `hs_token`，用於啟用傳入的機器人指令與表情反應。

在連接工作區之前，事件、警示、排定維護、監測器和待命選單的 **工作區** 區段中有 **連線工作區**，它同樣會帶您來到這裡。

### 新增通知規則

前往 **事件** > **工作區** > **Matrix**（或警示、監測器、值班、排定維護、資安事件、SLO）建立規則。**工作區** 區段只列出您的專案已連接的聊天工作區，因此 **Matrix** 會在連接後出現在那裡。詳見[通知規則](#通知規則)。
:::

機器人存取權杖與 Appservice `hs_token` 僅於 OneUptime 伺服器端加密儲存，絕不回傳至瀏覽器。

## 連線您的個人 Matrix 帳號

若要以本人身分執行 `!ack`、`!resolve`、`!note` 指令並自動受邀加入新事件聊天室，請連結您的 Matrix 使用者 ID：

:::steps
### 請求驗證連結

開啟 **使用者設定** > **工作區** > **Matrix**，點擊 **連線您的 Matrix 帳號** 並輸入完整的 Matrix 使用者 ID（`@alice:matrix.internal.gov`）。

### 於 Matrix 私人訊息開啟連結

OneUptime 會傳送包含驗證連結的私人訊息。請於 15 分鐘內在同一個瀏覽器開啟。
:::

驗證連結僅限使用一次，與發起請求的瀏覽器工作階段繫結，15 分鐘後失效。

## 通知規則

Matrix 通知規則涵蓋 **工作區** > **Matrix** 下的全部七項產品：**事件**、**警示**、**排定維護**、**監測器**、**值班**、**資安事件**與 **SLO**。完整條件請見[通知規則](/docs/workspace-connections/slack#通知規則)。

- **現有聊天室**: 輸入聊天室名稱、別名（`#ops:matrix.internal.gov`）或正式 ID（`!roomid:matrix.internal.gov`），以逗號分隔。
- **自動建立事件聊天室**: OneUptime 為每個事件、警示、彙整事件或維護事件建立聊天室，邀請已連結的回應人員，並在詳細頁面顯示 **在 Matrix 中開啟** 按鈕與 **Matrix 聊天室** 成員卡片。
- **格式化訊息**: 同時發佈純文字 `body` 與淨化後的 `org.matrix.custom.html` `formatted_body`，並中和引用內容中的 `@room`。

## 機器人指令與 Appservice

若要在 Matrix 聊天室直接確認、解決或備註事件，請於 Synapse 或 Dendrite 將 OneUptime 註冊為 Application Service（Appservice）。

### 支援的指令與反應

在任何連結至事件、警示或彙整事件的 Matrix 聊天室中：

| Matrix 中的操作 | OneUptime 執行動作 |
| --- | --- |
| `!ack` / `!acknowledge` | 以發送者身分確認連結的事件、警示或彙整事件。 |
| `!resolve` | 以發送者身分解決連結的事件、警示或彙整事件。 |
| `!note <message>` | 於連結項目新增一則私人內部備註。 |
| `!help` | 於聊天室列出所有支援的指令。 |
| 👀 / 👍 | 確認連結的事件、警示或彙整事件。 |
| ✅ | 解決連結的事件、警示或彙整事件。 |

### Synapse Appservice 註冊

產生隨機 `as_token` 與 `hs_token`，將註冊檔儲存於 Synapse 主機，並在 **專案設定** > **工作區** > **Matrix** 的 **更多欄位** 填入相同的 `hs_token`：

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

於 Synapse 的 `homeserver.yaml` 的 `app_service_config_files` 加入該檔案並重新載入 Synapse：

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime 對每個 `PUT /_matrix/app/v1/transactions/:txnId` 請求以常數時間驗證 `hs_token`、去除重複交易 ID、忽略機器人自身事件以防迴圈，並強制檢查連結使用者的專案權限。

## 網路、內部 CA 與 E2EE

- **私有網路與離線部署**: OneUptime 透過 HTTPS 直連 Matrix 主伺服器。存取內部 RFC 1918 位址時，請設定 `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` 或將主機加入 `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`。
- **內部企業 PKI / 自訂 CA**: 若主伺服器使用內部 CA 憑證，請在 Helm 設定 `ssl.trustedCaBundle` 或於 Docker Compose 設定 `NODE_EXTRA_CA_CERTS`。詳見[離線安裝](/docs/installation/air-gapped)。
- **端對端加密（E2EE）**: 標準 Client-Server API 傳送明文 `m.room.message`。建議於機器人事件聊天室停用加密；若政策要求全面 E2EE，請於 OneUptime 與主伺服器之間部署 [Pantalaimon](https://github.com/matrix-org/pantalaimon) 加密代理。

## 疑難排解

| 現象 | 處理方式 |
| --- | --- |
| **測試連線** 回傳 `401` / `M_UNKNOWN_TOKEN` | 於主伺服器重新核發機器人權杖，並於 **專案設定** > **工作區** > **Matrix** 重新連線。 |
| 發佈失敗並回傳 `403` / `M_FORBIDDEN` | 邀請機器人進入目標聊天室，並檢查發送訊息與邀請使用者的權限層級。 |
| 內部主伺服器發生 TLS 憑證錯誤 | 將內部 CA 憑證加入 `ssl.trustedCaBundle`（Helm）或 `NODE_EXTRA_CA_CERTS`（Docker Compose）並重啟 OneUptime。 |
| 指令（`!ack`、`!resolve`、`!note`）無回應 | 確認 Appservice `url` 與 `hs_token` 一致、Synapse 可透過 HTTPS 連線至 OneUptime，且成員已於 **使用者設定** > **工作區** > **Matrix** 完成連結。 |
| 訊息顯示無法解密 | 機器人直接發言的事件聊天室須關閉加密，或經由 Pantalaimon 等 E2EE 代理轉送。 |

## 下一步

:::cards
- [Slack](/docs/workspace-connections/slack): 工作區通知規則條件與摘要完整指南。
- [Mattermost](/docs/workspace-connections/mattermost): 自架聊天整合參考文件。
- [離線安裝](/docs/installation/air-gapped): 透過內部 PKI 與私有映像檔登錄庫離線運行 OneUptime。
:::
