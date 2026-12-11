# Matrix

將 OneUptime 連線至任意 Matrix 主伺服器（Synapse、Dendrite、Conduit）以及 Element、Tchap、BwMessenger 等主權 Matrix 生態。將事件、警示、片段、排定維護、監測器、SLO 與待命更新發佈到 Matrix 聊天室，自動建立私人事件應變室並邀請回應人員，還能透過機器人指令或表情反應直接在 Matrix 中處理事件。

:::cards
- [連線 Matrix](#連線-matrix): 在主伺服器建立機器人帳號並連線專案。
- [連線個人帳號](#連線您的個人-matrix-帳號): 連結您的 Matrix 使用者 ID，以本人身分執行機器人指令。
- [通知規則](#通知規則): 發佈至現有聊天室，或為每個事件自動建立專用聊天室。
- [機器人指令與 Appservice](#機器人指令與-appservice): 設定 Synapse 或 Dendrite 以支援 `!ack`、`!resolve`、`!note` 與表情反應。
- [網路、內部 CA 與 E2EE](#網路內部-ca-與-e2ee): 自架網路、自訂 CA 信任與聊天室加密指引。
:::

## 運作方式

```mermaid title="從 OneUptime 事件到 Matrix 聊天室"
flowchart TB
    event["事件、警示或活動<br/>建立或變更"] --> rules{"符合條件的<br/>通知規則"}
    rules -->|"為每筆紀錄<br/>建立聊天室"| own["已邀請回應人員的<br/>私人事件聊天室"]
    rules -->|"發佈至現有聊天室"| existing["您現有的 Matrix 聊天室"]
    own --> message["格式化訊息<br/>經由 /_matrix/client/v3"]
    existing --> message
    message -->|"回應人員回覆 !ack、<br/>!resolve、!note 或做出表情反應"| change["Appservice 以該使用者身分<br/>將 Matrix 事件推送至 OneUptime"]
```

此整合由兩層連線協同運作：

- **專案連線**, 僅需設定一次：一個專用的 Matrix 機器人使用者（例如 `@oneuptime-bot:matrix.internal.gov`），其存取權杖會靜態加密儲存於 OneUptime 伺服器上。它透過標準 Matrix Client-Server API（`/_matrix/client/v3`）發佈訊息、建立應變室並邀請回應人員。
- **個人連線**: 每位回應人員透過私人訊息中的一次性驗證連結，連結自己的 Matrix 使用者 ID（`@alice:matrix.internal.gov`）。傳入的指令與反應皆以該回應人員本人在 OneUptime 中的專案權限執行。

## 開始之前

- **可以連線專案的角色:** **專案擁有者**、**專案管理員** 或 **專案成員**。中斷連線需要 **專案擁有者** 或 **專案管理員**。
- **Matrix 主伺服器** （Synapse、Dendrite、Conduit，或代管的 Element、Tchap、BwMessenger 伺服器），您可在其中建立專用機器人帳號並取得其存取權杖。
- **未加密事件聊天室** （建議用於由機器人驅動的事件聊天室），或在主伺服器政策強制所有聊天室啟用 E2EE 時，使用 Pantalaimon 等本機加密代理。

OneUptime 直接與您的 Matrix 主伺服器通訊，不依賴任何外部雲端中繼或第三方服務。

## 連線 Matrix

:::steps
### 在主伺服器建立專用機器人帳號

在您的 Matrix 主伺服器註冊專用機器人使用者（例如 `@oneuptime-bot:matrix.internal.gov`），並為其核發長期存取權杖。請勿重複使用真人的個人帳號。

### 將機器人邀請至現有聊天室

將機器人使用者邀請至 OneUptime 需要發佈訊息的每個現有 Matrix 聊天室。對於 OneUptime 依事件或警示自動建立的聊天室，機器人已是聊天室建立者，並會留在聊天室中。

### 在 OneUptime 中測試並連線

開啟 **專案設定** > **工作區** > **Matrix**。點擊 **測試連線**，即可在不儲存的情況下，以主伺服器 URL（例如 `https://matrix.internal.gov`）與機器人存取權杖請求 `/_matrix/client/v3/account/whoami` 進行驗證。接著點擊 **連線 Matrix**，輸入主伺服器 URL 與機器人存取權杖，並可依需求展開 **更多欄位** 進行設定：

- **預設聊天室可見性**: 自動建立的事件聊天室預設為 **私人（僅限邀請）**，亦可選 **公開**。
- **網頁用戶端 URL**: 您的 Element、Tchap 或 BwMessenger 網頁 URL（例如 `https://element.internal.gov`），讓 **在 Matrix 中開啟** 按鈕在您自己的用戶端中開啟聊天室，而非 `matrix.to`。
- **Appservice HS 權杖**: 來自 Matrix Appservice 註冊檔的 `hs_token`，用於啟用傳入的機器人指令與表情反應。

在連接工作區之前，事件、警示、排定維護、監測器和待命選單的 **工作區** 區段中有 **連線工作區**，它同樣會帶您來到這裡。

### 新增通知規則

前往 **事件** > **工作區** > **Matrix**（或警示、監測器、待命、排定維護、安全事件、SLOs）建立規則。**工作區** 區段只列出您的專案已連接的聊天工作區，因此 **Matrix** 會在連接後出現在那裡。詳見[通知規則](#通知規則)。
:::

機器人存取權杖與 Appservice `hs_token` 僅於 OneUptime 伺服器端加密儲存，絕不回傳至瀏覽器。

## 連線您的個人 Matrix 帳號

若要以本人身分執行機器人指令（`!ack`、`!resolve`、`!note`），並讓 OneUptime 邀請您加入自動建立的事件聊天室，請連結您的 Matrix 使用者 ID：

:::steps
### 請求驗證連結

開啟 **使用者設定** > **工作區** > **Matrix**，點擊 **連線您的 Matrix 帳號** 並輸入完整的 Matrix 使用者 ID（例如 `@alice:matrix.internal.gov`）。

### 於 Matrix 私人訊息開啟連結

OneUptime 會建立或重複使用與您的私人訊息聊天室，並傳送驗證連結。請於 15 分鐘內在同一個瀏覽器開啟該連結。
:::

驗證連結僅限使用一次，與發起請求的瀏覽器工作階段繫結，15 分鐘後失效。除非同時掌控 OneUptime 工作階段與 Matrix 帳號，否則任何人都無法連結他人的 Matrix 帳號。

## 通知規則

Matrix 通知規則涵蓋 **工作區** > **Matrix** 下的全部七項產品：**事件**（包括事件片段與摘要）、**警示**（包括警示片段與摘要）、**排定維護**、**監測器**、**待命**、**安全事件** 與 **SLOs**。完整的條件與規則細節請見[通知規則](/docs/workspace-connections/slack#通知規則)。

- **現有聊天室**: 輸入聊天室名稱、別名（`#ops:matrix.internal.gov`）或正式 ID（`!roomid:matrix.internal.gov`），以逗號分隔。
- **自動建立事件聊天室**: OneUptime 依專案的預設聊天室可見性（預設為私人、僅限邀請），為每個事件、警示、片段或維護事件建立 Matrix 聊天室，邀請已連結 Matrix 帳號的回應人員，並在紀錄頁面上加入 **在 Matrix 中開啟** 按鈕與 **Matrix 聊天室** 成員卡片。
- **Room topics**: a room OneUptime creates for an incident, alert, episode or maintenance event says in its topic where the record stands, and changes as it does, as a Slack channel's topic does: see [Channel topics](/docs/workspace-connections/slack#channel-topics). To leave the topic to people, turn off **Keep the channel topic up to date** under **更多欄位** in the rule's **目標** step.
- **格式化訊息**: OneUptime 發佈的每則更新都同時包含純文字 `body` 與淨化後的 `org.matrix.custom.html` `formatted_body`，並中和所引用事件標題或描述中的 `@room`，讓不受信任的文字永遠不會通知整個聊天室。

## 機器人指令與 Appservice

若要讓回應人員直接在 Matrix 聊天室中確認、解決或評論事件，請於 Synapse 或 Dendrite 將 OneUptime 註冊為 Matrix Application Service（Appservice）。

### 支援的指令與反應

在由事件、警示、事件片段或警示片段建立或與之連結的任何 Matrix 聊天室中：

| Matrix 中的操作 | OneUptime 執行動作 |
| --- | --- |
| `!ack` / `!acknowledge` | 以發送者身分確認連結的事件、警示或片段。 |
| `!resolve` | 以發送者身分解決連結的事件、警示或片段。 |
| `!note <message>` | 於連結的事件、警示或片段新增一則私人內部備註。 |
| `!help` | 於聊天室列出所有支援的指令。 |
| 以 👀 或 👍 做出反應 | 確認連結的事件、警示或片段。 |
| 以 ✅ 做出反應 | 解決連結的事件、警示或片段。 |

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
> OneUptime 以常數時間比較驗證 Appservice `hs_token`（每個 `PUT /_matrix/app/v1/transactions/:txnId` 請求皆會驗證），去除重複的交易 ID，忽略機器人自身發送的 Matrix 事件以防止迴圈，並在變更任何事件或警示之前，強制檢查發送者所連結的 OneUptime 專案權限。

## 網路、內部 CA 與 E2EE

- **私有網路與離線部署**: OneUptime 透過 HTTPS 直連 Matrix 主伺服器。在以 RFC 1918 / 內部主伺服器為目標的自架安裝中，請設定 `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true`，或將主伺服器主機加入 `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`。
- **內部企業 PKI / 自訂 CA**: 若您的 Matrix 主伺服器使用內部憑證授權單位核發的憑證，請在 Helm 設定 `ssl.trustedCaBundle` 或於 Docker Compose 設定 `NODE_EXTRA_CA_CERTS`。OneUptime 的對外 Matrix 用戶端會自動信任您設定的 CA 憑證組合。詳見[離線安裝](/docs/installation/air-gapped)。
- **端對端加密（E2EE）**: Matrix 的標準 Client-Server API 傳送明文的 `m.room.message` 事件。對於事件聊天室，請停用為 OneUptime 建立的事件聊天室的聊天室加密，讓機器人無須管理裝置金鑰即可原生讀取與發佈訊息。若您的安全政策要求所有聊天室都啟用 E2EE（例如在嚴格的 Tchap 或 BwMessenger 空間中），請於 OneUptime 與主伺服器之間部署 [Pantalaimon](https://github.com/matrix-org/pantalaimon) 作為支援 E2EE 的反向代理，並將 OneUptime 的 **主伺服器 URL** 指向 Pantalaimon。

## 疑難排解

| 現象 | 處理方式 |
| --- | --- |
| **測試連線** 回傳 `401` / `M_UNKNOWN_TOKEN` | 於主伺服器重新核發機器人存取權杖，並於 **專案設定** > **工作區** > **Matrix** 重新連線。 |
| 發佈失敗並回傳 `403` / `M_FORBIDDEN` | 邀請機器人使用者進入目標 Matrix 聊天室，或檢查聊天室的權限層級，確保機器人獲准傳送 `m.room.message` 事件並邀請使用者。 |
| 內部主伺服器發生 TLS 憑證錯誤 | 將內部 CA 憑證加入 `ssl.trustedCaBundle`（Helm）或 `NODE_EXTRA_CA_CERTS`（Docker Compose）並重啟 OneUptime。 |
| 機器人指令（`!ack`、`!resolve`、`!note`）無回應 | 確認 Appservice 的 `url` 與 `hs_token` 與 **專案設定** > **工作區** > **Matrix** 中的設定一致，確保 Synapse 可透過 HTTPS 連線至 OneUptime，並確認回應人員已於 **使用者設定** > **工作區** > **Matrix** 連結自己的 Matrix 使用者 ID。 |
| 訊息顯示無法解密 | 機器人直接發言的事件聊天室必須不加密，否則流量必須經過 Pantalaimon 等 E2EE 守護程式。 |

## 下一步

:::cards
- [Slack](/docs/workspace-connections/slack): 工作區通知規則條件與摘要完整指南。
- [Mattermost](/docs/workspace-connections/mattermost): 自架聊天整合參考文件。
- [離線安裝](/docs/installation/air-gapped): 透過內部 PKI 與私有映像檔登錄庫離線運行 OneUptime。
:::
