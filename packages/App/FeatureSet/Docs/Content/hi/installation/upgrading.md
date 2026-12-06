# अपग्रेड करना

सेल्फ़-होस्टेड OneUptime — Docker Compose, या Helm के साथ Kubernetes — को किसी नए रिलीज़ में अपग्रेड करें। नीचे दी गई प्रक्रिया का पालन करें, और आप जो संस्करण चला रहे हैं उससे लेकर जिस संस्करण पर जा रहे हैं, उनके बीच के हर मेजर संस्करण के नोट्स पढ़ें।

:::cards
- [अपग्रेड कैसे करें](#अपग्रेड-कैसे-करें): Docker Compose और Kubernetes के लिए प्रक्रिया।
- [हर संस्करण के नोट्स](#अपने-संस्करण-के-नोट्स-खोजें): हर मेजर संस्करण आपसे क्या माँगता है, एक नज़र में।
- [Community और Enterprise Edition इमेज](#community-और-enterprise-edition-इमेज): 14 से कौन-सी इमेज चलानी है।
- [OneUptime 17 → 18 से अपग्रेड करना](#oneuptime-17-18-से-अपग्रेड-करना): सबसे नया मेजर संस्करण।
:::

## अपग्रेड कैसे करें

तीन नियम अपग्रेड को सुरक्षित रखते हैं:

- **एक बार में एक मेजर संस्करण अपग्रेड करें** (उदाहरण के लिए 6 → 7 → 8)। किसी मेजर संस्करण को न छोड़ें।
- **माइनर और पैच रिलीज़ अपनी इच्छा से छोड़ें** (उदाहरण के लिए 8.1 → 8.4), बशर्ते आप उनके रिलीज़ नोट्स का पालन करें।
- **हर अपग्रेड से पहले बैकअप लें**, और [जाँच लें कि आप बैकअप को रीस्टोर कर सकते हैं](/docs/installation/disaster-recovery#rehearse-a-restore)।

```mermaid title="एक बार में एक मेजर संस्करण"
flowchart TB
    Find["अपना संस्करण<br/>पता करें"] --> Backup["अपने डेटा का<br/>बैकअप लें"]
    Backup --> Read["अगले संस्करण के<br/>नोट्स पढ़ें"]
    Read --> Upgrade["उस संस्करण में<br/>अपग्रेड करें"]
    Upgrade --> Check["नया संस्करण<br/>जाँचें"]
    Check --> Target{"लक्ष्य तक<br/>पहुँच गए?"}
    Target -->|नहीं| Backup
    Target -->|हाँ| Done["हो गया"]
```

:::steps
### अपना वर्तमान संस्करण पता करें

मास्टर एडमिन के रूप में, एडमिन डैशबोर्ड के हेडर में संस्करण लेबल खोलें: **यह इंस्टॉलेशन** वह संस्करण दिखाता है जो आप चला रहे हैं। इंस्टेंस इसे `/version` पर भी बताता है:

```bash
curl http://localhost/version
```

`http://localhost` को अपने इंस्टेंस के पते से बदलें। जवाब JSON होता है, जैसे `{"version":"14.0.22","commit":"..."}`।

### अपने डेटा का बैकअप लें

PostgreSQL का बैकअप लें, और अगर आपको ClickHouse की टेलीमेट्री चाहिए तो ClickHouse का भी। Docker Compose पर, [बैकअप और रीस्टोर](/docs/installation/docker-compose#बैकअप-और-रीस्टोर) देखें। Kubernetes पर, अपने वॉल्यूम स्नैपशॉट या चार्ट के CloudNativePG बैकअप का उपयोग करें।

### अगले मेजर संस्करण के नोट्स पढ़ें

वे [नीचे दी गई तालिका](#अपने-संस्करण-के-नोट्स-खोजें) में हैं, और अपग्रेड करने से पहले वह करें जो वे माँगते हैं: कुछ कदम, जैसे Helm मानों का नाम बदलना, पहले होने चाहिए।

Minor releases carry breaking changes too: [Breaking changes between releases](#breaking-changes-between-releases) says where OneUptime lists the ones between the release you run and the one you are moving to.

### अपग्रेड चलाएँ

:::tabs
@tab Docker Compose
```bash
git checkout release
npm run update
```
`npm run update` आपकी मौजूदा सेटिंग्स बदले बिना आपकी `config.env` में नई सेटिंग्स जोड़ता है, नई इमेज पुल करता है और OneUptime को रीस्टार्ट करता है।
@tab Kubernetes
```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
अपने रिलीज़ नाम और values फ़ाइल का उपयोग करें। नए पॉड के ट्रैफ़िक सँभालने से पहले, चार्ट डेटाबेस माइग्रेशन अपने एक अलग Job में चलाता है। `helm upgrade` ऐसे अपग्रेड को अस्वीकार करता है जो किसी मेजर संस्करण को छोड़ता है, और माइग्रेशन Job भी: हर मेजर संस्करण का नवीनतम चार्ट बारी-बारी से `--version` के साथ लें। फिर भी किसी को छोड़ना हो, तो जाँचे हुए बैकअप के साथ, उसी अपग्रेड के लिए `migrate.allowMajorSkip: true` सेट करें।
:::

### नया संस्करण जाँचें

Docker Compose पर, `npm run update` **OneUptime is up!** के साथ समाप्त होता है। Kubernetes पर, तब तक प्रतीक्षा करें जब तक हर पॉड `Running` और तैयार न हो जाए:

```bash
kubectl get pods -n <namespace>
```

फिर पहले कदम की तरह अपना संस्करण दोबारा जाँचें। अगर आप अभी अपने लक्ष्य संस्करण तक नहीं पहुँचे हैं, तो [अपने डेटा का बैकअप लें](#अपने-डेटा-का-बैकअप-लें) पर वापस जाएँ और अगला मेजर संस्करण लें।

अगर बाद में कोई पुराना संस्करण फिर से चले (रोलबैक, या `config.env` में छूटा कोई पुराना `APP_TAG`), तो **एडमिन डैशबोर्ड → OneUptime स्वास्थ्य** बताता है कि डेटाबेस को किसी नए संस्करण ने माइग्रेट किया है: पुराना संस्करण कितने माइग्रेशन नहीं जानता और, जहाँ नए संस्करण ने इसे दर्ज किया है, कौन-सा संस्करण कब से चला। अगर रिलीज़ नोट्स कहते हैं कि वह रोलबैक सुरक्षित है, तो कुछ करने की ज़रूरत नहीं है। वरना नया संस्करण फिर से चलाएँ, या अपग्रेड से पहले लिया गया बैकअप वापस लाएँ।
:::

### Run the migrations again

A new version brings your database up to date with migrations. When one fails, or they do not finish, **Admin Dashboard → OneUptime Health** says so, with the error. Fix what the error names, then run the migrations again:

:::tabs
@tab Docker Compose
The app runs the migrations as it starts. Read its log, then restart OneUptime:
```bash
npm run logs --services=app
npm stop
npm start
```
@tab Kubernetes
A Job of the chart's runs the migrations, once for each `helm upgrade`, so restarting the pods does not run them again. Read the Job's log, delete the Job, and upgrade the release again with the values and the chart version it runs:
```bash
kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1
kubectl delete job -n <namespace> -l app=<release>-migrate
helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values
```
`helm list -n <namespace>` shows the release and its chart, such as `oneuptime-18.4.0` for version `18.4.0`. Under Argo CD, delete the Job and sync. With `migrate.enabled: false` the pods run the migrations as they start: restart them instead.
:::

### Upgrade with one command

On Docker Compose, `npm run upgrade` runs the whole upgrade, a step at a time, and stops at the first step that fails, saying what it left as it was:

1. **It checks before it changes anything**: the version that runs and the one it goes to, a skipped major version, room on the disk for the new images, the breaking changes between the two versions (at a terminal, it asks whether to go on), and `npm run doctor`. Each thing `npm run doctor` says to fix stops the upgrade, named. To upgrade with what it found, run `ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade`. It also says how many database migrations the new version applies.
2. **It backs up PostgreSQL**: with the Enterprise Edition's backups set up, the app that runs takes the backup, as in [The backup taken before an upgrade](#the-backup-taken-before-an-upgrade); otherwise `npm run backup` runs. `ONEUPTIME_SKIP_BACKUP=true` leaves the backup out.
3. **It moves this folder to the new version**, as `npm run update` does, and pulls the new images, or loads them from the release bundle `ONEUPTIME_UPDATE_BUNDLE` names.
4. **It applies the new version's migrations** in a container of their own, while the version that runs still serves, status pages too.
5. **It starts the new version.** The app restarts first, with no migration left to run. Until it answers, the ingress serves status pages from its cache. Then `npm start` checks what started.
6. **It runs `npm run doctor` again**, says what came and what went since the upgrade, and how to go back (`npm run rollback`) when something to fix came with the new version.

```bash
npm run upgrade
```

`npm run update`, and `docker compose pull` followed by `npm start`, still work. With them the app applies the migrations as it starts, and status pages do not answer until it has.

### The upgrade report

Each upgrade leaves a report in **Admin Dashboard → OneUptime Health → Health log**, whichever way it ran, 15 minutes after the new version started. It gives the version it came from and the one it went to, and how long it took: from the backup taken before it, or the start of its migrations, to the new version starting. It lists the database migrations the new version applied, and the findings of OneUptime Health that came or went since the upgrade. Master admins get it by email too. Going back to an older version leaves a report as well.

### अपने संस्करण के नोट्स खोजें

| अपग्रेड | आपको क्या करना होगा |
| --- | --- |
| [17 → 18](#oneuptime-17-18-से-अपग्रेड-करना) | जो प्रोब आपके नेटवर्क के अंदर के ऐप के सिंथेटिक मॉनिटर चलाता है, उसे निजी पतों तक पहुँचने दें। जो OpenID Connect प्रदाता पतों को सत्यापित नहीं बताता, उसे बदलें। रनबुक, कोड रिपॉजिटरी, Runner या प्रोजेक्ट के सीक्रेट लिखने वाली API कुंजियों, Terraform कॉन्फ़िगरेशन और वर्कफ़्लो को वे अनुमतियाँ दें जो अब इसके लिए चाहिए। |
| [16 → 17](#oneuptime-16-17-से-अपग्रेड-करना) | API स्क्रिप्ट में किसी पंक्ति को उसका `order` लिखकर नहीं, बल्कि उसे खिसकाने के अनुरोध से खिसकाएँ, और सूची के बीच में पंक्ति जोड़ने के लिए उसे बनाएँ, फिर खिसकाएँ। Terraform और OpenTofu में कोई बदलाव नहीं चाहिए। |
| [15 → 16](#oneuptime-15-16-से-अपग्रेड-करना) | सर्वर के साथ Terraform प्रदाता भी अपग्रेड करें, और जो SCIM bearer टोकन, वेबहुक पते और SNMP क्रेडेंशियल 16 अब नहीं देता, उन्हें API से पढ़ने के अनुरोधों से हटाएँ। अपने Runner अपडेट करें। 15 के हर सर्वर को जल्द बदलें, और पुराने रिलीज़ पर वापस सिर्फ़ एक दिन के भीतर जाएँ। |
| [14 → 15](#oneuptime-14-15-से-अपग्रेड-करना) | अगर आप मास्टर API कुंजी एडमिन डैशबोर्ड से पढ़ते हैं, तो पहले उसे कॉपी करें। सर्वर के साथ Terraform प्रदाता भी अपग्रेड करें, और जो क्रेडेंशियल 15 अब नहीं देता, उन्हें API से पढ़ने के अनुरोधों से हटाएँ। प्रॉक्सी के पीछे, उसे अपने पहचान प्रदाता, कैलेंडर, MCP सर्वर और बैकअप स्टोरेज तक पहुँचने दें। जिन आने वाले अनुरोध मॉनिटर को सादा टेक्स्ट मिलता है, उन्हें जाँचें। 14 के हर सर्वर को जल्द बदलें। |
| [13 → 14](#oneuptime-13-14-से-अपग्रेड-करना) | एक संस्करण चुनें। `IS_ENTERPRISE_EDITION=true` सेट करने वाले Docker Compose इंस्टॉल `APP_TAG=enterprise-release` पर जाते हैं। Enterprise Edition पर लाइसेंस सक्रिय करें। IPv6 Ping, Port और SSL मॉनिटर दोबारा सहेजें। AI कोड सुधार ग्लोबल Runner पर चले जाते हैं: उसे चालू रखें, और Helm पर `runner.keda` को `globalRunner.keda` में ले जाएँ। |
| [12 → 13](#oneuptime-12-13-से-अपग्रेड-करना) | आमतौर पर कुछ नहीं: Redis की जगह Valkey आता है, और पुराने सेटिंग नाम काम करते रहते हैं। Docker Compose हाथ से चला रहे हैं? `--remove-orphans` जोड़ें। अपना कैश इस्तेमाल कर रहे हैं? [अगर आप अपना कैश चलाते हैं](#अगर-आप-अपना-कैश-चलाते-हैं) पढ़ें। |
| [11 → 12](#oneuptime-11-12-से-अपग्रेड-करना) | Runbook Agent को Runner के रूप में दोबारा डिप्लॉय करें। Docker Compose पर `ONEUPTIME_RUNNER_KEY` सेट करें। Helm पर `aiAgent:` का नाम बदलकर `runner:` करें। वे Runner अनुमतियाँ फिर से दें जो API कुंजियों के पास सीधे थीं। |
| [10 → 11](#oneuptime-10-11-से-अपग्रेड-करना) | SCIM और टीम अनुपालन सेटिंग्स के लिए Enterprise Edition चाहिए। अपना टेलीमेट्री इतिहास रखने के लिए, अपग्रेड से पहले पुरानी ClickHouse तालिकाओं का नाम बदलें। |
| [9 → 10](#oneuptime-9-10-से-अपग्रेड-करना) | कुछ नहीं। |
| [8 → 9](#oneuptime-8-9-से-अपग्रेड-करना) | Helm पर, अपने values से `oneuptimeIngress` ओवरराइड हटाएँ। |
| [7 → 8](#oneuptime-7-8-से-अपग्रेड-करना) | Helm पर, Postgres, Redis और ClickHouse के लिए नई values संरचना पर जाएँ। पहले बैकअप लें। |

### Breaking changes between releases

A minor release can carry breaking changes too, not only a major version. Each release's notes list them under Breaking changes, and each title says what to do. Before you upgrade, read the ones between the release you run and the one you are moving to. OneUptime lists them, newest release first:

| Where | When | Read from |
| --- | --- | --- |
| `npm run update` | Before it backs anything up, pulls an image or moves this folder's files. At a terminal it asks whether to go on, and `n` stops it with nothing changed. With nobody at the terminal, it goes on. | The list the release it updates to ships |
| `helm upgrade` | In the notes Helm prints at the end of the upgrade. `helm upgrade --dry-run=server` with the same values prints them before anything changes. | The list the chart ships, from the release the app ran |
| The edition label and OneUptime Health, in the Admin Dashboard | While a newer release is out | Each release's notes on GitHub, as the daily [update check](/docs/self-hosted/update-checks) reads them |

`npm run update` and `helm upgrade` need no route to GitHub. These lists are new: when you update from a release that does not print them, read the notes of each release in between on [GitHub](https://github.com/OneUptime/oneuptime/releases).

### Settings whose default changed

Your `config.env` began as a copy of `config.example.env`, so it holds the defaults of the release you installed. When a later release changes a default on purpose, `npm run update` keeps the values you set, and does what this table says with a setting still at the old default: it sets the new default or, where the new default changes what OneUptime does, says so and leaves the setting. Either way it prints the setting, its old and new values and why. Above a setting it changes, it writes a comment that says so, and it changes that setting only once. It never changes a value no release shipped. `npm run doctor` lists every setting still at an old default.

| Setting | Old default | New default | Why | What `npm run update` does |
| --- | --- | --- | --- | --- |
| `TELEMETRY_WAIT_FOR_ASYNC_INSERT` | `false`, up to 18.0.0 | `true` | ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost. | Sets the new default |
| `LOG_LEVEL` | `ERROR`, up to 18.4.0 | `INFO` | OneUptime's warnings reach its log too, such as telemetry it could not store. | Sets the new default |
| `VAPID_SUBJECT` | `mailto:support@oneuptime.com`, up to 18.4.0 | empty | Empty, the push services that deliver browser notifications are given your server's own address, `https://` and `HOST`, to reach you on. | Sets the new default |
| `DATABASE_BACKUP_PASSWORD`, `DATABASE_RESTORE_PASSWORD` | `${DATABASE_PASSWORD}`, up to 18.0.0 | empty | Empty, `backup.sh` and `restore.sh` use `DATABASE_PASSWORD`. | Sets the new default |
| `SESSION_REPLAY_ENABLED_BY_DEFAULT` | `true`, up to 18.0.0 | `false` | Session replay is off for every project until you turn it on, so recordings cannot fill ClickHouse's disk first. | Says so, and leaves it |
| `DATABASE_BACKUP_DIRECTORY`, `DATABASE_RESTORE_DIRECTORY` | `/Backups`, up to 18.0.0 | `./Backups` | `./Backups` is the `Backups` folder beside `config.env`, which `/Backups` also means unless a folder `/Backups` exists at the server's root. | Says so, and leaves them |
| `DATABASE_RESTORE_FILENAME` | `db-31.backup`, up to 18.4.0 | empty | Empty, `npm run restore` restores the newest backup, and shows when it was made before it asks. | Sets the new default |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` | `4` and `1610612736`, up to 18.4.0 | empty | `probe-1` fits its synthetic checks to its memory limit, which `npm start` gives it on a server with less than 16 GB while both are empty. | Says so, and leaves them |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` | `4` and `1610612736`, up to 18.4.0 | empty | `probe-2` fits its synthetic checks to a memory limit you give it, and without one runs as before. | Sets the new default |

To keep an old default, name its setting in `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env`, with a comma between two, as in `ONEUPTIME_KEEP_OLD_DEFAULTS=SESSION_REPLAY_ENABLED_BY_DEFAULT,LOG_LEVEL`, or set it to `true` to keep every one. `npm run update` then leaves those settings, and `npm run doctor` no longer lists them. To keep every one for a single update, run `ONEUPTIME_KEEP_OLD_DEFAULTS=true npm run update`.

OneUptime Health warns while OneUptime runs with `TELEMETRY_WAIT_FOR_ASYNC_INSERT` set to `false`, kept or not. On Kubernetes, the chart's defaults apply to what your values file leaves out, but a values file copied from the chart before 18.1.0 holds `telemetryWaitForAsyncInsert: false`: set it to `true`, or remove it, and run `helm upgrade`.

### Datastore versions

OneUptime runs a PostgreSQL, a ClickHouse and a Valkey of its own, unless you point it at yours. When a release moves one of them to another version, the top of its release notes says so, with the old version and the new one. The images are `postgres`, or `ghcr.io/cloudnative-pg/postgresql` with CloudNativePG, `clickhouse/clickhouse-server`, and `valkey/valkey`, which took the place of `redis` in 13.0.0. These releases moved one:

| Release | Datastore | Install | From | To |
| --- | --- | --- | --- | --- |
| 18.1.0 | PostgreSQL | Helm | `latest` | `15` |
| 18.1.0 | PostgreSQL | Helm with CloudNativePG | `latest` | `17` |
| 17.1.0 | ClickHouse | Docker Compose and Helm | `26.7` | `26.7.38.18` |
| 13.0.0 | Valkey | Docker Compose | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 13.0.0 | Valkey | Helm | `redis:alpine` | `valkey/valkey:9.1-alpine` |
| 11.6.1 | ClickHouse | Docker Compose | `25.7` | `26.7` |
| 11.6.1 | ClickHouse | Helm | `latest` | `26.7` |
| 11.0.2 | Redis | Helm | `redis:latest` | `redis:alpine` |
| 8.0.5438 | ClickHouse | Docker Compose | `23.7` | `25.7` |
| 8.0.5124 | PostgreSQL, ClickHouse and Redis | Helm | Bitnami's charts | `latest` |
| 7.0.738 | PostgreSQL | Docker Compose | `latest` | `15` |
| 7.0.452 | ClickHouse | Docker Compose | `23.2` | `23.7` |
| 7.0.452 | Redis | Docker Compose | `redis:7.0.3` | `redis:7.0.12` |

On Helm, the Altinity operator's ClickHouse moves with the chart's own: it ran `latest` from 10.5.36, which brought it, until 11.6.1. CloudNativePG came in 10.5.36 too, at `latest`.

What a move means for an upgrade, and for going back:

- PostgreSQL does not start on data that another major version made, older or newer. Moving its major version takes a dump and a restore, which no release does for you, so going back across such a move takes the backup from before it. Docker Compose has run 15 since 7.0.738.
- ClickHouse reads what an older ClickHouse wrote, but an older one may not read what a newer one wrote. Going back across a move to a newer version, as from 11.6.1 to a release before it, can take the ClickHouse backup from before the upgrade. Going back from `26.7.38.18` to `26.7` stays within one version.
- Valkey holds queues and cached values, not records, and starts empty when its engine changes, as [Upgrading from OneUptime 12 → 13](#oneuptime-12-13-से-अपग्रेड-करना) describes. Going back to an older engine costs the jobs it held, nothing more.

`npm run rollback` and `helm rollback` take the datastore images back with the rest, so going back across a row of the table starts the older image on the data the newer one left.

#### PostgreSQL on Helm before 18.1.0

Until 18.1.0, the chart ran `postgres:latest`, and `ghcr.io/cloudnative-pg/postgresql:latest` with CloudNativePG, so the data of an install is in the format of the PostgreSQL that was newest when the install began: 17 or newer for one that began with 8.0.5124 or later. 18.1.0 names 15, and 17 with CloudNativePG, and PostgreSQL does not start on data a newer major version made. Before you upgrade an install that ran `latest` to 18.1.0 or later, read the major version of its data:

```bash
kubectl exec -n <namespace> my-oneuptime-postgresql-0 -c postgresql -- cat /var/lib/postgresql/data/data/PG_VERSION
```

If it is not `15`, keep that version in your values file, as in:

```yaml
postgresql:
  image:
    tag: "17"
```

With CloudNativePG, `SHOW server_version;` in `psql` on the cluster's primary names the version, and `postgresOperator.cnpg.imageName` keeps it, as in `ghcr.io/cloudnative-pg/postgresql:18`. If you upgraded first and PostgreSQL does not start, its log names the version that made the data: set the tag to it and run `helm upgrade` again. PostgreSQL changes nothing in data it does not start on.

#### Your own datastores

An external PostgreSQL, ClickHouse or Valkey, one OneUptime connects to instead of its own (`externalPostgres`, `externalClickhouse` and `externalValkey` on Helm), does not move with OneUptime. Run the versions the newest rows of the table name: PostgreSQL 15 or newer, ClickHouse `26.7.38.18` or a later 26.7, and Valkey 9.1, or a Redis or a managed cache as [If you run your own cache](#अगर-आप-अपना-कैश-चलाते-हैं) describes. When an upgrade moves a bundled datastore, move yours before you upgrade.

#### Supported versions

OneUptime Health compares the version each datastore says it runs with the versions OneUptime runs on, for OneUptime's own datastores and yours alike:

| Datastore | Oldest OneUptime runs on | Newest tested | A new install runs |
| --- | --- | --- | --- |
| PostgreSQL | 15 | 17 | 17 |
| ClickHouse | 26.7 | 26.7 | 26.7 |
| Valkey | 7.2 | 9.1 | 9.1 |

- A version older than the oldest is something to fix: OneUptime Health names it and the oldest one OneUptime runs on.
- From six months before a version's end of life, the day its project stops fixing it, OneUptime Health warns, with that day and the version to move to, and it warns after that day too. PostgreSQL 15 reaches its end of life on 11 November 2027, 16 on 9 November 2028 and 17 on 8 November 2029, as [PostgreSQL's versioning policy](https://www.postgresql.org/support/versioning/) says.
- A version newer than the newest tested is worth knowing, nothing to fix: OneUptime works on it as far as anyone knows.

A Redis or a managed cache in Valkey's place says no Valkey version, and OneUptime Health says nothing of it.

To move PostgreSQL to a newer major version, which takes a dump and a restore:

- On Docker Compose, `npm run upgrade-postgres` moves OneUptime's own PostgreSQL from 15 to 17 and keeps the old data, as [Move PostgreSQL to a newer major version](/docs/installation/docker-compose#move-postgresql-to-a-newer-major-version) describes. A new install runs 17 from the start: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts.
- On Kubernetes, the chart's own PostgreSQL stays on 15 for an install that has data, as PostgreSQL 17 does not start on it. Moving it to CloudNativePG, which runs 17, with `postgresOperator.cnpg.migrateFrom: standalone` copies it with a dump and a restore, so across major versions too, as [the chart's guide](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) describes. A new install can set `postgresql.image.tag: "17"` before its first start.
- A PostgreSQL of your own moves as its provider describes. Back up first.

### Release channels

OneUptime releases often, and a minor release can carry breaking changes. Pick the channel your install follows:

| Channel | What it runs | Docker Compose | Kubernetes |
| --- | --- | --- | --- |
| `release` | Every release, as soon as it is out. The default. | `APP_TAG=release`, or `enterprise-release` | The newest chart |
| `stable` | The newest release that has been out for a week with no fix release. Fewer updates, each one proven. | `APP_TAG=stable`, or `enterprise-stable` | The chart of the newest stable release, with `updateCheck.channel: stable` |

Once a day, the stable channel moves to the newest release that has been out for 7 days with no fix release of its major and minor version. It never skips a major version, and it moves to a new major version only once that version's notes on this page say what you need to do for it. That release's notes on [GitHub](https://github.com/OneUptime/oneuptime/releases) then begin with "Stable channel", and the `stable` branch and the images' `stable` and `enterprise-stable` tags point at it. `release` stays the newest release, and a pinned version, such as `APP_TAG=18.3.0`, stays where it is.

- On Docker Compose, set `APP_TAG=stable` in `config.env`, then run `npm run update`. It moves this folder to the `stable` branch and follows it from then on, as it follows `release` with `APP_TAG=release`. When the release that runs is newer than the newest stable release, it stops before it changes anything: set `APP_TAG` to the release that runs until the stable channel passes it.
- On Kubernetes, upgrade to the chart of the newest stable release, whose version is the release's, with `helm upgrade my-oneuptime oneuptime/oneuptime --version <stable release> -f values.yaml`, and set `updateCheck.channel: stable` in your values file.

On the stable channel, the [update check](/docs/self-hosted/update-checks) offers stable releases only, and the edition label and the footer's pill say the installation follows the stable channel.

### Rolling back

Going back to the release you ran before an upgrade takes OneUptime's code back, not its data. No database migration runs backwards: the older release runs on the database as the newer one left it, with the newer schema and everything written since the upgrade. Schema migrations are written so that the releases of the major version before keep working on the schema they make, and `npm run rollback` reads the ones since the release it goes back to before it changes anything. Where the older release cannot run on the newer database, restore the backup you took before the upgrade instead: what was written since that backup is lost. Some major versions' notes say what else going back across them takes, as [Going back across a major version](#going-back-across-a-major-version) lists. Going back also takes PostgreSQL, ClickHouse and Valkey back to the older release's images: [Datastore versions](#datastore-versions) says which of those moves can go back on the same data.

| Install | What to run | What stays | When to restore instead |
| --- | --- | --- | --- |
| Docker Compose | `npm run rollback` | The database, with the newer schema and what was written since the upgrade. `config.env` with your values, and the telemetry in ClickHouse. | When `npm run rollback` stops and names a backup the older release made, or a major version's notes say so: `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` |
| Kubernetes with Helm | `helm rollback my-oneuptime` | The database, as the newer release's migration Job left it, and every persistent volume. | When a major version's notes say so: restore the volume snapshot or the PostgreSQL backup you took before the upgrade. |
| Kubernetes with Helm and CloudNativePG | `helm rollback my-oneuptime` | The CloudNativePG cluster and its data: the chart never deletes its `Cluster`. | When a major version's notes say so: CloudNativePG restores a volume snapshot as a new cluster that starts from it (`bootstrap.recovery`). |

#### Going back on Docker Compose

```bash
npm run rollback
```

`npm run rollback` goes back to the release that ran before this one, which `npm start` and `npm run update` record. To go back to another release, name it, as in `ONEUPTIME_ROLLBACK_TO=17.3.0 npm run rollback`. It checks out the release's tag and sets `APP_TAG` in `config.env` to it, with the `enterprise-` prefix on the Enterprise Edition, then pulls the release's images and starts them with the release's own compose files. Before it changes anything, it reads the schema migrations since that release: when one of them drops or changes what the release uses, it changes nothing, and names the newest backup the release made.

To go back on a backup the older release made, name the backup:

```bash
ONEUPTIME_ROLLBACK_RESTORE=db-2026-12-01T0215Z-v17.3.0.backup npm run rollback
```

A backup's name ends with the release that made it, and `npm run restore` shows that release before it restores. `npm run rollback` puts the backup in the database's place with `restore.sh --rollback`, which saves the database it replaces first and keeps the backup's schema as it is, then starts the release that made the backup on it. What was written since the backup is lost.

`npm run rollback` goes back as far as 14.0.94. To go back to an older release, check out its tag, set `APP_TAG` to it, and run `npm run pull` and `npm start`.

`APP_TAG` stays at the release you went back to, so `npm run update` leaves OneUptime there, and `ONEUPTIME_UPDATE_TO=<version> npm run update` moves it to another release. To follow the newest release again, set `APP_TAG` back to `release`, or `enterprise-release` on the Enterprise Edition, and update:

```bash
git checkout release
node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG release
npm run update
```

#### Going back on Kubernetes

```bash
helm rollback my-oneuptime
```

`helm rollback` takes the chart, your values and the images back to the revision before. `helm history my-oneuptime` lists the revisions, and `helm rollback my-oneuptime <revision>` goes back to one of them. The images go back while `image.tag` names a version, as the published chart sets it: `release` follows every release, so the pods would pull the newest one again. The database stays as the newer release's migration Job left it, and the older release's pods run on it.

With CloudNativePG, `helm.sh/resource-policy: keep` leaves the chart's `Cluster`, with its volumes, in place through `helm rollback` and `helm uninstall`. CloudNativePG restores a volume snapshot as a new cluster that starts from it (`bootstrap.recovery`), as the chart's [PostgreSQL notes](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/Postgres.md#backups-cloudnativepg-volume-snapshots) describe.

#### The backup taken before an upgrade

With the Enterprise Edition's [backups](/docs/installation/backups) set up and scheduled backups on, an upgrade that has database migrations to run backs PostgreSQL up first, and runs none of them until that backup has succeeded. The release that runs takes it, so OneUptime keeps serving meanwhile. **Settings → Backups** lists it as **Before an upgrade**. It is the backup to restore when the older release cannot run on the newer database: restore it as any other, and what was written since it is lost. It is kept however old it is, until the next upgrade's backup succeeds.

An upgrade with no migration to run takes none. When the backup fails, is cancelled, or is not done within `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES` (60), no migration runs, and the upgrade stops with the backup's error. To upgrade once without it, with your data backed up some other way, set `SKIP_PRE_UPGRADE_BACKUP=true` for that upgrade.

:::tabs
@tab Docker Compose
`npm run update` has the backup taken before it changes anything, while the app that runs still serves, and says how it goes every 30 seconds. The new release finds that backup as it starts, and migrates at once. Without it, as with `docker compose pull` and `npm start`, no release runs to take the backup when the new one starts: it waits three minutes for one, then migrates without it, and says so in its log.
@tab Kubernetes
The migration Job waits for the backup, which the pods of the release that runs take. With `migrate.hook: true` the Job is a pre-upgrade hook, so `helm upgrade` waits for the backup as well: give it a `--timeout` that allows for it. The Job's `activeDeadlineSeconds`, when you set one, is lengthened by `migrate.preUpgradeBackup.timeoutMinutes` (60). `migrate.preUpgradeBackup.skip: true` upgrades once without the backup.
:::

#### Going back across a major version

These major versions' notes say what going back across them takes, besides the above:

| Going back | What it takes |
| --- | --- |
| From 16 to 15 | Going back within a day of the upgrade: after that, 15 cannot read the keys and credentials 16 encrypted. See [What you need to do for 16](#16-के-लिए-आपको-क्या-करना-होगा). |
| From 14 to 13 | See [Rolling back to 13](#13-पर-वापस-जाना). The Kubernetes agent chart goes back with `helm rollback`, and within a week of the upgrade its in-cluster Runner comes back with it: see [Kubernetes agent chart: the Kubernetes AI agent](#kubernetes-एजेंट-चार्ट-kubernetes-ai-एजेंट). |
| From 13 to 12 | Keeping the old cache Secrets and the `REDIS_*` settings until you know you are staying on 13. See [Rolling back to 12](#12-पर-वापस-जाना). |
| From 12 to 11 | Restoring the backup you took before the upgrade. See [Upgrading from OneUptime 11 → 12](#oneuptime-11-12-से-अपग्रेड-करना). |
| From 11 to 10 | Renaming the old ClickHouse tables back first, if you renamed them. See [Before upgrading, rename the old tables](#अपग्रेड-से-पहले-पुरानी-तालिकाओं-का-नाम-बदलें). |

## Community और Enterprise Edition इमेज

OneUptime अब ऐप को दो इमेज के रूप में देता है। **Community Edition** Apache License 2.0 के तहत ओपन सोर्स है और इसमें SAML और OIDC सिंगल साइन-ऑन, ग्लोबल SSO और "Require SSO to sign in" शामिल हैं। **Enterprise Edition** रिपॉजिटरी की `ee/` डायरेक्टरी से एंटरप्राइज़ मॉड्यूल जोड़ता है: SCIM, टीम अनुपालन, ऑडिट लॉग और एडमिन डैशबोर्ड में एंटरप्राइज़ स्वास्थ्य डैशबोर्ड। इस बदलाव से पहले दोनों संस्करण एक ही कोड चलाते थे, और `IS_ENTERPRISE_EDITION` तय करता था कि कौन-सी सुविधाएँ चालू हों। अब इमेज तय करती है, और Community इमेज में `ee/` डायरेक्टरी नहीं होती।

[एंटरप्राइज़ संस्करण](/docs/self-hosted/enterprise) पृष्ठ पर पूरी सुविधा तुलना, लाइसेंसिंग विवरण और संस्करण बदलने पर क्या होता है, यह सब दिया गया है।

### अपग्रेड से पहले क्या करें

- **SCIM के बिना Community Edition:** कुछ नहीं। हमेशा की तरह अपग्रेड करें।
- **कस्टम भूमिकाओं, IP अनुमति सूचियों, स्थिति पृष्ठ एक्सेस नियंत्रणों या छिपे Powered by OneUptime वाला Community Edition:** कस्टम भूमिकाएँ, IP अनुमति सूचियाँ और स्थिति पृष्ठ के एक्सेस नियंत्रण Enterprise Edition में चले गए हैं। जो आपने सेट किए हैं वे लागू रहते हैं, और आप उन्हें हटा सकते हैं, लेकिन बना या बदल नहीं सकते। स्थिति पृष्ठ फिर से Powered by OneUptime दिखाते हैं। उन्हें संभालते रहने के लिए Enterprise इमेज पर जाएँ।
- **`image.type: enterprise-edition` के साथ Helm:** कुछ नहीं। चार्ट पहले से `enterprise-` इमेज पुल करता है, जिनमें अब एंटरप्राइज़ मॉड्यूल शामिल हैं।
- **`IS_ENTERPRISE_EDITION=true` के साथ Docker Compose:** अपग्रेड करते समय `config.env` में `APP_TAG=enterprise-release` (या `enterprise-<version>`) सेट करके Enterprise इमेज पर जाएँ। `APP_TAG=release` Community इमेज है, और `IS_ENTERPRISE_EDITION=true` अब कुछ भी चालू नहीं करता। जब तक `IS_ENTERPRISE_EDITION=true` है, `npm run update` यह बदलाव आपके लिए करता है (`release` बन जाता है `enterprise-release`, पिन किया गया `13.0.7` बन जाता है `enterprise-13.0.7`) और बताता है कि उसने क्या बदला। जब Community इमेज पर `IS_ENTERPRISE_EDITION=true` सेट होता है, तो ऐप अब चुपचाप SCIM प्रोविजनिंग और ऑडिट लॉगिंग रोकने के बजाय **शुरू होने से इनकार करता है**। त्रुटि बताती है कि क्या सेट करना है: Enterprise Edition बनाए रखने के लिए `APP_TAG=enterprise-<version>`, या Community Edition चलाने के लिए `IS_ENTERPRISE_EDITION=false`।
- **पहले से कॉन्फ़िगर SCIM वाली Community इमेज:** इस अपग्रेड के साथ SCIM प्रोविजनिंग रुक जाती है, डिप्रोविजनिंग सहित। इसे बनाए रखने के लिए Enterprise इमेज पर जाएँ। नहीं तो, अपग्रेड से पहले [Enterprise से Community पर जाना](/docs/self-hosted/enterprise#enterprise-से-community-पर-जाना) पढ़ें। उसमें बताया गया है कि क्या रुकता है और पहले किसे हटाना है। Community Edition चलाने के लिए, `IS_ENTERPRISE_EDITION=false` भी सेट करें। सिंगल साइन-ऑन प्रभावित नहीं होता: Community इमेज भी इसे देती है।

आपका कॉन्फ़िगरेशन कभी नहीं हटाया जाता, और किसी भी दिशा में संस्करण बदलने के लिए किसी माइग्रेशन की ज़रूरत नहीं होती।

### अपग्रेड के बाद लाइसेंसिंग

Enterprise Edition अब अपना लाइसेंस जाँचता है:

- **लाइसेंस कुंजी वाला इंस्टॉल** काम करता रहता है। यह शुरू होने पर और दिन में एक बार OneUptime से लाइसेंस जाँचता है। अगर लाइसेंस की अवधि समाप्त हो जाती है, तो 30 दिन की ग्रेस अवधि तक सब कुछ काम करता रहता है, और उसके बाद वही होता है जो बिना लाइसेंस वाले इंस्टॉल के साथ होता है।
- **बिना लाइसेंस वाला इंस्टॉल**, उदाहरण के लिए वह जिसने केवल `IS_ENTERPRISE_EDITION=true` के भरोसे Enterprise Edition चलाया, इस रिलीज़ के पहले स्टार्ट से 14 दिन का ट्रायल पाता है। **अगर आप SCIM या ऑडिट लॉगिंग का उपयोग करते हैं, तो ट्रायल समाप्त होने से पहले लाइसेंस सक्रिय करें।** ट्रायल के बाद, SCIM प्रोविजनिंग रुक जाती है और ऑडिट लॉगिंग रिकॉर्ड करना बंद कर देती है। एंटरप्राइज़ कॉन्फ़िगरेशन भी केवल-पढ़ने योग्य हो जाता है और एंटरप्राइज़ स्वास्थ्य डैशबोर्ड लॉक हो जाते हैं। सिंगल साइन-ऑन प्रभावित नहीं होता। जैसे ही आप लाइसेंस सक्रिय करते हैं, सब कुछ बिना रीस्टार्ट के फिर से शुरू हो जाता है। ट्रायल मूल्यांकन के लिए है: Enterprise Edition के प्रोडक्शन उपयोग के लिए OneUptime Enterprise सब्सक्रिप्शन ज़रूरी है। [जब लाइसेंस समाप्त हो जाए या न हो](/docs/self-hosted/enterprise#जब-लाइसेंस-समाप्त-हो-जाए-या-न-हो) देखें।
- **एयर-गैप्ड इंस्टॉल** कुंजी के बजाय हस्ताक्षरित लाइसेंस टोकन से सक्रिय कर सकते हैं। [ऑफ़लाइन सक्रियण](/docs/self-hosted/enterprise#ऑफ़लाइन-सक्रियण-एयर-गैप्ड-इंस्टॉल) देखें।

### OneUptime Cloud ग्राहक

आपके लिए कुछ नहीं बदलता। OneUptime Cloud, Enterprise Edition चलाता है, और आपका प्लान अब भी तय करता है कि आपको कौन-सी सुविधाएँ मिलती हैं: Scale प्लान और उससे ऊपर SSO, OIDC, SCIM और टीम अनुपालन, और Enterprise प्लान पर ऑडिट लॉग। Scale प्लान वाले प्रोजेक्ट अब वे SSO, OIDC, SCIM और टीम अनुपालन सेटिंग्स देखते हैं जहाँ पहले अपग्रेड का संकेत दिखता था।

### API और एंडपॉइंट में बदलाव

- `GET /api/global-config/license` लाइसेंस कुंजी, लाइसेंस टोकन, इंस्टेंस सूची, इंस्टेंस ID और संस्करण विवरण केवल मास्टर एडमिन को लौटाता है। दूसरे कॉलर को संस्करण और लाइसेंस स्थिति मिलती है।
- सेल्फ़-होस्टेड इंस्टॉल अब `/api/enterprise-license/` के अंतर्गत लाइसेंस-सर्वर एंडपॉइंट नहीं देते। केवल oneuptime.com उनका उपयोग करता है।
- SCIM एंडपॉइंट Enterprise Edition पर अपने ठीक वही पथ रखते हैं, इसलिए पहचान प्रदाता का कॉन्फ़िगरेशन नहीं बदलता। Community Edition पर वे `404` लौटाते हैं। Enterprise Edition पर, जब तक लाइसेंस समाप्त रहता है (ट्रायल या ग्रेस अवधि के बाद), वे अनुरोध अस्वीकार करते हैं, और लाइसेंस सक्रिय होते ही फिर से जवाब देते हैं।
- SSO और OIDC एंडपॉइंट (SAML साइन-इन और ACS URL, OIDC रीडायरेक्ट URI, और ग्लोबल SSO एंडपॉइंट) अपने ठीक वही पथ रखते हैं और हर लाइसेंस स्थिति में दोनों संस्करण उन्हें देते हैं।

## OneUptime 17 → 18 से अपग्रेड करना

OneUptime 18 XCP-ng की निगरानी करता है: Xen Orchestra के पास चलने वाला एक एजेंट हर पूल के होस्ट, VM और स्टोरेज को उनके पेज, एक मॉनिटर और अलर्ट टेम्पलेट के साथ जोड़ता है। [XCP-ng](/docs/telemetry/xcp-ng) देखें। यह किसी प्रोजेक्ट के सदस्यों के और भी ज़्यादा कामों को उतने तक सीमित रखता है जितनी उनकी भूमिकाएँ अनुमति देती हैं: सिंथेटिक मॉनिटर का ब्राउज़र जो पते लोड करता है, ऐसे पते से साइन इन जिसे पहचान प्रदाता ने सत्यापित नहीं किया है, और कोई वर्कफ़्लो, API कुंजी या Terraform रनबुक, कोड रिपॉजिटरी, Runner और प्रोजेक्ट के सीक्रेट में क्या लिख सकता है। 17 से अपग्रेड करें — अगर आप अभी 16 पर हैं, तो पहले 16 → 17 करें।

### 18 के लिए आपको क्या करना होगा

1. **अगर कोई सिंथेटिक मॉनिटर आपके नेटवर्क के अंदर के किसी ऐप को जाँचता है, तो उसके प्रोब को निजी पतों तक पहुँचने दें।** उसे चलाने वाले प्रोब पर `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` सेट करें, या Helm चार्ट में `probes.<key>.allowPrivateNetworkMonitors` को `true` पर सेट करें, और प्रोब को रीस्टार्ट करें। लूपबैक पर, किसी लिंक-लोकल पते पर या क्लाउड मेटाडेटा एंडपॉइंट पर मौजूद पेज हर प्रोब पर अस्वीकार किया जाता है: ऐसे मॉनिटर को ऐप के ऐसे पते की ओर मोड़ें जिस तक उसका प्रोब पहुँच सके।
2. **अगर आपका OpenID Connect प्रदाता किसी पते को सत्यापित नहीं बताता, तो अपग्रेड करने से पहले उसे बदलें।** OneUptime 18 ऐसे पते से किसी को साइन इन नहीं कराता जिसका `email_verified` `false` है। प्रदाता को वैसे बदलें जैसा [ईमेल पते जिन्हें आपके पहचान प्रदाता ने सत्यापित नहीं किया है](/docs/identity/sso#ईमेल-पते-जिन्हें-आपके-पहचान-प्रदाता-ने-सत्यापित-नहीं-किया-है) बताता है।
3. **रनबुक, कोड रिपॉजिटरी, Runner या प्रोजेक्ट के सीक्रेट लिखने वाली API कुंजियों, Terraform कॉन्फ़िगरेशन और वर्कफ़्लो को वे अनुमतियाँ दें जो अब इन्हें लिखने के लिए चाहिए।** कौन-सी, यह नीचे दिए गए अन्य बदलाव बताते हैं।

### 18 में अन्य बदलाव

ये अपग्रेड के बाद OneUptime के व्यवहार को बदलते हैं। अगर आपके सेल्फ़-होस्टेड सर्वर को सूचना या रन लॉग 30 या 90 दिनों से ज़्यादा रखने हैं या घटनाओं और अलर्ट के पीछे की पूरी जाँचें 90 दिनों से ज़्यादा रखनी हैं, कोई सिंथेटिक मॉनिटर किसी निजी पते को जाँचता है, लोग OpenID Connect से साइन इन करते हैं या रिकॉर्ड में छवियाँ चिपकाते हैं, या API कुंजियाँ, Terraform या वर्कफ़्लो रनबुक, कोड रिपॉजिटरी, Runner या प्रोजेक्ट के सीक्रेट लिखते हैं, तो इन्हें पढ़ें।

:::details 18 में अन्य बदलाव पढ़ें
- **From the release after 18.3.0, ClickHouse's disk tells the master admins when it is filling, on every self-hosted server, existing ones too.** Its notification, **क्षमता अधिक होने पर सूचित करें** on the ClickHouse page of OneUptime Health, was off unless a master admin turned it on. It is on now by default, and **the upgrade turns it on where it was off**: OneUptime cannot tell a server whose admin turned it off from one whose admin never opened the page. Master admins get an email when a ClickHouse disk reaches the page's threshold (80% unless changed), another at 90%, and an outage notification by push and SMS at 90%, through the channels chosen under **एडमिन डैशबोर्ड → सेटिंग्स → सूचनाएँ → ईमेल**. ClickHouse's disk is listed with the other limits under **एडमिन डैशबोर्ड → OneUptime स्वास्थ्य → क्षमता**, with its last 30 days and when it fills. They also get the email when a disk is forecast to fill within 14 days, however full it is, and the second one within 3 days. To stay unnotified, turn **क्षमता अधिक होने पर सूचित करें** off again after the upgrade: it turns off the emails and the outage notification, and the disk still shows on the Capacity page. Automatic pruning stays off unless you turn it on. A new server can start with these set: see [ClickHouse Disk](/docs/self-hosted/clickhouse-disk).
- **सेल्फ़-होस्टेड सर्वर सूचना लॉग 30 दिनों के बाद और रन लॉग 90 दिनों के बाद हटा देता है, जब तक उसका एडमिन उन्हें ज़्यादा समय तक न रखे।** 18 से पहले सेल्फ़-होस्टेड सर्वर अपने प्रोजेक्ट्स के भेजे और चलाए गए हर काम का लॉग हमेशा के लिए रखता था, और हर एक के साथ PostgreSQL बढ़ता जाता था। सूचना लॉग ईमेल, SMS, कॉल, पुश सूचनाएँ, वेबहुक, और WhatsApp, Telegram तथा वर्कस्पेस संदेश हैं; रन लॉग वर्कफ़्लो रन, ऑन-कॉल नीति रन और उनके भेजे गए पेज, डेटा पाइपलाइन रन और AI लॉग हैं। अब रोज़ की सफ़ाई 30 दिनों से पुराने सूचना लॉग और 90 दिनों से पुराने रन लॉग हटा देती है, और बड़ा बैकलॉग अगले दिनों में निपटाती है; जो वर्कफ़्लो रन या ऑन-कॉल नीति रन अभी चल रहा है, वह कितना भी पुराना हो, रखा जाता है। इन्हें ज़्यादा समय तक, या हमेशा के लिए, रखने के लिए अपग्रेड के ठीक बाद **एडमिन डैशबोर्ड > सेटिंग्स > डेटा प्रतिधारण** में कोई लंबी अवधि या हमेशा के लिए चुनें। OneUptime Cloud पहले की तरह अपनी अवधियाँ रखता है। देखें [डेटा प्रतिधारण](/docs/telemetry/data-retention)।
- **घटनाएं, अलर्ट और मॉनिटर की स्थिति में बदलाव अपने पीछे की पूरी जाँच 90 दिनों तक रखते हैं, फिर उसका सारांश, जब तक सेल्फ़-होस्टेड सर्वर का एडमिन उसे ज़्यादा समय तक न रखे।** 18 से पहले हर एक पूरी जाँच, प्रतिक्रिया के मुख्य भाग समेत, तब तक रखता था जब तक रिकॉर्ड रखा जाता था: किसी वेबसाइट मॉनिटर की हर जाँच के लिए PostgreSQL में दसियों किलोबाइट। अब हर घंटे चलने वाला एक जॉब 90 दिनों से पुरानी जाँच को उसके सारांश तक छोटा कर देता है: स्टेटस कोड, प्रतिक्रिया समय और वे मानदंड जिनसे वह मेल खाई। जो जाँच पहले से छोटी है, जैसी ज़्यादातर API जाँचें होती हैं, वैसी ही छोड़ दी जाती है, और बड़ा बैकलॉग पहले कुछ दिनों में निपटाया जाता है। इसके बाद **लॉग्स देखें** सारांश दिखाता है, साथ में एक नोट जो इसकी वजह बताता है; **कारण देखें** पहले जैसा ही पढ़ा जाता है। जाँचें ज़्यादा समय तक, या हमेशा के लिए, पूरी रखने के लिए अपग्रेड के ठीक बाद **एडमिन डैशबोर्ड > सेटिंग्स > डेटा प्रतिधारण** में कोई लंबी अवधि या हमेशा के लिए चुनें। PostgreSQL छोटी की गई जाँच से खाली हुई जगह दोबारा इस्तेमाल करता है, पर उसे डिस्क को वापस नहीं देता: इसके लिए pg_repack, या `VACUUM FULL` (जो चलते समय हर टेबल को लॉक करता है), `MonitorStatusTimeline`, `IncidentStateTimeline`, `AlertStateTimeline`, `Incident` और `Alert` पर चलाएँ। OneUptime Cloud जाँचें 90 दिनों तक पूरी रखता है। देखें [डेटा प्रतिधारण](/docs/telemetry/data-retention)।
- **सिंथेटिक मॉनिटर का ब्राउज़र किसी निजी पते तक केवल उसी प्रोब पर पहुँचता है जो इसकी अनुमति देता है, और लूपबैक, लिंक-लोकल या क्लाउड मेटाडेटा पतों तक कभी नहीं।** 18 से पहले सिंथेटिक मॉनिटर का ब्राउज़र हर वह पता लोड करता था जिस तक उसका प्रोब पहुँच सकता था, जिनमें वह क्लाउड मेटाडेटा एंडपॉइंट भी था जो किसी क्लाउड VM के क्रेडेंशियल दे देता है। अब ब्राउज़र जो कुछ भी लोड करता है और उसकी स्क्रिप्ट का हर HTTP अनुरोध प्रोब से होकर जाता है, जो उन पर वही निजी नेटवर्क नीति लागू करता है जो API और Website मॉनिटर पर लागू होती है: निजी पते केवल वहीं जहाँ `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` `true` है, और लूपबैक, लिंक-लोकल और क्लाउड मेटाडेटा पते कभी नहीं। जिस नेविगेशन को प्रोब अस्वीकार करता है, वह विफल होता है और उसका कारण स्क्रिप्ट की त्रुटि बनता है, और रन का लॉग उस अस्वीकृति का नाम बताता है। [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access) देखें।
- **चलने वाले चरणों के साथ रनबुक बनाने के लिए रनबुक के चरण बदलने की अनुमति चाहिए।** किसी रनबुक के JavaScript, Bash, SSH और kubectl चरण प्रोजेक्ट के Runner पर चलते हैं, HTTP request चरण उन सीक्रेट रनबुक वेरिएबल के साथ भेजा जाता है जिनका वह नाम लेता है, और AI चरण प्रोजेक्ट के LLM प्रदाता से पूछता है। ऐसे चरण सहेजने के लिए पहले से ही `ProjectOwner`, `ProjectAdmin`, `RunbookAdmin` या `EditRunbook` चाहिए था, और अब उनके साथ रनबुक बनाने के लिए भी इनमें से कोई एक चाहिए: बाकी सभी का बनाना अस्वीकार किया जाता है, और कुछ भी नहीं लिखा जाता। Manual चरणों वाला, या बिना किसी चरण वाला रनबुक पहले की तरह बनाया जाता है। ऐसे चरणों वाले रनबुक बनाने वाली API कुंजी या Terraform कॉन्फ़िगरेशन को अब इनमें से कोई एक अनुमति चाहिए।
- **OpenID Connect साइन इन ऐसा ईमेल पता अस्वीकार करता है जिसे पहचान प्रदाता सत्यापित नहीं बताता।** जो वैश्विक या प्रोजेक्ट OpenID Connect प्रदाता `email_verified` को `false` भेजता है, या ऐसा कुछ जो न true है न false, वह उस पते से किसी को साइन इन नहीं कराता, न वेब पर न मोबाइल ऐप में: हो सकता है किसी ने प्रदाता पर अपने खाते में किसी दूसरे व्यक्ति का पता डाला हो, किसी मास्टर एडमिन का भी। जो प्रदाता `true` भेजता है, या कोई `email_verified` भेजता ही नहीं, जैसे Microsoft Entra ID, वह लोगों को पहले की तरह साइन इन कराता है। authentik 2025.10 और बाद के संस्करण अपनी डिफ़ॉल्ट `email` स्कोप मैपिंग के साथ सबके लिए `false` भेजते हैं, और Keycloak उन लोगों के लिए जिनका पता उसने सत्यापित नहीं किया है: इन्हें वैसे बदलें जैसा [ईमेल पते जिन्हें आपके पहचान प्रदाता ने सत्यापित नहीं किया है](/docs/identity/sso#ईमेल-पते-जिन्हें-आपके-पहचान-प्रदाता-ने-सत्यापित-नहीं-किया-है) बताता है। पासवर्ड वाले मास्टर एडमिन इस बीच भी उससे साइन इन कर सकते हैं।
- **डिफ़ॉल्ट अनुमतियों से चलने वाले वर्कफ़्लो अब runbook वेरिएबल, मॉनिटर सीक्रेट, BI टूल कनेक्शन या थ्रेट इंटेल फ़ीड नहीं बदलते।** कोई प्रोजेक्ट सदस्य वर्कफ़्लो बना सकता है, और उसके कदम प्रोजेक्ट एडमिन के रूप में काम करते हैं, इसलिए ऐसा कदम उसे यह बदलने देता था कि कोई runbook आपकी मशीनों पर क्या चलाता है, या ऐसा क्रेडेंशियल जिसे वह पढ़ नहीं सकता, अपनी पसंद के किसी सर्वर पर भेजने देता था। अब यह कदम अस्वीकार किया जाता है: वह अपना त्रुटि आउटपुट लेता है, और रन लॉग उस अनुमति का नाम बताता है जो इस बदलाव के लिए चाहिए। इनमें से किसी को रोटेट करने वाले वर्कफ़्लो को डिफ़ॉल्ट अनुमतियों से ज़्यादा चाहिए: उसकी सेटिंग्स में उसे प्रोजेक्ट स्वामी के रूप में, या उस अनुमति वाली किसी कस्टम भूमिका के रूप में चलाएँ। देखें [वर्कफ़्लो कदम क्या कर सकते हैं](/docs/workflows/configuration#वर्कफ़्लो-के-चरण-क्या-कर-सकते-हैं)।
- **केवल वे लोग जो रनबुक के चलने वाले चरण लिख सकते हैं, किसी कोड रिपॉजिटरी की कमांड सेट करते हैं या उसका Runner चुनते हैं, और केवल वे लोग जो किसी Runner की कुंजी पढ़ सकते हैं, उसकी कुंजी चुनते हैं।** किसी रिपॉजिटरी की सेटअप, बिल्ड और टेस्ट कमांड आपके अपने Runner पर, उसकी पहुँच के साथ चलती हैं। उन्हें सेट करने, बदलने या हटाने, या रिपॉजिटरी का Runner चुनने के लिए अब रिपॉजिटरी की अपनी अनुमतियों के साथ `ProjectOwner`, `ProjectAdmin`, `RunbookAdmin` या `EditRunbook` चाहिए: बाकी सभी का लिखना अस्वीकार किया जाता है, चाहे API से हो, Terraform से या डिफ़ॉल्ट अनुमतियों से चलने वाले वर्कफ़्लो से, और रिपॉजिटरी की सेटिंग्स में Runner कार्ड उनके लिए लॉक रहता है। अपनी चुनी कुंजी के साथ Runner बनाने या किसी Runner की कुंजी बदलने के लिए `ProjectOwner`, `ProjectAdmin` या `RunbookAdmin` चाहिए, और Runner बनाने पर उसकी कुंजी केवल उन्हें ही जवाब में मिलती है। कोई Runner किसी प्रोजेक्ट के लिए जो कमांड चलाता है - Bash और kubectl चरण, और किसी रिपॉजिटरी की कमांड - वे अब Runner की अपनी `ONEUPTIME_RUNNER_` सेटिंग्स नहीं देखतीं। इन्हें सेट करने वाली API कुंजी या Terraform कॉन्फ़िगरेशन को अब इनमें से कोई एक अनुमति चाहिए। [Code](/docs/ai/ai-agent) देखें।
- **किसी रिकॉर्ड में चिपकाई गई निजी छवि सिर्फ़ उस व्यक्ति के लिए खुलती है जिसने उसे जोड़ा, और उन लोगों के लिए जो उसे दिखाने वाला कोई रिकॉर्ड पढ़ सकते हैं।** किसी घटना, नोट, टेम्पलेट, कस्टम फ़ील्ड या किसी मॉनिटर की घटना सेटिंग में चिपकाई गई छवि का पता उसे प्रोजेक्ट के हर सदस्य के लिए खोल देता था। 18.1.0 से वह उसे उस व्यक्ति के लिए खोलता है जिसने उसे जोड़ा, और उन सदस्यों के लिए जो प्रोजेक्ट का कोई ऐसा रिकॉर्ड पढ़ सकते हैं जो उसे दिखाता है, जैसे उनकी भूमिका और लेबल उन्हें वह रिकॉर्ड पढ़ने देते हैं: जिस सदस्य की भूमिका सिर्फ़ मॉनिटर पढ़ती है, वह अब किसी घटना का स्क्रीनशॉट उसके पते से नहीं खोल पाता, और बाकी सबको वही जवाब मिलता है जो किसी ऐसी छवि को मिलता है जो मौजूद नहीं है। जिस छवि को अब कोई रिकॉर्ड नहीं दिखाता, क्योंकि वह टेक्स्ट से हटाई गई या उसका रिकॉर्ड हटा दिया गया, वह सिर्फ़ उस व्यक्ति के लिए खुलती है जिसने उसे जोड़ा। आपके स्थिति पृष्ठ जो छवियाँ दिखाते हैं, वे पहले की तरह सबको दिखाई जाती हैं। [नोटों पर अटैचमेंट](/docs/incidents/notes-owners-and-feed#नोटों-पर-अटैचमेंट) देखें।
- **18.1.0 के बाद की रिलीज़ से, अपग्रेड चलते समय चिपकाई गई छवि एक दिन बाद उन लोगों के लिए खुलती है जो उसका रिकॉर्ड पढ़ सकते हैं।** पिछली रिलीज़ का सर्वर, जो अपग्रेड चलते समय अभी भी चल रहा है (Kubernetes पर पुराने पॉड तब तक जवाब देते रहते हैं जब तक हर एक को बदला न जाए), यह दर्ज नहीं करता कि कौन-से रिकॉर्ड उसकी सहेजी छवियाँ दिखाते हैं। इसलिए जिस रिकॉर्ड को वह नई चिपकाई गई छवि के साथ सहेजता है, वह उस छवि को सिर्फ़ उस व्यक्ति को दिखाता है जिसने उसे चिपकाया; 18.1.0 पर, तब तक जब तक कोई उस रिकॉर्ड को फिर से न सहेजे। 18.1.0 के बाद की रिलीज़ से, Workers पहली बार शुरू होने के एक दिन बाद 18.1.0 से कुछ पहले से सहेजे गए हर रिकॉर्ड को फिर से पढ़ते हैं, हर तरह के रिकॉर्ड को एक बार, और हर एक जो छवियाँ दिखाता है उन्हें दर्ज करते हैं। तब से वे छवियाँ उन लोगों के लिए खुलती हैं जो रिकॉर्ड पढ़ सकते हैं, उसमें वह भी शामिल है जो पिछली रिलीज़ के सर्वर ने 18.1.0 पर पहले हुए अपग्रेड के चलते समय सहेजा। कुछ करने की ज़रूरत नहीं है, लेकिन पिछली रिलीज़ के हर सर्वर को उसी दिन के भीतर बदल दें: Workers के किसी तरह के रिकॉर्ड पढ़ लेने के बाद उनमें से कोई उस तरह का जो रिकॉर्ड सहेजता है, वह नई चिपकाई गई छवि को सिर्फ़ उस व्यक्ति को दिखाता है जिसने उसे चिपकाया, जब तक उसे फिर से न सहेजा जाए।
:::

## OneUptime 16 → 17 से अपग्रेड करना

OneUptime 17 में Terraform और OpenTofu किसी सूची को एक ही apply में क्रमांकित कर पाते हैं। पाँच सूचियाँ `order` से क्रमांकित होती हैं: किसी स्थिति पृष्ठ के समूह और उसके संसाधन, किसी ऑन-कॉल नीति के एस्केलेशन नियम, किसी ऑन-कॉल अनुसूची की परतें, और किसी परत के लोग। पहले किसी पंक्ति का `order` लिखने से वह पंक्ति खिसक जाती थी, और जिन पंक्तियों के पार वह जाती थी वे एक ओर हट जाती थीं। Terraform और OpenTofu किसी सूची को हर पंक्ति के लिए एक लेखन से, बिना किसी तय क्रम के, क्रमांकित करते हैं, इसलिए कोई apply कभी स्थिर नहीं होता था: अगला प्लान नए अंतर दिखाता था, जिनमें एक ही क्रमांक वाली दो पंक्तियाँ भी थीं। अब `order` लिखना सिर्फ़ अपनी पंक्ति को जगह देता है, और किसी पंक्ति को खिसकाना एक अलग अनुरोध है। 16 से अपग्रेड करें — अगर आप अभी 15 पर हैं, तो पहले 15 → 16 करें।

Terraform और OpenTofu में कोई बदलाव नहीं चाहिए: प्रदाता सिर्फ़ वही गुण भेजता है जो बदले हैं, इसलिए पहले से जारी प्रदाता संस्करण भी सर्वर अपग्रेड होते ही स्थिर हो जाते हैं। अगला apply हर पंक्ति को कॉन्फ़िगर किए गए क्रमांक पर रखता है, और उसके बाद का प्लान खाली होता है। डैशबोर्ड में पंक्ति खिसकाना पहले की तरह ही काम करता है।

### 17 के लिए आपको क्या करना होगा

1. **अगर कोई API स्क्रिप्ट किसी पंक्ति का `order` लिखकर उसे खिसकाती है, तो उससे इसके बजाय खिसकाने का अनुरोध भिजवाएँ।** किसी पंक्ति के `order` का `PUT` अब सिर्फ़ उसी पंक्ति को जगह देता है: जिन पंक्तियों के पार वह जाती है वे अब एक ओर नहीं हटतीं। किसी पंक्ति को खिसकाने के लिए `{ "placeOfId": "<id>" }` के साथ `POST /api/<resource>/<id>/move` भेजें। पंक्ति बताई गई पंक्ति की जगह ले लेती है, दोनों के बीच की पंक्तियाँ एक-एक जगह उस ओर खिसकती हैं जहाँ खिसकाई गई पंक्ति थी, और सूची अपने नए क्रम में 1..n क्रमांकित होती है।
2. **अगर कोई API स्क्रिप्ट सूची के बीच में पंक्ति जोड़ती है, तो उससे पंक्ति बनवाएँ, फिर खिसकवाएँ।** जो पंक्ति ऐसे क्रमांक पर बनाई जाती है जो किसी दूसरी पंक्ति के पास पहले से है, वह अब उस क्रमांक को उस पंक्ति के साथ साझा करती है, बजाय इसके कि वहाँ से आगे की पंक्तियों को नीचे धकेले। पंक्ति को `order` के बिना बनाएँ, जिससे वह आख़िरी पंक्ति के बाद आती है, फिर उसे उस पंक्ति की जगह पर खिसकाएँ जिसके पहले उसे आना है।

### 17 में अन्य बदलाव

ये अपग्रेड के बाद OneUptime के व्यवहार को बदलते हैं। अगर आप इन सूचियों को API, Terraform या OpenTofu से क्रमांकित करते हैं, या आवर्ती टेम्पलेट से रखरखाव शेड्यूल करते हैं, तो इन्हें पढ़ें।

:::details 17 में अन्य बदलाव पढ़ें
- **एक ही क्रमांक वाली पंक्तियाँ अपनी ID के क्रम में पढ़ी जाती हैं, और क्रमांकों के बीच खाली जगह से कुछ नहीं बदलता।** किसी सूची की दो पंक्तियाँ तब तक एक क्रमांक साझा कर सकती हैं जब तक कोई apply चल रहा हो, या हमेशा के लिए, अगर कोई कॉन्फ़िगरेशन उन्हें एक ही क्रमांक दे, और हटाई गई पंक्ति अब अपनी खाली जगह छोड़ देती है, बजाय इसके कि उसके बाद की पंक्तियाँ ऊपर खिसकें। एक ही क्रमांक वाले समूह और संसाधन अपनी ID के क्रम में दिखाए जाते हैं, परतें भी इसी तरह क्रम में रखी जाती हैं, और किसी परत के लोग भी इसी तरह बारी-बारी से आते हैं। ऑन-कॉल नीति एक ही क्रमांक वाले दो स्तरों को एक के बाद एक, उनकी ID के क्रम में, पेज करती है: 17 से पहले दूसरा स्तर कभी पेज नहीं होता था। किसी नीति का अगला स्तर मौजूदा स्तर के बाद का पहला स्तर होता है, कभी भी एक ज़्यादा क्रमांक वाला स्तर नहीं।
- **आवर्ती रखरखाव टेम्पलेट घड़ियाँ बदलने पर भी अपने इवेंट का दिन का समय बनाए रखता है, और मासिक टेम्पलेट महीने की अपनी तारीख़।** टेम्पलेट का अगला इवेंट पिछले इवेंट में मिलीसेकंड की एक तय संख्या जोड़कर बनता था: एक दिन 24 घंटे का था और एक महीना 30.4375 दिन का। इसलिए घड़ियाँ बदलने वाले समय क्षेत्र में 02:00 की दैनिक समय-सीमा पूरी सर्दी 01:00 पर चलती थी, और 1 तारीख़ की मासिक समय-सीमा खिसककर 31 जनवरी और फिर 2 मार्च पर चली जाती थी। अब टेम्पलेट का एक समय क्षेत्र होता है (उसके **आवर्ती** चरण पर **टाइमज़ोन**), और हर इवेंट उसका पहला इवेंट होता है, जिसे उस समय क्षेत्र के कैलेंडर पर पूरे दिनों, हफ़्तों, महीनों या वर्षों से आगे बढ़ाया जाता है। नया टेम्पलेट अपने निर्माता के समय क्षेत्र से शुरू होता है। हर मौजूदा टेम्पलेट को **UTC** मिलता है, वह समय क्षेत्र जिसमें अब तक उसके इवेंट निकाले जाते थे, इसलिए उसका कोई भी आने वाला प्रति घंटा, दैनिक या साप्ताहिक इवेंट नहीं खिसकता; मासिक या वार्षिक टेम्पलेट अपने अगले इवेंट से अपने पहले इवेंट की तारीख़ और दिन के समय पर लौट आता है। पहले से बने इवेंट अपने समय बनाए रखते हैं। हर उस आवर्ती टेम्पलेट को खोलें जिसके समय डेलाइट सेविंग टाइम के लिए बदलने वाली घड़ी पर सोचे गए थे, वह समय क्षेत्र चुनें, और उसका अगला इवेंट जाँचें: उसके बाद उसके इवेंट वहाँ पहले इवेंट के दिन का समय बनाए रखते हैं। API और Terraform (`timezone`) IANA समय क्षेत्र नाम लेते हैं; बिना समय क्षेत्र के बनाया गया टेम्पलेट अपने निर्माता की प्रोफ़ाइल का समय क्षेत्र लेता है, या API कुंजी द्वारा बनाए जाने पर UTC, और जो नाम समय क्षेत्र नहीं है वह अस्वीकार कर दिया जाता है। [आवर्ती इवेंट](/docs/scheduled-maintenance/templates#आवर्ती-इवेंट) देखें।
- **नेटवर्क साइटों के स्वामी होते हैं, और `Owned` दायरा उन्हें संकुचित करता है।** किसी साइट के लोग और टीमें उस अलर्ट के स्वामी होते हैं जो साइट अस्वस्थ होने पर उठाती है, और `Owned` दायरे वाली अनुमति - जैसे `ProjectMember` - अब केवल उन्हीं साइटों को बदलती और हटाती है जिनके स्वामी उसके लोग या उनकी टीमें हैं, जबकि पहले वह हर साइट बदलती थी। साइटें अब भी पूरी पढ़ी जाती हैं, इसलिए किसी डिवाइस के लिए कोई भी साइट चुनी जा सकती है। साइटों की देखभाल करने वाले लोगों को उनका स्वामी बनाइए: किसी साइट के **मालिक** पेज पर, या **साइटें** सूची की **बल्क कार्रवाइयाँ** में **स्वामी जोड़ें** से। देखें [नेटवर्क साइटें](/docs/monitor/network-sites)।
:::

## OneUptime 15 → 16 से अपग्रेड करना

OneUptime 16 अपने सहेजे हुए और भी ज़्यादा सीक्रेट को डेटाबेस डंप या बैकअप पढ़ने वाले किसी भी व्यक्ति के लिए बेकार रखता है, और किसी निजी घटना या अलर्ट के बारे में OneUptime AI के कोड के काम को उन्हीं लोगों तक सीमित रखता है जो रिकॉर्ड पढ़ सकते हैं। प्रोब, एजेंट, कलेक्टर, डिवाइस, वेबहुक और पहचान प्रदाता OneUptime को जो कुंजियाँ और टोकन देते हैं, वे एन्क्रिप्ट किए जाते हैं, और SCIM bearer टोकन हैश के रूप में सहेजे जाते हैं और केवल बनाते समय दिखाए जाते हैं। वेबहुक पते और SNMP क्रेडेंशियल भी एन्क्रिप्ट करके रखे जाते हैं, और वेबहुक लॉग किसी पते का सिर्फ़ होस्ट रखते हैं। 15 से अपग्रेड करें — अगर आप अभी 14 पर हैं, तो पहले 14 → 15 करें।

अपग्रेड आपके पास मौजूद कुंजियों को वैसा ही रहने देता है जैसी वे हैं, इसलिए अपग्रेड चलते समय अभी भी चल रहा 15 का सर्वर उन्हें जाँचता रहता है, और एक दिन बाद Workers उन्हें उसी जगह एन्क्रिप्ट या हैश करते हैं। 16.0.0 पर अपग्रेड चलते समय आपके वेबहुक पतों और SNMP क्रेडेंशियल को एन्क्रिप्ट करता है; 16.0.0 के बाद की रिलीज़ से अपग्रेड उन्हें भी वैसा ही रहने देता है जैसे वे लिखे गए थे, और Workers उन्हें एक दिन बाद एन्क्रिप्ट करते हैं। उनका उपयोग करने वाले प्रोब, एजेंट, डिवाइस, स्क्रिप्ट, वेबहुक और पहचान प्रदाता काम करते रहते हैं, और कुछ भी फिर से सेट अप नहीं करना पड़ता।

### 16 के लिए आपको क्या करना होगा

1. **अगर Terraform या OpenTofu आपका OneUptime संभालता है, तो सर्वर के साथ प्रदाता भी अपग्रेड करें** (`terraform init -upgrade`: प्रदाता के संस्करण OneUptime के संस्करणों के साथ चलते हैं)। 15 का प्रदाता 16 से किसी SCIM कनेक्शन का bearer टोकन माँगता है, जो 16 अब नहीं देता, इसलिए `terraform plan` हर `oneuptime_status_page_scim` पर विफल होता है।
2. **जो क्रेडेंशियल 16 अब नहीं देता, उन्हें अपनी API स्क्रिप्ट के रीड अनुरोधों से हटाएँ।** जिस रीड अनुरोध का `select` किसी SCIM कनेक्शन के `bearerToken` का नाम लेता है, उसे अस्वीकार कर दिया जाता है: SCIM bearer टोकन केवल उसी अनुरोध के जवाब में दिखता है जो उसका कनेक्शन बनाता है। किसी सूचना नियम का ऐसा रीड अनुरोध भी अस्वीकार कर दिया जाता है जो उसके वेबहुक का `webhookUrl` `userWebhook` के ज़रिए पढ़ता है, और वैसे ही किसी नेटवर्क डिवाइस के पुराने `snmpV3Auth` फ़ील्ड को ऐसी कुंजी से पढ़ने का अनुरोध भी, जिसके पास केवल दर्शक या सेटिंग्स दर्शक भूमिका हो।
3. **सर्वर के साथ अपने Runner भी अपडेट करें।** 16 से पहले के Runner को किसी निजी घटना या अलर्ट के बारे में सुधार की पुल रिक्वेस्ट नहीं दी जाती।
4. **15 के हर सर्वर को जल्द बदलें, और पुराने रिलीज़ पर वापस सिर्फ़ एक दिन के भीतर जाएँ।** अपग्रेड के दौरान अभी भी चल रहा 15 का सर्वर 16 पर बनाई या रीसेट की गई कुंजियों को अस्वीकार करता है, और एन्क्रिप्ट किए गए वेबहुक पते या SNMP क्रेडेंशियल को टूटा हुआ मान पढ़ता है, इसलिए जब तक उसे बदला न जाए, उनका उपयोग करने वाली भेजी सूचनाएँ और पोल विफल होते हैं। अपग्रेड के एक दिन बाद Workers पहले सहेजी गई कुंजियों को एन्क्रिप्ट या हैश करते हैं: उसके बाद वापस जाने पर 15 उन्हें नहीं पढ़ सकता, इसलिए हर कुंजी रीसेट करें, और नई कुंजी वहाँ दें जहाँ पुरानी कुंजी इस्तेमाल होती थी। 16.0.0 पर अपग्रेड चलते समय हर वेबहुक पते और SNMP क्रेडेंशियल को एन्क्रिप्ट करता है: उससे किसी भी समय वापस जाने पर 15 उन्हें नहीं पढ़ सकता, इसलिए उन्हें फिर से डालें, या अपग्रेड से पहले लिया गया बैकअप रिस्टोर करें। 16.0.0 के बाद की रिलीज़ से अपग्रेड उन्हें वैसा ही रहने देता है जैसे वे लिखे गए थे, और Workers उन्हें कुंजियों की तरह एक दिन बाद एन्क्रिप्ट करते हैं। [16 में अन्य बदलाव](#16-में-अन्य-बदलाव) देखें।

### 16 में अन्य बदलाव

ये अपग्रेड के बाद OneUptime के व्यवहार को बदलते हैं। अगर आप SCIM, वेबहुक, SNMP, या निजी घटनाओं और अलर्ट पर OneUptime AI के कोड के काम का उपयोग करते हैं, तो इन्हें पढ़ें।

:::details 16 में अन्य बदलाव पढ़ें
- **OneUptime को दी जाने वाली कुंजियाँ एन्क्रिप्ट की जाती हैं, और SCIM bearer टोकन हैश के रूप में सहेजे जाते हैं और केवल बनाते समय दिखाए जाते हैं।** प्रोब, Runner और AI एजेंट की कुंजी, टेलीमेट्री इंजेशन कुंजियाँ, IoT डिवाइस के सीक्रेट, किसी मॉनिटर की गुप्त कुंजियाँ, वर्कफ़्लो और रनबुक की वेबहुक कुंजियाँ, किसी वर्कफ़्लो की ईमेल कुंजी, स्थिति पृष्ठों के एम्बेड टोकन, डेटा उत्पादों के बैज टोकन और सब्सक्राइबरों के अनसब्सक्राइब टोकन वैसे ही सहेजे जाते थे जैसे लिखे गए थे, इसलिए डेटाबेस डंप या बैकअप में ये सब होते थे। अब हर एक एन्क्रिप्ट करके सहेजा जाता है, और जो पृष्ठ इन्हें दिखाते हैं वे इन्हें पहले की तरह दिखाते हैं। SCIM bearer टोकन उसके हैश के रूप में सहेजा जाता है: कनेक्शन जोड़ने पर, या **Bearer टोकन रीसेट करें** से, वह एक बार दिखाया जाता है, ताकि आप उसी समय उसे कॉपी कर लें, और API उसे केवल बनाने के जवाब में देता है और ऐसे रीड अनुरोध को अस्वीकार करता है जिसका `select` `bearerToken` का नाम लेता है। कुंजी इस्तेमाल करने वाली किसी भी चीज़ को फिर से सेट अप नहीं करना पड़ता: प्रोब, एजेंट, कलेक्टर, डिवाइस, स्क्रिप्ट, वेबहुक, बैज और पहचान प्रदाता अपनी मौजूदा कुंजी के साथ काम करते रहते हैं। अपग्रेड हर कुंजी को जैसी है वैसी रखता है और वह हैश जोड़ता है जिससे उसे खोजा जाता है, इसलिए अपग्रेड के दौरान अब भी चल रहे पिछले रिलीज़ के सर्वर कुंजियाँ जाँचते रहते हैं; एक दिन बाद Workers पहले सहेजी गई कुंजियों को उनकी जगह पर ही एन्क्रिप्ट या हैश करते हैं। उस दिन के दौरान बनाई या रीसेट की गई कुंजी तुरंत सुरक्षित रूप में सहेजी जाती है, और पिछले रिलीज़ का सर्वर उसे तब तक अस्वीकार करता है जब तक उसे बदला नहीं जाता। उस दिन के बाद किसी पुराने रिलीज़ पर वापस जाने पर पुराना रिलीज़ सुरक्षित कुंजियाँ नहीं पढ़ सकता: हर कुंजी रीसेट करें, और नई कुंजी वहाँ दें जहाँ पुरानी कुंजी इस्तेमाल होती थी।
- **किसी निजी घटना या अलर्ट के बारे में OneUptime AI का कोड का काम भी उसके स्वामियों के नियम पर चलता है।** किसी निजी घटना या अलर्ट की जांच से या उसके किसी सुधार से शुरू हुए Code के कार्य, उनके जवाब और उनकी पुल रिक्वेस्ट उन सभी को दिखते थे जो रिपॉजिटरी के कार्य पढ़ सकते थे। अब उन्हें केवल वही पढ़ सकते हैं जो रिकॉर्ड को पढ़ सकते हैं, Code की सूचियों, फ़िल्टरों, खोजों और गिनतियों में भी, और रिकॉर्ड हटाए जाने के बाद केवल प्रोजेक्ट स्वामी और प्रोजेक्ट एडमिन। किसी निजी रिकॉर्ड से पुल रिक्वेस्ट खोलना, **सुधार वाली पुल रिक्वेस्ट खोलें** या **कोड के लिए पुल रिक्वेस्ट खोलें** से या किसी पोस्टमॉर्टम के कार्य आइटम के लिए, अब उतनी ही अनुमति मांगता है जितनी उसके सुधारों को स्वीकृत करना, उसकी स्वामी टीमों के ज़रिए, और रिकॉर्ड के पेज पर वे बटन लॉक रहते हैं और कारण बताते हैं। किसी निजी रिकॉर्ड के बारे में सुधार की पुल रिक्वेस्ट अब रिकॉर्ड का शीर्षक या जांच का विश्लेषण उद्धृत नहीं करती, क्योंकि रिपॉजिटरी तक पहुंच रखने वाला हर व्यक्ति उसे पढ़ता है, और इस रिलीज़ से पहले का Runner ऐसा सुधार नहीं पाता: अपने Runner अपडेट करें। देखें [निजी घटनाएँ, अलर्ट और एपिसोड](/docs/permissions/index#निजी-घटनाएँ-अलर्ट-और-एपिसोड)।
- **जो कोड का काम किसी निजी घटना या अलर्ट को अपने साथ रखता है, वह भी उसके स्वामियों के नियम पर चलता है।** किसी निजी घटना या अलर्ट को संदर्भ के रूप में जोड़कर माँगा गया Code का कार्य, ऐसा कार्य जिसमें किसी जवाब ने उसे जोड़ा, पोस्टमॉर्टम के किसी कार्य आइटम का कार्य, और किसी निजी रिकॉर्ड की AI बातचीत से या उसके बारे में AI से पूछें से OneUptime AI द्वारा खोली गई पुल रिक्वेस्ट को वह हर कोई पढ़ सकता था जो रिपॉजिटरी के कार्य और पुल रिक्वेस्ट पढ़ सकता था। अब उन्हें केवल वही पढ़ सकते हैं जो उनके साथ के हर रिकॉर्ड को पढ़ सकते हैं। अपग्रेड मौजूदा कार्यों और पुल रिक्वेस्ट को उनमें सहेजी गई जानकारी से जोड़ता है, सिवाय AI से पूछें से खोली गई पुल रिक्वेस्ट के, जिसे पहले की तरह पढ़ा जाता है। किसी निजी घटना के कार्य आइटम का अनुरोध अब घटना को केवल उसके नंबर से बताता है। देखें [निजी घटनाएँ, अलर्ट और एपिसोड](/docs/permissions/index#निजी-घटनाएँ-अलर्ट-और-एपिसोड)।
- **प्रोडक्शन समीक्षाएँ, चैट के पुल रिक्वेस्ट और सुधारों के पैनल भी निजी रिकॉर्ड के नियम पर चलते हैं।** किसी घटना के निजी होने से पहले सहेजी गई प्रोडक्शन समीक्षा अब उस घटना को केवल उन्हीं को दिखाती है जो उसे पढ़ सकते हैं। OneUptime AI किसी चैट से जो पुल रिक्वेस्ट खोलता है, उसमें वे निजी घटनाएँ और अलर्ट भी होते हैं जिन्हें चैट ने एक-एक करके खोला या किसी सूची से उद्धृत किया। किसी अपवाद का सुधार, किसी जाँच का सुधार पुल रिक्वेस्ट, किसी ट्रेस का प्रदर्शन सुधार, किसी सुधार का कोड के लिए पुल रिक्वेस्ट और किसी AI इनसाइट या प्रोफ़ाइल में किसी फ़ंक्शन का चल रहा सुधार अब बताते हैं कि कार्य छिपा हुआ है, जब उसमें कोई ऐसा निजी रिकॉर्ड हो जिसे आप नहीं खोल सकते, बजाय यह दिखाने के कि वह कहाँ तक पहुँचा है। देखें [निजी घटनाएँ, अलर्ट और एपिसोड](/docs/permissions/index#निजी-घटनाएँ-अलर्ट-और-एपिसोड)।
- **वेबहुक पते और SNMP क्रेडेंशियल एन्क्रिप्ट करके रखे जाते हैं, और लॉग किसी वेबहुक का पता सिर्फ़ उसके होस्ट से रखते हैं।** Slack, Microsoft Teams या Discord वेबहुक अपने पते में अपना सीक्रेट रखता है, और SNMP कम्युनिटी स्ट्रिंग या v3 कुंजी उस डिवाइस को खोल देती है जिसकी वह है, इसलिए डेटाबेस डंप या बैकअप में ये तुरंत इस्तेमाल लायक रूप में रहते थे। अब स्थिति पृष्ठ सब्सक्राइबरों के Slack, Microsoft Teams और वेबहुक सब्सक्रिप्शन के पते, वेबहुक सूचना विधियों, OpenStack प्रोजेक्ट सूचनाओं और कस्टम सूचना चैनलों के पते, किसी चैनल का साइनिंग सीक्रेट, और नेटवर्क डिवाइसों व डिस्कवरी स्कैन के SNMP क्रेडेंशियल एन्क्रिप्ट करके रखे जाते हैं। 16.0.0 पर अपग्रेड चलते समय आपके मौजूदा मानों को एन्क्रिप्ट करता है, और उसके बाद की रिलीज़ अपग्रेड के एक दिन बाद, जैसा अगला नोट बताता है; हर सूचना, पोल, स्कैन और आयात उन्हें वैसे ही इस्तेमाल करता रहता है जैसे वे लिखे गए थे। किसी प्रोजेक्ट के वेबहुक लॉग पते का सिर्फ़ स्कीम और होस्ट रखते हैं (`https://hooks.slack.com/•••`), अपग्रेड से पहले के लॉग भी, और ऑन-कॉल लॉग उस वेबहुक का नाम बताता है जिस पर सूचना भेजी गई, उसका पता नहीं। 16.0.0 पर अपग्रेड करते समय, अपग्रेड के दौरान अभी भी चल रहा पिछली रिलीज़ का सर्वर एन्क्रिप्ट किए गए पते या क्रेडेंशियल को टूटा हुआ मान पढ़ता है, इसलिए जब तक उसे बदला न जाए, उसकी भेजी सूचनाएँ और पोल विफल होते हैं, और इस बीच वह जो सहेजता है वह अगली बार सहेजे जाने तक, या 16.0.0 के बाद की रिलीज़ के उसे एन्क्रिप्ट करने तक, वैसा ही रहता है जैसा लिखा गया था।
- **16.0.0 के बाद की रिलीज़ से वेबहुक पते और SNMP क्रेडेंशियल अपग्रेड के एक दिन बाद एन्क्रिप्ट किए जाते हैं, इसलिए अपग्रेड चलते समय 15 का सर्वर उनका उपयोग करता रहता है।** 15 से ऐसी रिलीज़ पर अपग्रेड करते समय अपग्रेड आपके मौजूदा मानों को वैसा ही छोड़ देता है जैसे वे लिखे गए थे: अपग्रेड चलते समय अभी भी चल रहा 15 का सर्वर (Kubernetes पर माइग्रेशन चलते समय पुराने पॉड जवाब देते रहते हैं) उनसे सूचनाएँ और वेबहुक भेजता रहता है और डिवाइसों को पोल करता रहता है। एक दिन बाद Workers हर एक को उसी जगह एन्क्रिप्ट करते हैं, उनमें वे भी शामिल हैं जो उस सर्वर ने इस बीच सहेजे, और उसके लॉग किए गए वेबहुक पते का सिर्फ़ होस्ट रखते हैं। उस दिन के दौरान सहेजा गया पता या क्रेडेंशियल तुरंत एन्क्रिप्ट करके रखा जाता है, और 15 का सर्वर उसे तब तक इस्तेमाल नहीं कर सकता जब तक उसे बदला न जाए। उसी दिन के भीतर वापस जाने पर 15 अपग्रेड से पहले सहेजे गए हर पते और क्रेडेंशियल को पढ़ता है; उसके बाद वापस जाने पर वह उन्हें नहीं पढ़ सकता: अपग्रेड से पहले लिया गया बैकअप रिस्टोर करें, या हर एक को फिर से डालें। जिस इंस्टॉल को 16.0.0 पर अपग्रेड किया गया, जिसने उन्हें चलते समय एन्क्रिप्ट किया, उस पर उसके बाद की रिलीज़ हर एन्क्रिप्ट किए गए मान को वैसा ही छोड़ देती है, और Workers वे मान एन्क्रिप्ट करते हैं जिन्हें 16.0.0 के चलते समय 15 के किसी सर्वर ने वैसा ही सहेजा था जैसे वे लिखे गए थे। Workers वे क्रेडेंशियल और प्रमाणपत्र कुंजियाँ भी एन्क्रिप्ट करते हैं जिन्हें 15 पर अपग्रेड चलते समय 14 के किसी सर्वर ने वैसा ही सहेजा था जैसे वे लिखे गए थे। ऐसा नेटवर्क डिवाइस जिसके SNMP v3 क्रेडेंशियल सिर्फ़ उसके पुराने `snmpV3Auth` ऑब्जेक्ट में थे, अब फिर से SNMP से वॉक किया जाता है, सिर्फ़ पिंग नहीं: 16.0.0 के बाद की रिलीज़ पर अपग्रेड उन्हें डिवाइस के v3 फ़ील्ड में ले जाता है, जहाँ उसकी सेटिंग्स उन्हें दिखाती हैं। किसी प्रोजेक्ट का Twilio ऑथ टोकन फिर से 500 अक्षरों तक लंबा हो सकता है: लगभग 350 से लंबा टोकन अस्वीकार हो जाता था।
- **API से या Terraform से बनाया गया नया ऑन-कॉल नीति सूचना नियम “केवल मुख्य अपडेट” से शुरू होता है।** ऑन-कॉल नीतियों का Slack, Microsoft Teams या Mattermost नियम अभी ऑन-कॉल कौन है और कब कोई नहीं है, इससे तभी शुरू होता था जब उसे उसके नियम पेज पर बनाया जाता था; API से या Terraform से `updatesToPost` के बिना बनाया गया नियम हर अपडेट पोस्ट करता था। अब वह भी `["OnCallNow", "NobodyOnCall"]` से शुरू होता है, और `updatesToPost` के बिना किया गया बदलाव नियम द्वारा पोस्ट किए जाने वाले अपडेट बनाए रखता है, इसलिए जो Terraform कॉन्फ़िगरेशन इसे कभी सेट नहीं करता, वह अगले बदलाव पर नियम को हर अपडेट पर नहीं ले जाता। मौजूदा नियम नहीं बदलते। किसी नए नियम से हर अपडेट पोस्ट करवाने के लिए `"updatesToPost": null` भेजें। देखें [ऑन-कॉल संदेश](/docs/workspace-connections/slack#ऑन-कॉल-संदेश)।
- **आने वाले अनुरोध मॉनिटर की पृष्ठभूमि जाँच अब केवल वैसा ही अनुरोध पढ़ती है जैसा वह आया था।** 14.0.106 से आने वाला अनुरोध मॉनिटर अपना नवीनतम अनुरोध दो बार रखता है: जैसा वह आया था, जिसे हर 30 सेकंड में चलने वाली जाँच फिर से परखती है, और जैसा ओवरव्यू, API और हर दूसरा पाठक उसे पाता है, सीक्रेट और व्यक्तिगत डेटा छिपाकर। जाँच दोनों को पढ़ती थी, ताकि अपग्रेड के दौरान वह ऐसे अनुरोध को भी परखे और छिपाए जिसे 14.0.106 से पुराने किसी सर्वर ने केवल एक बार, जैसा वह आया था वैसा ही, रखा था। अब वह केवल वैसा ही अनुरोध पढ़ती है जैसा वह आया था, दो की जगह एक प्रति, और उसे पहले की तरह परखती है। 15 से अपग्रेड करने के लिए कुछ नहीं करना है: 14.0.106 से हर रिलीज़ हर अनुरोध को दोनों तरह से रखती है।
:::

## OneUptime 14 → 15 से अपग्रेड करना

OneUptime 15 अपने सहेजे हुए सीक्रेट को डेटाबेस डंप या बैकअप पढ़ने वाले किसी भी व्यक्ति के लिए बेकार रखता है, और निजी घटनाओं, अलर्ट और एपिसोड को उनके स्वामियों तक सीमित रखता है। मास्टर API कुंजी और किसी प्रोजेक्ट की API कुंजियाँ हैश के रूप में सहेजी जाती हैं और केवल बनाते समय दिखाई जाती हैं, और कोई प्रोजेक्ट मेल, चैट ऐप, वेबहुक और कस्टम डोमेन के लिए जो क्रेडेंशियल सहेजता है, वे एन्क्रिप्ट किए जाते हैं और अब वापस पढ़े नहीं जा सकते। किसी निजी रिकॉर्ड के बारे में पेज करना, रनबुक और सुधार अपनी अनुमति उसके स्वामियों से लेते हैं, और वर्कफ़्लो अब निजी रिकॉर्ड पर काम नहीं करते। 14 से अपग्रेड करें — अगर आप अभी 13 पर हैं, तो पहले 13 → 14 करें।

अपग्रेड आपके पास मौजूद कुंजियों को हैश और क्रेडेंशियल को एन्क्रिप्ट कर देता है, इसलिए उनका उपयोग करने वाली स्क्रिप्ट, इंटीग्रेशन और चैट ऐप बिना किसी बदलाव के काम करते रहते हैं।

### 15 के लिए आपको क्या करना होगा

1. **अगर आप मास्टर API कुंजी एडमिन डैशबोर्ड से पढ़ते हैं, तो अपग्रेड करने से पहले उसे कॉपी कर लें।** 15 से यह पेज अब कुंजी नहीं दिखाता, और नई कुंजी बनाने पर पुरानी काम करना बंद कर देती है। सीक्रेट मैनेजर में रखी कुंजी के लिए कुछ नहीं करना है।
2. **अगर Terraform या OpenTofu आपका OneUptime संभालता है, तो सर्वर के साथ प्रदाता भी अपग्रेड करें** (`terraform init -upgrade`: प्रदाता के संस्करण OneUptime के संस्करणों के साथ चलते हैं)। 14 का प्रदाता 15 से वे क्रेडेंशियल माँगता है जो 15 अब नहीं देता, इसलिए `terraform plan` हर `oneuptime_smtp_config` पर और स्थिति पृष्ठ, डैशबोर्ड और फ़ॉर्म के डोमेन पर विफल होता है, और प्रदाता अपने अगले refresh पर अपनी बनाई API कुंजियों की `api_key` खो देता है।
3. **जो क्रेडेंशियल 15 अब नहीं देता, उन्हें अपनी API स्क्रिप्ट के रीड अनुरोधों से हटाएँ।** जिस रीड अनुरोध का `select` किसी प्रोजेक्ट के SMTP कॉन्फ़िगरेशन के `password`, `clientSecret`, `amazonSesSecretAccessKey`, `sendgridApiKey`, `mailgunApiKey`, `postmarkServerToken` या `resendApiKey`, या किसी कस्टम डोमेन के `customCertificateKey` का नाम लेता है, उसे अस्वीकार कर दिया जाता है। API कुंजी केवल उसी अनुरोध के जवाब में दिखती है जो उसे बनाता या रीसेट करता है।
4. **अगर सर्वर किसी प्रॉक्सी के ज़रिए इंटरनेट तक पहुँचता है, तो प्रॉक्सी को अपने पहचान प्रदाता, कैलेंडर, MCP सर्वर और बैकअप स्टोरेज तक पहुँचने दें।** OIDC सिंगल साइन-ऑन, बाहरी कैलेंडर, MCP सर्वर और बैकअप अब `HTTPS_PROXY`, `HTTP_PROXY` या `ALL_PROXY` में सेट प्रॉक्सी का इस्तेमाल करते हैं, जैसे सर्वर के HTTP पर होने वाले दूसरे कनेक्शन करते हैं। जिन होस्ट तक प्रॉक्सी नहीं पहुँच सकता, जैसे आपके अपने नेटवर्क पर कोई Keycloak, Exchange सर्वर या MinIO, उन्हें `NO_PROXY` में लिखें। [अन्य आउटबाउंड कनेक्शन](/docs/self-hosted/private-network-access#अन्य-आउटबाउंड-कनेक्शन) देखें।
5. **उन आने वाले अनुरोध मॉनिटर के मानदंड जाँचें जिनके भेजने वाले सादा टेक्स्ट भेजते हैं।** 15 ऐसी `text/plain` body को, जो JSON नहीं है, उसके टेक्स्ट के रूप में पढ़ता है, जबकि 14 उसे `{}` के रूप में पढ़ता था, इसलिए डिफ़ॉल्ट मानदंडों के तहत ऐसा मॉनिटर तब ऑफ़लाइन हो जाता है, और एक घटना खोलता है, जब टेक्स्ट में `error` हो: `backup failed: error 42`, पर `0 errors` भी। वर्कफ़्लो की अनुरोध body भी अब यही टेक्स्ट होती है। [अनुरोध body भेजना](/docs/monitor/incoming-request-monitor#अनुरोध-body-भेजना) देखें।
6. **निजी घटनाओं, अलर्ट और एपिसोड की स्वामी टीमों को वे अनुमतियाँ दें जिनसे उनके सदस्य पेज करते हैं और रनबुक चलाते हैं, और वर्कफ़्लो को निजी रिकॉर्ड से हटाएँ।** किसी निजी रिकॉर्ड के बारे में पेज करना, उस पर रनबुक चलाना और OneUptime AI द्वारा उसके लिए सुझाए गए सुधार पर कार्रवाई करना अब अपनी अनुमति उसकी स्वामी टीमों और उसके स्वामी के रूप में नामित लोगों से लेते हैं, और वर्कफ़्लो के चरण अब किसी निजी रिकॉर्ड को न देखते हैं, न बदलते हैं। [15 में अन्य बदलाव](#15-में-अन्य-बदलाव) देखें।
7. **14 के हर सर्वर को जल्द बदलें।** 15 पर अपग्रेड किसी प्रोजेक्ट के ईमेल, चैट ऐप और वेबहुक के लिए सहेजे गए क्रेडेंशियल, और कस्टम डोमेन की प्रमाणपत्र कुंजियों को उसी जगह एन्क्रिप्ट करता है (14.1 से पहले की किसी 14 रिलीज़ से, सर्वर के अपने ईमेल, SMS और कॉल क्रेडेंशियल भी, और 14.0.56 से पहले की रिलीज़ से किसी प्रोजेक्ट का Twilio ऑथ टोकन)। इस बीच अभी भी चल रहा 14 का सर्वर उन्हें टूटे हुए मान पढ़ता है, इसलिए जब तक उसे बदला न जाए, वह जो ईमेल, SMS, कॉल, चैट संदेश और वेबहुक भेजता है वे विफल होते हैं, और वह जो कस्टम डोमेन परोसता है उसका HTTPS विफल हो सकता है: Kubernetes पर पुराने पॉड तब तक जवाब देते हैं जब तक नए तैयार न हों, और `migrate.hook: true` के साथ सारे माइग्रेशन के दौरान भी। 14 पर वापस जाने पर सर्वर उन्हें नहीं पढ़ सकता: अपग्रेड से पहले लिया गया बैकअप रिस्टोर करें, या उन्हें फिर से डालें।

### 15 में अन्य बदलाव

ये अपग्रेड के बाद OneUptime के व्यवहार को बदलते हैं। अगर आप मास्टर API कुंजी, प्रोजेक्ट API कुंजियों या Terraform, या निजी घटनाओं, अलर्ट और एपिसोड का उपयोग करते हैं, तो इन्हें पढ़ें।

:::details 15 में अन्य बदलाव पढ़ें
- **मास्टर API कुंजी हैश के रूप में सहेजी जाती है, और केवल बनाते समय दिखाई जाती है।** इस कुंजी के पास हर प्रोजेक्ट पर root पहुँच है, और इसे वैसे ही सहेजा जाता था जैसे लिखा गया था, इसलिए डेटाबेस डंप या बैकअप में एक काम करने वाली कुंजी होती थी। अब केवल इसका हैश सहेजा जाता है, और अपग्रेड आपके पास मौजूद कुंजी को हैश कर देता है: इसका उपयोग करने वाली स्क्रिप्ट और इंटीग्रेशन बिना किसी बदलाव के काम करते रहते हैं। **एडमिन डैशबोर्ड > सेटिंग्स > API कुंजी** अब कुंजी नहीं दिखाता: यह बताता है कि कोई कुंजी सेट है या नहीं, और **कुंजी बनाएँ** या **कुंजी रीसेट करें** नई कुंजी एक बार दिखाता है, ताकि आप उसी समय उसे कॉपी कर लें। अगर आप कुंजी को सीक्रेट मैनेजर में रखने के बजाय उस पेज से पढ़ते हैं, तो अपग्रेड करने से पहले उसे कॉपी कर लें: उसके बाद **कुंजी रीसेट करें** एक नई कुंजी बनाता है, और पुरानी काम करना बंद कर देती है। नई कुंजी तुरंत काम करती है, और **सक्षम** उसे बंद कर देता है। API अब `masterApiKey` वापस नहीं देता, और उसके ज़रिए लिखी गई कुंजी अस्वीकार करता है। किसी पुराने रिलीज़ पर वापस जाने पर पेज कुंजी का हैश दिखाता है, जो कुंजी नहीं है: वहाँ एक नई कुंजी जनरेट करें।
- **किसी प्रोजेक्ट की API कुंजियाँ हैश के रूप में सहेजी जाती हैं, और हर कुंजी केवल बनाते समय दिखाई जाती है।** कुंजी वैसे ही सहेजी जाती थी जैसे लिखी गई थी, इसलिए डेटाबेस डंप या बैकअप में हर प्रोजेक्ट की एक काम करने वाली कुंजी होती थी। अब केवल उसका हैश सहेजा जाता है, और अपग्रेड आपके पास मौजूद कुंजियों को हैश कर देता है: उनसे साइन इन करने वाली स्क्रिप्ट, इंटीग्रेशन और Terraform कॉन्फ़िगरेशन बिना किसी बदलाव के काम करते रहते हैं। **प्रोजेक्ट सेटिंग्स → उन्नत → API कुंजियाँ** नई कुंजी को बनाते या रीसेट करते समय एक बार दिखाता है, ताकि आप उसी समय उसे कॉपी कर लें, और उसकी जगह बताता है कि हर कुंजी किन अक्षरों पर खत्म होती है। API अब कुंजी वापस नहीं पढ़ता: बनाने का जवाब उसे एक बार देता है, और `POST /api-key/:id/reset-key` नई कुंजी बनाता है। अगर Terraform या OpenTofu आपकी API कुंजियाँ संभालता है, तो सर्वर के साथ प्रदाता भी अपग्रेड करें: वह बनाने के जवाब से `api_key` को state में रखता है, जबकि पुराना प्रदाता अगले refresh पर उसे खाली कर देता है, और import की गई कुंजी में, `oneuptime_api_key` डेटा स्रोत की तरह, कोई कुंजी नहीं होती। अपग्रेड के दौरान अब भी चल रहा पिछले रिलीज़ का सर्वर कुंजियों के हैश होते ही उन्हें अस्वीकार करता है, जब तक उसे बदला नहीं जाता। किसी पुराने रिलीज़ पर वापस जाने पर हर कुंजी की जगह एक नई कुंजी आ जाती है, जो उसके पेज पर दिखती है: उसे वहाँ दें जहाँ पुरानी कुंजी इस्तेमाल होती थी।
- **किसी निजी रिकॉर्ड के बारे में जो किया जाता है, वह भी उसके स्वामियों पर चलता है, और वर्कफ़्लो निजी रिकॉर्ड पर काम नहीं करते।** किसी निजी घटना, अलर्ट या एपिसोड के बारे में किसी को पेज करना (**ऑन-कॉल नीति निष्पादित करें**, **अभी बुलाएँ**, और Slack, Microsoft Teams, Mattermost या OneUptime AI से पेज करना), उससे जुड़ी कोई रनबुक शुरू करना या उस रन को आगे बढ़ाना, और OneUptime AI द्वारा उसके लिए सुझाए गए सुधार को स्वीकृत करना, आज़माकर चलाना या खारिज करना अब अपनी अनुमति उसकी स्वामी टीमों, उसके स्वामी के रूप में नामित लोगों, या प्रोजेक्ट स्वामियों और प्रोजेक्ट एडमिन से लेते हैं, जैसे उसमें बदलाव लेता है। बाकी सभी को कारण के साथ मना किया जाता है, और रिकॉर्ड के पेज पर वे बटन कारण बताते हुए लॉक रहते हैं। उसकी ऑन-कॉल नीति के रन, रनबुक रन और सुधार, और उसके बारे में ईमेल, SMS, कॉल, पुश सूचनाओं, WhatsApp, Telegram, Slack और Microsoft Teams संदेशों, वेबहुक और AI अनुरोधों के लॉग अब केवल वही पढ़ते हैं जो उसे पढ़ सकते हैं। वर्कफ़्लो के चरण अब किसी निजी रिकॉर्ड या उससे जुड़ी किसी चीज़ को न देखते हैं, न बदलते हैं, और कोई वर्कफ़्लो अब ऐसे रिकॉर्ड पर शुरू नहीं होता। निजी रिकॉर्ड की स्वामी टीमों को पेज करने और रनबुक की वे अनुमतियाँ दें जिनसे उनके सदस्यों को काम करना चाहिए, और जो वर्कफ़्लो निजी रिकॉर्ड के साथ करता था उसे किसी व्यक्ति को, या रिकॉर्ड के अपने ऑन-कॉल और सूचना नियमों को सौंपें। देखें [निजी घटनाएँ, अलर्ट और एपिसोड](/docs/permissions/index#निजी-घटनाएँ-अलर्ट-और-एपिसोड)।
- **रनबुक रन और सुधार अपनी घटना या अलर्ट के साथ हटते हैं, और दूसरे रिकॉर्ड किसी निजी रिकॉर्ड को केवल उन्हें दिखाते हैं जो उसे पढ़ सकते हैं।** अब किसी घटना या अलर्ट को हटाने पर, उसे किसी भी तरह हटाया जाए, उसके नोट, ऑन-कॉल नीति के रन और लॉग की तरह उसके रनबुक रन और OneUptime AI द्वारा उसके लिए सुझाए गए सुधार भी हट जाते हैं। अपग्रेड उन रनबुक रन और सुधारों को हटाता है जो पहले ही अपनी घटना या अलर्ट के बाद भी बचे रह गए थे: हर वह सुधार जो न किसी घटना का नाम लेता है न किसी अलर्ट का, उन सुधारों द्वारा शुरू किए गए रन, और किसी रनबुक नियम या स्वचालित सुधार द्वारा शुरू किए गए वे रन जो किसी घटना, अलर्ट या रखरखाव इवेंट का नाम नहीं लेते। जो रिकॉर्ड किसी निजी घटना, अलर्ट या एपिसोड का नाम लेता है पर उसका हिस्सा नहीं है, जैसे Data Security की कोई समस्या, सुरक्षा केस, फ़ॉर्म सबमिशन या सेशन रीप्ले, वह अब उसका शीर्षक और अन्य फ़ील्ड केवल उन्हें दिखाता है जो उसे पढ़ सकते हैं। किसी निजी रिकॉर्ड से जुड़े रनबुक रन या सुधार के लिए Runner ने जो कमांड चलाए, उन्हें उनके आउटपुट के साथ अब केवल वही पढ़ सकते हैं जो उस रिकॉर्ड को पढ़ सकते हैं, और हटाए गए सुधार के कमांड केवल प्रोजेक्ट स्वामी और प्रोजेक्ट एडमिन पढ़ सकते हैं। OneUptime AI ने किसी चैट के लिए जो कमांड चलाए, उन्हें अब केवल वही पढ़ सकता है जिसने पूछा था, और किसी निजी रिकॉर्ड के बारे में जांच के कमांड केवल वे पढ़ सकते हैं जो उस रिकॉर्ड को पढ़ सकते हैं। देखें [निजी घटनाएँ, अलर्ट और एपिसोड](/docs/permissions/index#निजी-घटनाएँ-अलर्ट-और-एपिसोड)।
:::

## OneUptime 13 → 14 से अपग्रेड करना

OneUptime 14 ऐप को दो संस्करणों में बाँटता है, और आप जो इमेज पुल करते हैं वही तय करती है कि आप कौन-सा चलाते हैं। **Community Edition** (Apache-2.0, `release` और `<version>` टैग) में SAML SSO, OpenID Connect, ग्लोबल SSO और "Require SSO to sign in" शामिल हैं। इसमें रिपॉजिटरी की `ee/` डायरेक्टरी नहीं होती, इसलिए SCIM प्रोविजनिंग, टीम अनुपालन सेटिंग्स, ऑडिट लॉग, एडमिन के **Health** डैशबोर्ड और एडमिन का **Query Console** उस इमेज में बिल्कुल नहीं हैं। **Enterprise Edition** (`enterprise-release` और `enterprise-<version>` टैग) में ये सब होते हैं, और यह चलते समय Enterprise लाइसेंस जाँचता है, जो OneUptime 13 ने कभी नहीं किया। सिंगल साइन-ऑन उस लाइसेंस पर निर्भर नहीं करता।

ऊपर दिया गया [Community और Enterprise Edition इमेज](#community-और-enterprise-edition-इमेज) इस बदलाव का संदर्भ है: हर संस्करण में क्या है, हर डिप्लॉयमेंट तरीके पर क्या सेट करना है, और लाइसेंस क्या करता है। यह खंड स्वयं अपग्रेड है। 13 से अपग्रेड करें — अगर आप अभी 12 पर हैं, तो पहले 12 → 13 करें।

किसी भी संस्करण पर कुछ नहीं हटाया जाता। सिंगल साइन-ऑन दोनों पर एक जैसा काम करता है: आपका SSO और OIDC कॉन्फ़िगरेशन और आपकी "Require SSO to sign in" सेटिंग्स जैसी हैं वैसी ही बनी रहती हैं। आपका SCIM कॉन्फ़िगरेशन और अब तक दर्ज किए गए ऑडिट लॉग डेटाबेस में रहते हैं। Community Edition बस उन्हें नहीं देता, और किसी भी दिशा में संस्करण बदलने के लिए किसी माइग्रेशन की ज़रूरत नहीं होती।

### आपको क्या करना होगा

1. **तय करें कि यह इंस्टॉल कौन-सा संस्करण चलाएगा।** अगर आप SCIM प्रोविजनिंग, टीम अनुपालन सेटिंग्स या ऑडिट लॉग का उपयोग करते हैं, या आपको एडमिन के **Health** डैशबोर्ड चाहिए, तो वह Enterprise Edition है। अन्यथा यहाँ किसी फ़ैसले की ज़रूरत नहीं: Community Edition वही है जो आपके पास पहले से है, और इसमें SAML SSO और OpenID Connect शामिल हैं।
2. **Helm पर, अपनी values फ़ाइल में संस्करण सेट करें:** `image.type: enterprise-edition` (डिफ़ॉल्ट `community-edition` है)। `image.tag` को न छेड़ें — चार्ट `enterprise-` प्रीफ़िक्स ख़ुद जोड़ता है, इसलिए `image.tag: release` `oneuptime/app:enterprise-release` पुल करता है। यह मान नया नहीं है। अगर आप पहले से `enterprise-edition` चला रहे हैं, तो कुछ भी बदलने की ज़रूरत नहीं: आप जो टैग पहले से पुल करते हैं उसमें अब `ee/` शामिल है।
3. **Docker Compose पर, `config.env` में `APP_TAG=enterprise-release` सेट करें** (या किसी रिलीज़ को पिन करने के लिए `enterprise-<version>`)। `APP_TAG=release` Community इमेज है। यही एक चीज़ है जो 13 वाले इंस्टॉल को रोकती है: 13 पर Compose का Enterprise इंस्टॉल `APP_TAG=release` और साथ में `IS_ENTERPRISE_EDITION=true` होता था, और यह संयोजन अब SCIM प्रोविजनिंग और ऑडिट लॉगिंग चुपचाप रुके हुए Community Edition के रूप में चालू होने के बजाय **शुरू होने से इनकार करता है**। जब तक `IS_ENTERPRISE_EDITION=true` है, `npm run update` आपके लिए `APP_TAG` को फिर से लिखता है (`release` बन जाता है `enterprise-release`, पिन किया गया `13.0.8` बन जाता है `enterprise-13.0.8`) और बताता है कि उसने क्या बदला। अगर आप इसके बजाय इमेज हाथ से पुल करते हैं, तो पहले `APP_TAG` ख़ुद सेट करें।
4. **Enterprise Edition पर, लाइसेंस सक्रिय करें।** बिना लाइसेंस वाले इंस्टॉल को 14 दिन का ट्रायल मिलता है, जो Enterprise Edition के उसके पहले स्टार्ट से गिना जाता है — अपग्रेड के लिए यह वह दिन है जब आप अपग्रेड करते हैं, न कि वह दिन जब आपने पहली बार OneUptime इंस्टॉल किया था। मास्टर एडमिन इसे एडमिन डैशबोर्ड में सेटिंग्स > लाइसेंस से सक्रिय करता है; एयर-गैप्ड इंस्टॉल इसके बजाय हस्ताक्षरित टोकन से सक्रिय करते हैं। [लाइसेंसिंग](/docs/self-hosted/enterprise#लाइसेंसिंग) देखें।
5. **अगर यह इंस्टॉल Community Edition चलाएगा और आपका पहचान प्रदाता SCIM के ज़रिए उपयोगकर्ताओं को डिप्रोविजन करता है, तो अपग्रेड से पहले देख लें कि किसके पास एक्सेस है।** SCIM डिप्रोविजनिंग रुक जाती है, इसलिए जिन लोगों को आप अपने पहचान प्रदाता में हटाते हैं उनके OneUptime खाते बने रहते हैं, और जब तक "Require SSO to sign in" उन पर लागू नहीं होता, ऐसे खाते के मेलबॉक्स तक अब भी पहुँच रखने वाला कोई भी व्यक्ति "पासवर्ड भूल गए" से पासवर्ड सेट करके साइन इन कर सकता है। पहले उन उपयोगकर्ताओं को हटाएँ: [Enterprise से Community पर जाना](/docs/self-hosted/enterprise#enterprise-से-community-पर-जाना)।
6. **अगर आप Ping, Port या SSL मॉनिटर से IPv6 पतों की निगरानी करते हैं, तो अपग्रेड के बाद उन मॉनिटर को दोबारा सहेजें।** 14 से पहले सहेजे गए गंतव्य कटे हुए रूप में संग्रहीत हो सकते हैं — [IPv6 Ping, Port और SSL मॉनिटर](#ipv6-ping-port-और-ssl-मॉनिटर) देखें।
7. **अगर OneUptime AI आपकी रिपॉजिटरी में कोड सुधारता है, तो ग्लोबल Runner को चालू रखें।** अब वह वे AI कोड सुधार करता है जो साझा Runner करता था, और Docker Compose की `runner` सेवा और चार्ट का `runner` डिप्लॉयमेंट अब नहीं हैं। अगर आपने `GLOBAL_RUNNER_REPLICAS=0` या `globalRunner.enabled: false` सेट किया है, तो उसे फिर से चालू करें, या उन रिपॉजिटरी के लिए Code में [अपना खुद का Runner चुनें](/docs/ai/ai-agent#रिपॉजिटरी-का-runner-चुनें)। Helm पर, अपनी values से `runner:` हटाएँ और `runner.keda` को `globalRunner.keda` में ले जाएँ।

### संस्करण: क्या बदला, और क्या नहीं

| | 13 तक | 14 से |
| --- | --- | --- |
| एंटरप्राइज़ कोड | हर इमेज में; `IS_ENTERPRISE_EDITION=true` इसे चालू करता था | `ee/` में, और केवल `enterprise-` इमेज में |
| Helm चयनकर्ता | `image.type` | `image.type` — अपरिवर्तित, लेकिन इमेज अब अलग हैं |
| Compose चयनकर्ता | `IS_ENTERPRISE_EDITION=true` | `APP_TAG=enterprise-release` |
| Enterprise लाइसेंस | चलते समय कभी नहीं जाँचा जाता था | स्टार्टअप पर और दिन में एक बार जाँचा जाता है |
| SSO और OIDC एंडपॉइंट | दोनों संस्करणों में वही पथ | दोनों संस्करणों में वही पथ, लाइसेंस की स्थिति चाहे जो हो |
| SCIM एंडपॉइंट | दोनों संस्करणों में वही पथ | Enterprise पर वही पथ; Community पर `404` |
| आपका एंटरप्राइज़ कॉन्फ़िगरेशन | संग्रहीत, लागू | दोनों स्थितियों में संग्रहीत, Enterprise पर लागू |

एक माइग्रेशन चलता है: एक-पंक्ति वाली `GlobalConfig` तालिका पर एक nullable `enterpriseEditionFirstSeenAt` कॉलम, जो तुरंत हो जाता है। कोई ClickHouse माइग्रेशन नहीं है, कुछ भी ड्रॉप नहीं होता, और किसी भी दिशा में संस्करण बदलने के लिए किसी माइग्रेशन की ज़रूरत नहीं होती।

### Enterprise Edition पर लाइसेंस की समयरेखा

- **बिना लाइसेंस वाला इंस्टॉल** 14 दिन का ट्रायल चलाता है, जो Enterprise Edition के पहले स्टार्ट से गिना जाता है। इस दौरान हर एंटरप्राइज़ सुविधा काम करती है, और ट्रायल समाप्त होने से पहले संस्करण लेबल चेतावनी देता है। ट्रायल मूल्यांकन के लिए है: Enterprise Edition के प्रोडक्शन उपयोग के लिए OneUptime Enterprise License के तहत सब्सक्रिप्शन ज़रूरी है।
- **जिस लाइसेंस की अवधि समाप्त हो जाती है** उसे समाप्ति तिथि से 30 दिन की ग्रेस अवधि मिलती है, जिसके दौरान हर एंटरप्राइज़ सुविधा काम करती है और संस्करण लेबल चेतावनी देता है।
- **ट्रायल के बाद, या उस ग्रेस अवधि के बाद**, जब तक लाइसेंस सक्रिय नहीं होता: आपके पहचान प्रदाता के SCIM अनुरोध अस्वीकार किए जाते हैं और ऑडिट लॉगिंग रिकॉर्ड करना बंद कर देती है। एंटरप्राइज़ कॉन्फ़िगरेशन केवल-पढ़ने योग्य हो जाता है — आप अब भी इसे देख और हटा सकते हैं और SCIM बेयरर टोकन रीसेट कर सकते हैं, जो किसी घटना के दौरान ज़रूरी होता है — और एडमिन के Health डैशबोर्ड और Query Console लॉक हो जाते हैं।
- **कुछ भी नहीं हटाया जाता, और मुख्य मॉनिटरिंग कभी प्रभावित नहीं होती।** मॉनिटर, अलर्ट, घटनाएँ, ऑन-कॉल, स्थिति पृष्ठ और टेलीमेट्री लाइसेंस के दायरे से बाहर हैं, और साइन-इन भी: SSO और OIDC साइन-इन, "Require SSO to sign in" और हर उपयोगकर्ता के लिए पासवर्ड साइन-इन, मास्टर एडमिन सहित, हर लाइसेंस स्थिति में एक जैसा काम करते हैं। लाइसेंस सक्रिय करने से SCIM प्रोविजनिंग और ऑडिट लॉगिंग आपके पास पहले से मौजूद कॉन्फ़िगरेशन के साथ, बिना रीस्टार्ट के, वापस आ जाती है।
- **आपके पास पहले से मौजूद लाइसेंस कुंजी स्वीकार की जाती है**, एक "unverified" लाइसेंस के रूप में: इसकी समाप्ति तिथि और सीट सीमा वही होती है जो लाइसेंस सर्वर इस इंस्टॉल को पहले ही बता चुका है, और उस समाप्ति के बाद इसे भी 30 दिन की वही ग्रेस अवधि मिलती है। अब से जारी किए जाने वाले लाइसेंस हस्ताक्षरित होते हैं और ऐप ख़ुद उनका सत्यापन करता है। इस अपग्रेड के लिए आपको नई कुंजी की ज़रूरत नहीं है।
- **ऐसी कुंजी जिसकी समाप्ति इस इंस्टॉल ने कभी दर्ज नहीं की** रुकने के बजाय ट्रायल के दौरान काम करती रहती है। लाइसेंस सर्वर कुंजी और समाप्ति तिथि अलग-अलग लिखता है, इसलिए किसी इंस्टॉल के पास ऐसी कुंजी हो सकती है जिसकी समाप्ति उसे कभी बताई ही नहीं गई। ऐसे इंस्टॉल के साथ ठीक बिना लाइसेंस वाले इंस्टॉल जैसा व्यवहार किया जाता है: Enterprise Edition के पहले स्टार्ट से गिने गए 14 दिन के ट्रायल के दौरान हर एंटरप्राइज़ सुविधा काम करती है, और ट्रायल के बाद वही चीज़ें रुकती हैं जो ऊपर बताई गई हैं। जब तक लाइसेंस इस स्थिति में है, सीट सीमा लागू नहीं की जाती, क्योंकि इस इंस्टॉल के पास मौजूद लाइसेंस रिकॉर्ड पहले से ही अधूरा है। मास्टर एडमिन का सेटिंग्स > लाइसेंस से लाइसेंस फिर से सक्रिय करना, या दैनिक लाइसेंस सिंक का oneuptime.com से समाप्ति तिथि लाना, बिना रीस्टार्ट के इसे ठीक कर देता है।

पूरी स्थिति तालिका के लिए [जब लाइसेंस समाप्त हो जाए या न हो](/docs/self-hosted/enterprise#जब-लाइसेंस-समाप्त-हो-जाए-या-न-हो) देखें।

### Docker Compose: इमेज टैग चुनें

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **जब तक `IS_ENTERPRISE_EDITION=true` है, `npm run update` `APP_TAG` को बदल देता है**, उसी रिलीज़ की Enterprise इमेज पर, और बताता है कि उसने क्या बदला। यह आपकी टिप्पणियाँ और कोटेशन बनाए रखता है, जो `APP_TAG` पहले से `enterprise-` टैग है उसे नहीं छेड़ता, और दूसरी बार चलाने पर कुछ नहीं बदलता।
- **इमेज हाथ से पुल करने पर यह कदम छूट जाता है**, और तब ऐप स्टार्टअप पर एक त्रुटि के साथ बाहर निकल जाता है जो ठीक-ठीक बताती है कि क्या सेट करना है: Enterprise Edition बनाए रखने के लिए `APP_TAG=enterprise-<version>`, या Community Edition चलाने के लिए `IS_ENTERPRISE_EDITION=false`।
- **जानबूझकर Community Edition पर जाने के लिए**, `APP_TAG=release` और `IS_ENTERPRISE_EDITION=false` सेट करें। अगर आपका पहचान प्रदाता SCIM के ज़रिए उपयोगकर्ताओं को डिप्रोविजन करता है, तो पहले ऊपर का बिंदु 5 पढ़ें।
- इस रिलीज़ के लिए `config.env` में और कुछ नहीं बदलना है।

### Helm: इमेज प्रकार चुनें

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **जो इंस्टॉल पहले से `image.type: enterprise-edition` पर है, उसे values में कोई बदलाव नहीं चाहिए।** चार्ट लंबे समय से टैग में प्रीफ़िक्स जोड़ता आया है; नया यह है कि `enterprise-` इमेज में `ee/` शामिल है। इस रिलीज़ से, ऊपर दी गई समयरेखा के अनुसार, उस पर लाइसेंस लागू होता है।
- **`image.tag: release` डिफ़ॉल्ट है**, इसलिए फ़्लोटिंग टैग पर छोड़ा गया चार्ट अपने अगले अपग्रेड पर values में कोई भी बदलाव किए बिना 14 पर चला जाता है। अगर उस इंस्टॉल में `community-edition` पर SCIM कॉन्फ़िगर है, तो उसी अपग्रेड में `image.type: enterprise-edition` सेट करें।
- **`IS_ENTERPRISE_EDITION` अब भी चार्ट द्वारा दिया जाता है**, `image.type` से निकाला जाता है ताकि दोनों कभी असहमत न हों। यह किसी चीज़ को नियंत्रित नहीं करता। Community इमेज पर `extraEnv` के ज़रिए इसे `true` करने से केवल ऐप शुरू होने से इनकार करता है। चार्ट के ज़रिए `ONEUPTIME_EDITION` कभी सेट न करें।
- **चार्ट के प्रोब फिर से `probes.<key>.allowPrivateNetworkMonitors` का पालन करते हैं** ([#3879](https://github.com/OneUptime/oneuptime/issues/3879))। जब तक आप इसे सेट नहीं करते, कुछ नहीं बदलता — इसका डिफ़ॉल्ट अब भी `false` है — और यह इंस्टेंस के हर प्रोजेक्ट के मॉनिटर पर लागू होता है, क्योंकि चार्ट के प्रोब ग्लोबल प्रोब होते हैं। आप चाहे जो सेट करें, लूपबैक, लिंक-लोकल और `169.254.169.254` ब्लॉक रहते हैं।

### 14 में अन्य बदलाव

ये अपग्रेड के बाद OneUptime के व्यवहार को बदलते हैं, और ज़्यादातर के लिए कुछ करने की ज़रूरत नहीं है। अगर आप एकल अनुमतियों से बनी कस्टम भूमिकाओं या API कुंजियों, घटना, अलर्ट या रखरखाव की कस्टम स्थितियों, Terraform या API, SSO, या Slack और Microsoft Teams ऐप का उपयोग करते हैं, या आपके सर्वर पर काम करने वाला मेल सर्वर नहीं है, तो इन्हें पढ़ें।

:::details 14 में अन्य बदलाव पढ़ें
- **OTLP इनजेस्ट किसी बैच की पुष्टि तभी करता है जब क्यू उसे स्वीकार कर ले।** 13 पहले `200` का जवाब देता था और बाद में क्यू में डालता था, इसलिए जिस बैच को क्यू अस्वीकार करती थी वह चुपचाप खो जाता था। 14 इसके बजाय `Telemetry queue unavailable. Please retry.` के साथ `503` का जवाब देता है, और gRPC एंडपॉइंट `UNAVAILABLE` लौटाता है; दोनों दोबारा कोशिश योग्य हैं, और एक्सपोर्टर दोबारा कोशिश करते हैं। यह लॉग, मेट्रिक्स, ट्रेस और प्रोफ़ाइल पर लागू होता है। कुछ करने की ज़रूरत नहीं है, लेकिन जहाँ पहले डेटा ग़ायब हो जाता था वहाँ अब एक्सपोर्टर की ओर से दोबारा कोशिशें और क्यू का बैकप्रेशर दिखाई देता है — अगर आप इनजेस्ट क्षमता का आकार तय करते हैं तो यह जानने योग्य है।
- **एडमिन डैशबोर्ड के Health डैशबोर्ड और Query Console के लिए Enterprise Edition चाहिए**, साथ ही PostgreSQL और Valkey के स्वास्थ्य अलर्ट के लिए भी। 13 पर ये केवल `IS_ENTERPRISE_EDITION=true` से मिल जाते थे, इसलिए जिन Community इंस्टॉल ने इनका उपयोग किया, उनके लिए यह एक दिखने वाला नुकसान है। ClickHouse क्षमता मॉनिटरिंग और प्रूनिंग, माइग्रेशन स्थिति, ग्लोबल प्रोब और सपोर्ट बंडल दोनों संस्करणों में हैं।
- **प्रोब के प्रॉक्सी के ज़रिए किसी IP पते तक पहुँचने वाले HTTPS मॉनिटर फिर से काम करते हैं।** प्रोब पहले IP को TLS सर्वर नाम के रूप में भेजता था, जो मान्य सर्वर नाम नहीं है और जिसे Node सीधे अस्वीकार कर देता है, इसलिए `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` वाले ग्लोबल प्रोब से `https://<private IP>` पर चलने वाला मॉनिटर अपने हैंडशेक में विफल हो जाता था। प्रोब अब IP लक्ष्य के लिए सर्वर नाम छोड़ देता है और प्रमाणपत्र को स्वयं IP के विरुद्ध जाँचता है। होस्टनेम लक्ष्य अपरिवर्तित हैं।
- **`oneuptime` CLI अपना असली संस्करण बताता है**, `--version` के लिए किसी प्लेसहोल्डर के बजाय।
- **नया अलर्ट या एपिसोड उसी स्थिति में शुरू होता है जो उसका क्रिएट बताता है।** API, Terraform (`current_alert_state_id`, `current_incident_state_id`) और वर्कफ़्लो उस स्थिति को बता सकते हैं जिसमें कोई अलर्ट, अलर्ट एपिसोड या घटना एपिसोड शुरू होता है, जैसा कि डैशबोर्ड का **प्रारंभिक स्थिति** फ़ील्ड करता है। पहले, वह स्थिति प्रोजेक्ट की निर्माण स्थिति से बदल दी जाती थी; जिस Terraform कॉन्फ़िगरेशन ने इसे सेट किया, उसे योजना से अलग मान वापस मिलता था। जो क्रिएट कोई स्थिति नहीं बताता वह अब भी निर्माण स्थिति में शुरू होता है, और किसी दूसरे प्रोजेक्ट की स्थिति अस्वीकार कर दी जाती है। [नया रिकॉर्ड किस स्थिति में शुरू होता है](/docs/api-reference/api-reference#वह-स्थिति-जिसमें-नया-रिकॉर्ड-शुरू-होता-है) देखें।
- **जो रिकॉर्ड पहले से स्वीकार किया हुआ या सुलझाया हुआ बनाया जाता है, वह किसी को पेज नहीं करता।** किसी बाद की स्थिति में बनाई गई घटना, अलर्ट या एपिसोड — **प्रारंभिक स्थिति**, किसी टेम्पलेट की प्रारंभिक स्थिति, API, Terraform या वर्कफ़्लो के ज़रिए — अब अपनी ऑन-कॉल नीतियाँ नहीं चलाता; इसके बजाय उसकी फ़ीड यह बताती है। सुलझाया हुआ बनाया गया रिकॉर्ड अब किसी एपिसोड में समूहित भी नहीं होता, उसका सुधार नहीं किया जाता, OneUptime AI उसकी जाँच नहीं करता, और उसे Slack या Microsoft Teams चैनल नहीं मिलता, और सुलझाई हुई बनाई गई घटना अपने मॉनिटर की स्थिति और मॉनिटरिंग को नहीं छेड़ती और कोई SLA शुरू नहीं करती। स्वीकार किया हुआ बनाया गया रिकॉर्ड अपना SLA पहले से प्रतिक्रिया दिए हुए के रूप में शुरू करता है। निर्माण स्थिति में बनाए गए रिकॉर्ड, जैसे मॉनिटर द्वारा खोला गया हर रिकॉर्ड, अपरिवर्तित हैं। [पहले से स्वीकार या सुलझाई हुई घोषित](/docs/incidents/declaring-incidents#पहले-से-स्वीकार-या-सुलझी-हुई-घोषित) देखें।
- **आपकी सुलझाई गई स्थिति के बाद की स्थिति हर जगह सुलझाई हुई गिनी जाती है।** कोई घटना, अलर्ट या एपिसोड जो ऐसी स्थिति में है जिसे आपने सुलझाई गई स्थिति के बाद रखा है — मान लीजिए **सुलझाया गया** के नीचे एक **Closed** स्थिति — पहले कुछ जगहों पर सुलझाया हुआ और कुछ जगहों पर खुला गिना जाता था। अब ये सभी एक ही नियम पूछते हैं: प्रोजेक्ट की सुलझाई गई स्थिति, और उसके बाद की हर स्थिति, सुलझाई हुई है। ऐसी स्थिति वाले रिकॉर्ड **सक्रिय घटनाएं** और **सक्रिय अलर्ट** सूचियों और उनकी साइड-मेनू गिनतियों, डैशबोर्ड पर घटना और अलर्ट सूचियों, सक्रिय एपिसोड और मोबाइल ऐप की खुले रिकॉर्ड की सूचियों से हट जाते हैं; Slack और Microsoft Teams सारांश उन्हें सुलझाया हुआ गिनते हैं, और स्थिति पृष्ठ की टाइमलाइन ऐसी पंक्ति को सुलझाई हुई दिखाती है। कोई मॉनिटर या SLO बर्न-रेट नियम जिसकी घटना या अलर्ट ऐसी स्थिति में है, अगली बार ट्रिगर होने पर नया खोलता है, जहाँ पहले वह पुराने को अब भी खुला मान लेता था। किसी घटना को सीधे ऐसी स्थिति में ले जाना उसे वैसे ही सुलझाता है जैसे **सुलझाया गया** करता है, और उसे **सुलझाया गया** से आगे ले जाना अब किसी एपिसोड को फिर से नहीं खोलता या घटना के लिए नया SLA शुरू नहीं करता। जिन प्रोजेक्ट की सभी कस्टम स्थितियाँ सुलझाई गई स्थिति से ऊपर हैं, उन्हें कोई बदलाव नहीं दिखता। [सक्रिय घटनाओं की सूची](/docs/incidents/states-and-severities#सक्रिय-घटनाओं-की-सूची) देखें।
- **आपकी स्वीकार की गई स्थिति के बाद की स्थिति हर जगह स्वीकार की हुई गिनी जाती है।** कोई घटना, अलर्ट या एपिसोड जो ऐसी स्थिति में है जिसे आपने अपनी स्वीकार की गई और सुलझाई गई स्थितियों के बीच रखा है — मान लीजिए **स्वीकार किया गया** के नीचे एक **Investigating** स्थिति — पहले से ही ऑन-कॉल पेजिंग रोक देता था, लेकिन मोबाइल ऐप और Microsoft Teams अब भी उसके लिए **Acknowledge** देते थे, और उस स्थिति में किसी अलर्ट या एपिसोड को स्वीकार करना (Teams, Slack या किसी ऑन-कॉल पेज से) उसे वापस **स्वीकार किया गया** में ले जाता था। अब ये सभी एक ही नियम पूछते हैं: प्रोजेक्ट की स्वीकार की गई स्थिति, उसके बाद की हर स्थिति, और सुलझाई गई स्थिति स्वीकार की हुई गिनी जाती है। ऐसे रिकॉर्ड के लिए अब कहीं भी **Acknowledge** नहीं दिया जाता, और उसे स्वीकार करना उसे वापस ले जाने के बजाय अस्वीकार किया जाता है ("... is already acknowledged."); उसके लिए अपना पेज स्वीकार करने वाला रिस्पॉन्डर बस पेज पूरा करता है। किसी रिकॉर्ड को सीधे ऐसी स्थिति में ले जाना अब घटना के SLA को प्रतिक्रिया दिया हुआ चिह्नित करता है — जहाँ पहले वह घटना सुलझने तक बिना प्रतिक्रिया के रहता था, जिससे प्रतिक्रिया लक्ष्य टूट सकता था — और ओवरव्यू पर स्वीकार करने के समय, **Time to Acknowledge** मेट्रिक, माप और Slack और Microsoft Teams सारांशों में MTTA में उसकी स्वीकृति के रूप में गिना जाता है। बिना स्वीकार किए सुलझाया गया रिकॉर्ड अब सुलझाए जाने के समय स्वीकार किया हुआ गिना जाता है, जैसा ओवरव्यू पहले से दिखाता था। **स्वीकार किया गया** सूची फ़िल्टर भी ऐसी स्थितियों वाले रिकॉर्ड दिखाते हैं, और **Time in State** मेट्रिक की `isAcknowledgedState` विशेषता उनके लिए `true` होती है। जिन प्रोजेक्ट की सभी कस्टम स्थितियाँ स्वीकार की गई स्थिति से ऊपर हैं, उन्हें कोई बदलाव नहीं दिखता। [स्वीकार करने से क्या होता है](/docs/incidents/states-and-severities#स्वीकार-करने-से-क्या-होता-है) देखें।
- **एपिसोड अपनी स्थितियों में उसी नियम से चलते हैं जिसका पालन घटनाएँ और अलर्ट करते हैं।** किसी घटना या अलर्ट एपिसोड को उसकी स्थितियों की सूची में ऊपर वापस ले जाया जा सकता था — मान लीजिए किसी सुलझाए गए एपिसोड को वापस **स्वीकार किया गया** में — डैशबोर्ड की स्थिति टाइमलाइन, Slack, Microsoft Teams, API या Terraform से, और यह बदलाव उसकी घटनाओं या अलर्ट तक पहुँच जाता था। अब एपिसोड की मौजूदा स्थिति से क्रम में पहले वाली स्थिति में ले जाना उसी त्रुटि के साथ अस्वीकार किया जाता है जो किसी घटना को मिलती है ("Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states."), और कुछ नहीं बदलता। किसी ग्रुपिंग नियम का **हाल ही में हल हुए एपिसोड फिर से खोलें** अब भी किसी एपिसोड को फिर से खोलता है, OneUptime के अपने बदलाव के रूप में। गलती से सेट की गई स्थिति को ठीक करने के लिए, घटना की तरह, एपिसोड की स्थिति टाइमलाइन से उसकी पंक्ति हटाएँ; एपिसोड अपनी बची हुई सबसे नई पंक्ति की स्थिति में वापस चला जाता है, और जिस पंक्ति ने उसे सुलझाया था उसे हटाने से उसका सुलझाने का समय साफ़ हो जाता है। एपिसोड अपनी हर घटना या अलर्ट को केवल वहीं ले जाता है जहाँ उनकी अपनी स्थिति जाती: जो पहले से उस स्थिति में या उससे आगे है, उसे जहाँ है वहीं छोड़ दिया जाता है।
- **किसी रिकॉर्ड की मौजूदा स्थिति लिखना भी उसी नियम का पालन करता है।** API या Terraform (`currentIncidentStateId`, `currentAlertStateId`, `currentScheduledMaintenanceStateId`) के ज़रिए किसी घटना, अलर्ट, एपिसोड या रखरखाव इवेंट की मौजूदा स्थिति अपडेट करना, जब वह रिकॉर्ड को उसकी सूची में ऊपर वापस ले जाता है, तो कुछ भी सहेजे जाने से पहले उसी त्रुटि के साथ अस्वीकार किया जाता है। पहले, लिखना रिकॉर्ड पर पहुँच जाता था और फिर स्थिति टाइमलाइन उसे अस्वीकार करती थी, जिससे रिकॉर्ड ऐसी स्थिति में रह जाता था जो उसकी टाइमलाइन में कभी नहीं थी। किसी घटना एपिसोड की स्थिति लिखना अब उसे एपिसोड की स्थिति टाइमलाइन पर दर्ज करता है और उसकी घटनाओं को आगे ले जाता है, जैसा अलर्ट एपिसोड की स्थिति लिखना पहले से करता था। जो Terraform योजना पहले की स्थिति सेट करती है वह apply पर विफल होती है; स्थितियाँ उनके क्रम में सेट करें, या स्थिति टाइमलाइन की पंक्ति से स्थिति बदलें।
- **Slack और Microsoft Teams में Change State केवल वही स्थितियाँ देता है जिनमें रिकॉर्ड आगे जा सकता है।** जो रिकॉर्ड अपनी पहुँच की आख़िरी स्थिति में है, उसे ऐसे फ़ॉर्म के बजाय जिसका हर विकल्प अस्वीकार हो जाता, "There is no later state to move this incident to." जवाब मिलता है। डैशबोर्ड हेडर में **स्थिति इसमें बदलें** मेनू भी यही नियम पूछता है।
- **सूची में ऊपर वापस ले जाए गए रखरखाव इवेंट की त्रुटि अब दूसरों की तरह पढ़ी जाती है:** "Scheduled Maintenance cannot transition to Scheduled state from Ongoing state because Scheduled is before Ongoing in the order of scheduled maintenance states." (पहले इसमें `ScheduledMaintenance` और `scheduledMaintenance states` लिखा होता था)। जो स्क्रिप्ट पुराने टेक्स्ट से मिलान करती थी, उसे नया टेक्स्ट चाहिए। [क्रम एक वास्तविक बाधा है](/docs/incidents/states-and-severities#क्रम-एक-असली-बाधा-है-दिखावे-की-पसंद-नहीं) देखें।
- **घटना सुलझाने पर केवल वही मॉनिटर लौटाए जाते हैं जिन्हें वह थामे हुए है।** OneUptime अब दर्ज करता है कि कोई घटना अपने मॉनिटर की स्थिति थामे हुए है या नहीं। जो घटना एक बार सुलझ चुकी है और फिर से खोली गई है, वह दोबारा सुलझाए जाने पर अब अपने मॉनिटर को ऑपरेशनल पर नहीं लौटाती, इसलिए इस बीच उन्हें जो स्थिति मिली — उनके प्रोब, रखरखाव से या हाथ से सेट की गई — वह बनी रहती है; जब तक घटना खुली है, उसके मॉनिटर, या उन्हें दी गई स्थिति, संपादित करने से वह उन्हें फिर से थाम लेती है। अपग्रेड से पहले की घटनाएँ अपने अगले सुलझाने पर अपने मॉनिटर लौटा देती हैं, जैसा वे हमेशा करती थीं। [सुलझाने से क्या होता है](/docs/incidents/states-and-severities#सुलझाने-से-क्या-होता-है) देखें।
- **किसी घटना या अलर्ट का एपिसोड केवल एपिसोड के सदस्यों द्वारा सेट होता है।** `incidentEpisodeId` और `alertEpisodeId` (और `incidentEpisode` और `alertEpisode` संबंध) केवल-पढ़ने योग्य हैं। API, Terraform (`incident_episode_id`, `alert_episode_id`), MCP टूल और वर्कफ़्लो इन्हें रिकॉर्ड को एपिसोड में जोड़े बिना लिख सकते थे: तब एपिसोड के ओवरव्यू में ऐसी घटना या अलर्ट दिखता था जो उसके **सदस्य** पृष्ठ पर नहीं था, और एपिसोड सेट करके बनाया गया रिकॉर्ड कभी समूहित नहीं होता था। इनमें से कोई एक भेजने वाला क्रिएट या अपडेट अब अस्वीकार किया जाता है, एक संदेश के साथ जो एपिसोड के सदस्यों की ओर इशारा करता है: रिकॉर्ड को `POST /api/incident-episode-member` (या `/api/alert-episode-member`) से जोड़ें और उसे निकालने के लिए उस सदस्य को हटाएँ, और एपिसोड संदर्भ उसके अनुसार बदल जाता है। इसे पढ़ना अपरिवर्तित है। जो Terraform कॉन्फ़िगरेशन `incident_episode_id` या `alert_episode_id` सेट करता है, उसे प्रोवाइडर अपग्रेड करने के बाद इसे हटाना होगा, क्योंकि प्रोवाइडर अब इन्हें केवल पढ़ता है; `oneuptime_incident_episode_member` और `oneuptime_alert_episode_member` संसाधन सदस्यता सँभालते हैं। [घटना या अलर्ट किस एपिसोड में है](/docs/api-reference/api-reference#वह-एपिसोड-जिसमें-कोई-घटना-या-अलर्ट-है) देखें।
- **नए इनकमिंग कॉल एस्केलेशन नियम 30 नहीं, 20 सेकंड तक घंटी बजाते हैं।** कई फ़ोन बिना उत्तर वाली कॉल को 30 सेकंड के भीतर वॉइसमेल पर भेज देते हैं, और उत्तर देने वाला वॉइसमेल कॉल को अगले नियम पर ले जाने के बजाय वहीं समाप्त कर देता है। डैशबोर्ड का **घंटी बजने का समय (सेकंड में)**, API (`escalateAfterSeconds`) और Terraform प्रोवाइडर (`escalate_after_seconds`) अब नया नियम 20 पर शुरू करते हैं। जो नियम पहले से मौजूद हैं, उनका घंटी का समय बना रहता है: अपग्रेड केवल कॉलम का डिफ़ॉल्ट बदलता है। जो Terraform कॉन्फ़िगरेशन `escalate_after_seconds` छोड़ देता है, वह प्रोवाइडर अपग्रेड करने के बाद अपने प्रबंधित नियमों के लिए `30 -> 20` की योजना बनाएगा; 30 रखने के लिए `escalate_after_seconds = 30` सेट करें। [इनकमिंग कॉल नीति](/docs/on-call/incoming-call-policy) देखें।
- **Slack और Microsoft Teams सारांश घड़ियाँ बदलने पर भी दिन का अपना समय बनाए रखते हैं।** अब सारांश का एक समय क्षेत्र होता है, और उसका शेड्यूल उसी घड़ी पर पढ़ा जाता है। अब तक इसे UTC में पढ़ा जाता था, इसलिए बर्लिन में 09:00 के लिए सेट किया गया सारांश घड़ियाँ पीछे होने के बाद वहाँ 08:00 पर जाता था। अपग्रेड हर मौजूदा सारांश को उसके निर्माता की प्रोफ़ाइल का समय क्षेत्र देता है, वही घड़ी जो डैशबोर्ड उन्हें दिखाता था, या UTC जब उसका ऐसा कोई निर्माता नहीं है जिसका समय क्षेत्र हो (उसे किसी API कुंजी ने बनाया था), जो वही है जिसमें उसे अब तक पढ़ा जाता था। अपग्रेड के दौरान कोई अगला भेजना नहीं खिसकता; अपने अगले भेजने से, जो सारांश एक घंटा खिसक गया था वह अपने पहले सारांश के दिन के समय पर लौट आता है, और 29 से 31 तारीख़ का मासिक सारांश अब 28 तारीख़ पर नहीं खिसकता। API और Terraform (`timezone`) IANA समय क्षेत्र नाम लेते हैं; बिना समय क्षेत्र के बनाया गया सारांश अपने निर्माता की प्रोफ़ाइल का समय क्षेत्र लेता है, या API कुंजी द्वारा बनाए जाने पर UTC, और जो नाम समय क्षेत्र नहीं है वह अस्वीकार कर दिया जाता है। [सारांश](/docs/workspace-connections/slack#सारांश) देखें।
- **किसी घटना या अलर्ट की "अपडेट" फ़ीड प्रविष्टि केवल वही दर्ज करती है जो बदला।** केवल शीर्षक बदलने के बाद **घटना विवरण** कार्ड सहेजना, या किसी API क्लाइंट, वर्कफ़्लो या स्क्रिप्ट का किसी घटना या अलर्ट को जैसा है वैसा वापस लिखना, पहले एक प्रविष्टि जोड़ देता था जो उसमें मौजूद शीर्षक, विवरण, मूल कारण, सुधार नोट्स और लेबल दोहराती थी — घटना या अलर्ट के Slack और Microsoft Teams चैनलों पर भी पोस्ट की जाती थी — और लेबल या **रिमाइंडर भेजें** स्विच वाला हर लिखना रिमाइंडर अंतराल को फिर से शुरू कर देता था, तब भी जब कुछ नहीं बदला होता, इसलिए बार-बार संपादित होने वाली घटना अपने रिमाइंडर टालती रहती थी। अब बदले हुए हर मान के लिए एक पंक्ति लिखी जाती है, और कुछ न बदलने वाले सहेजने के लिए कुछ नहीं; रिमाइंडर नियम फिर से मिलाया जाता है, और अंतराल फिर से शुरू होता है, केवल तब जब गंभीरता या लेबल बदलें या **रिमाइंडर भेजें** बदला जाए। जो टेक्स्ट एक जैसा पढ़ा जाता है वह एक जैसा गिना जाता है (लाइन एंडिंग और उसके आसपास की स्पेस को छोड़कर), और लेबल किसी भी क्रम में एक ही सेट के रूप में। अलर्ट अब अपने पृष्ठ पर बदला गया मूल कारण भी दर्ज करते हैं, जिसे वे तब तक छोड़ देते थे जब तक उसके साथ शीर्षक न बदले, और साफ़ किया गया विवरण, मूल कारण या सुधार नोट्स भी। हर लेबल हटाना "All labels removed." के रूप में दर्ज होता है। [फ़ीड क्या दर्ज करती है](/docs/incidents/notes-owners-and-feed#फ़ीड-क्या-दर्ज-करती-है) देखें।
- **किसी रखरखाव इवेंट या मॉनिटर की "अपडेट" फ़ीड प्रविष्टि भी केवल वही दर्ज करती है जो बदला।** कुछ बदले बिना किसी इवेंट का **रखरखाव का विवरण** या **प्रभावित संसाधन** कार्ड या किसी मॉनिटर का विवरण सहेजना, या किसी API क्लाइंट, वर्कफ़्लो, Terraform या स्क्रिप्ट का किसी इवेंट या मॉनिटर को जैसा है वैसा वापस लिखना, पहले एक प्रविष्टि जोड़ देता था जो उसमें मौजूद शीर्षक (मॉनिटर का नाम), समय-सीमा, विवरण, रिमाइंडर, स्थिति पृष्ठ, प्रभावित संसाधन और लेबल दोहराती थी — उसके Slack और Microsoft Teams चैनलों पर भी पोस्ट की जाती थी — और इवेंट के लेबल या उसके **रिमाइंडर भेजें** स्विच वाला हर लिखना उसका रिमाइंडर अंतराल फिर से शुरू कर देता था। अब बदले हुए हर मान के लिए एक पंक्ति लिखी जाती है, और कुछ न बदलने वाले सहेजने के लिए कुछ नहीं; किसी इवेंट का रिमाइंडर नियम फिर से तभी मिलाया जाता है जब उसके लेबल बदलें या **रिमाइंडर भेजें** बदला जाए। कोई समय एक जैसा गिना जाता है जब वह एक ही क्षण बताता है, चाहे वह जैसे भी लिखा हो, और रिमाइंडर, स्थिति पृष्ठ, प्रभावित संसाधन और लेबल किसी भी क्रम में एक ही सेट के रूप में। किसी इवेंट का विवरण, रिमाइंडर, स्थिति पृष्ठ या लेबल, या किसी मॉनिटर का विवरण या लेबल साफ़ करना अब दर्ज होता है, और मॉनिटर का नाम, विवरण और लेबल नाम Markdown के रूप में पढ़े जाने के बजाय वैसे ही दिखते हैं जैसे टाइप किए गए। **निर्धारित** से सीधे आपकी अपनी ऐसी स्थिति में ले जाया गया इवेंट, जो **जारी** और **समाप्त** के बीच रखी गई है, अब वैसे ही शुरू होता है जैसे **जारी** होता है: उसके मॉनिटर उसकी **मॉनिटर स्थिति बदलकर करें** पर चले जाते हैं, जहाँ अब तक वे जैसे थे वैसे ही छोड़ दिए जाते थे। [रखरखाव इवेंट](/docs/status-pages/subscribers#रखरखाव-इवेंट) देखें।
- **"जारी" से पहले आपकी अपनी स्थिति में रखा गया रखरखाव इवेंट अपने समय पर शुरू होता है, और आने वाले इवेंट के रूप में सूचीबद्ध होता है।** एक रखरखाव इवेंट जिसे **निर्धारित** से आगे आपकी अपनी ऐसी स्थिति में ले जाया गया जो **जारी** से ऊपर रखी गई है — मान लीजिए एक "Confirmed" चरण — अपने **शुरू होता है** समय पर कभी शुरू नहीं होता था: जब तक कोई उसे हाथ से आगे नहीं बढ़ाता, उसके मॉनिटर रखरखाव में नहीं डाले जाते थे और उसके स्वामियों और सब्सक्राइबर को नहीं बताया जाता था। यह अपने स्थिति पृष्ठों के आने वाले इवेंट और उनकी RSS और Atom फ़ीड से, Microsoft Teams ऐप के अनुसूचित रखरखाव से भी हट जाता था, और इवेंट से पहले उसके सब्सक्राइबर के रिमाइंडर छोड़ दिए जाते थे। अब यह अपने समय पर वैसे ही शुरू होता है जैसे **निर्धारित** में छोड़ा गया इवेंट, और तब तक आने वाले इवेंट के रूप में सूचीबद्ध होता है और उसके रिमाइंडर भेजे जाते हैं। ऐसी स्थिति में जो इवेंट पहले से अपनी शुरुआत पार कर चुका है, वह अपग्रेड के एक मिनट के भीतर शुरू किया जाता है — और जब उसका **समाप्त होता है** भी बीत चुका हो तो एक मिनट बाद समाप्त किया जाता है — और उसके स्वामियों और सब्सक्राइबर को किसी भी शुरुआत और समाप्ति की तरह बताया जाता है, इसलिए अपग्रेड से पहले, ऐसे किसी भी पीछे छूटे इवेंट को आगे बढ़ाएँ या हटाएँ। **निर्धारित** से पहले रखी गई आपकी अपनी स्थिति — कोई ड्राफ़्ट या अनुमोदन चरण — पहले की तरह किसी व्यक्ति पर छोड़ी जाती है। इसके साथ चार छोटे बदलाव आते हैं। किसी इवेंट की स्थिति का हर बदलाव उसके द्वारा कवर की गई नेटवर्क साइटों की स्थिति तुरंत तय करता है, तब भी जब वह इसलिए पीछे जाता है कि जिस स्थिति में वह है उसकी प्रविष्टि उसकी **स्थिति टाइमलाइन** से हटा दी गई, जहाँ अब तक पीछे जाना पाँच मिनट वाले स्वीप का इंतज़ार करता था। कोई इवेंट **पूर्ण** में और उसके बाद रखी गई आपकी हर अपनी स्थिति ("Archived") में पूर्ण होता है: रिमाइंडर नियम बदलने के बाद उसके स्वामियों के रिमाइंडर उसके लिए फिर से योजनाबद्ध नहीं किए जाते, Microsoft Teams नोट में बदलने के लिए प्रतिक्रियाएँ खोजते समय उसे बंद मानता है, और उसकी फ़ीड और स्थिति पृष्ठ टाइमलाइन उसे पूरा हुआ चिह्नित करती हैं। इवेंट का **माप** कार्ड **समाप्त** के बाद रखी गई आपकी अपनी स्थिति वाले इवेंट को समाप्त मानता है, जैसा उसका हेडर करता है, और "समाप्त स्थिति में प्रवेश" और "पूर्ण स्थिति में प्रवेश" वे बदलाव हैं जो ऐसी स्थिति में ले जाते हैं जहाँ इवेंट समाप्त या पूर्ण है, इसलिए **जारी** से सीधे पूर्ण किया गया इवेंट वहाँ अपनी समाप्ति दर्ज करता है। और चार बिल्ट-इन फ़्लैग में से एक से अधिक वाली स्थिति अब इवेंट के हेडर पर वैसे ही पढ़ी जाती है जैसे सर्वर पर। जिन प्रोजेक्ट की अपनी कोई स्थिति नहीं है, उन्हें केवल नेटवर्क साइट और माप वाले बदलाव दिखते हैं। [रखरखाव इवेंट](/docs/status-pages/subscribers#रखरखाव-इवेंट) देखें।
- **"जारी" के बाद आपकी अपनी स्थिति में रखा गया रखरखाव इवेंट हर जगह प्रगति में गिना जाता है।** एक रखरखाव इवेंट जिसे **जारी** से आगे आपकी अपनी ऐसी स्थिति में ले जाया गया जो **समाप्त** से ऊपर रखी गई है — मान लीजिए एक "Verifying" चरण — अपने मॉनिटर को रखरखाव में रखता था, लेकिन और कुछ भी उसे प्रगति में नहीं मानता था: उसके स्थिति पृष्ठों का ओवरव्यू उसे पूरी तरह छोड़ देता था, उसके द्वारा कवर की गई नेटवर्क साइटें और टेलीमेट्री सीरीज़ अब शांत नहीं की जाती थीं, उसके मॉनिटर पर SLO बर्न-रेट अलर्ट ट्रिगर होते थे, **अनुसूचित रखरखाव** और **मुख्य पृष्ठ** के अंतर्गत **जारी** सूचियाँ, उनके मेनू बैज और **चल रहा रखरखाव** टाइल उसे छोड़ देते थे, Microsoft Teams ऐप उसे सूचीबद्ध नहीं करता था, और कुछ भी उसे उसके **समाप्त होता है** पर समाप्त नहीं करता था: वह उसी स्थिति में, अपने मॉनिटर को रखरखाव में रखे हुए, तब तक रहता था जब तक कोई उसे आगे नहीं बढ़ाता। अब ये सभी एक ही नियम पूछते हैं: कोई इवेंट जारी स्थिति में और **जारी** और **समाप्त** के बीच रखी गई आपकी हर अपनी स्थिति में प्रगति में होता है। ऐसा इवेंट जारी इवेंट की तरह अपने **समाप्त होता है** पर समाप्त किया जाता है, और अगर **जब इवेंट समाप्त होता है** चालू है तो अपने सब्सक्राइबर को बताता है, इसलिए अपनी समाप्ति के बाद भी "Verifying" में छूटा इवेंट अपग्रेड के एक मिनट के भीतर समाप्त कर दिया जाता है। **समाप्त** के बाद रखी गई आपकी अपनी स्थिति ("Reviewing") समाप्त है: किसी इवेंट को **जारी** या "Verifying" से उसमें ले जाना अब उसे वैसे ही समाप्त करता है जैसे **समाप्त** करता है, जहाँ अब तक उसके मॉनिटर हमेशा के लिए रखरखाव में रहते थे, और इवेंट का हेडर अब उसके लिए **समाप्त के रूप में चिह्नित करें** नहीं देता। **जारी** से पहले रखी गई स्थिति अब भी शुरुआत का इंतज़ार करती है। किसी इवेंट को हाथ से आपकी ऐसी अपनी स्थिति में ले जाना जो उसे शुरू या समाप्त करती है, **स्थिति पृष्ठ ग्राहकों को सूचित करें** को वैसे ही शुरू करता है जैसे **जारी के रूप में चिह्नित करें** या **समाप्त के रूप में चिह्नित करें** करते। स्थिति पृष्ठ का अनुसूचित इवेंट पृष्ठ और उसकी RSS और Atom फ़ीड भी प्रगति में ऐसे इवेंट को सूचीबद्ध करते हैं जो पृष्ठ की इतिहास विंडो से पहले शुरू हुआ था। जिन प्रोजेक्ट की सभी अपनी स्थितियाँ **जारी** से पहले हैं, उन्हें कोई बदलाव नहीं दिखता। इसके साथ तीन छोटे सुधार आते हैं: किसी इवेंट का **शुरू होता है** खिसकाने से उसका पहला रिमाइंडर भी साथ खिसकता है जब उसका रिमाइंडर नियम शुरुआत का इंतज़ार करता है; मॉनिटर के अलावा उसका आख़िरी प्रभावित संसाधन हटाना उसकी फ़ीड में "No other affected resources." के रूप में दर्ज होता है; और बिना समय क्षेत्र के लिखे गए **शुरू होता है** या **समाप्त होता है** की तुलना UTC के रूप में की जाती है, जैसे वह संग्रहीत होता है, इसलिए UTC में न चलने वाला सर्वर अब ऐसा बदलाव दर्ज नहीं करता जो हुआ ही नहीं। [रखरखाव इवेंट](/docs/status-pages/subscribers#रखरखाव-इवेंट) देखें।
- **किसी सीक्रेट को जैसा है वैसा वापस सहेजने से कुछ नहीं बदलता।** मॉनिटर सीक्रेट, वर्कफ़्लो वेरिएबल, रनबुक सीक्रेट या क्रेडेंशियल, किसी LLM प्रदाता की API कुंजी, OIDC क्लाइंट सीक्रेट और वे अन्य मान जिन्हें OneUptime एन्क्रिप्ट करके संग्रहीत करता है, हर सहेजने पर नए सिरे से एन्क्रिप्ट किए जाते हैं, इसलिए जो सहेजना इनमें से किसी को बिना बदले वापस भेजता था वह बदलाव जैसा दिखता था: वह रिकॉर्ड के **On Update** वर्कफ़्लो चलाता था, रिकॉर्ड को खुले डैशबोर्ड पर भेजता था और ऑडिट लॉग प्रविष्टि जोड़ता था। जैसा है वैसा वापस लिखा गया मान अब अपरिवर्तित गिना जाता है; नया मान अब भी ये तीनों काम करता है, और अब भी एन्क्रिप्ट करके संग्रहीत होता है।
- **OneUptime Cloud पर, API कुंजियाँ अपने प्लान से नीचे काम करना बंद कर देती हैं, और SCIM केवल लोगों को हटाता है।** किसी प्रोजेक्ट की API कुंजियों को **Growth** चाहिए और उसके SCIM कनेक्शन — प्रोजेक्ट के और उसके स्थिति पृष्ठों के — को **Scale** चाहिए। अब तक वे ट्रायल समाप्त होने या प्रोजेक्ट के निचले प्लान पर जाने के बाद भी काम करती रहती थीं। अब प्रोजेक्ट की किसी API कुंजी से किया गया हर अनुरोध — REST API, Terraform, CLI, API कुंजी से जुड़े MCP क्लाइंट — `402` और प्लान का नाम बताने वाले संदेश के साथ अस्वीकार किया जाता है, और लोगों या समूहों को जोड़ने या बदलने वाला हर SCIM अनुरोध SCIM त्रुटि फ़ॉर्मैट में `402` के साथ अस्वीकार किया जाता है। SCIM हर प्लान पर लोगों को अब भी निष्क्रिय करता है, हटाता है और निकालता है, इसलिए जाने वाला हर व्यक्ति अब भी अपना एक्सेस खो देता है। कुछ भी नहीं हटाया जाता: जैसे ही प्रोजेक्ट वापस उस प्लान पर आता है, वे एक मिनट के भीतर जैसी हैं वैसी पूरी तरह फिर से काम करने लगती हैं। जब प्लान का बदलाव उन्हें रोकता है तो प्रोजेक्ट स्वामियों को ईमेल मिलता है, और जो प्रोजेक्ट पहले से इन प्लान से नीचे थे उनके स्वामियों को इस अपग्रेड के बाद एक ईमेल मिलता है जिसमें बताया जाता है कि क्या रुका और उसे फिर से कैसे चालू करें। **प्रोजेक्ट सेटिंग्स** > **बिलिंग और चालान** > **बिलिंग** बताता है कि निचला प्लान कितनों को रोकता या सीमित करता है। साइन इन करने वाले लोग, साइन इन करके जुड़े MCP क्लाइंट, टेलीमेट्री इनजेस्शन कुंजियाँ, प्रोब कुंजियाँ और एजेंट कुंजियाँ प्रभावित नहीं होतीं, और सेल्फ़-होस्टेड इंस्टॉल (कोई प्लान नहीं) को कोई बदलाव नहीं दिखता। [अपने प्लान से नीचे API कुंजियाँ और SCIM](/docs/api-reference/api-reference#अपने-प्लान-से-नीचे-api-कुंजियाँ-और-scim) देखें।
- **टेक्स्ट के रूप में लिखा गया स्विच वही स्विच है जो संग्रहीत होता है, और कुछ न बदलने वाला सहेजना कुछ शुरू नहीं करता।** API, Terraform और वर्कफ़्लो किसी चालू/बंद फ़ील्ड को टेक्स्ट या संख्या के रूप में भेज सकते हैं: चालू के लिए `"true"`, `"yes"`, `"on"`, `"1"` या `1`, बंद के लिए `"false"`, `"no"`, `"off"`, `"0"` या `0`। डेटाबेस हमेशा इन्हें चालू या बंद के रूप में संग्रहीत करता था, लेकिन OneUptime ख़ुद टेक्स्ट पढ़ता था: `"isVisibleOnStatusPage": "true"` के साथ भेजा गया रखरखाव इवेंट अपने स्थिति पृष्ठ पर दिखता था लेकिन उसकी इमेज निजी रह जाती थीं, इसलिए वे वहाँ लोड नहीं होती थीं, और `"isArchived": "false"` के साथ भेजा गया मॉनिटर अनआर्काइव रहता था लेकिन उस पर यह मुहर लग जाती थी कि उसे किसने और कब आर्काइव किया। अब ऐसा हर मान वही चालू या बंद है जो डेटाबेस संग्रहीत करता है, हर उस जगह जहाँ OneUptime उसे पढ़ता है। जो मान डेटाबेस संग्रहीत नहीं कर सकता, जैसे `"maybe"`, `""` या `2`, सर्वर त्रुटि के बजाय `400` और फ़ील्ड का नाम बताने वाले संदेश (`isEnabled must be true or false.`) के साथ अस्वीकार किया जाता है; इसमें SLO बर्न-रेट नियम के अलर्ट और घटना विकल्पों के लिए `""` शामिल है, जिसे पहले उनके डिफ़ॉल्ट के रूप में पढ़ा जाता था। किसी रिकॉर्ड को उन्हीं मानों के साथ वापस लिखना जो उसके पास पहले से हैं — बंद स्विच बंद के रूप में भेजा गया, 0 की गिनती 0 के रूप में, वही लेबल किसी दूसरे क्रम में — अब उसके **On Update** वर्कफ़्लो शुरू नहीं करता, लाइव अपडेट नहीं भेजता या ऑडिट लॉग प्रविष्टि नहीं जोड़ता, और किसी वास्तविक बदलाव की प्रविष्टि केवल बदले हुए फ़ील्ड सूचीबद्ध करती है। वर्कफ़्लो का **Fields to watch** अब केवल वे फ़ील्ड सुनता है जिन्हें कोई अपडेट बदलता है, और उनके हर बदलाव को सुनता है: किसी स्विच पर सुनने वाला वर्कफ़्लो तब भी चलता है जब स्विच बंद किया जाता है, जिसे वह पहले चूक जाता था। [स्विच](/docs/api-reference/api-reference#स्विच) देखें।
- **Runner प्रोजेक्ट सेटिंग्स से रनबुक में चले गए।** Runner अब **रनबुक → Runbook एजेंट** (`…/runbooks/runners`) के अंतर्गत हैं और Runner क्रेडेंशियल **रनबुक → Runbook एजेंट → क्रेडेंशियल** (`…/runbooks/runner-credentials`) के अंतर्गत, उन रनबुक के बगल में जिनके कदम वे चलाते हैं। पुराने `…/settings/runners` और `…/settings/runner-credentials` URL रीडायरेक्ट होते हैं, इसलिए बुकमार्क काम करते रहते हैं। और कुछ नहीं बदलता: Runner अपनी ID, कुंजियाँ, क्षमताएँ और अनुमतियाँ बनाए रखते हैं, और वे अब भी AI कोड सुधार और AI उपचार कमांड चलाते हैं। इस रिलीज़ से पुरानी Runner इमेज अपने लॉग संदेशों में अब भी "Project Settings > Runners" लिखती है; उसे रनबुक → Runbook एजेंट समझें।
- **लाइव अपडेट उस साइन-इन के साथ समाप्त होते हैं जिसने उन्हें खोला, और वही माँगते हैं जो हर अनुरोध माँगता है।** किसी खुले पृष्ठ के लाइव अपडेट — हेडर में काउंटर, लाइव लॉग, AI चैट — अब तब रुक जाते हैं जब उसका साइन-इन रुकता है: साइन आउट करना, पासवर्ड बदलना, ब्लॉक होना, या 15 मिनट वाले एक्सेस टोकन की अवधि ख़त्म होना। टोकन ख़त्म होने से एक मिनट पहले पृष्ठ अपना साइन-इन नवीनीकृत करता है और अपने आप फिर से जुड़ जाता है, इसलिए उसके लाइव अपडेट चलते रहते हैं; जिस साइन-इन का नवीनीकरण नहीं हो सकता वह व्यक्ति को पहले की तरह साइन-इन पृष्ठ पर ले जाता है। जिस प्रोजेक्ट के लिए SSO ज़रूरी है, या जिस इंस्टेंस के लिए ज़रूरी है, वह लाइव अपडेट केवल SSO से साइन इन किए गए पृष्ठों को देता है, और बिना SSO वाले पृष्ठ को SSO से साइन इन करने भेजता है, जैसा उसके अनुरोध पहले से करते थे — इसमें वे पृष्ठ भी शामिल हैं जो आवश्यकता चालू होने के समय पहले से खुले हैं। किसी की अनुमतियों में बदलाव, ब्लॉक, या मास्टर एडमिन न रहना उनके खुले पृष्ठों तक तुरंत पहुँचता है, हर ऐप सर्वर पर, न कि केवल उस पर जिसने बदलाव किया: हर ऐप सर्वर Valkey से एक और कनेक्शन रखता है, जो `oneuptime:realtime:access-changes` चैनल की सदस्यता लेता है। जब उस चैनल तक नहीं पहुँचा जा सकता, तो सर्वर अनुमतियों के लिए 30 सेकंड के भीतर, ब्लॉक के लिए एक मिनट के भीतर, और किसी सत्र या नए आवश्यक SSO साइन-इन के लिए एक्सेस टोकन के 15 मिनट के भीतर बराबरी पर आ जाता है। [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **किसी प्रोजेक्ट के SSO प्रदाता को बंद करना, या उसे हटाना, उसके दिए गए साइन-इन समाप्त कर देता है।** जहाँ SSO ज़रूरी है, वहाँ जिन लोगों ने ऐसे SAML या OIDC प्रदाता से साइन इन किया जो बंद या हटा दिया गया है, उन्हें अपने अगले अनुरोध पर फिर से SSO से साइन इन करना होगा, उनके खुले पृष्ठ लाइव अपडेट पाना बंद कर देते हैं, और उस साइन-इन से जोड़े गए MCP क्लाइंट को फिर से जोड़ना होगा। प्रदाता को फिर से चालू करने से वे साइन-इन वापस नहीं आते, और अपग्रेड के समय पहले से बंद प्रदाता को अपग्रेड पर बंद किया गया माना जाता है। नया प्रमाणपत्र या क्लाइंट सीक्रेट सभी को साइन इन रखता है। जब तक किसी प्रोजेक्ट के लिए SSO ज़रूरी है, उसका आख़िरी प्रदाता, और वह प्रदाता जो उसके लिए ज़रूरी है, तब तक बंद या हटाया नहीं जा सकता जब तक "Require SSO to Sign In" बंद नहीं किया जाता; जब पूरे सर्वर के लिए SSO ज़रूरी हो, तो किसी प्रोजेक्ट का आख़िरी प्रदाता तब तक बंद या हटाया नहीं जा सकता जब तक कोई दूसरा चालू न हो। [SSO](/docs/identity/sso#प्रदाता-बंद-करना-या-हटाना) देखें।
- **ग्लोबल और स्थिति पृष्ठ SSO प्रदाता भी अपने साइन-इन इसी तरह समाप्त करते हैं, और "Require SSO to Sign In" चालू करने के लिए एक प्रदाता चाहिए।** किसी ग्लोबल SAML या OIDC प्रदाता को बंद करना, या उसे हटाना, उसके दिए गए साइन-इन समाप्त कर देता है, जैसा किसी प्रोजेक्ट का प्रदाता करता है, और उसे फिर से चालू करने से वे वापस नहीं आते; अपग्रेड के समय पहले से बंद ग्लोबल प्रदाता को अपग्रेड पर बंद किया गया माना जाता है। किसी ग्लोबल प्रदाता या उसके जुड़े प्रोजेक्ट में ऐसा बदलाव जो किसी ऐसे प्रोजेक्ट को, जिसके लिए SSO ज़रूरी है — ख़ुद या इसलिए कि पूरे सर्वर के लिए ज़रूरी है — साइन इन के लिए बिना प्रदाता के छोड़ दे, प्रोजेक्ट के नाम बताते हुए अस्वीकार किया जाता है। किसी प्रोजेक्ट या पूरे सर्वर के लिए "Require SSO to Sign In" चालू करना तब तक अस्वीकार किया जाता है जब तक कोई प्रदाता वहाँ लोगों को साइन इन न कराए; संदेश बताता है कि पहले क्या सेट अप करना है। किसी स्थिति पृष्ठ के SSO या OIDC प्रदाता को बंद करना, या उसे हटाना, उसके द्वारा साइन इन कराए गए निजी उपयोगकर्ताओं को साइन आउट कर देता है, और जिस स्थिति पृष्ठ के लिए SSO ज़रूरी है वह अब पासवर्ड से साइन इन हुए सत्र नहीं रखता। जिन निजी उपयोगकर्ताओं को केवल SSO ने ही कभी साइन इन कराया, वे अपग्रेड के बाद एक बार और साइन इन करते हैं। [ग्लोबल SSO](/docs/identity/global-sso#प्रदाता-बंद-करना-या-हटाना) और [स्थिति पृष्ठ](/docs/status-pages/index#sso-और-oidc) देखें।
- **प्रोजेक्ट बनाना भी SSO नियमों का पालन करता है, और लोगों को साइन इन करने देने वाले बदलाव हर ऐप सर्वर तक तुरंत पहुँचते हैं।** जब तक पूरे सर्वर के लिए लॉगिन के लिए SSO ज़रूरी है, प्रोजेक्ट बनाने के लिए एक ऐसा ग्लोबल SSO प्रदाता चाहिए जो चालू हो और लोगों को हर प्रोजेक्ट में साइन इन कराए, क्योंकि नए प्रोजेक्ट का अभी अपना कोई प्रदाता नहीं होता; उसके बिना, प्रोजेक्ट बनाना अस्वीकार किया जाता है, और संदेश किसी सर्वर एडमिन से एक चालू करने को कहता है। मास्टर एडमिन अब भी प्रोजेक्ट बना सकते हैं। "Require SSO to Sign In" पहले से चालू रखकर बनाए गए प्रोजेक्ट को भी यही चाहिए। किसी प्रदाता या ग्लोबल प्रदाता के जुड़ाव को चालू करना, किसी ग्लोबल प्रदाता की उसके जुड़े प्रोजेक्ट तक की सीमा हटाना, और किसी प्रोजेक्ट या पूरे सर्वर के लिए "Require SSO to Sign In" बंद करना, अब हर ऐप सर्वर तक तुरंत पहुँचते हैं, जैसा साइन-इन समाप्त करने वाले बदलाव पहले से करते थे, न कि तब जब किसी दूसरे सर्वर का कैश किया गया जवाब एक मिनट बाद ख़त्म होता है। केवल तब, जब एक ही सेटिंग के दो बदलाव ठीक एक ही क्षण में सहेजे जाएँ, कोई ऐप सर्वर बराबरी पर आने में अब भी एक मिनट तक ले सकता है। [SSO](/docs/identity/sso#अपने-प्रोजेक्ट-के-लिए-sso-अनिवार्य-करना) और [ग्लोबल SSO](/docs/identity/global-sso#sso-लागू-करना) देखें।
- **"Require SSO to Sign In" को फिर से चालू रखकर सहेजना उसी तरह जाँचा जाता है जैसे उसे चालू करना।** जो सहेजना "Require SSO to Sign In" को चालू भेजता है — किसी प्रोजेक्ट या पूरे सर्वर के लिए — या वह प्रदाता बताता है जो किसी प्रोजेक्ट के लिए ज़रूरी है, अब तब भी जाँचा जाता है जब सेटिंग में वह मान पहले से हो, जैसा API, Terraform और हर सहेजने के साथ हर सेटिंग भेजने वाले दूसरे टूल करते हैं। जब तक कोई प्रदाता वहाँ लोगों को साइन इन न कराए, या किसी प्रोजेक्ट के लिए ज़रूरी प्रदाता बंद हो, ऐसा सहेजना उसी संदेश के साथ अस्वीकार किया जाता है जो इसे चालू करने पर मिलता है, चाहे वह और जो भी बदले: पहले किसी प्रदाता को चालू करें, या सेटिंग बंद करें। इसे बंद करना और ज़रूरी प्रदाता साफ़ करना कभी अस्वीकार नहीं किया जाता। [SSO](/docs/identity/sso#अपने-प्रोजेक्ट-के-लिए-sso-अनिवार्य-करना) देखें।
- **साइन-इन पृष्ठ ईमेल पर साइन-इन लिंक देता है, काम करने वाले मेल सर्वर के बिना भी।** अपग्रेड के बाद, सेल्फ़-होस्टेड सर्वर का साइन-इन पृष्ठ **मुझे साइन-इन लिंक ईमेल करें** दिखाता है, ताकि लोग पासवर्ड के बजाय ईमेल किए गए लिंक से साइन इन कर सकें। काम करने वाले मेल सर्वर के बिना भी सर्वर यह विकल्प देता रहता है, और ईमेल कभी नहीं पहुँचता। इसे पृष्ठ से हटाने के लिए **एडमिन डैशबोर्ड > सेटिंग्स > प्रमाणीकरण** पर **लोगों को ईमेल किए गए लिंक से साइन इन करने दें** बंद करें। [ईमेल किए गए लिंक से साइन इन करें](/docs/introduction/your-account#ईमेल-किए-गए-लिंक-से-साइन-इन-करें) देखें।
- **जिस रिकॉर्ड को आप नहीं पढ़ सकते उसे अब बदला या हटाया नहीं जा सकता, और ID से किया गया ऐसा बदलाव जो किसी तक नहीं पहुँचता, यह बताता है।** कोई बदलाव या हटाना — डैशबोर्ड, API, Terraform, MCP टूल या किसी वर्कफ़्लो से — अब केवल उन रिकॉर्ड तक पहुँचता है जिन्हें उसका कॉलर पढ़ सकता है, और किसी दूसरे रिकॉर्ड के ज़रिए पढ़ा जाने वाला रिकॉर्ड केवल ऐसे रिकॉर्ड के ज़रिए जिसे उसका कॉलर पढ़ सकता है। OneUptime के साथ आने वाली भूमिकाएँ पहले की तरह काम करती हैं: जो भी भूमिका किसी प्रकार के रिकॉर्ड को बदल या हटा सकती है, वह उसे पढ़ भी सकती है, अलर्ट भूमिकाएँ अब भी देखती हैं कि उनके अलर्ट किन घटनाओं से जुड़े हैं, Telemetry भूमिकाएँ अब भी मेट्रिक पाइपलाइन नियम और सोर्स मैप पढ़ती हैं, और हर कोई अब भी उन्हें भेजी गई सूचनाओं का लॉग पढ़ता है। बदलाव एकल अनुमतियों से बनी कस्टम भूमिकाओं और API कुंजियों के लिए है:
  - किसी प्रकार के रिकॉर्ड को बदलने या हटाने की अनुमति को उसे पढ़ने की अनुमति चाहिए: घटनाएँ पढ़ने की अनुमति के बिना `EditProjectIncident` कोई घटना नहीं बदलता। जिस भूमिका का पढ़ना कुछ लेबल या स्वामियों तक सीमित है, वह केवल उन्हीं रिकॉर्ड को बदलती और हटाती है, उसकी संपादन या हटाने की अनुमतियाँ चाहे जितनी व्यापक हों, और पढ़ने पर ब्लॉक बदलना और हटाना भी छीन लेता है।
  - किसी दूसरे रिकॉर्ड के ज़रिए पढ़ा जाने वाला रिकॉर्ड — किसी घटना या अलर्ट के नोट्स, किसी स्थिति पृष्ठ की घोषणाएँ और डोमेन, किसी ऑन-कॉल नीति के एस्केलेशन नियम और ऐसे ही — को उस दूसरे रिकॉर्ड को पढ़ने की अनुमति चाहिए: घटनाएँ पढ़ने की अनुमति के बिना `ReadIncidentInternalNote` अब किसी नोट तक नहीं पहुँचता, जहाँ पहले वह हर घटना के नोट्स तक पहुँचता था। घटनाएँ पढ़ने पर लेबल वाला ब्लॉक उन लेबल वाली घटनाओं के नोट्स को बाहर रखता है।
  - ID से किसी एक रिकॉर्ड को बदलना या हटाना (`PUT` या `DELETE /api/<resource>/<id>`, और `update-item` और `delete-item` रूट) तब `404` का जवाब देता है जब रिकॉर्ड मौजूद नहीं है या कॉलर उसे नहीं पढ़ सकता, और `422` तब जब कॉलर उसे पढ़ सकता है लेकिन बदल नहीं सकता। पहले हटाना कुछ भी हटाए बिना `200` का जवाब देता था, और अपडेट दोनों स्थितियों में `422`। Terraform destroy पर `404` को पहले से हटाया हुआ मानता है।

  किसी कस्टम भूमिका या API कुंजी को हर संपादन या हटाने की अनुमति के साथ पढ़ने की अनुमति दें, और किसी नोट या घोषणा की अनुमति के साथ पैरेंट की पढ़ने की अनुमति। प्रोजेक्ट एडमिन वाली API कुंजी अब प्रोजेक्ट के SSO और OIDC प्रदाताओं को भी पढ़ती है, जिन्हें वह पहले से बदल सकती थी। [ऐसा रिकॉर्ड बदलना या हटाना जिसे आप नहीं पढ़ सकते](/docs/api-reference/api-reference#ऐसा-रिकॉर्ड-बदलना-या-हटाना-जिसे-आप-नहीं-पढ़-सकते) और [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **किसी दूसरे रिकॉर्ड के ज़रिए पढ़ा जाने वाला रिकॉर्ड केवल ऐसे रिकॉर्ड के अंतर्गत बनाया जाता है जिसे उसका निर्माता पढ़ सकता है।** किसी घटना, अलर्ट, एपिसोड या रखरखाव इवेंट के नोट्स, स्थिति टाइमलाइन और फ़ीड, किसी स्थिति पृष्ठ की घोषणाएँ, डोमेन, समूह और स्वामी, किसी ऑन-कॉल नीति के एस्केलेशन नियम और किसी दूसरे रिकॉर्ड के ज़रिए पढ़े जाने वाले अन्य रिकॉर्ड — डैशबोर्ड, API, Terraform या MCP टूल से — केवल ऐसे रिकॉर्ड के अंतर्गत बनाए जाते हैं जिसे कॉलर पढ़ सकता है, उसी नियम से जिसका पालन उसका पढ़ना करता है: कॉलर की उसे पढ़ने की अनुमति जिन लेबल या स्वामियों तक पहुँचती है, उसमें से वह घटाकर जो उसे पढ़ने पर लेबल वाला ब्लॉक हटा देता है। जिसे कॉलर नहीं पढ़ सकता, वह ऐसे अस्वीकार किया जाता है जैसे वह मौजूद ही न हो, फ़ील्ड और ID बताने वाले `400` के साथ, और कुछ नहीं लिखा जाता। कोई निजी घटना, अलर्ट या एपिसोड इन्हें केवल अपने स्वामियों से, सीधे या किसी टीम के ज़रिए, और प्रोजेक्ट स्वामियों और प्रोजेक्ट एडमिन से लेता है। घोषणा केवल उन स्थिति पृष्ठों पर बनाई जाती है जिन्हें कॉलर पढ़ सकता है, उनमें से हर एक पर, और जिस कॉलर की स्थिति पृष्ठ पढ़ने की अनुमति केवल उनमें से कुछ तक पहुँचती है, वह कम से कम एक बताता है। OneUptime के साथ आने वाली भूमिकाएँ पहले की तरह काम करती हैं, और वह कस्टम भूमिका या API कुंजी भी जो पूरे प्रोजेक्ट में उन रिकॉर्ड को पढ़ती है जिनके अंतर्गत वह बनाती है। बदलाव एकल अनुमतियों से बनी भूमिकाओं के लिए है: घटनाएँ पढ़ने की अनुमति के बिना `CreateIncidentInternalNote` अब कोई नोट नहीं बनाता, जहाँ पहले वह किसी भी घटना में नोट जोड़ सकता था, और कुछ लेबल या **स्वामित्व वाले** दायरे तक सीमित `ReadProjectIncident` के साथ वह केवल उन्हीं घटनाओं में नोट जोड़ता है। मॉनिटर का स्थिति इतिहास भी उसी नियम का पालन करता है: कोई व्यक्ति जो घटना घोषित या संपादित करता है, वह उन मॉनिटर की स्थिति बदलती है जिन्हें वह व्यक्ति पढ़ सकता है और बाकी को जैसे हैं वैसे छोड़ देती है। किसी कस्टम भूमिका या API कुंजी को ऐसी हर क्रिएट अनुमति के साथ उस रिकॉर्ड की पढ़ने की अनुमति दें जिसके अंतर्गत वह बनाती है। [अनुरोध द्वारा बताए गए रिकॉर्ड](/docs/api-reference/api-reference#अनुरोध-जिन-रिकॉर्ड-का-नाम-लेता-है) और [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **किसी दूसरे रिकॉर्ड के अंतर्गत ले जाया गया या किसी सूची में और रिकॉर्ड पाने वाला रिकॉर्ड केवल वही रिकॉर्ड पाता है जिन्हें उसे बदलने वाला पढ़ सकता है, और लेबलों या स्वामित्व दायरे तक सीमित बनाने की अनुमति उस रिकॉर्ड पर भी लागू होती है जिसे वह बनाती है।** किसी दूसरे रिकॉर्ड के ज़रिए पढ़े जाने वाले रिकॉर्ड को ले जाने वाला बदलाव — और स्थिति पृष्ठों पर रखी गई घोषणा, किसी दूसरी सेवा में ले जाया गया नियम — उसी नियम का पालन करता है जिसका पालन क्रिएट करता है: पैरेंट के रूप में वह जो भी रिकॉर्ड जोड़ता है वह ऐसा होना चाहिए जिसे कॉलर पढ़ सकता है, नहीं तो बदलाव फ़ील्ड और ID बताने वाले `400` के साथ अस्वीकार किया जाता है, और कुछ नहीं लिखा जाता। कोई क्रिएट या बदलाव जिन रिकॉर्ड को सूचीबद्ध करता है — किसी घटना के मॉनिटर, किसी अलर्ट की सेवाएँ, किसी रखरखाव इवेंट के स्थिति पृष्ठ — वे उस प्रकार के रिकॉर्ड को पढ़ने की कॉलर की अनुमति के भीतर रहते हैं जब उसके पास ऐसी अनुमति हो, और हर हाल में उसे पढ़ने पर लेबल वाले ब्लॉक के भीतर। कोई बदलाव जो चीज़ जहाँ है वहीं छोड़ देता है, पैरेंट के रूप में या किसी सूची में, उसे फिर से नहीं जाँचा जाता। लेबलों तक सीमित क्रिएट अनुमति केवल ऐसे रिकॉर्ड बनाती है जिन पर उसका कोई लेबल हो — जिस रिकॉर्ड के अपने लेबल नहीं होते, उसके लिए ऐसे रिकॉर्ड के अंतर्गत के रिकॉर्ड जिस पर वह लेबल हो — जब तक उस प्रकार के रिकॉर्ड को बनाने की कोई दूसरी अनुमति पूरे प्रोजेक्ट तक न पहुँचती हो, और क्रिएट अनुमति पर लेबल वाला ब्लॉक उसके किसी लेबल वाले रिकॉर्ड को अस्वीकार करता है; दोनों में से कोई भी लेबल बताने वाले `422` के साथ अस्वीकार किया जाता है। **स्वामित्व वाले** दायरे वाली क्रिएट अनुमति मॉनिटर, स्थिति पृष्ठ या अपने स्वामियों वाला कोई दूसरा रिकॉर्ड केवल किसी व्यक्ति के लिए बनाती है, जो उसका स्वामी बन जाता है, और नोट केवल ऐसी घटना पर जिसका स्वामी वह व्यक्ति या उनकी कोई टीम है। जिन भूमिकाओं और API कुंजियों की अनुमतियाँ पूरे प्रोजेक्ट तक पहुँचती हैं, वे पहले की तरह काम करती हैं; लेबलों तक सीमित भूमिका को उसके बनाए हर रिकॉर्ड पर उनमें से एक लेबल दें। मॉनिटर, घटना, अलर्ट, रखरखाव इवेंट, स्थिति पृष्ठ या टेम्पलेट बनाते समय चुने गए स्वामी, और ऑन-कॉल नीति बनाते समय चुना गया पहला एस्केलेशन नियम, उनके निर्माता के लिए जोड़े जाते हैं, तब भी जब निर्माता का अपना पढ़ना नए रिकॉर्ड तक नहीं पहुँचता। ऐसा चुनाव जिस तक उसे जोड़ने की उनकी अनुमति नहीं पहुँचती — उदाहरण के लिए, ऐसे लेबलों तक सीमित जो नए रिकॉर्ड पर नहीं हैं — क्रिएट को अस्वीकार कर देता है, और कुछ भी सहेजा नहीं जाता। [अनुरोध द्वारा बताए गए रिकॉर्ड](/docs/api-reference/api-reference#अनुरोध-जिन-रिकॉर्ड-का-नाम-लेता-है) और [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **कोई लिखना जिस एक रिकॉर्ड को बताता है, और किसी रिकॉर्ड के लेबल का बदलाव, भी कॉलर की अनुमतियों के भीतर रहते हैं।** कोई क्रिएट या बदलाव अपने ही किसी फ़ील्ड में जिस एक रिकॉर्ड को बताता है — किसी अलर्ट का मॉनिटर, वह मॉनिटर जिसे स्थिति पृष्ठ का कोई संसाधन दिखाता है, किसी लागत बजट की सेवा, वह घटना जिससे कोई रनबुक रन जुड़ा है — वह अपने किसी भी नाम के तहत उसी नियम का पालन करता है जिसका पालन लिखने द्वारा सूचीबद्ध रिकॉर्ड करते हैं: जो रिकॉर्ड उस प्रकार के रिकॉर्ड को पढ़ने की कॉलर की अनुमति से बाहर है, या जिस पर ऐसा लेबल है जिसे उसे पढ़ने पर ब्लॉक हटा देता है, वह फ़ील्ड और ID बताने वाले `400` के साथ अस्वीकार किया जाता है, और कुछ नहीं लिखा जाता। कोई बदलाव इसकी जाँच केवल तब करता है जब वह कोई दूसरा रिकॉर्ड बताता है। OneUptime के ग्लोबल प्रोब और AI एजेंट हर प्रोजेक्ट के लिए खुले रहते हैं। कोई सेवा अपने कॉलर के लिए जो रिकॉर्ड भरती है — वे मॉनिटर, स्थिति पृष्ठ और ऑन-कॉल नीतियाँ जिन्हें कोई घटना टेम्पलेट उससे घोषित घटना में जोड़ता है — उनकी जाँच भी इसी तरह होती है, कुछ भी सहेजे जाने से पहले और घटना को अपना नंबर मिलने से पहले। किसी रिकॉर्ड पर लगे लेबल का बदलाव उसे बदलने की कॉलर की अनुमति के भीतर रखता है: लेबलों तक सीमित होने पर, रिकॉर्ड पर उनमें से एक लेबल बना रहता है, और उसे बदलने पर लेबल वाला ब्लॉक उसे अपने किसी लेबल को देने से इनकार करता है; दोनों में से कोई भी लेबल बताने वाले `422` के साथ अस्वीकार किया जाता है। जिस निर्माता की बनाने की अनुमति केवल उसी तक पहुँचती है जिसका वह स्वामी है, उसे सहेजने के तुरंत बाद, रिकॉर्ड के साथ कुछ और होने से पहले, स्वामी बना दिया जाता है, और जब यह विफल होता है तो रिकॉर्ड फिर से हटा दिया जाता है और क्रिएट `500` के साथ अस्वीकार किया जाता है। मॉनिटर, घटनाओं, अलर्ट, रखरखाव इवेंट और उनके टेम्पलेट के स्वामी अब उस रिकॉर्ड के ज़रिए पढ़े जाते हैं जिसके वे स्वामी हैं, जैसे किसी स्थिति पृष्ठ और किसी सेवा के स्वामी पढ़े जाते हैं। जिन भूमिकाओं और API कुंजियों की अनुमतियाँ पूरे प्रोजेक्ट तक पहुँचती हैं, वे पहले की तरह काम करती हैं; लेबलों तक सीमित कस्टम भूमिका या API कुंजी को उन रिकॉर्ड का पढ़ना दें जिन्हें वह बताती है। [अनुरोध द्वारा बताए गए रिकॉर्ड](/docs/api-reference/api-reference#अनुरोध-जिन-रिकॉर्ड-का-नाम-लेता-है) और [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **कोई सब्सक्रिप्शन, किसी नियम का Run Now, कोई LLM प्रदाता सूची और किसी AI योजना का अनुमोदन जहाँ तक पहुँचते हैं, वह उनकी अनुमति के भीतर रहता है।**
  - स्थिति पृष्ठ सब्सक्रिप्शन केवल अपने स्थिति पृष्ठ के संसाधन बताता है। स्थिति पृष्ठ पर साइन-अप या बदलाव केवल वे संसाधन बताता है जिन्हें पृष्ठ दिखाता है, इसलिए वह नहीं जिसका मॉनिटर आर्काइव है, और टीम, API कुंजी या वर्कफ़्लो द्वारा क्रिएट या बदलाव केवल सब्सक्राइबर के पृष्ठ के संसाधन बताता है; कोई भी दूसरा संसाधन, किसी मौजूद न होने वाले संसाधन की तरह, फ़ील्ड और ID बताने वाले `400` के साथ अस्वीकार किया जाता है। कोई बदलाव केवल उन संसाधनों के बारे में पूछता है जिन्हें वह जोड़ता है, इसलिए सब्सक्रिप्शन वह बनाए रखता है जो वह पहले से बताता है। इससे पहले सहेजा गया ऐसा सब्सक्रिप्शन जो किसी दूसरे पृष्ठ का संसाधन बताता है, जैसा है वैसा छोड़ दिया जाता है: उसे इवेंट के बारे में केवल उसके अपने पृष्ठ के संसाधनों के ज़रिए बताया जाता है, जैसा हमेशा होता था।
  - किसी नेटवर्क की साइट असाइनमेंट, डिवाइस लेबल और ऑटो आयात नियमों पर **अभी चलाएँ** के लिए ऐसी अनुमतियाँ चाहिए जो पूरे प्रोजेक्ट तक पहुँचें, जैसा हर दूसरे नियम का **अभी चलाएँ** चाहता है: नियम का संपादन, और `EditNetworkDevice` — या, ऑटो आयात नियम के लिए, `CreateNetworkDevice`, और `CreateProjectMonitor` जब नियम में मॉनिटर टेम्पलेट हो। लेबलों या स्वामित्व वाले संसाधनों तक सीमित अनुमति `422` के साथ अस्वीकार की जाती है, और हर नियम के **अभी चलाएँ** के लिए, किसी रन द्वारा बदले जाने वाले संसाधनों पर टीम का लेबल वाला ब्लॉक भी: रन उन लेबल वाले संसाधनों को भी बदल देता। नियम चलाने वाली भूमिका या API कुंजी को ये अनुमतियाँ प्रोजेक्ट के सभी संसाधनों के दायरे के साथ दें।
  - LLM प्रदाता केवल प्रोजेक्ट के वे सदस्य पढ़ते हैं जो उसकी सेटिंग्स पढ़ सकते हैं (`ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `Viewer`, `SettingsAdmin`, `SettingsMember`, `SettingsViewer` और `ReadProjectLlm`); जो अनुरोध साइन इन नहीं है उसे `401` मिलता है। **प्रोजेक्ट सेटिंग्स → एआई → LLM प्रदाता** पर ग्लोबल LLM प्रदाताओं की सूची उनका नाम, विवरण और मूल्य साइन इन किए हुए किसी भी व्यक्ति को दिखाती है।
  - SSH कमांड वाली AI कमांड योजना को अनुमोदित करने के लिए रनबुक क्रेडेंशियल पढ़ने की अनुमति चाहिए (`ReadRunbookCredential`, या `ProjectOwner` या `ProjectAdmin`), जैसा किसी रनबुक कदम में क्रेडेंशियल बताने के लिए चाहिए; इसके बिना अनुमोदन `422` के साथ अस्वीकार किया जाता है और कुछ नहीं चलता। ऐसा स्वचालित सुधार नियम सहेजना जो OneUptime AI को बिना पूछे अपनी कमांड चलाने देता है — OneUptime AI का कमांड बनाना, **बिना पूछे ठीक करें** और कमांड अलाउलिस्ट — के लिए वही अनुमति चाहिए जब सहेजना इसे चालू करता है (ऐसे नियम को चालू करना भी शामिल) या अलाउलिस्ट पैटर्न या Runner जोड़ता है। जो नियम पहले से इस तरह चलते हैं वे चलते रहते हैं, और उन्हें सीमित करने या इसे बंद करने के लिए और कुछ नहीं चाहिए। SSH क्रेडेंशियल रखने वाले Runner के लिए **AI उपचार कमांड चलाता है** चालू करने के लिए वही अनुमति चाहिए; जो Runner उन्हें पहले से चलाता है वह ऐसा करता रहता है। `ReadRunbookCredential` को उनकी टीम में जोड़े जाने पर `ProjectMember` और रनबुक भूमिकाएँ ऐसी योजनाएँ अनुमोदित करती हैं।
  [सब्सक्राइबर को संसाधन और इवेंट प्रकार चुनने देना](/docs/status-pages/subscribers#सब्सक्राइबर-को-संसाधन-और-इवेंट-प्रकार-चुनने-देना), [मौजूदा संसाधनों पर नियम चलाएँ](/docs/configuration/run-rules-now#शुरू-करने-से-पहले) और [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **किसी संसाधन का स्वामी कौन है, और क्रेडेंशियल रखने वाली सेटिंग, केवल वही बता सकता है जो उन्हें पढ़ सकता है।** हर संसाधन के स्वामी — ऑन-कॉल नीतियाँ और शेड्यूल, मॉनिटर समूह, डैशबोर्ड, इनकमिंग कॉल नीतियाँ, वर्कफ़्लो, रनबुक, प्रोब, होस्ट और क्लस्टर, SLO और बाकी — अब उस संसाधन के ज़रिए सूचीबद्ध किए, पढ़े, जोड़े और हटाए जाते हैं जिसके वे स्वामी हैं, जैसे किसी मॉनिटर, स्थिति पृष्ठ और सेवा के स्वामी: लेबलों तक सीमित भूमिका या API कुंजी अपने लेबल वाले संसाधनों के स्वामियों तक पहुँचती है, संसाधन पढ़ने पर लेबल वाला ब्लॉक उनके स्वामियों को बाहर रखता है, और केवल स्वामियों पर अनुमति किसी तक नहीं पहुँचती। इनकमिंग कॉल नीतियों के स्वामी अब ऑन-कॉल भूमिकाओं के बजाय नीति की अपनी भूमिकाएँ (`SettingsAdmin`, `SettingsMember`, `SettingsViewer`) लेते हैं। ऐसा क्रिएट या बदलाव जो SMTP सर्वर, कॉल और SMS प्रदाता, रनबुक क्रेडेंशियल, SNMP क्रेडेंशियल, वीडियो कॉल कनेक्शन या API कुंजी बताता है — किसी स्थिति पृष्ठ का SMTP सर्वर या कॉल और SMS प्रदाता, किसी इनकमिंग कॉल नीति का प्रदाता, वह क्रेडेंशियल जो कोई Kubernetes क्लस्टर OneUptime AI को देता है, किसी नेटवर्क डिवाइस या साइट के SNMP क्रेडेंशियल, किसी वीडियो कॉल का कनेक्शन, किसी API कुंजी अनुमति की कुंजी, किसी रनबुक के SSH और Kubernetes कदमों का क्रेडेंशियल — उसे उस प्रकार की सेटिंग पढ़ने की अनुमति चाहिए, नहीं तो वह फ़ील्ड और ID बताने वाले `400` के साथ अस्वीकार किया जाता है; जो बदलाव रिकॉर्ड द्वारा पहले से बताई गई सेटिंग को बनाए रखता है, उसके बारे में नहीं पूछा जाता। जो भूमिका स्थिति पृष्ठ संपादित करती है लेकिन प्रोजेक्ट के SMTP सर्वर या कॉल और SMS प्रदाता नहीं पढ़ सकती, जैसे `StatusPageAdmin`, वह अब किसी स्थिति पृष्ठ के लिए उन्हें नहीं चुनती; रनबुक लेखक को किसी कदम में क्रेडेंशियल बताने के लिए `ReadRunbookCredential` चाहिए। ख़रीदने के लिए नंबर खोजने, और किसी कॉल और SMS प्रदाता के अपने नंबर सूचीबद्ध करने के लिए, उस प्रदाता का वही पढ़ना चाहिए जिसे वे बताते हैं। प्रोजेक्ट कहाँ से ख़रीदा गया — उसका रीसेलर, उसका रीसेलर प्लान और उसका लाइसेंस — यह केवल OneUptime सेट करता है: `resellerId`, `resellerPlanId`, `resellerLicenseId` या उनके संबंध भेजने वाला प्रोजेक्ट क्रिएट फ़ील्ड बताने वाले `400` के साथ अस्वीकार किया जाता है, जैसे उनका बदलाव पहले से किया जाता था। [अनुरोध द्वारा बताए गए रिकॉर्ड](/docs/api-reference/api-reference#अनुरोध-जिन-रिकॉर्ड-का-नाम-लेता-है) और [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **स्वामियों को जोड़ना और हटाना `Owned` दायरे में रहता है।** किसी संसाधन के स्वामियों को जोड़ने और हटाने की अनुमति — जैसे `MonitorAdmin`, `MonitorMember` या `ProjectMember`, जो किसी टीम को सीधे या किसी कस्टम भूमिका के ज़रिए दी गई हो — जिसका दायरा `Owned` हो, अब उन्हें केवल उन्हीं संसाधनों पर जोड़ती और हटाती है जिनके स्वामी उसके लोग या उनकी टीमें हैं, चाहे वे कितने भी और संसाधन पढ़ सकें। पहले यह उन सभी संसाधनों के स्वामियों तक पहुँचती थी जिन्हें वे पढ़ सकते थे। स्वामी अब भी संसाधन के माध्यम से ही पढ़े जाते हैं, और पूरे प्रोजेक्ट पर दी गई अनुमतियाँ, API कुंजियाँ और वर्कफ़्लो कदम किसी भी स्वामी को जोड़ते और हटाते हैं। जो व्यक्ति ऐसे संसाधनों के स्वामियों को प्रबंधित करता है जिनका वह स्वामी नहीं है, उसे यह अनुमति पूरे प्रोजेक्ट पर या लेबल तक सीमित करके दें। [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **स्वामियों वाले हर संसाधन को `Owned` दायरा संकुचित करता है।** मॉनिटर समूहों, ऑन-कॉल अनुसूचियों, अलर्ट और घटना एपिसोड, इनकमिंग कॉल नीतियों, घटना और रखरखाव टेम्पलेट, प्रोब, Runner और AI एजेंट के भी स्वामी होते हैं, और `Owned` दायरे वाली अनुमति — जैसे `MonitorAdmin`, `OnCallMember` या `ProjectMember` — अब केवल उन्हीं को बदलती और हटाती है जिनके स्वामी उसके लोग या उनकी टीमें हैं, और स्वामियों को भी केवल उन्हीं पर जोड़ती और हटाती है। जो इनमें से किसी का हिस्सा है, वह उसके साथ चलता है: किसी अनुसूची की परतें, उनमें शामिल लोग और उसका साझा कैलेंडर लिंक, किसी इनकमिंग कॉल नीति के एस्केलेशन नियम, किसी एपिसोड के नोट, स्थिति परिवर्तन और भूमिका सदस्य, और किसी मॉनिटर समूह के मॉनिटर। घटनाएँ और अलर्ट, एक-एक करके या कई एक साथ, किसी एपिसोड में केवल वहीं जोड़े जाते हैं जहाँ व्यक्ति या उसकी टीम उनकी स्वामी है। मॉनिटर समूह, एपिसोड और इनकमिंग कॉल नीतियाँ अब केवल वहीं पढ़ी जाती हैं जहाँ आप उनके स्वामी हैं; प्रोब, Runner, AI एजेंट, ऑन-कॉल अनुसूचियाँ और टेम्पलेट अब भी पूरे पढ़े जाते हैं, ताकि उन्हें चुना जा सके — सिवाय किसी Runner की कुंजी के, जो केवल वहीं दिखती है जहाँ आप उसके स्वामी हैं। जो कोई `Owned` दायरे वाली अनुमति से इनमें से कोई बनाता है, वह उसका स्वामी बना दिया जाता है; जिसका कोई स्वामी नहीं है, उसे केवल पूरे प्रोजेक्ट पर दी गई अनुमति ही बदलती है, इसलिए अपनी टीमों को उनका स्वामी बनाइए जिनकी वे देखभाल करती हैं — कोई ग्रुपिंग नियम जो एपिसोड खोलता है, उसे उस नियम के एपिसोड स्वामी मिलते हैं। [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **हर अनुदान और दायरा उस चीज़ को सीमित करता है जिस तक वह पहुँचता है, और जिस रिकॉर्ड को आप नहीं पढ़ सकते उसका ID से पढ़ना `404` का जवाब देता है।** वही नियम अब उन जगहों पर भी लागू होता है जहाँ वह अभी तक नहीं पहुँचा था:
  - ID से एक रिकॉर्ड पढ़ना (`POST /api/<resource>/<id>/get-item`) तब `404` का जवाब देता है जब रिकॉर्ड मौजूद नहीं है, किसी दूसरे प्रोजेक्ट में है या ऐसा है जिसे कॉलर नहीं पढ़ सकता — हर स्थिति के लिए वही जवाब, जैसा ID से बदलाव या हटाना पहले से देता है। पहले यह खाली बॉडी के साथ `200` का जवाब देता था। डैशबोर्ड ऐसे रिकॉर्ड को पहले की तरह नहीं मिला दिखाता है। MCP टूल ऐसी नहीं-मिला त्रुटि के साथ जवाब देते हैं जो सूची टूल की ओर इशारा करती है, और CLI कोड `3` के साथ बाहर निकलता है। Terraform प्रोवाइडर रिफ़्रेश करते समय उस संसाधन को अपनी स्थिति से हटा देता है जिसे वह अब नहीं पढ़ सकता, और अगली योजना उसे फिर से बनाती है: Terraform जिस API कुंजी का उपयोग करता है, उसे हर प्रबंधित संसाधन पढ़ने के लिए अनुमतियाँ और लेबल दें ([समस्या निवारण](/docs/terraform/troubleshooting#कोई-संसाधन-state-छोड़-देता-है-और-अगला-apply-उसे-फिर-से-बनाता-है) देखें)।
  - लेबलों तक सीमित **All Operational Resources** अनुमति (`ReadAllOperationalResources`, `EditAllOperationalResources`, `DeleteAllOperationalResources`) पहले प्रोजेक्ट के हर मॉनिटर, घटना, स्थिति पृष्ठ और दूसरे ऑपरेशनल संसाधन तक पहुँचती थी, उसके लेबल चाहे जो हों। अब यह उनमें से उन तक पहुँचती है जिन पर उसका कोई लेबल है, जैसे हर संसाधन की उन्हीं लेबलों तक सीमित अपनी अनुमति पहुँचती है, और उस पर लेबल वाला ब्लॉक उन लेबल वाले संसाधनों को उससे हटा देता है जो वह देती है। जिस टीम या API कुंजी को हर संसाधन चाहिए, वह यह अनुमति **सभी** दायरे पर रखती है।
  - जब कोई भूमिका घटनाएँ केवल **स्वामित्व वाले** दायरे पर पढ़ सकती है, तो किसी घटना के ज़रिए पढ़े जाने वाले रिकॉर्ड — उसके नोट्स, स्थिति टाइमलाइन, फ़ीड और ऐसे ही — उन घटनाओं के होते हैं जिनके स्वामी उसके लोग या उनकी टीमें हैं, पढ़ने, बदलने और हटाने के लिए एक समान, रिकॉर्ड के लिए अनुमति का दायरा चाहे जो हो। यही अलर्ट, एपिसोड, अनुसूचित रखरखाव, मॉनिटर, ऑन-कॉल नीतियों, स्थिति पृष्ठों और हर उस रिकॉर्ड के लिए लागू होता है जिसके ज़रिए दूसरे पढ़े जाते हैं: किसी एपिसोड के नोट्स, या किसी स्थिति पृष्ठ की घोषणाएँ, पहले हर एपिसोड या स्थिति पृष्ठ के नोट्स या घोषणाओं तक पहुँचती थीं।
  - टेलीमेट्री हटाना — लॉग, ट्रेस, मेट्रिक्स, अपवाद, प्रोफ़ाइल और सेशन रीप्ले — उन संसाधनों तक सीमित रहता है जिनकी टेलीमेट्री कॉलर पढ़ भी सकता है और हटा भी सकता है, उनमें से वे घटाकर जिन्हें लेबल वाला ब्लॉक हटा देता है, और एक बार में एक प्रोजेक्ट में किया जाता है: कॉलर के सभी प्रोजेक्ट में किया गया अनुरोध अस्वीकार किया जाता है। ID से एक पंक्ति का ऐसा हटाना जो किसी तक नहीं पहुँचता `404` का जवाब देता है, या `422` जब कॉलर पंक्ति पढ़ सकता है लेकिन हटा नहीं सकता।
  - किसी स्थिति पृष्ठ के SAML और OIDC साइन-इन प्रदाता `ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `Viewer` और **Read Status Page SSO** और **Read Status Page OIDC** अनुमतियों द्वारा पढ़े जाते हैं, और अब हर उस सदस्य द्वारा नहीं जो स्थिति पृष्ठ पढ़ सकता है। स्थिति पृष्ठ का अपना साइन-इन पृष्ठ प्रभावित नहीं होता।

  [ID से एक रिकॉर्ड पढ़ना](/docs/api-reference/api-reference#किसी-रिकॉर्ड-को-उसकी-id-से-पढ़ना) और [उपयोगकर्ता, टीमें और अनुमतियाँ](/docs/permissions/index) देखें।
- **Runbook Member रनबुक चलाता है और कोई नहीं बनाता।** `RunbookMember` पहले रनबुक, Runner और उनके स्वामी बना और हटा सकता था, हालाँकि उन्हें संपादित नहीं कर सकता था। अब यह रनबुक और उनके रन खोलता है और उन्हें चलाता है — रन शुरू करता है, उसके कदम पूरे करता है या छोड़ता है, उसे रद्द करता है — और उनमें से कोई भी बनाता, बदलता या हटाता नहीं: रनबुक बनाने वाले लोगों को `RunbookAdmin` दें। कोई भूमिका भी केवल वही रनबुक चलाती है जिन तक उसके लेबल और स्वामित्व दायरा पहुँचते हैं, उस भूमिका के अपने अनुदान से पढ़ी गई: पहले, कुछ लेबल तक सीमित `RunbookMember` प्रोजेक्ट की हर रनबुक चला सकता था, रनबुक के पृष्ठ से, उसकी API से या किसी सुधार सुझाव को अनुमोदित करके। जो रनबुक नहीं चला सकता, उसके लिए **अभी चलाएँ** लॉक रहता है, और कारण उसके टूलटिप में होता है। `WorkflowMember` अब किसी वर्कफ़्लो के स्वामी नहीं जोड़ता या हटाता। [अनुमतियाँ](/docs/runbooks/configuration#अनुमतियाँ) देखें।
- **बिलिंग भूमिकाएँ वही करती हैं जो वे कहती हैं।** `BillingViewer` प्रोजेक्ट के बिलिंग पृष्ठ और रिकॉर्ड पढ़ता है — प्लान और सब्सक्रिप्शन, इनवॉइस, उपयोग, बैलेंस, AI क्रेडिट, भुगतान के तरीके और बिलिंग संपर्क विवरण — और कुछ नहीं बदलता। `BillingMember` इनवॉइस डाउनलोड भी करता है और बिलिंग संपर्क विवरण बदलता है, और `BillingAdmin` वह करता है जो `BillingMember` करता है और SMS, फ़ोन कॉल, WhatsApp और Telegram चालू-बंद करता है। पहले, केवल `BillingViewer` या `BillingMember` वाली टीम या API कुंजी इनमें से कुछ भी नहीं पढ़ सकती थी, और बिलिंग पृष्ठ स्वामियों के अलावा सभी के लिए विफल होता था। **Manage Billing** अब इनवॉइस पढ़ता और उनका भुगतान भी करता है। प्लान, भुगतान के तरीके या बैलेंस बदलने, और इनवॉइस का भुगतान करने के लिए अब भी `ProjectOwner` या **Manage Billing** चाहिए: ये बटन बाकी सभी के लिए लॉक रहते हैं, और बताते हैं कि कौन कर सकता है।
- **स्वामियों के ईमेल टीम ब्लॉक का पालन करते हैं।** प्रोजेक्ट स्वामियों को मिलने वाले ईमेल — प्लान में बदलाव, प्लान के कारण रोक, AI सीमाएँ और क्रेडिट, कम बैलेंस — उन सदस्यों को जाते हैं जिनके पास `ProjectOwner` है, और अब उस व्यक्ति को नहीं जिसे कोई टीम इससे ब्लॉक करती है। लंबित आमंत्रण सदस्यता नहीं है।
- **हर भूमिका का विवरण बताता है कि भूमिका क्या करती है।** भूमिका चुनने वाले के विवरणों को हर भूमिका की अनुमतियों से जाँचा गया। जो विवरण भूमिका के काम से अधिक का वादा करते थे — `SettingsAdmin` की API कुंजियाँ, टीमें, लेबल, SSO और डोमेन, `TelemetryAdmin` की पाइपलाइन और इनजेस्शन कुंजियाँ, `MonitorAdmin` के प्रोब और सीक्रेट, `StatusPageAdmin` का SSO — अब बताते हैं कि वह क्या करती है, और जो बहुत कम कहते थे, जैसे `ProjectMember` का "can view most resources", अब बताते हैं कि वह क्या बदलती है। किसी दूसरी भूमिका ने कुछ नहीं खोया जो वह कर सकती थी: केवल ऊपर वाले `RunbookMember` और `WorkflowMember` ने खोया। **Create Team** अब `ProjectMember`, `SettingsAdmin` और `SettingsMember` को नहीं दिया जाता: किसी टीम के नाम के लिए `ProjectAdmin` या **Create Team** चाहिए, इसलिए वे कभी टीम बना ही नहीं सकते थे।
- **Slack, Microsoft Teams या GitHub को जोड़ना जो पूरा नहीं होता, उसी पृष्ठ पर कारण बताता है जहाँ से वह शुरू हुआ था।** पूरा होते समय विफल हुआ कनेक्शन — Slack द्वारा अस्वीकार किया गया टोकन एक्सचेंज, विफल पढ़ना या लिखना — ब्राउज़र को बिना किसी जवाब के इंतज़ार में छोड़ सकता था; अस्वीकार किया गया Slack या GitHub कनेक्शन एक खाली त्रुटि पृष्ठ पर समाप्त होता था, और Microsoft Teams और GitHub वाले वह दिखा सकते थे जो Microsoft या GitHub ने जवाब दिया था। अब ब्राउज़र हमेशा उस पृष्ठ पर वापस जाता है जहाँ से कनेक्शन शुरू हुआ था — प्रोजेक्ट सेटिंग्स में या आपकी अपनी उपयोगकर्ता सेटिंग्स में Slack या Microsoft Teams, कोड रिपॉजिटरी पर GitHub — जो आपकी भाषा में बताता है कि यह नहीं जुड़ा और क्यों, और वहीं उसका कनेक्ट बटन होता है। प्रदाता ने जो जवाब दिया वह केवल सर्वर लॉग में होता है। जो लिंक अब उपयोग नहीं किया जा सकता वह `/dashboard/connect-return` पर जाता है, जो आपके खुले प्रोजेक्ट में प्रदाता का पृष्ठ खोलता है। कॉन्फ़िगर करने के लिए कुछ नहीं: Slack ऐप, Microsoft ऐप पंजीकरण और GitHub App के रीडायरेक्ट URL वही रहते हैं। [Slack](/docs/self-hosted/slack-integration#समस्या-निवारण), [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#कनेक्ट-करना-पूरा-नहीं-हुआ) और [GitHub](/docs/self-hosted/github-integration#समस्या-निवारण) देखें।
- **सर्वर एडमिन किसी प्रोजेक्ट के भीतर किसी प्लान से बँधा नहीं है।** जहाँ बिलिंग चालू है, वहाँ सर्वर एडमिन द्वारा API के अपने रूट के ज़रिए किसी प्रोजेक्ट में किया गया अनुरोध — टेस्ट सूचना, GitHub कनेक्शन शुरू करना — प्रोजेक्ट के प्लान से बँधा होता था, जबकि रिकॉर्ड बनाना कभी नहीं। अब हर जगह एक ही नियम लागू होता है: किसी प्रोजेक्ट में काम करने वाला सर्वर एडमिन किसी प्लान से बँधा नहीं है, और बाकी सभी प्रोजेक्ट के प्लान से बँधे हैं। बिलिंग बंद वाले इंस्टॉल, जो सेल्फ़-होस्टेड का डिफ़ॉल्ट है, कोई बदलाव नहीं देखते।
- **स्थिति बदलने के लिए स्थिति टाइमलाइन की अनुमति चाहिए, और कुछ नहीं।** कोई घटना, अलर्ट, एपिसोड या रखरखाव इवेंट अपनी स्थिति, और कोई मॉनिटर अपनी स्थिति, अपनी स्थिति टाइमलाइन पर एक नई पंक्ति से बदलता है, और फिर रिकॉर्ड नई स्थिति ले लेता है। वह दूसरा लिखना पहले आपकी अपनी अनुमतियों से किया जाता था, इसलिए **Create Incident State Timeline** वाली लेकिन **Edit Incident** के बिना कस्टम भूमिका — या **Edit Incident** पर ब्लॉक वाली टीम — का बदलाव टाइमलाइन पर दर्ज होता था और घटना पर अस्वीकार हो जाता था, जो अपनी पुरानी स्थिति में रहती थी। टाइमलाइन पंक्ति की अनुमति मिलते ही OneUptime अब रिकॉर्ड की स्थिति ख़ुद लिखता है, इसलिए वे भूमिकाएँ स्थितियाँ बदलती हैं। अगर आपने किसी टीम को स्थितियाँ बदलने से रोकने के लिए संपादन पर ब्लॉक का उपयोग किया था, तो इसके बजाय स्थिति टाइमलाइन की क्रिएट अनुमति ब्लॉक करें। बदलाव के साथ पोस्ट किए गए नोट के लिए अब भी नोट की अपनी अनुमति चाहिए। शुरू होने के बाद विफल हुआ स्थिति बदलाव अब उसी रिकॉर्ड के अगले बदलाव को भी नहीं रोकता: अगला तुरंत आगे बढ़ता है, जहाँ पहले वह लगभग दस सेकंड इंतज़ार करता था और फिर उस लॉक के बिना आगे बढ़ता था जो दो बदलावों को आपस में टकराने से रोकता है। [स्थिति बदलना](/docs/permissions/index#स्थिति-बदलना) देखें।
- **घटना घोषित करते समय अलर्ट स्वीकार करने के लिए वही चाहिए जो उन्हें कहीं और स्वीकार करने के लिए चाहिए।** अलर्ट से घटना घोषित करना, उन्हें स्वीकार करने वाला बॉक्स चेक करके — API में `acknowledgeAlertsToLink` — पहले उसके द्वारा स्वीकार किए गए हर अलर्ट के लिए **Create Alert State Timeline** के साथ **Edit Alert** भी माँगता था, जो उन्हीं अलर्ट को उनके अपने पृष्ठों पर एक-एक करके स्वीकार करने से अधिक था। अब इसके लिए केवल **Create Alert State Timeline** चाहिए, जो आपके लेबल, स्वामियों और हर अलर्ट की गोपनीयता से सीमित होती है जैसे अलर्ट के पृष्ठ पर, इसलिए उस अनुमति वाली लेकिन **Edit Alert** के बिना कस्टम भूमिका — या **Edit Alert** पर ब्लॉक वाली टीम — घोषित करते समय अलर्ट स्वीकार करती है। **Create Alert State Timeline** पर ब्लॉक अब भी किसी टीम को इससे रोकता है, और बिल्ट-इन भूमिकाओं को कोई बदलाव नहीं दिखता। डैशबोर्ड का बॉक्स भी यही माँगता है, और Terraform अलर्ट से घटनाएँ घोषित नहीं करता, इसलिए वहाँ कुछ नहीं बदलता। [घोषित करते समय अलर्ट स्वीकार करना](/docs/incidents/linked-alerts#घोषित-करते-समय-अलर्ट-स्वीकार-करना) देखें।
- **किसी इनकमिंग कॉल नीति के फ़ोन नंबर नीति की भूमिकाओं का पालन करते हैं।** नंबर खोजने — `POST /api/notification/phone-number/search` और `/list-owned` — के लिए इनकमिंग कॉल नीतियाँ पढ़ने और कॉल और SMS कॉन्फ़िगरेशन पढ़ने की अनुमति चाहिए, इसलिए **दर्शक** और **Settings** भूमिकाएँ अब नंबर खोज सकती हैं, और केवल **Read Incoming Call Policy** वाली कस्टम भूमिका, जिसे अंदर आने दिया जाता था और फिर बताया जाता था कि कॉन्फ़िगरेशन नहीं मिला, "Looking up phone numbers needs permission to read incoming call policies and call and SMS settings." के साथ अस्वीकार की जाती है। कोई नंबर ख़रीदने, जोड़ने और रिलीज़ करने — `/purchase`, `/assign-existing` और `/release` — के लिए इनकमिंग कॉल नीतियाँ संपादित करने की अनुमति चाहिए, जो अब यहाँ **सेटिंग्स एडमिन** और **सेटिंग्स सदस्य** के पास है, जैसे नीति पर ही उनके पास है। किसी भी अनुमति पर टीम का बिना लेबल वाला ब्लॉक उसे छीन लेता है, जहाँ पहले उसे अनदेखा किया जाता था। डैशबोर्ड के **फ़ोन नंबर जोड़ें** और **रिलीज़** बटन स्क्रीन पर लॉक होकर बने रहते हैं, हर उस व्यक्ति के लिए जिसे API अस्वीकार करेगा। नंबर ख़रीदने का शुल्क अब भी आपके अपने Twilio खाते से लिया जाता है और इसके लिए किसी बिलिंग अनुमति की ज़रूरत नहीं होती। Terraform फ़ोन नंबर प्रबंधित नहीं करता, इसलिए वहाँ कुछ नहीं बदलता। [फ़ोन नंबर कौन जोड़ और रिलीज़ कर सकता है](/docs/on-call/incoming-call-policy#फ़ोन-नंबर-कौन-जोड़-और-रिलीज़-कर-सकता-है) देखें।
- **Slack और Microsoft Teams फ़ॉर्म उनका उपयोग करने वाले OneUptime सदस्य के रूप में काम करते हैं।** Slack का `/incident` और `/maintenance`, Microsoft Teams के `create incident` और `create maintenance` कार्ड, और **Execute On-Call Policy** पिकर पहले प्रोजेक्ट की हर गंभीरता, मॉनिटर, मॉनिटर स्थिति, ऑन-कॉल नीति और लेबल सूचीबद्ध करते थे, और Slack का `/incident` वर्कस्पेस में किसी के लिए भी खुला था, जुड़ा हो या नहीं। अब जिसका चैट खाता OneUptime से नहीं जुड़ा है उससे उसे जोड़ने को कहा जाता है, जो घटना घोषित नहीं कर सकता, इवेंट नहीं बना सकता या नीति निष्पादित नहीं कर सकता उसे कोई फ़ॉर्म खुलने से पहले यह बता दिया जाता है, हर सूची में केवल वही होता है जो वह सदस्य पढ़ सकता है, और सबमिट सदस्य की अपनी अनुमतियों से किया जाता है: ऐसा रिकॉर्ड जिसे वे नहीं पढ़ सकते, या किसी दूसरे प्रोजेक्ट का रिकॉर्ड, ऐसे अस्वीकार किया जाता है जैसे वह प्रोजेक्ट में हो ही नहीं, और कुछ नहीं बनाया जाता। Teams के मॉनिटर और ऑन-कॉल नीति व्यू भी सदस्य के रूप में पढ़ते हैं, और किसी कार्ड से नीति एस्केलेट करने के लिए उसे निष्पादित करने की अनुमति चाहिए। कोई प्रोजेक्ट सेटिंग जुड़े खाते के बिना Slack से घोषित करना वापस नहीं लाती। REST API और Terraform नहीं बदलते। [Slack](/docs/workspace-connections/slack#slack-से-घटनाएं-और-रखरखाव-बनाना) और [Microsoft Teams](/docs/workspace-connections/microsoft-teams#microsoft-teams-से-घटनाएं-और-रखरखाव-बनाना) देखें।
- **Slack और Microsoft Teams बटन उन्हें दबाने वाले OneUptime सदस्य के रूप में काम करते हैं।** घटनाओं, अलर्ट, एपिसोड और रखरखाव इवेंट पर **Acknowledge**, **Resolve**, **Change State**, **Mark as Ongoing**, **Mark as Complete**, **Add Note** और **Execute On-Call Policy**, और किसी प्रतिक्रिया के साथ संदेश से सहेजे गए नोट, अब वही बदलाव करते हैं जो डैशबोर्ड उसी कार्रवाई के लिए करता है, सदस्य की अपनी अनुमतियों से, और उसका श्रेय उन्हें देते हैं। ऐसा सदस्य जो OneUptime में वह बदलाव नहीं कर सकता, उनके लेबल से बाहर या किसी दूसरे प्रोजेक्ट का रिकॉर्ड, और ऐसा बदलाव जो प्रोजेक्ट के प्लान में शामिल नहीं है, अस्वीकार किए जाते हैं, और कुछ नहीं बदलता। Microsoft Teams के **Acknowledge** और **Resolve** के लिए पहले घटना या अलर्ट संपादित करने की अनुमति चाहिए थी; डैशबोर्ड के स्थिति पैनल की तरह, अब उन्हें उसकी स्थिति बदलने की अनुमति चाहिए (**Create Incident State Timeline**, **Create Alert State Timeline**), इसलिए उन कस्टम भूमिकाओं को देख लें जिनके पास दोनों में से एक है और दूसरी नहीं। **Change State** केवल वे स्थितियाँ सूचीबद्ध करता है जिन्हें सदस्य पढ़ सकता है। Teams का **Escalate** अपनी नीति उस घटना, अलर्ट या एपिसोड के लिए निष्पादित करता है जिसके बारे में उसका कार्ड है, और जो कार्ड इनमें से किसी के बारे में नहीं है उसे इसके बजाय जवाब दिया जाता है। आर्काइव की गई ऑन-कॉल नीति को निष्पादित करना, किसी रिकॉर्ड के **ऑन-कॉल नीति निष्पादित करें** से या API के ज़रिए भी, किसी को पेज नहीं करता, और उसका निष्पादन लॉग बताता है क्यों, जैसा ऐसी नीति के साथ घटना घोषित करना पहले से करता था। [Slack](/docs/workspace-connections/slack#slack-से-घटनाओं-अलर्ट-और-इवेंट-पर-कार्रवाई-करना) और [Microsoft Teams](/docs/workspace-connections/microsoft-teams#microsoft-teams-से-घटनाओं-अलर्ट-और-इवेंट-पर-कार्रवाई-करना) देखें।
- **Ask AI की कार्रवाइयाँ पूछने वाले व्यक्ति के रूप में की जाती हैं।** Ask AI से किसी घटना या अलर्ट को स्वीकार करना या सुलझाना, किसी ऑन-कॉल नीति को पेज करना, रनबुक चलाना, किसी घटना की गंभीरता बदलना, AI जाँच शुरू करना और किसी रिपॉजिटरी में कोड लिखना अब वही बदलाव करते हैं जो डैशबोर्ड उसी कार्रवाई के लिए करता है, पूछने वाले व्यक्ति की अपनी अनुमतियों, लेबल और स्वामियों के साथ, और उसका श्रेय उन्हें देते हैं। स्वीकार करने और सुलझाने के लिए पहले घटना या अलर्ट संपादित करने की अनुमति चाहिए थी; डैशबोर्ड के स्थिति पैनल की तरह, अब उन्हें उसकी स्थिति बदलने की अनुमति चाहिए (**Create Incident State Timeline**, **Create Alert State Timeline**)। पेज करने के लिए पहले घटनाएँ संपादित करने की अनुमति चाहिए थी और अब ऑन-कॉल नीतियाँ निष्पादित करने की अनुमति चाहिए (**Execute On-Call Policies**), और रनबुक चलाने के लिए पहले रनबुक संपादित करने की अनुमति चाहिए थी और अब रनबुक निष्पादन शुरू करने की अनुमति चाहिए (**Create Runbook Execution**), इसलिए उन कस्टम भूमिकाओं को देख लें जिनके पास पुरानी अनुमति है और नई नहीं। अस्वीकार की गई कार्रवाई कुछ नहीं बदलती, और Ask AI बताता है क्यों। Slack और Microsoft Teams में AI के जवाब, और स्वायत्त AI जाँचें, इनमें से कोई कार्रवाई नहीं करते। [Ask AI](/docs/ai/ask-ai#कार्रवाइयां-आपके-नाम-से-होती-हैं) देखें।
- **SSH क्रेडेंशियल OneUptime AI की कमांड चलाने वाले Runner तक केवल ऐसे व्यक्ति के ज़रिए पहुँचता है जो रनबुक क्रेडेंशियल पढ़ सकता है।** ऐसे Runner के साथ SSH रनबुक क्रेडेंशियल बनाना जिस पर **AI उपचार कमांड चलाता है** चालू है, या ऐसे Runner को किसी क्रेडेंशियल में जोड़ना, अब रनबुक क्रेडेंशियल पढ़ने की अनुमति माँगता है (`ReadRunbookCredential`, या `ProjectOwner` या `ProjectAdmin`), जैसा SSH क्रेडेंशियल रखने वाले Runner के लिए वह स्विच चालू करना पहले से माँगता है; इसके बिना सहेजना Runner का नाम बताने वाले `422` के साथ अस्वीकार किया जाता है। क्रेडेंशियल वे Runner बनाए रखते हैं जो उन्हें अपग्रेड से पहले दिए गए थे, और Runner हटाने, क्रेडेंशियल को उसके मौजूदा Runner के साथ सहेजने और Kubernetes क्रेडेंशियल के लिए और कुछ नहीं चाहिए। उस अनुमति के बिना किसी व्यक्ति द्वारा ऐसा क्रेडेंशियल बनाना और स्विच चालू करना किसी प्रोजेक्ट में एक-एक करके सहेजे जाते हैं: ऐसा सहेजना जो किसी दूसरे के लिए बहुत देर तक इंतज़ार करता है, या Valkey तक नहीं पहुँच पाता, एक पल में फिर से कोशिश करने को कहने वाले `400` के साथ अस्वीकार किया जाता है। स्विच बदले बिना किसी Runner को सहेजना — मान लीजिए उसका विवरण संपादित करना — कभी इंतज़ार नहीं करता और उसे Valkey की ज़रूरत नहीं होती, उसे चाहे कोई भी सहेजे। किसी वर्कफ़्लो के कदम प्रोजेक्ट एडमिन के रूप में काम करते हैं लेकिन उन्हें रनबुक क्रेडेंशियल, या क्रेडेंशियल रखने वाली किसी दूसरी सेटिंग, का पढ़ना कभी उधार नहीं दिया जाता: ऐसा कदम जो OneUptime AI की कमांड को रनबुक क्रेडेंशियल का उपयोग करने देता, या जो SMTP सर्वर, कॉल और SMS प्रदाता, SNMP क्रेडेंशियल, वीडियो कॉल कनेक्शन, API कुंजी या रनबुक क्रेडेंशियल बताता है, अस्वीकार किया जाता है, और उसका रन लॉग बताता है कि उन्हें पढ़ सकने वाले व्यक्ति को यह बदलाव करना होगा। 14.0.26 से 14.0.31 तक से अपग्रेड करना: वे रिलीज़ इसके बजाय उस व्यक्ति के बारे में पूछती थीं जिसने आख़िरी बार वर्कफ़्लो के कदम सहेजे, जो वर्कफ़्लो पर केवल-पढ़ने योग्य `lastSavedByUserId` कॉलम में दर्ज होता था। वह कॉलम स्टार्ट पर ड्रॉप हो जाता है, API और Terraform अब उसे नहीं लौटाते, और कदम अस्वीकार किया जाता है, वर्कफ़्लो चाहे किसी ने भी सहेजा हो। [Runbook क्रेडेंशियल हटा दिए गए हैं](#runbook-क्रेडेंशियल-हटा-दिए-गए-हैं) और [वर्कफ़्लो कदम क्या कर सकते हैं](/docs/workflows/configuration#वर्कफ़्लो-के-चरण-क्या-कर-सकते-हैं) देखें।
- **किसी LLM प्रदाता के अतिरिक्त पैरामीटर उसकी API कुंजी की तरह पढ़े जाते हैं, और उसका बेस URL केवल वे बदल सकते हैं जो उन्हें पढ़ सकते हैं।** किसी प्रदाता के **अतिरिक्त पैरामीटर** हर अनुरोध के साथ प्रदाता को भेजे जाते हैं और उनमें टोकन या हेडर हो सकता है, इसलिए अब उन्हें केवल प्रोजेक्ट स्वामी और प्रोजेक्ट एडमिन (`ProjectOwner`, `ProjectAdmin`) पढ़ते हैं, जैसा **API कुंजी** के साथ पहले से था। दूसरे सदस्य, और उनकी भूमिकाएँ रखने वाली API कुंजियाँ, `additionalParams` माँगने पर `422` पाते हैं; वे इसके बजाय नया केवल-पढ़ने योग्य `hasAdditionalParams` फ़ील्ड पढ़ सकते हैं, जो बताता है कि कोई पैरामीटर सहेजा गया है या नहीं और हर पढ़ने पर उन्हीं से निकाला जाता है। जो सदस्य किसी प्रदाता को संपादित कर सकते हैं, वे अब भी उसकी API कुंजी और उसके पैरामीटर बदल सकते हैं। API कुंजी और पैरामीटर प्रदाता के **बेस URL** पर भेजे जाते हैं, इसलिए `baseUrl` बदलने के लिए भी अब `ProjectOwner` या `ProjectAdmin` चाहिए; बाकी किसी को भी ऐसा `422` मिलता है जो बताता है कि इसे कौन बदल सकता है। Terraform प्रोवाइडर और MCP सर्वर वह छोड़ देते हैं जो API कुंजी नहीं पढ़ सकती, इसलिए `additional_params` या `base_url` प्रबंधित करने वाली Terraform API कुंजी को `ProjectOwner` या `ProjectAdmin` चाहिए। प्रदाता पढ़ने वाला हर व्यक्ति उसका **बेस URL** पढ़ता है, इसलिए उसमें कुंजियाँ और टोकन न रखें। [प्रदाता कौन देख सकता है](/docs/ai/llm-provider#llm-प्रदाता-सेट-करना) देखें।
- **प्रोब और AI एजेंट केवल उनके प्रोजेक्ट के सदस्य पढ़ते हैं।** किसी प्रोजेक्ट के प्रोब या AI एजेंट पढ़ने के लिए ऐसी भूमिका चाहिए जो उन्हें पढ़ सकती हो, जैसे **दर्शक**, **सेटिंग्स दर्शक**, **Read Probe** या **Read AI Agent** (और प्रोब के लिए मॉनिटर भूमिकाएँ), और साइन-इन किए उपयोगकर्ता या API कुंजी के बिना अनुरोध का जवाब `401` से दिया जाता है। जो मॉनिटर, किसी मॉनिटर के प्रोब, नेटवर्क डिवाइस, उनके डिस्कवरी स्कैन या नेटवर्क साइट पढ़, बना या संपादित कर सकता है, वह प्रोजेक्ट के प्रोब के बारे में वह पढ़ता है जो प्रोब पिकर दिखाता है — नाम, विवरण, आइकन, स्थिति और क्या नए मॉनिटर उसी से शुरू होते हैं — लेकिन किसी प्रोब की कुंजी, संस्करण, लेबल या पैकेट कैप्चर रिपोर्ट नहीं। प्रोब की कुंजी प्रोजेक्ट स्वामियों और प्रोजेक्ट एडमिन के पास रहती है। ग्लोबल प्रोब की सूची केवल साइन-इन किए उपयोगकर्ताओं को जवाब देती है।
- **अपडेट या हटाना अपना प्रोजेक्ट बताता है।** किसी साइन-इन किए उपयोगकर्ता का किसी प्रोजेक्ट के रिकॉर्ड का ऐसा अपडेट या हटाना जो कोई प्रोजेक्ट नहीं बताता (कोई `tenantid` हेडर नहीं), या जो उनके सभी प्रोजेक्ट में पूछता है (`is-multi-tenant-query` हेडर), प्रोजेक्ट ID देने को कहने वाले `400` के साथ अस्वीकार किया जाता है। ऐसा अनुरोध पहले `500` के साथ विफल होता था। API कुंजियाँ अपने ही प्रोजेक्ट में काम करती हैं, और डैशबोर्ड और मोबाइल ऐप बदलाव के साथ हमेशा प्रोजेक्ट भेजते हैं, इसलिए कोई भी प्रभावित नहीं होता। [बदलाव एक बार में एक प्रोजेक्ट में किए जाते हैं](/docs/api-reference/api-reference#बदलाव-एक-बार-में-एक-प्रोजेक्ट-में-होते-हैं) देखें।
- **जिस डेटाबेस स्टेटमेंट का इंतज़ार ऐप छोड़ देता है, वह रद्द कर दिया जाता है।** जब कोई स्टेटमेंट `DATABASE_QUERY_TIMEOUT_MS` (डिफ़ॉल्ट रूप से 35 सेकंड) से आगे चलता है, तो ऐप अब उसे केवल छोड़ देने के बजाय डेटाबेस पर रद्द करता है और वह कनेक्शन बंद करता है जिस पर वह चला। PgBouncer के पीछे ऐसा स्टेटमेंट पहले चलता रहता था, और जिस क्रिएट का वह हिस्सा था उसे उस कनेक्शन का उपयोग करने वाला अगला अनुरोध कमिट कर सकता था, जबकि पहले अनुरोध को बताया जा चुका था कि वह विफल हुआ। जिस अनुरोध का स्टेटमेंट इतनी देर चलता है, वह अब डेटाबेस द्वारा रद्दीकरण की पुष्टि के लिए 5 सेकंड तक और इंतज़ार करता है, और फिर पहले की तरह विफल होता है। चार्ट का PgBouncer अब ऐसे स्टेटमेंट को अस्वीकार करता है जिसने ख़ाली सर्वर कनेक्शन के लिए अपनी क्यू में 30 सेकंड इंतज़ार किया (`pgbouncer.queryWaitTimeoutSeconds`; PgBouncer का अपना डिफ़ॉल्ट 120 सेकंड है), इसलिए वह ऐप के उसे छोड़ देने के बाद कभी शुरू नहीं होता। अगर आप अपना PgBouncer या कोई मैनेज्ड पूल्ड एंडपॉइंट चलाते हैं, तो उसका `query_wait_timeout` `DATABASE_QUERY_TIMEOUT_MS` से कम सेट करें, और ऐप की डेटाबेस भूमिका पर `statement_timeout` सेट रखें: यह अब भी ऐसे स्टेटमेंट को समाप्त करता है जिसका रद्दीकरण डेटाबेस तक नहीं पहुँच पाता। SSO साइन-इन सेटिंग्स, या OneUptime AI द्वारा उपयोग किए जा सकने वाले Runner और क्रेडेंशियल, में ऐसा बदलाव जिसका लिखना रद्द कर दिया गया, अब अपना लॉक तुरंत लौटा देता है, बजाय ऐसे दूसरे बदलावों को एक मिनट तक रोके रखने के।
- **प्लेसहोल्डर पर छोड़ा गया `ENCRYPTION_SECRET` अब साइन-इन टोकन पर हस्ताक्षर नहीं करता।** जिस इंस्टॉलेशन का `ENCRYPTION_SECRET` सेट नहीं है, `secret` है, या वह `please-change-this-to-random-value` है जिसे `config.example.env` सेट करती है, वह पहले अपने साइन-इन टोकन पर इसी सार्वजनिक मान से हस्ताक्षर करता था। अब वह उन पर एक रैंडम कुंजी से हस्ताक्षर करता है, जिसे वह अपनी पहली शुरुआत में बनाता है और अपने डेटाबेस में रखता है, इसलिए अपग्रेड के बाद वह एक बार फिर वे साइन-इन माँगता है जिन्हें वह खुद नवीनीकृत नहीं कर सकता: SSO, और किसी स्थिति पृष्ठ या डैशबोर्ड का पासवर्ड। जिस इंस्टॉलेशन ने अपना खुद का `ENCRYPTION_SECRET` सेट किया है, जैसा [रैंडम सीक्रेट बनाएँ](/docs/installation/docker-compose#रैंडम-सीक्रेट-बनाएँ) दिखाता है, उसमें कोई बदलाव नहीं होता।
- **वर्कफ़्लो की फ़ील्ड सूचियों के नाम अब सरल हैं, और जिस जुड़े हुए रिकॉर्ड पर नज़र रखी जाती है उसका बदलाव सुना जाता है।** **On Update** ट्रिगर का **Listen on** अब **Fields to watch** है, और **Select Fields** अब **Fields to pass on** है। दोनों एक सूची से चुने जाते हैं, और सहेजा गया वर्कफ़्लो अपने पुराने फ़ील्ड रखता है। जो ट्रिगर खुद जुड़े हुए रिकॉर्ड पर नज़र रखता था, जैसे `{"currentIncidentState": true}`, वह कभी नहीं चलता था, क्योंकि अपडेट रिकॉर्ड का `currentIncidentStateId` बदलता है: अब वह उस ID के बदलने पर चलता है, इसलिए हर उस वर्कफ़्लो को जांचें जो अब तक चुपचाप निष्क्रिय था। **वर्कफ़्लो चलाएं** किसी रिकॉर्ड को उसके ID के साथ-साथ उसके नंबर या नाम से भी ढूंढता है, और ट्रिगर के लिए टाइप किया गया JSON, JSON के रूप में भेजता है: Manual ट्रिगर का **JSON** एक ऑब्जेक्ट के रूप में पहुँचता है, इसलिए बाद का चरण **Text to JSON** चरण के बिना उसका कोई फ़ील्ड पढ़ लेता है।
- **साइन-इन कुकी HTTPS पर रहती हैं, और HTTPS वाला इंस्टॉलेशन ब्राउज़र से वहीं रहने को कहता है।** OneUptime अपनी कुकी `Secure` के बिना सेट करता था, इसलिए HTTPS पर साइन इन करने वाला ब्राउज़र उसी पते पर भेजे गए हर सादे HTTP अनुरोध के साथ अपना सेशन फिर भी भेज देता था। अब जब ब्राउज़र HTTPS पर होता है, तब OneUptime की सेट की गई हर कुकी `Secure` होती है, और `HTTP_PROTOCOL=https` वाला इंस्टॉलेशन अपने `HOST` के लिए `Strict-Transport-Security` भेजता है: जिस ब्राउज़र ने इसे देख लिया है, वह एक साल तक, हर पोर्ट पर, उस नाम तक सिर्फ़ HTTPS से पहुँचता है (`HSTS_MAX_AGE_SECONDS`, जिसे `config.example.env` अब सूचीबद्ध करती है; `0` ब्राउज़र से इसे भुलवा देता है)। कस्टम डोमेन पर स्थिति पृष्ठ और डैशबोर्ड को, जब भी वे HTTPS पर दिए जाते हैं, `Secure` कुकी मिलती हैं, और कोई `Strict-Transport-Security` नहीं। अपग्रेड से पहले की ब्राउज़र की कुकी उसके सेशन के नवीनीकरण पर, या उसके अगले साइन-इन पर बदल दी जाती हैं। `HTTP_PROTOCOL=https` के साथ लोगों को HTTPS पर साइन इन करना होता है: `HOST` पर सादे HTTP से किया गया साइन-इन अब उन्हें साइन इन नहीं रखता। अपनी प्रॉक्सी के पीछे जाँचें कि वह `X-Forwarded-Proto` भेजती है, जैसा Caddy और [HTTPS सेट अप करें](/docs/installation/docker-compose#https-सेट-अप-करें) में दिया गया Nginx उदाहरण करते हैं। सादे HTTP पर दिए जाने वाले इंस्टॉलेशन (`HTTP_PROTOCOL=http`) में कोई बदलाव नहीं होता।
- **OneUptime प्लेसहोल्डर पर छोड़े गए `ONEUPTIME_SECRET` को अस्वीकार करता है।** OneUptime की अपनी सेवाएँ `ONEUPTIME_SECRET` से एक-दूसरे को साबित करती हैं कि कोई कॉल उन्हीं में से किसी से आई है, और रिपॉज़िटरी इसके लिए जो मान देती है, वह अब हर कॉल करने वाले से अस्वीकार किया जाता है: सेट न होना, `secret`, या `config.example.env` का कोई प्लेसहोल्डर (इन सभी में `please-change-this` होता है)। जिस इंस्टॉलेशन ने ऐसा मान रखा है, उसे अपने ऐप और वर्करों के लिए कुछ बदलने की ज़रूरत नहीं है: वे इसके बजाय इंस्टॉलेशन की अपनी टोकन-साइनिंग कुंजी से निकाली गई कुंजी से एक-दूसरे को कॉल करते हैं। `npm start` और `npm run update` अब `ONEUPTIME_SECRET` में अब भी प्लेसहोल्डर होने पर उसे `config.env` में एक रैंडम मान देते हैं। अगर आप कंटेनर किसी और तरीके से शुरू करते हैं, या Helm में `oneuptimeSecret` को प्लेसहोल्डर पर सेट करते हैं, और आपकी कोई अपनी स्क्रिप्ट `ONEUPTIME_SECRET` से OneUptime को कॉल करती है, तो उसे एक लंबा रैंडम मान दें, जैसा [रैंडम सीक्रेट बनाएँ](/docs/installation/docker-compose#रैंडम-सीक्रेट-बनाएँ) दिखाता है। जिस इंस्टॉलेशन ने अपना खुद का `ONEUPTIME_SECRET` सेट किया है, उसमें कोई बदलाव नहीं होता।
- **OneUptime की अपनी सेवाएँ `ONEUPTIME_SECRET` को एक हेडर में, और केवल उन रूट को भेजती हैं जो इसे लेते हैं।** ये रूट इसे केवल अनुरोध हेडर `clusterkey` से पढ़ते हैं। जिस अनुरोध के URL में यह हो, उसे अस्वीकार किया जाता है। जिन रूट को OneUptime में कुछ भी कॉल नहीं करता था, वे हटा दिए गए हैं: क्यू के आँकड़े और विफल जॉब (`GET .../queue/stats`, `GET .../queue/size`, `GET .../queue/failed`) और लंबित मॉनिटर (`GET /monitor/pending-count/...`, `GET /monitor/pending-list/...`)। एडमिन डैशबोर्ड का सपोर्ट बंडल क्यू दिखाता है। आपकी कोई स्क्रिप्ट जो `ONEUPTIME_SECRET` के साथ किसी रूट को कॉल करती है, अब इसे `clusterkey` हेडर में भेजती है, और अगर उसने कभी इसे किसी URL में रखा था, तो ऐप पर और इसे इस्तेमाल करने वाली हर सेवा पर `ONEUPTIME_SECRET` बदलें। किसी इंस्टॉलेशन की अपनी सेवाओं को किसी बदलाव की ज़रूरत नहीं है, रोलिंग अपग्रेड के दौरान भी नहीं।
- **PostgreSQL अब सिर्फ़ सर्वर पर ही जवाब देता है, और नया इंस्टॉलेशन अपने ख़ुद के डेटाबेस पासवर्ड से शुरू होता है।** `docker-compose.yml` PostgreSQL का पोर्ट 5400 सर्वर के हर पते पर प्रकाशित करता था। अब वह सिर्फ़ `127.0.0.1` पर प्रकाशित होता है, जहाँ `npm run backup` और `restore.sh` पहले की तरह उस तक पहुँचते हैं, और डेवलपमेंट स्टैक भी अपने PostgreSQL, ClickHouse और Valkey पोर्ट इसी तरह प्रकाशित करता है। किसी दूसरी मशीन पर जो कुछ भी पोर्ट 5400 से जुड़ता था, उसे अब SSH टनल चाहिए, या कोई निजी पता, जो [बैकअप और रीस्टोर](/docs/installation/docker-compose#बैकअप-और-रीस्टोर) में दिखाए तरीके से प्रकाशित हो। नए इंस्टॉलेशन पर, PostgreSQL के अपना डेटाबेस बनाने से पहले `npm start` उस `DATABASE_PASSWORD` को एक रैंडम मान से बदल देता है जो अब भी `config.example.env` का प्लेसहोल्डर है। जिस इंस्टॉलेशन का डेटाबेस पहले से मौजूद है, वह अपना पासवर्ड रखता है, और जब तक वह प्लेसहोल्डर है, `npm start` चेतावनी देता है: [डेटाबेस पासवर्ड बदलें](/docs/installation/docker-compose#डेटाबेस-पासवर्ड-बदलें) बताता है कि उसे कैसे बदलें। अगर आपने `docker-compose.yml` में पोर्ट वाली लाइन कमेंट कर दी थी, तो `git pull` उस फ़ाइल पर रुक जाता है: `git checkout docker-compose.yml` चलाएँ, फिर दोबारा pull करें। Helm इंस्टॉलेशन में कोई बदलाव नहीं दिखता।
- **साथ आने वाला Runner अब किसी रिपॉज़िटरी की कमांड नहीं चलाता, और उसके पास सिर्फ़ वही है जिसकी उसे ज़रूरत है।** Docker Compose (उसकी `runner` सेवा) और Helm चार्ट (`runner.enabled`) जो Runner शुरू करते हैं, वह उन सभी प्रोजेक्ट के लिए AI कोड सुधार चलाता है जिनका अपना Runner नहीं है। वह अब किसी कोड रिपॉज़िटरी की सेटअप, बिल्ड और टेस्ट कमांड नहीं चलाता, और उसके कोड एजेंट के पास कमांड चलाने का कोई टूल नहीं है: सुधार लिखा जाता है, पुल रिक्वेस्ट सत्यापन को छोड़ा गया दिखाते हुए खुलता है, और आपकी रिपॉज़िटरी का अपना CI बदलाव की जाँच करता है। वह अब ऐप के पूरे एनवायरनमेंट के बजाय सिर्फ़ अपने OneUptime URL, अपनी कुंजी और अपनी टेलीमेट्री सेटिंग्स के साथ शुरू होता है; `runner.extraEnv` या Compose override से आपकी दी गई सेटिंग्स बनी रहती हैं। पुल रिक्वेस्ट खुलने से पहले सुधारों को बिल्ड और टेस्ट करवाने के लिए [अपना खुद का Runner चलाएं](/docs/ai/ai-agent#अपना-खुद-का-runner-चलाएं): वह उन्हें पहले की तरह सत्यापित करता है। आपके खुद इंस्टॉल किए गए Runner में कोई बदलाव नहीं होता।
- **गलत दो-कारक कोड खाते के लिए गिने जाते हैं, वे कहीं से भी आएँ।** जब साइन इन का पासवर्ड सही हो, तो ऑथेंटिकेटर ऐप का हर गलत कोड उस खाते के लिए गिना जाता है, वह किसी भी पते या नेटवर्क से दर्ज किया गया हो: लगातार पाँच के बाद, हर अगला कोड जाँचे जाने से पहले रुकता है, पहले एक मिनट और हर गलत कोड के बाद उसका दोगुना, एक घंटे तक। बैकअप कोड की अपनी अलग गिनती है, इसलिए ऐप के गलत कोड उन्हें कभी नहीं रोकते, और सुरक्षा कुंजी कभी नहीं रोकी जाती। इंतज़ार शुरू होने पर खाते के मालिक को ईमेल मिलता है, दिन में ज़्यादा से ज़्यादा एक बार। सही कोड वाला साइन इन, नया पासवर्ड, या किसी मास्टर एडमिन का दो-कारक प्रमाणीकरण रीसेट करना इंतज़ार खत्म करता है, और गलत कोड आखिरी कोड के एक दिन बाद भुला दिए जाते हैं। जो पाँच कोशिशों के भीतर अपना कोड सही दर्ज करता है, उसे कोई बदलाव नहीं दिखता। [आपका खाता](/docs/introduction/your-account) देखें।
- **एक ग्लोबल प्रोब और बंडल किया गया Runner अब रिपॉज़िटरी के साथ आने वाली कुंजी से प्रमाणित नहीं होते।** एक ग्लोबल प्रोब इंस्टॉलेशन के हर प्रोजेक्ट के मॉनिटर चलाता है, और बंडल किया गया Runner हर प्रोजेक्ट के AI कोड-फ़िक्स संभालता है, इसलिए वे जो कुंजियाँ पेश करते हैं वे इंस्टॉलेशन की अपनी होनी चाहिए, कभी ऐसा मान नहीं जो OneUptime रिपॉज़िटरी में सार्वजनिक हो। `REGISTER_PROBE_KEY` (जो एक ग्लोबल प्रोब रजिस्टर करती है), एक ग्लोबल प्रोब की अपनी कुंजी (`GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY`) और Runner की `ONEUPTIME_RUNNER_KEY` अब तब अस्वीकार की जाती हैं जब वे सेट न हों, `secret` हों, या `config.example.env` का कोई प्लेसहोल्डर हों (इन सभी में `please-change-this` होता है)। `npm start` और `npm run update` इनमें से हर एक को `config.env` में एक रैंडम मान देते हैं जब तक उसमें अब भी प्लेसहोल्डर हो, और बंडल किया गया प्रोब अपनी नई कुंजी के साथ फिर से रजिस्टर हो जाता है, अपने मॉनिटर खोए बिना। Helm chart इन सभी के लिए पहले से रैंडम मान बनाता है। अगर आप कंटेनर किसी और तरीके से शुरू करते हैं, या इनमें से किसी कुंजी के प्लेसहोल्डर पर रहते हुए एक ग्लोबल प्रोब या इन-क्लस्टर Runner चलाते हैं, तो उसे एक लंबे रैंडम मान पर सेट करें, जैसा [रैंडम सीक्रेट बनाएँ](/docs/installation/docker-compose#रैंडम-सीक्रेट-बनाएँ) दिखाता है: तब तक वह प्रोब या Runner रजिस्टर नहीं हो सकता। आपके खुद इंस्टॉल किए गए, जिनके पास पहले से अपनी कुंजियाँ हैं ऐसे कस्टम प्रोब और Runner, और जिस इंस्टॉलेशन ने अपनी खुद की कुंजियाँ सेट की हैं, उनमें कोई बदलाव नहीं होता।
- **प्रोब, Runner, इन्फ्रास्ट्रक्चर एजेंट और OneUptime की अपनी सेवाएँ रीडायरेक्ट का पालन केवल उसी सर्वर पर करती हैं जिसे वे कॉल करती हैं।** उनकी किसी कुंजी के साथ भेजा गया अनुरोध केवल उसी पते पर, या उसी पते पर जो `http` से `https` पर गया हो, रीडायरेक्ट का पालन करता है, और कहीं नहीं: किसी दूसरे सर्वर पर रीडायरेक्ट होने पर अनुरोध विफल हो जाता है, ऐसी त्रुटि के साथ जो उस सर्वर का नाम बताती है। अगर आपका OneUptime पता किसी दूसरे होस्ट नाम पर रीडायरेक्ट करता है, जैसे पुराने डोमेन से नए पर, तो अपने प्रोब और Runner पर `ONEUPTIME_URL` को, और इन्फ्रास्ट्रक्चर एजेंट के `--oneuptime-url` को, उस पते पर सेट करें जिस पर वह रीडायरेक्ट करता है। जो पता सीधे जवाब देता है, या केवल `http` से `https` पर जाता है, उसमें कोई बदलाव नहीं होता।
- **बंडल किए गए ClickHouse और Valkey को अब अपने-अपने पासवर्ड मिलते हैं।** जब `CLICKHOUSE_PASSWORD` या `VALKEY_PASSWORD` `config.env` में अब भी `config.example.env` का प्लेसहोल्डर हो, तो `npm start` और `npm run update` अब उसे एक रैंडम मान देते हैं, किसी मौजूदा इंस्टॉलेशन पर भी। यह केवल तब किया जाता है जब `CLICKHOUSE_HOST` या `VALKEY_HOST` उस ClickHouse या Valkey की ओर इशारा करता है जिसे Docker Compose चलाता है: दोनों हर बार शुरू होने पर अपना पासवर्ड लेते हैं, इसलिए वही स्टार्ट उन्हें नए पासवर्ड के साथ फिर से बनाता है, और ClickHouse अपना डेटा रखता है। आपका कोई अपना टूल जो इनमें से किसी में साइन इन करता है, उसे `config.env` से नया मान चाहिए। कहीं और चलाए जाने वाले ClickHouse या कैश का प्लेसहोल्डर जैसा है वैसा ही छोड़ दिया जाता है, और `npm start` यह बताता है। स्टार्टअप पर ऐप अब यह चेतावनी भी देता है जब `REGISTER_PROBE_KEY` सेट न हो या रिपॉज़िटरी के साथ आने वाला मान हो, या किसी डेटास्टोर का पासवर्ड ऐसा मान हो। किसी प्रोब, Runner या AI एजेंट की कुंजी अब ऐसे मान पर सेट नहीं की जा सकती, और आपका कोई Runner जिसके पास ऐसी कुंजी है, तब तक कनेक्ट नहीं होता जब तक आप डैशबोर्ड में उसकी कुंजी रीसेट करके Runner को नई कुंजी नहीं देते। Helm और Altinity ऑपरेटर (`clickhouseOperator.altinity.enabled`) के साथ, एक नया इंस्टॉलेशन ऑपरेटर के अपने ClickHouse उपयोगकर्ता को उस पासवर्ड के बजाय एक रैंडम पासवर्ड देता है जो उसका चार्ट हर इंस्टॉलेशन को देता है। एक मौजूदा इंस्टॉलेशन अपना पासवर्ड रखता है, और `helm upgrade` बताता है कि इसे कैसे बदलें।
- **आने वाले ईमेल के लिए अपना वेबहुक सीक्रेट ज़रूरी है।** `INBOUND_EMAIL_DOMAIN` सेट होने पर OneUptime, SendGrid से कोई ईमेल तभी लेता है जब वेबहुक URL `INBOUND_EMAIL_WEBHOOK_SECRET` पर ख़त्म होता है। जब तक यह खाली है या सेटअप गाइड का कोई प्लेसहोल्डर है, हर ईमेल `503` के साथ अस्वीकार किया जाता है और कोई भी ईमेल किसी Incoming Email Monitor या वर्कफ़्लो तक नहीं पहुँचता; ऐप शुरू होते समय यह बताता है, और `helm upgrade` भी। अगर SendGrid की Inbound Parse सेटिंग में Destination URL पहले से आपके अपने किसी लंबे यादृच्छिक मान पर ख़त्म होता है, तो `INBOUND_EMAIL_WEBHOOK_SECRET` को वही मान दें; नहीं तो पहले उस URL का अंत किसी नए मान से करें, फिर सीक्रेट को वही मान दें, जैसा [OneUptime कॉन्फ़िगर करें](/docs/self-hosted/sendgrid-inbound-email#oneuptime-कॉन्फ़िगर-करें) में दिखाया गया है। Docker Compose पर इसे `config.env` में सेट करें और `npm start` चलाएँ; Helm पर `inboundEmail.webhookSecret` सेट करें और `helm upgrade` चलाएँ। SendGrid अस्वीकार किए गए ईमेल को तीन दिन तक फिर से भेजने की कोशिश करता है, इसलिए इस बीच भेजे गए ईमेल इसके सेट होते ही पहुँच जाते हैं। जिस इंस्टॉलेशन ने अपना सीक्रेट सेट कर रखा है, उसमें कोई बदलाव नहीं दिखता।
- **बंडल किया गया Runner अपनी खुद की कुंजी से रजिस्टर होता है, और उसके पास `ONEUPTIME_SECRET` नहीं होता।** Docker Compose (उसकी `runner` सेवा) और Helm चार्ट (`runner.enabled`) जो Runner शुरू करते हैं, वह अब अपनी `ONEUPTIME_RUNNER_KEY` से रजिस्टर होता है, जो ऐप को भी दी जाती है, इसलिए उसके कंटेनर में अब `ONEUPTIME_SECRET` नहीं होता, वह कुंजी जिससे OneUptime की अपनी सेवाएँ एक-दूसरे को कॉल करती हैं। `npm run update` और `helm upgrade` यह सेट कर देते हैं। अगर आप कंटेनर किसी और तरीके से शुरू करते हैं, तो ऐप को Runner की `ONEUPTIME_RUNNER_KEY` दें, Runner पर `ONEUPTIME_RUNNER_SHARED` को `true` पर सेट करें, और उसके एनवायरनमेंट से `ONEUPTIME_SECRET` हटा दें। किसी पिछली रिलीज़ का Runner, या ऐसा Runner जिसे अब भी `ONEUPTIME_SECRET` दी जाती है, उसी से रजिस्टर होता रहता है, और ऐप लॉग करता है कि उसे अपडेट किया जाना चाहिए।
- **ग्लोबल Runner OneUptime AI के कोड सुधार करते हैं, और साझा Runner हटा दिया गया है।** साथ आने वाला ग्लोबल Runner, और मास्टर एडमिन का जोड़ा हर ग्लोबल Runner, अब **ग्लोबल Runner** पर चलने वाली हर कोड रिपॉजिटरी में काम करता है: ऐसी रिपॉजिटरी जो Code में अपनी Runner सेटिंग में इसे चुनती है, या बिना डिफ़ॉल्ट Runner वाले प्रोजेक्ट में कोई Runner नहीं चुनती, जब तक प्रोजेक्ट ग्लोबल Runner इस्तेमाल करता है। जो प्रोजेक्ट ग्लोबल Runner बंद करते हैं, और जो रिपॉजिटरी अपना Runner चुनती हैं, उनमें कोई बदलाव नहीं होता। ग्लोबल Runner पर कोई सुधार कभी रिपॉजिटरी की अपनी सेटअप, बिल्ड और टेस्ट कमांड नहीं चलाता, और कोड एजेंट के पास कमांड चलाने का कोई टूल नहीं है: सुधार लिखा जाता है और सत्यापन को छोड़ा गया दिखाते हुए समीक्षा के लिए खोला जाता है, जैसे पहले साझा Runner पर होता था। आपका अपना Runner अब भी सुधारों को बिल्ड और टेस्ट करता है: [अपना खुद का Runner चलाएं](/docs/ai/ai-agent#अपना-खुद-का-runner-चलाएं) देखें। ग्लोबल Runner केवल इंटरनेट पर Git सर्वर तक पहुँचता है, HTTPS पर, सिवाय सेल्फ़-होस्टेड OneUptime के, जहाँ वह उन निजी Git सर्वर तक पहुँच सकता है जिन तक सर्वर खुद पहुँच सकता है। वह अब भी कभी Bash, SSH या kubectl चरण, OneUptime AI की कमांड, या कोई ऐसा चरण नहीं चलाता जिसे क्रेडेंशियल चाहिए। ग्लोबल Runner केवल उसी सुधार के लिए काम करता है जो उसने लिया है: उसे उस सुधार का विवरण और उसकी रिपॉजिटरी का टोकन केवल तब तक मिलता है जब तक वह उस पर काम कर रहा है। हर Runner पर, किसी GitHub रिपॉजिटरी के लिए सुधार को मिलने वाला टोकन अब केवल उसी एक रिपॉजिटरी तक पहुँचता है, उन सभी रिपॉजिटरी तक नहीं जिन तक GitHub ऐप पहुँच सकता है, और सुधार खत्म होने पर Runner उसे रद्द कर देता है। अलग साझा Runner, जिसे ऊपर के नोट बंडल किया गया Runner कहते हैं, हटा दिया गया है। Docker Compose में अब `runner` सेवा नहीं है और वह अब `ONEUPTIME_RUNNER_KEY`, `ONEUPTIME_RUNNER_PORT` या `ONEUPTIME_RUNNER_ONEUPTIME_URL` इस्तेमाल नहीं करता: `npm run update` पुराना कंटेनर हटा देता है (अगर आप Compose हाथ से चलाते हैं, तो `docker compose up -d --remove-orphans` यह करता है), और आप `config.env` से वे तीन पंक्तियाँ हटा सकते हैं। Helm चार्ट में अब `runner` डिप्लॉयमेंट नहीं है और वह `runner.*` मानों को अनदेखा करता है, जिन्हें उसका स्कीमा अब भी स्वीकार करता है ताकि पुरानी values फ़ाइलें काम करती रहें: अपनी values से `runner:` हटाएँ, और `runner.keda` को `globalRunner.keda` में ले जाएँ, जिसमें वही फ़ील्ड हैं। जो Runner अब भी साझा Runner के रूप में, `ONEUPTIME_RUNNER_SHARED` को `true` पर सेट करके, शुरू किया जाता है, वह अब लॉग करता है कि साझा Runner हटा दिया गया है, और रुक जाता है: उसे अपने डिप्लॉयमेंट से हटाएँ। अगर आपने `GLOBAL_RUNNER_REPLICAS=0` या `globalRunner.enabled: false` सेट किया है, तो अब इससे **ग्लोबल Runner** पर चलने वाली रिपॉजिटरी में AI कोड सुधार भी रुक जाते हैं: ग्लोबल Runner को फिर से चालू करें, या उन रिपॉजिटरी के लिए Code में अपना खुद का Runner चुनें। एडमिन डैशबोर्ड का ग्लोबल AI एजेंट पेज, **सेटिंग्स → एआई** के तहत, हटा दिया गया है: ग्लोबल Runner के लिए **सेटिंग्स**, फिर **ग्लोबल Runner** खोलें। जिस Runner को आपने उस पेज के किसी ग्लोबल AI एजेंट की ID और कुंजी से शुरू किया था, वह अब काम नहीं लेता और यही बताता है: उसकी जगह उसे किसी ग्लोबल Runner की ID और कुंजी से शुरू करें। किसी प्रोजेक्ट के 12.0 से पहले बनाए गए AI एजेंट पहले की तरह काम करते रहते हैं। [ग्लोबल Runner](/docs/runbooks/agents#ग्लोबल-runner) देखें।
- **प्रोब और Runner की गलत कुंजियाँ गिनी जाती हैं।** एक पता पंद्रह मिनट में किसी एक प्रोब, Runner या AI एजेंट के लिए सिर्फ़ दस अलग-अलग गलत कुंजियाँ भेज सकता है, और `REGISTER_PROBE_KEY` के सिर्फ़ दस अलग-अलग गलत मान। उसके बाद, उस प्रोब, Runner या एजेंट के लिए उसके अनुरोधों, या उसके रजिस्ट्रेशन, का जवाब उन पंद्रह मिनट के खत्म होने तक `429` से दिया जाता है, सही कुंजी के साथ भी। जो प्रोब या Runner अब भी वही कुंजी भेजता है जो रीसेट से पहले उसके पास थी, वह चाहे जितनी बार कॉल करे, एक ही गलत कुंजी भेजता है, इसलिए उसे इसके लिए कभी अस्वीकार नहीं किया जाता। निजी नेटवर्क पते से भेजी गई कुंजियाँ, यानी वहीं से जहाँ से बंडल किए गए प्रोब और Runner कॉल करते हैं, बिल्कुल नहीं गिनी जातीं, इसलिए उनके साथ भेजी गई कोई चीज़ उन्हें अस्वीकार नहीं करवा सकती।
- **हर इंस्टॉल अपना एक ग्लोबल Runner चलाता है।** Docker Compose में एक नई `global-runner` सर्विस, और Helm चार्ट में एक `globalRunner` डिप्लॉयमेंट, हर उस प्रोजेक्ट के JavaScript चरण चलाते हैं जो अपना कोई Runner नहीं चुनता, हर एक ऐसे सैंडबॉक्स में जो केवल इंटरनेट तक पहुँचता है। उसके पास अपनी कुंजी, `GLOBAL_RUNNER_KEY`, होती है, जिसे `npm start` और `npm run update` एक रैंडम मान देते हैं और चार्ट जनरेट करता है, और सर्वर का और कुछ नहीं। जो चरण कोई Runner चुनते हैं, वे उसे रखते हैं, और कोई मौजूदा रनबुक सीक्रेट उस तक तभी पहुँचता है जब आप उसका **ग्लोबल Runner इसका इस्तेमाल कर सकते हैं** स्विच चालू करते हैं। इसे बंद करने के लिए `config.env` में `GLOBAL_RUNNER_REPLICAS=0` सेट करें, या चार्ट में `globalRunner.enabled` को `false` करें। [ग्लोबल Runner](/docs/runbooks/agents#ग्लोबल-runner) देखें।
- **Runbook सीक्रेट और runbook चरणों द्वारा इस्तेमाल किए गए क्रेडेंशियल अब runbook वेरिएबल हैं।** Runbook में वर्कफ़्लो की तरह वेरिएबल होते हैं: ग्लोबल वेरिएबल **रनबुक → सेटिंग्स → ग्लोबल वेरिएबल** में, जिन्हें हर runbook इस्तेमाल कर सकता है, और किसी runbook के अपने वेरिएबल उसकी **सेटिंग्स → वेरिएबल** में। वेरिएबल एक सादा मान या एक सीक्रेट होता है, जो एन्क्रिप्टेड रहता है, कभी वापस पढ़ा नहीं जाता और चरणों के आउटपुट में छिपा रहता है। हर runbook सीक्रेट अब उसी नाम का एक सीक्रेट ग्लोबल वेरिएबल है, अपने मान, अपने Runner और ग्लोबल Runner के अपने स्विच के साथ, जिसका नाम अब **ग्लोबल Runner इसका इस्तेमाल कर सकते हैं** है, और `{{runbookSecrets.NAME}}` अब भी उसे पढ़ता है। SSH चरण अब एक bash स्क्रिप्ट चलाता है और एक सीक्रेट वेरिएबल से साइन इन करता है, और Kubernetes चरण अब एक kubectl चरण है जो kubeconfig वेरिएबल के साथ kubectl कमांड की स्क्रिप्ट चलाता है। हर सहेजा गया चरण इसी रूप में बदल दिया गया, उसके क्रेडेंशियल में जो था वह सीक्रेट ग्लोबल वेरिएबल में कॉपी कर दिया गया, और वह वही करता है जो करता था। क्रेडेंशियल, **रनबुक → Runbook एजेंट** के अंतर्गत **AI Access** पेज पर, OneUptime AI के अपने कमांड के लिए बने रहे, और इस रूप में बदले गए Kubernetes चरण ने अपना क्रेडेंशियल और अपनी कार्रवाई रखी, इसलिए इस रिलीज़ से पुराना Runner उसे पहले की तरह चलाता रहा, जब तक [Runbook क्रेडेंशियल हटा नहीं दिए गए](#runbook-क्रेडेंशियल-हटा-दिए-गए-हैं)। नए kubectl चरण को, और इस रूप में बदले गए चरण को उसकी स्क्रिप्ट या kubeconfig बदलने के बाद, इस रिलीज़ का Runner चाहिए: पुराना Runner ऐसे चरण को विफल कर देता है और यह बताता है, इसलिए अपने Runner अपडेट करें। [Runbook वेरिएबल](/docs/runbooks/variables) देखें।
- **ज़्यादा सेटअप में विज़िटर अपना पता बनाए रखते हैं।** OneUptime अपनी साइन-इन सीमाओं, प्रति पते की बाकी सीमाओं और IP अनुमति-सूची के लिए हर विज़िटर को उस पते से गिनता है जिससे वह जुड़ता है। इसका ingress अब IPv4 के साथ IPv6 पर भी सुनता है, और Docker Compose के नेटवर्क के लिए IPv6 को `docker-compose.override.yml` में चालू किया जा सकता है (Docker Engine 27 या नया), ताकि IPv6 से आने वाला विज़िटर उस पते के बजाय, जिससे Docker उसे आगे भेजता है, अपना पता बनाए रखे। अगर उसी सर्वर पर आपकी अपनी रिवर्स प्रॉक्सी अंदर आने का रास्ता है, तो ingress को सिर्फ़ `127.0.0.1` पर प्रकाशित करें (`ONEUPTIME_HTTP_PORT=127.0.0.1:8080`), ताकि विज़िटर सिर्फ़ प्रॉक्सी से होकर OneUptime तक पहुँचें। `npm start` तब तक यह बताता है, जब तक ingress हर पते पर प्रकाशित है। Helm के साथ, `nginx.service.externalTrafficPolicy: Local` पता आगे भेजने वाले लोड बैलेंसर से होकर भी हर विज़िटर का पता बनाए रखता है; जब तक यह सेट नहीं है, `helm install` और `helm upgrade` यह बताते हैं। **एडमिन डैशबोर्ड → OneUptime स्वास्थ्य** बताता है जब कई लोग एक ही निजी नेटवर्क पते से साइन इन करते हैं। जब तक आप इनमें से कोई सेटिंग नहीं करते, नेटवर्क और Service जैसे हैं वैसे ही रहते हैं। `NGINX_LISTEN_OPTIONS`, जिसे nginx हर मान पर अस्वीकार करता था, अब काम करता है। [विज़िटर के पते](/docs/installation/docker-compose#विज़िटर-के-पते) देखें।
- **कोड रिपॉजिटरी अपना Runner चुनती है, और Runner से AI कोड सुधार का स्विच हट गया है।** कोड में किसी रिपॉजिटरी की सेटिंग्स वह Runner चुनती हैं जिस पर AI उसमें काम करता है, और जो रिपॉजिटरी कोई Runner नहीं चुनती, वह तब तक ग्लोबल Runner पर काम करती है जब तक उसका प्रोजेक्ट उनका इस्तेमाल करता है। अपग्रेड हर प्रोजेक्ट का चुनाव आगे ले जाता है: उसकी रिपॉजिटरी वह Runner चुनती हैं जिसके लिए उसने **Runs AI Code Fixes** चालू किया था (जिसकी खबर सबसे हाल में मिली थी), और स्विच हटा दिया जाता है। अब कोई Runner सिर्फ़ उन्हीं रिपॉजिटरी का कोड का काम लेता है जो उसे चुनती हैं, और उनका टोकन भी सिर्फ़ उसे मिलता है; जिसे कोई रिपॉजिटरी नहीं चुनती, वह कोई काम नहीं लेता। [रिपॉजिटरी का Runner चुनें](/docs/ai/ai-agent#रिपॉजिटरी-का-runner-चुनें) देखें।
- **OneUptime AI किसी भी रनबुक से, या केवल उन्हीं से ठीक करता है जिनकी नियम अनुमति देता है, और नियम अपना Runner चुनता है।** स्वचालित सुधार नियम अब **किससे ठीक करें** नहीं पूछता: OneUptime AI जो नियम से मेल खाता है उसे प्रभावित क्लस्टर या होस्ट के AI एजेंट के ज़रिए ठीक करता है, प्रोजेक्ट की उपयुक्त रनबुक चला सकता है - कोई भी, या केवल वे **रनबुक** जिनका नाम नियम **और फ़ील्ड** के तहत लेता है - और नियम वहाँ जो **Runner** चुनता है उस पर अपने कमांड चलाता है। कोई नियम न हो, तो भी OneUptime AI हर नई घटना या अलर्ट के लिए उपयुक्त रनबुक आपके अनुमोदन के लिए प्रस्तावित करता है। **किससे ठीक करें** को **रनबुक** पर रखकर सहेजा गया नियम हर मेल पर अपनी रनबुक शुरू करता रहता है (**उन्हें हर बार चलाएं**)। Runner से उनका **AI उपचार कमांड चलाता है** स्विच हट जाता है: किसी नियम के लिए, या किसी Kubernetes क्लस्टर की AI एक्सेस के लिए Runner चुनना ही OneUptime AI के कमांड को उस पर चलने देता है, और SSH क्रेडेंशियल वाले Runner को चुनने के लिए Runbook क्रेडेंशियल पढ़ने की अनुमति चाहिए। अपग्रेड हर नियम को वही करने देता है जो वह करता था: जिस नियम में AI कमांड बनाता है और जिसने किसी Runner का नाम नहीं लिया था, वह अपने प्रोजेक्ट के उन Runner का नाम लेता है जिन पर वह चलता था, और अगर ऐसा एक ही था तो उसे चुन लेता है। किसी भी Runner का स्विच नहीं बदलता, इसलिए स्विच बंद वाले Runner से बँधा क्लस्टर अपने AI एजेंट पेज पर आपसे Runner को फिर से चुनने को कहता है। [किन घटनाओं की जांच और सुधार होता है](/docs/ai/ai-sre#किन-घटनाओं-की-जांच-और-सुधार-होता-है) देखें।
- **रनबुक का चरण चलने से पहले अनुमोदन माँगता है।** अनुमोदन स्विच उस चरण पर होता है जिसे वह रोकता है, **यह चरण चलाने से पहले अनुमोदन आवश्यक करें**, उससे पहले वाले चरण पर नहीं। अपग्रेड हर रनबुक के अनुमोदनों को खिसकाता है ताकि हर अनुमोदन वहीं रुके जहाँ वह रुकता था: किसी चरण के बाद का अनुमोदन अगले चरण से पहले का अनुमोदन बन जाता है, जिस चरण के बाद Manual चरण आता है उसके बाद का अनुमोदन उस Manual चरण का अपना ठहराव बन जाता है, और अंतिम चरण के बाद का अनुमोदन अंत में एक Manual चरण, **Approve the result**, बन जाता है। जो रन पहले से शुरू हो चुके हैं, वे वैसे ही ख़त्म होते हैं जैसे शुरू हुए थे। API और Terraform में स्विच `requireApprovalBeforeRunning` है; `requireApproval` अब भी काम करता है और उस चरण के बाद अनुमोदन का अर्थ रखता है, इसलिए जो Terraform कॉन्फ़िगरेशन इसे चालू करता है, वह अपग्रेड के बाद `steps` का एक इन-प्लेस अपडेट प्लान करता है, और उसे लागू करने से रनबुक के चलने के तरीके में कुछ नहीं बदलता। [विफलता प्रबंधन और अनुमोदन](/docs/runbooks/authoring#विफलता-प्रबंधन-और-अनुमोदन) देखें।
- **जो कोड रिपॉजिटरी कोई Runner नहीं चुनती, वह प्रोजेक्ट के डिफ़ॉल्ट Runner का अनुसरण करती है।** पहले वह डिफ़ॉल्ट Runner वाले प्रोजेक्ट में भी ग्लोबल Runner पर काम करती थी, और GitHub App जिस रिपॉजिटरी को आयात करता था, वह डिफ़ॉल्ट की एक कॉपी पर शुरू होती थी, जिसे बाद का डिफ़ॉल्ट नहीं बदलता था। अब जो रिपॉजिटरी कोई Runner नहीं चुनती, वह प्रोजेक्ट के डिफ़ॉल्ट Runner पर काम करती है और Runbook चरण की तरह उसी के साथ चली जाती है; बिना डिफ़ॉल्ट वाले प्रोजेक्ट में वह पहले की तरह ग्लोबल Runner पर काम करती है। अपग्रेड हर रिपॉजिटरी को वहीं रखता है जहाँ वह काम करती है: जिस प्रोजेक्ट में पहले से डिफ़ॉल्ट Runner है, वहाँ कोई Runner न चुनने वाली रिपॉजिटरी इसके बजाय **ग्लोबल Runner** चुनती है, और जिस रिपॉजिटरी ने कोई Runner चुना था, वह उसे रखती है। API और Terraform में `isGlobalRunnerPicked` बताता है कि रिपॉजिटरी ने **ग्लोबल Runner** चुना है। [रिपॉजिटरी का Runner चुनें](/docs/ai/ai-agent#रिपॉजिटरी-का-runner-चुनें) देखें।
- **जब तक पूरे सर्वर के लिए SSO अनिवार्य है, लॉगिन पृष्ठ केवल SSO दिखाते हैं, और उसके ग्लोबल प्रदाता एक ही पृष्ठ पर हैं।** पूरे सर्वर के लिए "Require SSO to Sign In" चालू होने पर लॉगिन, सिंगल साइन-ऑन और साइन अप पृष्ठ हर चालू ग्लोबल SSO प्रदाता के लिए एक बटन दिखाते हैं, और न पासवर्ड, न पासकी, न Microsoft से साइन इन, न साइन अप। सर्वर भी इन्हें अस्वीकार करता है, पासवर्ड से साइन इन करने वाली स्क्रिप्ट के लिए भी, और अब भी केवल मास्टर एडमिन का पासवर्ड या पासकी ही `/accounts/admin-login` पर साइन इन कराता है। जो पासवर्ड से साइन इन है, वह प्रोजेक्ट खोलने के लिए SSO से साइन इन करता है, ऐसे पृष्ठ पर जो अब उस प्रोजेक्ट में साइन इन कराने वाले ग्लोबल प्रदाता भी दिखाता है। Admin Dashboard में Global SSO और Global OIDC की सूचियाँ सेटिंग्स के अंतर्गत एक ही सिंगल साइन-ऑन पृष्ठ हैं, प्रदाताओं के नीचे "Require SSO to Sign In" के साथ, और उनके पुराने पते यही पृष्ठ खोलते हैं। देखें [ग्लोबल SSO](/docs/identity/global-sso#sso-लागू-करना)।
- **स्वामित्व वाले दायरे की अनुमति उन चीज़ों तक पहुँचती है जिनकी स्वामी उसकी अपनी टीम है।** **स्वामित्व वाले** दायरे वाली किसी टीम की अनुमति उन संसाधनों तक पहुँचती थी जिनका स्वामी कार्य करने वाला व्यक्ति या उसकी कोई भी टीम थी: जो व्यक्ति ऐसी टीम में था जो अपनी स्वामित्व वाली घटनाएँ बदल सकती है, और ऐसी दूसरी टीम में भी जो अपनी स्वामित्व वाली घटनाएँ केवल देख सकती है, वह दूसरी टीम की घटनाएँ भी बदल सकता था। अब हर टीम की स्वामित्व वाले दायरे की अनुमति उन चीज़ों तक पहुँचती है जिनका स्वामी वह व्यक्ति है और जिनकी स्वामी वह टीम है, उन चीज़ों तक कभी नहीं जिनकी स्वामी केवल उस व्यक्ति की कोई दूसरी टीम है — किसी संसाधन को पढ़ने, बदलने और हटाने के लिए, उसके स्वामियों को जोड़ने या हटाने के लिए (इसलिए इस तरह पहली टीम को दूसरी टीम की घटनाओं का स्वामी नहीं बनाया जा सकता), किसी नोट या ऐसे दूसरे रिकॉर्ड के लिए जो अपने स्वामी उस रिकॉर्ड से लेता है जिससे वह जुड़ा है, और टेलीमेट्री के लिए। कस्टम भूमिका की स्वामित्व वाले दायरे की अनुमति उन चीज़ों तक पहुँचती है जिनकी स्वामी वे टीमें हैं जिन्हें वह भूमिका दी गई है। पूरे प्रोजेक्ट पर दी गई या लेबल तक सीमित अनुमति के लिए, और उन चीज़ों के लिए जिनका स्वामी व्यक्ति स्वयं है, कुछ नहीं बदलता। जो व्यक्ति किसी दूसरी टीम के स्वामित्व पर निर्भर था, उसे अपनी टीम को भी उन संसाधनों का स्वामी बनवाना होगा, या पूरे प्रोजेक्ट पर दी गई अनुमति लेनी होगी। [दायरा](/docs/permissions/index#दायरा-कोई-अनुमत-अधिकार-कितनी-दूर-पहुँचता-है) देखें।
- **लेबल तक सीमित किसी टीम की अनुमति फिर से उन्हीं लेबल तक सीमित है, चाहे वह किसी भी दायरे के साथ सहेजी गई हो।** दायरे का कॉलम डिफ़ॉल्ट मान "सभी" के साथ आया था, इसलिए किसी पुराने इंस्टॉल ने जो भी अनुमति लेबल तक सीमित की थी, वह "सभी" के रूप में सहेजी गई, और वह अनुमति भी जिसे कोई API या Terraform कॉलर लेबल के साथ और बिना दायरे के लिखता है — और हर जाँच ऐसी पंक्ति को पूरे प्रोजेक्ट तक पहुँचने वाली मानती थी, जबकि डैशबोर्ड उसे **केवल कुछ खास लेबल वाले संसाधन** के रूप में दिखाता था। अब यह वहीं तक पहुँचती है जो डैशबोर्ड दिखाता है: वे संसाधन जिन पर उसके लेबल में से कोई एक लगा हो। जिस टीम को हर संसाधन तक पहुँचना चाहिए, उसे बिना लेबल वाली अनुमति चाहिए। प्रोजेक्ट स्वामी, प्रोजेक्ट एडमिन और Settings व बिलिंग भूमिकाएँ पहले की तरह पूरे प्रोजेक्ट तक पहुँचती हैं।
- **किसी लेबल को हटाने से वे अनुमतियाँ हट जाती हैं जो केवल उसी तक सीमित हैं।** किसी टीम, API कुंजी या कस्टम भूमिका की ऐसी अनुमति, जिसके सभी लेबल हटा दिए जाते हैं, उनके हट जाने के बाद कहीं नहीं पहुँचती, लेकिन कोई लेबल न बचने पर उसे पूरे प्रोजेक्ट पर दी गई अनुमति की तरह पढ़ा जाता था। अब उसे लेबल से पहले हटा दिया जाता है, जिससे हर कोई जो कर सकता है वह हटाने से पहले जैसा ही रहता है। जो अनुमति अपना कोई दूसरा लेबल बनाए रखती है, वह बनी रहती है।
- **निजी घटना, अलर्ट या एपिसोड केवल उसकी स्वामी टीमों के ज़रिए बदला जाता है।** जो व्यक्ति ऐसी टीम में था जो घटनाएँ बदल सकती है, और ऐसी दूसरी टीम में जो किसी निजी घटना की स्वामी है और उसे केवल देख सकती है, वह पहली टीम के ज़रिए उस घटना को बदल सकता था: उसे संपादित करना, उसकी स्थिति बदलना, नोट, स्वामी और भूमिकाएँ जोड़ना, और उसे हटाना, डैशबोर्ड, API, बल्क कार्रवाइयों, Slack, Microsoft Teams और OneUptime AI से। अब निजी रिकॉर्ड केवल उसकी स्वामी टीमों की अनुमतियों से, हर एक अपने दायरे और लेबल के साथ, और उसके स्वामी बनाए गए लोगों की अनुमतियों से बदला जाता है; यही उसके नोट, स्वामियों, स्थिति इतिहास, भूमिकाओं, लिंक, एपिसोड सदस्यों और कॉल पर लागू होता है। उसका स्थिति इतिहास, सार्वजनिक नोट, भूमिकाएँ, SLA और माप अब उसके अन्य हिस्सों की तरह केवल वे ही पढ़ते हैं जो उसे पढ़ सकते हैं। प्रोजेक्ट स्वामी और प्रोजेक्ट एडमिन, और वर्कफ़्लो के चरण, पहले की तरह हर निजी रिकॉर्ड बदलते हैं। जो टीम निजी रिकॉर्ड की स्वामी है पर जिसके पास कोई अनुमति नहीं है, वह अपने सदस्यों को उन्हें देखने देती है पर उनमें से किसी को बदलने नहीं देती, और लंबित निमंत्रण अब किसी टीम के निजी रिकॉर्ड नहीं दिखाता। निजी रिकॉर्ड की स्वामी टीमों को वे अनुमतियाँ दें जिनसे उनके सदस्यों को काम करना चाहिए, या उन सदस्यों को स्वामी बनाएँ। देखें [निजी घटनाएँ, अलर्ट और एपिसोड](/docs/permissions/index#निजी-घटनाएँ-अलर्ट-और-एपिसोड)।
- जो एंडपॉइंट स्थानांतरित या सख़्त किए गए, उनके लिए, जिनमें `GET /api/global-config/license` और वे लाइसेंस-सर्वर एंडपॉइंट शामिल हैं जिन्हें सेल्फ़-होस्टेड इंस्टॉल अब नहीं देते, ऊपर [API और एंडपॉइंट में बदलाव](#api-और-एंडपॉइंट-में-बदलाव) देखें।
:::

### वर्कफ़्लो कदम प्रोजेक्ट एडमिन के रूप में काम करते हैं

किसी वर्कफ़्लो के Find, Create, Update और Delete कदम, और उसके On Create, On Update और On Delete ट्रिगर, पहले स्वयं OneUptime के रूप में काम करते थे: उन पर कोई अनुमति, कॉलम या प्लान जाँच लागू नहीं होती थी। अब वे वर्कफ़्लो के प्रोजेक्ट के **प्रोजेक्ट एडमिन** के रूप में, प्रोजेक्ट के प्लान पर, काम करते हैं। [वर्कफ़्लो कदम क्या कर सकते हैं](/docs/workflows/configuration#वर्कफ़्लो-के-चरण-क्या-कर-सकते-हैं) देखें।

किसी मौजूदा वर्कफ़्लो के लिए क्या बदलता है:

- ऐसा कदम जो कोई टीम, टीम सदस्य, टीम अनुमति, कस्टम भूमिका या API कुंजी अनुमति बनाता, बदलता या हटाता है, अस्वीकार किया जाता है, चाहे वह कुछ भी देता, **प्रोजेक्ट स्वामी** और **प्रोजेक्ट एडमिन** समेत: वर्कफ़्लो के कदम यह नहीं बदलते कि प्रोजेक्ट तक किसकी पहुँच है। ये बदलाव प्रोजेक्ट की टीमें और API कुंजियाँ संभालने वाला व्यक्ति करता है।
- ऐसा कदम जो किसी फ़ीड प्रविष्टि को संपादित करता या हटाता था, सूचना लॉग लिखता था, कोई ऐसा मान सेट करता था जिसे OneUptime अपने लिए रखता है (सत्यापित CNAME, किसी टीम के सुरक्षा स्विच, प्राथमिक घटना भूमिका, सूचित और रिमाइंडर फ़ील्ड, अभी कौन ऑन-कॉल है, किसी SLO के परिणाम, किसी निजी उपयोगकर्ता का पासवर्ड रीसेट टोकन…) या किसी रिकॉर्ड को दूसरे पैरेंट में ले जाता था, अस्वीकार किया जाता है। सूची उसी पृष्ठ पर है।
- ऐसा **Create One Incident** कदम जो `createdIncidentTemplateId` भेजकर किसी टेम्पलेट से घोषित करता था, अस्वीकार किया जाता है। इसके बजाय कदम की **घटना टेम्पलेट** सेटिंग में टेम्पलेट चुनें, और उसके **JSON Object** से `createdIncidentTemplateId` निकाल दें। तब कदम टेम्पलेट से घटना उसी तरह घोषित करता है जैसे डैशबोर्ड करता है — कदम जो कुछ सेट करता है वह प्राथमिकता पाता है, स्थिति सहित — टेम्पलेट के स्वामियों को जोड़ता है, और टेम्पलेट दर्ज करता है। जो कदम अब भी कॉलम भेजता है, उसका रन लॉग सेटिंग की ओर इशारा करता है। [टेम्पलेट से घटना घोषित करना](/docs/workflows/components#किसी-टेम्पलेट-से-घटना-घोषित-करना) देखें।
- ऐसा कदम जो चुनता है कि किसी प्रोब या AI एजेंट को किसने बनाया, अस्वीकार किया जाता है।
- ऐसा कदम जो SMTP सर्वर, कॉल और SMS प्रदाता, SNMP क्रेडेंशियल, वीडियो कॉल कनेक्शन, API कुंजी या रनबुक क्रेडेंशियल बताता है, अस्वीकार किया जाता है — मान लीजिए जो किसी स्थिति पृष्ठ का SMTP सर्वर सेट करता है, या किसी API कुंजी को अनुमति देता है। किसी कदम को क्रेडेंशियल रखने वाली सेटिंग्स का पढ़ना कभी उधार नहीं दिया जाता: उन्हें पढ़ सकने वाले व्यक्ति को वह बदलाव करना होगा। जो कदम रिकॉर्ड द्वारा पहले से बताई गई सेटिंग बनाए रखता है, या उसे साफ़ करता है, अस्वीकार नहीं किया जाता।
- OneUptime Cloud पर, जो कदम ऐसा कुछ बनाता या बदलता है जो प्रोजेक्ट के प्लान में शामिल नहीं है, उसे आवश्यक प्लान बताते हुए अस्वीकार किया जाता है, जैसा डैशबोर्ड में होता है।
- Update कदम अब प्रोजेक्ट नहीं लिखता: रिकॉर्ड पहले की तरह अपने प्रोजेक्ट में रहता है।

अस्वीकार किया गया कदम अस्वीकार किया गया बदलाव किए बिना अपना **त्रुटि** आउटपुट लेता है, और उसका रन लॉग कदम और कारण बताता है (Create Many कदम अस्वीकार किए गए रिकॉर्ड पर रुक जाता है, उससे पहले बनाए गए रिकॉर्ड रखते हुए)। अपग्रेड के बाद, अस्वीकार किए गए कदमों के लिए अपने वर्कफ़्लो के **रन** देख लें।

क्या नहीं बदलता: API, Terraform और MCP सर्वर अपने कॉलर पर ये जाँचें पहले से लागू करते थे, और अब भी करते हैं, इसलिए उनके लिए कुछ नहीं बदलता। दूसरी प्रणालियों से बात करने वाले वर्कफ़्लो कदम (API, Email, चैट, Custom Code, AI) प्रभावित नहीं होते। कौन वर्कफ़्लो संपादित या चला सकता है, यह अपरिवर्तित है।

ऑडिट लॉग अब वर्कफ़्लो के कदमों द्वारा किए गए बदलाव दर्ज करता है और वर्कफ़्लो का, उस समय के उसके नाम से, उल्लेख करता है। पहले ये सिस्टम इवेंट होते थे, जो केवल तब दर्ज होते थे जब **सिस्टम इवेंट संग्रहीत करें** चालू होता था। दो नए ऑडिट लॉग कॉलम, `workflowId` और `workflowName`, स्टार्ट पर जोड़े जाते हैं; अपग्रेड से पहले लिखी गई प्रविष्टियाँ पहले की तरह पढ़ी जाती हैं।

Slack और Microsoft Teams कार्रवाइयाँ भी प्रोजेक्ट के प्लान से बँधी हैं: ऐसे प्लान पर जिसमें ऑन-कॉल शामिल नहीं है, चैट से किसी ऑन-कॉल नीति को पेज करना आवश्यक प्लान बताते हुए अस्वीकार किया जाता है, जैसा डैशबोर्ड में होता है।

### IPv6 Ping, Port और SSL मॉनिटर

आसपास की ख़ाली जगह के साथ चिपकाया गया Ping या Port गंतव्य — किसी looking glass या राउटर कॉन्फ़िगरेशन से पता कॉपी करने पर यही मिलता है — पहले कटे हुए रूप में संग्रहीत होता था: `2001:518:2800:9::2 ` होस्ट `2001` और पोर्ट `518` बन जाता था। दोनों हिस्से वैध हैं, इसलिए कुछ विफल नहीं होता था और कोई त्रुटि नहीं दिखती थी; मॉनिटर बस ऐसे होस्ट पर नज़र रखता था जिसे किसी ने टाइप नहीं किया। IPv4 पते कभी प्रभावित नहीं हुए, क्योंकि उनमें विभाजित करने के लिए कोई कोलन नहीं होता। 14 पार्सिंग को ठीक करता है, साथ ही macOS और FreeBSD प्रोब पर IPv6 Ping मॉनिटर के तुरंत और स्थायी रूप से विफल होने (और वास्तविक आउटेज के रूप में रिपोर्ट होने) और IPv6 SSL मॉनिटर के `ENOTFOUND` के साथ विफल होने को भी।

पहले से संग्रहीत गंतव्यों के लिए कोई माइग्रेशन नहीं है, इसलिए **अपग्रेड के बाद हर IPv6 Ping, Port और SSL मॉनिटर को फिर से खोलें और दोबारा सहेजें**, और जो गंतव्य वह दिखाता है उसे जाँचें। उम्मीद करें कि macOS या FreeBSD प्रोब पर स्थायी रूप से विफल हो रहे मॉनिटर सच्चाई बताने लगेंगे, जिससे घटनाएँ सुलझ सकती हैं या नई घटनाएँ उठ सकती हैं।

### लॉग और ट्रेस में एट्रिब्यूट मान से खोज एक इंडेक्स का उपयोग करती है

किसी एट्रिब्यूट मान पर फ़िल्टर किए गए लॉग और ट्रेस, जैसे `@http.route:/orders` या फ़ेसेट साइडबार में क्लिक किया गया मान, पहले समय सीमा की हर लॉग पंक्ति या स्पैन के एट्रिब्यूट पढ़ते थे। व्यस्त इंस्टॉलेशन पर कुछ घंटों या उससे ज़्यादा की खोज 45 सेकंड की क्वेरी सीमा पर रुक सकती थी। 14 लॉग और स्पैन तालिकाओं के एट्रिब्यूट मानों पर एक इंडेक्स जोड़ता है, इसलिए ये खोजें तालिका के केवल वही हिस्से पढ़ती हैं जिनमें वह मान हो सकता है। सूची, चार्ट, फ़ेसेट गिनती और एक्सपोर्ट पहले जैसे ही नतीजे लौटाते हैं, बस जल्दी।

यह सबसे ज़्यादा उस मान के लिए मदद करता है जो कुछ ही पंक्तियों में होता है, जैसे कोई अनुरोध पथ या उपयोगकर्ता, टेनेंट, ऑर्डर या सत्र id। जो मान ज़्यादातर पंक्तियों में होता है, जैसे `GET`, उसे कम फ़ायदा होता है, और वाइल्डकार्ड, "शामिल है", बाहर रखना, तुलनाएं और `@k:*` पहले जितना ही पढ़ते हैं।

आपको कुछ नहीं करना है। शुरू होने पर OneUptime `LogItemV3` और `SpanItemV3` को दोबारा लिखे बिना उनमें इंडेक्स जोड़ता है, और नए लॉग और स्पैन आते ही उन्हें इंडेक्स करता है। फिर ClickHouse आपके पास पहले से मौजूद लॉग और स्पैन को पृष्ठभूमि में, इंजेस्ट और खोजों के साथ-साथ, इंडेक्स करता है: वह हर पंक्ति के एट्रिब्यूट एक बार पढ़ता है, जो आपके रखे गए सारे डेटा पर एक खोज जितना काम है। पुराने दिन, जैसे-जैसे वह उन तक पहुँचता है, तेज़ होते जाते हैं। इंडेक्स इन दो तालिकाओं का आकार कुछ प्रतिशत बढ़ाता है, हमारे मापों में 4%।

पृष्ठभूमि में चल रही इंडेक्सिंग देखने के लिए `clickhouse-client` में यह चलाएं। यह हर वह तालिका दिखाता है जिसकी इंडेक्सिंग अभी चल रही है, साथ में उसके बचे हुए हिस्सों की संख्या, और इंडेक्सिंग पूरी होने पर कुछ नहीं दिखाता:

```sql
SELECT table, parts_to_do
FROM system.mutations
WHERE command LIKE '%idx_attribute_values%'
  AND NOT is_done;
```

अगर इंडेक्सिंग किसी बहुत बड़े इंस्टॉलेशन को धीमा कर दे, तो इसे रोकें (`oneuptime` क्लस्टर का डिफ़ॉल्ट नाम है):

```sql
KILL MUTATION ON CLUSTER 'oneuptime'
WHERE command LIKE '%idx_attribute_values%';
```

जिन दिनों तक वह नहीं पहुँची, उनमें फिर पहले की तरह खोज होती है, जब तक वे फिर से मर्ज न हों या पुराने होकर हट न जाएं।

### Kubernetes एजेंट चार्ट: Kubernetes AI एजेंट

`kubernetes-agent` चार्ट अब डिफ़ॉल्ट रूप से **Kubernetes AI एजेंट** चलाता है: एक छोटा, केवल-पढ़ने वाला पॉड (`component=ai-agent`, इमेज `oneuptime/kubernetes-ai-agent`) जो OneUptime AI को उस क्लस्टर पर किसी घटना या अलर्ट की जाँच करते समय `kubectl` चलाने देता है। यह उस इन-क्लस्टर Runner की जगह लेता है जिसे `aiAccess.enabled=true` इंस्टॉल करता था। इसका OneUptime 12 में बंद किए गए AI Agent से कोई संबंध नहीं है ([अगर आप स्टैंडअलोन AI Agent चलाते थे](#अगर-आप-स्टैंडअलोन-ai-agent-चलाते-थे))।

- **OneUptime सर्वर को चार्ट से पहले अपग्रेड करें।** AI एजेंट को ऐसी API चाहिए जो पुराने सर्वरों में नहीं है। ऐसे सर्वर के सामने, यह "This OneUptime server does not have the Kubernetes AI agent API" लॉग करता है और हर 5 मिनट में दोबारा कोशिश करता है — और चार्ट अपग्रेड पुराना इन-क्लस्टर Runner पहले ही हटा चुका होता है। जब तक आप सर्वर अपग्रेड नहीं कर सकते, उससे मेल खाने वाला चार्ट संस्करण इंस्टॉल करें (`--version <your OneUptime version>`)।
- **अगर आपके अपग्रेड इंतज़ार करते हैं, तो इमेज को मिरर करें, या इससे बाहर रहें।** चार्ट अपग्रेड एक पॉड जोड़ता है जो `docker.io/oneuptime/kubernetes-ai-agent` पुल करता है। अगर आपके नोड किसी मिरर या इमेज अलाउलिस्ट के ज़रिए पुल करते हैं और आप `--wait` या `--atomic` के साथ, Terraform के साथ या Flux के साथ अपग्रेड करते हैं, तो इमेज को मिरर करें और `aiAgent.image.repository` सेट करें (और निजी रजिस्ट्री के लिए `aiAgent.imagePullSecrets`), या `--set aiAgent.enabled=false` पास करें। नहीं तो पॉड कभी तैयार नहीं होता, अपग्रेड का समय समाप्त हो जाता है, और `--atomic` पूरे रिलीज़ को रोलबैक कर देता है।
- **`aiAccess` सेटिंग्स आगे बनी रहती हैं।** राइट एक्सेस, नेमस्पेस सूची, नोड-ऑपरेशन स्विच और `aiAccess.extraEnv` तब तक लागू होते रहते हैं जब तक आप मेल खाने वाला `aiAgent.*` मान सेट नहीं करते, जो हमेशा प्राथमिकता पाता है। `aiAccess.enabled=false` AI एजेंट को बंद नहीं करता — `--set aiAgent.enabled=false` करता है — और `aiAccess.image` और `aiAccess.resources` आगे नहीं ले जाए जाते।
- **क्लस्टर की AI सेटिंग्स बनी रहती हैं**, सर्वर अपग्रेड द्वारा किए गए दो बदलावों के साथ: ऐसा क्लस्टर जिसका Runner किसी ने अनबाइंड या हटा दिया था (इन-क्लस्टर Runner या कोई और) kubectl एक्सेस बंद के साथ शुरू होता है, और ऐसे क्लस्टर पर **स्वचालित** या **अनुमोदन छोड़ें** जिसके प्रोजेक्ट ने कभी **Enable AI Command Execution** चालू नहीं किया, **अनुमोदन माँगें** बन जाता है।
- **चार्ट को डाउनग्रेड करने के लिए `helm rollback` का उपयोग करें**, `helm upgrade --version <older version>` का नहीं: पुराने चार्ट का स्कीमा रिलीज़ पर संग्रहीत `aiAgent` मानों को अस्वीकार करता है। अपग्रेड के एक सप्ताह के भीतर, रोलबैक इन-क्लस्टर Runner को वापस लाता है, और AI एजेंट के रुकते ही वह अपने आप फिर से जुड़ जाता है। उसके बाद, OneUptime ने पुराना Runner हटा दिया हो सकता है, और रोलबैक किया गया Runner तब तक उपयोग नहीं होता जब तक आप उसे API या Terraform से फिर से क्लस्टर से बाइंड नहीं करते (क्लस्टर का **AI Access Runner**; प्रोजेक्ट स्वामी, प्रोजेक्ट एडमिन या **Edit AI Rule** यह कर सकते हैं), या चार्ट फिर से अपग्रेड नहीं करते।

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

अगर आपका रिलीज़ नाम और नेमस्पेस अलग हैं, तो अपने वाले उपयोग करें। Kubernetes एजेंट पृष्ठ का [एजेंट अपग्रेड करना](/docs/telemetry/kubernetes-agent#एजेंट-अपग्रेड-करना) विवरण देता है, और [AI SRE — क्लस्टर एक्सेस](/docs/ai/ai-sre#क्लस्टर-एक्सेस-oneuptime-ai-को-kubectl-चलाने-दें) बताता है कि एजेंट क्या कर सकता है और उसे जो मिले उसे ठीक करने कैसे दें।

### AI क्या कर सकता है, यह AI एजेंट पर सेट होता है

किसी Kubernetes क्लस्टर या इंफ्रास्ट्रक्चर संसाधन पर जाँच और सुधार अब AI एजेंट की अपनी सेटिंग्स हैं — चार्ट का `aiAgent.investigation` और `aiAgent.fixes`, या जहाँ कोई संसाधन AI एजेंट चलता है वहाँ `ONEUPTIME_AI_INVESTIGATION` और `ONEUPTIME_AI_FIXES`। एजेंट इन्हें रिपोर्ट करता है, OneUptime इन्हें लागू करता है, और AI एजेंट पृष्ठ इन्हें केवल-पढ़ने के रूप में दिखाता है: **बदलें** कुछ भी सहेजने के बजाय हर विकल्प के लिए कमांड दिखाता है।

- **आपकी चुनी हुई सेटिंग्स बनी रहती हैं।** ऐसा क्लस्टर या संसाधन जिसकी AI सेटिंग्स किसी ने उसके AI एजेंट पृष्ठ पर चुनी थीं, उन्हें तब तक रखता है जब तक उसके एजेंट का कॉन्फ़िगरेशन उन्हें नहीं बताता। इस रिलीज़ से पुराना एजेंट या चार्ट कुछ रिपोर्ट नहीं करता, और पृष्ठ उन्हें पहले की तरह सेट करता है।
- **जो कॉन्फ़िगरेशन इन्हें बताता है, वह प्राथमिकता पाता है।** तब OneUptime कहीं और किए गए बदलाव — AI एजेंट पृष्ठ, API, Terraform — को तब तक अस्वीकार करता है जब तक कॉन्फ़िगरेशन इन्हें बताना बंद नहीं करता। कमांड अलाउलिस्ट पृष्ठ पर रहती है।
- **अभी तक कुछ नहीं चुना गया: एजेंट के डिफ़ॉल्ट।** जाँच चालू, और सुधार **अनुमोदन माँगें** जब एजेंट के पास राइट एक्सेस हो, नहीं तो **बंद**।
- जिस क्लस्टर की AI कमांड आपके द्वारा बाइंड किए गए Runner के ज़रिए चलती हैं, वह पृष्ठ पर अपनी सेटिंग्स रखता है।

[AI SRE — क्लस्टर एक्सेस](/docs/ai/ai-sre#क्लस्टर-एक्सेस-oneuptime-ai-को-kubectl-चलाने-दें) और [इंफ्रास्ट्रक्चर AI एजेंट](/docs/ai/infrastructure-ai-agents#ai-क्या-कर-सकता-है-एजेंट-द्वारा-सेट) में कमांड दी गई हैं।

### Runbook क्रेडेंशियल हटा दिए गए हैं

**रनबुक → Runbook एजेंट** के अंतर्गत **AI Access** पेज हटा दिया गया है, और उसमें रखे Runbook क्रेडेंशियल भी उसके साथ चले गए। इन्हीं से OneUptime AI के अपने कमांड SSH के ज़रिए किसी सर्वर तक, या क्लस्टर के बाहर के किसी Runner से किसी Kubernetes क्लस्टर तक पहुँचते थे। होस्ट और Kubernetes क्लस्टर के पास अब अपने AI एजेंट हैं, जो OneUptime AI के कमांड अपनी पहुँच से चलाते हैं, और रनबुक चरण [Runbook वेरिएबल](/docs/runbooks/variables) से साइन इन करते हैं।

अपग्रेड के बाद क्या बदलता है:

- **क्रेडेंशियल मिटा दिए जाते हैं।** जो रनबुक चरण अब भी किसी क्रेडेंशियल का नाम लेता था, उसे पहले सीक्रेट Runbook वेरिएबल में बदला जाता है, जैसे वेरिएबल वाले बदलाव ने बाकी चरणों को बदला था, और वह पहले की तरह चलता है। पहले बदला गया Kubernetes चरण अब किसी पुराने Runner के लिए कोई क्रेडेंशियल या कार्रवाई नहीं रखता: हर kubectl चरण को 14.0.79 या उसके बाद का Runner चाहिए।
- **OneUptime AI कोई SSH कमांड नहीं चलाता।** जिस योजना में ऐसा कमांड है, वह अब स्वीकृत नहीं होती, और अपग्रेड से पहले कतार में लगा कमांड विफल हो जाता है और कारण बताता है। किसी होस्ट को उसके [AI एजेंट](/docs/ai/infrastructure-ai-agents) के ज़रिए ठीक किया जाता है, या ऐसे रनबुक से जिसका SSH चरण किसी वेरिएबल से साइन इन करता है।
- **क्लस्टर के बाहर के Runner से जुड़े क्लस्टर का जुड़ाव हटा दिया जाता है।** OneUptime AI उस क्लस्टर तक उसके Kubernetes AI एजेंट के ज़रिए पहुँचता है, जिसे Kubernetes एजेंट चार्ट इंस्टॉल करता है, और उसकी AI सेटिंग्स किसी भी दूसरे क्लस्टर की तरह उसी एजेंट के कॉन्फ़िगरेशन का पालन करती हैं। जो क्लस्टर अब भी अपने पिछले इन-क्लस्टर Runner से जुड़ा है, वह चार्ट अपग्रेड होने तक उसे रखता है।
- **चार Runbook Credential अनुमतियाँ हटा दी जाती हैं**, हर उस टीम, API कुंजी और कस्टम भूमिका से जिसके पास वे थीं। उनके पास जो कुछ और है, उसमें कोई बदलाव नहीं होता।
- **API और Terraform।** `RunbookCredential` और Terraform रिसोर्स `oneuptime_runbook_credential` हटा दिए गए हैं, और किसी Kubernetes क्लस्टर का `aiAccessCredentialId` (`ai_access_credential_id`) भी। ऐसा सहेजना जो किसी रनबुक चरण को कोई `credentialId` देता है, अस्वीकार कर दिया जाता है: चरण को ऐसी स्क्रिप्ट के रूप में लिखें जो किसी वेरिएबल से साइन इन करती है।

**AI Access** पेज का पुराना पता **रनबुक → Runbook एजेंट** खोलता है।

### AI सक्षम करें ही एकमात्र AI स्विच है

**प्रोजेक्ट सेटिंग्स → एआई → AI सुविधाएं** में तीन स्विच थे। **Enable Auto-Remediation** और **Enable AI Command Execution (for Runners)** हटा दिए गए हैं: जब भी **AI सक्षम करें** चालू होता है, स्वचालित सुधार और Runner पर AI कमांड चलते हैं। **AI सक्षम करें** बंद करने से वे हर दूसरी AI सुविधा के साथ रुक जाते हैं, जिनमें वे स्वचालित सुधार नियम भी शामिल हैं जो AI के बिना रनबुक शुरू करते हैं। इसलिए जिस प्रोजेक्ट में **AI सक्षम करें** पहले से बंद है, वह अपग्रेड के बाद उन नियमों को चलाना बंद कर देता है; उन्हें बनाए रखने के लिए **AI सक्षम करें** चालू करें।

ये दोनों स्विच पहले कुछ सुधारों को रोक कर रखते थे। ताकि उनके हटने पर कोई भी चीज़ किसी इंसान के बिना आपके सिस्टम बदलना शुरू न करे, सर्वर अपग्रेड उन सुधारों को पहले पूछने पर ले जाता है:

- जिस प्रोजेक्ट ने **Enable Auto-Remediation** बंद किया था, उसमें **Full Auto** नियम **सुझाव दें** बन जाते हैं, और **स्वचालित** या **अनुमोदन छोड़ें** पर सेट क्लस्टर और संसाधन **अनुमोदन माँगें** बन जाते हैं।
- जिस प्रोजेक्ट ने कभी **Enable AI Command Execution** चालू नहीं किया, उसमें AI को कमांड बनाने देने वाले **Full Auto** नियम **सुझाव दें** बन जाते हैं। ऐसा Kubernetes क्लस्टर जिस तक AI आपके द्वारा उससे बाइंड किए गए Runner के ज़रिए (Kubernetes क्रेडेंशियल के साथ) पहुँचता है, **स्वचालित** या **अनुमोदन छोड़ें** से **अनुमोदन माँगें** पर चला जाता है। Kubernetes AI एजेंट के ज़रिए पहुँचे जाने वाले क्लस्टर अपना मोड बनाए रखते हैं, और संसाधन भी: उन्हें उस स्विच की कभी ज़रूरत नहीं थी।

कुछ भी बंद नहीं किया जाता। जिन नियमों, क्लस्टर और संसाधनों को इनमें से किसी स्विच ने शांत रखा था, वे सुधार प्रस्तावित करना शुरू करते हैं, और हर सुधार अब भी किसी इंसान का इंतज़ार करता है। किसी प्रोजेक्ट से स्वचालित सुधार दूर रखने के लिए, **AI सक्षम करें** बंद करें, या **नई घटनाओं को अपने आप ठीक करें** और **नए अलर्ट को अपने आप ठीक करें** बंद करें (घटनाएं या अलर्ट → एआई → सेटिंग्स; [नई घटनाओं और अलर्ट को ठीक करने का अपना स्विच है](#नई-घटनाओं-और-अलर्ट-को-ठीक-करने-का-अपना-स्विच-है) देखें)। जो API क्लाइंट और Terraform कॉन्फ़िगरेशन `enableAutoRemediation` या `enableAiCommandExecution` (Terraform में `enable_auto_remediation` या `enable_ai_command_execution`) सेट करते हैं, उन्हें इन्हें सेट करना बंद कर देना चाहिए।

### नए प्रोजेक्ट हर AI सुविधा चालू के साथ शुरू होते हैं

अपग्रेड के बाद बनाया गया प्रोजेक्ट हर AI सुविधा चालू के साथ शुरू होता है, न कि केवल स्वचालित घटना और अलर्ट जाँच के साथ: पोस्टमॉर्टम ड्राफ़्ट (घटनाएं → एआई → सेटिंग्स), और AI Insights अपनी फ़िक्स पुल रिक्वेस्ट और अपेक्षित-अस्वीकृति अपवादों की ऑटो-आर्काइविंग के साथ (एआई → इनसाइट्स → सेटिंग्स)। घटनाओं और अलर्ट के लिए OneUptime AI जो पुल रिक्वेस्ट खोलता है, वे सुधार का हिस्सा हैं, जो बंद से शुरू होता है; [पुल-रिक्वेस्ट स्विच स्वचालित सुधार नियमों में चले गए हैं](#पुल-रिक्वेस्ट-स्विच-स्वचालित-सुधार-नियमों-में-चले-गए-हैं) देखें।

जो प्रोजेक्ट पहले से मौजूद हैं, वे अपनी मौजूदा सेटिंग्स बनाए रखते हैं; अपग्रेड कुछ भी चालू नहीं करता। चालू होने का मतलब चलना भी नहीं है: हर सुविधा को अब भी एक LLM प्रदाता चाहिए (और OneUptime Cloud पर AI क्रेडिट), और पुल रिक्वेस्ट खोलने वाली सुविधाओं को एक जुड़ी हुई रिपॉजिटरी और कोड-फ़िक्स क्षमता वाला Runner चाहिए। इनमें से किसी को भी उसके सेटिंग पृष्ठ पर बंद करें, या **AI सक्षम करें** से सभी को।

API के ज़रिए बनाया गया ऐसा प्रोजेक्ट जो इनमें से किसी फ़ील्ड को `false` सेट करता है, उसे बंद रखता है। इन विशेषताओं के लिए Terraform प्रोवाइडर का डिफ़ॉल्ट अब भी `false` है, इसलिए Terraform से बनाया गया प्रोजेक्ट इन्हें बंद के साथ शुरू करता है जब तक उसका कॉन्फ़िगरेशन इन्हें `true` सेट न करे।

### डिफ़ॉल्ट रूप से AI की कोई सीमा नहीं है

AI अपने आप जो काम करता है उस पर हर सीमा अब ऑप्ट-इन है, और जो सीमा किसी ने सेट नहीं की वह लागू नहीं होती। जहाँ किसी मौजूदा प्रोजेक्ट ने इनमें से कोई सेटिंग ख़ाली छोड़ी थी, उसे पहले एक डिफ़ॉल्ट मिलता था और अब कोई सीमा नहीं मिलती:

| सेटिंग | पहले | अब |
| --- | --- | --- |
| **जाँच के लिए न्यूनतम गंभीरता** (अलर्ट) | प्रोजेक्ट के शीर्ष दो गंभीरता स्तर | हर गंभीरता |
| **दोबारा जाँच से पहले प्रतीक्षा (मिनट)** (घटनाएँ और अलर्ट) | 30 मिनट | कोई कूलडाउन नहीं: हर घटना और अलर्ट की जाँच होती है |
| **एक साथ अधिकतम घटना जाँच**, **एक साथ अधिकतम अलर्ट जाँच** | 3, और आपके सेट किए गए मान को 1–25 तक सीमित रखा जाता था | कोई सीमा नहीं: हर जाँच तुरंत शुरू होती है |
| **घटनाओं के लिए एआई सुधार कार्यों की दैनिक सीमा**, **अलर्ट के लिए एआई सुधार कार्यों की दैनिक सीमा** | प्रति UTC दिन 25 | कोई सीमा नहीं |
| घटनाओं और अलर्ट के बाहर AI का काम: इनसाइट ट्राइएज, और अपवादों, इनसाइट्स और प्रदर्शन के लिए फ़िक्स टास्क | एक साथ 3 रन, प्रति UTC दिन 25 फ़िक्स टास्क | कोई सीमा नहीं |
| **खुले फ़िक्स पुल रिक्वेस्ट की अधिकतम संख्या** (किसी रिपॉजिटरी का **सेटिंग्स** पृष्ठ) | 5 | कोई कैप नहीं |

प्रोजेक्ट द्वारा पहले से सेट किए गए मान ठीक वैसे ही रखे जाते हैं, और कुछ भी माइग्रेट नहीं होता। वे पहले की तरह काम करते हैं, सिवाय इसके कि समवर्तीता कैप अब 25 तक सीमित नहीं है: यह 1 या उससे ऊपर कोई भी संख्या हो सकती है। जाँचें केवल ऐसी लेन में ख़ाली स्लॉट के लिए क्यू में लगती हैं जिसमें कैप हो, और क्यू में लगी जाँच अब भी 30 मिनट बाद समाप्त हो जाती है। 0 अब भी वहीं रोकता है जहाँ रोकता था: 0 की दैनिक फ़िक्स टास्क सीमा उस लेन के फ़िक्स टास्क रोकती है, और 0 का **खुले फ़िक्स पुल रिक्वेस्ट की अधिकतम संख्या** उस रिपॉजिटरी पर AI फ़िक्स पुल रिक्वेस्ट को ब्लॉक करता है। कूलडाउन अब भी अधिकतम 1440 मिनट (एक दिन) तक सीमित है।

पुरानी सीमाएँ बनाए रखने के लिए, उन्हें ख़ुद सेट करें: **घटनाएं → एआई → सेटिंग्स** और **अलर्ट → एआई → सेटिंग्स** पर **जाँच के लिए न्यूनतम गंभीरता**, कूलडाउन, समवर्तीता कैप और दैनिक फ़िक्स टास्क सीमाएँ, और हर रिपॉजिटरी के **सेटिंग्स** पृष्ठ पर **खुले फ़िक्स पुल रिक्वेस्ट की अधिकतम संख्या**। घटनाओं और अलर्ट के बाहर AI के काम की कोई सेटिंग नहीं है, इसलिए वह इन सीमाओं के बिना चलता है। **घटनाओं के लिए एआई टोकन की दैनिक सीमा** और **अलर्ट के लिए एआई टोकन की दैनिक सीमा** (0 अब भी उस लेन को रोकता है) या जाँच की समय सीमा के लिए कुछ नहीं बदलता: वे डिफ़ॉल्ट रूप से पहले से अनसेट थीं, जिसका मतलब है कोई सीमा नहीं।

घटनाओं और अलर्ट के साइड मेनू में AI पृष्ठ भी बदल गए। हर मेनू का **एआई** खंड, **एपिसोड** के ठीक बाद और खोलने तक मुड़ा हुआ, उस सिग्नल प्रकार के लिए OneUptime AI जो कुछ करता है वह सब रखता है: **इनसाइट्स** और **लॉग**, जो नए हैं, फिर **सेटिंग्स**, वह पृष्ठ जिसे पहले **जांच** कहा जाता था, और **स्वचालित सुधार नियम**, वह पृष्ठ जिसे पहले **सुधार** कहा जाता था। उनके पते `…/settings/ai` और `…/settings/auto-remediation-rules` से `…/ai/settings` और `…/ai/auto-remediation-rules` पर चले गए। पुराने पते नए पृष्ठ खोलते हैं, इसलिए बुकमार्क काम करते रहते हैं।

### AI रन अब सिर्फ़ एक समय सीमा तक सीमित हैं

OneUptime AI का एक रन पहले तय गिनतियों पर रुकता था, जैसे किसी जांच के लिए 100 मॉडल कॉल और 300 टूल कॉल, और किसी कोड टास्क के लिए 40 मॉडल कॉल और 100,000 आउटपुट टोकन। ये अब नहीं हैं: एक रन अब उतनी कॉल करता है जितनी उसके काम को चाहिए, अधिकतम 120 मिनट तक। जिस जांच की समय सीमा सेट नहीं है, और जिसकी पहले कोई सीमा नहीं थी, वह भी अब 120 मिनट पर रुकती है। लूप की पहचान अब भी उस जांच या जवाब को रोकती है जो गोल-गोल घूमता है, और आप कोई भी रन रोक सकते हैं।

किसी मौजूदा प्रोजेक्ट में, एक कठिन सवाल अब पहले से ज़्यादा कॉल ले सकता है, और इसलिए ज़्यादा टोकन और, OneUptime Cloud पर, ज़्यादा AI क्रेडिट; प्रोजेक्ट की दैनिक सीमाएं अब भी पूरे दिन की सीमा तय करती हैं। हर रन को इससे कम पर रोकने के लिए, **प्रोजेक्ट सेटिंग्स → एआई → AI सुविधाएं** पर, **और सेटिंग्स** के नीचे **प्रति रन मॉडल कॉल**, **प्रति रन टूल कॉल**, **प्रति रन टोकन** या **प्रति रन समय सीमा (मिनट)** सेट करें। जो रन इनमें से किसी तक पहुंचता है, वह जो मिला उसके साथ जवाब देता है और बताता है कि किस सीमा ने उसे रोका। कुछ भी माइग्रेट नहीं होता: पहले किसी प्रोजेक्ट में ये सेटिंग्स नहीं थीं।

इस रिलीज़ से पहले का Runner अब भी किसी कोड टास्क को 40 मॉडल कॉल और 100,000 आउटपुट टोकन पर रोकता है; इन्हें हटाने के लिए उसे अपग्रेड करें।

### AI Logs को दैनिक AI सीमाओं के लिए एक इंडेक्स मिलता है

किसी प्रोजेक्ट की दैनिक AI सीमाएँ (**प्रोजेक्ट सेटिंग्स → एआई → AI सुविधाएं → और सेटिंग्स**) और घटना और अलर्ट की दैनिक टोकन सीमाएँ हर AI कॉल से पहले उस दिन के AI Logs जोड़ती हैं। अब तक यह प्रोजेक्ट द्वारा कभी भी लिखे गए हर AI Log को पढ़ता था, और सेल्फ़-होस्टेड इंस्टॉल उन सभी को रखता है। अपग्रेड AI Logs (`LlmLog`) पर, प्रोजेक्ट और हर कॉल के समय पर, एक इंडेक्स जोड़ता है, ताकि हर जाँच केवल उस दिन के लॉग पढ़े। AI Logs पृष्ठ भी किसी प्रोजेक्ट के लॉग तेज़ी से सूचीबद्ध करता है।

कुछ करने की ज़रूरत नहीं: इंडेक्स अपग्रेड के दौरान ऑनलाइन बनाया जाता है (`CREATE INDEX CONCURRENTLY`), और इसके बनते समय AI कॉल काम करती रहती हैं। बड़ी AI Logs तालिका पर इसमें कुछ मिनट लगते हैं। बिल्ड किसी एक लंबे चलने वाले ट्रांज़ैक्शन, जैसे बैकअप, के पीछे अधिकतम दो मिनट इंतज़ार करता है, और अधिकतम पंद्रह मिनट चलता है। अगर यह पूरा नहीं हो पाता, तो अपग्रेड फिर भी पूरा होता है, सीमाएँ इंडेक्स के बिना काम करती रहती हैं, और लॉग यह बताता है और इसे कैसे बनाना है। इसे OneUptime डेटाबेस पर, किसी ट्रांज़ैक्शन के बाहर, किसी भी समय चलाएँ:

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT"
  ON "LlmLog" ("projectId", "createdAt");
```

अगर लॉग कहता है कि एक अधूरी (INVALID) कॉपी पीछे छूट गई, तो पहले उसे `DROP INDEX CONCURRENTLY IF EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT";` से हटाएँ। ऐसा तब होता है जब अपग्रेड के दौरान कोई बैकअप चलता है: बैकअप तालिका को अपने पूरा होने तक पकड़े रखता है। अपग्रेड से पहले इस तरह बनाया गया इंडेक्स जैसा है वैसा रखा जाता है।

`migrate.hook: true` वाले Helm पर, `helm upgrade` माइग्रेशन का इंतज़ार करता है, डिफ़ॉल्ट रूप से 5 मिनट तक। अगर आपकी AI Logs तालिका बहुत बड़ी है, तो यह अपग्रेड `--timeout 20m` के साथ चलाएँ।

### नई घटनाओं और अलर्ट को ठीक करने का अपना स्विच है

**घटनाएं → एआई → सेटिंग्स** और **अलर्ट → एआई → सेटिंग्स** में से हर एक में एक नया स्विच है, **नई घटनाओं को अपने आप ठीक करें** और **नए अलर्ट को अपने आप ठीक करें**। जब यह बंद होता है, उस प्रकार का कुछ भी नया ठीक नहीं किया जाता: न कोई Kubernetes क्लस्टर या होस्ट सुधार, न कोई स्वचालित सुधार नियम। यह बंद से शुरू होता है, नए प्रोजेक्ट के लिए भी, क्योंकि यह OneUptime AI को आपका इंफ्रास्ट्रक्चर बदलने देता है। **AI सक्षम करें** अब भी एक साथ पूरा AI बंद कर देता है।

अपग्रेड हर प्रोजेक्ट को वही ठीक करते रहने देता है जो वह पहले ठीक करता था:

- जिस प्रोजेक्ट में घटनाओं (या अलर्ट) के लिए कोई सक्षम स्वचालित सुधार नियम था, या उसके किसी Kubernetes क्लस्टर या होस्ट के लिए सुधार चालू थे, उसमें यह स्विच उनके लिए चालू होता है। बाकी हर जगह यह बंद होता है।
- नियम सेट होने पर, अब केवल वही घटनाएँ ठीक की जाती हैं जो किसी नियम से मेल खाती हैं। अब तक OneUptime AI उन क्लस्टर और होस्ट पर हर घटना ठीक करता था जिनसे वह जुड़ा था, नियम चाहे जो कहें, इसलिए सक्षम नियमों वाले और किसी क्लस्टर या होस्ट के लिए सुधार चालू वाले प्रोजेक्ट को एक और नियम मिलता है, **Fix every incident with OneUptime AI** (या **Fix every alert with OneUptime AI**), जो हर घटना से मेल खाता है और OneUptime AI को उसे ठीक करने देता है। केवल वही ठीक करने के लिए जिससे आपके दूसरे नियम मेल खाते हैं, इसे हटा दें।
- स्वचालित सुधार नियम अब तीन सवाल पूछता है: कौन-सी घटनाएँ (उसकी शर्तें), **किससे ठीक करें** (**OneUptime AI** या **रनबुक**) और **स्वीकृति** (**ठीक करने से पहले पूछें** या **बिना पूछे ठीक करें**)। बिना AI सेटिंग वाला मौजूदा नियम **रनबुक** नियम है और पहले की तरह अपनी रनबुक चलाता है; जिसने AI को कमांड बनाने या रनबुक चुनने दिया, वह ऐसा करता रहता है। उनकी दूसरी सेटिंग्स (कमांड अलाउलिस्ट, कमांड Runner, सत्यापन विंडो और ऑटो-रिज़ॉल्व) बनी रहती हैं, और API या Terraform के ज़रिए सेट की जाती हैं: डैशबोर्ड अब उन्हें नहीं दिखाता।
- नियम अपने अलग पृष्ठ से AI सेटिंग्स पृष्ठ पर **और सेटिंग्स** में चले गए, नए **जांच नियम** के बगल में, जो सीमित करते हैं कि किन घटनाओं (या अलर्ट) की जाँच हो; कोई न होने पर हर एक की जाँच होती है। `…/ai/auto-remediation-rules` और `…/settings/auto-remediation-rules` AI सेटिंग्स पृष्ठ खोलते हैं।

API क्लाइंट और Terraform कॉन्फ़िगरेशन प्रोजेक्ट के `enableAutomaticIncidentRemediation` और `enableAutomaticAlertRemediation` (Terraform में `enable_automatic_incident_remediation` और `enable_automatic_alert_remediation`) से सुधार चालू कर सकते हैं, और नियम के `remediationAction` में बता सकते हैं कि वह किससे ठीक करता है (`OneUptimeAI` या `Runbooks`)। इसके बिना, रनबुक के साथ और बिना AI सेटिंग के बनाया गया नियम **रनबुक** नियम है, जैसा वह पहले चलता।

### पुल-रिक्वेस्ट स्विच स्वचालित सुधार नियमों में चले गए हैं

**Open a fix pull request when an investigation finds a code change** और **Open a pull request that adds missing telemetry** अब **घटनाएं → एआई → सेटिंग्स** और **अलर्ट → एआई → सेटिंग्स** पर स्विच नहीं हैं। इसके बजाय हर स्वचालित सुधार नियम में ये हैं, **और फ़ील्ड** में **सुधार के पुल रिक्वेस्ट** और **टेलीमेट्री के पुल रिक्वेस्ट** के रूप में, नए नियम में दोनों चालू। पुल रिक्वेस्ट अब भी अपने आप केवल तभी खुलता है जब **नई घटनाओं को अपने आप ठीक करें** (या **नए अलर्ट को अपने आप ठीक करें**) चालू हो:

- कोई नियम न हो तो दोनों पुल रिक्वेस्ट खुलते हैं, किसी भी जुड़ी रिपॉज़िटरी में।
- नियमों के साथ पुल रिक्वेस्ट केवल उस घटना (या अलर्ट) के लिए खुलता है जो किसी नियम से मेल खाती है, जब मेल खाने वाले नियम में वह चालू हो, और केवल उन रिपॉज़िटरी में जिनका नाम मेल खाने वाले नियम **कोड रिपॉजिटरीज़** में देते हैं। जो नियम कोई नाम नहीं देता, वह सभी जुड़ी रिपॉज़िटरी की अनुमति देता है; जांच नियम भी इसी तरह उन रिपॉज़िटरी का नाम देते हैं जिन्हें OneUptime AI पढ़ सकता है।

हर प्रोजेक्ट अपनी पसंद रखता है:

- जिस प्रोजेक्ट में सुधार बंद है, या दोनों स्विच चालू हैं, वह अपने नियम जैसे हैं वैसे रखता है, और उनके स्विच चालू से शुरू होते हैं।
- जिस प्रोजेक्ट में सुधार चालू है और कोई स्विच बंद है, उसके उस प्रकार के हर नियम में वह स्विच बंद हो जाता है। उस प्रकार का कोई सक्षम नियम न हो तो उसे एक नियम मिलता है, **All incidents** (या **All alerts**): यह सबसे मेल खाता है, बिना पूछे वैसे ही ठीक करता है जैसे OneUptime AI बिना नियम के करता था, और दोनों स्विच वैसे ही रखता है जैसे प्रोजेक्ट में थे। वे पुल रिक्वेस्ट खोलने के लिए इसमें स्विच चालू करें, या इसे हटा दें।
- किसी जांच पर **Open Fix PR from this analysis** नहीं बदला है।

नियम का **Runner** आपके अपने Runner और **ग्लोबल Runner** दिखाता है। **AI agent on the cluster or host** अब इसमें नहीं है: प्रभावित क्लस्टर या होस्ट पर कमांड हमेशा उसके AI एजेंट के ज़रिए चलते हैं, नियम चाहे जो चुने। जिस नियम ने कुछ नहीं चुना था, वह **ग्लोबल Runner** दिखाता है और पहले की तरह ठीक करता है: OneUptime AI ग्लोबल Runner पर कोई Bash कमांड नहीं चलाता।

API क्लाइंट और Terraform कॉन्फ़िगरेशन में प्रोजेक्ट फ़ील्ड `enableAutomaticIncidentCodeFixes`, `enableIncidentInstrumentationFixTasks`, `enableAutomaticAlertCodeFixes` और `enableAlertInstrumentationFixTasks` (Terraform में `enable_automatic_incident_code_fixes` और बाकी) नहीं रहे: इन्हें अपने कॉन्फ़िगरेशन से हटा दें। स्वचालित सुधार नियम के `openCodeFixPullRequests` और `openTelemetryPullRequests` (`open_code_fix_pull_requests` और `open_telemetry_pull_requests`) तब तक `true` हैं जब तक आप उन्हें सेट न करें, और दोनों प्रकार के नियम अपनी रिपॉज़िटरी `codeRepositories` (`code_repositories`) में बताते हैं, जो खाली होने पर सभी जुड़ी रिपॉज़िटरी है।

### जांच नियम और स्वचालित सुधार नियम अब AI नियम हैं

**घटनाएं → एआई → सेटिंग्स** और **अलर्ट → एआई → सेटिंग्स** पर **और सेटिंग्स** के नीचे नियमों की दो तालिकाएं थीं: जांच नियम, जो सीमित करते थे कि OneUptime AI किन घटनाओं (या अलर्ट) की जांच करता है, और स्वचालित सुधार नियम, जो सीमित करते थे कि वह किन्हें ठीक करता है और कैसे। जांच के बिना कोई सुधार नहीं होता, इसलिए अब वे एक ही तालिका हैं, **AI नियम**: नियम की शर्तें एक बार लिखी जाती हैं, और नियम बताता है कि OneUptime AI उससे मेल खाने वाली चीज़ों की जांच कब करता है, और क्या और कैसे उन्हें ठीक करता है। देखें [किन घटनाओं की जांच और सुधार होता है](/docs/ai/ai-sre#किन-घटनाओं-की-जांच-और-सुधार-होता-है)।

अपग्रेड के बाद भी हर प्रोजेक्ट का AI घटनाओं और अलर्ट, दोनों के लिए वही करता रहता है जो वह करता था:

- एक जांच नियम और एक स्वचालित सुधार नियम, जो एक ही घटनाओं से मेल खाते हैं — वही शर्तें, दोनों सक्षम या दोनों अक्षम — और वही MCP सर्वर, कोड रिपॉजिटरी और LLM प्रदाता अनुमत करते हैं, एक नियम बन जाते हैं: स्वचालित सुधार नियम, जो अब जांच नियम के इंतज़ार के बाद जांच भी करता है। उसका नाम, सुधार, रनबुक, Runner और पुल-रिक्वेस्ट स्विच वैसे ही रहते हैं।
- हर दूसरा जांच नियम एक ऐसा AI नियम बन जाता है जो जांच करता है और सुधार नहीं करता, अपने नाम, शर्तों, इंतज़ार, MCP सर्वर, कोड रिपॉजिटरी और LLM प्रदाता के साथ।
- हर दूसरा स्वचालित सुधार नियम पहले की तरह सुधार करता है। जहां कोई सक्षम जांच नियम तय करता था कि किसकी जांच हो, वहां वह जांच नहीं करता — उसका **जांच और सुधार** कॉलम **जांच नहीं करता** दिखाता है — इसलिए जिनकी जांच होती है वे नहीं बदलते। जहां ऐसा कोई नियम नहीं था, वहां वह जांच भी करता है, जब तक कि वह कोई LLM प्रदाता न चुने; और अगर कोई सक्षम नियम अब जांच करता है, तो प्रोजेक्ट को **Investigate every incident** (या **Investigate every alert**) भी मिलता है, जो हर एक की जांच करता है और कुछ ठीक नहीं करता, ताकि हर घटना की जांच होती रहे — जब तक कि जांच करने वाला कोई नियम पहले से हर एक से मेल न खाता हो।
- जहां कोई सक्षम जांच नियम तय करता था कि किसकी जांच हो और कोई सक्षम स्वचालित सुधार नियम तय नहीं करता था कि क्या ठीक हो, वहां सुधार चालू रहते हर घटना ठीक की जाती थी। सुधार चालू वाले प्रोजेक्ट को **Fix every incident** (या **Fix every alert**) मिलता है, जो हर एक को वैसे ही ठीक करता है जैसे OneUptime AI बिना नियम के करता था, और जांच नहीं करता; सुधार बंद वाले प्रोजेक्ट को सुधार करने वाला कोई नियम नहीं मिलता। अगर आप बाद में वहां सुधार चालू करते हैं, तो पहले सुधार करने वाला एक नियम जोड़ें: नियम होने पर OneUptime AI केवल वही ठीक करता है जो सुधार करने वाले किसी नियम से मेल खाता है।

API क्लाइंट और Terraform कॉन्फ़िगरेशन: AI नियम `/api/auto-remediation-rule` पर एक `AutoRemediationRule` है, उसी रूट, अनुमतियों और ID के साथ जो स्वचालित सुधार नियमों के थे। `investigates` और `fixes` बताते हैं कि यह क्या करता है (आप सेट न करें तो `false` और `true`, इसलिए पहले लिखा गया क्लाइंट अब भी केवल सुधार करने वाले नियम बनाता है), और `onlyIfOpenAfterMinutes` इसका इंतज़ार है। Terraform में यह `oneuptime_ai_rule` है; `oneuptime_auto_remediation_rule` अब भी काम करता है, पर अप्रचलित है, और एक `moved` ब्लॉक नियम को बदले बिना उसे स्थानांतरित कर देता है। जांच नियमों का रूट, `/api/ai-investigation-rule`, `410 Gone` लौटाता है और बताता है कि इसकी जगह क्या उपयोग करें, और `oneuptime_investigation_rule` अब नहीं है: ऐसे नियम को `investigates` को `true` और `fixes` को `false` पर सेट करके एक `oneuptime_ai_rule` के रूप में लिखें।

नियमों की अनुमतियां स्वचालित सुधार नियमों की ही अनुमतियां हैं, जिनके नाम बदलकर **Create AI Rule**, **Edit AI Rule**, **Delete AI Rule** और **Read AI Rule** हो गए हैं। जिस कस्टम भूमिका के पास ये हैं, वह अब केवल जांच करने वाले नियम भी प्रबंधित कर सकती है, जिसके लिए पहले प्रोजेक्ट स्वामी या प्रोजेक्ट एडमिन की ज़रूरत थी।

### संस्करण और लाइसेंस सत्यापित करें

- **एडमिन डैशबोर्ड के हेडर में संस्करण लेबल** चल रहे संस्करण का नाम बताता है, और Enterprise Edition पर उसके साथ लाइसेंस की स्थिति भी।
- **Compose:** `docker compose images` उन टैग को सूचीबद्ध करता है जो आप चला रहे हैं — Enterprise Edition पर हर OneUptime इमेज पर `enterprise-` प्रीफ़िक्स होता है।
- **Helm:** `kubectl get pods -n <namespace> -o jsonpath='{..image}'` उन इमेज को प्रिंट करता है जिन्हें पॉड चलाते हैं; वही प्रीफ़िक्स नियम लागू होता है।
- SCIM एंडपॉइंट दोनों स्थितियों में अंतर बताते हैं: `404` का मतलब है कि इस इमेज में `ee/` नहीं है (Community Edition), जबकि `402` या `403` का मतलब है कि Enterprise Edition ऐसे लाइसेंस के साथ चल रहा है जिस पर ध्यान देने की ज़रूरत है।

### 13 पर वापस जाना

- दोनों संस्करण और दोनों रिलीज़ एक ही डेटा पढ़ते हैं, और एकमात्र स्कीमा बदलाव एक nullable कॉलम है जिसे 13 अनदेखा करता है, इसलिए इमेज को वापस ले जाने के लिए किसी डेटाबेस काम की ज़रूरत नहीं।
- **Docker Compose:** जो 13 रिलीज़ आप चलाते थे उसे चेक आउट करें (`git checkout 13.0.8`), `APP_TAG` को उस पर सेट करें (`13.0.8`, या `enterprise-13.0.8`), और `npm run pull` और `npm start` चलाएँ: `npm run rollback` केवल 14.0.94 तक ही वापस जाता है। 13 पर एंटरप्राइज़ सुविधाएँ `IS_ENTERPRISE_EDITION=true` चालू करता है, इसलिए अगर आपके पास यह था तो इसे वापस रखें।
- **Helm:** `helm rollback my-oneuptime`, या `image.tag` को `13.0.8` पर पिन करें।
- 14 चलाने से आपका एंटरप्राइज़ कॉन्फ़िगरेशन नहीं छुआ जाता, इसलिए रोलबैक उसे वैसा ही पाता है जैसा वह था।

> [!TIP]
> Enterprise Edition पर, ट्रायल के अंत के बजाय अपग्रेड के दिन ही लाइसेंस सक्रिय करें। सक्रियण ही SCIM प्रोविजनिंग और ऑडिट लॉगिंग को चालू रखता है, और ट्रायल इस अपग्रेड से गिना जाता है, आपकी मूल इंस्टॉल तिथि से नहीं।

## OneUptime 12 → 13 से अपग्रेड करना

OneUptime 13 बंडल किए गए कैश और क्यू इंजन के रूप में Redis की जगह [Valkey](https://valkey.io) का उपयोग करता है। Redis 7.4 ने BSD लाइसेंस छोड़ दिया और Redis के ज़्यादातर मूल योगदानकर्ता Valkey पर चले गए, जो Redis 7.2 का एक फ़ोर्क है और वही वायर प्रोटोकॉल बोलता है। सॉकेट के ऊपर कुछ नहीं बदला — और अगर आप चाहें, तो अब भी OneUptime को असली Redis पर, या किसी मैनेज्ड Redis-संगत सेवा पर, इंगित कर सकते हैं।

आप जो कुछ कॉन्फ़िगर करते हैं, उसका नाम अब इसी के नाम पर है: सेटिंग्स `VALKEY_*` हैं, Helm मान `valkey:` / `externalValkey:` हैं, और Kubernetes ऑब्जेक्ट `<release>-valkey*` हैं। **हर पुराना नाम अब भी काम करता है**, इसलिए बिना छुई `config.env` या `values.yaml` अपग्रेड हो जाती है और चलती रहती है। ऐसा कोई कॉन्फ़िगरेशन नहीं है जिसे आपको संपादित करना ज़रूरी हो, और माइग्रेट करने के लिए कोई डेटा नहीं — कैश सच्चाई का स्रोत नहीं है, और Postgres और ClickHouse को छुआ नहीं जाता।

आपको क्या करना है, यह इस पर निर्भर करता है कि आपने कैसे डिप्लॉय किया:

- **Docker Compose:** हमेशा की तरह अपग्रेड करें, एक ज़रूरी फ़्लैग के साथ — [Docker Compose अपग्रेड](#docker-compose-अपग्रेड) देखें।
- **Helm:** values में कोई बदलाव नहीं, लेकिन कैश पॉड फिर से बनाया जाता है और ख़ाली वापस आता है — [Helm अपग्रेड](#helm-अपग्रेड) देखें।
- **आप OneUptime को ऐसे कैश पर इंगित करते हैं जिसे आप ख़ुद चलाते हैं** (मैनेज्ड Redis, ElastiCache, Memorystore, आपका अपना Valkey): [अगर आप अपना कैश चलाते हैं](#अगर-आप-अपना-कैश-चलाते-हैं) पढ़ें। यही एक सेटअप है जो चुपचाप आपके सर्वर तक पहुँचना बंद कर सकता है।
- **आपके पास Kubernetes ऑब्जेक्ट नामों पर आधारित डैशबोर्ड, अलर्ट, नेटवर्क नीतियाँ या स्क्रिप्ट हैं:** वे नाम बदलते हैं — [Helm अपग्रेड](#helm-अपग्रेड) देखें।

### क्या बदला, और क्या नहीं

| | 12 तक | 13 से |
| --- | --- | --- |
| इंजन | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| सेटिंग्स | `REDIS_*` | `VALKEY_*` — `REDIS_*` अब भी पढ़ा जाता है |
| Compose सेवा | `redis` | `valkey` — अब भी होस्टनेम `redis` पर जवाब देती है |
| Helm मान | `redis:`, `externalRedis:` | `valkey:`, `externalValkey:` — पुरानी कुंजियाँ अब भी लागू होती हैं |
| Kubernetes ऑब्जेक्ट | `<release>-redis`, `<release>-redis-master` | `<release>-valkey`, `<release>-valkey-master` |
| जनरेट किया गया Secret | `<release>-redis` में `redis-password` | `<release>-valkey` में `valkey-password` |
| बाहरी कैश Secret | `<release>-external-redis` | `<release>-external-valkey` |

नाम बदली गई दस सेटिंग्स हैं `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_DB`, `VALKEY_USERNAME`, `VALKEY_PASSWORD`, `VALKEY_IP_FAMILY`, `VALKEY_TLS_CA`, `VALKEY_TLS_CERT`, `VALKEY_TLS_KEY` और `VALKEY_TLS_SENTINEL_MODE`। जहाँ कोई सेटिंग दोनों वर्तनियों में मौजूद है, वहाँ ऐप `VALKEY_*` वाली को प्राथमिकता देता है। Helm चार्ट टकराव को उलटी तरह सुलझाता है: पुरानी `redis:` कुंजी नए डिफ़ॉल्ट पर भारी पड़ती है, इसलिए जिस values फ़ाइल को आपने कभी नहीं छुआ वह ठीक पहले जैसा व्यवहार करती रहती है।

**कैश एक बार रीस्टार्ट होता है**, दोनों डिप्लॉयमेंट तरीकों पर, क्योंकि कंटेनर बदल दिया जाता है, और यह खाली वापस आता है: पुराने कैश में जो कुछ था, उसमें से कुछ भी आगे नहीं ले जाया जाता। कैश किए गए मान चले जाते हैं, और BullMQ जॉब जो इंतज़ार कर रहे थे, विलंबित थे या बैकऑफ़ में थे, खो जाते हैं। दोहराए जाने वाले और cron जॉब फिर से जुड़ने पर ख़ुद को फिर से पंजीकृत कर लेते हैं। अगर रास्ते में चल रही टेलीमेट्री या वर्कफ़्लो रीट्राई आपके लिए मायने रखते हैं, तो शांत समय में अपग्रेड करें।

### Docker Compose अपग्रेड

सामान्य अपडेट ही काफ़ी है:

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **अगर आप compose हाथ से चलाते हैं, तो `--remove-orphans` का उपयोग करें।** `npm run update` और `npm run start` इसे पहले से पास करते हैं, और यही पुराने `redis` कंटेनर को हटाता है। उस कंटेनर को चलता छोड़ दें तो दो कंटेनर होस्टनेम `redis` पर जवाब देते हैं — कनेक्शन बेतरतीब ढंग से पुराने वाले पर पहुँचते हैं।
- **आपकी `config.env` फिर से नहीं लिखी जाती।** `npm run update` सामान्य रूप से हर वह सेटिंग जोड़ता है जो उसे `config.example.env` में मिलती है और आपकी फ़ाइल में नहीं है, लेकिन यह इन दस को नाम बदलने के रूप में पहचानता है और आपके मान — आपके `REDIS_PASSWORD` सहित — ठीक वहीं छोड़ देता है जहाँ वे हैं। यह बताता है कि उसने कौन-सी रखीं।
- अपनी कुंजियों का नाम बदलकर `VALKEY_*` करना वैकल्पिक है और बाद में करना सुरक्षित है। हर सेटिंग के लिए केवल एक वर्तनी सेट करें।
- **अगर आप `docker-compose.override.yml` में कैश वेरिएबल सेट करते हैं, तो उनका नाम बदलकर `VALKEY_*` करें।** बेस फ़ाइल अब आपके `REDIS_HOST` से `VALKEY_HOST` सेट करती है, और ऐप पहले `VALKEY_HOST` पढ़ता है, इसलिए केवल `REDIS_HOST` सेट करने वाला ओवरराइड अब प्राथमिकता नहीं पाता।

### Helm अपग्रेड

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **values में कोई बदलाव ज़रूरी नहीं है।** `redis:` और `externalRedis:` अब भी काम करते हैं — उनके अंतर्गत आप जो कुछ सेट करते हैं वह नए `valkey:` / `externalValkey:` डिफ़ॉल्ट के ऊपर रखा जाता है — और `helm upgrade` एक `DEPRECATED VALUES` सूचना प्रिंट करता है जिसमें उसे मिली पुरानी कुंजियाँ सूचीबद्ध होती हैं। सुविधा होने पर उनका नाम बदलें।
- **कुछ भी रोटेट नहीं होता।** चार्ट आपके मौजूदा `<release>-redis` Secret से पासवर्ड पढ़ता है और नया बनाने के बजाय उसे `<release>-valkey` में ले जाता है।
- **दोनों पुराने Secret रखे जाते हैं।** `<release>-redis` और, अगर आप अपना कैश लाते हैं, `<release>-external-redis` पर `helm.sh/resource-policy: keep` एनोटेशन है, इसलिए वे अब अनुपयोगी प्रतियाँ रखे हुए पीछे रह जाते हैं। अपग्रेड स्थिर होने के बाद उन्हें हटाएँ — लेकिन पहले [रोलबैक](#12-पर-वापस-जाना) पढ़ें।
- **ऑब्जेक्ट के नाम बदलते हैं।** `<release>-redis` या `<release>-redis-master` पर आधारित हर चीज़ अपडेट करें: Grafana डैशबोर्ड, अलर्ट नियम, NetworkPolicy, ServiceMonitor, बैकअप जॉब।
- Service अपने पुराने नाम, `<release>-redis-master`, के तहत भी प्रकाशित होती है, ताकि जो पॉड अभी रोल नहीं हुए वे रोलआउट की पूरी अवधि में कुछ भी रिज़ॉल्व न करने के बजाय अपने आप फिर से जुड़ जाएँ। हर वर्कलोड के रोल हो जाने पर इसे हटाने के लिए `valkey.legacyServiceAlias: false` सेट करें।
- **अगर आपके पास `persistence.enabled: true` था**, तो नया StatefulSet एक नया `data-<release>-valkey-0` वॉल्यूम क्लेम करता है। पुराने `data-<release>-redis-0` में कभी कुछ नहीं था, इसलिए उसका भुगतान रोकने के लिए उसे हटा दें।

### अगर आप अपना कैश चलाते हैं

OneUptime को ऐसे कैश पर इंगित करना जिसे वह नहीं चलाता, अब भी पूरी तरह समर्थित है, और दूसरी ओर का सर्वर Valkey, Redis, या कोई मैनेज्ड Redis-संगत सेवा हो सकता है। जो बदलता है वह इसे कॉन्फ़िगर करने वाले ब्लॉक का नाम है।

- अपनी values फ़ाइल में `externalRedis:` का नाम बदलकर `externalValkey:` करें। वैकल्पिक — पुरानी कुंजी अब भी लागू होती है — लेकिन चार्ट अब इसी का दस्तावेज़ देता है।
- चार्ट Secret को नए नाम, `<release>-external-valkey`, के तहत फिर से रेंडर करता है। पुराना `<release>-external-redis` रखा जाता है और अब अपडेट नहीं होता, इसलिए अगर आपका कोई अपना मैनिफ़ेस्ट नाम से उसका संदर्भ देता है, तो उसे नए की ओर इंगित करें।
- **`extraEnv` ओवरराइड कैश तक पहुँचना बंद कर देते हैं — यह चुपचाप विफल होता है।** अगर आप `externalValkey:` ब्लॉक के बजाय `extraEnv: [{name: REDIS_HOST, ...}]` से किसी मैनेज्ड कैश पर इंगित करते हैं, तो आपकी प्रविष्टि अब भी `REDIS_HOST` स्लॉट जीतती है, लेकिन ऐप अब पहले `VALKEY_HOST` पढ़ता है — और चार्ट उसे अपने इन-क्लस्टर कैश पर सेट करता है। आपका ओवरराइड पॉड स्पेक में मौजूद है और अनदेखा किया जाता है। उन प्रविष्टियों का नाम बदलकर `VALKEY_*` करें, या सेटिंग्स को `externalValkey:` में ले जाएँ, जो समर्थित तरीका है। `helm upgrade` चार्ट-व्यापी `extraEnv` प्रविष्टियों के बारे में चेतावनी देता है; यह प्रति-सेवा `<service>.extraEnv` सूचियाँ नहीं देख सकता, इसलिए उन्हें ख़ुद जाँचें। Compose में इसका समकक्ष ऐसी ओवरराइड फ़ाइल है जो केवल `REDIS_HOST` सेट करती है।

### अपग्रेड सत्यापित करें

- **एडमिन डैशबोर्ड → OneUptime स्वास्थ्य → Valkey** पर Connected दिखना चाहिए, मेमोरी के आँकड़े के साथ। यह वही पहुँच-जाँच है जिसका उपयोग स्वास्थ्य चेतावनी ईमेल करते हैं।
- **Compose:** `docker compose ps` एक `valkey` सेवा सूचीबद्ध करता है और कोई `redis` कंटेनर नहीं।
- **Helm:** `kubectl get pods,svc -n <namespace>` `<release>-valkey-0` को Running और `<release>-valkey-master` Service दिखाता है। अपग्रेड द्वारा प्रिंट की गई डिप्रिकेशन सूचनाएँ फिर से देखने के लिए `helm get notes my-oneuptime` चलाएँ।
- गहराई से देखने के लिए, `HelmChart/Public/diagnose.sh` कैश मेमोरी, इविक्शन और कनेक्टिविटी की रिपोर्ट देता है, और पुराने और नए दोनों ऑब्जेक्ट नाम समझता है।

### 12 पर वापस जाना

- **Helm:** `helm rollback` काम करता है, क्योंकि 12 का चार्ट अपने बनाए `<release>-redis` Secret को अब भी अपनी जगह पाता है और उसका पासवर्ड फिर से उपयोग करता है। इसीलिए पुराने Secret रखे जाते हैं — जब तक आपको भरोसा न हो कि आप 13 पर ही रहेंगे, उन्हें न हटाएँ।
- **Docker Compose:** जब तक आपको भरोसा न हो, `config.env` में `REDIS_*` वर्तनी रखें। OneUptime 12 केवल `REDIS_*` पढ़ता है, इसलिए ऐसी `config.env` के साथ वापस जाना जिसकी कुंजियों का आपने नाम बदल दिया, कैश को बिना कॉन्फ़िगर किए पासवर्ड के छोड़ देता है, और वह compose नेटवर्क पर पूरी तरह खुला शुरू होता है जबकि ऐप प्रमाणित नहीं कर पाता। दोनों वर्तनियाँ, एक जैसे मानों के साथ, रखना भी काम करता है।
- वापस जाना कैश को फिर से रीस्टार्ट करता है, उसी कोल्ड-स्टार्ट लागत के साथ।

### वे नाम जो जानबूझकर Redis रहे

ये भूलें नहीं हैं, और इनमें से किसी के लिए कुछ करने की ज़रूरत नहीं है:

- **API अपना आकार बनाए रखती है।** इंस्टेंस स्वास्थ्य पेलोड में `components.redis` और `summary.redis`, `/api/admin/health/redis` रूट, और एडमिन Query Console में `redis` इंजन मान वायर कुंजियाँ हैं, प्रदर्शन टेक्स्ट नहीं। आपने इनके विरुद्ध जो कुछ भी स्क्रिप्ट किया है वह काम करता रहता है।
- **Redis-प्रोटोकॉल शब्दावली:** `redis-cli`, `INFO` में `redis_version` फ़ील्ड, और संग्रहीत मेमोरी-बेसलाइन कुंजी जिससे स्वास्थ्य सूचनाएँ तुलना करती हैं। उस कुंजी का नाम बदलने से हर इंस्टेंस का इतिहास खो जाता।
- **डिफ़ॉल्ट होस्टनेम अब भी `redis` है**, हाथ से लिखे मैनिफ़ेस्ट और सादे `docker run` सेटअप के लिए। इसका उपयोग केवल तब होता है जब न `VALKEY_HOST` सेट हो और न `REDIS_HOST`, जो हमारे अपने Compose या Helm में कभी नहीं होता।
- आंतरिक क्लास नाम और Postgres कॉलम नाम, जिन्हें कोई पाठक नहीं देखता और जिनका नाम बदलने के लिए एक माइग्रेशन चाहिए होता।

## OneUptime 11 → 12 से अपग्रेड करना

OneUptime 12 दो घटकों को एक में मिलाता है। **Runbook Agent** (वह कंटेनर जिसे आपने रनबुक कदम चलाने के लिए अपने होस्ट पर इंस्टॉल किया था) और **AI Agent** (वह सेवा जो AI कोड सुधारों पर काम करती थी) अब एक ही घटक हैं: **OneUptime Runner**, जो `oneuptime/runner` Docker इमेज के रूप में आता है। पुरानी `oneuptime/runbook-agent` और `oneuptime/ai-agent` इमेज अब न बनाई जाती हैं न प्रकाशित की जाती हैं — मौजूदा टैग पुल किए जा सकते हैं, लेकिन उन्हें कभी कोई और अपडेट नहीं मिलेगा।

Runner एक इंस्टॉल किया गया कंटेनर है जिसमें कई **क्षमताएँ** हो सकती हैं, जिन्हें डैशबोर्ड में हर Runner के लिए चालू-बंद किया जाता है: **Runbook चलाता है** (डिफ़ॉल्ट रूप से चालू), **Runs AI Code Fixes** (डिफ़ॉल्ट रूप से बंद), और **AI उपचार कमांड चलाता है** (डिफ़ॉल्ट रूप से बंद)। क्षमता के बदलाव Runner की अगली हार्टबीट पर अपनाए जाते हैं — रीस्टार्ट की ज़रूरत नहीं। यह घटक रोज़ाना कैसे काम करता है, इसके लिए [Runner](/docs/runbooks/agents) देखें।

आपको क्या करना है, यह इस पर निर्भर करता है कि आपने कैसे डिप्लॉय किया:

- **सभी:** [अपने आप क्या होता है](#अपने-आप-क्या-होता-है) और [डैशबोर्ड पृष्ठ स्थानांतरित हुए](#डैशबोर्ड-पृष्ठ-स्थानांतरित-हुए) पढ़ें।
- **आपने अपने होस्ट पर Runbook Agent इंस्टॉल किए:** उन्हें नई इमेज पर फिर से डिप्लॉय करें — [अपने Runbook Agent फिर से डिप्लॉय करें](#अपने-runbook-agent-फिर-से-डिप्लॉय-करें) देखें।
- **Docker Compose:** एनवायरनमेंट वेरिएबल के नाम बदलाव और साथ में **एक सुरक्षा से जुड़ा कदम** — [Docker Compose डिप्लॉयमेंट](#docker-compose-डिप्लॉयमेंट) देखें।
- **Helm:** values फ़ाइल में एक नाम बदलाव जो छोड़ने पर सत्यापन में विफल होता है — [Helm डिप्लॉयमेंट](#helm-डिप्लॉयमेंट) देखें।
- **जिन API कुंजियों को एजेंट अनुमतियाँ सीधे दी गई थीं:** उन्हें फिर से दें — [अनुमतियाँ: टीमें माइग्रेट होती हैं, API कुंजियाँ नहीं](#अनुमतियाँ-टीमें-माइग्रेट-होती-हैं-api-कुंजियाँ-नहीं) देखें।

### अपने आप क्या होता है

डेटाबेस पर कोई हाथ का काम नहीं। पहली बार बूट होने पर, v12 एक माइग्रेशन चलाता है जो:

- Postgres तालिकाओं और कॉलम का नाम बदलता है (`RunbookAgent` → `Runner`, `RunbookAgentJob` → `RunnerJob`, और साथ में स्वामी, लेबल और जॉइन तालिकाएँ भी)। Runner की ID, कुंजियाँ और जॉब इतिहास नहीं छुए जाते — यह नाम बदलना है, फिर से पंजीकरण नहीं।
- हर **टीम** अनुमति अनुदान को पुराने `…RunbookAgent…` अनुमति नामों से नए `…Runner…` नामों पर माइग्रेट करता है, ताकि टीम भूमिकाएँ फिर से असाइन किए बिना काम करती रहें। (सीधे API कुंजी अनुदान अपवाद हैं — नीचे देखें।)

API भी संगत रहती है:

- `/api/runbook-agent`, `/api/runbook-agent-job`, `/api/runbook-agent-owner-team` और `/api/runbook-agent-owner-user` के अनुरोध सर्वर-साइड पर उनके `/runner…` समकक्षों में फिर से लिखे जाते हैं, इसलिए मौजूदा स्क्रिप्ट काम करती रहती हैं।
- एजेंट की ओर का इनजेस्ट पथ `/runbook-agent-ingest` नए `/runner-ingest` के साथ अब भी दिया जाता है, इसलिए **जिन Runbook Agent कंटेनर को आपने अभी तक फिर से डिप्लॉय नहीं किया, वे v12 सर्वर पर हार्टबीट भेजते और Bash और JavaScript कदम चलाते रहते हैं**। हर एक सर्वर पर एक डिप्रिकेशन चेतावनी लॉग करता है जिसमें उस एजेंट का नाम होता है जिसे फिर से डिप्लॉय करना चाहिए।

### अपने Runbook Agent फिर से डिप्लॉय करें

आपके मौजूदा एजेंट Bash और JavaScript कदम बिना बदलाव के चलाते रहते हैं, इसलिए यह अपग्रेड को नहीं रोकता — लेकिन इसे जल्द ही करें:

- **SSH और Kubernetes कदम (v12 में नए) पुराने एजेंट पर विफल होते हैं।** सर्वर पुराने एजेंट को उन्हें लेने से नहीं रोकता: `runbook-agent` इमेज पर अब भी चल रहा एजेंट SSH या Kubernetes जॉब लेगा और `Unsupported step type` के साथ उसे विफल कर देगा — आमतौर पर किसी घटना के बीच, जब रनबुक चलती है। एजेंट को लक्षित करने वाले SSH या Kubernetes कदम लिखने से **पहले** उसे फिर से डिप्लॉय करें।
- पुरानी इमेज को किसी भी तरह का कोई और अपडेट नहीं मिलता।

फिर से डिप्लॉय करने का मतलब है नई इमेज और वेरिएबल नामों के साथ इंस्टॉल कमांड फिर से चलाना। एजेंट की ID और कुंजी **अपरिवर्तित** रहती हैं (वही डेटाबेस पंक्ति) — नाम बदलें, मान रखें:

```bash
docker rm -f oneuptime-runbook-agent

docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<agent-id> \
  -e ONEUPTIME_RUNNER_KEY=<agent-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:release
```

(या **रनबुक → Runbook एजेंट** में Runner खोलें और पहले से भरी कमांड के लिए **सेटअप निर्देश दिखाएं** का उपयोग करें।)

अगर आपने एनवायरनमेंट वेरिएबल से एजेंट को ट्यून किया था, तो उनका नाम बदलें — नई इमेज पुराने नामों को **चुपचाप अनदेखा** करती है:

| पुराना (Runbook Agent) | नया (Runner) |
| --- | --- |
| `RUNBOOK_AGENT_ID` | `ONEUPTIME_RUNNER_ID` |
| `RUNBOOK_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `RUNBOOK_AGENT_POLL_INTERVAL_MS` | `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` |
| `RUNBOOK_AGENT_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_JOB_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_CONCURRENCY` | `ONEUPTIME_RUNNER_CONCURRENCY` |

### अगर आप स्टैंडअलोन AI Agent चलाते थे

**सेटिंग्स → एआई → AI एजेंट** पृष्ठ हटा दिया गया है और `oneuptime/ai-agent` इमेज अब नहीं बनाई जाती। अगर आपने ख़ुद AI Agent कंटेनर इंस्टॉल किया था, तो उसे Runner से बदलें:

:::steps
1. **रनबुक → Runbook एजेंट** के अंतर्गत एक Runner बनाएँ और उसे **सेटअप निर्देश दिखाएं** से मिली कमांड से इंस्टॉल करें।
2. उस पर **Runs AI Code Fixes** चालू करें। बदलाव अगली हार्टबीट पर अपनाया जाता है।
:::

पुराने AI Agent क्रेडेंशियल अब भी एक लेगेसी फ़ॉलबैक के ज़रिए नई `oneuptime/runner` इमेज को बूट करते हैं (केवल कोड सुधार, एक लॉग की गई चेतावनी के साथ जो आपसे असली Runner बनाने को कहती है) — इसे माइग्रेशन के दौरान एक पुल समझें, मंज़िल नहीं।

### Docker Compose डिप्लॉयमेंट

compose सेवा `ai-agent` अब `runner` है। अगर आप सामान्य `npm run update` प्रवाह से अपग्रेड करते हैं, तो नए वेरिएबल आपकी `config.env` में अपने आप जुड़ जाते हैं और स्टैक बूट हो जाता है — लेकिन नीचे कुंजी वाली चेतावनी पढ़ें। अगर आप `config.env` या ओवरराइड हाथ से सँभालते हैं, तो नाम बदलाव ये हैं:

| पुराना | नया |
| --- | --- |
| `AI_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `AI_AGENT_ONEUPTIME_URL` | `ONEUPTIME_RUNNER_ONEUPTIME_URL` |
| `AI_AGENT_PORT` | `ONEUPTIME_RUNNER_PORT` |
| `DISABLE_TELEMETRY_FOR_AI_AGENT` | `DISABLE_TELEMETRY_FOR_RUNNER` |
| `ENABLE_PROFILING_FOR_AI_AGENT` | `ENABLE_PROFILING_FOR_RUNNER` |

पुरानी `AI_AGENT_*` पंक्तियाँ `config.env` में रह सकती हैं; अब उन्हें कुछ नहीं पढ़ता।

**ज़रूरी — `ONEUPTIME_RUNNER_KEY` को किसी यादृच्छिक मान पर सेट करें।** टेम्पलेट मर्ज इसे शाब्दिक प्लेसहोल्डर `please-change-this-to-random-value` के साथ जोड़ता है; आपका पुराना `AI_AGENT_KEY` मान आगे **नहीं** ले जाया जाता। यह कुंजी इंस्टेंस-व्यापी Runner को पंजीकृत करती है और AI कोड-सुधार प्रोटोकॉल को प्रमाणित करती है — रिपॉजिटरी एक्सेस टोकन जारी करने सहित — इसलिए सार्वजनिक रूप से ज्ञात प्लेसहोल्डर को वहीं छोड़ देना एक सुरक्षा छेद है। v12 शुरू करने से पहले, इसे एक लंबे यादृच्छिक मान पर सेट करें (अपने पुराने `AI_AGENT_KEY` मान को फिर से उपयोग करना ठीक है)।

**अनाथ `ai-agent` कंटेनर हटाएँ।** `npm start` compose को `--remove-orphans` के साथ चलाता है और इसे साफ़ कर देता है। अगर आप `docker compose up -d` हाथ से चलाते हैं, तो `--remove-orphans` जोड़ें (या पुराने कंटेनर पर `docker rm -f` चलाएँ) — नहीं तो पुराना AI Agent चलता रहता है और नए Runner के साथ कोड-सुधार का काम लेता रहता है।

### Helm डिप्लॉयमेंट

- अपने values ओवरराइड में `aiAgent:` ब्लॉक का नाम बदलकर `runner:` करें। सभी उप-कुंजियाँ (`enabled`, `replicaCount`, `resources`, `keda`, इत्यादि) अपरिवर्तित हैं। यह एक कठोर ब्रेक है: चार्ट स्कीमा अज्ञात कुंजियों को अस्वीकार करता है, इसलिए जब तक `aiAgent:` ब्लॉक बचा रहता है, `helm upgrade` **सत्यापन में विफल होता है**।
- वर्कलोड के नाम `<release>-ai-agent` से `<release>-runner` में बदलते हैं — पुराने नामों पर आधारित हर चीज़ अपडेट करें (डैशबोर्ड, अलर्ट, नेटवर्क नीतियाँ)।
- रिलीज़ सीक्रेट कुंजी `ai-agent-key` से `runner-key` में बदलती है। अपग्रेड पर एक नई कुंजी जनरेट होती है और इन-क्लस्टर Runner अपने आप फिर से पंजीकृत हो जाता है, इसलिए करने को कुछ नहीं है जब तक कि कोई बाहरी चीज़ पुराने सीक्रेट मान का संदर्भ न देती हो।
- जानबूझकर अपरिवर्तित: KEDA स्केलिंग मेट्रिक का नाम अब भी `oneuptime_ai_agent_queue_size` है — कस्टम स्केलर में इसका नाम न बदलें।

### अनुमतियाँ: टीमें माइग्रेट होती हैं, API कुंजियाँ नहीं

बारह अनुमतियों के नाम बदले गए (`CreateRunbookAgent` → `CreateRunner`, `EditRunbookAgent` → `EditRunner`, `DeleteRunbookAgent` → `DeleteRunner`, `ReadRunbookAgent` → `ReadRunner`, और `…RunbookAgentOwnerTeam` → `…RunnerOwnerTeam` और `…RunbookAgentOwnerUser` → `…RunnerOwnerUser` के लिए वही चार क्रियाएँ)। **टीमों** के ज़रिए रखे गए अनुदान अपने आप माइग्रेट होते हैं। **सीधे किसी API कुंजी से जुड़े** अनुदान नहीं होते — इन बारह में से कोई अनुमति रखने वाली कुंजी अपग्रेड के बाद वह एक्सेस खो देती है। डैशबोर्ड में उन कुंजियों पर नई `…Runner…` अनुमतियाँ फिर से दें। `RunbookSecret`, `RunbookCredential` और `RunbookExecution` अनुमति परिवारों ने अपने नाम बनाए रखे।

अलग से, v12 एक छेद बंद करता है: रनबुक निष्पादन शुरू करने के लिए अब `ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `CreateRunbookExecution`, `RunbookAdmin` या `RunbookMember` वाला प्रमाणित कॉलर चाहिए — किसी को आगे बढ़ाने या रद्द करने के लिए `EditRunbookExecution` भी स्वीकार किया जाता है। बिना प्रमाणीकरण के ट्रिगर करना अब काम नहीं करता, और केवल-पढ़ने वाली भूमिकाएँ (उदाहरण के लिए `RunbookViewer`) अब रन शुरू नहीं कर सकतीं — रनबुक ट्रिगर करने वाले API ऑटोमेशन को `CreateRunbookExecution` चाहिए।

### डैशबोर्ड पृष्ठ स्थानांतरित हुए

पुराने URL से कोई रीडायरेक्ट नहीं है — बुकमार्क और आंतरिक विकी लिंक अपडेट करें:

| पृष्ठ | पुराना स्थान | नया स्थान |
| --- | --- | --- |
| Runner (पहले "Agents") | रनबुक → सेटिंग्स → Agents (`…/runbooks/settings/agents`) | सेटिंग्स → Runner (`…/settings/runners`) |
| Runner क्रेडेंशियल | रनबुक → सेटिंग्स → क्रेडेंशियल (`…/runbooks/settings/credentials`) | सेटिंग्स → Runner क्रेडेंशियल (`…/settings/runner-credentials`) |
| AI एजेंट | सेटिंग्स → एआई → AI एजेंट (`…/settings/ai-agents`) | हटाया गया — **Runs AI Code Fixes** क्षमता वाले Runner इसकी जगह लेते हैं |

रनबुक सीक्रेट वहीं रहता है जहाँ था, रनबुक → सेटिंग्स → सीक्रेट के अंतर्गत।

12 और 13 में पृष्ठ यहीं थे। 14 में दोनों Runner पृष्ठ फिर से स्थानांतरित हुए, **रनबुक → Runbook एजेंट** (`…/runbooks/runners`) और **रनबुक → Runbook एजेंट → क्रेडेंशियल** (`…/runbooks/runner-credentials`) पर; तालिका में 12 और 13 के URL वहाँ रीडायरेक्ट होते हैं। [14 में अन्य बदलाव](#14-में-अन्य-बदलाव) देखें।

### 12 में नया, गलती से कुछ चालू नहीं होता

v12 AI द्वारा बनाई गई सुधार कमांड जोड़ता है: AI एक कमांड योजना प्रस्तावित कर सकता है और उसे निष्पादन के लिए किसी Runner को सौंप सकता है। इससे जुड़ी हर चीज़ डिफ़ॉल्ट रूप से बंद है और तब तक बंद रहती है जब तक आप दो बार ऑप्ट-इन नहीं करते — प्रोजेक्ट-स्तर की **AI command execution** सेटिंग और प्रति-Runner **AI उपचार कमांड चलाता है** क्षमता दोनों सक्षम होनी चाहिए, और केवल वही रनबुक/नियम भाग लेते हैं जिन्हें आप इसके लिए कॉन्फ़िगर करते हैं। अपग्रेड करने से यहाँ कुछ नहीं बदलता।

> [!TIP]
> हर मेजर अपग्रेड की तरह, अपग्रेड से पहले Postgres का बैकअप लें (v11 पर रोलबैक का मतलब उस बैकअप को रीस्टोर करना है), पहले स्टेजिंग में परीक्षण करें, और कदम-दर-कदम अपग्रेड करें — 11 → 12, पुराने मेजर संस्करणों से न छोड़ें।

## OneUptime 10 → 11 से अपग्रेड करना

OneUptime 11 में दो बदलाव हैं जिन पर अपग्रेड से पहले आपका ध्यान ज़रूरी है:

1. **SCIM प्रोविजनिंग और टीम अनुपालन सेटिंग्स Enterprise Edition में चली गईं** — अगर आप सेल्फ़-होस्टेड Community बिल्ड पर इनका उपयोग करते हैं, तो पहले यह पढ़ें।
2. **ClickHouse टेलीमेट्री स्टोरेज फिर से बनाया गया** — अगर आप ऐतिहासिक टेलीमेट्री आगे ले जाना चाहते हैं तो यह प्रासंगिक है।

यह पृष्ठ दोनों को समझाता है — क्या बदलता है, किसे कुछ करना है, और (टेलीमेट्री के पुनर्निर्माण के लिए) इतिहास माइग्रेट करने के लिए ज़रूरी हर क्वेरी।

### SCIM और टीम अनुपालन सेटिंग्स के लिए अब Enterprise Edition चाहिए

v11 में, निम्नलिखित एक्सेस-प्रबंधन सुविधाएँ **OneUptime Enterprise Edition** में चली गईं और अब मुफ़्त, ओपन-सोर्स (Community) बिल्ड का हिस्सा नहीं हैं:

- **SCIM उपयोगकर्ता प्रोविजनिंग** — प्रोजेक्ट और स्थिति पृष्ठ
- **टीम अनुपालन सेटिंग्स**

SAML SSO, OpenID Connect (OIDC) और ग्लोबल (पूरे इंस्टेंस का) SSO, प्रोजेक्ट साइन-इन और स्थिति पृष्ठ साइन-इन दोनों के लिए, Community Edition का हिस्सा हैं — [Community और Enterprise Edition इमेज](#community-और-enterprise-edition-इमेज) देखें।

**अपग्रेड के बाद आपको क्या दिखेगा:** अगर आपने Community Edition बिल्ड पर SCIM या टीम अनुपालन सेटिंग्स कॉन्फ़िगर की थीं, तो सेटिंग्स पृष्ठ कॉन्फ़िगरेशन फ़ॉर्म के बजाय अपग्रेड का संकेत दिखाते हैं, और कॉन्फ़िगरेशन अब बदला नहीं जा सकता। आपका मौजूदा कॉन्फ़िगरेशन **डेटाबेस में सुरक्षित रहता है** — कुछ भी नहीं हटाया जाता — और जैसे ही इंस्टेंस Enterprise Edition चलाता है, यह फिर से काम करने लगता है।

**उपलब्धता:**

- **सेल्फ़-होस्टेड:** **Enterprise Edition** बिल्ड चाहिए।
- **OneUptime Cloud:** **Scale** प्लान (या उससे ऊपर) चाहिए।

**अगर आप SCIM पर निर्भर हैं और सेल्फ़-होस्ट करते हैं**, तो Enterprise Edition लाइसेंस के लिए [support@oneuptime.com](mailto:support@oneuptime.com) पर ईमेल करें, बताएँ कि आपने v10 से v11 पर अपग्रेड किया, और हम इसे फिर से चालू करने में आपकी मदद करेंगे। अगर आपकी टीम अपग्रेड के बीच में है और यह प्रोविजनिंग को रोक रहा है, तो प्रोडक्शन अपग्रेड करने से पहले हमसे संपर्क करें ताकि हम आपके साथ इसकी योजना बना सकें।

### v11 में क्या बदलता है (टेलीमेट्री स्टोरेज)

टेलीमेट्री (लॉग, ट्रेस, मेट्रिक्स, अपवाद, प्रोफ़ाइल, मॉनिटर लॉग, ऑडिट लॉग) समय-आधारित पार्टिशनिंग, प्रति-कॉलम कम्प्रेशन कोडेक और नए एंटिटी-मॉडल कॉलम वाली नई ClickHouse तालिकाओं में चली जाती है:

| पुरानी तालिका | नई तालिका |
| --- | --- |
| `LogItemV2` | `LogItemV3` |
| `MetricItemV2` | `MetricItemV3` |
| `SpanItemV2` | `SpanItemV3` |
| `ExceptionItemV2` | `ExceptionItemV3` |
| `ProfileItemV2` | `ProfileItemV3` |
| `ProfileSampleItemV2` | `ProfileSampleItemV3` |
| `MonitorLogV2` | `MonitorLogV3` |
| `AuditLogV1` | `AuditLogV2` |

हर टेलीमेट्री तालिका पर दो कॉलम का नाम बदला गया है: `serviceId` → `primaryEntityId` और `serviceType` → `primaryEntityType`। यह एक कठोर नाम बदलाव है — **अगर आप `serviceId`/`serviceType` फ़िल्टर के साथ सीधे OneUptime एनालिटिक्स API से क्वेरी करते हैं, तो उन्हें नए नामों में अपडेट करें।** OneUptime के अंदर के डैशबोर्ड, मॉनिटर और अलर्ट अपने आप माइग्रेट हो जाते हैं।

यह बदलाव **केवल आगे की ओर** है: नई तालिकाएँ ख़ाली शुरू होती हैं, अपग्रेड के बाद इनजेस्ट की गई सारी टेलीमेट्री तुरंत उनमें आती है, और समय बीतने के साथ इतिहास अपने आप भर जाता है। डिस्क वापस पाने के लिए अपग्रेड के दौरान पुरानी तालिकाएँ **अपने आप ड्रॉप की जाती हैं** — अगर आप इतिहास आगे ले जाने का विकल्प चाहते हैं, तो अपग्रेड से **पहले** उनका नाम बदलें ([अपग्रेड से पहले, पुरानी तालिकाओं का नाम बदलें](#अपग्रेड-से-पहले-पुरानी-तालिकाओं-का-नाम-बदलें))।

> [!IMPORTANT]
> **पहले से 11.0.0 या 11.0.1 पर हैं?** उन रिलीज़ ने पुरानी तालिकाएँ रखी थीं (वे TTL के ज़रिए ख़ाली होती गईं, और कॉपी "अपग्रेड के बाद कभी भी" चलाई जा सकती थी)। कोई भी बाद का अपडेट **बूट पर उन्हें ड्रॉप कर देता है**। अगर आप अब भी इतिहास की कॉपी चाहते हैं और अभी तक नहीं की है, तो अपडेट लागू करने से पहले पुरानी तालिकाओं का नाम बदलें ([अपग्रेड से पहले, पुरानी तालिकाओं का नाम बदलें](#अपग्रेड-से-पहले-पुरानी-तालिकाओं-का-नाम-बदलें))।

### किसे कुछ करना है

- **नए इंस्टॉलेशन:** कुछ नहीं करना।
- **ऐसे अपग्रेड जिन्हें UI में अपग्रेड से पहले की टेलीमेट्री की ज़रूरत नहीं:** कुछ नहीं करना। टेलीमेट्री पृष्ठ बस अपग्रेड के क्षण से आगे का डेटा दिखाते हैं; पुरानी तालिकाएँ अपग्रेड के दौरान ड्रॉप हो जाती हैं।
- **ऐसे अपग्रेड जो अपग्रेड से पहले की टेलीमेट्री दिखाना चाहते हैं:** अपग्रेड से **पहले** पुरानी तालिकाओं का नाम बदलें ([अपग्रेड से पहले, पुरानी तालिकाओं का नाम बदलें](#अपग्रेड-से-पहले-पुरानी-तालिकाओं-का-नाम-बदलें)), फिर उसके बाद कभी भी मैन्युअल कॉपी चलाएँ।

हमेशा की तरह: मेजर संस्करण कदम-दर-कदम अपग्रेड करें (10 → 11, छोड़ें नहीं), और अपग्रेड से पहले Postgres और ClickHouse का बैकअप लें।

### वैकल्पिक: टेलीमेट्री इतिहास आगे ले जाएँ

पहला कदम **अपग्रेड से पहले** चलता है; उसके बाद का हर कदम **अपग्रेड के पूरी तरह बूट हो जाने के बाद** चलता है (नई तालिकाएँ और उनके मटेरियलाइज़्ड व्यू मौजूद होने चाहिए)। सीधे अपने ClickHouse होस्ट पर कनेक्ट करें — नेटिव प्रोटोकॉल में HTTP टाइमआउट नहीं होते, इसलिए कई घंटे चलने वाले स्टेटमेंट ठीक हैं:

```bash
clickhouse-client --database oneuptime
```

शुरू करने से पहले जानने योग्य बातें:

- OneUptime के चालू रहते कॉपी चलाना सुरक्षित है। नई टेलीमेट्री स्वतंत्र रूप से नई तालिकाओं में लिखी जाती है; कॉपी किया गया इतिहास उसके पीछे भरता जाता है।
- बड़े पैमाने पर (सैकड़ों GB) घंटों की अपेक्षा करें।
- नीचे के हर स्टेटमेंट में एक `insert_deduplication_token` है, और नई तालिकाएँ एक डीडुप्लिकेशन विंडो के साथ आती हैं — इसलिए **बीच में विफल हुए स्टेटमेंट को फिर से चलाना सुरक्षित है** (पहले से डाले गए ब्लॉक छोड़ दिए जाते हैं, मेट्रिक रोलअप में भी), बशर्ते आप उसे काफ़ी जल्दी फिर से चलाएँ। भारी लाइव इनजेस्ट में विंडो (प्रति तालिका आख़िरी 10,000 इन्सर्ट ब्लॉक) अंततः पुराने टोकन बाहर कर देती है।
- मेट्रिक्स कॉपी करने से पहले से एकत्रित डैशबोर्ड रोलअप भी अपने आप फिर से बनते हैं (हर कॉपी की गई पंक्ति रोलअप मटेरियलाइज़्ड व्यू में फिर से जाती है) — इससे मेट्रिक कॉपी दूसरों से धीमी होती है; इसे सबसे आख़िर में चलाएँ।

:::details कॉपी, कदम-दर-कदम
:::steps
#### अपग्रेड से पहले, पुरानी तालिकाओं का नाम बदलें

अपग्रेड बूट पर पुरानी तालिकाएँ ड्रॉप करता है, इसलिए जिनसे आप कॉपी करना चाहते हैं उन्हें पहले उसकी पहुँच से बाहर ले जाएँ। OneUptime रोकें (डिप्लॉयमेंट को स्केल डाउन करें) ताकि कुछ भी उनमें लिख न सके या उन्हें फिर से न बना सके, फिर नाम बदलें — `RENAME TABLE` एक तत्काल मेटाडेटा ऑपरेशन है, और `IF EXISTS` बैच को उन तालिकाओं को छोड़ने देता है जो आपके इंस्टॉलेशन में कभी थीं ही नहीं (10.0.x के मध्य से पुराने डिप्लॉयमेंट में `AuditLogV1` या कुछ `…V2` तालिकाएँ पूरी तरह से ग़ायब हो सकती हैं — उस प्रकार का कॉपी करने लायक कोई इतिहास नहीं है):

```sql
RENAME TABLE IF EXISTS LogItemV2 TO LogItemV2_backup;
RENAME TABLE IF EXISTS MetricItemV2 TO MetricItemV2_backup;
RENAME TABLE IF EXISTS SpanItemV2 TO SpanItemV2_backup;
RENAME TABLE IF EXISTS ExceptionItemV2 TO ExceptionItemV2_backup;
RENAME TABLE IF EXISTS ProfileItemV2 TO ProfileItemV2_backup;
RENAME TABLE IF EXISTS ProfileSampleItemV2 TO ProfileSampleItemV2_backup;
RENAME TABLE IF EXISTS MonitorLogV2 TO MonitorLogV2_backup;
RENAME TABLE IF EXISTS AuditLogV1 TO AuditLogV1_backup;
RENAME TABLE IF EXISTS MetricItemAggMV1mByHost TO MetricItemAggMV1mByHost_backup;
```

फिर अपग्रेड करें और आगे बढ़ने से पहले OneUptime को पूरी तरह बूट होने दें।

> [!WARNING]
> अगर आप नाम बदलने के बाद v10 पर रोलबैक करते हैं (v10 बूट पर पुराने नाम वाली ख़ाली तालिकाएँ फिर से बनाता है), तो v10 रीस्टार्ट करने से पहले `_backup` तालिकाओं का नाम वापस उनके मूल नामों पर बदलें — नहीं तो रोलबैक के दौरान इनजेस्ट की गई टेलीमेट्री फिर से बनाई गई तालिकाओं में जाती है और बाद के अपग्रेड पर ड्रॉप हो जाती है।

#### स्रोत पार्टिशन सूचीबद्ध करें

हर पुरानी तालिका में अधिकतम 16 पार्टिशन होते हैं। हर स्रोत तालिका के लिए:

```sql
SELECT DISTINCT _partition_id FROM LogItemV2_backup ORDER BY _partition_id;
```

#### कॉपी स्टेटमेंट जनरेट करें

कॉलम सेट इंस्टॉलेशन के बीच थोड़े अलग हो सकते हैं (पुराने डिप्लॉयमेंट में हाल में जोड़े गए कॉलम नहीं हो सकते), इसलिए कोई तय स्टेटमेंट कॉपी-पेस्ट करने के बजाय स्टेटमेंट अपने लाइव स्कीमा से जनरेट करें। `WITH` क्लॉज़ में `src` और `dst` को ऊपर की तालिका के किसी तालिका जोड़े पर सेट करें (स्रोत पर पहले कदम का `_backup` प्रत्यय होता है), और चलाएँ:

```sql
WITH 'LogItemV2_backup' AS src, 'LogItemV3' AS dst
SELECT concat(
  'INSERT INTO ', dst, ' (`', arrayStringConcat(groupArray(name), '`, `'), '`)',
  ' SELECT ', arrayStringConcat(groupArray(selectExpr), ', '),
  ' FROM ', src,
  ' WHERE _partition_id = ''{PARTITION}''',
  ' ORDER BY ', (SELECT sorting_key FROM system.tables WHERE database = currentDatabase() AND name = dst), ', _id',
  ' SETTINGS max_execution_time = 0, max_partitions_per_insert_block = 0, insert_deduplication_token = ''v3copy:', dst, ':{PARTITION}'', deduplicate_blocks_in_dependent_materialized_views = 1'
) AS copy_sql
FROM (
  SELECT name,
    multiIf(name = 'primaryEntityId', 'serviceId', name = 'primaryEntityType', 'serviceType', name) AS srcName,
    if(srcName = name, concat('`', name, '`'), concat('`', srcName, '` AS `', name, '`')) AS selectExpr,
    position
  FROM system.columns
  WHERE database = currentDatabase() AND table = dst
    AND srcName IN (SELECT name FROM system.columns WHERE database = currentDatabase() AND table = src)
  ORDER BY position
);
```

जनरेट किया गया स्टेटमेंट केवल वे कॉलम कॉपी करता है जो दोनों तालिकाओं में हैं (नए कॉलम अपने डिफ़ॉल्ट लेते हैं), `serviceId`/`serviceType` का नाम चलते-चलते बदलता है, पंक्तियों को नियतात्मक रूप से क्रमित करता है ताकि रीट्राई एक जैसे, डीडुप्लिकेट किए जा सकने वाले ब्लॉक बनाए, और इस आकार के स्टेटमेंट के लिए ज़रूरी निष्पादन-समय और पार्टिशन-संख्या की सीमाएँ हटाता है।

#### इसे चलाएँ, एक बार में एक पार्टिशन

जनरेट किया गया स्टेटमेंट लें और `{PARTITION}` (यह दो बार आता है — `WHERE` में और टोकन में) को आपके सूचीबद्ध किए हर पार्टिशन ID से बदलें। स्टेटमेंट एक-एक करके चलाएँ, फिर हर तालिका जोड़े के लिए सूचीबद्ध करें, जनरेट करें और फिर से चलाएँ।

> [!NOTE]
> अगर कोई स्रोत तालिका आपके इंस्टॉलेशन में मौजूद नहीं थी, तो पहले कदम ने उसे छोड़ दिया, और उसके पार्टिशन सूचीबद्ध करना `UNKNOWN_TABLE` के साथ विफल होता है — बस उस जोड़े को छोड़ दें; उस प्रकार का कॉपी करने लायक कोई इतिहास नहीं है।

अगर कोई स्टेटमेंट बीच में विफल होता है, तो **वही** स्टेटमेंट तुरंत फिर से चलाएँ — पहले से कमिट किए गए ब्लॉक डीडुप्लिकेट हो जाते हैं। अगर बहुत बाद में फिर से चला रहे हैं, तो पहले पंक्तियों की गिनती की तुलना करें ([कॉपी सत्यापित करें](#कॉपी-सत्यापित-करें))।

#### वैकल्पिक: प्रति-होस्ट मेट्रिक रोलअप कॉपी करें

कॉपी की गई कच्ची मेट्रिक पंक्तियाँ सेवा-स्तर के रोलअप अपने आप फिर से बनाती हैं, लेकिन **प्रति-होस्ट** रोलअप नहीं (पुरानी पंक्तियों में होस्ट एंटिटी कुंजी नहीं होती)। पहले कदम में आपने जिस पुरानी रोलअप तालिका का नाम बदला, वही इस इतिहास का एकमात्र स्रोत है; होस्टनेम से नई कुंजी की गणना करके इसे आगे ले जाएँ:

```sql
INSERT INTO MetricItemAggMV1mByHostV2 (projectId, name, hostEntityKey, bucketTime, valueSumState, valueCountState, valueMinState, valueMaxState, retentionDate)
SELECT
  projectId,
  name,
  substring(lower(hex(SHA256(concat(projectId, '|host|host.name=', lower(trimBoth(hostIdentifier)))))), 1, 16) AS hostEntityKey,
  bucketTime,
  valueSumState,
  valueCountState,
  valueMinState,
  valueMaxState,
  retentionDate
FROM MetricItemAggMV1mByHost_backup
ORDER BY projectId, name, hostIdentifier, bucketTime, _id
SETTINGS max_execution_time = 0, insert_deduplication_token = 'v3copy:MetricItemAggMV1mByHostV2:all';
```

`ORDER BY` मायने रखता है: यह फिर से चलाने पर एक जैसे इन्सर्ट ब्लॉक बनवाता है ताकि डीडुप्लिकेशन टोकन उन्हें पहचान सके। इसके बिना, कोई रीट्राई चुपचाप छोड़ा जा सकता है या दो बार गिना जा सकता है। (किनारे का मामला: `\`, `|` या `=` वाले होस्टनेम — जो RFC-1123 के वैध होस्टनेम अक्षर नहीं हैं — ऐप से अलग कुंजी की गणना करेंगे; जब तक आप नहीं जानते कि आपके पास ऐसे होस्ट हैं, इसे अनदेखा करें।)

#### कॉपी सत्यापित करें

हर तालिका जोड़े के कुल योग की तुलना करें (नई तालिका में अपग्रेड के बाद की पंक्तियाँ भी होती हैं, इसलिए यह पुरानी के बराबर या उससे अधिक होनी चाहिए):

```sql
SELECT
  (SELECT count() FROM LogItemV2_backup) AS old_rows,
  (SELECT count() FROM LogItemV3) AS new_rows;
```

#### बैकअप ड्रॉप करें

नाम बदली गई तालिकाएँ अपना रिटेंशन TTL बनाए रखती हैं, इसलिए वे अपने आप ख़ाली और छोटी होती जाती हैं — लेकिन जब आप कॉपी से संतुष्ट हों, तो डिस्क तुरंत वापस पाने के लिए उन्हें ड्रॉप करें:

```sql
DROP TABLE IF EXISTS LogItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS SpanItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ExceptionItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileSampleItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MonitorLogV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS AuditLogV1_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemAggMV1mByHost_backup SETTINGS max_table_size_to_drop = 0;
```

(`max_table_size_to_drop = 0` उस एक स्टेटमेंट के लिए सर्वर की 50 GB ड्रॉप सुरक्षा हटाता है।)
:::
:::

> [!TIP]
> हर मेजर अपग्रेड की तरह, पहले स्टेजिंग वातावरण में परीक्षण करें और प्रोडक्शन में कॉपी पर भरोसा करने से पहले पुष्टि करें कि टेलीमेट्री नई तालिकाओं में आ रही है।

## OneUptime 9 → 10 से अपग्रेड करना

किसी बदलाव के लिए हाथ से कुछ करने की ज़रूरत नहीं: [अपग्रेड कैसे करें](#अपग्रेड-कैसे-करें) का पालन करें।

## OneUptime 8 → 9 से अपग्रेड करना

Helm चार्ट अब Kubernetes Ingress संसाधन नहीं बनाता। OneUptime एक इनग्रेस गेटवे कंटेनर के साथ आता है जो पहले से TLS समाप्त करता है, स्थिति पृष्ठ डोमेन प्रबंधित करता है, और प्लेटफ़ॉर्म के लिए ट्रैफ़िक रूट करता है, इसलिए क्लस्टर इनग्रेस कंट्रोलर की अब ज़रूरत नहीं है।

- अपग्रेड से पहले अपनी कस्टम `values.yaml` फ़ाइलों से सभी `oneuptimeIngress` ओवरराइड हटाएँ। वे कुंजियाँ अब अनदेखी की जाती हैं और छोड़ दी जाएँ तो सत्यापन त्रुटियाँ पैदा करेंगी।
- सुनिश्चित करें कि `nginx.service.type` दर्शाता है कि आप बंडल किए गए इनग्रेस गेटवे को कैसे एक्सपोज़ करना चाहते हैं (उदाहरण के लिए `LoadBalancer`, `NodePort`, या बाहरी लोड बैलेंसर के साथ `ClusterIP`)।
- सत्यापित करें कि स्थिति पृष्ठों या प्राथमिक होस्ट के लिए सभी DNS रिकॉर्ड अब भी उस Service या लोड बैलेंसर की ओर इशारा करते हैं जो OneUptime इनग्रेस गेटवे के आगे है।
- अपग्रेड के बाद, पुष्टि करें कि TLS प्रमाणपत्र एम्बेडेड गेटवे के ज़रिए नवीनीकृत होते रहते हैं और स्थिति पृष्ठ डोमेन सही ढंग से रिज़ॉल्व होते हैं।

## OneUptime 7 → 8 से अपग्रेड करना

अगर आप Kubernetes पर चला रहे हैं, तो कुछ महत्वपूर्ण ब्रेकिंग बदलाव हैं:

- [Bitnami लाइसेंस बदलाव](https://github.com/bitnami/charts/issues/35164) के कारण हम अब Postgres, Redis और ClickHouse के लिए Bitnami चार्ट का उपयोग नहीं करते
- ये बदलाव पिछली संगतता नहीं रखते। आपको Helm चार्ट `values.yaml` की नई संरचना का पालन करना होगा।
- अपग्रेड से पहले अपने डेटा (Postgres, ClickHouse और कोई भी परसिस्टेंट वॉल्यूम) का बैकअप लें।

> [!TIP]
> पहले स्टेजिंग वातावरण में अपग्रेड का परीक्षण करें। प्रोडक्शन अपग्रेड करने से पहले पुष्टि करें कि आपके वर्कलोड स्वस्थ हैं और डेटा सुरक्षित है।

## अगले कदम

:::cards
- [Docker Compose](/docs/installation/docker-compose): एक सिंगल-सर्वर इंस्टेंस इंस्टॉल करें, उसका बैकअप लें और उसे अपडेट करें।
- [एंटरप्राइज़ संस्करण](/docs/self-hosted/enterprise): संस्करण, लाइसेंस और उनके बीच स्विच करना।
- [साइज़िंग और क्षमता नियोजन](/docs/installation/sizing): अपने इंस्टॉल के बढ़ने से पहले संसाधनों की योजना बनाएँ।
- [वास्तुकला](/docs/self-hosted/architecture): घटक एक साथ कैसे काम करते हैं।
:::
