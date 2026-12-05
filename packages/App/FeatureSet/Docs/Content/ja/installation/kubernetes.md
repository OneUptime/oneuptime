# Kubernetes と Helm

Helm チャートを使って、自分の Kubernetes クラスターで OneUptime を動かします。このページは OneUptime サーバー自身が配信しているため、インターネットに出られなくても開け、実行中のバージョンのチャートについて説明しています。チャートが受け付ける値はすべて、[Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime) にあるチャート自身のドキュメントに載っています。

:::cards
- [チャートをインストールする](#チャートをインストールする): 値ファイル 1 つとコマンド 2 つ。
- [データをバックアップする](#データをバックアップする): PostgreSQL と ClickHouse を、クラスターの外のストレージへ。
- [キーを保管する](#キーを保管する): これがないとバックアップを読めないもの。
- [OneUptime を外から見守る](#oneuptime-を外から見守る): 止まったときに、別の場所から気づけます。
:::

## チャートをインストールする

利用者が使うドメイン名または IP アドレスを `http://` なしで書いた `values.yaml` を作成します:

```yaml title="values.yaml"
host: oneuptime.example.com
```

次にチャートをインストールします:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**うまくいったかどうか:** `kubectl get pods` がすべての Pod を `Running` と表示し、そのアドレスで OneUptime が開けば完了です。その先は [セルフホスティングガイド](/docs/installation/self-hosting-guide) に続きます: HTTPS、管理者アカウント、そしてメール、SMS、電話。

クラスターの中から確かめるには、`helm test my-oneuptime --logs` を実行します。OneUptime に自身のどこが悪いかを尋ね、たとえば接続できないデータベースや失敗したマイグレーションなど、各問題をその直し方とともに表示します。新しいサーバーでまだ済んでいないセットアップ手順 (メールや HTTPS など) は一覧に出ますが、それでテストが失敗することはありません。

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

このスケジュールでは、PostgreSQL が毎日 03:00 にバックアップされます。CloudNativePG は古いボリュームスナップショットを削除しないため、不要になったものは自分で削除してください。

### バックアップを OneUptime に知らせる

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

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
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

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

あわせて、HTTP モニターを `https://<host>/status/health` に向けてください。**OneUptime のヘルス** に直すべきものがなければ `200` を、あれば、または OneUptime が判断できなければ `503` を返します。サインインは不要なので、伝えるのは `ok`、`degraded`、`unknown` だけです。`/status/database`、`/status/global-cache`、`/status/analytics-database` は、PostgreSQL、Valkey、ClickHouse が応答していれば `200` を返します。

## 次のステップ

:::cards
- [セルフホスティングガイド](/docs/installation/self-hosting-guide): 空のクラスターから、呼び出しを送れるサーバーまで。
- [アップグレード](/docs/installation/upgrading): アップグレードの前には必ずバックアップを取ります。
- [バックアップ](/docs/installation/backups): エンタープライズ版のスケジュールバックアップ。
:::
