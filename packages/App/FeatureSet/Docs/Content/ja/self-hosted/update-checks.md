# アップデートとセキュリティの確認

セルフホストの OneUptime は 1 日に 1 回、新しいリリースが出ているかどうかと、OneUptime が公開したセキュリティアドバイザリが実行中のバージョンに影響するかどうかを GitHub に問い合わせます。影響するアドバイザリがある場合は、マスター管理者にアップグレードを求めます。このページでは、この確認で送信される内容、表示される内容、確認をオフにする方法を説明します。

:::cards
- [確認で送信される内容](#確認で送信される内容): Three public questions, and nothing about your installation.
- [表示される内容](#表示される内容): フッター、管理者ダッシュボード、アドバイザリごとに 1 通のメール。
- [確認をオフにする](#確認をオフにする): インターネットに接続できないネットワーク向け、またはミラーを使う場合。
:::

## 確認で送信される内容

The worker sends these requests to GitHub's API (`api.github.com`), without a token:

| リクエスト | 問い合わせる内容 |
| --- | --- |
| `GET /repos/OneUptime/oneuptime/releases/latest` | OneUptime の最新リリースはどれか |
| `GET /repos/OneUptime/oneuptime/releases` | Only while a newer release is out, and once for each latest release: the releases newer than the one you run, and the breaking changes each one's release notes list |
| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` | OneUptime が公開したセキュリティアドバイザリ、それぞれが影響するバージョン、それを修正するリリース |

これらのリクエストには、インストールに関する情報は何も含まれません。実行中のバージョンも、そのアドレスも、ユーザー、プロジェクト、監視データに関する情報も含まれません。GitHub からは、他のリクエストと同じくサーバーのパブリック IP アドレスと、OneUptime を名乗る `User-Agent` が見えます。アドバイザリが実行中のバージョンに影響するかどうかはサーバー上で判定され、ブラウザーが GitHub を呼び出すことはありません。

GitHub lists the releases newest first, 100 to a page, and the check reads the list until it reaches the version you run, at most 1,000 releases. Which releases lie between yours and the latest, and what their release notes list, is worked out on your server too.

On the stable channel, `APP_TAG=stable` with Docker Compose or `updateCheck.channel: stable` with Kubernetes, the check reads the list of releases for the latest release instead, every time: the newest release whose notes say it is a stable release. See [Upgrading](/docs/installation/upgrading) for the channels.

確認はワーカーの起動時に実行され、その後は 1 日に 1 回実行されます。GitHub に再び問い合わせるのは多くても 12 時間に 1 回で、リクエストが失敗した後は多くても 1 時間に 1 回です。

## 表示される内容

通知されるのはマスター管理者だけです。アップグレードできるのはマスター管理者であり、それ以外の人に、サーバーが既知のセキュリティ問題のあるバージョンを実行していると伝えると、パッチが適用されていないサーバーを教えることになるからです。

- 新しいリリースが出ると、Dashboard と管理者ダッシュボードのフッターに **アップデートがあります** が表示されます。クリックするとアップグレードガイドが開きます。
  - When the releases between the version you run and the newer one list breaking changes, the pill's tooltip says how many, and the edition label lists each one, newest release first, as its release notes title it. Minor releases carry breaking changes too, and each title says what to do.
  - OneUptime Health in the Admin Dashboard names the newer release and those breaking changes. It warns while there are any, while an advisory affects your version, while it cannot tell what lies in between, or once a newer release has been out for more than 30 days. Otherwise it notes the release, without a warning.
  - On the stable channel, the newer release is the newest stable release. The pill's tooltip says the installation follows the stable channel, and the edition label says so too, with or without a newer release.
- 実行中のバージョンに影響する公開済みのセキュリティアドバイザリがある場合は、代わりに赤色の **セキュリティアップデート** が表示されます。
- その場合、管理者ダッシュボードの最初のページに、各アドバイザリの重大度、影響するバージョン、修正するリリース、GitHub 上のアドバイザリへのリンクが一覧表示されます。確認が最後にアドバイザリを読み取った日時と、直近の確認が失敗した場合はその理由も表示されます。
- マスター管理者と管理者通知メール (管理者ダッシュボードの **設定** > **メール**) には、実行中のバージョンに影響するアドバイザリごとに 1 通のメールが届きます。同じアドバイザリについて 2 通目が届くことはありません。

影響するアドバイザリがないバージョンを実行すると、これらはすぐにすべて消えます。アップグレードの方法は [アップグレード](/docs/installation/upgrading) を参照してください。

## 確認をオフにする

インターネットに接続できないネットワークの場合や、サーバーから GitHub に接続させたくない場合は、確認をオフにしてください。オフにすると、何も表示されず、メールも送信されません。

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
`config.env` に設定してから、`npm start` を実行します。
:::

代わりにネットワーク内のミラーと照合するには、確認の宛先をミラーに向けます。ミラーは GitHub と同じ形式で応答する必要があります。

| Helm の値 | Docker Compose の設定 | 既定値 |
| --- | --- | --- |
| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` |
| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` |

The check reads the list of releases at the latest release's address without its `/latest`. A mirror whose address does not end in `/releases/latest` has no list to read: nothing then names the breaking changes in between, and OneUptime Health warns of each newer release, as it cannot tell which ones are routine.

On the stable channel, the check finds the newest stable release in that list: a mirror with no list has no stable release to offer, and the Admin Dashboard says the answer is not GitHub's.

## GitHub に到達できない場合

インターネットに接続できないネットワークでは、リクエストの失敗は想定どおりのことであり、エラーではありません。ワーカーはそれをデバッグレベルでログに記録し、最後に読み取った内容を保持して、後で再試行します。管理者ダッシュボードには、アドバイザリを最後に読み取った日時と、直近の確認が失敗した理由が表示されます。理由は、GitHub のレート制限、GitHub への経路がない、タイムアウト、GitHub 以外からの応答のいずれかです。

## 次のステップ

:::cards
- [アップグレード](/docs/installation/upgrading): メジャーバージョンを 1 つずつ、新しいリリースにアップグレードします。
- [アーキテクチャ](/docs/self-hosted/architecture): セルフホストの OneUptime が行うすべての接続。
- [VPN またはファイアウォールの内側](/docs/self-hosted/behind-a-firewall): 外部からサーバーに届くもの。
:::
