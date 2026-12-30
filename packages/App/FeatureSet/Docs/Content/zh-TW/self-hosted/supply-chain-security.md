# 供應鏈安全

在你安裝的內容執行之前檢查它：OneUptime 的每個版本都會簽署它的映像和 Helm chart，並公布每個映像包含的內容以及其中已知的漏洞。請在能連上網際網路的機器上檢查它們，然後再把任何東西帶進離線隔離網路。

:::cards
- [映像簽章](#驗證映像的簽章): Sigstore cosign，與 OneUptime 的發行工作流程綁定。
- [Chart 簽章](#驗證-chart-的簽章): OneUptime 的金鑰，以 `helm verify` 檢查。
- [SBOM 和來源證明](#讀取映像的-sbom-和來源證明): 每個映像包含什麼，以及它是如何建置的。
- [漏洞報告](#漏洞報告): 每個映像在發布當天已知的漏洞。
:::

## 每個版本發布的內容

| 內容 | 位置 | 如何檢查 |
| --- | --- | --- |
| Docker Hub 和 GitHub Container Registry 上每個映像（Community Edition 和 Enterprise Edition）的簽章 | 在登錄庫中每個映像的旁邊 | `cosign verify` |
| 以 OneUptime 的金鑰簽署的 Helm chart | chart 儲存庫中，與它的 `.prov` 檔案放在一起 | `helm verify` |
| 每個映像上的 SPDX SBOM 和 SLSA 來源證明 | 登錄庫中每個映像的資訊清單內 | `docker buildx imagetools inspect` |
| 每個映像和架構的 CycloneDX SBOM | [GitHub](https://github.com/OneUptime/oneuptime/releases) 上的版本發布頁面 | 閱讀它，或把它載入 Dependency-Track 之類的工具 |
| 針對每份 SBOM 的 Grype 漏洞報告，以及依嚴重程度彙總的摘要 | GitHub 上的版本發布頁面 | 閱讀它 |

## 驗證映像的簽章

每個映像都以 [cosign](https://docs.sigstore.dev/cosign/system_config/installation/) 進行無金鑰簽署：簽署憑證指明 OneUptime 的發行工作流程（由 GitHub 為它擔保），而簽章會記錄在 Sigstore 的公開透明度日誌中。沒有需要下載的金鑰。

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

它會輸出已驗證的簽章並以 `0` 結束；其他任何映像，或簽署之後被變更過的映像，都會驗證失敗。同一個指令也能檢查 `ghcr.io/oneuptime/app`、Enterprise Edition 的 `enterprise-14.0.102` 標籤以及其他所有映像。除了多平台索引之外，每個平台的映像也都有簽章，因此像 `air-gap.sh save` 那樣為單一平台儲存的映像，也能透過它的摘要驗證。

## 驗證 chart 的簽章

每個版本都以 OneUptime 的金鑰簽署 chart，該金鑰的指紋是 `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`。

:::steps
### 匯入金鑰

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

確認 `gpg --list-keys` 顯示上方的指紋。

### 驗證 chart

`air-gap.sh save` 會把 chart 和它的 `.prov` 檔案並排放在離線套件的 `chart` 資料夾中：

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

它會輸出簽署金鑰和 chart 的雜湊；如果 chart 被變更過，驗證就會失敗。
:::

## 讀取映像的 SBOM 和來源證明

每個映像都帶有在建置時寫入的 SPDX SBOM 和 SLSA 來源證明：

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

GitHub 上的每個版本也會為每個映像和架構附上一份 CycloneDX SBOM，檔名形如 `app-14.0.102-linux-amd64.cdx.json`，因此你不必連到登錄庫，就能讀取映像包含的內容。

## 漏洞報告

GitHub 上的每個版本都會為每份 CycloneDX SBOM 附上一份 Grype 報告，檔名形如 `app-14.0.102-linux-amd64.grype.json`，並附上依嚴重程度統計每個映像之發現數量的 `vulnerability-summary.md`。它們顯示的是該版本發布當天已知的情況。若要查看今天已知的情況，請用你自己的掃描器再次掃描同一份 SBOM，例如：

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

安全性修正會隨新版本發布。OneUptime 在 [GitHub](https://github.com/OneUptime/oneuptime/security/advisories) 上發布安全性公告，[更新檢查](/docs/self-hosted/update-checks)會在某則公告影響你執行的版本時通知你的主管理員。

掃描 `oneuptime/browser-runner` 映像時，也可能列出較新的 Firefox 或 Chromium 已修復的漏洞。[合成監測器](/docs/monitor/synthetic-monitor)在這些瀏覽器中執行，而瀏覽器隨 Playwright 提供：只有 Playwright 帶有較新的瀏覽器之後，OneUptime 才能提供它，這往往是在 Mozilla 或 Google 發布數週之後，屆時 OneUptime 會在下一個版本中提供。這些瀏覽器只開啟你自己的合成監測器造訪的內容。在 Kubernetes 上，沒有合成監測器的探測器可以不用這個映像：在你的 Helm values 中將 `probes.<name>.browserRunner.enabled` 設為 `false`。

## 帶進隔離網路後檢查離線套件

`air-gap.sh push` 在推送任何內容之前，都會依據離線套件的 `SHA256SUMS` 檢查其中的每個檔案，因此傳輸途中被變更的檔案會被發現。若要手動檢查：

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## 後續步驟

:::cards
- [離線（氣隙）安裝](/docs/installation/air-gapped): 把版本帶進沒有網際網路的網路。
- [強化指南](/docs/self-hosted/hardening): 為受監管的網路強化安裝。
- [NIST SP 800-53 控制項對應](/docs/self-hosted/nist-800-53): OneUptime 涵蓋哪些，以及哪些仍由你負責。
:::
