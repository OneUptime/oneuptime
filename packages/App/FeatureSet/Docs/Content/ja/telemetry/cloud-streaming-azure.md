# Azure Monitor のメトリクスとログのストリーミング

接続済みの Azure サブスクリプションは、Azure Monitor のメトリクスとリソースログを OneUptime にストリーミングできます。診断設定がそれらをサブスクリプション内のイベント ハブに送り、OneUptime がイベント ハブを毎分読み取ります。ほとんどの主要メトリクスは、接続の次の読み取りを待たずに Azure Monitor が取得してから数分以内に届き、リソースログは OneUptime のログとして、それぞれ対象のリソースの下に届きます。Azure Cloud Shell でコマンドを 1 つ実行するだけで設定でき、実行し続けるものは何もありません。

:::cards
- [しくみ](#しくみ): 診断設定が各リージョンのイベント ハブに送り、OneUptime がそれを読み取ります。
- [ストリーミングを設定する](#ストリーミングを設定する): ストリーミングするものを選び、読み取りをオンにして、コマンドを 1 つ実行します。
- [届くもの](#届くもの): メトリクスは測定対象のリソースに、ログは発生元のリソースに届きます。
- [コマンドが作成するもの](#コマンドが作成するもの): コマンドがサブスクリプションに作成するすべてのリソースと権限。
- [ストリーミングを停止する](#ストリーミングを停止する): 読み取りを停止してから、コマンドが作成したものを削除します。
:::

## しくみ

```mermaid title="Azure Monitor から OneUptime へ"
flowchart TB
    metrics["プラットフォーム<br/>メトリクス"] --> settings["診断設定"]
    logs["リソースログ"] --> settings
    settings --> hubs["リージョンごとの<br/>イベント ハブ"]
    ou["OneUptime"] -->|"毎分読み取り、<br/>Kafka、ポート 9093"| hubs
```

- **リージョンごとに 1 つのイベント ハブ。** 診断設定は、リソース自身のリージョンにあるイベント ハブにしか送れません。そのためコマンドは、リソースがある各リージョンに Event Hubs 名前空間を 1 つのリソースグループの中に作成し、各リソースの診断設定をそのリージョンのイベント ハブに向けます。
- **OneUptime が読み取る。** Azure Monitor の送信先はイベント ハブ、ストレージ アカウント、Log Analytics ワークスペースだけで、お使いのアドレスには送れません。OneUptime が読み取るイベント ハブなら、お客様側で何も実行する必要がありません。OneUptime は接続自身のアプリとしてサインインし、そのアプリが読み取れるのはこれらのイベント ハブだけです。
- **読み取りはストリーミングされたメトリクスをストリームに任せる。** ストリームがあるリージョンのリソースタイプの主要メトリクスを配信している間、接続の読み取りはストリームが運ぶものを書き込まないため、データポイントが二重に数えられることはなく、[ストリームが運べないもの](#届くもの)は書き込み続けます。読み取りはリソース、その状態、その変更を引き続き見つけ、イベントが 15 分途絶えたとき、またはあるリージョンのイベントがイベント ハブで 15 分以上待っている間は、メトリクスを再び引き受けます。
- **OneUptime が読み取れない間、イベントは待つ。** OneUptime は各パーティションをどこまで読んだかを覚えているので、止まったところから再開します。コマンドが作成するイベント ハブは、イベントを 24 時間保持します。遅れているときは接続にそう表示され、何かが失われる前にプロジェクト所有者にメールが届きます。
- **どのリージョンにも順番が回る。** OneUptime は一度に最大 4 つのリージョンを読み取り、残りがある間は次の 1 分を待たずに読み続けます。イベント ハブは、名前空間のスループット ユニット 1 つにつき毎秒約 2 MB を渡します。これは受け取る量の 2 倍です。

## 始める前に

- **接続済みの Azure サブスクリプション。** まず **クラウド → 接続** で接続してください。[クラウド アカウントの接続](/docs/telemetry/cloud-accounts) を参照してください。
- **プロジェクト所有者、プロジェクト管理者、またはクラウド管理者。** 読み取りをオンにし、ストリーミングを停止できるのはこれらのユーザーだけです。
- **Azure Cloud Shell**。サブスクリプションの **Owner**、または **User Access Administrator** でもある **Contributor** としてサインインしてください。コマンドはリソースグループとロールの割り当てを作成し、診断設定を変更します。
- **Microsoft Entra ID のログには、テナントの Security Administrator**。コマンドが作成するリソースグループの **Owner** または **Contributor** でもあるユーザーが必要です。テナントのログをイベント ハブに送れるのは、このユーザーだけです。
- **セルフホストの OneUptime では Azure への経路。** OneUptime は各名前空間を `<namespace>.servicebus.windows.net` のポート 9093 で読み取り、名前空間はインターネットからの接続を受け付けます。

## ストリーミングを設定する

:::steps
### ストリーミングのダイアログを開く

**クラウド → 接続** に移動し、Azure サブスクリプションの行で **メトリクスとログをストリーミング** を選択します。

### ストリーミングするものを選ぶ

**メトリクス** は、各リソースの主要メトリクスを 1 分ごとにストリーミングします。OneUptime が各リソースをグラフにし、評価する基準のメトリクスですが、[診断設定が送れないもの](#届くもの)は除かれ、接続が引き続き読み取ります。**メトリクスとログ** は各リソース自身のログ (Azure がそのリソースについて保持するすべてのカテゴリ) を加え、**ログ** はリソースログだけをストリーミングします。

**セキュリティイベント向け** の下で **各サブスクリプションのアクティビティ ログ** をオンにすると、コマンドは各サブスクリプションの変更、Defender for Cloud のアラート、Azure Policy による拒否を最初のリージョンのイベント ハブに送ります。**Microsoft Entra ID のサインインログと監査ログ** をオンにすると、テナントの Security Administrator 向けの 2 つ目のコマンドが加わります。[セキュリティイベント](/docs/telemetry/security-events#ログからセキュリティイベントを見つける) はその両方を読み取ります。

### 読み取りをオンにする

**読み取りをオンにする** を選択します。OneUptime は毎分イベント ハブを探し、コマンドが作成するまで待ちます。

### Azure Cloud Shell でコマンドを実行する

コマンドをコピーして Azure Cloud Shell で実行し、完了するまで待ちます。イベント ハブを作成した各リージョン、そこに送るリソースの数、除外したリソースとその Azure の理由が表示されます。

### 選んだ場合は Microsoft Entra ID のコマンドを実行する

最初のコマンドが完了したら、テナントの Security Administrator が 2 つ目のコマンドを Azure Cloud Shell で実行します。このコマンドは、Microsoft Entra ID のサインイン、監査、リスクのログを最初のリージョンのイベント ハブに送る診断設定をテナントに追加し、Azure に拒否された場合は Azure が何を求めたかを表示します。

### 最初のイベントを待つ

ダイアログは数秒ごとに何が届いたかを確認します。Azure はコマンドの完了から数分以内に送信を始めます。届くと、ダイアログに何がどこから来たかが表示され、接続の行には **ストリーミング中** と表示されます。
:::

**その他の項目** には残りがあります。

| 項目 | 役割 |
| --- | --- |
| **サブスクリプション** | ストリーミング元のサブスクリプション。最初は接続が読み取るサブスクリプションです。最初のサブスクリプションにイベント ハブが置かれ、OneUptime はそこで読み取ります。最大 50 個 |
| **別の方法で設定する** | Terraform やポータルで設定するために、コマンドが使う名前 |

接続がまだサブスクリプションを読み取っていない場合、または 50 個を超えて読み取る場合は、代わりにダイアログが手順の前に **サブスクリプション** を尋ねます。

最初のサブスクリプションが、OneUptime がイベント ハブを読み取っているサブスクリプションでない場合は、ダイアログにそう表示されます。コマンドを実行する前に **そちらで読み取る** を選択してください。

## 届くもの

| 何が | どこに届くか |
| --- | --- |
| 主要メトリクス | 測定対象のクラウドリソースに、接続の読み取りが書き込むのと同じ系列で |
| リソースログ | ログエクスプローラーの、接続のテレメトリサービスの下に、サブスクリプション、リージョン、カテゴリを属性として |
| OneUptime が知っているリソースのログ | そのリソースにも。クラウドのそのページに **ログ** タブが追加されます |

ストリームが運ぶのは、接続が 1 分ごとに読み取る主要メトリクスです。残りは読み取りがスケジュールどおり書き込み続けます。コンテナー レジストリの使用ストレージのように、より粗い間隔で読み取るメトリクスと、診断設定が送れない主要メトリクスのすべてです。後者は、Azure Monitor のサポートされているメトリクスの一覧で DS Export 列がエクスポート不可としているもので、次のとおりです。

{{AZURE_STREAM_KEPT_METRICS}}

Service Bus または Event Hubs の名前空間は、メトリクスを何もストリーミングしません。読み取りはその主要メトリクスをキュー、トピック、イベント ハブごとに読み取り、名前空間自身の合計はそれらを足し合わせたものです。一方、診断設定が送るのは名前空間の合計だけで、Service Bus 名前空間の主要メトリクス 6 個のうち 4 個、Event Hubs 名前空間の 4 個のうち 2 個はまったく送りません。そのため、ストリーミングの有無にかかわらず読み取りがすべてを書き込み、メッセージが二重に数えられることはありません。

Container App の `Requests` も読み取りが担当します。読み取りは 5xx の応答を区別できるようにステータス コードのカテゴリごとに読み取りますが、診断設定が送るのはその合計だけです。

ログはリソースの ARM ID によってそのリソースの下に置かれ、`cloud.resource_id` として運ばれます。カテゴリ、操作、結果、プロパティは、`azure.category` のように属性として残ります。

`Administrative`、`Security`、`Policy` カテゴリのアクティビティ ログのレコードと、Microsoft Entra ID のサインイン、監査、リスクのレコードは、ログの本文として丸ごと届きます。リソースではなく、リソース グループ、サブスクリプション、テナントについてのレコードも同じです。[ログからセキュリティイベントを見つける](/docs/telemetry/security-events#ログからセキュリティイベントを見つける) を有効にすると、それぞれがログ パイプラインから届いたものと同じようにセキュリティイベントとして読み取られ、OneUptime にいくつの経路で届いても一度だけ保存されます。**各サブスクリプションのアクティビティ ログ** をオンにすると、コマンドは各サブスクリプションに、そのアクティビティ ログを最初のリージョンのイベント ハブに送る診断設定を追加し、Microsoft Entra ID のコマンドはテナントに同様の診断設定を追加します。

Key Vault の `AuditEvent`、ストレージ アカウントの `StorageRead`、`StorageWrite`、`StorageDelete`、Azure SQL データベースの `SQLSecurityAuditEvents` も丸ごと届き、それぞれのリソースの下に置かれます。セキュリティイベントは、そのうちセキュリティにとって重要なものを読み取ります。[Azure リソース自身の監査ログ](/docs/telemetry/security-events#azure-リソース自身の監査ログ) を参照してください。Azure SQL データベースが監査を送るのは、監査がオンになっていて、送信先として Azure Monitor を選んでいる場合だけです。

仮想マシン、スケール セット、ディスク、ネットワーク インターフェイス、仮想ネットワーク、プライベート エンドポイント、NAT ゲートウェイ、DNS ゾーン、App Service プランは独自のリソースログを送らないため、それらのページには **ログ** タブがありません。コンテナー アプリのログはその環境のログです。

ストレージ アカウントのログは、その BLOB、ファイル、キュー、テーブルの各サービスのログです。コマンドは各サービスに専用の診断設定を追加し、それらのログはアカウントの下、その **ログ** タブに置かれます。アカウントが応答するすべてのリクエストが記録されるため、利用の多いアカウントは大量のログを送ります。

## コマンドが作成するもの

リソースグループの名前は `oneuptime-stream-` に接続の ID の先頭 8 文字を付けたものです。OneUptime にリソースへのアクセス権は与えません。接続のアプリが読み取れるのはイベント ハブだけです。

| リソース | できること |
| --- | --- |
| リソースグループ `oneuptime-stream-<suffix>` (最初のサブスクリプション内) | イベント ハブを格納し、接続の ID が `oneuptime-connection` タグとして付きます |
| 各リージョンの Event Hubs 名前空間 `oneuptime-<suffix>-<region>` (Standard レベル、スループット ユニット 1) | そのリージョンの診断設定が送るものを受け取ります |
| それぞれのイベント ハブ `oneuptime` (パーティション 2) | OneUptime が読み取れるように、イベントを 24 時間保持します |
| 接続のアプリに付与する **Azure Event Hubs Data Receiver** ロール (リソースグループのみが対象) | アプリにイベント ハブの読み取りだけを許可します |
| 各リソースの診断設定 `OneUptime-<suffix>` | リソースのメトリクス、ログ、またはその両方を、そのリージョンのイベント ハブに送ります |
| ログを含める場合、ストレージ アカウントの BLOB、ファイル、キュー、テーブルの各サービスの診断設定 `OneUptime-<suffix>` | 各サービスのログを、アカウントのリージョンのイベント ハブに送ります |
| **各サブスクリプションのアクティビティ ログ** をオンにした場合、各サブスクリプションの診断設定 `OneUptime-<suffix>` | `Administrative`、`Security`、`Policy` のレコードを最初のリージョンのイベント ハブに送ります |
| Microsoft Entra ID のコマンドを実行した場合、テナントの診断設定 `OneUptime-<suffix>` | サインイン、監査、リスクのログを最初のリージョンのイベント ハブに送ります |

Front Door のようなグローバル リージョンのリソースは、最初のリージョンのイベント ハブに送ります。Azure がメトリクスだけ、またはログだけを保持するリソースは、持っているもので設定され、Azure が許す上限の 5 個の診断設定をすでに持つリソースは除外されます。Azure は各名前空間のスループット ユニットを時間単位で、診断設定が送るイベントとともに請求します。

## ストリーミングを停止する

:::steps
### 読み取りを停止する

**クラウド → 接続** のサブスクリプションの行で **ストリーミングを停止** を選択します。OneUptime は直ちにイベント ハブの読み取りを止め、接続はすべてのメトリクスを再びスケジュールどおりに読み取ります。読み取り済みのものは残ります。

### コマンドが作成したものを削除する

イベント ハブと診断設定は削除されるまで Azure に残り、Azure はその料金を請求します。ダイアログにコマンドが表示されます。各リソース、ストレージ アカウントの各サービス、各サブスクリプションの診断設定を削除してから、リソースグループを、それがどのサブスクリプションにあっても削除します。Microsoft Entra ID の診断設定も、削除する権限があれば削除し、なければ誰が削除できるかを表示します。

```bash
oneuptime_stream_stop() {
  local SUB ID TYPE SERVICE N=0
  for SUB in '11111111-aaaa-4aaa-8aaa-111111111111' '22222222-bbbb-4bbb-8bbb-222222222222'; do
    while IFS=$'\t' read -r ID TYPE; do
      if [ -z "$ID" ]; then continue; fi
      az monitor diagnostic-settings delete --name OneUptime-6f1c3a2e --resource "$ID" --output none 2> /dev/null &
      N=$((N + 1))
      if [ $((N % 4)) -eq 0 ]; then wait; fi
      if [ "${TYPE,,}" = microsoft.storage/storageaccounts ]; then
        for SERVICE in blobServices fileServices queueServices tableServices; do
          az monitor diagnostic-settings delete --name OneUptime-6f1c3a2e --resource "$ID/$SERVICE/default" --output none 2> /dev/null &
          N=$((N + 1))
          if [ $((N % 4)) -eq 0 ]; then wait; fi
        done
      fi
    done < <(az resource list --subscription "$SUB" --query "[].[id, type]" --output tsv)
    az monitor diagnostic-settings subscription delete --subscription "$SUB" --name OneUptime-6f1c3a2e --yes --output none 2> /dev/null
  done
  wait
  if az rest --method get --url "/providers/microsoft.aadiam/diagnosticSettings/OneUptime-6f1c3a2e?api-version=2017-04-01" --output none 2> /dev/null; then
    az rest --method delete --url "/providers/microsoft.aadiam/diagnosticSettings/OneUptime-6f1c3a2e?api-version=2017-04-01" --output none 2> /dev/null && echo "Deleted Microsoft Entra ID's diagnostic setting OneUptime-6f1c3a2e." || echo "Microsoft Entra ID's diagnostic setting OneUptime-6f1c3a2e is left: a Security Administrator of the tenant deletes it, under Diagnostic settings in the Microsoft Entra admin center."
  fi
  for SUB in '11111111-aaaa-4aaa-8aaa-111111111111' '22222222-bbbb-4bbb-8bbb-222222222222'; do
    if [ "$(az group exists --subscription "$SUB" --name oneuptime-stream-6f1c3a2e 2> /dev/null)" = true ]; then
      az group delete --subscription "$SUB" --name oneuptime-stream-6f1c3a2e --yes --no-wait && echo "Deleting oneuptime-stream-6f1c3a2e in $SUB."
    fi
  done
}
oneuptime_stream_stop
```
:::

ストリーミングするものを変えるには、もう一度 **メトリクスとログをストリーミング** を開き、ストリーミングするものを選んで新しいコマンドを実行します。最初の実行で作成したものが更新され、何も二重には作成されません。

## 別の方法で設定する

Terraform またはポータルで、コマンドが作成するものを次の名前で作成します。

| 設定 | 値 |
| --- | --- |
| リソースグループ | `oneuptime-stream-<suffix>`。OneUptime がイベント ハブを読み取るサブスクリプション内 |
| Event Hubs 名前空間 | `oneuptime-<suffix>-<region>`。ストリーミングするリソースがあるリージョンごとに 1 つ |
| イベント ハブ | `oneuptime`。各名前空間内、保持期間は 24 時間以上: Azure の既定値は 1 時間です |
| 診断設定 | 各リソースの `OneUptime-<suffix>`。そのリージョンのイベント ハブへ、名前空間の `RootManageSharedAccessKey` 規則で送信 |
| ロール | 接続のアプリに付与する **Azure Event Hubs Data Receiver**。リソースグループが対象 |

その後、そのサブスクリプションを **サブスクリプション** の先頭にして、読み取りをオンにします。

## トラブルシューティング

:::details ダイアログが最初のイベントを待ち続ける
コマンドが完了し、あるリージョンのイベント ハブの準備ができたと表示されたかを確認してください。`az eventhubs namespace list --resource-group oneuptime-stream-6f1c3a2e` で名前空間を一覧表示できます。診断設定が送るのは Azure Monitor が持っているものだけなので、何もしていないリソースはほとんど送りません。新しいロールが有効になるまで数分かかることがあり、それまで読み取りにはイベントが見えません。
:::

:::details 接続に ストリーム失敗 と表示される
ダイアログと行のツールチップに理由が表示されます。アプリにイベント ハブを読み取る権限がない場合は、コマンドをもう一度実行してください。アプリにロールが再び付与されます。OneUptime がイベント ハブに到達できなかった場合は、名前空間がインターネットからの接続を受け付けているか、セルフホストの OneUptime がポート 9093 に到達できるかを確認してください。
:::

:::details 接続に ストリーム遅延 または イベント消失 と表示される
**ストリーム遅延** は、あるリージョンのイベントがイベント ハブで 10 分以上待っていることを、**イベント消失** は、OneUptime が読み取る前にイベント ハブが一部のイベントを手放したことを意味します。行のツールチップにリージョン名が表示されます。読み取れない時間があっても、OneUptime はその後自動で追いつきます。遅れたままのリージョンがある場合は、アクセスの多いストレージ アカウントのログなど、ストリームするログを減らすか、名前空間のスループット ユニットを 1 つ増やして速く読み取れるようにしてください。時間に余裕を持たせるには、イベント ハブのイベント保持期間を最長 7 日まで延ばしてください。以前のコマンドが作成したイベント ハブは、イベントを 1 時間しか保持しません。

```bash
az eventhubs eventhub update --resource-group oneuptime-stream-6f1c3a2e --namespace-name oneuptime-6f1c3a2e-eastus --name oneuptime --cleanup-policy Delete --retention-time 168
```
:::

:::details コマンドがリソースを除外した
除外したリソースが、それぞれ Azure の理由とともに一覧表示されます。診断設定を持たないタイプのリソースは何も送りません。すでに 5 個の診断設定を持つリソースは、先にそのうちの 1 つを削除する必要があります。その後、コマンドをもう一度実行してください。
:::

:::details アクティビティ ログまたは Microsoft Entra ID のログが除外された
コマンドは、Azure が何を求めたかを表示します。サブスクリプションの診断設定には、サブスクリプションに対する `Microsoft.Insights/diagnosticSettings/write` が必要で、これはその Owner、Contributor、Monitoring Contributor が持っています。テナントの診断設定には、テナントの Security Administrator が必要です。どちらにも、コマンドが作成するリソースグループに対する `Microsoft.EventHub/namespaces/authorizationRules/listKeys/action` が必要で、これはその Owner と Contributor が持っています。その後、コマンドをもう一度実行してください。
:::

## 次のステップ

:::cards
- [クラウド アカウントの接続](/docs/telemetry/cloud-accounts): 接続が何を、どのくらいの頻度で読み取るか。
- [Google Cloud のログのストリーミング](/docs/telemetry/cloud-streaming-google-cloud): Google Cloud プロジェクトのログを Pub/Sub 経由でプッシュします。
- [CloudWatch のメトリクスとログのストリーミング](/docs/telemetry/cloud-streaming): AWS アカウントのものを Amazon Data Firehose で配信します。
- [ログエクスプローラー](/docs/telemetry/logs-explorer): ストリームが配信したものを検索し、絞り込みます。
:::
