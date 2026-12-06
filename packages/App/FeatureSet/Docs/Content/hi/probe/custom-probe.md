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
- **OneUptime देखता रहता है कि यह चल रहा है।** प्रोब का हर अनुरोध उसके चलने का संकेत माना जाता है, और प्रोब हर मिनट कम से कम एक अनुरोध भेजता है। लगभग तीन मिनट तक कोई अनुरोध न आने पर प्रोब **डिस्कनेक्टेड** दिखाता है, और उसके मालिकों को सूचना जाती है। जिस प्रोब का कोई मालिक नहीं होता, वह प्रोजेक्ट स्वामियों को सूचित करता है। किसी भी आउटेज की तरह सूचना पाने के लिए, लौटने तक एक ही घटना के साथ, एक [प्रोब स्थिति मॉनिटर](/docs/monitor/probe-status-monitor) जोड़ें: प्रोब के पेज पर **इस प्रोब की निगरानी करें** एक बनाता है।

## शुरू करने से पहले

- **OneUptime Cloud पर Growth प्लान।** प्रोब बनाने के लिए इसकी ज़रूरत होती है। सेल्फ़-होस्टेड इंस्टॉलेशन पर कोई प्लान सीमा नहीं होती।
- **प्रोब बनाने की अनुमति।** यह प्रोजेक्ट स्वामियों, प्रोजेक्ट एडमिन और प्रोजेक्ट सदस्यों के पास होती है, और हर उस व्यक्ति के पास भी जिसकी भूमिका प्रोब बनाने देती है।
- **उस नेटवर्क में एक मशीन जिसकी आप निगरानी करना चाहते हैं।** इसमें Docker, Docker Compose या Kubernetes, प्रोब जिन सेवाओं की जाँच करेगा उन तक रूट, और `ONEUPTIME_URL` तक बाहर जाने वाला HTTPS होना चाहिए। Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## प्रोब इंस्टॉल करें

:::steps
### प्रोब बनाएँ

**मॉनिटर → सेटिंग्स → प्रोब** खोलें और **प्रोब बनाएँ** पर क्लिक करें। इसे **नाम** और **विवरण** दें: दोनों ज़रूरी हैं। **और फ़ील्ड** में **प्रोब लोगो** , **नए मॉनिटर में जोड़ें** , जिससे हर नया मॉनिटर इस प्रोब को चुने हुए शुरू होता है, और **लेबल** हैं।

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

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
Put the probe's key in a Secret first, so that the Deployment does not hold it:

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

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

होस्ट नेटवर्किंग के बिना, जैसे ऊपर वाले Kubernetes Deployment में या ब्रिज नेटवर्क पर Docker के साथ, प्रोब की जाँचें होस्ट के अपने पते से मशीन से बाहर जाती हैं, जिसे प्रोब अपने कंटेनर के अंदर से नहीं देख सकता। `PROBE_HOST_IP_ADDRESSES` उसे यह पता बताता है, ताकि [सुरक्षा इवेंट](/docs/telemetry/security-events) प्रोब की पोलिंग, डिस्कवरी और मॉनिटर जाँचों को उसका अपना काम पहचानें। Kubernetes Deployment इसे `status.hostIPs` से सेट करता है, जिसमें डुअल-स्टैक नोड के दोनों पते होते हैं; 1.29 से पुराने Kubernetes पर `status.hostIP` इस्तेमाल करें। Docker ब्रिज नेटवर्क पर होस्ट का पता खुद दें, जैसे `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`।

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### जाँचें कि यह कनेक्ट होता है

