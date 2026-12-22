# WhatsApp 整合

將你的 [Meta WhatsApp Business Platform](https://business.facebook.com/) 帳戶連接到自架 OneUptime 伺服器，讓值班人員透過 WhatsApp 接收告警、事件與驗證碼。發送告警只需要兩項憑證——永久 **Access Token** 與純數字 **Phone Number ID**——透過出站 HTTPS 即可運作，無需開放進站連接埠。

:::cards
- [連接 Meta WhatsApp](#連接-meta-whatsapp): 建立 System User 權杖並一步驗證憑證。
- [核准訊息範本](#核准訊息範本): 從兩個核心範本開始，並即時檢查核准狀態。
- [傳送測試訊息](#傳送測試訊息): 使用 `oneuptime_test_notification` 確認送達。
- [為專案啟用 WhatsApp](#為專案啟用-whatsapp): 依專案開啟 WhatsApp，讓團隊成員驗證自己的號碼。
- [送達狀態 Webhook（選用）](#送達狀態-webhook選用): 追蹤來自 Meta 的 Delivered、Read 與 Failed 回條。
- [疑難排解](#疑難排解): 常見 Meta WhatsApp 錯誤與解決方式。
:::

## 運作方式

```mermaid title="透過 Meta WhatsApp 傳送告警與選用送達狀態更新"
flowchart TB
    oneuptime["OneUptime"] -->|"出站 HTTPS<br/>（範本訊息）"| meta["Meta Graph API"]
    meta --> responder["值班人員的 WhatsApp"]
    meta -.->|"選用簽章 Webhook<br/>（Delivered / Read / Failed）"| oneuptime
```

所有出站告警與驗證碼皆由 OneUptime 透過出站 HTTPS 傳送至 `graph.facebook.com`。Meta 要求每一則企業主動發起的 WhatsApp 訊息都必須使用已核准的範本。送達狀態 Webhook 為選用：未設定時告警照常發送；設定後 OneUptime 會在 WhatsApp 日誌與值班時間軸中記錄 `Delivered`、`Read` 與 `Failed`。

## 連接 Meta WhatsApp

:::steps
### 在 Meta Business Manager 中建立 System User 權杖

登入 [Meta Business Manager](https://business.facebook.com/)，開啟 **Business Settings → Accounts → WhatsApp Accounts**，選擇擁有你已核准發送號碼的帳戶。在 **Business Settings → Users → System Users** 下建立 **Admin** 系統使用者，指派到該 WhatsApp Business Account，並產生具備 `whatsapp_business_messaging` 與 `whatsapp_business_management` 權限的永久權杖。

### 複製 Access Token 與 Phone Number ID

從 Meta WhatsApp Manager 複製發送號碼的永久 **Access Token** 與數字 **Phone Number ID**。請務必複製純數字的 **Phone Number ID**，而非含格式的電話號碼本身。

### 在管理後台連接

在管理後台開啟 **設定 → WhatsApp**，貼上 **Access Token** 與 **Phone Number ID**，然後按一下 **Connect WhatsApp**。

OneUptime 會在儲存前透過 Meta Graph API 即時驗證兩項憑證。若儲存時伺服器無法連上 `graph.facebook.com`，請按一下 **Connect WhatsApp** 下方的 **Save credentials without verifying**。
:::

## 核准訊息範本

在 [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/) 中核准名稱、語言（`en`）與變數預留位置完全一致的範本前，Meta 會阻擋所有 WhatsApp 範本訊息。

先從這兩個核心範本開始：

| 範本名稱 | 類別 | 用途 |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **管理後台 → 設定 → WhatsApp** 上的 **Send Test Message** |
| `oneuptime_verification_code` | Authentication | 值班人員新增 WhatsApp 號碼時的 6 位數驗證碼 |

在 **管理後台 → 設定 → WhatsApp** 上，兩個核心範本會顯示在 **Message Templates** 卡片中，並提供名稱與內文的一鍵複製按鈕。按一下 **Browse All Templates** 可搜尋並複製所有值班與擁有者通知範本。

### 即時檢查核准狀態

展開 **More settings**，按一下 **Edit Meta IDs**，儲存來自 **Business Settings → Business Info**（或 **Business Settings → WhatsApp Accounts → Settings**）的數字 **Business Account ID**（WABA ID）。接著在 **Message Templates** 中按一下 **Check Approval Status**，即可直接從 Meta Graph API 取得 Approved、Pending、Missing 與 Rejected 數量。

## 傳送測試訊息

:::steps
### 確認測試範本已核准

確認 `oneuptime_test_notification` 已在 Meta WhatsApp Manager 獲准。

### 傳送測試

在 **Send Test Message** 下輸入完整的國際 E.164 格式號碼（例如 `+11234567890`）並按一下 **Send Test Message**，確認 WhatsApp 收到該訊息。
:::

## 為專案啟用 WhatsApp

:::steps
### 在每個專案中開啟 WhatsApp

每個新專案預設關閉 WhatsApp。專案擁有者、**Billing Admin** 或具備 **Manage Billing** 權限的成員可在 **專案設定 → 通知 → 通知管道** 中開啟 **WhatsApp**。專案管理員無法變更此開關。

### 值班人員新增並驗證號碼

團隊成員開啟 **使用者設定 → 通知方式 → WhatsApp**，按一下 **Add WhatsApp Number**，並輸入透過 `oneuptime_verification_code` 傳送的 6 位數驗證碼。

### 選擇事件與值班規則

驗證號碼後會立即新增預設的值班規則。值班人員可在 **使用者設定 → 通知設定** 中選擇要透過 WhatsApp 接收的更新，並在 **使用者設定 → 如何聯繫我** 中調整通知順序。
:::

## 送達狀態 Webhook（選用）

告警與驗證碼無需 Webhook 即可使用。若你的伺服器可由公開 HTTPS 連線，且希望 Meta 將 `Delivered`、`Read` 與 `Failed` 狀態回傳給 OneUptime：

:::steps
### 產生 Verify Token 並儲存 App Secret

在 **管理後台 → 設定 → WhatsApp** 底部展開 **More settings**。按一下 **Generate Verify Token**，讓 OneUptime 自動產生並儲存高強度 **Webhook Verify Token**。接著開啟 [Meta for Developers](https://developers.facebook.com/apps/)，在 **Settings → Basic** 複製 **App Secret** 並透過 **Edit Webhook Settings** 儲存。

### 在 Meta for Developers 中訂閱

在你的 Meta 應用程式中開啟 **WhatsApp → Configuration → Webhooks** 並按一下 **Configure**。貼上 **Webhook Callback URL**（`https://<your-host>/api/notification/whatsapp/webhook`）與 **Webhook Verify Token**，提交驗證後訂閱 `messages` 欄位。
:::

OneUptime 會使用你的 **App Secret** 檢查每個進站 `POST /api/notification/whatsapp/webhook` 請求的 `X-Hub-Signature-256` 標頭，並拒絕未簽章或無效請求。防火牆說明請參閱 [在 VPN 或防火牆之後執行](/docs/self-hosted/behind-a-firewall#whatsapp)。

## 疑難排解

:::details 「Meta rejected this access token」或權杖過期錯誤
Meta 的 API Setup 頁面上的暫時權杖會在 24 小時後過期。請在 Meta Business Manager 中為 **Admin** System User 產生具備 `whatsapp_business_messaging` 與 `whatsapp_business_management` 權限的永久權杖，然後按一下 **Edit Credentials** 更新。
:::

:::details 傳送測試時出現「Template name does not exist in the translation」
請在 Meta WhatsApp Manager 中建立 `oneuptime_test_notification`（語言 `en`）並等待 Meta 核准。儲存 **Business Account ID** 後按一下 **Check Approval Status** 確認其狀態為 **Approved**。
:::

:::details 團隊成員無法在專案中新增 WhatsApp 號碼
每個專案預設關閉 WhatsApp。請向專案擁有者、**Billing Admin** 或具備 **Manage Billing** 權限的成員請求在 **專案設定 → 通知 → 通知管道** 中開啟 **WhatsApp**。
:::

:::details 送達狀態停留在「Sent」而非「Delivered」或「Read」
請在 **管理後台 → 設定 → WhatsApp** 展開 **More settings**，確認 **Webhook Verify Token** 與 **App Secret** 皆已設定，伺服器可透過公開 HTTPS 連線至 `/api/notification/whatsapp/webhook`，且 Meta 應用程式已訂閱 `messages` Webhook 欄位。
:::

## 後續步驟

:::cards
- [通知方式](/docs/notifications/notification-methods): 值班人員如何新增並驗證 WhatsApp 號碼。
- [在 VPN 或防火牆之後執行](/docs/self-hosted/behind-a-firewall#whatsapp): 不將 OneUptime 暴露於公開網際網路同時傳送 WhatsApp 告警。
- [通知送達指標](/docs/self-hosted/notification-delivery-metrics): 衡量 WhatsApp 送達率與失敗率。
- [Telegram 整合](/docs/self-hosted/telegram-integration): 在 WhatsApp 之外同時連接 Telegram 機器人。
:::
