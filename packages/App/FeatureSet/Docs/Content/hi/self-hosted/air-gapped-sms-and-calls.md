# एयर-गैप्ड SMS और कॉल

शून्य आउटबाउंड इंटरनेट कनेक्टिविटी वाले एयर-गैप्ड, क्लासिफ़ाइड या प्रतिबंधित निजी नेटवर्क के अंदर ऑन-कॉल SMS, पेजर और इंटरैक्टिव वॉइस कॉल अलर्टिंग चलाएँ। OneUptime में ऑन-प्रेमिस सेलुलर मॉडेम, टेलीकॉम SMSC, अस्पताल पेजर और स्थानीय SIP PBX के लिए नेटिव प्रोटोकॉल शामिल हैं।

:::cards
- [आर्किटेक्चर](#आर्किटेक्चर): क्लाउड API के बिना ऑफ़लाइन SMS और वॉइस ऑन-कॉल रिस्पॉन्डर्स तक कैसे पहुँचते हैं।
- [हार्डवेयर SMS गेटवे](#हार्डवेयर-sms-गेटवे): SMSEagle या Teltonika RUTOS सेलुलर राउटर के माध्यम से SMS और कॉल भेजें।
- [नेटिव SMPP v3.4](#नेटिव-smpp-v34): TCP या TLS पर सीधे आंतरिक या कैरियर SMSC से कनेक्ट करें।
- [नेटिव SNPP पेजर](#नेटिव-snpp-पेजर): RFC 1861 ऑन-प्रेमिस पेजिंग टर्मिनल्स के माध्यम से रिस्पॉन्डर्स को पेज करें।
- [ऑफ़लाइन SIP वॉइस गेटवे](#ऑफ़लाइन-sip-वॉइस-गेटवे): Wazo Platform, Asterisk, FreePBX, Cisco CUCM या Avaya पर इंटरैक्टिव DTMF कॉल करें।
:::

## आर्किटेक्चर

एयर-गैप्ड नेटवर्क में, OneUptime ऑफ़लाइन SMS या पेजर ट्रांसपोर्ट को स्टैंडअलोन **SIP वॉइस गेटवे** कंटेनर (`oneuptime/sip-voice-gateway`) के साथ जोड़ता है। प्रत्येक नेटवर्क हॉप आपके निजी LAN या VPC के अंदर रहता है, और सारा स्पीच सिंथेसिस स्थानीय रूप से Piper ONNX या eSpeak-NG के साथ चलता है।

```mermaid title="एयर-गैप्ड SMS और वॉइस अलर्टिंग"
flowchart TB
    App["OneUptime ऐप"]
    Smpp["SMPP SMSC या<br/>SMSEagle मॉडेम"]
    SipGw["SIP वॉइस गेटवे<br/>ऑफ़लाइन Piper TTS"]
    Pbx["ऑन-प्रेम SIP PBX<br/>Asterisk या CUCM"]
    Phone["ऑन-कॉल फ़ोन<br/>SMS और वॉइस"]
    App -->|"SMPP या HTTP"| Smpp
    App -->|"हस्ताक्षरित HTTP"| SipGw
    SipGw -->|"SIP और G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## हार्डवेयर SMS गेटवे

HTTP या प्राइवेट-CA HTTPS के माध्यम से ऑन-प्रेमिस सेलुलर हार्डवेयर गेटवे से सीधे संवाद करने के लिए **HTTP टेम्पलेट** प्रदाता का उपयोग करें:

- **SMSEagle** (NXS, MHD और LXS उपकरण): `SMSEagle` प्रीसेट चुनें, उपकरण का URL (जैसे `https://10.0.0.25`) दर्ज करें, और अपना API एक्सेस टोकन दर्ज करें। SMS (`api/v2/messages/sms`) और TTS/रिंग वॉइस कॉल (`api/v2/calls/tts`) दोनों का समर्थन करता है।
- **Teltonika RUTOS** (RUT241, RUT956, RUTX11 सेलुलर राउटर): `Teltonika` प्रीसेट चुनें, राउटर का पता दर्ज करें, और राउटर क्रेडेंशियल प्रदान करें।
- **कस्टम HTTP / REST उपकरण**: `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}`, और `{{resolveUrl}}` वेरिएबल्स के साथ अपना स्वयं का URL, हेडर, मेथड और JSON या फ़ॉर्म बॉडी टेम्पलेट परिभाषित करें।

आंतरिक स्व-हस्ताक्षरित प्रमाणपत्रों के लिए, अपना आंतरिक CA प्रमाणपत्र **कस्टम CA प्रमाणपत्र** (`customCaPem`) में पेस्ट करें। OneUptime के DNS-पिन्ड प्राइवेट HTTP क्लाइंट के माध्यम से सभी अनुरोध आपके निजी नेटवर्क पर ही रहते हैं।

## नेटिव SMPP v3.4

OneUptime के SMPP v3.4 ट्रांसीवर क्लाइंट का उपयोग करके सीधे आंतरिक एंटरप्राइज़ SMSC, प्राइवेट LTE/5G कोर या कैरियर MPLS बाइंड से कनेक्ट करें:

- कस्टम आंतरिक CA PEM सत्यापन के साथ TCP और TLS का समर्थन करता है। `port` न होने पर OneUptime TLS के साथ भी `2775` से जुड़ता है: जब आपका SMSC TLS किसी दूसरे पोर्ट पर लेता हो, जैसे `2776`, तो `port` सेट करें।
- स्वचालित रूप से GSM-7 और UCS-2 Unicode एन्कोडिंग तय करता है और लंबे अलर्ट को मल्टी-पार्ट UDH कॉनकैटिनेटेड सेगमेंट्स में विभाजित करता है।
- `enquire_link` कीप-अलाइव के साथ स्थायी पूल्ड बाइंड बनाए रखता है और `SmsLog` व ऑन-कॉल टाइमलाइन अपडेट करने के लिए रीयल-टाइम `deliver_sm` डिलीवरी रसीदें (DLR) पार्स करता है।

**Admin Dashboard > सेटिंग्स > कॉल और SMS** में **SMPP** चुनकर और `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber`, तथा वैकल्पिक `customCaPem` प्रदान करके कॉन्फ़िगर करें।

## नेटिव SNPP पेजर

ऑन-प्रेमिस पेजिंग टर्मिनल (Spok, Amcom, PageGate) चलाने वाले अस्पतालों, मैन्युफ़ैक्चरिंग फ़्लोर और यूटिलिटी प्लांट्स के लिए, **SMS प्रदाता** कार्ड के अंतर्गत **SNPP (पेजर)** चुनें:

- TCP (पोर्ट `444`) या TLS पर RFC 1861 लेवल 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, साथ ही वैकल्पिक `LOGI` प्रमाणीकरण और `LEVE` प्राथमिकता) लागू करता है।
- प्रत्येक रिस्पॉन्डर के सूचना फ़ोन नंबर पर कॉन्फ़िगर किए गए संख्यात्मक या अल्फ़ान्यूमेरिक पेजर ID पर रूट करता है।

## ऑफ़लाइन SIP वॉइस गेटवे

स्टैंडअलोन **SIP वॉइस गेटवे** (`rust/crates/ou-sip-gateway`) किसी भी ऑन-प्रेमिस SIP PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) को बिना किसी क्लाउड TTS या CPaaS कॉल के पूरी तरह इंटरैक्टिव OneUptime वॉइस प्रदाता में बदल देता है:

- **सिग्नलिंग:** RFC 2617 MD5 और RFC 7616 SHA-256 Digest प्रमाणीकरण के साथ UDP, TCP या TLS पर RFC 3261 SIP।
- **मीडिया:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) और PCMA (`PT 8`) RTP स्ट्रीमिंग। गेटवे केवल G.711 समझता है, इसलिए आपके PBX को इन दोनों में से कोई एक फ़ॉर्मैट देना होगा। जिस कॉल में दोनों नहीं होते, उसे वह अस्वीकार करता है, और उसका लॉग दिए गए फ़ॉर्मैट के नाम बताता है।
- **घंटी बजने का समय:** जिस व्यक्ति को पेज किया जाता है, उसका फ़ोन 30 सेकंड तक बजता है। अगर इतने समय में कोई कॉल नहीं उठाता, तो गेटवे घंटी बंद कर देता है और OneUptime को बताता है कि किसी ने जवाब नहीं दिया।
- **इंटरैक्टिव DTMF:** RFC 4733 `telephone-event` पैकेट और इन-बैंड Goertzel ऑडियो टोन दोनों को तत्काल प्लेबैक बार्ज-इन (`1` स्वीकार करें, `2` एस्केलेट करें, `3` हल करें) के साथ कैप्चर करता है। कॉल बताती है कि कुंजी से क्या हुआ, जैसे कि घटना स्वीकार हो गई है या आपको उसे हल करने की अनुमति नहीं है, और फिर खत्म हो जाती है। जिस कुंजी से कुछ नहीं होता, उस पर वह यही बताती है और फिर से पूछती है, ज़्यादा से ज़्यादा दो बार। कोई कुंजी न दबाए तो वह सब कुछ दूसरी बार बोलती है।
- **ऑफ़लाइन स्पीच सिंथेसिस:** `/voices` पर माउंट किए गए स्थानीय Piper ONNX न्यूरल वॉइस मॉडल जिन भाषाओं को बोलते हैं, उनके लिए उन्हीं का उपयोग करता है, और हर दूसरी भाषा के लिए अंतर्निर्मित eSpeak-NG का। जब दोनों में से कोई भी व्यक्ति की भाषा नहीं पढ़ सकता, तो कॉल अंग्रेज़ी में बोलती है।
- **प्रमाणीकरण:** सभी `/call`, `/test`, एक्शन लिंक और कॉल-स्थिति वेबहुक अनुरोध HMAC-SHA256 (`X-OneUptime-Signature`) से हस्ताक्षरित होते हैं।

### SIP वॉइस गेटवे डिप्लॉय करें

:::tabs
@tab Docker Compose
```bash title="config.env"
COMPOSE_PROFILES=sip-voice-gateway

# SIP Voice Gateway container settings
SIP_VOICE_GATEWAY_SECRET=replace-with-random-hmac-secret
SIP_PBX_HOST=10.0.0.10
SIP_PBX_PORT=5060
SIP_TRANSPORT=udp
SIP_USERNAME=oneuptime-trunk
SIP_PASSWORD=replace-with-sip-password
SIP_FROM_NUMBER=+14155550100

# Route OneUptime voice calls to the sidecar
GLOBAL_CALL_PROVIDER=sip-voice-gateway
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"gatewayUrl":"http://sip-voice-gateway:3500","fromNumber":"+14155550100"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"sharedSecret":"replace-with-random-hmac-secret"}'
```
@tab Kubernetes
```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  existingSecret:
    name: oneuptime-sip-gateway-secret
    gatewaySecretKey: gatewaySecret
    sipPasswordKey: sipPassword
  sip:
    pbxHost: "10.0.0.10"
    pbxPort: 5060
    transport: udp
    username: "oneuptime-trunk"
    fromNumber: "+14155550100"
  tts:
    engine: auto
    # Optional PVC containing offline Piper .onnx voice models mounted at /voices
    voicesPvcName: ""
  rtp:
    portMin: 10000
    portMax: 10200
    hostNetwork: false

callProvider:
  provider: "sip-voice-gateway"
  configJson: '{"gatewayUrl":"http://oneuptime-sip-voice-gateway:3500","fromNumber":"+14155550100"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

> [!TIP]
> यदि आपका SIP PBX Kubernetes क्लस्टर के बाहर चलता है और उसे NAT के बिना सीधे द्विदिश UDP RTP मीडिया की आवश्यकता है, तो `sipVoiceGateway.rtp.hostNetwork: true` सेट करें और `sipVoiceGateway.sip.localIp` को उस नोड IP पर सेट करें जिस तक PBX पहुँच सकता है।

> [!NOTE]
> हर कॉल ऑडियो रेंज के दो पोर्ट इस्तेमाल करती है, इसलिए डिफ़ॉल्ट रेंज (10000 से 10200) एक साथ 101 कॉल के लिए काफ़ी है। जब एक साथ इससे ज़्यादा लोगों को कॉल किया जाता है, तो अगली कॉल पोर्ट के लिए एक मिनट तक इंतज़ार करती है। उसके बाद वह कोई भी दूसरा खाली पोर्ट इस्तेमाल करती है, और जो फ़ायरवॉल सिर्फ़ इस रेंज को जाने देता है, वह कॉल की आवाज़ रोक सकता है। रेंज बढ़ाने के लिए `sipVoiceGateway.rtp.portMin` और `sipVoiceGateway.rtp.portMax` सेट करें, या `config.env` में `SIP_RTP_PORT_MIN` और `SIP_RTP_PORT_MAX`।

> [!IMPORTANT]
> ऑडियो पोर्ट (10000 से 10200) तक सिर्फ़ आपके PBX को पहुँचना होता है। अपने फ़ायरवॉल में इन्हें सिर्फ़ उसके पते के लिए खोलें, और अगर PBX फ़ोनों से आवाज़ सीधे भिजवाता है (direct media), तो अपने फ़ोनों के पतों के लिए भी। गेटवे आवाज़ और दबाई गई कुंजियाँ सिर्फ़ उसी पते से लेता है जो PBX किसी कॉल के लिए बताता है। पता अनुवाद (NAT) के पीछे वह असली पता एक ही बार सीखता है, कॉल की शुरुआत में। जब वह कुछ और छोड़ देता है, तो हर कॉल में एक बार अपने लॉग में यह लिखता है। अगर आपका PBX आवाज़ को एन्क्रिप्ट कर सकता है, तो `config.env` में `SIP_SRTP_MODE=required` सेट करें, या `sipVoiceGateway.sip.srtpMode: required`।

### ऑफ़लाइन Piper न्यूरल वॉइस इंस्टॉल करें

कंटेनर इमेज में बिना किसी रनटाइम डाउनलोड के **Piper ONNX** न्यूरल TTS बाइनरी (`piper`) और **eSpeak-NG** दोनों पहले से शामिल हैं, ताकि वॉइस कॉल तुरंत ऑफ़लाइन काम करें। eSpeak-NG से प्राकृतिक बहुभाषी न्यूरल आवाज़ों (उदाहरण के लिए फ़्रेंच `fr_FR`, जर्मन `de_DE`, या अंग्रेज़ी `en_US`) पर जाने के लिए `/voices` में युग्मित `.onnx` और `.onnx.json` फ़ाइलें रखें:

1. इंटरनेट से जुड़े स्टेजिंग होस्ट पर वॉइस पैक जोड़े डाउनलोड करें (प्रत्येक `.onnx` मॉडल के लिए उसकी मेल खाती `.onnx.json` साइडकार फ़ाइल आवश्यक है):

```bash title="कई भाषाओं की Piper आवाज़ें तैयार करना"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. `./piper-voices` को एयर-गैप नेटवर्क में स्थानांतरित करें और `sipVoiceGateway.tts.voicesPvcName` द्वारा संदर्भित Kubernetes PersistentVolumeClaim में रखें (या Docker Compose के `sip-voice-gateway-voices` वॉल्यूम में कॉपी करें; छोटे वॉइस पैक ConfigMap के माध्यम से भी माउंट किए जा सकते हैं):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. सत्यापित करें कि गेटवे कंटेनर पर `GET /voices` बिना किसी `warning` के `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, `piperVoices` में आपके मॉडल और खाली `orphanedPiperVoices` सूची लौटाता है। OneUptime प्रत्येक कॉल की भाषा (जैसे `fr-FR`, `de-DE`, या `en-US`) को स्वतः मेल खाने वाली वॉइस फ़ाइल पर रूट करता है।

### कॉल की भाषाएँ

OneUptime गेटवे को बताता है कि जिस व्यक्ति को कॉल की जा रही है उसकी भाषा में क्या कहना है, और वही अंग्रेज़ी में भी। गेटवे कभी एक भाषा को दूसरी भाषा की आवाज़ से नहीं पढ़वाता। हर इंजन OneUptime की ये भाषाएँ बोलता है:

- **Piper** कोई भाषा तब बोलता है जब आपने उसके लिए आवाज़ स्थापित की हो। इन भाषाओं के लिए आवाज़ें उपलब्ध हैं: Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`)।
- **eSpeak-NG** को आवाज़ की फ़ाइलों की ज़रूरत नहीं है। यह OneUptime की सभी भाषाएँ बोलता है, सिवाय 日本語 के, जिसके कांजी यह नहीं पढ़ता।
- **日本語** के लिए कॉल अंग्रेज़ी में बोलती है। Piper के लिए जापानी आवाज़ें हैं, लेकिन उन्हें इमेज में मौजूद Piper से नया Piper चाहिए।

जब दोनों में से कोई इंजन नहीं बोल सकता, जैसे कि आवाज़ की फ़ाइल ख़राब है या डिस्क भरी है, तो गेटवे कॉल नहीं करता। पेज का लॉग कारण बताता है और ऑन-कॉल नीति आगे बढ़ती है। जब तक आवाज़ फिर से काम न करे, `GET /voices` कारण को `warning` में और `GET /healthz` उसे `ttsWarning` में बताता है।

### SIP REGISTER ट्रंक पंजीकरण

डिफ़ॉल्ट रूप से (`SIP_REGISTER_ENABLED=false`), SIP वॉइस गेटवे एक स्टैटिक IP-पीयर ट्रंक के रूप में काम करता है। **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM**, या **FreeSWITCH** जैसे PBX के लिए जिन्हें सक्रिय RFC 3261 `REGISTER` बाइंडिंग की आवश्यकता होती है (या जो NAT के पीछे पंजीकृत SIP खाते पर इनबाउंड DID रूट करते हैं), ट्रंक पंजीकरण सक्षम करें:

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "wazo.internal.gov"
    pbxPort: 5061
    transport: tls
    username: "oneuptime-trunk"
    register:
      enabled: true
      expiresSeconds: 300
      authUsername: "oneuptime-trunk" # optional override when Auth ID differs from username
      contactHost: "" # optional public/NodePort IP for inbound DID routing
```

Docker Compose के लिए `config.env` में `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300`, और वैकल्पिक रूप से `SIP_AUTH_USERNAME` तथा `SIP_PUBLIC_HOST` सेट करें। लाइव पंजीकरण स्थिति (`disabled`, `registering`, `registered`, `failed`), समाप्ति समय, और अवनत स्वास्थ्य `GET /healthz` तथा `POST /test` पर रिपोर्ट किए जाते हैं, और शटडाउन के समय गेटवे `Expires: 0` के साथ सुचारु डी-रजिस्ट्रेशन भेजता है।

### जब OneUptime गेटवे को जवाब नहीं देता

जब OneUptime फिर से शुरू होता है, उदाहरण के लिए अपग्रेड के दौरान, गेटवे आधे मिनट तक उससे दोबारा पूछता रहता है। कॉल करने वाले को लाइन पर बने रहने को कहा जाता है, और OneUptime के जवाब देते ही उसकी कॉल जोड़ दी जाती है।

अगर वह इतने समय में जवाब नहीं देता, तो कॉल करने वाले को बताया जाता है कि कॉल नहीं जोड़ी जा सकती और उसे बाद में फिर कोशिश करनी चाहिए। OneUptime के फिर से जवाब देते ही गेटवे कॉल की सूचना देता है, एक दिन तक, और पॉलिसी के स्वामियों को छूटी हुई कॉल के बारे में बताया जाता है। जो गेटवे उससे पहले खुद फिर से शुरू हो जाता है, वह यह सूचना खो देता है: तब केवल उसका लॉग कॉल का नाम देता है।

रोका जा रहा गेटवे नई कॉल नहीं लेता और चल रही कॉल को एक मिनट तक जारी रहने देता है। Docker Compose और Helm चार्ट उसे 90 सेकंड देते हैं। Kubernetes में `sipVoiceGateway.terminationGracePeriodSeconds` यह समय बदलता है।

### एन्क्रिप्टेड वॉइस मीडिया (SDES-SRTP)

TLS पर SIP (`transport: tls`) के साथ-साथ SIP वॉइस गेटवे **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` और `AES_CM_128_HMAC_SHA1_32`) का समर्थन करता है, जिससे आउटबाउंड कॉल और इनबाउंड B2BUA ब्रिज दोनों में G.711 वॉइस ऑडियो तथा RFC 4733 DTMF अंकों को एंड-टू-एंड एन्क्रिप्ट किया जाता है:

