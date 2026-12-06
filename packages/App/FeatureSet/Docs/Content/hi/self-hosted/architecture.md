# वास्तुकला

सेल्फ-होस्टेड OneUptime इंस्टॉल कुछ ही कंटेनरों से बना होता है: एक ingress जिससे हर अनुरोध अंदर आता है, एक ऐप इमेज जो काम करती है, प्रोब जो आपके मॉनिटरों की जाँचें चलाते हैं, और तीन डेटा स्टोर। यह पृष्ठ दिखाता है कि ये आपस में कैसे जुड़ते हैं, हर एक क्या करता है, और कौन-से कनेक्शन आपके नेटवर्क की सीमा पार करते हैं।

```mermaid title="एक सेल्फ-होस्टेड OneUptime इंस्टॉल"
flowchart TB
    People["लोग और ब्राउज़र"]
    Senders["टेलीमेट्री भेजने वाले:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, एजेंट"]
    Targets["जिसकी आप निगरानी<br/>करते हैं:<br/>आंतरिक और सार्वजनिक"]
    subgraph Install["आपका नेटवर्क"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["ऐप<br/>डैशबोर्ड, स्थिति पृष्ठ,<br/>API, इनजेस्ट,<br/>बैकग्राउंड जॉब"]
        Runner["ग्लोबल Runner"]
        Probe["प्रोब"]
        subgraph Data["डेटा स्टोर"]
            direction LR
            Postgres[("PostgreSQL<br/>कॉन्फ़िगरेशन<br/>और स्थिति")]
            ClickHouse[("ClickHouse<br/>लॉग, मेट्रिक्स,<br/>ट्रेस")]
            Valkey[("Valkey<br/>कैश और<br/>कतारें")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"जॉब लेना,<br/>नतीजे भेजना"| App
    Probe -->|"काम लेना,<br/>नतीजे भेजना"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## यह क्या दिखाता है

- लोग **ingress** के ज़रिए OneUptime तक पहुँचते हैं, जो TLS समाप्त करता है और हर अनुरोध को ऐप तक भेजता है: Dashboard, स्थिति पृष्ठ, API, और हर वह इनजेस्ट एंडपॉइंट जिस पर टेलीमेट्री भेजी जाती है।
- **ऐप** अपनी स्थिति PostgreSQL में पढ़ता और लिखता है, टेलीमेट्री ClickHouse में रखता है, और कैश के लिए तथा उन क्यू के लिए Valkey (Redis 7.2 का BSD-लाइसेंस वाला फ़ोर्क) का उपयोग करता है जिन पर उसके बैकग्राउंड जॉब काम करते हैं।
- **प्रोब** आपके क्लस्टर के अंदर (अनुशंसित) और/या आपके नेटवर्क में कहीं और चल सकते हैं। वे इनकी निगरानी कर सकते हैं:
  - आपके फ़ायरवॉल के पीछे की आंतरिक/निजी सेवाएँ।
  - इंटरनेट पर बाहरी/सार्वजनिक संसाधन।
- प्रोब के नतीजे ऐप को भेजे जाते हैं, Valkey में कतार में रखे जाते हैं, और बैकग्राउंड जॉब उन्हें प्रोसेस करके आपके डेटा स्टोर में लिखते हैं। आपके नेटवर्क में कहीं और रखा प्रोब ingress के ज़रिए, आपके OneUptime URL पर, ऐप तक पहुँचता है।
- टेलीमेट्री (मेट्रिक्स, ट्रेस, लॉग और भी बहुत कुछ) वही ऐप ग्रहण करता है और ClickHouse में संग्रहीत करता है।

> [!NOTE]
> अगर आप अंतर्निहित की जगह बाहरी PostgreSQL, Valkey (या Redis) या ClickHouse का उपयोग करते हैं, तो ऐप इसके बजाय आपके बाहरी एंडपॉइंट से जुड़ता है। तार्किक प्रवाह वही रहता है।

## घटक

| घटक | Docker Compose सेवा | Helm चार्ट | यह क्या करता है |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | TLS समाप्त करता है, आपके होस्टनाम और स्थिति पृष्ठ डोमेन को सर्व करता है, और हर अनुरोध को ऐप तक भेजता है। |
| ऐप | `app` | `app` | Dashboard, स्थिति पृष्ठ, API और इनजेस्ट एंडपॉइंट, और, जब तक आप उन्हें अलग न करें, बैकग्राउंड जॉब। |
| Worker | `app` का हिस्सा | `worker` (डिफ़ॉल्ट रूप से बंद) | बैकग्राउंड जॉब, अपने अलग पॉड में, ताकि भारी क्यू प्रोसेसिंग कभी API अनुरोधों से होड़ न करे। |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | `app` का हिस्सा | `telemetryWriter` (डिफ़ॉल्ट रूप से बंद) | एक निश्चित आकार की परत जो ClickHouse में हर इन्सर्ट करती है, ताकि worker चाहे जितने स्केल हों, इन्सर्ट सीमा में रहें। |
| प्रोब | `probe-1` | `probes` | मॉनिटर जाँचें चलाता है और नतीजे वापस भेजता है। हर साथ आने वाला प्रोब एक वैश्विक प्रोब है जिसे सभी प्रोजेक्ट उपयोग कर सकते हैं। |
| ग्लोबल Runner | `global-runner` | `globalRunner` | एक [ग्लोबल Runner](/docs/runbooks/agents#ग्लोबल-runner): यह हर उस प्रोजेक्ट के JavaScript चरण चलाता है जो अपना कोई Runner नहीं चुनता, हर एक ऐसे सैंडबॉक्स में जो केवल इंटरनेट तक पहुँचता है, और हर उस कोड रिपॉजिटरी में OneUptime AI के कोड सुधार जो कोई Runner नहीं चुनती। इसके पास अपनी कुंजी होती है और सर्वर का और कुछ नहीं। Bash, SSH और kubectl चरण उन [Runners](/docs/runbooks/agents) पर चलते हैं जिन्हें आप वहाँ इंस्टॉल करते हैं जहाँ उन्हें चलना चाहिए। |
| PostgreSQL | `postgres` | `postgresql`, या `postgresOperator.cnpg` | प्रोजेक्ट, मॉनिटर, घटनाएँ, उपयोगकर्ता और बाकी हर सेटिंग और स्थिति। |
| ClickHouse | `clickhouse` | `clickhouse`, या `clickhouseOperator.altinity` | लॉग, मेट्रिक्स, ट्रेस, अपवाद, प्रोफ़ाइल और मॉनिटर लॉग। |
| Valkey | `valkey` | `valkey` | कैश, जॉब क्यू और अल्पकालिक स्थिति, जैसे लंबित पुश रसीदें। |
| ClamAV | `clamav` | `clamav` (डिफ़ॉल्ट रूप से बंद) | लोगों द्वारा भेजी गई फ़ाइलों को सहेजने से पहले मैलवेयर के लिए स्कैन करता है। यह तभी चलता है जब आप इसे चालू करते हैं: Docker Compose के साथ `COMPOSE_PROFILES=clamav`, Helm के साथ `clamav.enabled`। |

ऐप की सभी भूमिकाएँ एक ही इमेज हैं: Docker Compose उन्हें एक ही `app` कंटेनर में चलाता है, और Helm चार्ट worker और telemetry writer को अपने अलग डिप्लॉयमेंट के रूप में चला सकता है। हर परत का आकार तय करने के लिए [आकार निर्धारण और क्षमता नियोजन](/docs/installation/sizing) देखें।

## आपके नेटवर्क से बाहर जाने वाले कनेक्शन

जब तक आप कोई सेटिंग नहीं बदलते, चार कनेक्शन बनते हैं:

- दिन में एक बार ऐप GitHub के API (`api.github.com`) से पूछता है कि क्या कोई नई रिलीज़ आई है। यह OneUptime की प्रकाशित सुरक्षा एडवाइज़री भी पढ़ता है, ताकि जब कोई एडवाइज़री आपके चलाए जा रहे वर्शन को प्रभावित करे, तो आपके मास्टर एडमिन को बताया जाए ([अपडेट और सुरक्षा जाँच](/docs/self-hosted/update-checks))। इसे बंद करने के लिए Helm चार्ट में `updateCheck.disabled: true` सेट करें, या Docker Compose पर `config.env` में `DISABLE_UPDATE_CHECK=true` सेट करें।
- दिन में एक बार ऐप `oneuptime.com` को आपके इंस्टॉल का पता और उस पर चल रहा वर्शन बताता है, ताकि OneUptime जान सके कि कौन-से इंस्टॉल अब भी सुरक्षा समस्या वाली रिलीज़ चला रहे हैं। आपके उपयोगकर्ताओं, प्रोजेक्ट या मॉनिटरिंग डेटा के बारे में कुछ भी नहीं भेजा जाता। इसे बंद करने के लिए Helm चार्ट में `instanceCheckIn.disabled: true` सेट करें, या Docker Compose पर `config.env` में `DISABLE_INSTANCE_CHECK_IN=true` सेट करें।
- “मुझे सुरक्षा पैच और नई रिलीज के बारे में सूचित करें” पर टिक लगाकर साइन अप करने पर, जैसा कि शुरू में लगा रहता है, उस व्यक्ति का नाम और ईमेल, उसकी दी हुई कोई भी कंपनी और फ़ोन नंबर, और आपके इंस्टॉल का पता और वर्शन `oneuptime.com` को भेजे जाते हैं। इंटरनेट एक्सेस के बिना वाले नेटवर्क पर इसका टिक हटा दें। ऊपर वाली दैनिक कॉल बंद होने पर फ़ॉर्म यह विकल्प नहीं दिखाता और कुछ भी नहीं भेजा जाता।
- Kubernetes पर, प्रोब आपके क्लस्टर के अपने DNS के बाद सार्वजनिक रिज़ॉल्वर `8.8.8.8` और `1.1.1.1` का सहारा लेते हैं। हर लुकअप को अपने ही DNS पर रखने के लिए `dnsConfig.nameservers` को `[]` पर सेट करें।

बाकी सब कुछ तभी बाहर जुड़ता है जब आप उसे चालू करते हैं, और हर एक का एक पृष्ठ है जो अनुमति देने के लिए सटीक पते बताता है:

| बाहर जाने वाला कनेक्शन | किसके लिए | और पढ़ें |
| --- | --- | --- |
| ईमेल (SMTP, या SendGrid का API) | सूचनाएँ और आमंत्रण | [SMTP](/docs/emails/smtp) |
| Twilio | SMS और फ़ोन कॉल | [Twilio इंटीग्रेशन](/docs/self-hosted/twilio-integration) |
| OneUptime का पुश रिले, या Expo | मोबाइल पुश सूचनाएँ | [पुश सूचनाएँ](/docs/self-hosted/push-notifications) |
| Slack और Microsoft Teams | वर्कस्पेस सूचनाएँ और कार्रवाइयाँ | [Slack इंटीग्रेशन](/docs/self-hosted/slack-integration) |
| कोई LLM प्रदाता, जैसे OpenAI, Anthropic, Microsoft Foundry, या कोई मॉडल जिसे आप स्वयं चलाते हैं | OneUptime AI | [LLM प्रदाता](/docs/ai/llm-provider) |
| `oneuptime.com` | Enterprise लाइसेंस को ऑनलाइन सक्रिय करना | [एंटरप्राइज़ संस्करण](/docs/self-hosted/enterprise) |
| Let's Encrypt | वे प्रमाणपत्र जो OneUptime खुद मँगाता है: आपके इंस्टॉलेशन के पते के लिए `PROVISION_SSL=true` के साथ (Helm चार्ट में `ssl.provision`), और स्थिति पृष्ठों के अपने डोमेन के लिए | [स्थिति पृष्ठ प्रमाणपत्र](/docs/status-pages/branding-and-domains#ssl-प्रमाणपत्र) |
| ClamAV के सिग्नेचर अपडेट, `database.clamav.net` से | लोगों की भेजी फ़ाइलों का मैलवेयर स्कैन, जब आप OneUptime के साथ आने वाला ClamAV चालू करते हैं | [मैलवेयर स्कैन](/docs/forms/sharing-and-security#मैलवेयर-स्कैन) |

दूसरी दिशा के कनेक्शन - SendGrid का आने वाला ईमेल पहुँचाना, Slack और Microsoft Teams का वापस कॉल करना - के लिए ingress का इंटरनेट से पहुँच योग्य होना ज़रूरी है। ऐप और प्रोब किन निजी पतों तक पहुँच सकते हैं, यह आप तय करते हैं: देखें [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access)।

OneUptime का लोगो उसके भेजे हर ईमेल के अंदर ही जाता है, इसलिए वह बिना इंटरनेट पहुँच वाले नेटवर्क पर भी दिखता है, और ईमेल खोलने पर किसी दूसरे होस्ट से कुछ नहीं माँगा जाता। आप खुद जो लोगो अपलोड करते हैं, वह भी ईमेल के अंदर ही जाता है: आपका अपना लोगो, अगर वह PNG, JPEG या GIF इमेज है, और किसी स्थिति पृष्ठ का लोगो, अगर वह PNG, JPEG, GIF, WebP या SVG इमेज है, जिसे OneUptime ईमेल के हेडर के आकार की इमेज में बदल देता है। आप जो कोई और इमेज अपलोड करते हैं, वह आपके OneUptime URL से दिखाई जाती है, इसलिए इन ईमेल को पढ़ने वालों का उस तक पहुँच पाना ज़रूरी है, और किसी स्थिति पृष्ठ का वह SVG लोगो भी वहीं से दिखता है जिसके शब्द आकृतियों के बजाय टेक्स्ट हैं।

### When no server works the queues

When no server takes jobs from a queue, its jobs wait and none runs, yet the queue looks calm: a scheduled job stays in the queue's delayed set until a worker asks for it, so nothing counts as waiting. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name such queues, as something to fix when on-call paging or notifications are among them. They also say when a queue's scheduled jobs are more than five minutes late though a worker is connected, and when OneUptime's own checks, which send master admins their alerts and capacity emails, have not run for 15 minutes.

To have a server work the queues again:

- **Docker Compose:** set `DISABLE_QUEUE_WORKERS=false` in `config.env`, so the `app` container works them. Or keep the `worker` containers: put `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` and `COMPOSE_PROFILES=worker` in `config.env`, so `npm start` and `npm run update` keep them. Then run `npm start`. If the `worker` containers run, read their log with `npm run logs --services=worker`.
- **Kubernetes:** see why the worker pods take no jobs:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods that keep restarting are often short of memory: raise `worker.resources`, then run `helm upgrade`.

When the queues are the ones `WORKER_QUEUES=-critical` leaves to the critical workers (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` and `RecordCreatedFollowUp`), the fix names the critical workers instead. On Docker Compose, check that `COMPOSE_PROFILES` names `critical-worker`, run `npm start`, and read their log with `npm run logs --services=critical-worker`: the jobs of those queues say there why they fail. On Kubernetes, see why the `<release>-critical-worker` pods take no jobs the same way, and in their log why the jobs of those queues fail; raise `criticalWorker.resources` for pods that keep restarting. When the critical workers fall behind, OneUptime Health names `CRITICAL_WORKER_REPLICAS` on Docker Compose, and `criticalWorker.keda.maxReplicas` or `criticalWorker.replicaCount` on Kubernetes.

