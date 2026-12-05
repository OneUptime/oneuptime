# Kubernetes और Helm

Helm चार्ट से अपने Kubernetes क्लस्टर पर OneUptime चलाएँ। यह पेज आपका OneUptime सर्वर खुद देता है, इसलिए यह इंटरनेट से जुड़े बिना भी खुलता है और आपके चलाए संस्करण के चार्ट के बारे में बताता है। चार्ट जो भी मान लेता है, वह सब [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime) पर चार्ट के अपने दस्तावेज़ों में है।

:::cards
- [चार्ट इंस्टॉल करें](#चार्ट-इंस्टॉल-करें): एक वैल्यूज़ फ़ाइल और दो कमांड।
- [अपने डेटा का बैकअप लें](#अपने-डेटा-का-बैकअप-लें): PostgreSQL और ClickHouse, क्लस्टर के बाहर के स्टोरेज में।
- [अपनी कुंजियाँ सँभालकर रखें](#अपनी-कुंजियाँ-सँभालकर-रखें): जिनके बिना आपके बैकअप पढ़े नहीं जा सकते।
- [OneUptime पर बाहर से नज़र रखें](#oneuptime-पर-बाहर-से-नज़र-रखें): कहीं और से जानें कि वह कब रुकता है।
:::

## चार्ट इंस्टॉल करें

उस डोमेन नाम या IP पते के साथ एक `values.yaml` बनाएँ जिसे लोग इस्तेमाल करेंगे, `http://` के बिना:

```yaml title="values.yaml"
host: oneuptime.example.com
```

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

ऊपर का शेड्यूल हर दिन 03:00 बजे PostgreSQL का बैकअप लेता है। CloudNativePG पुराने वॉल्यूम स्नैपशॉट नहीं हटाता, इसलिए जिनकी अब ज़रूरत नहीं, उन्हें खुद हटाएँ।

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

## अगले कदम

:::cards
- [स्व-होस्टिंग गाइड](/docs/installation/self-hosting-guide): खाली क्लस्टर से ऐसे सर्वर तक जो आपको पेज करे।
- [अपग्रेड करना](/docs/installation/upgrading): हर अपग्रेड से पहले बैकअप लें।
- [बैकअप](/docs/installation/backups): एंटरप्राइज़ संस्करण के शेड्यूल किए गए बैकअप।
:::