- `off` (डिफ़ॉल्ट): अधिकतम बैकवर्ड संगतता के लिए सादा `RTP/AVP`।
- `optional`: अवसर मिलने पर SDES-SRTP प्रस्तावित करता है और पीयर द्वारा SRTP समर्थित न होने पर `RTP/AVP` पर लौट आता है।
- `required`: केवल `RTP/SAVP` प्रस्तावित करता है और अनएन्क्रिप्टेड पीयर को `488 Not Acceptable Here` के साथ अस्वीकार करता है।

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Docker Compose के लिए `config.env` में `SIP_SRTP_MODE=required` (या `optional`) सेट करें। इनलाइन `a=crypto` मास्टर कुंजियाँ लॉग और त्रुटि संदेशों से स्वतः छिपा दी जाती हैं।

## OAuth2 और टोकन एक्सचेंज से प्रमाणीकरण (HTTP टेम्पलेट)

जब कोई आंतरिक SMS या वॉइस गेटवे लंबे समय तक चलने वाली स्थिर API कुंजियों की अनुमति नहीं देता (जैसे **Keycloak**, **Authentik** या **Wazo `wazo-auth`** के पीछे का गेटवे), तो **HTTP टेम्पलेट** प्रदाता का **उन्नत** अनुभाग खोलें और **टोकन प्रमाणीकरण** (`tokenAuthMode`) को इनमें से किसी एक पर सेट करें:

