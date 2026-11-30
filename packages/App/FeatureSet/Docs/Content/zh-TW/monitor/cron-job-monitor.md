# Cron 工作監控

Cron 工作監控用於監看排程工作。您告訴 OneUptime 工作應在何時執行，工作則將每次執行回報到監控的 URL。當執行遺漏、失敗或耗時過久時，OneUptime 會建立事件，並在下一次執行順利完成後將其解決。

它以[傳入請求監控](/docs/monitor/incoming-request-monitor)為基礎：使用相同的密鑰與相同的 `/heartbeat` URL，並加入排程、執行時間與失敗偵測。

## 建立 Cron 工作監控

前往**監測器**並按一下**建立監測器**。在**監測器類型**下選擇**Cron 工作**，輸入**名稱**，然後設定**排程**：一個包含五個欄位的 cron 運算式，例如 `0 2 * * *` 表示每天 02:00。監控頁面會顯示需要呼叫的 URL。

在**更多欄位**下還可以設定：

- **時區**: 解讀排程所用的時區。預設為 UTC。
- **寬限期（分鐘）**: 排程時間之後，執行在被視為遺漏之前仍可回報的時間。
- **最長執行時間（分鐘）**: 一次執行從開始 ping 到結束允許的最長時間。留空表示不限制。

## Ping URL

您的監控有三個由其密鑰組成的 URL：

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

若是自行代管，請將 `https://oneuptime.com` 替換為您的 OneUptime 執行個體 URL。傳送 **GET** 或 **POST** 請求。

- **start** 標記一次執行的開始。它是選用的，但沒有它，OneUptime 無法得知一次執行花了多久。
- **success** 標記一次順利結束的執行。對 `/heartbeat/YOUR_SECRET_KEY` 的一般請求意義相同。
- **fail** 標記一次失敗結束的執行。

在其中任何一個後面加上 `?exitCode=N`，即可回報工作的結束代碼。無論呼叫的是哪個 URL，非零結束代碼都視為失敗。您作為內容傳送的資料會儲存為該次執行的記錄，並顯示在監控的記錄中。

如果新的執行在另一次執行尚未結束時開始，則以最新的開始為準。沒有開始 ping 的成功 ping 視為時間長度未知的執行。

## 回報一次執行

包裝您的工作，讓它在執行前後各回報一次：

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

若要將工作輸出的結尾部分連同結果一起傳送：

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## 哪些情況算作失敗

- **遺漏的執行**：排程時間已超過寬限期，且工作此後沒有任何回報。監控建立之前的時間不計入。當一次執行仍在進行且設定了最長持續時間時，不會算作遺漏：卡住的執行會改為回報為執行過長。
- **失敗的執行**：最近一次執行以失敗 ping 或非零結束代碼結束。
- **執行過久**：進行中的執行或最近一次執行超過了最長執行時間。

監控每分鐘檢查一次排程，因此遺漏或超時的執行會在大約一分鐘內被發現。

## 條件

新的 Cron 工作監控預設帶有兩個條件。當下列任一檢查為真時，監控會變為**離線**並建立事件：**Cron 工作執行遺漏**、**Cron 工作執行失敗**、**Cron 工作執行過久**。當三者都為假時，監控會恢復為**在線**，事件自動解決。

您可以像編輯其他條件一樣編輯這些條件：例如，移除**Cron 工作執行過久**以忽略較慢的執行，或為工作傳送的記錄新增**JavaScript 運算式**篩選。

> [!NOTE]
> URL 中的密鑰就是憑證。任何知道它的人都可以為該監控回報執行，因此請將其視為機密。若要更換，請在監控的**設定**頁面使用**重設傳入請求密鑰**，然後更新工作。
