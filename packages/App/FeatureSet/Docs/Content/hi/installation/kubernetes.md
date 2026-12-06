# Kubernetes और Helm

Helm चार्ट से अपने Kubernetes क्लस्टर पर OneUptime चलाएँ। यह पेज आपका OneUptime सर्वर खुद देता है, इसलिए यह इंटरनेट से जुड़े बिना भी खुलता है और आपके चलाए संस्करण के चार्ट के बारे में बताता है। चार्ट जो भी मान लेता है, वह सब [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime) पर चार्ट के अपने दस्तावेज़ों में है।

:::cards
- [चार्ट इंस्टॉल करें](#चार्ट-इंस्टॉल-करें): एक वैल्यूज़ फ़ाइल और दो कमांड।
- [अपने डेटा का बैकअप लें](#अपने-डेटा-का-बैकअप-लें): PostgreSQL और ClickHouse, क्लस्टर के बाहर के स्टोरेज में।
- [अपनी कुंजियाँ सँभालकर रखें](#अपनी-कुंजियाँ-सँभालकर-रखें): जिनके बिना आपके बैकअप पढ़े नहीं जा सकते।
- [OneUptime पर बाहर से नज़र रखें](#oneuptime-पर-बाहर-से-नज़र-रखें): कहीं और से जानें कि वह कब रुकता है।
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## चार्ट इंस्टॉल करें

उस डोमेन नाम या IP पते के साथ एक `values.yaml` बनाएँ जिसे लोग इस्तेमाल करेंगे, `http://` के बिना:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

फिर चार्ट इंस्टॉल करें:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**काम कर गया जब** `kubectl get pods` हर पॉड को `Running` दिखाए और वह पता OneUptime खोले। वहाँ से आगे [स्व-होस्टिंग गाइड](/docs/installation/self-hosting-guide) बताती है: HTTPS, एडमिन खाता, और ईमेल, SMS और कॉल।

क्लस्टर के अंदर से जाँचने के लिए `helm test my-oneuptime --logs` चलाएँ। यह OneUptime से पूछता है कि उसमें क्या गड़बड़ है, जैसे कोई डेटाबेस जिस तक वह नहीं पहुँच पाता या कोई माइग्रेशन जो विफल रहा, और हर समस्या को उसके समाधान के साथ दिखाता है। नए सर्वर के जो सेटअप चरण अभी बाकी हैं, जैसे ईमेल और HTTPS, वे सूची में आते हैं और टेस्ट को विफल नहीं करते।

### एडमिन खाता बनाएँ

नए सर्वर का पहला खाता उसका मास्टर एडमिन बनता है, और उसे सिर्फ़ वही साइन-अप लिंक बना सकता है जिसमें सर्वर का सेटअप टोकन हो। चार्ट टोकन को `my-oneuptime-secrets` Secret में रखता है, और `helm install` वह कमांड दिखाता है जो लिंक दिखाती है:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

OneUptime से शुरू होते समय ही, बिना ब्राउज़र के, खाता बनवाने के लिए उसका पासवर्ड एक Secret में रखें और `values.yaml` में उस Secret का नाम दें:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

सर्वर पर खाता बन जाने के बाद इन दोनों में से कोई इस्तेमाल नहीं होता, और आप वह Secret हटा सकते हैं। पहली शुरुआत से ही साइन-अप बंद रखने के लिए, ताकि सिर्फ़ किसी प्रोजेक्ट में बुलाए गए लोग खाता बना सकें, `disableSignup: true` भी सेट करें। OneUptime इसे एक बार पढ़ता है, जब तक सर्वर नया है: उसके बाद Admin Dashboard में **सेटिंग्स > प्रमाणीकरण** के अंदर **साइन अप करने दें** तय करता है।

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

## अपने डेटा का बैकअप लें

OneUptime अपना डेटा क्लस्टर के परसिस्टेंट वॉल्यूम पर रखता है: PostgreSQL में आपके प्रोजेक्ट, मॉनिटर, घटनाएँ, स्थिति पृष्ठ और उपयोगकर्ता रहते हैं, और ClickHouse में आपके लॉग, ट्रेस और मेट्रिक्स। इनमें से किसी एक तरीके से दोनों का बैकअप क्लस्टर के बाहर के स्टोरेज में लें:

- **एंटरप्राइज़ संस्करण के शेड्यूल किए गए बैकअप।** इन्हें Admin Dashboard में **सेटिंग्स > बैकअप** के तहत सेट करें। [बैकअप](/docs/installation/backups) देखें।
- **आपके क्लाउड प्रदाता के परसिस्टेंट वॉल्यूम के बैकअप**, जैसे PostgreSQL और ClickHouse की डिस्क के शेड्यूल किए गए स्नैपशॉट।
- **CloudNativePG के वॉल्यूम स्नैपशॉट बैकअप**, जब PostgreSQL CloudNativePG ऑपरेटर पर चलता हो। इन्हें `values.yaml` में चालू करें, फिर बदलाव लागू करें:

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

ऊपर का शेड्यूल हर दिन 03:00 बजे PostgreSQL का बैकअप लेता है। CloudNativePG पुराने वॉल्यूम स्नैपशॉट नहीं हटाता, इसलिए जिनकी अब ज़रूरत नहीं, उन्हें खुद हटाएँ। [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### OneUptime को अपने बैकअप के बारे में बताएँ

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

इसके बाद Admin Dashboard के **सर्वर सेटअप** पेज पर बैकअप वाला आइटम दिखाता है कि आख़िरी बैकअप कब पूरा हुआ। आख़िरी बैकअप विफल होने पर वह यह बताता है, और 7 दिन तक कोई बैकअप पूरा न होने पर आपके बैकअप को पुराना दिखाता है।

CloudNativePG के बैकअप चालू होने पर चार्ट आपकी ओर से OneUptime को उनके बारे में बताता है: हर घंटे एक छोटा CronJob बताता है कि सबसे नया बैकअप कैसा रहा। इसे बंद करने के लिए `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` सेट करें।

Velero के साथ अपने Schedule में एक post-backup hook जोड़ें। Velero इसे OneUptime के app पॉड में, जिसके पास क्लस्टर कुंजी है, उस पॉड का बैकअप लेने के बाद चलाता है। यह OneUptime को बताता है कि एक बैकअप चला, पर यह नहीं कि उसका हर हिस्सा ठीक से चला:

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

## अपनी कुंजियाँ सँभालकर रखें

OneUptime जो एन्क्रिप्ट करता है, उसे केवल उसी `encryptionSecret` से पढ़ा जा सकता है जिससे वह एन्क्रिप्ट हुआ था। `oneuptimeSecret` और `encryptionSecret` को `values.yaml` में खुद सेट करें, ताकि कोई अपग्रेड उन्हें न बदले, और उनकी एक कॉपी अपने बैकअप के साथ, क्लस्टर के बाहर रखें:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime पर बाहर से नज़र रखें

जब OneUptime का ईमेल, उसके प्रोब या उसके डेटाबेस विफल होते हैं, तो वह अपने मास्टर एडमिन को बताता है, पर अंदर से बताता है। जब क्लस्टर, PostgreSQL, Valkey या worker पॉड रुक जाते हैं, तो अंदर का कुछ भी किसी को नहीं बता सकता। इसलिए उस पर कहीं और से भी नज़र रखें: OneUptime Cloud से, किसी दूसरे OneUptime से, या किसी भी अपटाइम सेवा से।

एक heartbeat भेजें: एक अनुरोध जो OneUptime ठीक रहते हुए हर मिनट भेजता है, यानी जब तक PostgreSQL, ClickHouse और Valkey जवाब देते हैं और कोई सर्वर उसके बैकग्राउंड जॉब लेता है। OneUptime Cloud या किसी दूसरे OneUptime पर [एक आने वाले अनुरोध मॉनिटर बनाएँ](/docs/monitor/incoming-request-monitor#आने-वाले-अनुरोध-मॉनिटर-बनाएं) जो कोई अनुरोध न आने पर ऑफ़लाइन हो जाए, जैसा [पिंग रुकने पर अलर्ट करें](/docs/monitor/incoming-request-monitor#10-मिनट-में-कोई-heartbeat-न-आने-पर-ऑफ़लाइन-चिह्नित-करें-एक-dead-mans-switch) में है। उसका heartbeat URL `values.yaml` में डालें, फिर बदलाव लागू करें:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

हर अनुरोध OneUptime के वर्शन का एक POST है, और कुछ नहीं। Admin Dashboard में **OneUptime स्वास्थ्य** के ऊपर दिखता है कि आख़िरी अनुरोध कब भेजा गया और URL ने क्या जवाब दिया।

साथ ही एक HTTP मॉनिटर को `https://<host>/status/health` पर लगाएँ। यह `200` देता है जब तक **OneUptime स्वास्थ्य** पर कुछ ठीक करने को न हो, और `503` जब कुछ ठीक करना हो, या जब OneUptime बता न सके। इसे साइन-इन की ज़रूरत नहीं, इसलिए यह `ok`, `degraded` या `unknown` से ज़्यादा कुछ नहीं बताता। `/status/database`, `/status/global-cache` और `/status/analytics-database` तब तक `200` देते हैं जब तक PostgreSQL, Valkey और ClickHouse जवाब देते हैं।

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

## अगले कदम

:::cards
- [स्व-होस्टिंग गाइड](/docs/installation/self-hosting-guide): खाली क्लस्टर से ऐसे सर्वर तक जो आपको पेज करे।
- [अपग्रेड करना](/docs/installation/upgrading): हर अपग्रेड से पहले बैकअप लें।
- [बैकअप](/docs/installation/backups): एंटरप्राइज़ संस्करण के शेड्यूल किए गए बैकअप।
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