- **OAuth 2.0 क्लाइंट क्रेडेंशियल** (`oauth2-client-credentials`): `tokenUrl` पर `application/x-www-form-urlencoded` या `application/json` से `oauth2ClientId` और एन्क्रिप्टेड `oauth2ClientSecret` (चाहें तो `oauth2Scope` के साथ) के बदले टोकन लेता है।
- **कस्टम लॉगिन एंडपॉइंट** (`custom-login`): आपका तय किया हुआ JSON या फ़ॉर्म डेटा (`tokenBodyTemplate`) या HTTP Basic क्रेडेंशियल `tokenUrl` पर भेजता है और सेशन टोकन किसी भी नेस्टेड JSON पाथ से निकालता है (`tokenResponseJsonPath`, जैसे `data.token`)।

टोकन हर प्रदाता कॉन्फ़िगरेशन के लिए कैश में रखे जाते हैं और ख़त्म होने से 30 सेकंड पहले नए ले लिए जाते हैं। जब एक साथ बहुत सारे अलर्ट आते हैं, तो वे टोकन का एक ही अनुरोध साझा करते हैं, और अगर SMS या कॉल का एंडपॉइंट HTTP `401` से जवाब दे, तो रखा हुआ टोकन अपने-आप हटा दिया जाता है और एक बार फिर कोशिश की जाती है। टोकन के सभी अनुरोध `customCaPem` और क्लस्टर के `ssl.trustedCaBundle` का पालन करते हैं, और क्लाइंट सीक्रेट तथा जारी किए गए टोकन, दोनों लॉग और त्रुटि संदेशों से हटा दिए जाते हैं।

