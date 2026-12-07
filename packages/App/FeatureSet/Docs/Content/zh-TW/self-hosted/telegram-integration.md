# Telegram 整合

將 [Telegram](https://telegram.org) 機器人連接到自架的 OneUptime 伺服器，讓值班人員直接在 Telegram 中接收警報、事件和狀態更新。透過 [@BotFather](https://t.me/BotFather) 大約一分鐘即可完成設定，無需開放連入連接埠，也無需手動執行 `curl` 指令，在 VPN 或防火牆之後開箱即用。

:::cards
- [連接你的機器人](#連接你的機器人): 使用 `@BotFather` 建立機器人並一步連接。
- [傳送測試訊息](#傳送測試訊息): 確認機器人能將訊息送達 Telegram 聊天室。
- [為專案啟用 Telegram](#為專案啟用-telegram): 逐一為專案開啟 Telegram 並綁定值班人員帳戶。
- [輪詢與 Webhook](#輪詢與-webhook): OneUptime 如何接收 `/start` 驗證訊息。
- [疑難排解](#疑難排解): 常見 Telegram 錯誤與解決方式。
:::

## 運作方式

```mermaid title="透過 Telegram 機器人連結帳戶與傳送警報"
flowchart TB
    responder["值班人員傳送<br/>/start 驗證碼"] --> telegram["Telegram Bot API"]
    telegram -->|"輪詢或 Webhook"| oneuptime["OneUptime"]
    oneuptime -->|"對外 HTTPS"| alert["警報送達<br/>值班人員聊天室"]
```

傳送警報一律透過 OneUptime 對 `api.telegram.org` 的對外 HTTPS 連線完成。要連結個人 Telegram 帳戶，每位值班人員向你的機器人傳送 `/start <code>`，讓 OneUptime 擷取其聊天 ID。預設情況下，OneUptime 透過對外 HTTPS 輪詢這些訊息（**Poll Telegram for Messages**），因此不需從網際網路連入你的伺服器。

## 連接你的機器人

:::steps
### 在 Telegram 中建立機器人

開啟 Telegram，與 [@BotFather](https://t.me/BotFather) 對話並傳送 `/newbot`。依指示選擇顯示名稱以及以 `bot` 結尾的使用者名稱（例如 `OneUptimeAlertsBot`）。複製 BotFather 回傳的機器人權杖，例如 `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`。

### 在 OneUptime 中貼上權杖

在管理後台前往 **設定 → Telegram**，將權杖貼到 **Bot Token** 欄位並點擊 **Connect Bot**。

OneUptime 會向 Telegram 驗證權杖、自動填入機器人使用者名稱，並開啟 **Poll Telegram for Messages**。
:::

若儲存設定時你的伺服器無法連至 `api.telegram.org`，請點擊權杖欄位下方的 **Enter bot username manually**，直接儲存 **Bot Token** 與 **Bot Username**。

## 傳送測試訊息

:::steps
### 與你的機器人開始聊天

在 Telegram 中開啟你的機器人（點擊 **Telegram Bot** 卡片頂端的 `@username` 連結）並傳送 `/start`。Telegram 只有在使用者先主動開啟對話後，才允許機器人傳送訊息給該使用者。

### 查詢你的聊天 ID

在 Telegram 中向 [@userinfobot](https://t.me/userinfobot) 傳送任意訊息，即可看到你的數字聊天 ID。

### 傳送測試

在 **Send Test Message** 中輸入該聊天 ID，並點擊 **Send Test Message**，確認 Telegram 收到測試通知。
:::

## 為專案啟用 Telegram

:::steps
### 在每個專案中開啟 Telegram

每個新專案預設會關閉 Telegram。必須由專案擁有者、**帳單管理員**或擁有 **Manage Billing** 權限的人員在 **專案設定 → 通知 → 通知管道** 中開啟 **Telegram**。專案管理員無法變更此開關。

### 值班人員連結帳戶

團隊成員開啟 **使用者設定 → 通知方式 → Telegram** 並點擊 **Add Telegram Account**。**Verify Telegram Account** 對話框會立刻開啟，成員可掃描 QR 碼、點擊 **Open in Telegram** 或複製 `/start` 指令貼到 Telegram，接著點擊 **I've sent the message — check**。

### 選擇事件與值班規則

帳戶驗證完成後會立即建立預設的值班規則。值班人員可在 **使用者設定 → 通知設定** 中選擇要接收的更新，並在 **使用者設定 → 如何聯繫我** 中調整通知順序。
:::

## 輪詢與 Webhook

使用者向機器人傳送 `/start <code>` 來連結 Telegram 帳戶。OneUptime 可以用兩種方式接收這些訊息：

| 模式 | 最適合 | 所需連入存取 |
| --- | --- | --- |
| **Poll Telegram for Messages**（預設） | 幾乎所有部署，包含位於 VPN 或防火牆之後 | 無（僅需對外 HTTPS） |
| **Webhook**（選用） | 具備公開 HTTPS 且偏好由 Telegram 主動推送的部署 | 透過 HTTPS 存取 `POST /api/notification/telegram/webhook` |

### 輪詢（建議）

點擊 **Connect Bot** 會自動開啟 **Poll Telegram for Messages**。OneUptime 每隔幾秒透過對外 HTTPS 從 Telegram 取得新的 `/start` 訊息，不需要 Webhook 密鑰，也不需要連入防火牆規則。若機器人先前註冊過 Webhook，OneUptime 會自動移除，因為 Telegram 只會將更新送到 Webhook 或 `getUpdates`，絕不會同時使用兩者。

### Webhook（選用）

如果你的伺服器可透過公開 HTTPS 連線，且希望 Telegram 直接將 `/start` 訊息推送到 OneUptime：

:::steps
### 開啟 More settings

在 **Admin Dashboard → 設定 → Telegram** 頁面底部展開 **More settings**。

### 關閉輪詢

關閉 **Poll Telegram for Messages**。

### 一鍵註冊 Webhook

點擊 **Register Webhook**。OneUptime 會產生一組 43 字元的強密鑰權杖、將其儲存，並自動為 `POST /api/notification/telegram/webhook` 呼叫 Telegram 的 `setWebhook` API。
:::

在同一區段中，你可以點擊 **Check Status** 查看 Telegram 目前註冊的 URL、待處理更新數與最後一次傳送錯誤，點擊 **Rotate Secret** 產生新的 `X-Telegram-Bot-Api-Secret-Token` 密鑰並更新 Telegram，或是在使用自訂反向代理 URL 時展開 **Show manual curl command**。

Telegram 從 `149.154.160.0/20` 與 `91.108.4.0/22` 傳送 Webhook 請求，因此防火牆可將連入存取限制於這些網段。請參閱 [位於 VPN 或防火牆之後](/docs/self-hosted/behind-a-firewall#telegram)。

## 疑難排解

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram 不允許機器人在使用者開啟對話前主動傳送訊息。請在 Telegram 中開啟你的機器人，傳送 `/start`，然後再試一次 **Send Test Message**。
:::

:::details "Telegram did not accept this bot token" 或 "Unauthorized"
請確認你已完整複製 `@BotFather` 提供的權杖（`digits:characters`），且沒有多餘空格或文字。若權杖已在 `@BotFather` 中撤銷，請點擊 **Edit Bot** 並儲存最新權杖。
:::

:::details 團隊成員無法在專案中新增 Telegram 帳戶
每個專案預設關閉 Telegram。請聯繫專案擁有者、**帳單管理員**或擁有 **Manage Billing** 權限的人員，在 **專案設定 → 通知 → 通知管道** 中開啟 **Telegram**。
:::

:::details 帳戶驗證停留在 "Still waiting"
在 **Admin Dashboard → 設定 → Telegram** 展開 **More settings**。若 **Poll Telegram for Messages** 為開啟狀態，請確認伺服器可透過 HTTPS 連至 `api.telegram.org`。若使用 Webhook，請點擊 **Check Status** 確認 Telegram 能正常連到你的 HTTPS 端點且沒有憑證或防火牆錯誤。
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram 只會將 Webhook 傳送至具備受信任 TLS 憑證的公開 HTTPS 端點。若你的 OneUptime 伺服器使用純 HTTP 或位於私有網路中，請保持 **Poll Telegram for Messages** 開啟。
:::

## 下一步

:::cards
- [通知方式](/docs/notifications/notification-methods): 了解值班人員如何連結與驗證 Telegram 帳戶。
- [位於 VPN 或防火牆之後](/docs/self-hosted/behind-a-firewall#telegram): 在不將 OneUptime 公開至網際網路的情況下使用 Telegram 警報。
- [Telegram 工作流程步驟](/docs/integrations/telegram): 從工作流程向 Telegram 群組或頻道傳送警報與事件更新。
- [通知傳送指標](/docs/self-hosted/notification-delivery-metrics): 衡量 Telegram 的傳送率與失敗情形。
:::
