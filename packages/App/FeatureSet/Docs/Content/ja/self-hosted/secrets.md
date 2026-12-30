# シークレット

セルフホストの OneUptime は、保存する認証情報を一つのキー `ENCRYPTION_SECRET` で暗号化しています。そのコピーをバックアップと一緒に保管してください。このキーなしで復元したバックアップでは、保持しているすべての認証情報が空として読み取られます。このページでは、インストールが持つすべてのシークレットについて、何を守っているか、変更すると何が壊れるか、どう変更するかを説明します。

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): 何を守っているかと、どこで設定するか。
- [OneUptime による確認の仕組み](#oneuptime-による確認の仕組み): データベース内の既知のテキストを、起動のたびに読み取ります。
- [一致しないとき](#encryption_secret-がデータベースと一致しないとき): データが書き込まれたときの値に戻します。
- [ENCRYPTION_SECRET をローテーションする](#encryption_secret-をローテーションする): Docker Compose では一つのコマンド、Kubernetes では Job です。
- [そのほかのシークレット](#そのほかのシークレット): クラスターキー、プローブと Runner のキー、データストアのパスワード、VAPID キー、Let's Encrypt のキー。
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` は、OneUptime が保存するすべての認証情報を暗号化します。サーバーの SMTP、Twilio、メールプロバイダーの設定、シングルサインオンのクライアントシークレット、モニターシークレット、ワークフローの変数、連携のトークン、そして OneUptime が Let's Encrypt から取得する証明書の秘密鍵です。また、すべてのパスワードハッシュのキーであり、API、プローブ、Runner、エージェント、取り込みの各キーを検索するためのハッシュのキーでもあります。

| インストール | 設定する場所 |
| --- | --- |
| Docker Compose | `config.env` の `ENCRYPTION_SECRET`。新しいインストールでは、`npm start` がランダムな値を設定します。 |
| Kubernetes | Helm の values の `encryptionSecret`、チャートが作る `<release>-secrets` Secret の `encryption-secret` キー、または自分の Secret を使う場合は `externalSecrets.encryptionSecret`。 |

認証情報を保存しているインストールでは、値だけを編集して変更しないでください。変更すると、そのすべてが空として読み取られます。代わりに [ローテーションしてください](#encryption_secret-をローテーションする)。

## OneUptime による確認の仕組み

データベースは、OneUptime が初めて起動したときに `ENCRYPTION_SECRET` で暗号化した既知のテキストを保持しています。起動のたびに、一回の復号でそれを読み取ります:

- **復号できた場合**: 何も伝えることはありません。
- **復号できない場合**: OneUptime は起動しないため、誤ったキーで何かが書き込まれることはありません。その理由は、`OFF` 以外のどの `LOG_LEVEL` でも一行でログに書かれ、`npm run doctor` と `diagnose.sh` も同じことを伝えます。

このチェックより前のリリースを実行していたインストールには、まだ既知のテキストがありません。その最初の起動では、代わりに保存している認証情報の一部を読み取り、そのすべてが `ENCRYPTION_SECRET` で復号できたときにだけ既知のテキストを書き込みます。復号できない場合は、Admin Dashboard の **OneUptime のヘルス** ページとログに `ENCRYPTION_SECRET` が正しいキーではないと表示されますが、OneUptime はそのまま起動します。

`npm run restore` は、何かを変更する前に同じ方法でバックアップを確認します。Enterprise Edition の復元では、別の `ENCRYPTION_SECRET` で作られたバックアップを復元する前に、チェックボックスをオンにするよう求められます。

## ENCRYPTION_SECRET がデータベースと一致しないとき

OneUptime は次のように伝えます:

> ENCRYPTION_SECRET が、このデータベースの暗号化に使われた鍵ではありません: 保存済みの認証情報は空として読み取られ、パスワードでのサインインは失敗し、API キー、プローブキー、取り込みキーが一致しません。

これは、データが書き込まれた後で `ENCRYPTION_SECRET` が変わったときに起こります。新しい `config.env` を使った新しいサーバーへの移行、別のインストールへのバックアップの復元、新しい `<release>-secrets` Secret を作った Helm の再インストール、または入力ミスです。

:::steps
### データが書き込まれたときの値を見つける

`config.env` のバックアップ、シークレットストア、またはデータを書き込んだリリースの Secret を探します:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

[スタンドアロン・クイックスタート](/docs/installation/docker-compose#スタンドアロンクイックスタートクローン不要nodejs-不要) では、`.env` で `ENCRYPTION_SECRET` を設定していた場合はその `.env` のバックアップを、そうでなければ `oneuptime-secrets.tar` を探します。これは、クイックスタートが鍵を保管する `server-secrets` ボリュームの[バックアップ](/docs/installation/docker-compose#クイックスタートをバックアップする)です。次のコマンドでバックアップから鍵を表示できます:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### ENCRYPTION_SECRET をその値に戻す

Docker Compose では、その値を `config.env` に書いて `npm start` を実行します。Kubernetes では、`encryptionSecret` (またはチャートに渡す Secret) をその値にして `helm upgrade` を実行します。`ENCRYPTION_SECRET_FILE` がファイルを指定している場合、OneUptime は代わりにそのファイルからキーを読み込み、それも起動時にだけ読み込みます。その値をそのファイル、またはファイルの取得元のシークレットストアに入れてから、OneUptime を再起動します (`npm start`、または `kubectl rollout restart deployment -n <namespace>`)。

スタンドアロン・クイックスタートでは、その値を `compose.quickstart.yml` の横にある `.env` の `ENCRYPTION_SECRET` に書き、`docker compose -f compose.quickstart.yml up -d --force-recreate app ingress` を実行します: `init-secrets` が、OneUptime の起動前にその値を `server-secrets` ボリュームに書き込みます。
:::

その値がなければ、保存された認証情報を読み戻すことはできません。それでも今あるキーで OneUptime を起動するには、`ALLOW_ENCRYPTION_SECRET_MISMATCH=true` を設定します。Docker Compose では `config.env` に、Kubernetes ではチャートの `extraEnv` に設定します:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

スタンドアロン・クイックスタートでは、`compose.quickstart.yml` の横にある `.env` に `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` を設定してから、`docker compose -f compose.quickstart.yml up -d` を実行します。

すると OneUptime は起動し、起動のたびにキーが一致しないことを伝え、それ以降に書き込むものを今あるキーで暗号化します。保存されていた認証情報をそれぞれ入力し直し、API、プローブ、取り込みのキーを新しく作成してください。`ENCRYPTION_SECRET` が正しくなったら、この設定を取り除いてください。二つのキーで書かれた値が混在すると、どちらか一方だけの場合より復旧が難しくなります。 データの書き込みに使ったキーが完全に失われた場合は、代わりに一つの意図的な手順で締めくくります。OneUptime が持っているキーを、データベースのキーにする手順です。`adopt` の入力を求め、そのキーでデータベースのキーチェックを書き込むので、OneUptime は再び起動のたびにそのキーを確認します。また、そのキーでまだ復号できない保存済みの値を、テーブル、列、行ごとに一覧表示します。それが入力し直す認証情報です。その後この設定を取り除くと、**OneUptime のヘルス** の **暗号化シークレット** の検出結果が消えます:

:::tabs
@tab Docker Compose
OneUptime をインストールしたフォルダーで、まず一覧の内容を確認してから、キーをデータベースのキーにします:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

その後 `config.env` から `ALLOW_ENCRYPTION_SECRET_MISMATCH` を取り除き、`npm start` を実行します。
@tab Kubernetes
その検出結果の **ENCRYPTION_SECRET を採用** を押します。大きなデータベースでは一覧が 20 秒で止まることがあります。app の Pod でのドライランはすべての値を一覧表示し、何も変更しません:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

その後 `extraEnv` から `ALLOW_ENCRYPTION_SECRET_MISMATCH` を取り除き、`helm upgrade` を実行します。
:::

スタンドアロン・クイックスタートでは、その検出結果の **ENCRYPTION_SECRET を採用** を押し、`compose.quickstart.yml` の横にある `.env` から `ALLOW_ENCRYPTION_SECRET_MISMATCH` を取り除いてから、`docker compose -f compose.quickstart.yml up -d` を実行します。

## ENCRYPTION_SECRET をローテーションする

`ENCRYPTION_SECRET` が `config.example.env` に含まれるプレースホルダーのままのとき、または漏えいした可能性があるときは、ローテーションしてください。ローテーションでは、新しいキーを `ENCRYPTION_SECRET`、古いキーを `ENCRYPTION_SECRET_PREVIOUS` として OneUptime を実行し、保存されているすべての値を新しいキーで暗号化し直します:

- `ENCRYPTION_SECRET_PREVIOUS` が設定されている間、OneUptime はどちらのキーで暗号化されたものも読み取り、書き込みには新しいキーだけを使います。そのため OneUptime はその間も動き続け、途中で再起動した Pod もすべてを読み取れます。
- 保存された各認証情報は、書き込んだキーで復号され、テーブルごとに小さなバッチで暗号化し直されます。プローブ、Runner、エージェント、取り込み、モニター、ワークフローのキーの検索用ハッシュはキーそのものから作り直されるため、それらのキーは引き続き使えます。
- パスワード、API キー、マスター API キー、SCIM のベアラートークン、ブロックリストのフィードのシークレットは、テキストではなくキーのハッシュとしてだけ保持されるため、暗号化し直すことはできません。`ENCRYPTION_SECRET_PREVIOUS` が設定されている間はそれぞれ引き続き使え、初めて使われたときに新しいキーでハッシュし直されます。
- サインインのトークンは `ENCRYPTION_SECRET` で署名されるため、すべてのユーザーがサインアウトされ、二要素認証のバックアップコードもすべて使えなくなります。ユーザーはもう一度サインインし、新しいバックアップコードを作ります。送信済みのパスワードリセットと確認のリンクも使えなくなります。
- 例外、セキュリティの検出、非公開のインシデントとアラートが開くエピソードは、`ENCRYPTION_SECRET` で作られたフィンガープリントでグループ化されます。ローテーションの後に届いたものは、以前のグループに加わらず、新しいグループを作ります。エンドユーザーのセッションリプレイを検索して、ローテーション前に記録されたセッションが見つかるのは、`ENCRYPTION_SECRET_PREVIOUS` が設定されている間だけです。ユーザー単位の消去リクエストは、その人のキーのどれを指定しても、ローテーションの前と後の両方のセッションを消去します。
- ローテーションの前に作ったバックアップは、古いキーでしか復元できません。古いキーをバックアップと一緒に保管してください。

ドライランは何も変更しません。暗号化された値を持つ行を数え、その一部が古いキーで復号できることを確認し、まだハッシュし直されていない API キーと SCIM トークン、そしてその後サインインしていないユーザーの数を一覧表示します。理由を問わず途中で止まったローテーションは、同じ方法でもう一度実行すれば続きから進みます。すでに暗号化し直したものは新しいキーで読み取られ、そのまま残されます。

:::tabs
@tab Docker Compose
:::steps
### ローテーションで何が起きるかを確認する

OneUptime をインストールしたフォルダーで実行します:

```bash
npm run rotate-encryption-secret
```

`ENCRYPTION_SECRET` がデータベースの暗号化に使われたキーでない場合は、何も変更せずに止まります。

### 一つのコマンドでローテーションする

```bash
npm run rotate-encryption-secret -- --apply
```

開始する前に確認を求めます。その後、`config.env` のコピーを隣に作り、`ENCRYPTION_SECRET` に新しいランダムな値を、`ENCRYPTION_SECRET_PREVIOUS` に古い値を設定して、両方を使って OneUptime を再起動し、保存されているすべての値を新しいキーで暗号化し直します。

When `ENCRYPTION_SECRET` is read from a file (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` changes nothing and prints the steps to rotate it without putting either key in `config.env`: copy the current key into a second secret file, mount it for the app, set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path, put a new key (`openssl rand -hex 32`) in the file `ENCRYPTION_SECRET_FILE` names, then run `npm run rotate-encryption-secret -- --apply` again. When the rotation has no API keys or SCIM tokens left to hash again, remove `ENCRYPTION_SECRET_PREVIOUS_FILE` from `config.env`, remove the old key file, and run `npm start`.

### config.env から古いキーを取り除く

ときどき `npm run rotate-encryption-secret` をもう一度実行します。ハッシュし直すべき API キーや SCIM トークンが一覧に残っていない、または一覧にあるものについて新しいものを作ったら、`config.env` から `ENCRYPTION_SECRET_PREVIOUS` を取り除いて `npm start` を実行します。それまでにサインインしなかったユーザーは、パスワードをリセットしてからサインインします。ローテーションが終わるまでは、OneUptime は古いキーなしでは起動しません。その場合は古いキーを戻して、ローテーションをもう一度実行してください。
:::
@tab Kubernetes
:::steps
### 古いキーを Secret に保存する

リリースが使っている値を、専用の Secret にコピーします。チャート自身の Secret を使っている場合:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

With the key in a file that `ENCRYPTION_SECRET_FILE` names (for example, mounted from a Secrets Store CSI volume), you do not need to copy the old key into a Kubernetes Secret: store the old key in a second file in the same secret store (such as `/mnt/secrets/encryption-secret-previous`) and point `encryptionSecretRotation.previousSecret.file` at it in the next step.

### 両方のキーで Pod を実行する

新しいキー (`encryptionSecret`、または `externalSecrets.encryptionSecret` が指定する Secret) を設定し、古いキーを指定して、アップグレードします:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

すべての Pod が新しいリリースを実行するまで待ちます。古いキーだけで動いている Pod が書き込んだ値は、ローテーションがもう一度探さなければなりません。

With the key in a file, which wins over `encryptionSecret`, leave `encryptionSecret` as it is: point `encryptionSecretRotation.previousSecret.file` at the mounted file holding the old key (which sets `ENCRYPTION_SECRET_PREVIOUS_FILE`, keeping the old key out of Kubernetes Secrets), upgrade, and wait for every pod to run the new release. Then put the new key in the file's secret store, and restart the pods, which read the file only as they start: `kubectl rollout restart deployment -n <namespace>`. The rotation Job mounts the same chart-wide volumes and reads both files:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### ローテーションの Job を実行する

`encryptionSecretRotation.runJob: true` でもう一度アップグレードします。`<release>-rotate-encryption-secret-<revision>` Job が、保存されているすべての値を新しいキーで暗号化し直します。そのログには何をしたかが書かれ、まだハッシュし直されていない API キーと SCIM トークンが一覧表示されます:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

失敗した場合は、もう一度アップグレードして再実行すると、続きから進みます。

### リリースから古いキーを取り除く

Job のログ、またはその後の実行のログに、ハッシュし直すべき API キーや SCIM トークンが残っていなければ、`runJob` を `false` に戻し、`encryptionSecretRotation.previousSecret` を空にしてアップグレードします。ローテーションが終わるまでは、Pod は古いキーなしでは起動しません。
:::
:::

## そのほかのシークレット

これらはどれも OneUptime が保存するものを暗号化しないため、それぞれ設定だけで変更できます。代償は以下のとおりです。

`ONEUPTIME_SECRET` や `REGISTER_PROBE_KEY` が未設定、または OneUptime のリポジトリに含まれる値のままのとき、あるいはデータストアのパスワードがそのような値のままのときは、Admin Dashboard の **OneUptime のヘルス** ページがそう伝えます。設定の名前を示し、その値は決して示しません。

### ONEUPTIME_SECRET

OneUptime 自身のサービスが互いに提示するクラスターキーです。Docker Compose では、`config.env` に新しい値を設定して `npm start` を実行すると、その値ですべてのコンテナーが再作成されます。Kubernetes では、`oneuptimeSecret` (または `externalSecrets.oneuptimeSecret`) を設定してアップグレードします。すべての Pod が新しいリリースを実行するまでは、古い Pod と新しい Pod の間の呼び出しは拒否されます。

### REGISTER_PROBE_KEY

プローブがグローバルプローブとして登録するために提示するものです。すでに登録済みのプローブは引き続き動きます。インストールの外で動かしているプローブは、それ以降は新しい値で登録するため、そちらにも設定してください。Docker Compose では `config.env` に設定して `npm start` を実行し、Kubernetes では `registerProbeKey` (または `externalSecrets.registerProbeKey`) を設定してアップグレードします。

### プローブと Runner のキー

同梱のグローバルプローブと Runner は `GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY`、`GLOBAL_RUNNER_KEY` を提示し、起動のたびにそれで登録し直します。`config.env` に新しい値を設定して `npm start` を実行すれば、監視が途切れることはありません。プロジェクトに追加したプローブや Runner には、OneUptime が作ったキーがあります。プローブのページの **プローブキーをリセット** ボタン、または Runner のページの **Runner のキーをリセット** ボタンで新しいキーが作られるので、それをプローブや Runner に渡します。`ENCRYPTION_SECRET` をローテーションしても、これらのキーはすべて引き続き使えます。

### データストアのパスワード

`DATABASE_PASSWORD` は PostgreSQL のパスワードで、PostgreSQL はデータベースを作成するときにだけそれを受け取ります。先に PostgreSQL でパスワードを変更し (`ALTER USER`)、それから同じ値を `config.env` に設定して `npm start` を実行してください。Docker Compose が動かす ClickHouse と Valkey は、起動のたびに `CLICKHOUSE_PASSWORD` と `VALKEY_PASSWORD` を受け取るため、`config.env` に新しい値を書いて `npm start` を実行するだけで十分で、ClickHouse のデータもそのまま残ります。OneUptime が動かしていないデータストアは、まずそれを管理している場所で新しいパスワードを設定し、それから OneUptime の設定または Helm の values に設定します。

### VAPID キー

`VAPID_PUBLIC_KEY` と `VAPID_PRIVATE_KEY` (チャートの `vapid` の値) は、ブラウザーのプッシュ通知に署名します。新しいペアにすると、古いペアで購読していたすべてのブラウザーに届かなくなり、ユーザーはブラウザーの通知をもう一度オンにします。両方を一緒に設定してから、`npm start` を実行するかアップグレードします。

### Let's Encrypt のアカウントキー

`LETS_ENCRYPT_ACCOUNT_KEY` (チャートの `letsEncrypt.accountKey`、または `letsEncrypt.existingSecret`) は、OneUptime がカスタムドメインの証明書を注文するときのアカウントです。空のままにすると、OneUptime がアカウントを作り、`ENCRYPTION_SECRET` で暗号化して保存します。新しいキーは新しいアカウントになります。発行済みの証明書は引き続き使え、更新は新しいアカウントで注文されます。