Some managed Valkey and Redis services do not answer `CLIENT LIST`. There OneUptime cannot count the workers, and says so rather than call the queues healthy: the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name **Queue workers** as a check that could not run, and the Background Queues page shows their workers as unknown. A queue whose scheduled jobs are late is still named.

### When a scheduled job stops or keeps failing

OneUptime runs some 280 scheduled jobs on these queues: on-call escalations, heartbeat checks, retention, certificate renewal and, on the Enterprise Edition, backups. Each run records in Valkey when it started, how long it took and how it ended, whether or not you send OneUptime's own telemetry anywhere. **Admin Dashboard > OneUptime Health > Scheduled Jobs** lists every job, on every edition, with its schedule, its last run, how that ended, and how many runs in a row failed.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name:

- a job that has not started for three of its intervals: its schedule may be gone from Valkey. A job on a queue no server works is left to that queue's finding, above.
- a job whose last three runs failed or ran out of time, with its last error. A run that fails is not run again: the job's next scheduled run is the retry.
- a job whose last three runs were skipped because its previous run was still going: a run takes longer than the job's schedule allows, so the job runs less often than its schedule says.

A job that has not started, or keeps failing, is something to fix when it is an on-call, escalation or heartbeat job, and worth a look otherwise. A job that is skipped is worth a look. A job its dispatcher runs only when it has work, such as an owner notification job, is never said not to run: its dispatcher is. On a new install, or after a Valkey restart that lost its data, a job with no run recorded is not named until three of its intervals have passed.

