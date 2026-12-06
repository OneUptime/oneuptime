# Kubernetes と Helm

Helm チャートを使って、自分の Kubernetes クラスターで OneUptime を動かします。このページは OneUptime サーバー自身が配信しているため、インターネットに出られなくても開け、実行中のバージョンのチャートについて説明しています。チャートが受け付ける値はすべて、[Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime) にあるチャート自身のドキュメントに載っています。

:::cards
- [チャートをインストールする](#チャートをインストールする): 値ファイル 1 つとコマンド 2 つ。
- [データをバックアップする](#データをバックアップする): PostgreSQL と ClickHouse を、クラスターの外のストレージへ。
- [キーを保管する](#キーを保管する): これがないとバックアップを読めないもの。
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

To check it from inside the cluster, run `helm test my-oneuptime --logs`. It asks OneUptime what is wrong with itself, such as a database it cannot reach or a migration that failed, and prints each problem with its fix. The setup steps a new server still has open, such as email and HTTPS, are listed and do not fail it.

### Create the admin account

The first account on a new server becomes its master admin, and only the sign-up link that holds the server's setup token can create it. The chart keeps the token in the `my-oneuptime-secrets` Secret, and `helm install` prints the command that prints the link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

To have OneUptime create the account as it starts, with no browser, put its password in a Secret and name it in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Once the server has an account, neither is used, and you can delete that Secret. To have sign-up off from the first start, so that only people invited to a project can create an account, also set `disableSignup: true`. OneUptime reads it once, while the server is new: from then on, **Let people sign up** under **Settings > Authentication** in the Admin Dashboard decides.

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

OneUptime は、OneUptime の外で作られたバックアップを確認できません。バックアップが動き始めたら、Admin Dashboard の **サーバーの設定** ページで、バックアップの項目にある **このサーバーはバックアップされています** をクリックしてください。 [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

## キーを保管する

OneUptime が暗号化したものは、暗号化に使った `encryptionSecret` でしか読めません。アップグレードで置き換えられないよう、`oneuptimeSecret` と `encryptionSecret` は `values.yaml` で自分で設定し、コピーをバックアップと一緒にクラスターの外に保管してください:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## 次のステップ

:::cards
- [セルフホスティングガイド](/docs/installation/self-hosting-guide): 空のクラスターから、呼び出しを送れるサーバーまで。
- [アップグレード](/docs/installation/upgrading): アップグレードの前には必ずバックアップを取ります。
- [バックアップ](/docs/installation/backups): エンタープライズ版のスケジュールバックアップ。
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