एक-दो मिनट में **कस्टम प्रोब** टेबल में प्रोब की **स्थिति** **कनेक्टेड** दिखाती है। अगर यह अब भी **डिस्कनेक्टेड** है, तो प्रोब के लॉग में कारण लिखा होता है: [डिस्कनेक्ट हुए प्रोब की जाँच](#डिस्कनेक्ट-हुए-प्रोब-की-जाँच) देखें।

### प्रोब से किसी मॉनिटर की जाँच करवाएँ

प्रोब केवल उन मॉनिटर की जाँच करता है जिनमें वह जोड़ा गया है। नया मॉनिटर अपने प्रोब **मॉनिटर बनाएं** के **प्रोब और अंतराल** चरण में चुनता है। पहले से मौजूद मॉनिटर के लिए उसे खोलें और **कॉन्फ़िगरेशन → प्रोब और अंतराल** पर जाएँ। इस पेज पर तीन कार्ड हैं:

- **निगरानी अंतराल** : मॉनिटर का हर प्रोब कितनी बार इसकी जाँच करता है। अंतराल चुनें और वह तुरंत सेव हो जाता है। Synthetic, Custom Code और SSL प्रमाणपत्र मॉनिटर के लिए 5 मिनट या उससे लंबे अंतराल दिए जाते हैं; जो मॉनिटर पहले से छोटे अंतराल पर है, या API से तय किए गए शेड्यूल पर है, वह उसे बनाए रखता है और सूची में दिखाता है।
- **प्रोब** : **प्रोब जोड़ें** पर क्लिक करें और अपना कस्टम प्रोब चुनें। किसी प्रोब से इस मॉनिटर की जाँच बंद करवाने के लिए, पंक्ति के मेन्यू में **संपादित करें** से उसे बंद करें, या पंक्ति हटा दें।
- **प्रोब सहमति** : मॉनिटर की स्थिति बदलने से पहले उसके कितने प्रोब को एक ही नतीजा दिखना चाहिए, जो वाक्य "जब ... प्रोब सहमत हों, तब इस मॉनिटर की स्थिति बदलें" में भरा जाता है। सभी के लिए बॉक्स खाली छोड़ें। केवल चालू और कनेक्टेड प्रोब हिस्सा लेते हैं, इसलिए उससे बड़ी संख्या का मतलब भी सभी है। बॉक्स छोड़ने या **Enter** दबाने पर संख्या सेव होती है।

जिन मॉनिटर की जाँच प्रोब नहीं करते (मैनुअल, आने वाले अनुरोध, आने वाला ईमेल, सर्वर, नेटवर्क डिवाइस और टेलीमेट्री मॉनिटर), उनका प्रोब और अंतराल पेज नहीं होता।
:::

> [!TIP]
> जिस प्रोब को निजी पतों की जाँच करनी है, जैसे `http://10.0.0.5/health`, उसे `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` चाहिए। जब तक आप अनुमति नहीं देते, प्रोब निजी पतों को अस्वीकार करते हैं: [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access) देखें। यदि आपको होस्ट पोर्ट पर पैसिव Syslog या फ़्लो कलेक्शन नहीं चाहिए, तो `PROBE_SYSLOG_RECEIVER_ENABLED=false` और `PROBE_NETFLOW_RECEIVER_ENABLED=false` सेट करें (या अपने सर्वर की `/install/probe` स्क्रिप्ट उपयोग करें, जो उन्हें डिफ़ॉल्ट रूप से बंद रखती है)।

## प्रोब अपडेट करें

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

फिर [प्रोब चलाएँ](#प्रोब-चलाएँ) वाला कमांड दोबारा चलाएँ।
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

प्रोब के पेज पर **प्रोब स्थिति** के नीचे वह संस्करण दिखता है जो वह चलाता है। 17.1.0 से पुराना प्रोब किसी [वन-टाइम कोड सीक्रेट](/docs/monitor/monitor-secrets#वन-टाइम-कोड-से-साइन-इन-करना) के कोड नहीं बना सकता: उसका पेज यह बताता है, और वह जिस मॉनिटर की जाँच करता है, उसका फ़ॉर्म भी। यही बात उस प्रोब पर भी लागू होती है जो किसी API मॉनिटर की ऐसी अनुरोध बॉडी भेजने के लिए बहुत पुराना है जो JSON ऐरे, एक मान या टेक्स्ट हो।

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

जब कोई प्रोब OneUptime से एक या अधिक मेजर रिलीज़ पीछे रह जाता है, तो उसके स्वामियों को एक बार बताया जाता है, साथ में यह कि उसमें क्या नहीं है और इस सेक्शन का लिंक; बिना स्वामी वाला प्रोब प्रोजेक्ट स्वामियों को बताता है। उन्हें दोबारा तभी बताया जाता है जब वह किसी बाद की मेजर रिलीज़ से पीछे रह जाए, या अपडेट होने के बाद फिर से पीछे रह जाए। हर व्यक्ति **उपयोगकर्ता सेटिंग्स → सूचना सेटिंग्स** में **प्रोब एक मेजर रिलीज़ पीछे** से चुनता है कि उसे यह कैसे पता चले: शुरुआत में ईमेल से। जो प्रोब सिर्फ़ माइनर रिलीज़ से पीछे है, वह अपने पेज पर यह दिखाता है, और किसी को नहीं बताया जाता।

## चेक-इन करते समय प्रोब क्या भेजता है

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| फ़ील्ड | कब भेजा जाता है | OneUptime इससे क्या करता है |
| --- | --- | --- |
| `probeVersion` | हर अनुरोध के साथ | प्रोब जो रिलीज़ चला रहा है उसे सहेजता है। उसका पेज और **कस्टम प्रोब** बताते हैं कि वह OneUptime से पुराना कब है, और एक मेजर रिलीज़ पीछे रह जाने पर उसके स्वामियों को एक बार बताया जाता है। |
| `probeCapabilities` | हर अनुरोध के साथ | प्रोब को सिर्फ़ वही काम देता है जो वह कर सकता है। जिस जाँच को नए प्रोब की ज़रूरत है, वह प्रोब को अपडेट करने को कहने वाले वाक्य के साथ विफल होती है। |
| `probeInterfaceAddresses` | हर मिनट एक बार | प्रोब के नेटवर्क इंटरफ़ेस के पते, और `PROBE_HOST_IP_ADDRESSES` उसे जो पते देता है, उन्हें सहेजता है। [सुरक्षा इवेंट](/docs/telemetry/security-events) इनसे आपके नेटवर्क फ़्लो में प्रोब की अपनी पोलिंग, डिस्कवरी और मॉनिटर जाँचों को पहचानते हैं, और ब्लॉकलिस्ट इन्हें कभी ब्लॉक नहीं करती। लूपबैक, लिंक-लोकल और मल्टीकास्ट पते छोड़ दिए जाते हैं। |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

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
- **मॉनिटर की HTTP जाँचें** : Website, API, बाहरी स्थिति पृष्ठ, Custom Code, SSL प्रमाणपत्र, Synthetic और डोमेन मॉनिटर। SSL प्रमाणपत्र और Synthetic मॉनिटर `HTTPS_PROXY_URL` इस्तेमाल करते हैं, या केवल वही सेट होने पर `HTTP_PROXY_URL`।
- **बाकी जाँचें नहीं।** Ping, Port, DNS, SNMP और दूसरी जाँचें जो HTTP नहीं हैं, सीधे कनेक्ट करती हैं।

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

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
| `Cannot assign requested address` | प्रोब के नेटवर्क नेमस्पेस में IPv6 बंद है। `net.ipv6.conf.all.disable_ipv6` और `net.ipv6.conf.lo.disable_ipv6` जाँचें: प्रोब के अंदर `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` बंद होने पर `1` प्रिंट करता है। होस्ट नेटवर्किंग के साथ ये होस्ट की सेटिंग हैं। |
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

- **किन होस्ट से पूछा जाता है:** खोजे गए वे होस्ट जिनके पास न SNMP सिस्टम नाम है न रिवर्स-DNS (PTR) नाम, और केवल निजी पतों (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) या कैरियर-ग्रेड NAT पतों (`100.64.0.0/10`) पर। सार्वजनिक पतों से कभी नहीं पूछा जाता, और जिस होस्ट की प्रोब से हुई रिवर्स-DNS खोज ने नाम लौटाया, उसे कभी क्वेरी नहीं भेजी जाती। जिस होस्ट की खोज विफल हुई, टाइम आउट हुई, या खोज का समय-बजट खत्म होने पर छोड़ दी गई, उससे फिर भी पूछा जा सकता है, भले ही उसका PTR रिकॉर्ड हो।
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | एक मॉनिटर की जाँच की समय-सीमा, जिसके बाद जाँच छोड़ दी जाती है और अगले चक्र में दोबारा की जाती है। Synthetic स्क्रिप्ट का टाइमआउट बढ़ाने पर डिफ़ॉल्ट भी बढ़ता है, ताकि कोई स्क्रिप्ट बीच में न कटे। |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Synthetic मॉनिटर स्क्रिप्ट का टाइमआउट, मिलीसेकंड में। |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | `true` पर सेट करें ताकि Synthetic मॉनिटर में Chromium अपने ही sandbox के अंदर चले। इसे तभी चालू करें जब प्रोब का कंटेनर ऐसी seccomp प्रोफ़ाइल के साथ चलता हो जो sandbox की अनुमति देती है, जैसे Playwright की: उसके बिना Chromium शुरू नहीं हो सकता। जब तक यह बंद है, प्रोब शुरू होते समय लॉग में एक चेतावनी लिखता है। |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | इस प्रोब पर ब्राउज़र स्लॉट की प्रतीक्षा कर रहे Synthetic मॉनिटर रन की अधिकतम संख्या, जिसके बाद प्रोब और काम लेना बंद कर देता है, न्यूनतम 1। डिफ़ॉल्ट मान प्रोब की सिंथेटिक समवर्ती क्षमता का चार गुना (कम से कम 4) होता है। |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Custom Code मॉनिटर स्क्रिप्ट का टाइमआउट, मिलीसेकंड में। |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | `true` पर सेट करें ताकि इस प्रोब के Website, API, बाहरी स्थिति पृष्ठ और Custom Code मॉनिटर निजी पतों तक पहुँच सकें। [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access) देखें। |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | इस प्रोब के SSL प्रमाणपत्र, Website और API मॉनिटर, ब्राउज़र की तरह, प्रमाणपत्र के जारीकर्ता से पूछते हैं कि क्या उसने प्रमाणपत्र रद्द कर दिया है। पूछना बंद करने के लिए `false` पर सेट करें, जैसे बिना इंटरनेट पहुँच वाले प्रोब पर। जिस जारीकर्ता तक प्रोब नहीं पहुँच पाता, उसे कभी रद्दीकरण नहीं माना जाता: प्रोब हर उस रिस्पॉन्डर के लिए कुछ सेकंड इंतज़ार करता है जिस तक वह नहीं पहुँच पाता, लगभग हर 5 मिनट में एक बार। [SSL प्रमाणपत्र मॉनिटर](/docs/monitor/ssl-certificate-monitor) देखें। |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | मेगाबाइट में मेमोरी, जिसमें यह प्रोब प्रमाणपत्र रद्दीकरण सूचियाँ (CRL) रखता है, न्यूनतम 1। हर CRL उसके जारीकर्ता के अगले अपडेट तक, अधिकतम एक घंटे, रखी जाती है, और फिर केवल तभी दोबारा डाउनलोड की जाती है जब वह बदल गई हो। अगर आपके मॉनिटर जिन CRL का उपयोग करते हैं वे इसमें नहीं समातीं, तो प्रोब उनमें से कुछ को समय से पहले डाउनलोड करता है, और घंटे में अधिकतम एक बार लॉग में चेतावनी लिखता है। |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | प्रोब एक साथ कितने नेटवर्क डिवाइस पोल करता है। बहुत से डिवाइस पोल करने वाले प्रोब के लिए इसे बढ़ाएँ। |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | विफल नेटवर्क मॉनिटर जाँचों के बाद प्रोब एक साथ अधिकतम कितने ट्रेसरूट चलाता है, 1 से 64 तक। |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | OneUptime के व्यस्त होने पर प्रोब की मेमोरी में रखे जाने वाले न भेजे गए जांच परिणामों की अधिकतम संख्या, 1 से 50000 तक। |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | OneUptime को एक बैच अनुरोध में प्रोब द्वारा भेजे जाने वाले नेटवर्क डिवाइस पोल परिणामों की अधिकतम संख्या, 1 से 100 तक। |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | नेटवर्क डिवाइस पोल परिणामों का आंशिक बैच भेजने से पहले मिलीसेकंड में अधिकतम प्रतीक्षा समय, 0 से 10000 तक। |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | OneUptime के व्यस्त होने पर प्रोब की मेमोरी में रखे जाने वाले न भेजे गए नेटवर्क डिवाइस पोल परिणामों की अधिकतम संख्या, 1 से 20000 तक। |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#चेक-इन-करते-समय-प्रोब-क्या-भेजता-है). |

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

Syslog रिसीवर एक मिनट में अधिकतम `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` संदेश आगे भेजता है, डिफ़ॉल्ट रूप से `600`। उसके बाद भी वह उन संदेशों को आगे भेजता रहता है जिन्हें वह नेटवर्क इवेंट के रूप में पढ़ता है, उतने ही और, बाकी को छोड़ देता है और लॉग में लिखता है कि उसने कितने छोड़े।

`PROBE_NAME` और `PROBE_DESCRIPTION` केवल वे प्रोब पढ़ते हैं जो `REGISTER_PROBE_KEY` से खुद को रजिस्टर करते हैं, जैसे वे प्रोब जिन्हें सेल्फ़-होस्टेड इंस्टॉलेशन सभी प्रोजेक्ट के लिए चलाता है। कस्टम प्रोब अपना नाम और विवरण डैशबोर्ड से लेता है।

## समस्या निवारण

### डिस्कनेक्ट हुए प्रोब की जाँच

जब प्रोब के OneUptime को भेजे अनुरोध सफल होना बंद हो जाते हैं, तो प्रोब को `Disconnected` चिह्नित किया जाता है। प्रोब का लॉग बताता है कि हर विफल अनुरोध कहाँ अटका, इसलिए आपको शायद ही कभी अंदाज़ा लगाना पड़ता है।

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### शुरू होने पर प्रिंट हुआ एनवायरनमेंट ब्लॉक पढ़ें

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### विफलता रिपोर्ट ढूँढें

OneUptime को भेजा हर विफल अनुरोध `stalledAt` और `whatThisMeans` वाला एक ब्लॉक लॉग करता है। `stalledAt` वह चरण है जिसे अनुरोध कभी पार नहीं कर सका:

| `stalledAt` | इसका मतलब |
| --- | --- |
| `SocketAssignment` | मशीन से कुछ बाहर नहीं गया। सॉकेट पूल भरा हुआ था, या सेट की गई प्रॉक्सी ने अपनी CONNECT टनल कभी पूरी नहीं की। |
| `TcpConnect` | मशीन ने SYN भेजा और कुछ वापस नहीं आया: कोई फ़ायरवॉल या सुरक्षा उपकरण पैकेट गिरा रहा है, या होस्ट तक पहुँचा नहीं जा सकता। |
| `TlsHandshake` | TCP जुड़ गया, TLS कभी पूरा नहीं हुआ। आम तौर पर TLS जाँचने वाला कोई बीच का उपकरण। |
| `RequestSend` | जुड़ गया, पर अनुरोध कभी पूरा नहीं लिखा गया: दूसरी तरफ़ ने पढ़ना बंद कर दिया। |
| `WaitingForServerResponse` | अनुरोध पहुँच गया और सर्वर ने कुछ वापस नहीं भेजा। **प्रोब का नेटवर्क ठीक है** : OneUptime सर्वर, उसका लोड बैलेंसर और उसकी रिवर्स प्रॉक्सी जाँचें। |
| `ResponseBody` | सर्वर ने जवाब देना शुरू किया और बीच में अटक गया। |
| `Unknown` | प्रोब यह नहीं बता सका कि अनुरोध कहाँ रुका। आगे नीचे दिया कनेक्टिविटी सेल्फ़-टेस्ट पढ़ें। |

वही ब्लॉक `deadlineOverrunInMs` भी बताता है। अगर 45000ms की समय-सीमा में असल घड़ी के हिसाब से 45000ms से बहुत ज़्यादा लगा, तो प्रोब की प्रोसेस खुद अटकी हुई थी: नेटवर्क की जाँच से पहले ब्लॉक में `probeProcess.eventLoopMaxDriftInMs` देखें।

#### कनेक्टिविटी सेल्फ़-टेस्ट पढ़ें

लगातार तीन विफलताओं के बाद प्रोब उसी सर्वर को एक-एक परत करके जाँचता है (पहले DNS, फिर TCP, फिर TLS, फिर असली HTTP राउंड ट्रिप) और हर चरण को उसके समय के साथ लॉग करता है। जो चरण सबसे पहले विफल होता है, वही आपका जवाब है। प्रॉक्सी सेट होने पर प्रोब प्रॉक्सी तक का हिस्सा जाँचता है, क्योंकि वह असल में केवल वही हिस्सा तय करता है। यह टेस्ट हर पाँच मिनट में ज़्यादा से ज़्यादा एक बार चलता है।

#### धीमे अनुरोधों पर विफल होने से पहले नज़र रखें

जो अनुरोध सफल होते हैं पर `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` से ज़्यादा समय लेते हैं, वे लगे समय के साथ लॉग होते हैं। जो प्रोब 20 सेकंड वाले अनुरोध लॉग करने लगे, वह 45 सेकंड की समय-सीमा पार करने की ओर है।
:::

OneUptime सर्वर की तरफ़ भी, जिस प्रोब अनुरोध का जवाब धीरे दिया गया, या जवाब भेजे जाने से पहले प्रोब ने जिसे छोड़ दिया, वह प्रोब की id के साथ लॉग होता है। ये दोनों लॉग मिलकर बताते हैं कि कनेक्शन की किस तरफ़ गड़बड़ी है।

### कोई प्रोब पीछे चल रहा है

जब किसी प्रोब के मॉनिटर अपने जाँच समय के बाद एक मिनट से ज़्यादा इंतज़ार करते हैं, और इसलिए तय से कम बार जाँचे जाते हैं, तो प्रोब **पीछे चल रहा है**। तब **कस्टम प्रोब** टेबल में उसकी **स्थिति** बताती है कि वह कितना पीछे है, जैसे 15 मिनट: उसके सबसे लंबे समय से इंतज़ार कर रहे मॉनिटर ने अपने जाँच समय के बाद इतनी देर इंतज़ार किया है। उसका पेज **मॉनिटर जाँचें** के नीचे यही बताता है, और कब से। जिन प्रोब को सेल्फ़-होस्टेड OneUptime ख़ुद चलाता है, उनके बारे में एडमिन डैशबोर्ड का OneUptime स्वास्थ्य भी बताता है, कि कितना पीछे और कब से। यही बात उन नेटवर्क डिवाइस पर लागू होती है जिन्हें वह पोल करता है: जब वे अपने पोल समय के बाद एक मिनट से ज़्यादा इंतज़ार करते हैं, तो उसकी **स्थिति** भी **पीछे चल रहा है** दिखाती है, और उसका पेज **नेटवर्क डिवाइस पोल** दिखाता है कि कितना पीछे और कब से। तब अपनी बारी का इंतज़ार कर रहा डिवाइस ऑफ़लाइन होने के बजाय अपने मॉनिटर की स्थिति बनाए रखता है, और प्रोब के मालिकों को एक बार सूचित किया जाता है: देखें [नेटवर्क डिवाइस मॉनिटर](/docs/monitor/network-device-monitor#एक-बार-में-एक-डिवाइस)। जब कोई ग्लोबल प्रोब पीछे चलने लगे तो मास्टर एडमिन को बताया जाता है, और जब आपका कोई प्रोब पीछे चलने लगे तो [प्रोब स्थिति मॉनिटर](/docs/monitor/probe-status-monitor) अलर्ट बना सकता है।

कोई प्रोब इसलिए भी पीछे चल सकता है कि OneUptime उसे उसका काम नहीं दे रहा: OneUptime की App रेप्लिका प्रोब के काम के ज़्यादातर अनुरोधों को व्यस्त कहकर लौटा देती हैं, और सारे प्रोब एक साथ पीछे चलने लगते हैं। तब उसका पेज प्रोब पर क्या बदलना है, उसकी जगह यही बताता है, और कब से। प्रोब पर कुछ भी बदलने की ज़रूरत नहीं है, और OneUptime के फिर से काम बाँटते ही वह पिछड़ा काम पूरा कर लेगा। सेल्फ़-होस्टेड OneUptime पर एडमिन डैशबोर्ड का OneUptime स्वास्थ्य उन App रेप्लिका के नाम बताता है, और यह भी कि क्या करना है, सबसे पहले उन्हें फिर से चालू करना। मास्टर एडमिन को उनकी [आउटेज सूचनाएँ](/docs/emails/email-providers#ईमेल-या-प्रोब-रुकने-पर-जानकारी-पाएँ) बताती हैं, और उनमें से हर रेप्लिका अपने लॉग में `Probe alarm:` वाली एक पंक्ति लिखती है।

एक प्रोब एक साथ ज़्यादा से ज़्यादा `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` मॉनिटर जाँचता है, डिफ़ॉल्ट सेटिंग्स के साथ 10, और जगह मिलते ही और माँगता है। वह हर मिनट एक ही समय पर अपने मॉनिटर माँगता है, और जब बाकी काम निपटाने में अगला मिनट लग जाए, तो उसके बाद से वह मिनट में पहले माँगता है, ताकि उसके मॉनिटर अब भी हर मिनट जाँचे जाएँ। वह तब पीछे रह जाता है जब उसकी जाँच क्षमता से ज़्यादा मॉनिटर बाकी हों, जैसे जब उनकी कई जाँचें टाइमआउट तक चलती हैं। उसे बराबरी पर लाने के लिए:

- प्रोब को अपडेट करें। पुराना प्रोब अपने मॉनिटर मिनट में सिर्फ़ एक बार माँगता है, इसलिए एक मिनट में ज़्यादा से ज़्यादा `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` मॉनिटर जाँचता है।
- उसे एक साथ ज़्यादा मॉनिटर जाँचने दें: `PROBE_MONITORING_WORKERS` बढ़ाएँ, फिर प्रोब को दोबारा चालू करें। सेल्फ़-होस्टेड OneUptime जो प्रोब चलाता है, उनके लिए यह Docker Compose में `config.env` का `GLOBAL_PROBE_1_MONITORING_WORKERS` है (जिस प्रोब का नाम `GLOBAL_PROBE_2_NAME` में है, उसके लिए `GLOBAL_PROBE_2_MONITORING_WORKERS`), या Helm चार्ट की values में प्रोब का `monitoringWorkers`।
- उसे ज़्यादा CPU और मेमोरी दें, या उसी `PROBE_ID` और `PROBE_KEY` के साथ उसकी एक और कॉपी चलाएँ: कॉपियाँ उसके मॉनिटर आपस में बाँट लेती हैं।

एक प्रोब एक साथ ज़्यादा से ज़्यादा `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` नेटवर्क डिवाइस पोल करता है, डिफ़ॉल्ट सेटिंग्स के साथ 25, और जगह मिलते ही और माँगता है। वह उनमें तब पीछे रह जाता है जब उसकी पोल क्षमता से ज़्यादा डिवाइस बाकी हों, जैसे जब उनमें से कई जवाब नहीं देते और उनके पोल टाइमआउट तक चलते हैं। उसे बराबरी पर लाने के लिए:

- प्रोब को अपडेट करें। पुराना प्रोब अपने डिवाइस मिनट में सिर्फ़ एक बार माँगता है, इसलिए वह मिनट में ज़्यादा से ज़्यादा `NETWORK_DEVICE_POLL_FETCH_LIMIT` डिवाइस पोल करता है, डिफ़ॉल्ट रूप से 250।
- उसे एक साथ ज़्यादा डिवाइस पोल करने दें: `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` बढ़ाएँ, फिर प्रोब को फिर से चालू करें। सेल्फ़-होस्टेड OneUptime जो प्रोब चलाता है, उनके लिए यह Docker Compose में `config.env` का `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` है (जिस प्रोब का नाम `GLOBAL_PROBE_2_NAME` में है, उसके लिए `GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY`), या Helm चार्ट की वैल्यू में प्रोब का `networkDevicePollConcurrency`।
- उसे ज़्यादा CPU और मेमोरी दें, या उसी `PROBE_ID` और `PROBE_KEY` के साथ उसकी एक और कॉपी चलाएँ: कॉपियाँ उसके डिवाइस आपस में बाँट लेती हैं।
- उसके कुछ डिवाइस किसी दूसरे प्रोब पर ले जाएँ।

जब तक वह अपने डिवाइस में पीछे रहता है, उसका पेज बताता है कि वह एक मिनट में कितने डिवाइस पोल करता है, हर डिवाइस को तय जितनी बार पोल करने के लिए उसे कितने पोल करने होंगे, और बराबर चलते रहने के लिए `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` को कितनी कॉपियों पर किस मान पर सेट करना है। उसके मालिकों को मिलने वाली सूचना भी यही बताती है। जिन प्रोब को सेल्फ़-होस्टेड OneUptime ख़ुद चलाता है, उनके लिए एडमिन डैशबोर्ड का OneUptime स्वास्थ्य बताता है कि क्या सेट करना है।

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### अन्य समस्याएँ

:::details प्रोब शुरू होते ही रुक जाता है
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details किसी के कुंजी रीसेट करने तक प्रोब चल रहा था
प्रोब के पेज पर **प्रोब कुंजी रीसेट करें** नई कुंजी बनाता है, और पुरानी तुरंत काम करना बंद कर देती है। **आईडी और कुंजी दिखाएँ** से नई कुंजी कॉपी करें, उसे `PROBE_KEY` के रूप में सेट करें और प्रोब रीस्टार्ट करें।

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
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