A job that stopped runs again once its schedule is back: each server that works the queues puts its schedules back as it starts, when its connection to Valkey comes back, and within two minutes of Valkey losing one while it runs, to a `FLUSHALL`, to eviction when its `maxmemory-policy` is not `noeviction`, or to a removal in the queue dashboard. It logs each schedule it puts back as an error, with `was missing from Valkey and was added again`. To see why a job fails, read the log of those servers for the job's name:

- **Docker Compose:** `npm run logs --services=app`, or `npm run logs --services=worker` when the `worker` containers work the queues.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, or `kubectl logs deploy/<release>-worker` when `worker.enabled` is set.

### When background jobs keep failing

Each background job that fails for good, after its last try, is counted in Valkey by its queue and its name, with the first line of its last error, secrets taken out. A job that removes itself when done, such as a follow-up of a monitor's status change, leaves no failed job behind, and is counted too. A job's data is never kept. A run that stops at its time limit and returns within its grace is not a failure.

The first page of **OneUptime Health** lists, on every edition, the background jobs that failed in the last hour: how many times each failed in the last 15 minutes and in the hour, when it first and last failed, and why it last failed. When 10 or more jobs of one queue failed in the last 15 minutes, the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name that queue, the job that failed last and its error, as worth a look. On the Enterprise Edition, **Admin Dashboard > OneUptime Health > Background Queues** shows that queue as failing, and a queue with fewer failures in the last hour with how many. The failed jobs a queue keeps, however old, no longer make it red.

