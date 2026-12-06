# Kubernetes と Helm

Helm チャートを使って、自分の Kubernetes クラスターで OneUptime を動かします。このページは OneUptime サーバー自身が配信しているため、インターネットに出られなくても開け、実行中のバージョンのチャートについて説明しています。チャートが受け付ける値はすべて、[Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime) にあるチャート自身のドキュメントに載っています。

:::cards
- [チャートをインストールする](#チャートをインストールする): 値ファイル 1 つとコマンド 2 つ。
- [データをバックアップする](#データをバックアップする): PostgreSQL と ClickHouse を、クラスターの外のストレージへ。
- [キーを保管する](#キーを保管する): これがないとバックアップを読めないもの。
- [OneUptime を外から見守る](#oneuptime-を外から見守る): 止まったときに、別の場所から気づけます。
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## チャートをインストールする

利用者が使うドメイン名または IP アドレスを `http://` なしで書いた `values.yaml` を作成します:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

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

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

### Check it without bash

On a computer without bash, Windows included, the [OneUptime CLI](/docs/cli/index) checks the release with `kubectl` alone:

```bash
oneuptime doctor --kubernetes
```

It finds the release and its namespace as `diagnose.sh` does, and takes `--namespace`, `--release`, `--context`, `--logs` and `--json` as it does. It checks what goes wrong first, with the ids `diagnose.sh` gives its findings and the same exit codes: each pod and why one does not start, the nodes, the migrate Job of an upgrade, the volumes, autoscaling, what the chart found in your values, what OneUptime says is wrong with itself, and the address people open, from your computer. `diagnose.sh` also checks the databases from inside their pods, resource use and the ingress, and writes the support bundle.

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

このスケジュールでは、PostgreSQL が毎日 03:00 にバックアップされます。CloudNativePG は古いボリュームスナップショットを削除しないため、不要になったものは自分で削除してください。 [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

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

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation), on a computer whose `kubectl` reaches the cluster. It checks the pods, the databases, the volumes, the ingress and the address people open, then prints what OneUptime says is wrong with itself, each with its fix and a link to its guide:

```bash
bash diagnose.sh
```

The Admin Dashboard lists the same findings at the top of **OneUptime Health**, and [OneUptime Health](/docs/self-hosted/oneuptime-health) explains each one, with the commands that confirm and fix it. `helm test my-oneuptime --logs` asks OneUptime for them from inside the cluster, with nothing to download.

To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

### What the chart warns about

`helm install` and `helm upgrade` end with the chart's warnings about your values: incoming email that is refused, settings that no longer reach the cache, a second way in around your ingress controller, autoscaling that cannot work, and more. They scroll away in a CI log, and Argo CD and Flux never show them. The chart also renders them into the ConfigMap `<release>-chart-findings`, which the app pods mount: **OneUptime Health** lists each warning with its fix, and `diagnose.sh` prints them before anything else.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Change the value each warning names in your Helm values and run `helm upgrade`, or sync the application in Argo CD: a warning is gone once the chart renders without it. When **OneUptime Health** says it could not read them, run `helm upgrade` or sync again, so the chart writes the ConfigMap again.

### Pods are not ready

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** no node has the CPU or memory the pod asks for, or its volume claim is not bound. `kubectl describe pod` says which.
- **Running, but not ready:** as it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses. Fix what the line names in your Helm values, then run `helm upgrade`. After an upgrade, the new pods also wait for the release's migrations: see [The migrate Job failed](#the-migrate-job-failed).
- **CrashLoopBackOff:** the log of the run before the last restart says why it stopped, and `diagnose.sh` names the container, how its last run ended and the first error line of that run's log. `OOMKilled` in `kubectl describe pod` means it needs more memory: raise `resources.limits.memory` in its section of your Helm values, then run `helm upgrade`.
- **ImagePullBackOff:** the cluster cannot pull the image. Check that its nodes reach the registry.

What the app's pods wait for, in their log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### The migrate Job failed

With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. With `migrate.hook: true`, `helm upgrade` waits for the Job, and fails when it fails. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes. Read its log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Fix what the log names, then run the migrations again, as [Run the migrations again](/docs/installation/upgrading#run-the-migrations-again) shows.

### The address does not open, or its certificate is not trusted

`diagnose.sh` asks the address people open, from inside the cluster and from your computer, and says what it found. Then look at what stands in front of OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

With your own ingress controller (`ingress.enabled`), check that the Ingress has an address and that its host is your `host`. With cert-manager, `kubectl describe certificate` says why a certificate was not issued or renewed. [Turn on HTTPS](/docs/installation/self-hosting-guide#turn-on-https) covers each way.

### A volume is full

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Raise the volume's size in your Helm values, `postgresql.primary.persistence.size` or `clickhouse.persistence.size`, then run `helm upgrade`: the chart grows the claim in place when its storage class allows it. Automatic pruning, on the **ClickHouse** page of OneUptime Health, keeps ClickHouse's disk from filling.

### Background jobs do not run

The `app` pods run the background jobs, unless `worker.enabled` moves them to `my-oneuptime-worker` pods. While no pod takes a queue's jobs, paging and notifications wait:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[When no server works the queues](/docs/self-hosted/architecture#when-no-server-works-the-queues) says how to have them taken again.

### Live updates do not reach the browser

Pages update on their own through a WebSocket to `/realtime/socket`, or by long-polling where a WebSocket cannot open. The chart's gateway passes both on, and keeps each page's long-polling requests on one app pod. Behind your own ingress controller, check that:

- the Ingress points at the gateway, as it does unless you set `ingress.serviceName`;
- the controller passes the `Upgrade` and `Connection` headers on: ingress-nginx and Traefik do by default;
- the controller keeps a connection open for longer than a minute. With `ingress.className: nginx` the chart sets 300-second timeouts. For another controller, set its read and send timeouts above 60 seconds in `ingress.annotations`, then run `helm upgrade`.

The top of **OneUptime Health** tests live updates from your browser, and says what stopped them.

## 次のステップ

:::cards
- [セルフホスティングガイド](/docs/installation/self-hosting-guide): 空のクラスターから、呼び出しを送れるサーバーまで。
- [アップグレード](/docs/installation/upgrading): アップグレードの前には必ずバックアップを取ります。
- [バックアップ](/docs/installation/backups): エンタープライズ版のスケジュールバックアップ。
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
