# 更新與安全性檢查

自架的 OneUptime 每天會向 GitHub 詢問一次：是否有較新的版本發布，以及 OneUptime 發布的某則安全性公告是否影響你正在執行的版本。一旦有公告影響你的版本，系統就會請你的主管理員升級。本頁說明此檢查會傳送什麼、你會看到什麼，以及如何關閉它。

:::cards
- [檢查會傳送什麼](#檢查會傳送什麼): 三個公開的問題，不涉及你的安裝的任何資訊。
- [你會看到什麼](#你會看到什麼): 頁尾、管理員儀表板，以及每則公告一封電子郵件。
- [關閉檢查](#關閉檢查): 適用於無法存取網際網路的網路，或想改用鏡像時。
:::

## 檢查會傳送什麼

Worker 會向 GitHub 的 API（`api.github.com`）傳送這些請求，且不攜帶權杖：

| 請求 | 詢問的內容 |
| --- | --- |
| `GET /repos/OneUptime/oneuptime/releases/latest` | 最新的 OneUptime 版本是哪一個 |
| `GET /repos/OneUptime/oneuptime/releases` | 只在有較新版本發布時才詢問，且每個最新版本只詢問一次：比你執行的版本更新的版本，以及每個版本的版本資訊所列出的不相容變更 |
| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` | OneUptime 發布了哪些安全性公告、每則公告影響哪些版本，以及修正它的版本 |

這些請求中沒有任何關於你的安裝的資訊：沒有你執行的版本，沒有它的位址，也沒有任何關於你的使用者、專案或監控資料的內容。如同對待任何請求，GitHub 會看到你伺服器的公用 IP 位址，以及一個註明 OneUptime 的 `User-Agent`。某則公告是否影響你的版本，是在你的伺服器上判斷的，也不會有任何瀏覽器呼叫 GitHub。

GitHub 會從最新的版本開始列出版本，每頁 100 個，檢查會一直讀取清單，直到讀到你執行的版本為止，最多 1,000 個版本。你的版本與最新版本之間有哪些版本，以及它們的版本資訊列出了什麼，也是在你的伺服器上判斷的。

在穩定通道上（Docker Compose 為 `APP_TAG=stable`，Kubernetes 為 `updateCheck.channel: stable`），檢查每次都會改為從版本清單中找出最新版本：版本資訊註明為穩定版本的最新版本。關於各通道，請參閱[升級](/docs/installation/upgrading)。

檢查會在 worker 啟動時執行，之後每天執行一次。它最多每 12 小時向 GitHub 詢問一次；請求失敗後，最多每小時詢問一次。

## 你會看到什麼

只有主管理員會收到通知。只有他們能夠升級，而告訴其他任何人這台伺服器執行著有已知安全問題的版本，就等於指出一台尚未修補的伺服器。

- 有較新的版本時，Dashboard 和管理員儀表板的頁尾會出現 **有可用的更新**。它會開啟升級指南。
  - 當你執行的版本與較新版本之間的版本列出了不相容的變更時，該標記的工具提示會說明有幾項，版本標籤則會依版本資訊中的標題列出每一項，最新的版本排在最前面。次要版本也會帶有不相容的變更，每個標題都會說明該怎麼做。
  - 管理員儀表板中的 OneUptime 健康狀態會指出較新的版本以及那些不相容的變更。只要有不相容的變更、有公告影響你的版本、無法判斷其間有哪些版本，或較新的版本已發布超過 30 天，它就會發出警告。否則它只會記下該版本，不發出警告。
  - 在穩定通道上，較新的版本是最新的穩定版本。該標記的工具提示會說明此安裝跟隨穩定通道，無論是否有較新的版本，版本標籤也會這麼說明。
- 如果某則已發布的安全性公告影響你正在執行的版本，那裡會改為出現紅色的 **安全性更新**。
- 接著，管理員儀表板的首頁會列出每則公告：它的嚴重程度、它影響的版本、修正它的版本，以及它在 GitHub 上的連結。首頁也會說明檢查上次讀取公告的時間，以及最近一次檢查失敗的原因（如果有失敗的話）。
- 你的主管理員和管理員通知電子郵件（管理員儀表板中的 **設定** > **電子郵件**）會就每則影響你的版本的公告收到一封電子郵件，而且絕不會收到第二封。

一旦你執行的版本不受任何公告影響，這一切就會消失。如何升級，請參閱[升級](/docs/installation/upgrading)。

## 關閉檢查

在無法存取網際網路的網路中，或者你的伺服器不應連線到 GitHub 時，請關閉此檢查。這樣就不會顯示任何內容，也不會寄送任何電子郵件。

:::tabs
@tab Kubernetes
```yaml
updateCheck:
  disabled: true
```
@tab Docker Compose
```bash
DISABLE_UPDATE_CHECK=true
```
在 `config.env` 中設定它，然後執行 `npm start`。
:::

如果要改為對照你網路內部的鏡像進行檢查，請將檢查指向該鏡像。鏡像的回應必須與 GitHub 的格式一致。

| Helm 值 | Docker Compose 設定 | 預設值 |
| --- | --- | --- |
| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` |
| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` |

檢查會從最新版本的位址去掉 `/latest` 後的位址讀取版本清單。位址不是以 `/releases/latest` 結尾的鏡像沒有可讀取的清單：這時不會有任何地方指出其間的不相容變更，而 OneUptime 健康狀態會對每個較新的版本發出警告，因為它無法判斷哪些是例行更新。

在穩定通道上，檢查會在該清單中找出最新的穩定版本：沒有清單的鏡像就沒有可提供的穩定版本，管理員儀表板會說明收到的回應不是 GitHub 的。

## 無法連線到 GitHub 時

在無法存取網際網路的網路中，請求失敗是意料中的事，並不是錯誤。Worker 會以 debug 等級記錄它，保留上次讀取到的內容，並在稍後重試。管理員儀表板會顯示上次讀取公告的時間，以及最近一次檢查失敗的原因：GitHub 的速率限制、沒有通往 GitHub 的路由、逾時，或收到的不是 GitHub 的回應。

## 後續步驟

:::cards
- [升級](/docs/installation/upgrading): 升級到較新的版本，一次一個主要版本。
- [架構](/docs/self-hosted/architecture): 自架的 OneUptime 建立的每一個連線。
- [位於 VPN 或防火牆之後](/docs/self-hosted/behind-a-firewall): 從外部連到你的伺服器的內容。
:::