To see why the jobs fail, read the error the list shows, then the log of the servers that work the queues, with the commands above: each failure is logged as `Queue job failed`, with the job's name. Fix what the error names, often a mail server, a webhook or another service that refuses OneUptime. Once the jobs stop failing, the counts fall as the hour passes.

Once you have fixed it, run the failed jobs again. A job in the list whose queue keeps its failed jobs has **Retry**, which runs each failed job of it once more, and **Discard**, which removes them with their data once you confirm. Both act on every failed job of it the queue keeps, however old. A job that removes itself when done keeps no failed job, so it has neither. On the Enterprise Edition, **View failures** beside a queue on **Background Queues** shows its failed jobs, with **Retry All** and **Discard All**. Only a master admin can use them, and **Admin Dashboard > OneUptime Health > Instance Logs** records each use: who, which queue and job, and how many jobs. You no longer need the queue dashboard (`ENABLE_QUEUE_DASHBOARD`) for this.

### When audit log entries could not be stored

A worker stores each audit log entry in ClickHouse. When ClickHouse refuses the insert, the job that holds the entry is tried again for about a day. A job that still fails is kept with the audit log's failed jobs, the latest 10,000 of them, however old: restarts, deploys and new workers no longer remove them. Its entries are stored nowhere else.

While the audit log keeps any, the top of **OneUptime Health** and `npm run doctor` say so, with how many entries at least: each job holds one entry or more. Once ClickHouse accepts inserts again, for example once its disk has room, choose **Retry** under that finding on the first page of **OneUptime Health**. Each job runs once more, and its entries show in the audit log once a worker stores them, timed when they are stored. On the Enterprise Edition, so does **Retry All** in the failures of the `AuditLogWrite` queue on **Background Queues**. **Discard** removes the entries for good. Only a master admin can do either, and **Admin Dashboard > OneUptime Health > Instance Logs** records each use.