```json title="Keycloak OAuth 2.0 client_credentials का उदाहरण (providerConfig)"
{
  "url": "https://sms-api.internal.example.com/v1/messages",
  "tokenAuthMode": "oauth2-client-credentials",
  "tokenUrl": "https://keycloak.internal.example.com/realms/ops/protocol/openid-connect/token",
  "oauth2ClientId": "oneuptime-sms",
  "oauth2Scope": "sms:send",
  "tokenHeaderName": "Authorization",
  "tokenHeaderPrefix": "Bearer "
}
```

```json title="Wazo wazo-auth custom-login का उदाहरण (providerConfig)"
{
  "url": "https://wazo.internal.example.com/api/chatd/1.0/sms",
  "authUsername": "oneuptime-bot",
  "tokenAuthMode": "custom-login",
  "tokenUrl": "https://wazo.internal.example.com/api/auth/0.1/token",
  "tokenContentType": "application/json",
  "tokenBodyTemplate": "{\"backend\":\"wazo_user\",\"expiration\":3600}",
  "tokenResponseJsonPath": "data.token",
  "tokenExpiresInJsonPath": "data.expires_in",
  "tokenHeaderName": "X-Auth-Token",
  "tokenHeaderPrefix": ""
}
```

## अगले कदम

:::cards
- [SMS और कॉल प्रदाता](/docs/self-hosted/sms-and-call-providers): सभी 13 क्लाउड और स्व-होस्टेड प्रदाताओं तथा मिक्स-एंड-मैच रूटिंग की तुलना करें।
- [एयर-गैप्ड इंस्टॉलेशन](/docs/installation/air-gapped): OneUptime कंटेनर इमेज को बंडल करके ऑफ़लाइन वातावरण में मिरर करें।
- [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access): आंतरिक एंडपॉइंट्स के लिए अनुमति सूचियाँ और कस्टम CA कॉन्फ़िगर करें।
- [SMS और कॉल गेटवे](/docs/self-hosted/sms-and-call-gateway): आवश्यकता होने पर कस्टम JSON वेबहुक एडाप्टर बनाएँ।
:::
