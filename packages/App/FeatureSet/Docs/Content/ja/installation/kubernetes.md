# Kubernetes と Helm

Helm チャートを使って、自分の Kubernetes クラスターで OneUptime を動かします。このページは OneUptime サーバー自身が配信しているため、インターネットに出られなくても開け、実行中のバージョンのチャートについて説明しています。チャートが受け付ける値はすべて、[Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime) にあるチャート自身のドキュメントに載っています。

:::cards
- [チャートをインストールする](#チャートをインストールする): 値ファイル 1 つとコマンド 2 つ。
- [データをバックアップする](#データをバックアップする): PostgreSQL と ClickHouse を、クラスターの外のストレージへ。
- [キーを保管する](#キーを保管する): これがないとバックアップを読めないもの。
- [OneUptime を外から見守る](#oneuptime-を外から見守る): 止まったときに、別の場所から気づけます。
- [トラブルシューティング](#トラブルシューティング): diagnose.sh、Pod のログ、OneUptime のヘルス、最初に確認すること。
:::

## チャートをインストールする

利用者が使うドメイン名または IP アドレスを `http://` なしで書き、動かす規模を指定した `values.yaml` を作成します:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` はすべての Pod とボリュームの大きさを決めます。`small` は各サービスの Pod を一つずつ動かし、一つのチームや試用向けです。`medium` は各サービスを二つずつ、オートスケーリング付きで動かし、本番向けです。`scale: auto` では、チャートがクラスターのノードを見て二つのうちどちらかを選びます。それぞれが保持できるテレメトリの量は [サイジング](/docs/installation/sizing) にあります。`scale` がない場合、各サービスは CPU とメモリの少ない Pod を一つ動かし、インストール時のメモに、それで足りないものが表示されます。あるいは、スクリプトにクラスターを読み取らせて `values.yaml` を書かせることもできます。[または configure.sh に書かせる](#または-configuresh-に書かせる)を参照してください。

次にチャートをインストールします:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**うまくいったかどうか:** `kubectl get pods` がすべての Pod を `Running` と表示し、そのアドレスで OneUptime が開けば完了です。その先は [セルフホスティングガイド](/docs/installation/self-hosting-guide) に続きます: HTTPS、管理者アカウント、そしてメール、SMS、電話。

クラスターの中から確かめるには、`helm test my-oneuptime --logs` を実行します。OneUptime に自身のどこが悪いかを尋ね、たとえば接続できないデータベースや失敗したマイグレーションなど、各問題をその直し方とともに表示します。新しいサーバーでまだ済んでいないセットアップ手順 (メールや HTTPS など) は一覧に出ますが、それでテストが失敗することはありません。

### または configure.sh に書かせる

`configure.sh` はクラスターを読み取り、Docker Compose インストーラーと同じ質問をして、チャート用のコメント付き `values.yaml` を書き出します:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

尋ねるのは、利用者が開くアドレス、OneUptime への到達方法（チャート自身のロードバランサー、既存の ingress コントローラー、Gateway、または各ノードのポート）、HTTPS の終端場所（Let's Encrypt の証明書を使うチャートのゲートウェイ、ingress コントローラー・Gateway・プロキシ、または終端なし）、規模、自前のデータベースの有無、そして GitOps ツールでチャートをインストールするかどうかです。各質問には、読み取ったクラスターに合った回答が既定値として示されます。

`kubectl` の現在のコンテキストにあるクラスターを `kubectl get` で読み取るだけで、クラスターには何も変更を加えません:

- ノード: どのクラウドで動いているか、`scale: auto` がどれを選ぶかを確認するため;
- `LoadBalancer` Service がアドレスを取得できるかどうか: クラウドのロードバランサー、MetalLB、または Cilium;
- ingress クラス、Gateway、cert-manager の ClusterIssuer;
- StorageClass: デフォルトがない場合はその旨を伝え、存在するものを提示します;
- 名前空間の Pod Security レベル、およびクラスターが OpenShift か GKE Autopilot か;
- KEDA または CloudNativePG がすでに動いているかどうか;
- アドレスが何に名前解決されるか。

書き出す値では、OneUptime への到達方法と TLS の終端場所をそれぞれ一語の `exposure` と `tls` で表し、各設定にコメントを付けます。`helm template` でチャートと照合したうえで、その値で OneUptime をインストールする `helm upgrade --install` コマンドを表示します。パスワードは一切尋ねず、ファイルにも書き出しません。自前のデータベースや、`helm template` でチャートをレンダリングする GitOps ツールには Secret が必要なため、初回インストール前に一度実行する `kubectl create secret` コマンドをまとめた `oneuptime-secrets.sh` を書き出します。

CI など質問なしで実行するには、`ONEUPTIME_HOST` とその他の回答を環境変数で指定します。一覧は `bash configure.sh --help` で確認できます:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

`kubectl` と `helm`、および macOS の `/bin/bash` である bash 3.2 以降が必要です。到達できるクラスターがない場合は、回答のみから値を書き出します。

### 管理者アカウントを作成する

新しいサーバーの最初のアカウントがマスター管理者になり、それを作成できるのはサーバーのセットアップトークンを含むサインアップリンクだけです。チャートはトークンを `my-oneuptime-secrets` Secret に保管し、`helm install` はリンクを表示するコマンドを表示します:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

ブラウザーを使わずに、起動時に OneUptime にアカウントを作成させるには、そのパスワードを Secret に入れ、`values.yaml` でその Secret を指定します:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

サーバーにアカウントができると、どちらも使われなくなり、その Secret は削除できます。最初の起動からサインアップをオフにして、プロジェクトに招待された人だけがアカウントを作成できるようにするには、`disableSignup: true` も設定します。OneUptime がこれを読むのはサーバーが新しいうちの 1 回だけです: その後は Admin Dashboard の **設定 > 認証** にある **サインアップを許可** で決まります。

### インストールを確認する

うまく動かないときは、`kubectl` がクラスターに届くコンピューターで `diagnose.sh` を実行します。doctor が Docker Compose をチェックするのと同じように、Helm のインストールをチェックします。すべての Pod と起動しない理由、止まっているアップグレード、PostgreSQL、ClickHouse、Valkey、OneUptime が自身について問題だとしているもの、利用者が開くアドレスとその証明書、Ingress です。読み取るだけで、最後に見つかったものを重大な順に、それぞれの直し方とともに表示します。どの OneUptime も、自身のリリースのスクリプトを配信しています:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

リリースとその namespace は自動で見つけます。見つけられないときは `--namespace` と `--release` で指定してください。OneUptime が応答しない間は、`https://oneuptime.com/install/diagnose` から最新リリースのスクリプトをダウンロードしてください。以前のリリースもチェックできます。直すべきものがあれば `1` で、チェックを実行できなかった場合は `2` で終了します。

### bash なしでチェックする

Windows を含め、bash のないコンピューターでは、 [OneUptime CLI](/docs/cli/index) が `kubectl` だけでリリースをチェックします:

```bash
oneuptime doctor --kubernetes
```

`diagnose.sh` と同じようにリリースとその namespace を見つけ、`--namespace`、`--release`、`--context`、`--logs`、`--json` も同じように受け付けます。最初にうまくいかなくなるものを、`diagnose.sh` が見つけたものに付けるのと同じ ID と、同じ終了コードでチェックします: すべての Pod と起動しない理由、ノード、アップグレードのマイグレーションの Job、ボリューム、オートスケーリング、チャートが values の中に見つけたもの、OneUptime が自身について問題だとしているもの、そしてお使いのコンピューターから見た、利用者が開くアドレスです。`diagnose.sh` はさらに、データベースを各 Pod の中から、リソースの使用量、Ingress もチェックし、サポートバンドルを書き出します。

## データをバックアップする

OneUptime はデータをクラスターの永続ボリュームに保存します。PostgreSQL にはプロジェクト、モニター、インシデント、ステータスページ、ユーザーが、ClickHouse にはログ、トレース、メトリクスが入っています。次のいずれかの方法で、両方をクラスターの外のストレージにバックアップしてください:

- **エンタープライズ版のスケジュールバックアップ。** Admin Dashboard の **設定 > バックアップ** で設定します。[バックアップ](/docs/installation/backups) を参照してください。
- **クラウドプロバイダーによる永続ボリュームのバックアップ**。たとえば PostgreSQL と ClickHouse のディスクの定期スナップショットです。
- **CloudNativePG のボリュームスナップショットバックアップ**。PostgreSQL が CloudNativePG オペレーターで動いている場合に使えます。`values.yaml` で有効にしてから、変更を適用します:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

このスケジュールでは、PostgreSQL が毎日 03:00 にバックアップされます。CloudNativePG は古いボリュームスナップショットを削除しないため、不要になったものは自分で削除してください。 [災害復旧](/docs/installation/disaster-recovery) に、それぞれの方法で失われうるデータの量と、復元のリハーサルの方法があります。

### バックアップを OneUptime に知らせる

スナップショットは、知らせない限り OneUptime からは見えません。バックアップが終わるたびに、バックアップツールにこのコマンドを実行させてください。失敗したバックアップでは、`succeeded` の代わりに `failed` を使います:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

このコマンドはクラスターのキーを持つ OneUptime の app Pod で実行され、ちょうどバックアップが終わったことを OneUptime に知らせます。`kubectl` がクラスターに届く場所ならどこでも実行できます。

このコマンドでは、`--size-bytes` でバックアップの大きさを、`--finished-at` で終わった時刻を伝えることもできます。たとえば `--finished-at 2026-12-04T03:00:00Z` です。`--finished-at` がない場合、OneUptime はコマンドを実行した時刻を使います。

すると Admin Dashboard の **サーバーの設定** ページにあるバックアップの項目に、最後のバックアップが終わった時刻が表示されます。最後のバックアップが失敗したときはそう表示し、7 日間どのバックアップも終わっていないときはバックアップを古いものとして表示します。

CloudNativePG のバックアップがオンなら、チャートが代わりに OneUptime に知らせます: 1 時間ごとに小さな CronJob が、いちばん新しいバックアップの結果を報告します。これをオフにするには、`postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` を設定します。

Velero では、Schedule にバックアップ後のフックを追加します。Velero はそのフックを、クラスターキーを持つ OneUptime の app Pod で、その Pod をバックアップした後に実行します。フックが OneUptime に伝えるのはバックアップが実行されたことで、そのすべての部分がうまくいったかどうかではありません:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

ほかのツールでは、失敗したバックアップもそう伝わるよう、バックアップを実行するスクリプトの最後にこのコマンドを置きます:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

バックアップでこのコマンドを実行できない場合は、代わりにバックアップの項目で **このサーバーはバックアップされています** をクリックすると、OneUptime はその申告を受け入れます。

## キーを保管する

OneUptime が暗号化したものは、暗号化に使った `encryptionSecret` でしか読めません。アップグレードで置き換えられないよう、`oneuptimeSecret` と `encryptionSecret` は `values.yaml` で自分で設定し、コピーをバックアップと一緒にクラスターの外に保管してください:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime を外から見守る

OneUptime は、メール、プローブ、データベースが故障するとマスター管理者に知らせますが、それは内側からの知らせです。クラスター、PostgreSQL、Valkey、worker Pod が止まると、内側の何も誰にも知らせられません。そこで、別の場所からも見守ってください: OneUptime Cloud から、2 台目の OneUptime から、あるいは任意の稼働監視サービスから。

ハートビートを送ります: OneUptime が正常なあいだ、つまり PostgreSQL、ClickHouse、Valkey が応答し、どれかのサーバーがバックグラウンドジョブを引き受けているあいだ、毎分送るリクエストです。OneUptime Cloud か別の OneUptime で、リクエストが届かないとオフラインになる [受信リクエスト モニターを作成](/docs/monitor/incoming-request-monitor#受信リクエスト-モニターを作成する) します。[ping が止まったら通知する](/docs/monitor/incoming-request-monitor#10-分間ハートビートがなければオフラインにする-デッドマンスイッチ) のとおりです。そのハートビート URL を `values.yaml` に入れ、変更を適用します:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

各リクエストは OneUptime のバージョンを送る POST で、それ以外は何も送りません。Admin Dashboard の **OneUptime のヘルス** の上部に、最後に送った時刻と URL の応答が表示されます。

モニターのプロジェクトが [すべてのリクエストでシークレットを必須にしている](/docs/monitor/incoming-request-monitor#すべてのリクエストでシークレットを必須にする) 場合や、別のサービスが Bearer トークンを求める場合は、そのシークレットも設定します。すると各リクエストがシークレットを `Authorization: Bearer` として運び、ほかのアドレスには送られません:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

シークレットがない場合や誤っている場合、そのようなプロジェクトは `401` を返し、**OneUptime のヘルス** にそのことが表示されます。

URL にはモニターのキーが含まれるため、チャートはシークレットと同じように URL も Secret に保存し、OneUptime のポッドはどちらもそこから読み取ります。代わりに自分の Secret を使うには、URL をそのキー `heartbeatUrl` に、シークレットがあればキー `heartbeatSecret` に入れます。そのうえで、その Secret の名前だけを指定します:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

あわせて、HTTP モニターを `https://<host>/status/health` に向けてください。**OneUptime のヘルス** に直すべきものがなければ `200` を、あれば、または OneUptime が判断できなければ `503` を返します。サインインは不要なので、伝えるのは `ok`、`degraded`、`unknown` だけです。`/status/database`、`/status/global-cache`、`/status/analytics-database` は、PostgreSQL、Valkey、ClickHouse が応答していれば `200` を返します。

## トラブルシューティング

まず、`kubectl` がクラスターに届くコンピューターで [`diagnose.sh`](#インストールを確認する) を実行します。Pod、データベース、ボリューム、Ingress、利用者が開くアドレスをチェックしてから、OneUptime が自身について問題だとしているものを、それぞれの直し方とガイドへのリンクとともに表示します:

```bash
bash diagnose.sh
```

Admin Dashboard の **OneUptime のヘルス** の上部にも同じ検出事項が一覧表示され、 [OneUptime のヘルス](/docs/self-hosted/oneuptime-health) では、それぞれについて、確認して直すコマンドとともに説明しています。`helm test my-oneuptime --logs` を使うと、何もダウンロードせずに、クラスターの中から OneUptime にそれらを問い合わせます。

OneUptime の各 Pod が過去一時間に記録したエラーも、Pod と時刻付きで一行ずつ見るには、`--logs` を追加します。`--since` でさらに前まで読み、`--component` で nginx のような一つのコンポーネントの Pod を読みます:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

すべてのレプリカとすべてのコンテナー（init コンテナーも含む）を読み、再起動したコンテナーでは再起動前の実行のログも読みます。そこに停止した理由があります。各コンポーネントについて、直近 10 件のエラーとその件数が表示されます。スクリプトを使わなくても、OneUptime のすべての Pod には `appname=oneuptime` ラベルが付いているため、`kubectl` で同じログを読めます:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

ラベルを指定すると、`kubectl logs` は `--tail=-1` を指定しない限り各ログの最後の 10 行だけを読み、`--ignore-errors` を指定しない限り、まだ起動中の最初の Pod で止まります。

### チャートの警告

`helm install` と `helm upgrade` の最後には、values についてのチャートの警告が表示されます。拒否される受信メール、キャッシュに届かなくなった設定、Ingress コントローラーを迂回するもう一つの入り口、機能しないオートスケーリングなどです。これらは CI のログでは流れてしまい、Argo CD や Flux では表示されません。チャートはこれらを app Pod がマウントする ConfigMap `<release>-chart-findings` にも書き出します。 **OneUptime のヘルス** は各警告を直し方とともに一覧表示し、`diagnose.sh` は何よりも先にそれらを表示します。

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

警告が示す値を Helm の values で変更して `helm upgrade` を実行するか、Argo CD でアプリケーションを同期します。チャートが警告なしでレンダリングされると、その警告は消えます。 **OneUptime のヘルス** がそれらを読み取れなかったと表示する場合は、チャートが ConfigMap をもう一度書き込むよう、`helm upgrade` または同期をもう一度実行してください。

### Pod が準備完了にならない

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** Pod が要求する CPU やメモリのあるノードがないか、ボリュームクレームがバインドされていません。どちらかは `kubectl describe pod` でわかります。
- **Running だが準備完了ではない:** app、ワーカー、テレメトリライター、取り込みの各 Pod は、起動時に PostgreSQL が応答するまで待つため、Kubernetes に再起動されません。ログに、待っている理由（データベースが拒否するパスワードなど）が示されます。その行が示すものを Helm の values で直してから、`helm upgrade` を実行します。ClickHouse や Valkey を待つ Pod はありません。どちらかが応答しないときは、Pod のログと **OneUptime Health** がそれを示します。アップグレード後は、新しい Pod がリリースのマイグレーションも待ちます。 [migrate Job が失敗した](#migrate-job-が失敗した) を参照してください。
- **CrashLoopBackOff:** 最後の再起動前の実行のログに停止した理由があり、`diagnose.sh` はコンテナー、最後の実行がどう終わったか、その実行のログの最初のエラー行を示します。`kubectl describe pod` の `OOMKilled` は、メモリが足りないことを意味します。Helm の values のそのセクションで `resources.limits.memory` を上げてから、`helm upgrade` を実行します。
- **ImagePullBackOff:** クラスターがイメージをプルできません。ノードがレジストリに届くことを確認してください。

app の Pod がログで示す待機対象:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### migrate Job が失敗した

チャートのデフォルトの `migrate.hook: false` では、`helm upgrade` はすぐに戻ります。migrate Job が新しいリリースのデータベースマイグレーションをバックグラウンドで適用し、新しい Pod は準備完了にならずにそれを待ち、その間は古い Pod が配信を続けます。`migrate.hook: true` では、`helm upgrade` は Job を待ち、Job が失敗すると失敗します。`diagnose.sh` は、Job が失敗したとき（ログの末尾とともに）や、15 分を超えて実行されているときにそう表示します。ログを読んでください:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

ログが示すものを直してから、 [マイグレーションをもう一度実行する](/docs/installation/upgrading#マイグレーションをもう一度実行する) のとおりにマイグレーションをもう一度実行します。

### アドレスが開かない、または証明書が信頼されない

`diagnose.sh` は、利用者が開くアドレスにクラスターの中と自分のコンピューターから問い合わせ、見つかったものを表示します。次に、OneUptime の前にあるものを確認します:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

独自の Ingress コントローラー（`ingress.enabled`）では、Ingress にアドレスがあり、そのホストが `host` であることを確認します。cert-manager では、`kubectl describe certificate` で証明書が発行または更新されなかった理由がわかります。それぞれの方法は [HTTPS を有効にする](/docs/installation/self-hosting-guide#https-を有効にする) で説明しています。

### ボリュームがいっぱいになった

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Helm の values でボリュームのサイズ（`postgresql.primary.persistence.size` または `clickhouse.persistence.size`）を上げてから、`helm upgrade` を実行します。ストレージクラスが許す場合、チャートはクレームをその場で拡張します。OneUptime のヘルスの **ClickHouse** ページにある自動整理で、ClickHouse のディスクがいっぱいになるのを防げます。

### バックグラウンドジョブが実行されない

`worker.enabled` でバックグラウンドジョブを `my-oneuptime-worker` Pod に移さない限り、`app` Pod がバックグラウンドジョブを実行します。どの Pod もキューのジョブを処理しない間は、呼び出しと通知は待たされます:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[どのサーバーもキューを処理しないとき](/docs/self-hosted/architecture#どのサーバーもキューを処理しないとき) に、再び処理させる方法があります。

### ライブ更新がブラウザーに届かない

ページは `/realtime/socket` への WebSocket で、または WebSocket を開けない場合はロングポーリングで、自動的に更新されます。チャートのゲートウェイはどちらも通し、各ページのロングポーリングのリクエストを同じ app Pod に送り続けます。独自の Ingress コントローラーの背後では、次を確認してください:

- `ingress.serviceName` を設定しない限りそうなるように、Ingress がゲートウェイを指していること。
- コントローラーが `Upgrade` と `Connection` ヘッダーを渡すこと。ingress-nginx と Traefik はデフォルトで渡します。
- コントローラーが接続を一分より長く開いておくこと。`ingress.className: nginx` では、チャートが 300 秒のタイムアウトを設定します。ほかのコントローラーでは、`ingress.annotations` で読み取りと送信のタイムアウトを 60 秒より長く設定してから、`helm upgrade` を実行します。

**OneUptime のヘルス** の上部で、ブラウザーからライブ更新がテストされ、何がそれを止めたかが表示されます。

## 次のステップ

:::cards
- [セルフホスティングガイド](/docs/installation/self-hosting-guide): 空のクラスターから、呼び出しを送れるサーバーまで。
- [アップグレード](/docs/installation/upgrading): アップグレードの前には必ずバックアップを取ります。
- [バックアップ](/docs/installation/backups): エンタープライズ版のスケジュールバックアップ。
- [OneUptime の移行](/docs/installation/move): Docker Compose や別のクラスターから、データとキーを持って移行します。
:::
