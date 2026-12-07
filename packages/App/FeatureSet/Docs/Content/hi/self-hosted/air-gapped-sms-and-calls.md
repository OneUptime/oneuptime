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

OneUptime के प्योर-Node SMPP v3.4 ट्रांसीवर क्लाइंट का उपयोग करके सीधे आंतरिक एंटरप्राइज़ SMSC, प्राइवेट LTE/5G कोर या कैरियर MPLS बाइंड से कनेक्ट करें:

- कस्टम आंतरिक CA PEM सत्यापन के साथ TCP (डिफ़ॉल्ट पोर्ट `2775`) और TLS (डिफ़ॉल्ट पोर्ट `2776`) का समर्थन करता है।
- स्वचालित रूप से GSM-7 और UCS-2 Unicode एन्कोडिंग तय करता है और लंबे अलर्ट को मल्टी-पार्ट UDH कॉनकैटिनेटेड सेगमेंट्स में विभाजित करता है।
- `enquire_link` कीप-अलाइव के साथ स्थायी पूल्ड बाइंड बनाए रखता है और `SmsLog` व ऑन-कॉल टाइमलाइन अपडेट करने के लिए रीयल-टाइम `deliver_sm` डिलीवरी रसीदें (DLR) पार्स करता है।

**Admin Dashboard > सेटिंग्स > कॉल और SMS** में **SMPP** चुनकर और `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber`, तथा वैकल्पिक `customCaPem` प्रदान करके कॉन्फ़िगर करें।

## नेटिव SNPP पेजर

ऑन-प्रेमिस पेजिंग टर्मिनल (Spok, Amcom, PageGate) चलाने वाले अस्पतालों, मैन्युफ़ैक्चरिंग फ़्लोर और यूटिलिटी प्लांट्स के लिए, **SMS प्रदाता** कार्ड के अंतर्गत **SNPP (पेजर)** चुनें:

- TCP (पोर्ट `444`) या TLS पर RFC 1861 लेवल 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, साथ ही वैकल्पिक `LOGI` प्रमाणीकरण और `LEVE` प्राथमिकता) लागू करता है।
- प्रत्येक रिस्पॉन्डर के सूचना फ़ोन नंबर पर कॉन्फ़िगर किए गए संख्यात्मक या अल्फ़ान्यूमेरिक पेजर ID पर रूट करता है।

## ऑफ़लाइन SIP वॉइस गेटवे

स्टैंडअलोन **SIP वॉइस गेटवे** (`packages/SipVoiceGateway`) किसी भी ऑन-प्रेमिस SIP PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) को बिना किसी क्लाउड TTS या CPaaS कॉल के पूरी तरह इंटरैक्टिव OneUptime वॉइस प्रदाता में बदल देता है:

- **सिग्नलिंग:** RFC 2617 MD5 और RFC 7616 SHA-256 Digest प्रमाणीकरण के साथ UDP, TCP या TLS पर RFC 3261 SIP।
- **मीडिया:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) और PCMA (`PT 8`) RTP स्ट्रीमिंग।
- **इंटरैक्टिव DTMF:** RFC 4733 `telephone-event` पैकेट और इन-बैंड Goertzel ऑडियो टोन दोनों को तत्काल प्लेबैक बार्ज-इन (`1` स्वीकार करें, `2` एस्केलेट करें, `3` हल करें) के साथ कैप्चर करता है।
- **ऑफ़लाइन स्पीच सिंथेसिस:** मौजूद होने पर `/voices` पर माउंट किए गए स्थानीय Piper ONNX न्यूरल वॉइस मॉडल का उपयोग करता है, और स्वचालित रूप से अंतर्निहित eSpeak-NG बहुभाषी सिंथेसिस पर फ़ॉलबैक करता है।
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

### ऑफ़लाइन Piper न्यूरल वॉइस इंस्टॉल करें

कंटेनर इमेज पहले से इंस्टॉल **eSpeak-NG** के साथ आती है ताकि बिना किसी अतिरिक्त फ़ाइल के वॉइस कॉल तुरंत काम करें। ऑफ़लाइन प्राकृतिक न्यूरल स्पीच के लिए, कोई भी Piper `.onnx` मॉडल फ़ाइल और उसकी मेल खाने वाली `.onnx.json` मेटाडेटा फ़ाइल `/voices` वॉल्यूम में रखें (उदाहरण के लिए `en_US-lessac-medium.onnx`)। गेटवे कंटेनर पर `GET /voices` अनुरोध करके खोजे गए मॉडलों की पुष्टि करें।

## अगले कदम

:::cards
- [SMS और कॉल प्रदाता](/docs/self-hosted/sms-and-call-providers): सभी 13 क्लाउड और स्व-होस्टेड प्रदाताओं तथा मिक्स-एंड-मैच रूटिंग की तुलना करें।
- [एयर-गैप्ड इंस्टॉलेशन](/docs/installation/air-gapped): OneUptime कंटेनर इमेज को बंडल करके ऑफ़लाइन वातावरण में मिरर करें।
- [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access): आंतरिक एंडपॉइंट्स के लिए अनुमति सूचियाँ और कस्टम CA कॉन्फ़िगर करें।
- [SMS और कॉल गेटवे](/docs/self-hosted/sms-and-call-gateway): आवश्यकता होने पर कस्टम JSON वेबहुक एडाप्टर बनाएँ।
:::
