# ClickHouse のディスク

ClickHouse は、サーバーのテレメトリ (ログ、メトリクス、トレース、例外、プロファイル) をすべて保持します。ディスクの一つがいっぱいになると、ClickHouse はテレメトリを保存しなくなります。OneUptime はすべての ClickHouse ディスクを五分ごとに確認し、いっぱいになる前にマスター管理者に知らせます。

:::cards
- [知らされること](#知らされること): メール、次に停止の通知。
- [いっぱいになる時期](#いっぱいになる時期): 予測と、各ディスクの過去 30 日間。
- [通知を変更する、またはオフにする](#通知を変更するまたはオフにする): ClickHouse のページにあるスイッチ一つ。
- [ClickHouse の容量を増やす](#clickhouse-の容量を増やす): ディスクを大きくするか、保持するテレメトリを減らします。
- [自動削除](#自動削除): 空きを作るために、最も古いテレメトリを削除します。
- [構成から設定する](#構成から設定する): 新しいサーバーのために、Helm の values または `config.env` で設定します。
- [ClickHouse がテレメトリを拒否するとき](#clickhouse-がテレメトリを拒否するとき): 読み取り専用のテーブルと Keeper。
- [保持期間を過ぎたテレメトリ](#保持期間を過ぎたテレメトリ): ClickHouse が削除しているはずだったものと、その空きを取り戻す方法。
:::

## 知らされること

最も使われているディスクが基準になります。クラスターでは、すべてのシャードとレプリカの中で最も使われているディスクです。使用率にかかわらず、14 日以内にいっぱいになると予測されたディスクも同様です。 [いっぱいになる時期](#いっぱいになる時期) を参照してください。

| ディスクの使用率 | 何が起きるか |
| --- | --- |
| 80% (通知のしきい値) | **OneUptime のヘルス > 容量** に、 **ClickHouseディスク** が上限に近いことが、余裕を増やす設定とともに表示されます。すべてのマスター管理者にメールが届きます。 |
| 14 日以内にいっぱいになると予測 | しきい値のときと同じです。メールには、ディスクがいっぱいになる時期が書かれています。 |
| 3 日以内にいっぱいになると予測 | すべてのマスター管理者に、クリティカルと示された二通目のメールが届きます。 |
| 90% | すべてのマスター管理者に、クリティカルと示された二通目のメールと、Admin Dashboard の **OneUptime のヘルス > 停止の通知** で選んだチャネルを通じて、プッシュと SMS による停止の通知が届きます。 |
| しきい値より 5 ポイント下 (75%) | 正常に戻ります。次にディスクがいっぱいになるときは、再び知らされます。 |
| 停止の通知の後に 85% 未満 | ディスクに再び空きができたことを、停止の通知が伝えます。 |

メールはそれぞれ一度だけ送られます。ディスクに再び空きができたことを伝える停止の通知は 5 分以内に送られ、それ以外の停止の通知は最大で一時間に一度送られます。

これは、新しいサーバーにもアップグレードしたサーバーにも、すべてのサーバーでオンです。これがオフだったリリースからアップグレードしたサーバーでは、オンになります。 [アップグレード](/docs/installation/upgrading#18-のその他の変更) を参照してください。

## いっぱいになる時期

OneUptime は、ClickHouse がすでに把握していることから、各 ClickHouse ディスクがいっぱいになる時期を予測します。直近の完全な七日間で一日分のテレメトリがディスク上でどれだけを占めるかと、一日分が保持期間によって削除されるまでどれだけ残るかです。そのため、保持期間が保つ量までまだ増えている途中のディスクは、いっぱいになるとはされません。15 日間保持されるテレメトリは、最初の日の分が削除されると、それ以上ディスクを増やしません。この予測の対象はテレメトリだけです。Docker Compose での PostgreSQL、イメージ、バックアップなど、ディスク上でほかに増えるものは、ディスクの使用率に含まれるため、80% と 90% のメールに反映されます。

- **OneUptime のヘルス > 容量** と **OneUptime のヘルス > ClickHouse** には、各ディスクの過去 30 日間が表示され、いっぱいになる時期 (「一日あたり 40 GB のペースでは、残り約 5 日でいっぱいになります」など) か、テレメトリが増えなくなる量 (「テレメトリは保持期間に達すると増えなくなります。ほかに増えるものがなければ、その時点でディスクの使用量は 500 GB 中約 480 GB です」など) が示されます。
- **OneUptime のヘルス > 容量** の **容量計画** は、ディスクに、データが落ち着く量とその半分を合わせた分の空きがあるかどうかと、それを満たすサイズを示します: Kubernetes ではそれを設定する `helm upgrade` とともに、Docker Compose ではサーバーのディスクを広げるサイズとして示します。
- 使用率にかかわらず、14 日以内にいっぱいになると予測されたディスクは、上限に近いとみなされます。すべてのマスター管理者に、いっぱいになる時期を書いたメールが届き、OneUptime のヘルスにはその日付とともに **ClickHouseディスク** の検出事項が表示されます。3 日以内になると、クリティカルと示された二通目のメールが届き、検出事項は直すべきものになります。プッシュと SMS による停止の通知は、引き続き使用率 90% で送られます。
- 新しいサーバーでは、まだ履歴が足りないと表示されます。予測には、ディスク上に三日分のテレメトリが必要です。
- 応答しないノードなど、ClickHouse のパーツを読み取れない場合、予測は代わりにディスク自体のサンプル、つまり直近二週間の日ごとの変化の中央値を使います。
- ClickHouse が削除しているはずのテレメトリを保持しているテーブルは、保持期間が適用されていないため、そのすべてを保持し続けると予測されます。 [保持期間を過ぎたテレメトリ](#保持期間を過ぎたテレメトリ) を参照してください。

OneUptime は、各ディスクと、容量のページにあるほかの各上限のサンプルを一時間に一度取り、400 日間保持します。それより古いものは Workers が削除します。

いっぱいになりそうなディスクの容量を増やすには、Kubernetes では `clickhouse.persistence.size` (Altinity オペレーターの場合は `clickhouseOperator.altinity.persistence.size`) を引き上げて、`helm upgrade` を実行します。Docker Compose では、ClickHouse が動いているサーバーのディスクを拡張します。または、保持するテレメトリを減らします。 [ClickHouse の容量を増やす](#clickhouse-の容量を増やす) を参照してください。

## 通知を変更する、またはオフにする

:::steps
### ClickHouse のページを開く
Admin Dashboard で **OneUptime のヘルス** を開き、次に **ClickHouse** を開きます。

### 容量ポリシーを編集する
**容量ポリシーを編集** を選びます。 **容量が多いときに通知** をオフにするか、 **通知のしきい値（%）** を変更して、保存します。
:::

- オフにすると、ClickHouse のディスクについて、メールも停止の通知も送られません。 **OneUptime のヘルス > 容量** には、引き続きディスクの使用率が表示されます。
- しきい値を 90% より上にすると、二通目のメールと停止の通知は、代わりにしきい値で送られます。

## ClickHouse の容量を増やす

| インストール | すること |
| --- | --- |
| Kubernetes (Helm) | `clickhouse.persistence.size` (Altinity オペレーターの場合は `clickhouseOperator.altinity.persistence.size`) を引き上げて、`helm upgrade` を実行します。ストレージクラスが許せば、チャートはボリュームをその場で拡張します。 |
| Docker Compose | Docker Compose が動いているサーバーのディスクを拡張します。ClickHouse は、そのディスク上の `clickhouse` ボリュームにデータを保持します。 |
| すべて | 保持するテレメトリを減らします。 **プロジェクト設定 > テレメトリと APM > データ保持** で保持期間を短くします。 [データ保持](/docs/telemetry/data-retention) を参照してください。 |

## 自動削除

自動削除は、ClickHouse のページでオンにしない限りオフです。

オンにすると、いずれかのディスクが削除開始のしきい値 (変更しない限り 90%) に達したとき、OneUptime はクラスター全体で最も古いテレメトリのパーティションを完全に削除し、すべてのディスクが削除の目標 (変更しない限り 80%) に戻るまで続けます。削除したテレメトリは、バックアップがない限り元に戻せません。

各回の実行は **OneUptime のヘルス > ヘルスログ** に記録され、最も使用率の高いディスクで使われていた容量のうち、テレメトリがどれだけだったかも示されます。Docker Compose で PostgreSQL、イメージ、バックアップが同じディスクにある場合のように、大半が別のデータだったときは、削除しても目標に届かないことがあります。[OneUptime のデータを専用のディスクに置く](/docs/installation/docker-compose#oneuptime-のデータを専用のディスクに置く)か、`npm run cleanup` で以前のリリースのイメージを削除してください。

## 構成から設定する

Helm または Docker Compose でインストールしたサーバーは、これらの設定を済ませた状態で起動できます。Helm チャートの `clickhouseCapacity` の values か、Docker Compose の場合は `config.env` で設定します:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm の値 | `config.env` | 取る値 |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` または `false`。`false` でない限りオン |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | 1 から 100 までの整数のパーセント。設定しない限り 80 |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` または `false`。`true` でない限りオフ |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | 1 から 100 までの整数のパーセント。設定しない限り 90 |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | 1 から 100 までの整数のパーセントで、削除開始のしきい値より低い値。設定しない限り 80 |

- 読み込まれるのは、サーバーが新しいときの一度だけです。それ以降は ClickHouse のページが設定を保持し、有効な設定を表示します。
- 後から構成で変更した値は適用されません。ページで変更してください。
- 各値は、ページと同じように検証されます。目標が削除開始のしきい値より上など、拒否される値は除外され、サーバーのログにその理由が書かれます。ほかの値はそのまま設定されます。
- OneUptime の既定値のままにするには、値を空にします。

## ClickHouse がテレメトリを拒否するとき

OneUptime がテレメトリを保持する ClickHouse のテーブルはすべてレプリケートされており、単一のサーバーでも ClickHouse Keeper がそれを調整します。単一のサーバーでは Keeper は ClickHouse の中で動き、そのログを ClickHouse のディスクに保持するため、ディスクがいっぱいになると Keeper が止まることがあります。Keeper のセッションを失ったテーブルは読み取り専用になり、ClickHouse は応答はするものの、そのテーブルへの挿入をすべて拒否します。OneUptime のヘルスの概要と `npm run doctor` がそれを伝えます:

| 検出事項 | 意味 |
| --- | --- |
| **ClickHouse が挿入を拒否** | 直近 10 分間に ClickHouse がテレメトリを拒否し、その理由を示しています: `NOT_ENOUGH_SPACE` (ディスクがいっぱい)、`TABLE_IS_READ_ONLY`、`KEEPER_EXCEPTION` または `NO_ZOOKEEPER` (Keeper)、`AUTHENTICATION_FAILED` (OneUptime の ClickHouse のパスワードを受け付けなくなった)。そのテレメトリを OneUptime が保持していて ClickHouse が受け入れ次第保存するのか、それとも保存されなかったのかも示します。 |
| **ClickHouse の読み取り専用テーブル** | ClickHouse が読み取り専用にしているテーブルを、名前で示します。 |
| **ClickHouse の Keeper** | ClickHouse が Keeper に接続できません。 |
| **ClickHouse の分散挿入** | ClickHouse がシャードのために保持していて、転送できなかったテレメトリを、そのテーブルとともに示します。 |

お使いのインストールで、以下のステートメントを `clickhouse-client` で実行し、ClickHouse のログでエラーを確認します:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

`my-oneuptime` はリリースの名前に置き換えてください。Altinity オペレーターの場合は、`kubectl get pods` で ClickHouse と Keeper の Pod を一覧表示できます。
:::

読み取り専用のテーブルを元に戻すには:

:::steps
### ClickHouse に空きを作る
ディスクがいっぱいなら、まず [ClickHouse の容量を増やします](#clickhouse-の容量を増やす)。

### Keeper を確認する
単一のサーバーでは、Keeper は ClickHouse 自身です。ClickHouse のログで Keeper のエラーを確認してください。Altinity オペレーターの場合は、`<release>-clickhouse-keeper` の Pod を確認します。

### 読み取り専用のテーブルを再起動する
`clickhouse-client` で一覧表示してから、それぞれを再起動します:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

ClickHouse が、Keeper にあるテーブルのメタデータが失われたと伝える場合は、代わりにそのテーブルで `SYSTEM RESTORE REPLICA` を実行します。
:::

シャードのために保持しているテレメトリについては、転送できなかった理由を確認します:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

`last_exception` が示すもの (停止しているシャード、読み取り専用のテーブル、いっぱいのディスクなど) を直します。そうすると ClickHouse はファイルを自動的に送ります。テーブルで `SYSTEM FLUSH DISTRIBUTED` を実行すると、すぐに送ります。

## 保持期間を過ぎたテレメトリ

ClickHouse は、保持期間を過ぎたテレメトリをバックグラウンドのマージで削除します。同じ保持期間の一日分の行は、その保持期間が終わった後の最初の午前零時にまとめて削除されます。ディスクがほぼいっぱいだとマージは実行できず、失敗したミューテーションがマージを止めることもあります。そうなるとテレメトリは残り、ディスクは保持期間の設定で想定されるより速くいっぱいになります。

ClickHouse が、少なくとも二日前に削除しているはずのテレメトリをまだ保持しているとき、OneUptime のヘルスはテーブル、そのパーティション、サイズとともにそれを伝えます。 **OneUptime のヘルス > ClickHouse** には、それが ClickHouse のディスクをどれだけ占めているかが、すべてのレプリカのコピーを数えて **保持期間超過** として表示されます。

- パーティションが数えられるのは、そのすべてが、すべてのノードで保持期間を過ぎているときだけです。どこかのシャードに保持期間内のテレメトリがまだ残っている日は数えられません。
- これは、すべてのノードで ClickHouse のパーツから読み取られます。応答しないノードがある間は、判断できないため、 **保持期間超過** にはダッシュが表示されます。

お使いのインストールで、以下のステートメントを `clickhouse-client` で実行します:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

`my-oneuptime` はリリースの名前に置き換えてください。Altinity オペレーターの場合は、`kubectl get pods` で ClickHouse と Keeper の Pod を一覧表示できます。
:::

その空きを取り戻すには:

:::steps
### ClickHouse にマージさせる
ディスクがほぼいっぱいなら、 [ClickHouse の容量を増やします](#clickhouse-の容量を増やす)。次に `clickhouse-client` で失敗したミューテーションを探し、直すか、強制終了します:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### 保持期間を適用する
OneUptime のヘルスが示す各パーティションに、古いものから順に、ClickHouse に保持期間を適用させます。最も古いものについては、お使いのデータベースとクラスターを入れたコマンドが表示されます。例:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

削除されるのは、保持期間を過ぎた行だけです。完了するまで `system.mutations` で進み具合を確認します:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### またはパーティションを削除する
すぐに空きを作るには、代わりにすべてのノードでパーティションを削除します。`max_partition_size_to_drop = 0` は、50 GB を超えるパーティションの削除を防ぐ ClickHouse の保護を、このステートメントに限って解除します:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## 次のステップ

:::cards
- [サイジング](/docs/installation/sizing): ClickHouse に必要なディスクの量。
- [データ保持](/docs/telemetry/data-retention): テレメトリが保持される期間。
:::
