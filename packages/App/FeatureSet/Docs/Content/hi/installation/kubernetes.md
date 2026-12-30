# Kubernetes और Helm

Helm चार्ट से अपने Kubernetes क्लस्टर पर OneUptime चलाएँ। यह पेज आपका OneUptime सर्वर खुद देता है, इसलिए यह इंटरनेट से जुड़े बिना भी खुलता है और आपके चलाए संस्करण के चार्ट के बारे में बताता है। चार्ट जो भी मान लेता है, वह सब [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime) पर चार्ट के अपने दस्तावेज़ों में है।

:::cards
- [चार्ट इंस्टॉल करें](#चार्ट-इंस्टॉल-करें): एक वैल्यूज़ फ़ाइल और दो कमांड।
- [अपने डेटा का बैकअप लें](#अपने-डेटा-का-बैकअप-लें): PostgreSQL और ClickHouse, क्लस्टर के बाहर के स्टोरेज में।
- [अपनी कुंजियाँ सँभालकर रखें](#अपनी-कुंजियाँ-सँभालकर-रखें): जिनके बिना आपके बैकअप पढ़े नहीं जा सकते।
- [OneUptime पर बाहर से नज़र रखें](#oneuptime-पर-बाहर-से-नज़र-रखें): कहीं और से जानें कि वह कब रुकता है।
- [समस्या निवारण](#समस्या-निवारण): diagnose.sh, पॉड के लॉग, OneUptime स्वास्थ्य, और सबसे पहले क्या जाँचें।
:::

## चार्ट इंस्टॉल करें

एक `values.yaml` बनाएँ, जिसमें वह डोमेन नाम या IP पता हो जिसे लोग इस्तेमाल करेंगे, `http://` के बिना, और वह आकार जिस पर इसे चलाना है:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` हर पॉड और वॉल्यूम का आकार तय करता है। `small` हर सेवा का एक पॉड चलाता है, एक टीम या ट्रायल के लिए। `medium` हर सेवा के दो पॉड चलाता है, ऑटोस्केलिंग के साथ, प्रोडक्शन के लिए। `scale: auto` के साथ, चार्ट आपके क्लस्टर के नोड देखकर इन दोनों में से चुनता है। [साइज़िंग](/docs/installation/sizing) बताता है कि हर एक कितनी टेलीमेट्री रखता है। `scale` के बिना, हर सेवा थोड़े CPU और मेमोरी के साथ एक पॉड चलाती है, और इंस्टॉल नोट्स बताते हैं कि इससे क्या छूट जाता है। या एक स्क्रिप्ट को अपना क्लस्टर पढ़ने और आपके लिए `values.yaml` लिखने दें: [या configure.sh से इसे लिखवाएँ](#या-configuresh-से-इसे-लिखवाएँ) देखें।

फिर चार्ट इंस्टॉल करें:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**काम कर गया जब** `kubectl get pods` हर पॉड को `Running` दिखाए और वह पता OneUptime खोले। वहाँ से आगे [स्व-होस्टिंग गाइड](/docs/installation/self-hosting-guide) बताती है: HTTPS, एडमिन खाता, और ईमेल, SMS और कॉल।

क्लस्टर के अंदर से जाँचने के लिए `helm test my-oneuptime --logs` चलाएँ। यह OneUptime से पूछता है कि उसमें क्या गड़बड़ है, जैसे कोई डेटाबेस जिस तक वह नहीं पहुँच पाता या कोई माइग्रेशन जो विफल रहा, और हर समस्या को उसके समाधान के साथ दिखाता है। नए सर्वर के जो सेटअप चरण अभी बाकी हैं, जैसे ईमेल और HTTPS, वे सूची में आते हैं और टेस्ट को विफल नहीं करते।

### या configure.sh से इसे लिखवाएँ

`configure.sh` आपका क्लस्टर पढ़ता है, वही सवाल पूछता है जो Docker Compose इंस्टॉलर पूछता है, और चार्ट के लिए टिप्पणियों सहित `values.yaml` लिखता है:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

यह वह पता पूछता है जिसे लोग खोलेंगे; वे OneUptime तक कैसे पहुँचेंगे (चार्ट का अपना लोड बैलेंसर, आपका ingress कंट्रोलर, आपका Gateway, या हर नोड पर एक पोर्ट); HTTPS कहाँ समाप्त होता है (Let's Encrypt के प्रमाणपत्र के साथ चार्ट के गेटवे पर, आपके ingress कंट्रोलर, Gateway या प्रॉक्सी पर, या कहीं नहीं); आकार; यदि आपके अपने डेटाबेस हों तो वे; और क्या कोई GitOps टूल चार्ट इंस्टॉल करता है। हर सवाल वही उत्तर सुझाता है जो पढ़े गए क्लस्टर के अनुकूल हो।

यह `kubectl` के मौजूदा कॉन्टेक्स्ट के क्लस्टर को `kubectl get` से पढ़ता है, और वहाँ कुछ भी नहीं बदलता:

- नोड, यह देखने के लिए कि वे किस क्लाउड पर चल रहे हैं और `scale: auto` उनमें से क्या चुनेगा;
- क्या वहाँ `LoadBalancer` Service को कोई पता मिलता है: किसी क्लाउड के लोड बैलेंसर, MetalLB या Cilium;
- ingress क्लासेस, Gateways और cert-manager के ClusterIssuers;
- StorageClasses: जब कोई डिफ़ॉल्ट न हो, तो यह बताता है और मौजूद विकल्प सुझाता है;
- नेमस्पेस का Pod Security स्तर, और क्या क्लस्टर OpenShift या GKE Autopilot है;
- क्या KEDA या CloudNativePG वहाँ पहले से चल रहे हैं;
- पता किस पर रिज़ॉल्व होता है।

जो मान यह लिखता है, वे एक-एक शब्द में बताते हैं कि लोग OneUptime तक कैसे पहुँचते हैं और TLS कहाँ समाप्त होता है, `exposure` और `tls`, और हर सेटिंग पर एक टिप्पणी होती है। यह उन्हें `helm template` से चार्ट के विरुद्ध जाँचता है, फिर वह `helm upgrade --install` कमांड प्रिंट करता है जो उनके साथ OneUptime इंस्टॉल करता है। यह कोई पासवर्ड नहीं पूछता और किसी फ़ाइल में कोई पासवर्ड नहीं लिखता। आपके अपने डेटाबेस और कोई ऐसा GitOps टूल जो चार्ट को `helm template` से रेंडर करता है, उनके लिए Secrets की ज़रूरत होती है, और उनके लिए यह `oneuptime-secrets.sh` लिखता है, जिसमें पहले इंस्टॉल से पहले एक बार चलाने के लिए `kubectl create secret` कमांड होते हैं।

इसे बिना सवालों के चलाने के लिए, जैसे CI में, `ONEUPTIME_HOST` और कोई भी अन्य उत्तर वेरिएबल के रूप में सेट करें; `bash configure.sh --help` उनकी सूची दिखाता है:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

इसके लिए `kubectl` और `helm`, तथा bash 3.2 या उससे नया संस्करण, जो macOS का `/bin/bash` है, आवश्यक है। यदि कोई पहुँच योग्य क्लस्टर न हो, तो यह केवल आपके उत्तरों के आधार पर मान लिखता है।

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

### अपने इंस्टॉलेशन की जाँच करें

जब कुछ काम न करे, तो `diagnose.sh` ऐसे कंप्यूटर पर चलाएँ जिसका `kubectl` क्लस्टर तक पहुँचता है। यह Helm इंस्टॉलेशन की वैसे ही जाँच करता है जैसे doctor Docker Compose की करता है: हर पॉड और कोई पॉड शुरू क्यों नहीं होता, अटका हुआ अपग्रेड, PostgreSQL, ClickHouse और Valkey, OneUptime अपने बारे में क्या गलत बताता है, वह पता जिसे लोग खोलते हैं और उसका प्रमाणपत्र, और इनग्रेस। यह केवल पढ़ता है, और अंत में बताता है कि उसे क्या मिला, सबसे गंभीर पहले, हर एक अपने समाधान के साथ। हर OneUptime अपनी रिलीज़ की स्क्रिप्ट परोसता है:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

यह रिलीज़ और उसका नेमस्पेस खुद ढूँढ लेता है; जब न ढूँढ सके, तो उन्हें `--namespace` और `--release` से बताएँ। जब तक OneUptime जवाब नहीं देता, स्क्रिप्ट `https://oneuptime.com/install/diagnose` से डाउनलोड करें: वह नवीनतम रिलीज़ की है, और पिछली रिलीज़ की भी जाँच करती है। जब कुछ ठीक करना हो, तो यह `1` के साथ बाहर निकलता है, और जब कोई जाँच नहीं चला सका, तो `2` के साथ।

### bash के बिना जाँचें

bash के बिना किसी कंप्यूटर पर, Windows सहित, [OneUptime CLI](/docs/cli/index) केवल `kubectl` से रिलीज़ की जाँच करता है:

```bash
oneuptime doctor --kubernetes
```

यह रिलीज़ और उसका नेमस्पेस वैसे ही ढूँढता है जैसे `diagnose.sh` ढूँढता है, और `--namespace`, `--release`, `--context`, `--logs` और `--json` भी वैसे ही लेता है। यह पहले उन चीज़ों की जाँच करता है जो सबसे पहले गड़बड़ होती हैं, उन्हीं id के साथ जो `diagnose.sh` अपने निष्कर्षों को देता है, और उन्हीं exit code के साथ: हर पॉड और कोई पॉड शुरू क्यों नहीं होता, नोड, अपग्रेड का migrate Job, वॉल्यूम, ऑटोस्केलिंग, चार्ट को आपकी values में क्या मिला, OneUptime अपने बारे में क्या गलत बताता है, और वह पता जिसे लोग खोलते हैं, आपके कंप्यूटर से। `diagnose.sh` डेटाबेस की जाँच उनके पॉड के अंदर से, संसाधन उपयोग और इनग्रेस की जाँच भी करता है, और सपोर्ट बंडल लिखता है।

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

ऊपर का शेड्यूल हर दिन 03:00 बजे PostgreSQL का बैकअप लेता है। CloudNativePG पुराने वॉल्यूम स्नैपशॉट नहीं हटाता, इसलिए जिनकी अब ज़रूरत नहीं, उन्हें खुद हटाएँ। [आपदा रिकवरी](/docs/installation/disaster-recovery) बताता है कि हर तरीका कितना खो सकता है, और रीस्टोर का अभ्यास कैसे करें।

### OneUptime को अपने बैकअप के बारे में बताएँ

OneUptime आपके स्नैपशॉट तब तक नहीं देख सकता जब तक वे उसे न बताएँ। अपने बैकअप टूल से हर बैकअप पूरा होने पर यह कमांड चलवाएँ, और विफल बैकअप के लिए `succeeded` की जगह `failed` लिखें:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

कमांड OneUptime के app पॉड में चलती है, जिसके पास क्लस्टर कुंजी है, और OneUptime को बताती है कि अभी-अभी एक बैकअप पूरा हुआ। इसे वहाँ चलाएँ जहाँ से `kubectl` आपके क्लस्टर तक पहुँचता है।

कमांड यह भी बता सकती है कि बैकअप कितना बड़ा था, `--size-bytes` से, और वह कब पूरा हुआ, `--finished-at` से, जैसे `--finished-at 2026-12-04T03:00:00Z`। `--finished-at` के बिना, OneUptime कमांड चलने का समय लेता है।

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

किसी और टूल के साथ, अपने बैकअप चलाने वाली स्क्रिप्ट के अंत में यह कमांड रखें, ताकि विफल बैकअप भी यह बताए:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

अगर आपके बैकअप यह कमांड नहीं चला सकते, तो इसके बजाय बैकअप वाले आइटम पर **इस सर्वर का बैकअप होता है** पर क्लिक करें, और OneUptime आपकी बात मान लेता है।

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

अगर मॉनिटर का प्रोजेक्ट [हर अनुरोध पर सीक्रेट माँगता है](/docs/monitor/incoming-request-monitor#हर-अनुरोध-पर-सीक्रेट-अनिवार्य-करें), या कोई दूसरी सेवा bearer टोकन माँगती है, तो वह सीक्रेट भी सेट करें। फिर हर अनुरोध उसे `Authorization: Bearer` के रूप में साथ ले जाता है, और किसी दूसरे पते को वह नहीं भेजा जाता:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

सीक्रेट के बिना, या ग़लत सीक्रेट के साथ, ऐसा प्रोजेक्ट `401` जवाब देता है, और **OneUptime स्वास्थ्य** यह बताता है।

URL में मॉनिटर की कुंजी होती है, इसलिए चार्ट उसे, सीक्रेट की तरह, एक Secret में रखता है, और OneUptime के पॉड दोनों को वहीं से पढ़ते हैं। इसकी जगह अपना कोई Secret इस्तेमाल करने के लिए, उसमें URL को `heartbeatUrl` कुंजी के नीचे और सीक्रेट को, अगर हो, `heartbeatSecret` के नीचे रखें। फिर केवल उस Secret का नाम दें:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

साथ ही एक HTTP मॉनिटर को `https://<host>/status/health` पर लगाएँ। यह `200` देता है जब तक **OneUptime स्वास्थ्य** पर कुछ ठीक करने को न हो, और `503` जब कुछ ठीक करना हो, या जब OneUptime बता न सके। इसे साइन-इन की ज़रूरत नहीं, इसलिए यह `ok`, `degraded` या `unknown` से ज़्यादा कुछ नहीं बताता। `/status/database`, `/status/global-cache` और `/status/analytics-database` तब तक `200` देते हैं जब तक PostgreSQL, Valkey और ClickHouse जवाब देते हैं।

## समस्या निवारण

[`diagnose.sh`](#अपने-इंस्टॉलेशन-की-जाँच-करें) से शुरू करें, ऐसे कंप्यूटर पर जिसका `kubectl` क्लस्टर तक पहुँचता है। यह पॉड, डेटाबेस, वॉल्यूम, इनग्रेस और वह पता जिसे लोग खोलते हैं, जाँचता है, फिर बताता है कि OneUptime अपने बारे में क्या गलत बताता है, हर एक अपने समाधान और अपनी गाइड के लिंक के साथ:

```bash
bash diagnose.sh
```

Admin Dashboard यही निष्कर्ष **OneUptime स्वास्थ्य** में सबसे ऊपर सूचीबद्ध करता है, और [OneUptime स्वास्थ्य](/docs/self-hosted/oneuptime-health) हर एक को समझाता है, उन कमांड के साथ जो उसकी पुष्टि करती हैं और उसे ठीक करती हैं। `helm test my-oneuptime --logs` क्लस्टर के अंदर से OneUptime से उन्हें पूछता है, बिना कुछ डाउनलोड किए।

OneUptime के हर पॉड ने पिछले एक घंटे में जो त्रुटियाँ लॉग कीं, उन्हें भी देखने के लिए, हर पंक्ति उसके पॉड और समय के साथ, `--logs` जोड़ें। `--since` और पीछे तक पढ़ता है, और `--component` एक कंपोनेंट के पॉड पढ़ता है, जैसे nginx के:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

यह हर रेप्लिका और हर कंटेनर पढ़ता है, init कंटेनर भी, और जो कंटेनर रीस्टार्ट हुआ, उसका रीस्टार्ट से पहले का रन भी, जिसका लॉग बताता है कि वह क्यों रुका। हर कंपोनेंट अपनी आख़िरी 10 त्रुटियाँ और उनकी कुल संख्या दिखाता है। स्क्रिप्ट के बिना, `kubectl` वही लॉग पढ़ता है, क्योंकि OneUptime के हर पॉड पर `appname=oneuptime` लेबल होता है:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

लेबल के साथ, `kubectl logs` हर लॉग की केवल आख़िरी 10 पंक्तियाँ पढ़ता है, जब तक `--tail=-1` कुछ और न कहे, और शुरू हो रहे पहले पॉड पर रुक जाता है, जब तक `--ignore-errors` कुछ और न कहे।

### चार्ट किन बातों की चेतावनी देता है

`helm install` और `helm upgrade` आपकी वैल्यू के बारे में चार्ट की चेतावनियों के साथ ख़त्म होते हैं: आने वाला ईमेल जो अस्वीकार होता है, सेटिंग्स जो अब कैश तक नहीं पहुँचतीं, आपके इनग्रेस कंट्रोलर को बायपास करके अंदर आने का दूसरा रास्ता, ऑटोस्केलिंग जो काम नहीं कर सकती, और भी बहुत कुछ। CI लॉग में वे स्क्रॉल होकर निकल जाती हैं, और Argo CD और Flux उन्हें कभी नहीं दिखाते। चार्ट उन्हें ConfigMap `<release>-chart-findings` में भी लिखता है, जिसे app पॉड माउंट करते हैं: **OneUptime स्वास्थ्य** हर चेतावनी को उसके समाधान के साथ सूचीबद्ध करता है, और `diagnose.sh` उन्हें बाकी सब से पहले छापता है।

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

हर चेतावनी जिस वैल्यू का नाम लेती है, उसे अपनी Helm वैल्यू में बदलें और `helm upgrade` चलाएँ, या Argo CD में एप्लिकेशन सिंक करें: चार्ट के उसके बिना रेंडर होते ही चेतावनी चली जाती है। जब **OneUptime स्वास्थ्य** कहे कि वह उन्हें पढ़ नहीं सका, तो `helm upgrade` या सिंक फिर से चलाएँ, ताकि चार्ट ConfigMap फिर से लिखे।

### पॉड तैयार नहीं हैं

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** किसी नोड के पास उतना CPU या मेमोरी नहीं है जितना पॉड माँगता है, या उसका वॉल्यूम क्लेम बाउंड नहीं है। `kubectl describe pod` बताता है कि कौन-सा।
- **Running, लेकिन तैयार नहीं:** शुरू होते समय, app, वर्कर, टेलीमेट्री राइटर और इंजेस्ट का हर पॉड तब तक प्रतीक्षा करता है जब तक PostgreSQL जवाब न दे, ताकि Kubernetes उसे रीस्टार्ट न करे। उसका लॉग बताता है कि वह क्यों प्रतीक्षा कर रहा है, जैसे ऐसा पासवर्ड जिसे डेटाबेस अस्वीकार करता है। पंक्ति जो बताती है, उसे अपनी Helm वैल्यू में ठीक करें, फिर `helm upgrade` चलाएँ। कोई पॉड ClickHouse या Valkey की प्रतीक्षा नहीं करता: जब उनमें से कोई जवाब नहीं देता, तो पॉड का लॉग और **OneUptime Health** यह बताते हैं। अपग्रेड के बाद, नए पॉड रिलीज़ के माइग्रेशन की भी प्रतीक्षा करते हैं: [migrate Job विफल हुआ](#migrate-job-विफल-हुआ) देखें।
- **CrashLoopBackOff:** पिछले रीस्टार्ट से पहले के रन का लॉग बताता है कि वह क्यों रुका, और `diagnose.sh` कंटेनर का नाम, उसका पिछला रन कैसे ख़त्म हुआ और उस रन के लॉग की पहली त्रुटि वाली पंक्ति बताता है। `kubectl describe pod` में `OOMKilled` का मतलब है कि उसे ज़्यादा मेमोरी चाहिए: अपनी Helm वैल्यू में उसके सेक्शन में `resources.limits.memory` बढ़ाएँ, फिर `helm upgrade` चलाएँ।
- **ImagePullBackOff:** क्लस्टर इमेज पुल नहीं कर सकता। जाँचें कि उसके नोड रजिस्ट्री तक पहुँचते हैं।

app के पॉड अपने लॉग में किसकी प्रतीक्षा करते हैं:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### migrate Job विफल हुआ

चार्ट के डिफ़ॉल्ट `migrate.hook: false` के साथ, `helm upgrade` तुरंत लौट आता है: migrate Job नई रिलीज़ के डेटाबेस माइग्रेशन बैकग्राउंड में लागू करता है, और नए पॉड, तैयार हुए बिना, उनकी प्रतीक्षा करते हैं, जबकि पुराने पॉड सेवा देते रहते हैं। `migrate.hook: true` के साथ, `helm upgrade` Job की प्रतीक्षा करता है, और उसके विफल होने पर विफल हो जाता है। `diagnose.sh` बताता है जब Job विफल हुआ हो, उसके लॉग के अंत के साथ, या 15 मिनट से ज़्यादा चल चुका हो। उसका लॉग पढ़ें:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

लॉग जो बताता है उसे ठीक करें, फिर माइग्रेशन फिर से चलाएँ, जैसा [माइग्रेशन फिर से चलाएँ](/docs/installation/upgrading#माइग्रेशन-फिर-से-चलाएँ) दिखाता है।

### पता नहीं खुलता, या उसके प्रमाणपत्र पर भरोसा नहीं होता

`diagnose.sh` उस पते को, जिसे लोग खोलते हैं, क्लस्टर के अंदर से और आपके कंप्यूटर से आज़माता है, और बताता है कि उसे क्या मिला। फिर देखें कि OneUptime के सामने क्या है:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

आपके अपने इनग्रेस कंट्रोलर (`ingress.enabled`) के साथ, जाँचें कि Ingress का एक पता है और उसका होस्ट आपका `host` है। cert-manager के साथ, `kubectl describe certificate` बताता है कि कोई प्रमाणपत्र जारी या रिन्यू क्यों नहीं हुआ। [HTTPS चालू करें](/docs/installation/self-hosting-guide#https-चालू-करें) हर तरीका बताता है।

### कोई वॉल्यूम भर गया है

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

अपनी Helm वैल्यू में वॉल्यूम का आकार बढ़ाएँ, `postgresql.primary.persistence.size` या `clickhouse.persistence.size`, फिर `helm upgrade` चलाएँ: जहाँ उसकी स्टोरेज क्लास अनुमति देती है, वहाँ चार्ट क्लेम को उसी जगह बढ़ाता है। OneUptime स्वास्थ्य के **ClickHouse** पेज पर स्वचालित सफ़ाई ClickHouse की डिस्क को भरने से रोकती है।

### बैकग्राउंड जॉब नहीं चलते

`app` पॉड बैकग्राउंड जॉब चलाते हैं, जब तक `worker.enabled` उन्हें `my-oneuptime-worker` पॉड में न ले जाए। जब तक कोई पॉड किसी क्यू के जॉब नहीं लेता, पेजिंग और सूचनाएँ प्रतीक्षा करती हैं:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[जब कोई सर्वर क्यू पर काम नहीं करता](/docs/self-hosted/architecture#जब-कोई-सर्वर-क्यू-पर-काम-नहीं-करता) बताता है कि उन्हें फिर से कैसे लिया जाए।

### लाइव अपडेट ब्राउज़र तक नहीं पहुँचते

पेज `/realtime/socket` के WebSocket से, या जहाँ WebSocket नहीं खुल सकता वहाँ long-polling से, अपने आप अपडेट होते हैं। चार्ट का गेटवे दोनों को आगे भेजता है, और हर पेज के long-polling अनुरोधों को एक ही app पॉड पर रखता है। अपने खुद के इनग्रेस कंट्रोलर के पीछे, जाँचें कि:

- Ingress गेटवे की ओर इशारा करता है, जैसा वह तब तक करता है जब तक आप `ingress.serviceName` सेट न करें;
- कंट्रोलर `Upgrade` और `Connection` हेडर आगे भेजता है: ingress-nginx और Traefik डिफ़ॉल्ट रूप से ऐसा करते हैं;
- कंट्रोलर किसी कनेक्शन को एक मिनट से ज़्यादा खुला रखता है। `ingress.className: nginx` के साथ चार्ट 300 सेकंड के टाइमआउट सेट करता है। किसी दूसरे कंट्रोलर के लिए, `ingress.annotations` में उसके read और send टाइमआउट 60 सेकंड से ऊपर सेट करें, फिर `helm upgrade` चलाएँ।

**OneUptime स्वास्थ्य** के ऊपर का हिस्सा आपके ब्राउज़र से लाइव अपडेट की जाँच करता है, और बताता है कि उन्हें किसने रोका।

## अगले कदम

:::cards
- [स्व-होस्टिंग गाइड](/docs/installation/self-hosting-guide): खाली क्लस्टर से ऐसे सर्वर तक जो आपको पेज करे।
- [अपग्रेड करना](/docs/installation/upgrading): हर अपग्रेड से पहले बैकअप लें।
- [बैकअप](/docs/installation/backups): एंटरप्राइज़ संस्करण के शेड्यूल किए गए बैकअप।
- [OneUptime को स्थानांतरित करें](/docs/installation/move): Docker Compose या किसी दूसरे क्लस्टर से, आपके डेटा और आपकी कुंजियों के साथ।
:::
