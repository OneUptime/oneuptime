# Twilio 整合

自行託管的 OneUptime 透過您自己的 Twilio 帳戶傳送簡訊和語音警示，費用由您直接支付給 Twilio。Twilio 認證資訊儲存在 OneUptime 的儀表板中，可以只用於一個專案，也可以用於整個安裝。從程式碼部署的安裝也可以改為透過環境變數設定整個安裝的帳戶，由 Helm Chart 和 Docker Compose 傳入：請參閱[透過環境變數設定整個安裝的帳戶](#透過環境變數設定整個安裝的帳戶)。

> [!NOTE]
> 一次舊的遷移曾匯入 `TWILIO_ACCOUNT_SID`、`TWILIO_AUTH_TOKEN` 和 `TWILIO_PHONE_NUMBER`；修改這些變數並無法更新現有安裝的認證資訊。下文的 `GLOBAL_TWILIO_` 變數可以。

:::cards
- [準備 Twilio 帳戶](#1-準備-twilio-帳戶): 認證資訊、電話號碼和帳戶的限制。
- [儲存認證資訊](#2-在-oneuptime-中儲存認證資訊): 為一個專案儲存，或為整個安裝儲存。
- [設定網路存取](#3-設定網路存取): Twilio 需要在何時存取您伺服器上的哪些路徑。
- [驗證電話號碼](#5-驗證團隊成員的電話號碼): 團隊成員的號碼如何驗證。
:::

## 1. 準備 Twilio 帳戶

:::steps
### 複製認證資訊

開啟 [Twilio Console](https://console.twilio.com/)，複製您的 **Account SID** 和 **Auth Token**。

### 取得電話號碼

取得一個具備所需簡訊和/或語音功能的 Twilio 電話號碼；Twilio Console 會顯示每個號碼能做什麼。傳送方和接收方號碼都使用包含國碼的 E.164 格式。如果沒有一個號碼能同時支援兩者，就分別取得一個用於通話、一個用於簡訊的號碼：請參閱 [為通話和簡訊使用不同號碼](#為通話和簡訊使用不同號碼)。

### 檢查帳戶限制

檢查帳戶餘額、目的地國家權限以及適用的傳送方註冊要求。試用帳戶在接收方、地區等方面有限制，可能導致 OneUptime 的真實警示無法送達；測試前請閱讀 [Twilio 關於帳戶和試用的文件](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account)。正式環境請使用已升級的帳戶。
:::

## 2. 在 OneUptime 中儲存認證資訊

為一個專案儲存認證資訊，或為整個安裝儲存一次：

| | 專案設定 | 整個安裝的設定 |
| --- | --- | --- |
| 位置 | **專案設定 > 通知 > 通知管道** 中 **更多設定** 裡的 **Twilio 設定** 卡片 | **Admin Dashboard > 設定 > 通話和簡訊** |
| 誰可以設定 | **專案擁有者**、**專案管理員**，或自訂角色中的 **Create Call and SMS** | 主管理員 |
| 誰可以讀取其 Auth Token | **專案擁有者**、**專案管理員**，或自訂角色中的 **Read Call and SMS**。其他能檢視該設定的人可以看到其餘部分，權杖以加密形式儲存 | 主管理員 |
| 用於 | 作為簡訊的專案預設設定期間傳給專案成員的簡訊、作為通話的專案預設設定期間打給他們的電話、指派給它的狀態頁面，以及使用它的來電原則 | 傳給任何沒有相應預設設定的專案成員的簡訊和電話 |

新增專案設定：

:::steps
1. 前往 **專案設定 > 通知 > 通知管道**，展開 **更多設定**。
2. 在 **Twilio 設定** 中選擇 **建立 Twilio 設定**。
3. 輸入名稱，並在 **此帳戶用於** 中選擇該帳戶傳送的內容：**通話與簡訊**、**僅簡訊** 或 **僅通話**。接著輸入 **Twilio 帳戶 SID**、**Twilio 驗證權杖**，以及所選用途需要的號碼：通話需要 **Twilio 主要電話號碼**，**僅簡訊** 需要 **Twilio 簡訊電話號碼**。如有需要，在 **更多欄位** 中為其他國家輸入以逗號分隔的 **Twilio 次要電話號碼**；如果您的號碼無法傳送簡訊，再輸入 **Twilio 簡訊電話號碼**。
4. 專案的第一個設定會預設開啟 **設為專案預設**，因此傳給專案成員的簡訊和電話（包括值班通知）在儲存後立即透過它傳送。如果這個帳戶只用於狀態頁面或來電，請關閉它。之後新增的設定開關預設關閉：開啟開關，或在該設定列的選單中選擇 **設為專案預設**，即可把這些訊息轉到它上面。省略 `isProjectDefault` 的 API 要求也以同樣方式處理。對於只會接管簡訊或只會接管電話的設定，選單會註明是哪一種： **設為簡訊的專案預設** 或 **設為通話的專案預設**。
5. 儲存。一個專案有一個簡訊預設設定和一個通話預設設定，因此選擇了 **僅簡訊** 的設定和選擇了 **僅通話** 的設定可以同時作為預設：請參閱 [僅用於簡訊或僅用於通話的帳戶](#僅用於簡訊或僅用於通話的帳戶)。狀態頁面使用明確指派給各個狀態頁面的設定。

> [!IMPORTANT]
> **SMS** 和 **語音電話** 在每個專案中預設關閉，開啟之前，專案中的任何人都無法為它們新增電話號碼。專案擁有者、**帳單管理員** 或擁有 **Manage Billing** 權限的人可以在同一頁面的 **通知管道** 卡片中開啟它們。
:::

如果要設定整個安裝的預設設定，管理員可以改為開啟 **Admin Dashboard > 設定 > 通話和簡訊**，選擇該帳戶傳送的內容，編輯 Twilio 認證資訊和電話號碼並儲存。當成員所在的專案沒有預設設定時，傳給他們的通知會使用這個全域設定。請對 Auth Token 保密。

### 透過環境變數設定整個安裝的帳戶

新的安裝可以一啟動就傳送簡訊、撥打電話，無需手動設定：透過環境變數設定整個安裝的帳戶，可以來自 Terraform 或任何部署 OneUptime 的工具。一旦設定了 `GLOBAL_TWILIO_ACCOUNT_SID`，帳戶就是這些變數所描述的帳戶。**Admin Dashboard > 設定 > 通話和簡訊** 中儲存的帳戶不再使用，該頁面以唯讀方式顯示此帳戶，每個欄位旁註明設定它的變數。如果要改為在 Admin Dashboard 中設定帳戶，請將 `GLOBAL_TWILIO_ACCOUNT_SID` 留空。專案設定不受影響。

| 變數 | Helm 值 | 內容 |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | Account SID。只有設定了它，OneUptime 才會讀取其他變數 |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`，或在 `twilio.existingSecret.name` 中指定的 Secret | Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms`（為空時也是如此）、`sms-only` 或 `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | 撥出電話所用的號碼，包含國碼。`sms-only` 不需要 |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | 選填，以逗號分隔：對其所在國家的收件者，用這些號碼代替主要號碼 |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | 傳送每則簡訊所用的號碼，以逗號分隔。`sms-only` 必填 |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | 選填：通話使用的語音，為 [通話使用的語音](#通話使用的語音) 中的語音之一。無論是否設定了 `GLOBAL_TWILIO_ACCOUNT_SID` 都會讀取它；只要設定了它，Admin Dashboard 中的 **通話語音** 就會以唯讀方式顯示它 |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | 選填：`true` 或 `false`，即每個專案是否自行選擇語音，見 [自選語音的專案](#自選語音的專案)。無論是否設定了 `GLOBAL_TWILIO_ACCOUNT_SID` 都會讀取它；只要設定了它，Admin Dashboard 中的 **允許專案選擇其通話語音** 就會顯示為鎖定 |

使用 Helm 時，在 values 的 `twilio` 下設定它們。為了不讓 auth token 出現在 Helm 隨每個 release 儲存的 values 中，請把它放進您自己的 Secret，並在 `twilio.existingSecret.name` 中指定該 Secret：

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

在 values 檔案中為電話號碼加上引號，並用 `--set-string` 而不是 `--set` 傳入：不加引號時，`+14155550100` 是一個數字，Chart 會拒絕它。Chart 也會拒絕沒有 `twilio.accountSid` 的其他 `twilio` 值（`twilio.callVoice` 和 `twilio.letProjectsChooseCallVoice` 除外，無論由誰設定帳戶，它們都會生效）、沒有 auth token 的 Account SID、同時在 `twilio.authToken` 和 Secret 中提供的 auth token、不是這些語音之一的 `twilio.callVoice`，以及既不是 `true` 也不是 `false` 的 `twilio.letProjectsChooseCallVoice`。使用 Terraform 時，在 `helm_release` 上設定相同的值，並將 auth token 設為敏感值。

使用 Docker Compose 時，在 `config.env` 中填寫以 `GLOBAL_TWILIO_` 開頭的設定，然後執行 `npm run start` 重新建立容器。

OneUptime 在啟動時讀取這些變數。如果其中有錯誤，例如 OneUptime 無法識別的電話號碼或缺少 auth token，在修正之前該帳戶不會傳送簡訊，也不會撥打電話；伺服器記錄、**Admin Dashboard > 設定 > 通話和簡訊** 和 `/admin/setup` 上的檢查清單會指出是哪個變數。如果 `GLOBAL_TWILIO_CALL_VOICE` 指定的不是 OneUptime 提供的語音，也不會阻止任何電話：在修正之前，通話使用帳戶的預設語音，上述三處也會指出它。如果 `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` 既不是 `true` 也不是 `false`，在修正之前任何專案都無法選擇語音，上述三處同樣會指出它。auth token 永遠不會顯示。若要變更帳戶，請修改這些變數並重新啟動 OneUptime：Admin Dashboard 不會變更它。

### 使用 Terraform 管理專案設定

專案設定也是 [Terraform 提供者](/docs/terraform/index) 的 `oneuptime_call_and_sms_config` 資源，同名的資料來源可以讀取它。Auth Token 是敏感值，因此計畫、記錄和輸出中從不顯示它。請透過敏感變數傳入：

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **專案預設設定。** 只有設定 `is_project_default = true`，Terraform 才會把設定設為專案預設。省略時 Terraform 會傳送 `false`，因此與在儀表板中不同，專案的第一個設定不會成為預設。每種訊息只在一個設定上設定它：如果 `used_for` 相同的兩個設定都設定了它，它們會在每次 apply 時互相奪走預設。`is_project_default_for_sms` 和 `is_project_default_for_calls` 由 OneUptime 設定，Terraform 只讀取它們。
- **電話號碼。** 每個號碼都要寫上 `+` 和國碼。數字之間可以有空格、連字號、句點或括號：OneUptime 會把 `+1 415 555 0100` 存成 `+14155550100`，而 Terraform 會將它視為您寫的號碼，因此 plan 不會顯示任何變更。
- **API 金鑰。** Terraform 使用的金鑰除了能建立和編輯設定外，還必須能讀取 Auth Token：**專案擁有者**、**專案管理員**，或自訂角色中的 **Read Call and SMS**。如果金鑰無法讀取，讀取設定會失敗，錯誤會說明誰可以讀取該權杖。
- **參照。** 狀態頁面的 `call_sms_config_id` 和來電策略的 `project_call_sms_config_id` 取設定的 `id`。

### 為通話和簡訊使用不同號碼

Twilio 號碼可以同時撥打電話和傳送簡訊，也可以只支援其中一種；在某些國家，沒有一個號碼能同時支援兩者：國內號碼可能僅支援語音，而簡訊需要手機號碼。無論是專案的設定還是整個安裝的設定，都可以在 **更多欄位** 中列出用於簡訊的號碼：

| 欄位 | 從該號碼發出的內容 |
| --- | --- |
| **Twilio 主要電話號碼** | 通話；未列出簡訊號碼時也包括簡訊 |
| **Twilio 次要電話號碼** | 傳給各號碼所在國家收件者的通話；未列出簡訊號碼時也包括簡訊 |
| **Twilio 簡訊電話號碼** | 列出後的每則簡訊：從收件者所在國家的號碼發出，沒有則從第一個號碼發出 |

如果您的號碼只能撥打電話，請保留它作為 **Twilio 主要電話號碼**，並將能傳送簡訊的號碼（例如手機號碼）填入 **Twilio 簡訊電話號碼**。設定一旦列出簡訊號碼，就不會再從其他號碼傳送簡訊，因此請列出所有應傳送簡訊的號碼。

沒有簡訊號碼的設定仍會從與通話相同的號碼傳送簡訊。**發送測試簡訊** 和 **發送測試通話** 會從同一收件者的真實簡訊或通話所用的號碼發出。如果 Twilio 以錯誤 21606 拒絕簡訊，表示該號碼無法傳送簡訊：請在 **Twilio 簡訊電話號碼** 中新增一個可以傳送簡訊的號碼。

> [!NOTE]
> 哪些號碼可以傳送簡訊、寄件者是否需要先註冊，因國家而異：在要求註冊的國家，從未註冊號碼傳送的簡訊可能會被封鎖或標記為垃圾訊息。在依賴某個號碼之前，請針對您要傳送到的每個國家查看 [Twilio 簡訊指南](https://www.twilio.com/en-us/guidelines/sms)。

### 僅用於簡訊或僅用於通話的帳戶

只用於簡訊或只用於通話的帳戶，不需要為另一項提供號碼。在 **此帳戶用於** 中選擇相應用途後，表單只會要求該選擇需要的號碼：

| 選擇 | 需要的號碼 | 從不傳送 |
| --- | --- | --- |
| **通話與簡訊** | **Twilio 主要電話號碼** | 無 |
| **僅簡訊** | **Twilio 簡訊電話號碼** | 通話 |
| **僅通話** | **Twilio 主要電話號碼** | 簡訊 |

一個專案有簡訊預設設定和通話預設設定，設定會成為其所傳送內容的預設。在設定的列選單中，**設為簡訊的專案預設** 或 **設為通話的專案預設** 會讓它成為其所傳送內容的預設，另一個預設保持不變，因此選擇了 **僅簡訊** 的設定和選擇了 **僅通話** 的設定可以同時作為預設。選擇了 **通話與簡訊** 的設定會同時負責兩者。**專案預設值** 欄顯示每個設定是哪種內容的預設，列選單中的 **不再用作專案預設** 可以取消這一點。

沒有任何預設設定傳送的內容，會像沒有設定時一樣送出：當唯一的預設設定選擇了 **僅簡訊** 時，打給專案成員的電話會透過整個安裝的設定撥出。如果沒有任何設定能傳送某則訊息，該訊息的記錄會說明專案的設定不用於此類訊息，以及誰可以變更這一點。

狀態頁只提供傳送簡訊的設定，**發送測試簡訊** 和 **發送測試通話** 也只針對設定所傳送的內容顯示。所有現有設定都和以前一樣用於 **通話與簡訊**。在 API 和 Terraform 中，這個選擇是 `usedFor` 欄位，缺少所選用途所需號碼的設定會被拒絕。

### 通話使用的語音

通話使用您的 Twilio 帳戶預設的語音：Twilio 免費的 Basic 語音，除非您在 Twilio Console 中選擇了其他語音。Twilio 表示其 Basic 語音不適合用於正式環境，因此每個帳戶都可以改用下列神經語音之一。整個安裝的帳戶在 **Admin Dashboard > 設定 > 通話和簡訊** 中的 **通話語音** 卡片裡選擇，專案的設定則在 **更多欄位** 中的 **通話語音** 裡選擇。若要透過程式碼設定整個安裝的帳戶的語音，請使用 `GLOBAL_TWILIO_CALL_VOICE`（使用 Helm 時為 `twilio.callVoice`）：請參閱 [透過環境變數設定整個安裝的帳戶](#透過環境變數設定整個安裝的帳戶)。

| 語音 | 供應商 | 聽起來 |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | 美式英文，女聲 |
| `Polly.Matthew-Neural` | Amazon Polly | 美式英文，男聲 |
| `Polly.Amy-Neural` | Amazon Polly | 英式英文，女聲 |
| `Polly.Brian-Neural` | Amazon Polly | 英式英文，男聲 |
| `Google.en-US-Neural2-F` | Google | 美式英文，女聲 |
| `Google.en-US-Neural2-J` | Google | 美式英文，男聲 |

透過該帳戶撥出的每通電話都使用這個語音：待命呼叫和對您所按按鍵的回應、留在語音信箱中的留言、驗證碼、**發送測試通話**，以及來電原則的問候語。使用這些語音時，像 `INC-42` 這樣的編號會透過 SSML 逐一拼讀，比其他語音讀出的以空格分隔的字母聽起來更自然。Twilio 會向撥打電話的帳戶收取這些語音的費用：2026 年 11 月為每 100 個字元 $0.0032，無論哪種語言，一通呼叫電話都不到 3 美分。請參閱 [Twilio 語音價格](https://www.twilio.com/en-us/voice/pricing/us)。將 **通話語音** 留空即可保留帳戶的預設語音。在 API 和 Terraform 中，語音是 `twilioCallVoice` 欄位，不在表中的語音會被拒絕。

#### 其他語言的電話

當帳戶使用上面的某個語音時，打給以其他語言使用 OneUptime 的人的待命呼叫電話會使用該語言：電話的內容以該語言撰寫，並由該語言的語音說出；帳戶的語音是女聲時用女聲，是男聲時用男聲。提示按鍵的語句、未按任何鍵時重複的詳情、對按錯鍵的回應以及對各按鍵的回應都使用該語言，按鍵仍為 1 和 2。所用語音如下，選自 Twilio 的神經語音清單，於 2026 年 11 月 27 日核對；費用與上面的語音相同：

| 語言 | 女聲 | 男聲 |
| --- | --- | --- |
| 德文 | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| 法文 | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| 西班牙文 | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| 義大利文 | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| 葡萄牙文 | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| 荷蘭文 | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| 丹麥文 | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| 挪威文 | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| 瑞典文 | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| 俄文 | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| 日文 | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| 韓文 | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| 簡體中文 | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| 繁體中文 | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| 印地文 | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| 阿拉伯文 | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| 波斯文 | 無：通話使用英文 | 無：通話使用英文 |

Amazon Polly 和 Google 都沒有波斯文語音，因此打給以波斯文使用 OneUptime 的人的電話使用英文；透過保留預設語音的帳戶撥出的每通電話也是如此，因為預設語音只會說英文。通話記錄會以電話所用的語言保留電話所說的內容。驗證電話號碼的電話也使用號碼所屬之人的語言：它會將驗證碼逐位唸出，數字之間有停頓，共唸三遍。**發送測試通話** 和 **Admin Dashboard > 設定 > 通話和簡訊** 中的測試通話也是如此，使用發送者的語言。來電原則的問候語使用其團隊所標明的撰寫語言，由該語言中與帳戶語音同類的語音說出：請參閱 [使用您的語言的訊息](/docs/on-call/incoming-call-policy#使用您的語言的訊息)。透過您自己的 [簡訊與電話閘道](/docs/self-hosted/sms-and-call-gateway)，電話會同時取得英文和對方語言（包括波斯文）的內容，並由您的閘道選擇語音。

#### 自選語音的專案

在自行託管的安裝中，主管理員可以讓每個專案自行選擇經由整個安裝的帳戶撥出的通話的語音：在 **Admin Dashboard > 設定 > 通話和簡訊** 的 **專案通話語音** 卡片中開啟 **允許專案選擇其通話語音**。之後，**專案擁有者** 或 **專案管理員** 在 **專案設定 > 通知 > 通知管道** 的 **更多設定** 中的 **通話語音** 卡片裡選擇語音，未選擇語音的專案使用安裝的語音。Twilio 會向整個安裝的帳戶收取每個專案的語音費用，因此該開關預設關閉，關閉它會讓所有專案重新使用安裝的語音。OneUptime Cloud 不提供此功能：請使用您自己的專案設定選擇語音。在 API 中，語音是專案的 `callVoice` 欄位，開關關閉時會被拒絕。若要透過程式碼設定該開關，請將 `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE`（使用 Helm 時為 `twilio.letProjectsChooseCallVoice`）設為 `true` 或 `false`：只要設定了它，該開關就會顯示為鎖定並附上變數名稱，且只能在那裡變更。

### 待命電話的語音信箱

對 Twilio 來說，語音信箱接聽的電話和有人接聽的電話一樣，都算已接聽。因此每通待命電話都會在背景透過[答錄機偵測](https://www.twilio.com/docs/voice/answering-machine-detection)詢問 Twilio 接聽的是人還是語音信箱：接起電話的人會立即聽到呼叫內容。語音信箱接聽的電話算作未接聽，和一直響鈴無人接的電話一樣，呼叫會像未接來電那樣繼續。問候語一結束，OneUptime 就會留下一段簡短留言，內容是電話所說的話。通話記錄會說明是否留下了留言，事件的 Feed 也會說明："Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio 會對其偵測的每通已接聽電話收取答錄機偵測費用，由撥打電話的帳戶支付：整個安裝的帳戶，或專案自己的設定。所有專案預設開啟此功能。要關閉它，請在 **專案設定 > 通知 > 通知管道** 的 **更多設定** 中關閉 **待命電話的語音信箱** ：語音信箱接聽的電話隨後會像以前一樣算作已接聽。 **發送測試通話** 和來電從不偵測。與通話結果一樣，它需要 Twilio 能連到你的伺服器：請參閱下一節。

## 3. 設定網路存取

只要有輸出存取即可傳送。傳送狀態更新、通話結果、按鍵確認和來電則需要 Twilio 能存取您的伺服器。

```mermaid title="輸出傳送，輸入回呼"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as 回應者的電話
    O->>T: 傳送簡訊或發起通話
    T->>P: 簡訊或語音電話
    T-->>O: 簡訊傳送狀態回呼
    P->>T: 按 1 確認
    T-->>O: 按鍵輸入回呼
```

私有部署需要 DNS 解析，以及透過 TCP 443 連到 Twilio 的輸出 HTTPS，才能送出簡訊和電話。由於 Twilio 的 API 位址是動態的，Twilio 建議允許連到 `*.twilio.com` 的輸出 HTTPS；請參閱 [Twilio IP 位址](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses)。請將其套用到 OneUptime 應用程式工作負載的輸出流量上，包括 Kubernetes NetworkPolicy 和外部防火牆。

是否需要輸入存取取決於功能：

| 功能 | Twilio 是否需要存取 OneUptime？ |
| --- | --- |
| 送出簡訊 | 否。不過傳送狀態更新需要回呼。 |
| 簡單的測試語音電話 | 否。OneUptime 在輸出 API 要求中附帶語音指令。 |
| 得知值班電話是否有人接聽 | 是。Twilio 會回報每通電話的結束方式，以及接聽的是人還是語音信箱，事件的 Feed 因此能寫出有人未接聽。沒有它，電話也會照常撥出。 |
| 按 1 確認值班警示 | 是。Twilio 把按鍵輸入送給 OneUptime。 |
| 來電原則 | 是。Twilio 要求通話指令並回報撥號結果。 |

以下是經過 OneUptime Nginx 閘道的外部路徑。預留位置因通知而異：

| 方法 | 路徑 | 用途 |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | 簡訊傳送狀態 |
| POST | `/notification/call/status-callback/:callLogId/:token` | 通話結果 |
| POST | `/notification/call/amd-callback/:callLogId/:token` | 值班電話是由人還是語音信箱接聽 |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | 按鍵確認 |
| POST | `/notification/incoming-call/voice` | 選用：來電指令 |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | 選用：來電路由結果 |
| POST | `/notification/incoming-call/ended` | 選用：來電結束 |

OneUptime 會自動產生簡訊、通話結果和確認的 URL。不要用固定的 webhook URL 取代其中的權杖。來電請依照[來電原則](/docs/on-call/incoming-call-policy)操作，連結號碼時會為該號碼設定 webhook。

Twilio 要求 [webhook URL 可被公開存取](https://www.twilio.com/docs/usage/webhooks/webhooks-overview)。請使用公開信任的 TLS 憑證，並在經過代理時保留原始的主機、通訊協定、路徑、查詢參數、本文和 `X-Twilio-Signature` 標頭。表中的每個回呼都會驗證 Twilio 簽章，簽章由傳送該簡訊或撥出該電話的 Twilio 帳戶的 Auth Token 產生，也就是專案的 Twilio 設定或整個安裝的帳戶。簡訊傳送、通話結果和語音信箱回呼還會驗證其 URL 中的權杖，按鍵確認還會驗證其查詢中已簽署的權杖：簽章表示請求來自 Twilio，權杖則說明請求與哪則簡訊或哪通電話有關。簽章不相符的回呼會以 403 遭到拒絕，不會變更任何內容。不要在共用記錄或螢幕截圖中暴露權杖。請參閱 [Twilio webhook 安全性](https://www.twilio.com/docs/usage/webhooks/webhooks-security)。

> [!IMPORTANT]
> Twilio 會對它呼叫的確切 URL 及其傳送的每個參數簽章，因此 OneUptime 會拒絕途中遭代理修改過的回呼，簡訊傳送狀態、通話結果和按鍵確認也會隨之停止更新。請確認 Twilio 與 OneUptime 之間的每個代理都原封不動地轉送路徑、查詢字串、本文和 `X-Twilio-Signature` 標頭，且不進行重新導向。OneUptime 會用 `HOST` 和 `HTTP_PROTOCOL` 產生的 URL，以及請求的 `Host`、`X-Forwarded-Host` 和 `X-Forwarded-Proto` 標頭所指明的 URL 來驗證簽章，因此只要其中一個是 Twilio 呼叫的公開 URL 即可。當它拒絕回呼時，伺服器記錄中會有一行訊息以 `Twilio callback refused` 開頭的記錄說明原因，其中不包含權杖或 Auth Token；除非關閉記錄，否則在任何記錄層級都會寫入。每種回呼每分鐘最多寫入一行這樣的記錄，並附上該種回呼被拒絕的次數，因此破壞每個回呼的代理不會灌爆記錄。

Admin Dashboard 中的 OneUptime 健康狀態會指出 Twilio 的回呼遭到拒絕或沒有送達，doctor 也會。「Twilio 回呼被拒絕」是 OneUptime 在過去一天內拒絕的每種回呼各一項的問題：按鍵、通話狀態、答錄機報告或簡訊傳送狀態。它會說明被拒絕的次數、最後一次的時間和原因（不包含權杖或 Auth Token），並在最後一次拒絕的一天後清除：之後接受的同類回呼不會清除它，因為某個專案的回呼可能仍被拒絕，而其他專案的回呼則能通過。「Twilio 回呼沒有送達此伺服器」表示過去一天內透過 Twilio 傳送的 10 則以上簡訊和電話，已等待狀態超過 30 分鐘，且在其中最新一則傳送之後沒有任何回呼送達：簡訊停留在「傳送中」，電話停留在「撥號中」。回呼再次送達後，它就會清除。兩者都是警告；當待命電話透過 Twilio 撥出時，則是需要修正的問題，因為此時按 1 確認將無法運作。遭拒絕的按鍵永遠是需要修正的問題：那是回應者在確認。遭拒絕的回呼表示有代理修改了它們，或者主機、協定或 Auth Token 在傳送與其回呼之間發生了變更，如上方的說明所述。從未送達的回呼表示 Twilio 無法連到伺服器：請依下一節所示將它公開。支援套件保存每種回呼的計數，以及仍在等待的簡訊和電話數量。

### 從私有部署發布回呼

:::steps
1. 為您的 OneUptime 主機名稱（例如 `oneuptime.example.com`）發布 DNS，指向面向網際網路的反向代理或負載平衡器。允許輸入 TCP 443，並設定具備完整憑證鏈的公開信任憑證。私有 IP、僅限內部的 DNS 或管理員的 VPN 連線都無法讓 Twilio 連通。
2. 為該閘道提供一條通往 OneUptime 私有 ingress 的網路路由，可以直連，也可以經過您自己的站對站 VPN 或私人連結。放行上游服務連接埠。Kubernetes `ClusterIP` 服務需要一個可存取的 ingress，或從閘道出發的其他路由。資料庫和其他內部服務保持私有。
3. 只發布上表中您用到的回呼路徑。透過 OneUptime 的 Nginx 閘道轉送它們，該閘道把外部的 `/notification` 前置詞對應到應用程式。按鍵確認的路由保留 `/api`。保留 HTTP 方法和要求資料；不要重新導向到其他 URL。保留公開的 `Host`，並在代理上為公開主機和 HTTPS 配置設定受信任的轉送標頭。
4. 讓這些路由免於瀏覽器 SSO、CAPTCHA 和代理登入頁面。保持 OneUptime 的回呼驗證開啟。只允許閘道和經授權的內部用戶端存取私有來源。
5. 在 Docker Compose 的 `config.env` 中設定 `HOST=oneuptime.example.com` 和 `HTTP_PROTOCOL=https`，或在 Helm values 中設定 `host: oneuptime.example.com` 和 `httpProtocol: https`。套用部署變更並等待應用程式重新啟動。這些設定只產生 URL，不會建立 DNS、憑證或防火牆規則。OneUptime 沒有單獨的 Twilio 回呼主機名稱設定。如果主機名稱變更，也要更新現有 Twilio 電話號碼的 webhook。
:::

儀表板可以繼續留在私有 ingress 上：使用分割 DNS 時，員工透過公司網路或 VPN 把同一主機名稱解析到該 ingress，而 Twilio 將其解析到閘道。兩條路徑上都要提供對該主機名稱有效的憑證。OneUptime 的[私人網路存取設定](/docs/self-hosted/private-network-access)管理送往內部服務的輸出要求；`ALLOW_PRIVATE_NETWORK_WEBHOOKS` 不會發布輸入端點。

### IP 限制與沒有輸入存取的部署

Twilio 一般 webhook 的來源位址會變化，因此不要把 SIP 或媒體 IP 範圍用作回呼的允許清單。符合資格的 Twilio 版本提供 [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy)。請確認您的版本是否符合資格以及支援哪些產品，並用 Twilio 目前公布的位址範圍設定防火牆；即使使用它，也要繼續驗證回呼。

> [!WARNING]
> 如果原則禁止輸入連線，送出簡訊和簡單的內嵌語音播放可以透過輸出 HTTPS 運作。簡訊傳送更新、通話結果、按鍵確認和來電路由在回呼無法存取時無法運作。完全斷網的安裝無法使用 Twilio。

開發時，Twilio 的 [webhook 測試指南](https://www.twilio.com/docs/usage/webhooks/webhook-testing)說明如何使用公開通道：把它轉送到只允許所需路由的代理，依上述方式設定得到的主機名稱，測試後停止通道。通道同樣會開放輸入存取。

## 4. 分別測試傳送和回呼

:::steps
1. 在公司網路和 VPN 之外，確認回呼主機名稱解析到公開閘道並提供有效的 TLS 憑證。瀏覽器發出的 GET 無法測試這些 POST 回呼。
2. 在專案的 Twilio 設定上使用 **發送測試簡訊** 和 **發送測試通話**，並在目的地電話上確認收到。兩者都需要新增 Twilio 設定的權限：**專案擁有者**、**專案管理員**，或自訂角色中的 **Create Call and SMS** 和 **Read Call and SMS**。一個人每小時可以傳送 20 次測試，包括測試呼叫。
3. 為使用者設定已驗證的簡訊或電話聯絡方式和通知規則，然後觸發一次受控的值班警示。按 1，並在 OneUptime 中確認已被確認。如果您使用來電原則，請撥打設定的號碼，並檢查其路由和通話記錄。
4. 在 OneUptime 的[通知日誌](/docs/notifications/notification-logs)和 Twilio 的訊息記錄中確認簡訊的傳送狀態。傳送被接受並不代表已送達；[Twilio 會透過回呼回報之後的狀態變化](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status)。
:::

對於整個安裝共用的帳戶，Admin Dashboard 伺服器設定頁面上的測試簡訊會最多等待 20 秒，讓 Twilio 說明簡訊的結果。它會說明簡訊已送達，或未送達及其原因：例如，當傳送號碼未註冊 A2P 10DLC（美國電信業者的要求）時，為 Twilio 錯誤 30034。如果 Twilio 在這段時間內沒有回覆，它會像以前一樣顯示 Twilio 已接受該簡訊。

Admin Dashboard 也會追蹤整個安裝共用帳戶的簡訊和電話在 Twilio 接受之後，Twilio 的回呼對它們的說法。當一小時內有五則簡訊因傳送號碼或帳戶的原因（例如 30034）而以未送達結束，或因不明原因對三個以上的號碼未送達時，它會顯示簡訊失敗。原因會附上 Twilio 的錯誤代碼及其含義：對於 30034，請在 Twilio Console 中為傳送號碼註冊 A2P 10DLC。單一關機或無法接收簡訊的手機不計在內。從該號碼傳送的簡訊送達後，簡訊就會再次顯示為正常：Twilio 持續接受簡訊並不會結束失敗狀態。如果是目的地的電信業者拒絕了它們（例如 30034），送達的簡訊必須傳到國碼相同的號碼，例如美國和加拿大的 +1：送達其他國家/地區的簡訊並不會結束失敗狀態。透過專案自己的 Twilio 設定傳送的簡訊和電話，絕不會改變 Admin Dashboard 顯示的內容。OneUptime 也會每天一次，並在設定儲存後的五分鐘內，向 Twilio 讀取整個安裝共用的帳戶，而不傳送任何內容。當 Twilio 拒絕其 Account SID 和 Auth Token（Twilio 錯誤 20003），或表示帳戶已停權或關閉時，簡訊和電話會以 Twilio 的說法顯示為失敗，直到之後的檢查或簡訊成功為止，伺服器設定頁面也會顯示上次檢查憑證的時間。

| 症狀 | 排查位置 |
| --- | --- |
| 什麼都沒有送出 | 認證資訊、號碼的功能、帳戶限制和輸出連線。 |
| Twilio 以錯誤 21606 拒絕簡訊 | 該號碼無法傳送簡訊。請在 **Twilio 簡訊電話號碼** 中新增一個可以傳送簡訊的號碼：請參閱 [為通話和簡訊使用不同號碼](#為通話和簡訊使用不同號碼)。 |
| 通話或簡訊透過專案以外的帳戶送出 | 沒有設定是它們的專案預設：**專案預設值** 欄顯示每個設定是哪種內容的預設。請參閱 [僅用於簡訊或僅用於通話的帳戶](#僅用於簡訊或僅用於通話的帳戶)。 |
| 簡訊或電話已送達，但狀態或確認沒有更新 | 回呼 URL 和公開 ingress 的記錄。Twilio 的 [HTTP 擷取失敗指南](https://www.twilio.com/docs/api/errors/11200)可以協助診斷無法存取的回呼、TLS 問題和 HTTP 錯誤。403 表示 OneUptime 拒絕了該回呼：伺服器記錄會在一行訊息以 `Twilio callback refused` 開頭的記錄中說明原因，每種回呼每分鐘最多一行。Admin Dashboard 中的 OneUptime 健康狀態會指出回呼遭到拒絕或沒有送達。 |

僅憑測試電話成功，並不能證明回呼可以存取。

### 專案的設定停止傳送時

傳給專案成員的簡訊和電話會透過專案的預設設定傳送，絕不會退回使用整個安裝共用的帳戶，因此若某個設定的 Twilio 帳戶拒絕它們（例如在其 **Auth Token** 輪換後或帳戶遭停權時），它們就會停止。OneUptime 會保存透過每個專案設定傳送之訊息的結果，並在設定停止運作時告知：

- **Twilio 設定** 表格的 **狀態** 欄會顯示 **失敗**、從何時開始，以及停止的是什麼：簡訊、電話或兩者。對於 OneUptime 認得的 Twilio 錯誤，它會說明錯誤的含義與處理方式，Twilio 自己的說法和錯誤代碼則列在 **詳細資料** 下。只有 **專案擁有者**、**專案管理員**，或自訂角色中具有 **Read Call and SMS** 的人才能看到這一欄。
- **設定健康狀況** 會將該設定列在 **呼叫無法送達** 之下，**開啟 Twilio 設定** 會開啟其表格。
- 每次開始失敗時，專案擁有者都會收到一封電子郵件。
- 說明呼叫能否透過簡訊或電話送達專案成員的面板（例如待命引導設定）會顯示無法送達，在 OneUptime Cloud 上也是如此。

對單一收件者的拒絕（例如號碼不存在，Twilio 錯誤 21211）與設定本身無關，不會改變其狀態。Twilio 要求放慢速度、Twilio 端發生錯誤，或 Twilio 完全沒有回應，只有在持續 15 分鐘後才會把它標記為失敗。透過它送出的下一則簡訊或電話（包括測試）會清除這一切，儲存其帳戶、Auth Token、號碼或用途也會。

## 5. 驗證團隊成員的電話號碼

為簡訊或電話新增電話號碼時，系統會立即傳送驗證碼，並開啟驗證對話方塊。對話方塊顯示驗證碼的傳送時間和有效期限，並會依要求傳送新的驗證碼，但每分鐘最多一次。驗證之前不需要重新傳送任何內容。

無法傳送驗證碼時，對話方塊會說明原因，而不是聲稱已經傳送：例如，在專案預設設定或上述整個安裝的設定存在之前，會提示沒有設定 Twilio 帳戶。第一個驗證碼無法傳送的號碼不會被新增，表單會顯示原因，例如 Twilio 拒絕了某個目的地國家。

為簡訊驗證過的號碼同時也為電話驗證，不需要第二個驗證碼。透過電話驗證不會驗證簡訊，因為能接聽電話的號碼（例如市話）不一定能接收簡訊。如果 Twilio 接受了一個始終沒有送達的驗證碼，專案的簡訊記錄會顯示它的傳送狀態。

傳送驗證碼的簡訊與電話一樣，使用對方使用 OneUptime 的語言，驗證碼以一般數字放在結尾。無論哪種語言，它都只佔一則簡訊：以拉丁字母書寫的簡訊使用 GSM-7 字母表傳送，因此會去掉少數重音符號，例如西班牙文的 ó；以其他文字書寫的簡訊，例如俄文或日文，則使用 Unicode 傳送。

主管理員可以讓呼叫在號碼主人驗證之前，就送達 **專案擁有者** 或 **專案管理員** 為隊友新增的簡訊或通話號碼：在 **Admin Dashboard > 設定 > 通話和簡訊** 的 **更多設定** 中的 **管理員新增號碼驗證** 卡片裡開啟 **允許在驗證前呼叫管理員新增的電話號碼**。之後新增這樣的號碼時不會傳送驗證碼，該號碼無需等待驗證即可放入此人 如何聯絡我 頁面的步驟中，並在此人驗證之前標記為未驗證：請參閱 [隊友的規則](/docs/notifications/on-call-rules#隊友的規則)。該開關預設關閉，關閉期間，呼叫只會送達主人已驗證的號碼。OneUptime Cloud 不提供此功能。

## 後續步驟

:::cards
- [來電原則](/docs/on-call/incoming-call-policy): 讓來電者透過 Twilio 號碼聯絡到您的值班工程師。
- [升級規則](/docs/on-call/escalation-rules): 決定每一級透過簡訊、電話或其他方式通知誰。
- [簡訊與電話閘道](/docs/self-hosted/sms-and-call-gateway): 透過您自己的供應商而非 Twilio 傳送簡訊與撥打電話。
- [SMTP](/docs/emails/smtp): 也透過您自己的郵件伺服器傳送電子郵件。
- [私人網路存取](/docs/self-hosted/private-network-access): 讓工作流程和 webhook 能存取內部工具。
- [通知傳遞指標](/docs/self-hosted/notification-delivery-metrics): 衡量有多少簡訊與電話抵達 Twilio 和手機。
:::
