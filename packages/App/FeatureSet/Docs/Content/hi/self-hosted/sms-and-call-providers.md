# SMS और कॉल प्रदाता

OneUptime पब्लिक क्लाउड CPaaS प्लेटफ़ॉर्म, हाइपरस्केलर्स और एयर-गैप्ड ऑन-प्रेमिस इंफ़्रास्ट्रक्चर में 13 नेटिव SMS और वॉइस कॉल प्रदाताओं का समर्थन करता है। आप ग्लोबल सर्वर स्तर और प्रत्येक प्रोजेक्ट स्तर दोनों पर SMS और वॉइस कॉल के लिए अलग-अलग प्रदाता कॉन्फ़िगर कर सकते हैं।

:::cards
- [समर्थित प्रदाता](#समर्थित-प्रदाता): चैनल, इंटरैक्टिव DTMF, इनकमिंग कॉल नीतियाँ और एयर-गैप तैयारी की तुलना करें।
- [मिक्स-एंड-मैच रूटिंग](#मिक्स-एंड-मैच-रूटिंग): ग्लोबल या प्रति-प्रोजेक्ट स्तर पर किसी भी SMS प्रदाता को किसी भी वॉइस प्रदाता के साथ जोड़ें।
- [डैशबोर्ड में कॉन्फ़िगर करें](#डैशबोर्ड-में-कॉन्फ़िगर-करें): सर्वर डिफ़ॉल्ट या प्रति-प्रोजेक्ट प्रदाता क्रेडेंशियल सेट करें।
- [एनवायरनमेंट और Helm ओवरराइड](#एनवायरनमेंट-और-helm-ओवरराइड): Docker Compose या Helm के साथ कोड के रूप में प्रदाता रूटिंग प्रबंधित करें।
- [एयर-गैप्ड SMS और कॉल](/docs/self-hosted/air-gapped-sms-and-calls): SMPP, SNPP, सेलुलर मॉडेम या SIP का उपयोग करके बिना इंटरनेट एक्सेस के अलर्टिंग चलाएँ।
:::

## मिक्स-एंड-मैच रूटिंग

हर अलर्ट, ऑन-कॉल पेज, फ़ोन सत्यापन और स्थिति पृष्ठ सूचना पर SMS डिलीवरी और वॉइस कॉल डिलीवरी अलग-अलग तय की जाती हैं। उदाहरण के लिए, कोई डिप्लॉयमेंट आंतरिक SMPP SMSC या Amazon SNS के माध्यम से SMS भेज सकता है, जबकि Telnyx, AWS End User Messaging या ऑफ़लाइन SIP वॉइस गेटवे के माध्यम से इंटरैक्टिव वॉइस कॉल कर सकता है।

```mermaid title="स्वतंत्र SMS और वॉइस प्रदाता रूटिंग"
flowchart TB
    Alert["OneUptime सूचना"]
    SmsPath["SMS चैनल"]
    CallPath["वॉइस कॉल चैनल"]
    SmsProv["SMS प्रदाता<br/>Twilio, AWS,<br/>SMPP, SNPP"]
    CallProv["वॉइस प्रदाता<br/>Twilio, Telnyx,<br/>SIP गेटवे"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

प्रत्येक चैनल के लिए रिज़ॉल्यूशन क्रम:

1. **प्रोजेक्ट सेटिंग्स > सूचनाएं > सूचना चैनल** के अंतर्गत कॉन्फ़िगर किया गया प्रोजेक्ट ओवरराइड जो चैनल से मेल खाता हो (**कॉल और SMS**, **केवल SMS**, या **केवल कॉल**)।
2. ग्लोबल एनवायरनमेंट ओवरराइड (`GLOBAL_SMS_PROVIDER` या `GLOBAL_CALL_PROVIDER`)।
3. **Admin Dashboard > सेटिंग्स > कॉल और SMS** में सहेजा गया ग्लोबल सर्वर कॉन्फ़िगरेशन।

## समर्थित प्रदाता

| प्रदाता | SMS | वॉइस कॉल | इंटरैक्टिव DTMF | इनकमिंग कॉल | एयर-गैप्ड तैयार |
| --- | --- | --- | --- | --- | --- |
| Twilio | हाँ | हाँ | हाँ | हाँ | नहीं |
| AWS End User Messaging | हाँ | हाँ | नहीं | नहीं | GovCloud / VPC |
| Amazon SNS | हाँ | नहीं | नहीं | नहीं | GovCloud / VPC |
| Telnyx | हाँ | हाँ | हाँ | हाँ | नहीं |
| Vonage | हाँ | हाँ | हाँ | हाँ | नहीं |
| Plivo | हाँ | हाँ | हाँ | हाँ | नहीं |
| Azure Communication Services | हाँ | हाँ | हाँ | नहीं | Azure Gov |
| Sinch | हाँ | हाँ | हाँ | नहीं | क्षेत्रीय EU/US/AU/BR/CA |
| HTTP टेम्पलेट (SMSEagle / Teltonika / कस्टम) | हाँ | हाँ | कस्टम | नहीं | हाँ |
| नेटिव SMPP v3.4 | हाँ | नहीं | नहीं | नहीं | हाँ |
| नेटिव SNPP (RFC 1861) | हाँ | नहीं | नहीं | नहीं | हाँ |
| SIP वॉइस गेटवे | नहीं | हाँ | हाँ | हाँ | हाँ |
| कस्टम SMS और कॉल गेटवे | हाँ | हाँ | एक्शन URL द्वारा | नहीं | हाँ |

## डैशबोर्ड में कॉन्फ़िगर करें

:::steps
### ग्लोबल सेटिंग्स खोलें
Admin Dashboard में **सेटिंग्स > कॉल और SMS** खोलें।

### SMS प्रदाता चुनें
**SMS प्रदाता** कार्ड चुनें, अपना प्रदाता चुनें, उसके कनेक्शन विवरण और क्रेडेंशियल दर्ज करें, और **सहेजें** पर क्लिक करें। गुप्त फ़ील्ड स्थिर अवस्था में एन्क्रिप्ट किए जाते हैं और API प्रतिक्रियाओं में कभी वापस नहीं किए जाते।

### वॉइस कॉल प्रदाता चुनें
**कॉल प्रदाता** कार्ड चुनें और वही प्रदाता या कोई अलग वॉइस प्रदाता चुनें, उसके क्रेडेंशियल दर्ज करें, और **सहेजें** पर क्लिक करें।

### डिलीवरी का परीक्षण करें
प्रोडक्शन ऑन-कॉल अनुसूचियाँ रूट करने से पहले एंड-टू-एंड डिलीवरी की पुष्टि करने के लिए पेज पर **परीक्षण SMS भेजें** और **टेस्ट कॉल करें** का उपयोग करें।
:::

### प्रति-प्रोजेक्ट ओवरराइड

प्रोजेक्ट एक ही सर्वर पर मौजूद अन्य प्रोजेक्ट्स को प्रभावित किए बिना अपने स्वयं के SMS या वॉइस प्रदाता क्रेडेंशियल ला सकते हैं। **प्रोजेक्ट सेटिंग्स > सूचनाएं > सूचना चैनल** खोलें, एक प्रदाता कॉन्फ़िगरेशन जोड़ें, और **इसके लिए उपयोग करें** को **केवल SMS**, **केवल कॉल**, या **कॉल और SMS** पर सेट करें। सहेजा गया क्रेडेंशियल केवल उसी पते पर भेजा जाता है जिसके लिए उसे दर्ज किया गया था: पता बदलने पर उसे फिर माँगा जाता है।

## एनवायरनमेंट और Helm ओवरराइड

GitOps, Terraform, या Kubernetes डिप्लॉयमेंट्स के लिए जो क्रेडेंशियल को PostgreSQL के बजाय Secrets में संग्रहीत करते हैं, `GLOBAL_SMS_PROVIDER` और `GLOBAL_CALL_PROVIDER` को स्वतंत्र रूप से सेट करें। जब तक इनमें से कोई एक सेट है, Admin Dashboard उसका बताया हुआ प्रदाता और उसकी सेटिंग्स में जो भी गलत है, वह दिखाता है। प्रदाता वहाँ नहीं बदला जाता: वेरिएबल बदलें और OneUptime को रीस्टार्ट करें।

:::tabs
@tab Docker Compose
```bash title="config.env"
GLOBAL_SMS_PROVIDER=aws-sns
GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

GLOBAL_CALL_PROVIDER=telnyx
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"fromNumber":"+14155550100","connectionId":"123456789"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"apiKey":"KEY...","publicKey":"..."}'
```
@tab Kubernetes
```yaml title="values.yaml"
smsProvider:
  provider: "aws-sns"
  configJson: '{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

callProvider:
  provider: "telnyx"
  configJson: '{"fromNumber":"+14155550100","connectionId":"123456789"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

वैध `GLOBAL_SMS_PROVIDER` मान: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs`, और `sinch`।

वैध `GLOBAL_CALL_PROVIDER` मान: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch`, और `sip-voice-gateway`।

> [!NOTE]
> Helm चार्ट में, इनलाइन `smsProvider.secretsJson` और `callProvider.secretsJson` मान `<release>-integrations` Secret में संग्रहीत होते हैं और साधारण पॉड एनवायरनमेंट वेरिएबल के बजाय `secretKeyRef` के माध्यम से इंजेक्ट किए जाते हैं। प्रोडक्शन क्लस्टर्स के लिए, `existingSecret.name` के साथ बाहरी रूप से प्रबंधित Secret पास करें।

### OAuth 2.0 and Token-Exchange Authentication for HTTP Templates

For sovereign or regulated REST SMS and voice gateways that require short-lived tokens (such as **Keycloak** OAuth 2.0 `client_credentials` or **Wazo `wazo-auth`** login tokens), configure `tokenAuthMode` (`oauth2-client-credentials` or `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath`, and `tokenHeaderName` under **Advanced** on the **HTTP Template** provider. See [Air-Gapped SMS and Voice Calls](/docs/self-hosted/air-gapped-sms-and-calls#oauth2-and-token-exchange-authentication-http-template) for complete JSON examples.

## डिलीवरी कॉलबैक

क्लाउड और स्थानीय प्रदाता हस्ताक्षरित वेबहुक एंडपॉइंट्स का उपयोग करके एसिंक्रोनस डिलीवरी स्थिति और इंटरैक्टिव कीपैड प्रेस वापस OneUptime को रिपोर्ट करते हैं:

| प्रदाता | SMS कॉलबैक पथ | वॉइस कॉलबैक पथ |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Event Destination के माध्यम से कॉन्फ़िगर |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP वॉइस गेटवे | लागू नहीं | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** and **Azure Communication Services**, OneUptime generates the delivery report secret (`<token>`) automatically when you save the provider (or you can set a custom **Delivery Report Secret** under **Advanced**). Open the saved provider's settings to copy the finished callback URL, or pass `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Admin Dashboard सर्वर के अपने प्रदाता के लिए ये रिपोर्ट पढ़ता है। जब एक घंटे के भीतर तीन या ज़्यादा नंबरों पर भेजे गए पाँच SMS, प्रदाता के स्वीकार करने के बाद भी, डिलीवर नहीं होते, तो वह SMS को विफल बताता है, जब तक उसी नंबर से कोई SMS डिलीवर न हो जाए। जो कॉल कनेक्ट नहीं हो सकीं, वे भी इसी तरह गिनी जाती हैं। Twilio के लिए त्रुटि कोड भी गिना जाता है: [डिलीवरी और कॉलबैक का अलग-अलग परीक्षण करें](/docs/self-hosted/twilio-integration#4-डिलीवरी-और-कॉलबैक-का-अलग-अलग-परीक्षण-करें) देखें।

## अगले कदम

:::cards
- [एयर-गैप्ड SMS और कॉल](/docs/self-hosted/air-gapped-sms-and-calls): बिना इंटरनेट के SMS, पेजर और स्थानीय SIP वॉइस कॉल डिप्लॉय करें।
- [Twilio इंटीग्रेशन](/docs/self-hosted/twilio-integration): Twilio खाते, आवाज़ें और फ़ोन नंबर कॉन्फ़िगर करें।
- [SMS और कॉल गेटवे](/docs/self-hosted/sms-and-call-gateway): कस्टम JSON वेबहुक गेटवे कनेक्ट करें।
- [सूचना डिलीवरी मेट्रिक्स](/docs/self-hosted/notification-delivery-metrics): प्रति प्रदाता डिलीवरी विलंबता और सफलता दर की निगरानी करें।
:::
