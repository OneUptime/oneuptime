# कस्टम प्रोब

कस्टम प्रोब एक छोटा एजेंट है जिसे आप अपने नेटवर्क के अंदर चलाते हैं। यह उन मॉनिटर की जाँच करता है जिनमें आप इसे जोड़ते हैं, जैसे आंतरिक वेबसाइटें, API और आपके फ़ायरवॉल के पीछे के सर्वर, और नतीजे OneUptime को भेजता है। यह केवल HTTPS पर बाहर की ओर कनेक्शन खोलता है, इसलिए आपके नेटवर्क में किसी चीज़ को इंटरनेट से आने वाले कनेक्शन स्वीकार नहीं करने पड़ते। प्रोब, एजेंट, कलेक्टर और Runner में से चुनने के लिए [कौन-सा इस्तेमाल करें?](/docs/introduction/which-one#प्रोब-एजेंट-कलेक्टर-या-runner) देखें।

:::cards
- [यह कैसे काम करता है](#यह-कैसे-काम-करता-है): प्रोब क्या करता है, और OneUptime को कैसे पता चलता है कि वह चल रहा है।
- [प्रोब इंस्टॉल करें](#प्रोब-इंस्टॉल-करें): इसे OneUptime में बनाएँ, Docker, Docker Compose या Kubernetes से चलाएँ, और मॉनिटर में जोड़ें।
- [एनवायरनमेंट वेरिएबल](#एनवायरनमेंट-वेरिएबल): प्रोब जो भी सेटिंग पढ़ता है, उसके डिफ़ॉल्ट मान के साथ।
- [डिस्कनेक्ट हुए प्रोब की जाँच](#डिस्कनेक्ट-हुए-प्रोब-की-जाँच): पता करें कि प्रोब के OneUptime को भेजे अनुरोध कहाँ रुकते हैं।
:::

## यह कैसे काम करता है

```mermaid title="कस्टम प्रोब क्या करता है"
sequenceDiagram
    participant P as कस्टम प्रोब
    participant O as OneUptime
    P->>O: मैं चल रहा हूँ<br/>(हर मिनट)
    P->>O: मेरे कौन-से मॉनिटर<br/>जाँच के लिए तैयार हैं?
    O-->>P: जाँचने वाले मॉनिटर
    Note over P: आपके नेटवर्क में<br/>हर एक की जाँच
    P->>O: नतीजे भेजें
    Note over O: स्थिति अपडेट करता है,<br/>घटना या अलर्ट खोलता है
```

- **प्रोब बाहर की ओर कनेक्ट करता है।** हर अनुरोध प्रोब से `ONEUPTIME_URL` तक HTTPS पर जाता है। आपके नेटवर्क के बाहर से किसी चीज़ को प्रोब तक पहुँचने की ज़रूरत नहीं है।
- **यह केवल अपने मॉनिटर की जाँच करता है।** प्रोब OneUptime से उन मॉनिटर के बारे में पूछता है जिनमें वह जोड़ा गया है, हर एक की जाँच तब करता है जब उसका समय होता है, और नतीजा वापस भेजता है। मॉनिटर की स्थिति बदलती है या नहीं, यह OneUptime नतीजों के आधार पर तय करता है।
- **OneUptime देखता रहता है कि यह चल रहा है।** प्रोब का हर अनुरोध उसके चलने का संकेत माना जाता है, और प्रोब हर मिनट कम से कम एक अनुरोध भेजता है। लगभग तीन मिनट तक कोई अनुरोध न आने पर प्रोब **डिस्कनेक्टेड** दिखाता है, और उसके स्वामियों को सूचना जाती है। जिस प्रोब का कोई स्वामी नहीं होता, वह प्रोजेक्ट स्वामियों को सूचित करता है। किसी भी आउटेज की तरह सूचना पाने के लिए, लौटने तक एक ही घटना के साथ, एक [प्रोब स्थिति मॉनिटर](/docs/monitor/probe-status-monitor) जोड़ें: प्रोब के पेज पर **इस प्रोब की निगरानी करें** एक बनाता है।

## शुरू करने से पहले

- **OneUptime Cloud पर Growth प्लान।** प्रोब बनाने के लिए इसकी ज़रूरत होती है। सेल्फ़-होस्टेड इंस्टॉलेशन पर कोई प्लान सीमा नहीं होती।
- **प्रोब बनाने की अनुमति।** यह प्रोजेक्ट स्वामियों, प्रोजेक्ट एडमिन और प्रोजेक्ट सदस्यों के पास होती है, और हर उस व्यक्ति के पास भी जिसकी भूमिका प्रोब बनाने देती है।
- **उस नेटवर्क में एक मशीन जिसकी आप निगरानी करना चाहते हैं।** इसमें Docker, Docker Compose या Kubernetes, प्रोब जिन सेवाओं की जाँच करेगा उन तक रूट, और `ONEUPTIME_URL` तक बाहर जाने वाला HTTPS होना चाहिए। इंटरनेट तक बाहर जाने वाला HTTPS वैकल्पिक है: [जब किसी प्रोब की इंटरनेट पहुँच चली जाए](#जब-किसी-प्रोब-की-इंटरनेट-पहुँच-चली-जाए) देखें।

## प्रोब इंस्टॉल करें

:::steps
### प्रोब बनाएँ

**मॉनिटर → सेटिंग्स → प्रोब** खोलें और **प्रोब बनाएँ** पर क्लिक करें। इसे **नाम** और **विवरण** दें: दोनों ज़रूरी हैं। **और फ़ील्ड** में **प्रोब लोगो** , **नए मॉनिटर में जोड़ें** , जिससे हर नया मॉनिटर इस प्रोब को चुने हुए शुरू होता है, और **लेबल** हैं।

सेल्फ़-होस्टेड OneUptime पर, कोई मास्टर एडमिन इसके बजाय Admin Dashboard में **सेटिंग्स > वैश्विक प्रोब** के अंतर्गत एक ग्लोबल प्रोब बना सकता है, जिसे हर प्रोजेक्ट इस्तेमाल कर सकता है। वहाँ **और फ़ील्ड** के अंतर्गत **नए मॉनिटर में जोड़ें** शुरू से चालू रहता है: नए मॉनिटर इस प्रोब के चुने हुए होने के साथ शुरू होते हैं, सिवाय उस प्रोजेक्ट के जिसने इस पेज पर **नए मॉनिटर में ग्लोबल प्रोब जोड़ें** बंद किया है। जो मॉनिटर पहले से हैं, उन पर प्रोब लगाने के लिए, उसके मेनू में **मौजूदा मॉनिटर में जोड़ें** चुनें, जो प्रोब जोड़ने से पहले बताता है कि वे कितने मॉनिटर हैं। यह उसे हर उस मॉनिटर में जोड़ता है जिसकी जाँच कोई प्रोब करता है, पर उन प्रोजेक्ट में नहीं, और किसी नेटवर्क डिवाइस के लिए बने मॉनिटर में नहीं, जो अपने डिवाइस का प्रोब रखता है। जिस मॉनिटर से किसी ने प्रोब हटाया था, उसे वह फिर से मिल जाता है।

### इसकी ID और कुंजी कॉपी करें

कनेक्ट करने के लिए प्रोब को अपनी ID और कुंजी चाहिए। इन्हें कॉपी करने के लिए **कस्टम प्रोब** टेबल में प्रोब का मेन्यू खोलें और **आईडी और कुंजी दिखाएँ** चुनें। जो भी टेबल देख सकता है वह प्रोब की ID कॉपी कर सकता है; इसकी कुंजी केवल प्रोजेक्ट स्वामियों और प्रोजेक्ट एडमिन को दिखती है, जिन्हें **आईडी और कुंजी दिखाएँ** दिखता है जबकि बाकी लोगों को **ID दिखाएँ** दिखता है।

प्रोजेक्ट स्वामी और प्रोजेक्ट एडमिन प्रोब पर क्लिक भी कर सकते हैं: उसके पेज पर **Set up your Custom Probe** कार्ड Docker कमांड दिखाता है जिसमें ID और कुंजी पहले से भरी होती हैं।

### प्रोब चलाएँ

इसे चुनी हुई मशीन पर प्रोब की ID और कुंजी के साथ चलाएँ। अगर आप OneUptime खुद होस्ट करते हैं, तो `ONEUPTIME_URL` को `https://oneuptime.com` की जगह अपने इंस्टॉलेशन के URL पर सेट करें।

हर OneUptime अपनी रिलीज़ की इंस्टॉल स्क्रिप्ट ख़ुद देता है: नीचे दिया कमांड उसे `https://oneuptime.com` से डाउनलोड करता है, इसलिए सेल्फ़-होस्टेड OneUptime पर इस पते को अपने URL से बदलें। इंस्टॉल स्क्रिप्ट पहले `install.sh` के रूप में सहेजी जाती है, ताकि आप उसे चलाने से पहले पढ़ सकें।

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

फिर इसे `docker compose up -d` से शुरू करें।
@tab Kubernetes
प्रोब की कुंजी पहले एक Secret में रखें, ताकि Deployment उसे अपने पास न रखे:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

फिर इसे `kubectl apply -f oneuptime-probe.yaml` से लागू करें।
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

होस्ट नेटवर्किंग (`--network host`, `network_mode: host`) से प्रोब होस्ट का अपना नेटवर्क इस्तेमाल करता है, IPv6 समेत। होस्ट नेटवर्किंग के बिना चलाने से पहले [IPv6 गंतव्यों की निगरानी](#ipv6-गंतव्यों-की-निगरानी) पढ़ें।

हर सेटअप प्रोब के क्रैश होने के बाद और उसके होस्ट के रीस्टार्ट होने के बाद उसे फिर से शुरू करता है: Docker और Docker Compose `unless-stopped` रीस्टार्ट पॉलिसी से, जिसे इंस्टॉल स्क्रिप्ट भी सेट करती है, और Kubernetes अपने Deployment से। किसी पुरानी कमांड से, `--restart` के बिना, शुरू किया गया प्रोब रीबूट के बाद रुका रहता है: `docker update --restart unless-stopped oneuptime-probe` से उसे यह पॉलिसी दें।

हर सेटअप प्रोब को उस रिलीज़ की इमेज से शुरू करता है जो यह OneUptime चलाता है, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, जैसा इंस्टॉल स्क्रिप्ट और प्रोब के पेज की कमांड करती हैं, ताकि OneUptime प्रोब को जो भी जाँच सौंपे, वह उसे चला सके। ये डॉक्स उस OneUptime की रिलीज़ बताते हैं जो इन्हें परोसता है: सेल्फ़-होस्टेड OneUptime पर, इन्हें वहीं खोलें, या प्रोब के पेज से कमांड कॉपी करें।

होस्ट नेटवर्किंग के बिना, जैसे ऊपर वाले Kubernetes Deployment में या ब्रिज नेटवर्क पर Docker के साथ, प्रोब की जाँचें होस्ट के अपने पते से मशीन से बाहर जाती हैं, जिसे प्रोब अपने कंटेनर के अंदर से नहीं देख सकता। `PROBE_HOST_IP_ADDRESSES` उसे यह पता बताता है, ताकि [सुरक्षा इवेंट](/docs/telemetry/security-events) प्रोब की पोलिंग, डिस्कवरी और मॉनिटर जाँचों को उसका अपना काम पहचानें। Kubernetes Deployment इसे `status.hostIPs` से सेट करता है, जिसमें डुअल-स्टैक नोड के दोनों पते होते हैं; 1.29 से पुराने Kubernetes पर `status.hostIP` इस्तेमाल करें। Docker ब्रिज नेटवर्क पर होस्ट का पता खुद दें, जैसे `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`।

Kubernetes Deployment `enableServiceLinks: false` भी सेट करता है। वरना Kubernetes प्रोब को उसके नेमस्पेस की हर Service के लिए एक वेरिएबल देता है, और `redis`, `database` या `clickhouse` नाम की Service उसे किसी OneUptime सेटिंग के नाम से `REDIS_PORT=tcp://10.96.12.7:6379` जैसा मान दे देती है: प्रोब उसे अनदेखा करता है और अपने लॉग में यह बताता है। जब `/status/live` जवाब देना बंद करता है तो Kubernetes प्रोब को रीस्टार्ट करता है, और जब `/status/ready` बताता है कि वह OneUptime से जुड़ गया है, तब उसे तैयार गिनता है।

यह सिंथेटिक मॉनिटर को छोड़कर हर तरह के मॉनिटर चलाता है। उनके लिए प्रोब को अपने बगल में एक `browser-runner` चाहिए, जिसे इंस्टॉल स्क्रिप्ट साथ में शुरू कर देती है: [सिंथेटिक मॉनिटर चलाएँ](#सिंथेटिक-मॉनिटर-चलाएँ) देखें।

### जाँचें कि यह कनेक्ट होता है

एक-दो मिनट में **कस्टम प्रोब** टेबल में प्रोब की **स्थिति** **कनेक्टेड** दिखाती है। अगर यह अब भी **डिस्कनेक्टेड** है, तो प्रोब के लॉग में कारण लिखा होता है: [डिस्कनेक्ट हुए प्रोब की जाँच](#डिस्कनेक्ट-हुए-प्रोब-की-जाँच) देखें।

### प्रोब से किसी मॉनिटर की जाँच करवाएँ

प्रोब केवल उन मॉनिटर की जाँच करता है जिनमें वह जोड़ा गया है। नया मॉनिटर अपने प्रोब **मॉनिटर बनाएं** के **प्रोब और अंतराल** चरण में चुनता है। पहले से मौजूद मॉनिटर के लिए उसे खोलें और **कॉन्फ़िगरेशन → प्रोब और अंतराल** पर जाएँ। इस पेज पर तीन कार्ड हैं:

- **निगरानी अंतराल** : मॉनिटर का हर प्रोब कितनी बार इसकी जाँच करता है। अंतराल चुनें और वह तुरंत सेव हो जाता है। Synthetic, Custom Code और SSL प्रमाणपत्र मॉनिटर के लिए 5 मिनट या उससे लंबे अंतराल दिए जाते हैं; जो मॉनिटर पहले से छोटे अंतराल पर है, या API से तय किए गए शेड्यूल पर है, वह उसे बनाए रखता है और सूची में दिखाता है।
- **प्रोब** : **प्रोब जोड़ें** पर क्लिक करें और अपना कस्टम प्रोब चुनें। किसी प्रोब से इस मॉनिटर की जाँच बंद करवाने के लिए, पंक्ति के मेन्यू में **संपादित करें** से उसे बंद करें, या पंक्ति हटा दें।
- **प्रोब सहमति** : मॉनिटर की स्थिति बदलने से पहले उसके कितने प्रोब को एक ही नतीजा दिखना चाहिए, जो वाक्य "जब ... प्रोब सहमत हों, तब इस मॉनिटर की स्थिति बदलें" में भरा जाता है। सभी के लिए बॉक्स खाली छोड़ें। केवल चालू और कनेक्टेड प्रोब हिस्सा लेते हैं, इसलिए उससे बड़ी संख्या का मतलब भी सभी है। जो प्रोब 15 मिनट या उससे ज़्यादा समय से इस मॉनिटर की जाँच नहीं कर पाया है, जैसे Synthetic मॉनिटर के लिए बिना ब्राउज़र वाला प्रोब, वह मॉनिटर की फिर से जाँच करने तक हिस्सा नहीं लेता। बॉक्स छोड़ने या **Enter** दबाने पर संख्या सेव होती है।

जिन मॉनिटर की जाँच प्रोब नहीं करते (मैनुअल, आने वाले अनुरोध, आने वाला ईमेल, सर्वर, नेटवर्क डिवाइस और टेलीमेट्री मॉनिटर), उनका प्रोब और अंतराल पेज नहीं होता।
:::

> [!TIP]
> जिस प्रोब को निजी पतों की जाँच करनी है, जैसे `http://10.0.0.5/health`, उसे `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` चाहिए। जब तक आप अनुमति नहीं देते, प्रोब निजी पतों को अस्वीकार करते हैं: [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access) देखें। यदि आपको होस्ट पोर्ट पर पैसिव Syslog या फ़्लो कलेक्शन नहीं चाहिए, तो `PROBE_SYSLOG_RECEIVER_ENABLED=false` और `PROBE_NETFLOW_RECEIVER_ENABLED=false` सेट करें (या अपने सर्वर की `/install/probe` स्क्रिप्ट उपयोग करें, जो उन्हें डिफ़ॉल्ट रूप से बंद रखती है)।

## सिंथेटिक मॉनिटर चलाएँ

प्रोब के पास अपना कोई ब्राउज़र नहीं होता। [सिंथेटिक मॉनिटर](/docs/monitor/synthetic-monitor) उसके बगल के दूसरे कंटेनर `browser-runner` (`oneuptime/browser-runner`) में चलते हैं, जिसमें Chromium और Firefox होते हैं। इसके बिना प्रोब बाकी हर तरह के मॉनिटर जाँचता है, लेकिन जिस सिंथेटिक मॉनिटर को कोई और प्रोब नहीं जाँचता, उसकी जाँच होती ही नहीं: उसका पेज यह बताता है, और उसके स्वामियों को एक बार बताया जाता है। इंस्टॉल स्क्रिप्ट प्रोब के बगल में एक `browser-runner` शुरू करती है। बाकी तरीकों से प्रोब को इस तरह सेट करें:

:::tabs
@tab Docker
`browser-runner` शुरू करें:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

फिर `docker rm -f oneuptime-probe` से प्रोब को हटाएँ, और उसे तीन और पंक्तियों के साथ दोबारा चलाएँ:

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

फिर `docker compose up -d` से दोनों को शुरू करें।
@tab Kubernetes
`oneuptime-probe.yaml` में `browser-runner` को प्रोब के पॉड में जोड़ें, और ये पंक्तियाँ प्रोब के अपने कंटेनर में:

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

फिर इसे `kubectl apply -f oneuptime-probe.yaml` से लागू करें। 2Gi की मेमोरी सीमा के साथ `browser-runner` एक समय में एक सिंथेटिक जाँच चलाता है: [सिंथेटिक मॉनिटर](/docs/monitor/synthetic-monitor#सीमाएँ) बताता है कि एक साथ ज़्यादा जाँचों के लिए क्या चाहिए।
@tab install.sh
इंस्टॉल स्क्रिप्ट दोनों को शुरू करती है। OneUptime 18.8 से पहले इंस्टॉल किए गए प्रोब के लिए, उसी ID और कुंजी के साथ `install.sh` फिर से चलाएँ: यह `browser-runner` जोड़ती है और प्रोब की `.env` की सेटिंग्स बनाए रखती है।
:::

`browser-runner` सिर्फ़ `127.0.0.1` पर सुनता है, और कोई जाँच सिर्फ़ उस कुंजी के साथ लेता है जिसे वह हर बार शुरू होने पर साझा फ़ोल्डर में लिखता है, इसलिए प्रोब के अलावा कोई उसका इस्तेमाल नहीं करता। वह प्रोब के यूज़र `65532` के रूप में चलता है, ताकि प्रोब कुंजी पढ़ सके।

अगर पोर्ट 4100 किसी और प्रोग्राम के पास है, जैसे उस सर्वर पर जो खुद OneUptime चलाता है, तो `browser-runner` पर `PORT` को किसी खाली पोर्ट पर सेट करें, और वही पोर्ट `PROBE_BROWSER_RUNNER_URL` में दें। इंस्टॉल स्क्रिप्ट `PROBE_BROWSER_RUNNER_PORT` लेती है। अगर प्रोब [प्रॉक्सी से](#प्रॉक्सी-से-कनेक्ट-करना) जाता है, तो `browser-runner` को वही `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` और `NO_PROXY` दें: उसके ब्राउज़र भी प्रॉक्सी से जाते हैं।

:::details Docker Compose पर दूसरा ग्लोबल प्रोब
Docker Compose एक `browser-runner` शुरू करता है, `probe-1` के लिए। अगर आप `docker-compose.base.yml` का `probe-2` भी चलाते हैं, तो `docker-compose.override.yml` में उसे अपना अलग `browser-runner` दें, फिर `npm start` चलाएँ:

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## प्रोब को Ping करने के लिए क्या चाहिए

प्रोब की इमेज उपयोगकर्ता `65532` के रूप में चलती है, root के रूप में नहीं। Docker, और ज़्यादातर कंटेनर रनटाइम के साथ Kubernetes, कंटेनर को `NET_RAW` क्षमता देते हैं, और इमेज उसे `ping`, नेटवर्क खोज और पैकेट कैप्चर को सौंपती है। ऊपर दी गई किसी कमांड से शुरू किए गए प्रोब को और कुछ नहीं चाहिए।

जो प्रोब Ping नहीं कर सकता, वह अपने पेज पर **स्व-जाँच** के अंतर्गत कारण के साथ यह बताता है। उसे इनमें से एक चाहिए:

- **`NET_RAW` क्षमता।** इसे Docker में `--cap-add NET_RAW`, Docker Compose में `cap_add` या Kubernetes में `securityContext.capabilities.add` से जोड़ें। 26 से पहले की Docker रिलीज़ के साथ `no-new-privileges` हटा दें: यह root के अलावा हर उपयोगकर्ता से क्षमता को दूर रखता है।
- **ऐसा `net.ipv4.ping_group_range` जिसमें उसका उपयोगकर्ता शामिल हो।** होस्ट नेटवर्किंग में होस्ट का मान गिना जाता है: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`। Kubernetes में इसे प्रोब के पॉड के `securityContext.sysctls` में सेट करें। यह Ping और IP मॉनिटर और खोज के लिए काफ़ी है, पैकेट कैप्चर के लिए नहीं।

1024 से नीचे के पोर्ट पर रिसीवर को, जैसे SNMP ट्रैप के लिए UDP 162, इसी तरह `NET_BIND_SERVICE` क्षमता चाहिए, या ऐसा `net.ipv4.ip_unprivileged_port_start` जो उस पोर्ट से बड़ा न हो।

## प्रोब अपडेट करें

प्रोब उस इमेज की रिलीज़ चलाता है जिससे उसे शुरू किया गया था। उसे अपडेट करने के लिए, उसे उसी प्रोब ID और कुंजी के साथ, OneUptime जो रिलीज़ चलाता है उसकी इमेज, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, से फिर से शुरू करें। `oneuptime/probe:release` इमेज हमेशा नवीनतम रिलीज़ होती है, जो किसी सेल्फ़-होस्टेड OneUptime से नई हो सकती है।

जो सर्वर स्टेबल चैनल का पालन करता है, उसका प्रोब इसके बजाय नवीनतम स्टेबल रिलीज़, `oneuptime/probe:stable`, चला सकता है: [रिलीज़ चैनल](/docs/installation/upgrading#रिलीज़-चैनल) देखें।

प्रोब के बगल वाला [`browser-runner`](#सिंथेटिक-मॉनिटर-चलाएँ) उसी रिलीज़ से आता है: `oneuptime/browser-runner` को प्रोब के साथ, उसी तरीके से अपडेट करें। `update.sh` दोनों को अपडेट करता है।

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

फिर [प्रोब चलाएँ](#प्रोब-चलाएँ) वाला कमांड दोबारा चलाएँ।
@tab Docker Compose

`docker-compose.yml` में प्रोब की `image` को `oneuptime/probe:{{PROBE_IMAGE_TAG}}` पर सेट करें, फिर:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

यही इमेज `oneuptime-probe.yaml` में लिखें, ताकि फ़ाइल फिर से लागू करने पर भी यही रहे।
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` प्रोब के फ़ोल्डर में है, `./oneuptime-probe`, जब तक आप `ONEUPTIME_PROBE_DIR` सेट न करें। यह OneUptime से पूछता है कि वह कौन-सी रिलीज़ चलाता है, प्रोब को उस रिलीज़ की इमेज से शुरू करता है और रिलीज़ को प्रोब की `.env` में लिखता है। जब OneUptime तक नहीं पहुँचा जा सकता, तो यह कुछ नहीं बदलता और यह बताता है। जो प्रोब इंस्टॉल स्क्रिप्ट के `update.sh` लिखने से पहले इंस्टॉल हुआ था, उसके लिए उसी ID और कुंजी के साथ `install.sh` फिर से चलाएँ।

किसी के `update.sh` चलाए बिना प्रोब को OneUptime की रिलीज़ पर बनाए रखने के लिए, `install.sh` चलाते समय `ONEUPTIME_PROBE_DAILY_UPDATE=true` सेट करें: यह `update.sh` को, इसे चलाने वाले उपयोगकर्ता के crontab में, दिन में एक बार चलने के लिए जोड़ देता है।
:::

प्रोब के पेज पर **प्रोब स्थिति** के नीचे वह संस्करण दिखता है जो वह चलाता है। 17.1.0 से पुराना प्रोब किसी [वन-टाइम कोड सीक्रेट](/docs/monitor/monitor-secrets#वन-टाइम-कोड-से-साइन-इन-करना) के कोड नहीं बना सकता: उसका पेज यह बताता है, और वह जिस मॉनिटर की जाँच करता है, उसका फ़ॉर्म भी। यही बात उस प्रोब पर भी लागू होती है जो किसी API मॉनिटर की ऐसी अनुरोध बॉडी भेजने के लिए बहुत पुराना है जो JSON ऐरे, एक मान या टेक्स्ट हो, या वह [LDAP जवाब](/docs/monitor/port-monitor#डायरेक्टरी-सर्वर) माँगने के लिए, जो किसी पोर्ट मॉनिटर को चाहिए।

OneUptime से बाद की रिलीज़ वाला प्रोब, जैसे कोई प्रोब जिसे किसी सेल्फ़-होस्टेड OneUptime के उस रिलीज़ पर अपग्रेड होने से पहले `oneuptime/probe:release` से शुरू किया गया था, अपने पेज पर भी यह बताता है, साथ में OneUptime की रिलीज़ की वह इमेज जिससे उसे शुरू करना है।

जब कोई प्रोब OneUptime से एक या अधिक मेजर रिलीज़ पीछे रह जाता है, तो उसके स्वामियों को एक बार बताया जाता है, साथ में यह कि उसमें क्या नहीं है और इस सेक्शन का लिंक; बिना स्वामी वाला प्रोब प्रोजेक्ट स्वामियों को बताता है। उन्हें दोबारा तभी बताया जाता है जब वह किसी बाद की मेजर रिलीज़ से पीछे रह जाए, या अपडेट होने के बाद फिर से पीछे रह जाए। हर व्यक्ति **उपयोगकर्ता सेटिंग्स → सूचना सेटिंग्स** में **प्रोब एक मेजर रिलीज़ पीछे** से चुनता है कि उसे यह कैसे पता चले: शुरुआत में ईमेल से। जो प्रोब सिर्फ़ माइनर रिलीज़ से पीछे है, वह अपने पेज पर यह दिखाता है, और किसी को नहीं बताया जाता।

## चेक-इन करते समय प्रोब क्या भेजता है

प्रोब जो भी अनुरोध भेजता है, उसमें उसकी ID और कुंजी, वह जो रिलीज़ चलाता है और वह क्या कर सकता है, यह सब होता है, और हर मिनट वह उन पतों के साथ चेक इन करता है जिनसे वह खुद को जानता है, और यह भी कि पिछले चेक-इन के बाद उस पर क्या गलत हुआ। आपके नेटवर्क के बारे में और कुछ नहीं भेजा जाता, सिवाय उसकी जाँचों के नतीजों के और उसकी चेतावनियाँ और त्रुटियाँ जो कहती हैं उसके।

हर अनुरोध `User-Agent` हेडर में प्रोब और उसकी रिलीज़ का नाम भी देता है, जैसे `OneUptime-Probe/19.0.0`। सेल्फ-होस्टेड OneUptime के आगे लगा फ़ायरवॉल इसी नाम से प्रोब को गुज़रने दे सकता है: [प्रोब, एजेंट और CLI को फ़ायरवॉल से गुज़रने दें](/docs/installation/docker-compose#प्रोब-एजेंट-और-cli-को-फ़ायरवॉल-से-गुज़रने-दें) देखें।

| फ़ील्ड | कब भेजा जाता है | OneUptime इससे क्या करता है |
| --- | --- | --- |
| `probeVersion` | हर अनुरोध के साथ | प्रोब जो रिलीज़ चला रहा है उसे सहेजता है। उसका पेज और **कस्टम प्रोब** बताते हैं कि वह OneUptime से पुराना कब है, और एक मेजर रिलीज़ पीछे रह जाने पर उसके स्वामियों को एक बार बताया जाता है। |
| `probeCapabilities` | हर अनुरोध के साथ | प्रोब को सिर्फ़ वही काम देता है जो वह कर सकता है। जिस जाँच को नए प्रोब की ज़रूरत है, वह प्रोब को अपडेट करने को कहने वाले वाक्य के साथ विफल होती है। |
| `probeInterfaceAddresses` | हर मिनट एक बार | प्रोब के नेटवर्क इंटरफ़ेस के पते, और `PROBE_HOST_IP_ADDRESSES` उसे जो पते देता है, उन्हें सहेजता है। [सुरक्षा इवेंट](/docs/telemetry/security-events) इनसे आपके नेटवर्क फ़्लो में प्रोब की अपनी पोलिंग, डिस्कवरी और मॉनिटर जाँचों को पहचानते हैं, और ब्लॉकलिस्ट इन्हें कभी ब्लॉक नहीं करती। लूपबैक, लिंक-लोकल और मल्टीकास्ट पते छोड़ दिए जाते हैं। |
| `recentProblems` | चेक-इन के साथ, जब कुछ नया हो | प्रोब की लॉग की गई चेतावनियाँ और त्रुटियाँ (ज़्यादा से ज़्यादा आख़िरी 50), हर बार जब वह OneUptime तक नहीं पहुँच सका, और स्टार्टअप पर प्रिंट हुई सेटिंग्स, जो एक बार और फिर हर घंटे भेजी जाती हैं, 24 घंटे तक केवल Valkey में रखता है। कुंजियाँ और पासवर्ड छिपे रहते हैं, जैसे उसके लॉग में। उसका पेज उन्हें **हाल की समस्याएँ** और **स्टार्टअप सेटिंग्स** के अंतर्गत प्रोजेक्ट स्वामी और प्रोजेक्ट एडमिन को दिखाता है। जब प्रोब `PROBE_SEND_RECENT_LOGS=false` के साथ शुरू किया गया हो, तब नहीं भेजा जाता। |

OneUptime वह पता भी सहेजता है जहाँ से प्रोब चेक-इन करता है, जैसा OneUptime उसे देखता है: अगर आपके नेटवर्क में NAT है, तो उसका पता। प्रोब का पेज, प्रोब पढ़ सकने वाले हर व्यक्ति को, **प्रोब स्थिति** के नीचे दोनों को **चेक-इन पता** और **इंटरफ़ेस पते** के रूप में दिखाता है, और जिस प्रोब ने अभी तक चेक-इन नहीं किया उसके लिए कोई भी नहीं।

प्रोब अपने पतों के बारे में जो कहता है वह सिर्फ़ उसका दावा है, और उसकी कुंजी रखने वाला कोई भी कोई भी पता बता सकता है। इसलिए सुरक्षा इवेंट कभी सिर्फ़ पते के आधार पर ट्रैफ़िक को अलग नहीं रखते: जिस भी होस्ट और पोर्ट तक वह पहुँचा, वह ऐसा होना चाहिए जिस तक पहुँचने के लिए प्रोब सेट है, और इससे आगे का सब कुछ प्रोब का नाम लेकर रिपोर्ट किया जाता है।

## प्रॉक्सी से कनेक्ट करना

अगर प्रोब को OneUptime या जिन साइटों की वह जाँच करता है उन तक पहुँचने के लिए प्रॉक्सी से गुज़रना पड़ता है, तो उसे प्रॉक्सी का पता दें:

| वेरिएबल | यह क्या करता है |
| --- | --- |
| `HTTPS_PROXY_URL` | HTTPS पतों के लिए प्रॉक्सी, जिनमें OneUptime खुद और ज़्यादातर साइटें शामिल हैं। |
| `HTTP_PROXY_URL` | सादे HTTP पतों के लिए प्रॉक्सी। |
| `NO_PROXY` | वे होस्ट जिन तक प्रोब सीधे पहुँचता है, कॉमा से अलग किए हुए। |

प्रॉक्सी का पता `http://proxy.example.com:8080` लिखें, या `http://username:password@proxy.example.com:8080` जब वह यूज़रनेम और पासवर्ड माँगे। ज़्यादातर प्रॉक्सी दोनों तरह के पते संभालते हैं, इसलिए दोनों वेरिएबल को एक ही URL पर सेट करें।

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

प्रॉक्सी से क्या गुज़रता है:

- **प्रोब के OneUptime को भेजे अपने अनुरोध।**
- **मॉनिटर की HTTP जाँचें** : Website, API, बाहरी स्थिति पृष्ठ, SSL प्रमाणपत्र, Synthetic और डोमेन मॉनिटर। SSL प्रमाणपत्र और Synthetic मॉनिटर `HTTPS_PROXY_URL` इस्तेमाल करते हैं, या केवल वही सेट होने पर `HTTP_PROXY_URL`। Custom Code मॉनिटर के अनुरोध सीधे जाते हैं, प्रॉक्सी से होकर नहीं।
- **बाकी जाँचें नहीं।** Ping, Port, DNS, SNMP और दूसरी जाँचें जो HTTP नहीं हैं, सीधे कनेक्ट करती हैं।

`NO_PROXY` की कोई प्रविष्टि एक होस्ट नाम (`api.internal`), आगे बिंदु वाला डोमेन या उसके नीचे हर नाम के लिए `*.` (`.internal.example.com`), इनमें से कोई भी `:port` के साथ, एक पता (`10.0.0.5`, `fd00::5`), एक पता रेंज (`10.0.0.0/8`, `fd00::/8`), या सब कुछ के लिए `*` होती है। रेंज उस मॉनिटर से मेल खाती है जिसके URL में उस रेंज का कोई पता हो, ऐसे होस्ट नाम से नहीं जो उसमें रिज़ॉल्व होता है: ऐसे नाम भी सूची में डालें। हर मॉनिटर सूची को एक ही तरह पढ़ता है, और प्रोब स्टार्टअप पर हर उस प्रविष्टि के लिए चेतावनी लॉग करता है जिसे वह पढ़ नहीं सकता, और उसे अनदेखा करता है। छोटे अक्षरों वाले नाम `http_proxy`, `https_proxy` और `no_proxy`, और `HTTP_PROXY` और `HTTPS_PROXY` भी काम करते हैं।

## IPv6 गंतव्यों की निगरानी

प्रोब किसी IPv6 गंतव्य की निगरानी तभी कर सकता है जब उसके अपने नेटवर्क में IPv6 हो:

- **`--network host` के साथ Docker, या `network_mode: host` के साथ Compose** (ऊपर के सेटअप): प्रोब होस्ट का नेटवर्क साझा करता है, इसलिए उसके पास IPv6 ठीक तभी होता है जब होस्ट के पास हो।
- **Docker ब्रिज नेटवर्क** (होस्ट नेटवर्किंग के बिना जो मिलता है): IPv6 नहीं, जब तक उस नेटवर्क के लिए IPv6 चालू न हो (नीचे देखें)।
- **Kubernetes** : Pod के पास IPv6 केवल dual-stack या केवल-IPv6 क्लस्टर पर होता है।

जाँचने के लिए, प्रोब के अंदर से किसी सार्वजनिक IPv6 पते को ping करें:

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` का मतलब है कि प्रोब IPv6 गंतव्यों तक पहुँच सकता है। अगर प्रोब के पास इस्तेमाल लायक IPv6 नहीं है, तो `ping` तुरंत विफल होता है और त्रुटि कारण बताती है:

| त्रुटि | इसका मतलब |
| --- | --- |
| `Network is unreachable` | प्रोब के नेटवर्क में IPv6 रूट नहीं है: IPv6 के बिना Docker ब्रिज नेटवर्क, केवल-IPv4 Kubernetes क्लस्टर, या बिना IPv6 कनेक्टिविटी वाला होस्ट। |
| `Cannot assign requested address` | प्रोब के नेटवर्क नेमस्पेस में IPv6 बंद है। `net.ipv6.conf.all.disable_ipv6` और `net.ipv6.conf.lo.disable_ipv6` जाँचें: [प्रोब का नेटवर्क साझा करने वाले कंटेनर](#प्रोब-के-अंदर-से-परीक्षण-करें) में `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` बंद होने पर `1` प्रिंट करता है। होस्ट नेटवर्किंग के साथ ये होस्ट की सेटिंग हैं। |
| `Address family not supported by protocol` | कर्नेल `ipv6.disable=1` के साथ बूट हुआ था, इसलिए मशीन पर IPv6 बिल्कुल नहीं है। इसे कर्नेल कमांड लाइन से हटाकर रीबूट करें, या प्रोब किसी दूसरी मशीन पर चलाएँ। |

हर मामले में गंतव्य को कुछ नहीं भेजा गया, इसलिए प्रोब नहीं बता सकता कि वह चालू है या नहीं। जाँच फिर भी विफल होती है, पर Ping मॉनिटर की विफलता का कारण यह कहने की जगह कि गंतव्य ने जवाब नहीं दिया, प्रोब का नाम लेता है:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

विफलता के साथ दर्ज नेटवर्क पथ में `Traceroute could not run: this probe cannot send IPv6 traffic (...)` लिखा होता है। प्रोब का नेटवर्क ठीक करें, या मॉनिटर को ऐसे प्रोब पर ले जाएँ जिसके पास IPv6 हो।

### होस्ट नेटवर्किंग के बिना IPv6

अगर आप होस्ट नेटवर्किंग इस्तेमाल नहीं कर सकते, तो प्रोब को IPv6 चालू वाले Docker नेटवर्क से जोड़ें। होस्ट को खुद फिर भी IPv6 चाहिए।

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 और बाद के संस्करण नेटवर्क के लिए एक IPv6 सबनेट चुनते हैं और प्रोब के बाहर जाने वाले IPv6 को होस्ट के पते के पीछे मास्करेड करते हैं। पुराने संस्करणों को एक स्पष्ट IPv6 सबनेट चाहिए (उदाहरण के लिए `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) और `/etc/docker/daemon.json` में `"experimental": true` के साथ `"ip6tables": true`। Docker Compose में `network_mode: host` हटाएँ और प्रोब के नेटवर्क पर `enable_ipv6: true` सेट करें।

## डिस्कवरी स्कैन में NetBIOS नाम खोज

**Windows नाम खोजें (NetBIOS)** चालू वाला [नेटवर्क डिस्कवरी स्कैन](/docs/monitor/network-device-monitor) प्रोब से हर उस होस्ट को NetBIOS नाम क्वेरी (NBSTAT) भेजता है जिसका कोई SNMP सिस्टम नाम नहीं है। इसे इस्तेमाल करने वाले स्कैन के लिए यह ट्रैफ़िक अनुमति दें:

- **किन होस्ट से पूछा जाता है:** खोजे गए वे सभी होस्ट जिनके पास SNMP सिस्टम नाम नहीं है, और केवल निजी पतों (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) या कैरियर-ग्रेड NAT पतों (`100.64.0.0/10`) पर। सार्वजनिक पतों से कभी नहीं पूछा जाता। पहले उन होस्ट से पूछा जाता है जिनके पास रिवर्स-DNS (PTR) नाम भी नहीं है, और उनके बाद उनसे जिनके पास है।
- **बाहर जाने वाला:** प्रोब के एक अस्थायी (रैंडम, ऊँचे नंबर वाले) सोर्स पोर्ट से उन होस्ट के UDP पोर्ट 137 तक UDP। ऊपर की प्रॉक्सी सेटिंग इस पर लागू नहीं होतीं।
- **आने वाला:** जवाब, हर होस्ट के UDP पोर्ट 137 से उसी अस्थायी पोर्ट पर वापस। स्टेटफ़ुल फ़ायरवॉल इन्हें अपने आप अनुमति देता है। इनके बिना होस्ट अपने IP पते से ही पहचाने जाते रहते हैं।

इस खोज को किसी अतिरिक्त कंटेनर capability की ज़रूरत नहीं होती और यह Kubernetes Pod नेटवर्किंग से भी काम करती है। यह हर स्कैन में ज़्यादा से ज़्यादा 2,000 होस्ट से पूछती है (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` इसे 4,000 तक बढ़ाता है), जवाब न देने वाले हर होस्ट को एक और क्वेरी भेजती है, क्वेरी लगभग 100 प्रति सेकंड की रफ़्तार से भेजती है, और उस काम के हिसाब से तय समय-सीमा पर रुक जाती है - 2,000 होस्ट की पूरी खोज में लगभग 54 सेकंड, और कभी दो मिनट से ज़्यादा नहीं। स्कैन कुछ भी कहे, ग्लोबल प्रोब कभी NetBIOS क्वेरी नहीं भेजते, इसलिए जिन स्कैन को NetBIOS नाम चाहिए उन्हें कस्टम प्रोब से चलाएँ। नए स्कैन के लिए यह विकल्प चालू रहता है। बहुत सारे होस्ट को NBSTAT क्वेरी घुसपैठ पहचान नियमों को सक्रिय कर सकती हैं, इसलिए जहाँ यह मायने रखता है उन नेटवर्क के स्कैन पर इसे बंद करें, या पहले अपनी सुरक्षा टीम को बताएँ।

## एनवायरनमेंट वेरिएबल

प्रोब शुरू होते समय अपने एनवायरनमेंट से सेटिंग पढ़ता है: कोई सेटिंग बदलें, फिर प्रोब रीस्टार्ट करें। जो संख्या प्रोब पढ़ नहीं सकता, या जो किसी वेरिएबल की अनुमत सीमा से बाहर है, उसे अनदेखा करके डिफ़ॉल्ट इस्तेमाल होता है; पैकेट कैप्चर की सीमाएँ इसके बजाय अपनी सीमा के भीतर ले आई जाती हैं।

### ज़रूरी

| वेरिएबल | यह क्या है |
| --- | --- |
| `PROBE_KEY` | प्रोब की कुंजी, **आईडी और कुंजी दिखाएँ** से। इसके बिना प्रोब शुरू होते ही रुक जाता है। |
| `PROBE_ID` | प्रोब की ID, **आईडी और कुंजी दिखाएँ** से। इसके बिना प्रोब शुरू होते ही रुक जाता है। |
| `ONEUPTIME_URL` | OneUptime कहाँ है: `https://oneuptime.com`, या आपके अपने इंस्टॉलेशन का URL। इसके बिना प्रोब शुरू होते ही रुक जाता है। |

### मॉनिटर की जाँच

| वेरिएबल | डिफ़ॉल्ट | यह क्या करता है |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | प्रोब एक साथ मॉनिटर के कितने बैच जाँचता है। |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | एक बैच में कितने मॉनिटर होते हैं। |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | विफल मॉनिटर जाँच के पहले प्रयास के बाद के पुनः प्रयास, जब कोई चरण अपनी संख्या तय नहीं करता, यानी ज़्यादा से ज़्यादा 4 प्रयास। `0` पुनः प्रयास बंद करता है। |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | एक मॉनिटर की जाँच की समय-सीमा। जो जाँच तब तक पूरी नहीं होती वह विफल होती है, और मॉनिटर की जाँच अगले चक्र में फिर से होती है। Synthetic स्क्रिप्ट का टाइमआउट बढ़ाने पर डिफ़ॉल्ट भी बढ़ता है, ताकि कोई स्क्रिप्ट बीच में न कटे। |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Synthetic मॉनिटर स्क्रिप्ट का टाइमआउट, मिलीसेकंड में। |
| `PROBE_BROWSER_RUNNER_URL` | कोई नहीं | प्रोब का `browser-runner` जहाँ जवाब देता है, जैसे `http://127.0.0.1:4100`। इसके बिना प्रोब कोई सिंथेटिक मॉनिटर नहीं चलाता। [सिंथेटिक मॉनिटर चलाएँ](#सिंथेटिक-मॉनिटर-चलाएँ) देखें। |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | कोई नहीं | वह फ़ाइल जिसमें `browser-runner` अपनी कुंजी लिखता है। प्रोब हर जाँच के साथ यह कुंजी भेजता है। |
| `PROBE_BROWSER_RUNNER_KEY` | कोई नहीं | कुंजी खुद, ऐसे प्रोब और `browser-runner` के लिए जिनका कोई साझा फ़ोल्डर नहीं है: दोनों पर एक ही कुंजी सेट करें। |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | `browser-runner` की सेटिंग: इसे वहीं `true` पर सेट करें ताकि Synthetic मॉनिटर में Chromium अपने ही sandbox के अंदर चले। इसे तभी चालू करें जब उसका कंटेनर ऐसी seccomp प्रोफ़ाइल के साथ चलता हो जो sandbox की अनुमति देती है, जैसे Playwright की: उसके बिना Chromium शुरू नहीं हो सकता। जब तक यह बंद है, `browser-runner` शुरू होते समय लॉग में एक चेतावनी लिखता है। |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | इस प्रोब पर ब्राउज़र स्लॉट की प्रतीक्षा कर रहे Synthetic मॉनिटर रन की अधिकतम संख्या, जिसके बाद प्रोब और काम लेना बंद कर देता है, न्यूनतम 1। डिफ़ॉल्ट मान प्रोब की सिंथेटिक समवर्ती क्षमता का चार गुना (कम से कम 4) होता है। |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Custom Code मॉनिटर स्क्रिप्ट का टाइमआउट, मिलीसेकंड में। |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | `true` पर सेट करें ताकि इस प्रोब के Website, API, बाहरी स्थिति पृष्ठ और Custom Code मॉनिटर निजी पतों तक पहुँच सकें। [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access) देखें। |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | इस प्रोब के SSL प्रमाणपत्र, Website और API मॉनिटर, ब्राउज़र की तरह, प्रमाणपत्र के जारीकर्ता से पूछते हैं कि क्या उसने प्रमाणपत्र रद्द कर दिया है। पूछना बंद करने के लिए `false` पर सेट करें, जैसे बिना इंटरनेट पहुँच वाले प्रोब पर। जिस जारीकर्ता तक प्रोब नहीं पहुँच पाता, उसे कभी रद्दीकरण नहीं माना जाता: प्रोब हर उस रिस्पॉन्डर के लिए कुछ सेकंड इंतज़ार करता है जिस तक वह नहीं पहुँच पाता, लगभग हर 5 मिनट में एक बार। [SSL प्रमाणपत्र मॉनिटर](/docs/monitor/ssl-certificate-monitor) देखें। |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | मेगाबाइट में मेमोरी, जिसमें यह प्रोब प्रमाणपत्र रद्दीकरण सूचियाँ (CRL) रखता है, न्यूनतम 1। हर CRL उसके जारीकर्ता के अगले अपडेट तक, अधिकतम एक घंटे, रखी जाती है, और फिर केवल तभी दोबारा डाउनलोड की जाती है जब वह बदल गई हो। अगर आपके मॉनिटर जिन CRL का उपयोग करते हैं वे इसमें नहीं समातीं, तो प्रोब उनमें से कुछ को समय से पहले डाउनलोड करता है, और घंटे में अधिकतम एक बार लॉग में चेतावनी लिखता है। |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | प्रोब एक साथ कितने नेटवर्क डिवाइस पोल करता है। बहुत से डिवाइस पोल करने वाले प्रोब के लिए इसे बढ़ाएँ। |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | विफल नेटवर्क मॉनिटर जाँचों के बाद प्रोब एक साथ अधिकतम कितने ट्रेसरूट चलाता है, 1 से 64 तक। |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | `false` पर सेट करें, ताकि जब प्रोब ने अपनी पहले की इंटरनेट पहुँच खो दी हो, तब किसी सार्वजनिक पते की हर विफल जाँच रिपोर्ट हो, बजाय इसके कि प्रोब के वापस आने तक उसका नतीजा रोका जाए। [जब किसी प्रोब की इंटरनेट पहुँच चली जाए](#जब-किसी-प्रोब-की-इंटरनेट-पहुँच-चली-जाए) देखें। |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | इंटरनेट पहुँच के बिना वाले नेटवर्क में `false` पर सेट करें: तब प्रोब इंटरनेट की किसी भी साइट से नहीं पूछता कि वह ऑनलाइन है या नहीं, और हर विफल जाँच को जैसी है वैसी ही रिपोर्ट करता है। [जब किसी प्रोब की इंटरनेट पहुँच चली जाए](#जब-किसी-प्रोब-की-इंटरनेट-पहुँच-चली-जाए) देखें। |

Synthetic मॉनिटर जिन सीमाओं में चलता है (एक साथ कितने, उनकी मेमोरी और उनकी डिस्क), वे [सिंथेटिक मॉनिटर](/docs/monitor/synthetic-monitor) पेज पर हैं।

### OneUptime से बातचीत

| वेरिएबल | डिफ़ॉल्ट | यह क्या करता है |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | कोई नहीं | प्रॉक्सी सेटिंग: [प्रॉक्सी से कनेक्ट करना](#प्रॉक्सी-से-कनेक्ट-करना) देखें। |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | प्रोब के OneUptime को भेजे हर अनुरोध की समय-सीमा। |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | OneUptime को भेजे जो अनुरोध इससे धीमे हों, उनके लिए चेतावनी लॉग करें। |
| `PROBE_HOST_IP_ADDRESSES` | कोई नहीं | होस्ट नेटवर्किंग के बिना चलने वाले प्रोब के लिए होस्ट के IP पते, अल्पविराम से अलग: हर चेक-इन पर प्रोब के अपने पतों के साथ सूचीबद्ध। [प्रोब चलाएँ](#प्रोब-चलाएँ) देखें। |
| `PROBE_INGEST_BATCH_SIZE` | `50` | OneUptime को एक बैच अनुरोध में प्रोब द्वारा भेजे जाने वाले जांच परिणामों की अधिकतम संख्या, 1 से 200 तक। |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | आंशिक बैच भेजने से पहले मिलीसेकंड में अधिकतम प्रतीक्षा समय, 0 से 10000 तक। |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | OneUptime के व्यस्त होने या उस तक न पहुँच पाने पर प्रोब की मेमोरी में रखे जाने वाले न भेजे गए जांच परिणामों की अधिकतम संख्या, 1 से 50000 तक। सब मिलाकर वे अधिकतम 256 MB लेते हैं। |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | OneUptime को एक बैच अनुरोध में प्रोब द्वारा भेजे जाने वाले नेटवर्क डिवाइस पोल परिणामों की अधिकतम संख्या, 1 से 100 तक। |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | नेटवर्क डिवाइस पोल परिणामों का आंशिक बैच भेजने से पहले मिलीसेकंड में अधिकतम प्रतीक्षा समय, 0 से 10000 तक। |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | OneUptime के व्यस्त होने पर प्रोब की मेमोरी में रखे जाने वाले न भेजे गए नेटवर्क डिवाइस पोल परिणामों की अधिकतम संख्या, 1 से 20000 तक। सब मिलाकर वे अधिकतम 256 MB लेते हैं। |
| `PROBE_SEND_RECENT_LOGS` | `true` | `false` पर सेट करें, ताकि प्रोब की लॉग की गई चेतावनियाँ और त्रुटियाँ, वे समय जब वह OneUptime तक नहीं पहुँच सका, या उसकी स्टार्टअप सेटिंग्स उसके चेक-इन के साथ न भेजी जाएँ: वे उसके अपने लॉग में रहती हैं। [चेक-इन करते समय प्रोब क्या भेजता है](#चेक-इन-करते-समय-प्रोब-क्या-भेजता-है) देखें। |

सेल्फ़-होस्टेड OneUptime जो प्रोब चलाता है, उनके लिए `PROBE_SEND_RECENT_LOGS` Docker Compose में `config.env` का `GLOBAL_PROBE_1_SEND_RECENT_LOGS` है (जिस प्रोब का नाम `GLOBAL_PROBE_2_NAME` में है, उसके लिए `GLOBAL_PROBE_2_SEND_RECENT_LOGS`), या Helm चार्ट की values में `probes.<name>.sendRecentLogs`।

### नेटवर्क डिस्कवरी

| वेरिएबल | डिफ़ॉल्ट | यह क्या करता है |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 मिनट) | एक नेटवर्क डिस्कवरी स्वीप की समय-सीमा, जिसके बाद उसे छोड़ दिया जाता है और स्कैन विफल बताया जाता है। |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | चल रहा डिस्कवरी स्वीप अब तक मिले होस्ट कितनी बार अपलोड करता है, ताकि लंबा स्कैन प्रगति दिखाए और उसके डिवाइस पूरा होने से पहले आयात हो सकें। न्यूनतम `5000`। |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | डिस्कवरी स्वीप एक साथ कितने पते जाँचता है, इसकी तय संख्या। इसे सेट न करें (या `0` रखें) ताकि यह स्कैन के लक्ष्य से तय हो; जब तक प्रोब का कंटेनर असामान्य रूप से छोटा या बड़ा न हो, आप यही चाहेंगे। |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | स्वीप में मिले होस्ट के रिवर्स DNS (PTR) नाम खोजने की समय-सीमा, मिलीसेकंड में। नीचे देखें। |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | एक स्कैन की NetBIOS खोज कितने होस्ट से पूछ सकती है। नीचे देखें। |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | इस प्रोब पर एक साथ चलने वाले स्वतंत्र डिस्कवरी स्कैन की अधिकतम संख्या, 1 से 16 तक। नीचे देखें। |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: इसे सेट न करें (या `0` रखें) ताकि सीमा होस्ट की संख्या से तय हो: लगभग 860 होस्ट तक 60 सेकंड, और बढ़ते हुए ज़्यादा से ज़्यादा 10 मिनट। आप इसे 1000 से 1200000 तक सेट कर सकते हैं। जिन होस्ट तक खोज समय पर नहीं पहुँचती उन्हें रिवर्स DNS नाम नहीं मिलता (जब तक SNMP या NetBIOS उन्हें नाम न दे, वे IP पते से दिखते हैं), और स्कैन का स्थिति संदेश बताता है कि कितने छूट गए। टाइम आउट या विफल हुई खोज सीमा रहते एक बार दोबारा की जाती है, जिसमें प्रोब के हर नेमसर्वर से बारी-बारी पूछा जाता है। धीमे DNS सर्वर के पीछे बड़े नेटवर्क के लिए इसे बढ़ाएँ।

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: NetBIOS नाम चालू वाले स्कैन में खोज हर उस होस्ट से पूछती है जिसका SNMP सिस्टम नाम नहीं है, पहले उनसे जिनका रिवर्स-DNS नाम नहीं है। इसे सेट न करें (या `0` रखें) ताकि 2,000 की बिल्ट-इन सीमा बनी रहे; आप इसे 1 से 4000 तक सेट कर सकते हैं। सीमा से ऊपर के होस्ट से नहीं पूछा जाता, और स्कैन का स्थिति संदेश बताता है कि कितने। इसे बढ़ाने से खोज भी लंबी होती है (समय-सीमा इसी से तय होती है: 4,000 होस्ट पर लगभग 104 सेकंड) और नेटवर्क पर ज़्यादा NBSTAT डेटाग्राम जाते हैं, जिन पर घुसपैठ पहचान नियम नज़र रखते हैं।

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: क्षमता रहते प्रोब हर मिनट एक और लंबित स्कैन देखता है, ताकि एक लंबा स्कैन बाकी सभी स्कैन को न रोके। सभी स्लॉट भरे होने पर अतिरिक्त स्कैन तब तक लंबित रहते हैं जब तक कोई स्लॉट खाली न हो। हर स्कैन की अपनी होस्ट समवर्तिता होती है, इसलिए संसाधन उपयोग दोनों सेटिंग के साथ बढ़ता है; छोटे कंटेनर के लिए किसी भी सीमा को घटाएँ। स्कैन एक के बाद एक चलाने के लिए इसे 1 पर सेट करें।

समवर्ती डिस्कवरी इस्तेमाल करने के लिए कस्टम प्रोब अपग्रेड करने से पहले OneUptime सर्वर अपग्रेड करें। सर्वर को उन स्कैन को बाहर रख पाना चाहिए जिन्हें प्रोब अभी चला रहा है, ताकि चलते स्कैन को संपादित करने पर उसका नया कॉन्फ़िगरेशन सुरक्षित रूप से क्यू में लगे। अपडेट किए गए प्रोब को पुराने सर्वर से जोड़ते समय, सर्वर अपग्रेड होने तक `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` सेट करें।

### पैकेट कैप्चर

| वेरिएबल | डिफ़ॉल्ट | यह क्या करता है |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | बंद | `true` पर सेट करें ताकि अनुमति वाले लोग डैशबोर्ड से इस प्रोब पर पैकेट कैप्चर शुरू कर सकें। कैप्चर के लिए होस्ट नेटवर्किंग और `NET_RAW` capability भी चाहिए। [पैकेट कैप्चर](/docs/probe/packet-capture) देखें। |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | यह प्रोब जो सबसे लंबा पैकेट कैप्चर चलाता है, 5 से 1800 तक। |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | यह प्रोब जो सबसे बड़ी कैप्चर फ़ाइल बनाता है, 1 से 25 तक। |

### प्रोब किन पर सुनता है

जब तक आप कोई लिसनर चालू न करें, या डिफ़ॉल्ट रूप से चालू लिसनर को रहने न दें, प्रोब केवल बाहर जाने वाले कनेक्शन बनाता है:

| लिसनर | सेटिंग | डिफ़ॉल्ट | और पढ़ें |
| --- | --- | --- | --- |
| आने वाले अनुरोध और हार्टबीट | `PROBE_INGRESS_PORT` | बंद | [आने वाले अनुरोध Ingress](/docs/probe/incoming-request-ingress) |
| SNMP ट्रैप | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | चालू, UDP 162 | [नेटवर्क डिवाइस मॉनिटर](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | चालू, UDP और TCP 5140 | [नेटवर्क इवेंट](/docs/monitor/network-events) |
| NetFlow, IPFIX और sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | चालू, UDP 2055, 4739 और 6343 | [नेटवर्क ट्रैफ़िक](/docs/monitor/network-traffic) |
| स्वास्थ्य जाँच | `PORT` | चालू, TCP 3874 | `/status/live` और `/status/ready` |

कंटेनर के अंदर कोई पोर्ट दूसरी मशीनों से केवल होस्ट नेटवर्किंग के साथ या उसे पब्लिश करने पर ही पहुँच में होता है।

Syslog रिसीवर एक मिनट में अधिकतम `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` संदेश आगे भेजता है, डिफ़ॉल्ट रूप से `600`। उसके बाद भी वह उस डिवाइस के संदेश आगे भेजता रहता है जिसने इसके दसवें हिस्से से कम भेजे हों, उतने ही और, और वे संदेश भी जिन्हें वह नेटवर्क इवेंट के रूप में पढ़ता है, उतने ही और। बाकी को वह छोड़ देता है और लॉग में लिखता है कि उसने कितने छोड़े, और किस पते ने सबसे ज़्यादा भेजे।

जब तक OneUptime तक पहुँचा नहीं जा सकता, और तब भी जब प्रोब OneUptime से पहले शुरू होता है, प्रोब आने वाले SNMP ट्रैप, syslog संदेश और फ़्लो रिकॉर्ड अपने पास रखता है और OneUptime के जवाब देते ही उन्हें भेज देता है, सबसे पुराने पहले। वह 2,000 ट्रैप, 5,000 संदेश और 15,000 फ़्लो रिकॉर्ड तक रखता है, बड़े होने पर कम; उससे ज़्यादा होने पर वह सबसे पुराने छोड़ देता है और लॉग में लिखता है कि कितने। वे केवल प्रोब की मेमोरी में रहते हैं, इसलिए प्रोब को रीस्टार्ट करने पर वे खो जाते हैं।

इस दौरान प्रोब की जाँचें जो पाती हैं, उसे भी प्रोब अपने पास रखता है और हर जाँच के समय के साथ भेजता है। कोई परिणाम तब तक इंतज़ार करता है जब तक उसके मॉनिटर की अगली जाँच का समय न आ जाए, अधिकतम एक दिन, और उसके बाद नया परिणाम आने पर छोड़ दिया जाता है। अधिकतम `PROBE_INGEST_MAX_QUEUE_SIZE` परिणाम इंतज़ार करते हैं, वे भी केवल प्रोब की मेमोरी में।

`PROBE_NAME` और `PROBE_DESCRIPTION` केवल वे प्रोब पढ़ते हैं जो `REGISTER_PROBE_KEY` से खुद को रजिस्टर करते हैं, जैसे वे प्रोब जिन्हें सेल्फ़-होस्टेड इंस्टॉलेशन सभी प्रोजेक्ट के लिए चलाता है। ऐसा प्रोब हर बार शुरू होने पर अपना नाम और विवरण फिर से सेट करता है, इसलिए इन्हें इन्हीं वेरिएबल में बदला जाता है, Admin Dashboard में नहीं। कस्टम प्रोब अपना नाम और विवरण डैशबोर्ड से लेता है।

## समस्या निवारण

### डिस्कनेक्ट हुए प्रोब की जाँच

जब प्रोब के OneUptime को भेजे अनुरोध सफल होना बंद हो जाते हैं, तो प्रोब को `Disconnected` चिह्नित किया जाता है। प्रोब का लॉग बताता है कि हर विफल अनुरोध कहाँ अटका, इसलिए आपको शायद ही कभी अंदाज़ा लगाना पड़ता है।

प्रोब के फिर से OneUptime तक पहुँचने पर, आप यही उसके पेज पर पढ़ सकते हैं, उसके होस्ट पर शेल के बिना। **हाल की समस्याएँ** बताता है कि कब से कब तक वह OneUptime तक नहीं पहुँच सका, कितने अनुरोध विफल हुए, वे कहाँ अटके और उसका कनेक्टिविटी सेल्फ़-टेस्ट कैसा रहा, और उसकी लॉग की गई चेतावनियाँ और त्रुटियाँ सूचीबद्ध करता है। **स्टार्टअप सेटिंग्स** वह एनवायरनमेंट ब्लॉक दिखाता है जो उसने स्टार्टअप पर प्रिंट किया। दोनों प्रोजेक्ट स्वामी और प्रोजेक्ट एडमिन को 24 घंटे तक दिखाए जाते हैं; किसी ग्लोबल प्रोब के ये Admin Dashboard में **OneUptime स्वास्थ्य > ग्लोबल प्रोब** के अंतर्गत होते हैं। जब तक प्रोब OneUptime तक नहीं पहुँच सकता, वह कुछ नहीं भेज सकता, इसलिए उसका लॉग पढ़ें।

:::steps
#### शुरू होने पर प्रिंट हुआ एनवायरनमेंट ब्लॉक पढ़ें

हर प्रोब बूट होने पर अपनी सेटिंग्स एक लाइन में प्रिंट करता है, जो `Settings of this probe` से शुरू होती है: वह OneUptime URL जिसका वह इस्तेमाल कर रहा है, उसकी अनुरोध समय-सीमा, उसकी प्रॉक्सी सेटिंग्स, उसे विरासत में मिले DNS रिज़ॉल्वर, उसका संस्करण और वह ऑपरेटिंग सिस्टम जिस पर वह चलता है। उसका पेज इन्हें **स्टार्टअप सेटिंग्स** के अंतर्गत दिखाता है। जब भी आप कोई समस्या रिपोर्ट करें, इन्हें शामिल करें।

#### विफलता रिपोर्ट ढूँढें

OneUptime को भेजा हर विफल अनुरोध `stalledAt` और उसके मतलब वाली एक लाइन लॉग करता है। `stalledAt` वह चरण है जिसे अनुरोध कभी पार नहीं कर सका:

| `stalledAt` | इसका मतलब |
| --- | --- |
| `SocketAssignment` | मशीन से कुछ बाहर नहीं गया। सॉकेट पूल भरा हुआ था, या सेट की गई प्रॉक्सी ने अपनी CONNECT टनल कभी पूरी नहीं की। |
| `TcpConnect` | मशीन ने SYN भेजा और कुछ वापस नहीं आया: कोई फ़ायरवॉल या सुरक्षा उपकरण पैकेट गिरा रहा है, या होस्ट तक पहुँचा नहीं जा सकता। |
| `TlsHandshake` | TCP जुड़ गया, TLS कभी पूरा नहीं हुआ। आम तौर पर TLS जाँचने वाला कोई बीच का उपकरण। |
| `RequestSend` | जुड़ गया, पर अनुरोध कभी पूरा नहीं लिखा गया: दूसरी तरफ़ ने पढ़ना बंद कर दिया। |
| `WaitingForServerResponse` | अनुरोध पहुँच गया और सर्वर ने कुछ वापस नहीं भेजा। **प्रोब का नेटवर्क ठीक है** : OneUptime सर्वर, उसका लोड बैलेंसर और उसकी रिवर्स प्रॉक्सी जाँचें। |
| `ResponseBody` | सर्वर ने जवाब देना शुरू किया और बीच में अटक गया। |
| `Unknown` | प्रोब यह नहीं बता सका कि अनुरोध कहाँ रुका। आगे नीचे दिया कनेक्टिविटी सेल्फ़-टेस्ट पढ़ें। |

#### कनेक्टिविटी सेल्फ़-टेस्ट पढ़ें

लगातार तीन विफलताओं के बाद प्रोब उसी सर्वर को एक-एक परत करके जाँचता है (पहले DNS, फिर TCP, फिर TLS, फिर असली HTTP राउंड ट्रिप) और हर चरण को उसके समय के साथ लॉग करता है। जो चरण सबसे पहले विफल होता है, वही आपका जवाब है। प्रॉक्सी सेट होने पर प्रोब प्रॉक्सी तक का हिस्सा जाँचता है, क्योंकि वह असल में केवल वही हिस्सा तय करता है। यह टेस्ट हर पाँच मिनट में ज़्यादा से ज़्यादा एक बार चलता है।

#### धीमे अनुरोधों पर विफल होने से पहले नज़र रखें

जो अनुरोध सफल होते हैं पर `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` से ज़्यादा समय लेते हैं, वे लगे समय के साथ लॉग होते हैं। जो प्रोब 20 सेकंड वाले अनुरोध लॉग करने लगे, वह 45 सेकंड की समय-सीमा पार करने की ओर है।
:::

OneUptime सर्वर की तरफ़ भी, जिस प्रोब अनुरोध का जवाब धीरे दिया गया, या जवाब भेजे जाने से पहले प्रोब ने जिसे छोड़ दिया, वह प्रोब की id के साथ लॉग होता है। ये दोनों लॉग मिलकर बताते हैं कि कनेक्शन की किस तरफ़ गड़बड़ी है।

### कोई प्रोब पीछे चल रहा है

जब किसी प्रोब के मॉनिटर अपने जाँच समय के बाद एक मिनट से ज़्यादा इंतज़ार करते हैं, और इसलिए तय से कम बार जाँचे जाते हैं, तो प्रोब **पीछे चल रहा है**। तब **कस्टम प्रोब** टेबल में उसकी **स्थिति** बताती है कि वह कितना पीछे है, जैसे 15 मिनट: उसके सबसे लंबे समय से इंतज़ार कर रहे मॉनिटर ने अपने जाँच समय के बाद इतनी देर इंतज़ार किया है। उसका पेज **मॉनिटर जाँचें** के नीचे यही बताता है, और कब से। जिन प्रोब को सेल्फ़-होस्टेड OneUptime ख़ुद चलाता है, उनके बारे में एडमिन डैशबोर्ड का OneUptime स्वास्थ्य भी बताता है, कि कितना पीछे और कब से। यही बात उन नेटवर्क डिवाइस पर लागू होती है जिन्हें वह पोल करता है: जब वे अपने पोल समय के बाद एक मिनट से ज़्यादा इंतज़ार करते हैं, तो उसकी **स्थिति** भी **पीछे चल रहा है** दिखाती है, और उसका पेज **नेटवर्क डिवाइस पोल** दिखाता है कि कितना पीछे और कब से। तब अपनी बारी का इंतज़ार कर रहा डिवाइस ऑफ़लाइन होने के बजाय अपने मॉनिटर की स्थिति बनाए रखता है, और प्रोब के स्वामियों को एक बार सूचित किया जाता है: देखें [नेटवर्क डिवाइस मॉनिटर](/docs/monitor/network-device-monitor#एक-बार-में-एक-डिवाइस)। जब कोई ग्लोबल प्रोब पीछे चलने लगे तो मास्टर एडमिन को बताया जाता है, और जब आपका कोई प्रोब पीछे चलने लगे तो [प्रोब स्थिति मॉनिटर](/docs/monitor/probe-status-monitor) अलर्ट बना सकता है।

कोई प्रोब इसलिए भी पीछे चल सकता है कि OneUptime उसे उसका काम नहीं दे रहा: OneUptime की App रेप्लिका प्रोब के काम के ज़्यादातर अनुरोधों को व्यस्त कहकर लौटा देती हैं, और सारे प्रोब एक साथ पीछे चलने लगते हैं। तब उसका पेज प्रोब पर क्या बदलना है, उसकी जगह यही बताता है, और कब से। प्रोब पर कुछ भी बदलने की ज़रूरत नहीं है, और OneUptime के फिर से काम बाँटते ही वह पिछड़ा काम पूरा कर लेगा। सेल्फ़-होस्टेड OneUptime पर एडमिन डैशबोर्ड का OneUptime स्वास्थ्य उन App रेप्लिका के नाम बताता है, और यह भी कि क्या करना है, सबसे पहले उन्हें फिर से चालू करना। मास्टर एडमिन को उनकी [आउटेज सूचनाएँ](/docs/emails/email-providers#ईमेल-या-प्रोब-रुकने-पर-जानकारी-पाएँ) बताती हैं, और उनमें से हर रेप्लिका अपने लॉग में `Probe alarm:` वाली एक पंक्ति लिखती है।

एक प्रोब एक साथ ज़्यादा से ज़्यादा `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` मॉनिटर जाँचता है, डिफ़ॉल्ट सेटिंग्स के साथ 500, और जगह मिलते ही और माँगता है। वह हर मिनट एक ही समय पर अपने मॉनिटर माँगता है, और जब बाकी काम निपटाने में अगला मिनट लग जाए, तो उसके बाद से वह मिनट में पहले माँगता है, ताकि उसके मॉनिटर अब भी हर मिनट जाँचे जाएँ। वह तब पीछे रह जाता है जब उसकी जाँच क्षमता से ज़्यादा मॉनिटर बाकी हों, जैसे जब उनकी कई जाँचें टाइमआउट तक चलती हैं। उसे बराबरी पर लाने के लिए:

- प्रोब को अपडेट करें। पुराना प्रोब अपने मॉनिटर मिनट में सिर्फ़ एक बार माँगता है, इसलिए एक मिनट में ज़्यादा से ज़्यादा `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` मॉनिटर जाँचता है।
- उसे एक साथ ज़्यादा मॉनिटर जाँचने दें: `PROBE_MONITORING_WORKERS` बढ़ाएँ, फिर प्रोब को दोबारा चालू करें। सेल्फ़-होस्टेड OneUptime जो प्रोब चलाता है, उनके लिए यह Docker Compose में `config.env` का `GLOBAL_PROBE_1_MONITORING_WORKERS` है (जिस प्रोब का नाम `GLOBAL_PROBE_2_NAME` में है, उसके लिए `GLOBAL_PROBE_2_MONITORING_WORKERS`), या Helm चार्ट की values में प्रोब का `monitoringWorkers`।
- उसे ज़्यादा CPU और मेमोरी दें, या उसी `PROBE_ID` और `PROBE_KEY` के साथ उसकी एक और कॉपी चलाएँ: कॉपियाँ उसके मॉनिटर आपस में बाँट लेती हैं।

एक प्रोब एक साथ ज़्यादा से ज़्यादा `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` नेटवर्क डिवाइस पोल करता है, डिफ़ॉल्ट सेटिंग्स के साथ 25, और जगह मिलते ही और माँगता है। वह उनमें तब पीछे रह जाता है जब उसकी पोल क्षमता से ज़्यादा डिवाइस बाकी हों, जैसे जब उनमें से कई जवाब नहीं देते और उनके पोल टाइमआउट तक चलते हैं। उसे बराबरी पर लाने के लिए:

- प्रोब को अपडेट करें। पुराना प्रोब अपने डिवाइस मिनट में सिर्फ़ एक बार माँगता है, इसलिए वह मिनट में ज़्यादा से ज़्यादा `NETWORK_DEVICE_POLL_FETCH_LIMIT` डिवाइस पोल करता है, डिफ़ॉल्ट रूप से 250।
- उसे एक साथ ज़्यादा डिवाइस पोल करने दें: `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` बढ़ाएँ, फिर प्रोब को फिर से चालू करें। सेल्फ़-होस्टेड OneUptime जो प्रोब चलाता है, उनके लिए यह Docker Compose में `config.env` का `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` है (जिस प्रोब का नाम `GLOBAL_PROBE_2_NAME` में है, उसके लिए `GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY`), या Helm चार्ट की वैल्यू में प्रोब का `networkDevicePollConcurrency`।
- उसे ज़्यादा CPU और मेमोरी दें, या उसी `PROBE_ID` और `PROBE_KEY` के साथ उसकी एक और कॉपी चलाएँ: कॉपियाँ उसके डिवाइस आपस में बाँट लेती हैं।
- उसके कुछ डिवाइस किसी दूसरे प्रोब पर ले जाएँ।

जब तक वह अपने डिवाइस में पीछे रहता है, उसका पेज बताता है कि वह एक मिनट में कितने डिवाइस पोल करता है, हर डिवाइस को तय जितनी बार पोल करने के लिए उसे कितने पोल करने होंगे, और बराबर चलते रहने के लिए `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` को कितनी कॉपियों पर किस मान पर सेट करना है। उसके स्वामियों को मिलने वाली सूचना भी यही बताती है। जिन प्रोब को सेल्फ़-होस्टेड OneUptime ख़ुद चलाता है, उनके लिए एडमिन डैशबोर्ड का OneUptime स्वास्थ्य बताता है कि क्या सेट करना है।

### जब किसी प्रोब की इंटरनेट पहुँच चली जाए

जो प्रोब इंटरनेट तक पहुँचता है, वह शुरू होने पर और हर दस मिनट में जाँचता है कि वह अब भी पहुँचता है: वह अपनी प्रॉक्सी सेटिंग्स से होकर HTTPS पर google.com, facebook.com, microsoft.com, youtube.com और apple.com से पूछता है। जब वह इनमें से किसी तक पहुँचा था और अब किसी तक नहीं पहुँचता, तो उसका बाहर का रास्ता बंद हो गया है (फ़ायरवॉल या प्रॉक्सी में बदलाव, उसके होस्ट पर विफल होता DNS रिज़ॉल्वर, NAT गेटवे का आउटेज), और इसके साथ किसी सार्वजनिक पते की हर जाँच विफल होती है। तब प्रोब:

- एक पंक्ति लॉग करता है जो यह बताती है, और अपने चेक-इन के साथ बताता है कि कब और क्यों: Admin Dashboard में OneUptime स्वास्थ्य इसका नाम लेता है, और कस्टम प्रोब का पेज **इंटरनेट पहुँच** के अंतर्गत यह बताता है;
- सार्वजनिक पतों की अपनी विफल जाँचों के नतीजे तब तक रोके रखता है जब तक वह फिर से साइटों तक नहीं पहुँचता, जैसा OneUptime Cloud के प्रोब करते हैं, ताकि उनके मॉनिटर एक साथ डाउन होने के बजाय अपनी स्थिति बनाए रखें। विफल जाँच साइटों से फिर से पूछती है, इसलिए रोकना पहली विफल जाँच से शुरू होता है। निजी पतों की जाँचें (RFC 1918, CGNAT और IPv6 यूनीक-लोकल पते, सिंगल-लेबल नाम, `.local` या `.internal` पर ख़त्म होने वाले नाम, और ऐसे पतों में रिज़ॉल्व होने वाले नाम) फिर भी रिपोर्ट होती हैं, और हर Test Monitor रन भी। किसी सिंथेटिक या कस्टम कोड मॉनिटर की विफल जाँचें भी रोकी जाती हैं, अगर उसकी स्क्रिप्ट में लिखे सभी पते सार्वजनिक हों।

हर विफल जाँच को जैसी है वैसी रिपोर्ट करने के लिए `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` सेट करें। जो प्रोब शुरू होने के बाद से इनमें से किसी साइट तक नहीं पहुँचा, जैसे एयर-गैप्ड नेटवर्क में कोई प्रोब, वह कभी कोई नतीजा नहीं रोकता: वह हर जाँच वैसे ही रिपोर्ट करता है जैसे हमेशा करता था।

जिस नेटवर्क को इंटरनेट से अलग रखा गया है, उसमें `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` सेट करें, ताकि आपके फ़ायरवॉल को इन साइटों तक पहुँचने की कोई कोशिश न दिखे। तब प्रोब इनमें से किसी से नहीं पूछता: न शुरू होने पर, न हर दस मिनट में, और न किसी विफल जाँच के बाद। वह Google, Microsoft और Apple के मेल सर्वरों को भी नहीं आज़माता, जैसा पिंग न भेज सकने वाला प्रोब तब करता है जब इंटरनेट का कोई मेल सर्वर पोर्ट 25 पर जवाब नहीं देता। वह हर विफल जाँच को जैसी है वैसी ही रिपोर्ट करता है, और कस्टम प्रोब का पेज **इंटरनेट पहुँच** के अंतर्गत **जाँच बंद है** दिखाता है।

सेल्फ़-होस्टेड OneUptime जो प्रोब चलाता है, उनके लिए Docker Compose में `config.env` में `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` सेट करें (जिस प्रोब का नाम `GLOBAL_PROBE_2_NAME` में है, उसके लिए `GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE`) और `npm start` चलाएँ, या Helm चार्ट की values में `probes.<name>.holdResultsWhenOffline: false` सेट करें और `helm upgrade` चलाएँ। `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` और `probes.<name>.internetAccessCheckEnabled: false` इसी तरह यह जाँच बंद करते हैं।

जब एक से ज़्यादा प्रोब एक ही मॉनिटर की जाँच करते हैं, तो OneUptime उस प्रोब का नाम भी लेता है जो वह विफल करता है जो दूसरे पास करते हैं: कम से कम 10 ऐसे मॉनिटर की उसकी 80% से ज़्यादा जाँचें, जिन्हें किसी दूसरे प्रोब ने पिछले 10 मिनट में अप देखा। OneUptime स्वास्थ्य यह बताता है, और कस्टम प्रोब का पेज **दूसरे प्रोब** के अंतर्गत।

### प्रोब के अंदर से परीक्षण करें

हो सकता है कि प्रोब आपके कंप्यूटर से अलग पतों तक पहुँचे और अलग नाम पाए। प्रोब के कंटेनर में चलाई गई ये कमांड दिखाती हैं कि प्रोब को क्या दिखता है:

| कमांड | यह क्या दिखाती है |
| --- | --- |
| `ping -c 3 <address>` | कोई पता ping का जवाब देता है या नहीं। |
| `traceroute <address>` | किसी पते तक का रास्ता। |
| `oneuptime lookup <name>` | किसी नाम के पते, जैसे प्रोब की जाँचें उन्हें पाती हैं। |
| `oneuptime lookup <address>` | किसी पते का नाम, प्रोब के हर DNS सर्वर से। नेटवर्क स्कैन होस्ट को इसी नाम से दिखाते हैं। |
| `oneuptime in-container fetch <URL>` | वह HTTP स्थिति जिसके साथ कोई URL जवाब देता है, या वह जवाब क्यों नहीं देता। |
| `oneuptime in-container date` | प्रोब की घड़ी। |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

19.1 से पहले के प्रोब में `nslookup` है, `oneuptime lookup` नहीं।

प्रोब की इमेज में न शेल है, न कोई और टूल। अपने टूल इस्तेमाल करने के लिए ऐसा कंटेनर शुरू करें जो प्रोब का नेटवर्क साझा करता हो:

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### अन्य समस्याएँ

:::details प्रोब शुरू होते ही रुक जाता है
उसका लॉग बताता है कि क्या कमी है: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, या `PROBE_ID is not set`। जब तीनों सेट हों पर ID और कुंजी किसी प्रोब से मेल न खाएँ, तो OneUptime उन्हें अस्वीकार करता है और प्रोब तुरंत रुक जाता है, उसके लॉग में OneUptime के जवाब के साथ: `No probe has this ID and key`। **आईडी और कुंजी दिखाएँ** से ID और कुंजी फिर से कॉपी करें।

जब ID किसी प्रोब की हो और कुंजी उसकी कुंजी न हो, तो प्रोब का पेज भी, उसकी कनेक्शन स्थिति के नीचे, यह बताता है: प्रोब को पिछली बार कब अस्वीकार किया गया, और किस पते से, 24 घंटे तक।
:::

:::details OneUptime तक पहुँच न होने के दौरान प्रोब शुरू हुआ
वह कोशिश करता रहता है, और OneUptime के जवाब देते ही जुड़ जाता है: पहली विफलता के 30 सेकंड बाद, फिर लगभग हर मिनट में। हर विफलता लॉग होती है, कि क्या गलत हुआ और प्रोब फिर कब कोशिश करेगा, `Failed to register probe` से शुरू होकर। जब तक वह जुड़ नहीं जाता, `/status/ready` जवाब देता है कि वह अभी रजिस्टर नहीं हुआ है।
:::

:::details होस्ट के रीस्टार्ट होने के बाद प्रोब डिस्कनेक्टेड है
वह बिना रीस्टार्ट पॉलिसी के शुरू किया गया था, इसलिए वह रुका रहा। उसे `docker start oneuptime-probe` से शुरू करें, फिर `docker update --restart unless-stopped oneuptime-probe` से उसे पॉलिसी दें, ताकि अगले रीस्टार्ट के बाद वह अपने आप शुरू हो।
:::

:::details किसी के कुंजी रीसेट करने तक प्रोब चल रहा था
प्रोब के पेज पर **प्रोब कुंजी रीसेट करें** नई कुंजी बनाता है, और पुरानी तुरंत काम करना बंद कर देती है। **आईडी और कुंजी दिखाएँ** से नई कुंजी कॉपी करें, उसे `PROBE_KEY` के रूप में सेट करें और प्रोब रीस्टार्ट करें।

तब तक, प्रोब का पेज उसकी कनेक्शन स्थिति के नीचे यह बताता है: प्रोब को पिछली बार कब अस्वीकार किया गया, किस पते से, और यह कि वह जो कुंजी भेजता है वह रीसेट से पहले वाली है।
:::

:::details सेल्फ़-होस्टेड ग्लोबल प्रोब दो बार दिखता है, और पुराना डिस्कनेक्टेड रहता है
ग्लोबल प्रोब केवल अपनी कुंजी से पहचाना जाता है। नई कुंजी के साथ शुरू होने पर, वह उसी नाम के एक नए ग्लोबल प्रोब के रूप में रजिस्टर होता है, और हर मॉनिटर पुराने पर ही रहता है, जो **डिस्कनेक्टेड** रहता है। ऐसा तब होता है जब कुंजी फिर से बनाई जाती है, उदाहरण के लिए Argo CD के तहत Helm चार्ट द्वारा, या `gitops: argocd` के बिना `helm template` द्वारा। तब सर्वर का लॉग नए प्रोब का नाम लेता है और बताता है कि क्या करना है। OneUptime मॉनिटर कभी अपने आप नहीं ले जाता: `REGISTER_PROBE_KEY` वाला कोई भी किसी भी नाम का प्रोब रजिस्टर कर सकता है, इसलिए नाम से कुछ साबित नहीं होता। जो ग्लोबल प्रोब एक दिन से ज़्यादा समय से **डिस्कनेक्टेड** है, वह अब नए मॉनिटर को नहीं दिया जाता।

मॉनिटर की फिर से जाँच करवाने के लिए, Admin Dashboard में **सेटिंग्स > वैश्विक प्रोब** के अंतर्गत इनमें से एक करें:

- प्रोब को उसकी पुरानी कुंजी वापस दें। पुरानी पंक्ति पर **ID और कुंजी दिखाएं** चुनें, वह कुंजी प्रोब की `PROBE_KEY` के रूप में सेट करें (Helm चार्ट की वैल्यू में प्रोब की `key`, या `config.env` में `GLOBAL_PROBE_1_KEY`), प्रोब को रीस्टार्ट करें, फिर नई पंक्ति हटाएँ।
- या पुरानी पंक्ति पर **मॉनिटर स्थानांतरित करें** चुनें और नया प्रोब चुनें। पुराने प्रोब का हर मॉनिटर, हर प्रोजेक्ट में, एक ही चरण में उस पर चला जाता है। जो मॉनिटर पहले से दोनों पर चलता है, वह दोनों रखता है। फिर पुरानी पंक्ति हटाएँ।

कुंजी को पिन करें ताकि वह फिर न बदले: Helm चार्ट के साथ, प्रोब की `key` या `existingSecret` सेट करें, या `gitops: argocd` (चार्ट का [Argo CD और `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) देखें)।
:::

:::details कोई मॉनिटर कहता है कि वह किसी निजी पते तक नहीं पहुँच सकता
जब तक आप अनुमति नहीं देते, प्रोब निजी पतों को अस्वीकार करते हैं। प्रोब पर `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` सेट करें और उसे रीस्टार्ट करें: [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access) देखें।
:::

अगर फिर भी समस्या रहे, तो [GitHub](https://github.com/oneuptime/oneuptime) पर issue बनाएँ या [सपोर्ट से संपर्क करें](https://oneuptime.com/support)।

## अगले कदम

:::cards
- [मॉनिटर बनाना](/docs/monitor/create-monitor): चुनें कि क्या जाँचना है, और कौन-से प्रोब उसे जाँचें।
- [आने वाले अनुरोध Ingress](/docs/probe/incoming-request-ingress): बिना इंटरनेट पहुँच वाली सेवाओं को प्रोब के ज़रिए हार्टबीट भेजने दें।
- [पैकेट कैप्चर](/docs/probe/packet-capture): प्रोब जो ट्रैफ़िक देखता है, उसे डैशबोर्ड से कैप्चर करें।
- [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access): प्रोब को निजी पतों की जाँच करने दें।
:::