### When a process keeps restarting

Every OneUptime server process (the app, and the worker, ingest and telemetry writer where they run apart) reports to Valkey every 10 seconds: its version, its memory, and how long its event loop was blocked. **Admin Dashboard > OneUptime Health > Processes** lists them, on every edition, with how each run of the last 24 hours ended: stopped, ended without a clean shutdown, crashed, or failed to start with the first line of its error. A failed start stays listed for a day, so you can still read why after you have fixed it.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- a container or pod restarted 3 times or more in an hour after runs that ended without a clean shutdown, crashed or failed to start. From 10 times, it is something to fix. A rolling upgrade, a scale-out and `docker compose restart` are not counted: they stop each process cleanly, or start new pods;
- a process used more than 90% of its heap in each of its last three reports;
- a process's event loop was blocked for a second or more in each of its last three reports;
- no process of a role has reported for a while, and the last ones did not stop cleanly.

A run that ended without a clean shutdown was killed: most often for running out of memory, sometimes for a failed health check or a lost node. When it last used 90% or more of its memory, OneUptime says it probably ran out. To give a process more memory:

- **Docker Compose:** raise `APP_NODE_MAX_HEAP_MB` in `config.env` (`WORKER_NODE_MAX_HEAP_MB` or `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` for those containers), then run `npm start`. On a small server, run the low-RAM override instead: `COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml npm start`. Read what a container logged before it stopped with `docker compose logs app`.
- **Kubernetes:** raise `app.nodeMaxHeapMb` and `app.resources.limits.memory` in your values (the same under `worker`, `telemetryWriter` or `ingest` for those pods), then run `helm upgrade`. Read what a pod logged before its last restart with `kubectl logs --previous <pod>`.

With Valkey down, the page cannot list the processes, and OneUptime Health lists them among the checks it could not run.

### When parts of OneUptime run different releases or settings

After an upgrade, a part of OneUptime that did not follow it keeps running the old release: a new pod that cannot pull its image leaves the old one serving, a worker pinned to an older tag, a container that was not recreated, a global probe or Runner you started yourself. **Admin Dashboard > OneUptime Health > Versions** lists, on every edition, this server's release, build and edition, every server process, every global probe and its replicas, every global Runner, and the version PostgreSQL, ClickHouse and Valkey each report. A part on another release than the server is marked, with how to update it.

Each server process also reports what it reads of its own settings. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- server processes have run different versions side by side for more than 10 minutes, naming the roles and hosts on each version. A rolling upgrade replaces its pods within minutes and is not reported;
- a setting every process must share differs between them for more than 10 minutes: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` and `HTTP_PROTOCOL`, and `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` between the app, ingest and worker processes. The finding names the setting and the processes on each side, never a value. Each process compares a keyed fingerprint, never the value or a plain hash of it, and the fingerprints never leave the server;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, or a shipped `ENCRYPTION_SECRET`, is set in some processes and not others, naming them, whichever process answers;
- a setting has an invalid value in any process, naming the roles that use its default instead, such as `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- a connected global probe runs a release a minor version or more away from the server's, after the server's release has run for 10 minutes, or its replicas have run different releases side by side for 10 minutes. Pre-release and test builds of the server are not compared.

To bring every part to one release and the same settings:

- **Docker Compose:** set each setting once in `config.env`, take it out of any `docker-compose.override.yml` that sets it for one service, and run `npm start`. It recreates every container on the release `config.env` names (`APP_TAG`). `npm run update` also updates the probes and the Runner Docker Compose runs.
- **Kubernetes:** set each setting once for every component in your values, not in one component's `extraEnv`, and run `helm upgrade`. When new pods do not replace the old ones, `kubectl rollout status deployment/<name>` and `kubectl describe pod <pod>` show why. Pods that kept an old value of a Secret you changed take the new one when they restart: `kubectl rollout restart deployment/<name>`.
- **A probe or Runner you started yourself:** pull `oneuptime/probe:<release>` or `oneuptime/runner:<release>` for the server's release, and start it again.

## अगले कदम

:::cards
- [Docker Compose](/docs/installation/docker-compose): सभी घटकों को एक ही मशीन पर इंस्टॉल करें।
- [आकार निर्धारण और क्षमता नियोजन](/docs/installation/sizing): हर परत को कितना CPU, मेमोरी और डिस्क चाहिए।
- [कस्टम प्रोब](/docs/probe/custom-probe): किसी दूसरे नेटवर्क के अंदर प्रोब चलाएँ।
- [एंटरप्राइज़ संस्करण](/docs/self-hosted/enterprise): Enterprise इमेज क्या जोड़ती हैं, और लाइसेंसिंग कैसे काम करती है।
:::
## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::

