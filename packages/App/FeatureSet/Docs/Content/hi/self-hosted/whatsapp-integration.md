# WhatsApp एकीकरण

अपने सेल्फ़-होस्टेड OneUptime सर्वर से [Meta WhatsApp Business Platform](https://business.facebook.com/) खाता कनेक्ट करें ताकि ऑन-कॉल रिस्पॉन्डर्स को अलर्ट, घटनाएं और वेरिफिकेशन कोड सीधे WhatsApp पर मिलें। अलर्ट भेजने के लिए केवल दो क्रेडेंशियल चाहिए — एक स्थायी **Access Token** और आपका संख्यात्मक **Phone Number ID** — और यह बिना किसी इनबाउंड पोर्ट के आउटबाउंड HTTPS पर काम करता है।

:::cards
- [Meta WhatsApp कनेक्ट करें](#meta-whatsapp-कनेक्ट-करें): System User टोकन बनाएं और एक ही चरण में क्रेडेंशियल सत्यापित करें।
- [मैसेज टेम्पलेट स्वीकृत कराएं](#मैसेज-टेम्पलेट-स्वीकृत-कराएं): दो आवश्यक टेम्पलेट से शुरू करें और लाइव स्वीकृति स्थिति जांचें।
- [टेस्ट मैसेज भेजें](#टेस्ट-मैसेज-भेजें): `oneuptime_test_notification` के साथ डिलीवरी की पुष्टि करें।
- [प्रोजेक्ट्स के लिए WhatsApp सक्षम करें](#प्रोजेक्ट्स-के-लिए-whatsapp-सक्षम-करें): प्रत्येक प्रोजेक्ट में WhatsApp चालू करें ताकि सदस्य अपने नंबर सत्यापित कर सकें।
- [डिलीवरी स्टेटस वेबहुक (वैकल्पिक)](#डिलीवरी-स्टेटस-वेबहुक-वैकल्पिक): Meta से Delivered, Read और Failed रसीदें ट्रैक करें।
- [समस्या निवारण](#समस्या-निवारण): सामान्य Meta WhatsApp त्रुटियां और उनके समाधान।
:::

## यह कैसे काम करता है

```mermaid title="Meta WhatsApp के ज़रिए अलर्ट और वैकल्पिक डिलीवरी अपडेट भेजना"
flowchart TB
    oneuptime["OneUptime"] -->|"आउटबाउंड HTTPS<br/>(टेम्पलेट संदेश)"| meta["Meta Graph API"]
    meta --> responder["रिस्पॉन्डर का WhatsApp"]
    meta -.->|"वैकल्पिक हस्ताक्षरित वेबहुक<br/>(Delivered / Read / Failed)"| oneuptime
```

प्रत्येक आउटबाउंड अलर्ट और वेरिफिकेशन कोड OneUptime से `graph.facebook.com` को आउटबाउंड HTTPS के ज़रिए भेजा जाता है। Meta के अनुसार हर बिज़नेस-इनिशिएटेड WhatsApp संदेश के लिए स्वीकृत टेम्पलेट आवश्यक है। डिलीवरी स्टेटस वेबहुक वैकल्पिक हैं: उनके बिना भी अलर्ट सामान्य रूप से जाते हैं, और उन्हें जोड़ने पर OneUptime WhatsApp लॉग और ऑन-कॉल टाइमलाइन में `Delivered`, `Read` और `Failed` दर्ज करता है।

## Meta WhatsApp कनेक्ट करें

:::steps
### Meta Business Manager में System User टोकन बनाएं

[Meta Business Manager](https://business.facebook.com/) में साइन इन करें, **Business Settings → Accounts → WhatsApp Accounts** खोलें और वह खाता चुनें जिसमें आपका स्वीकृत सेंडर नंबर है। **Business Settings → Users → System Users** के अंतर्गत एक **Admin** सिस्टम यूज़र बनाएं, उसे उस WhatsApp Business Account से जोड़ें और `whatsapp_business_messaging` व `whatsapp_business_management` अनुमतियों के साथ एक स्थायी टोकन जनरेट करें।

### अपना Access Token और Phone Number ID कॉपी करें

Meta WhatsApp Manager से अपने सेंडर नंबर का स्थायी **Access Token** और संख्यात्मक **Phone Number ID** कॉपी करें। ध्यान रखें कि संख्यात्मक **Phone Number ID** ही कॉपी करें, फ़ॉर्मैट किया हुआ फ़ोन नंबर नहीं।

### एडमिन डैशबोर्ड में कनेक्ट करें

एडमिन डैशबोर्ड में **सेटिंग्स → WhatsApp** खोलें, **Access Token** और **Phone Number ID** पेस्ट करें और **Connect WhatsApp** पर क्लिक करें।

OneUptime सहेजने से पहले दोनों क्रेडेंशियल को Meta Graph API पर लाइव सत्यापित करता है। यदि सहेजते समय आपका सर्वर `graph.facebook.com` तक नहीं पहुंच सकता, तो **Connect WhatsApp** के नीचे **Save credentials without verifying** पर क्लिक करें।
:::

## मैसेज टेम्पलेट स्वीकृत कराएं

Meta हर WhatsApp टेम्पलेट संदेश को तब तक रोकता है जब तक [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/) में सटीक नाम, भाषा (`en`) और वेरिएबल प्लेसहोल्डर वाला टेम्पलेट स्वीकृत न हो जाए।

इन दो आवश्यक टेम्पलेट से शुरू करें:

| टेम्पलेट नाम | श्रेणी | उपयोग |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **एडमिन डैशबोर्ड → सेटिंग्स → WhatsApp** पर **Send Test Message** |
| `oneuptime_verification_code` | Authentication | रिस्पॉन्डर द्वारा WhatsApp नंबर जोड़ने पर 6-अंकीय सत्यापन कोड |

**एडमिन डैशबोर्ड → सेटिंग्स → WhatsApp** पर दोनों आवश्यक टेम्पलेट **Message Templates** कार्ड में नाम और बॉडी के लिए एक-क्लिक कॉपी बटन के साथ दिखते हैं। सभी ऑन-कॉल और स्वामी टेम्पलेट खोजने व कॉपी करने के लिए **Browse All Templates** पर क्लिक करें।

### लाइव स्वीकृति स्थिति जांचें

**More settings** खोलें, **Edit Meta IDs** पर क्लिक करें और **Business Settings → Business Info** (या **Business Settings → WhatsApp Accounts → Settings**) से अपना संख्यात्मक **Business Account ID** (WABA ID) सहेजें। फिर **Message Templates** में **Check Approval Status** पर क्लिक करके सीधे Meta Graph API से Approved, Pending, Missing और Rejected गिनती देखें।

## टेस्ट मैसेज भेजें

:::steps
### पुष्टि करें कि टेस्ट टेम्पलेट स्वीकृत है

सुनिश्चित करें कि `oneuptime_test_notification` Meta WhatsApp Manager में स्वीकृत है।

### टेस्ट भेजें

**Send Test Message** के अंतर्गत पूरा अंतरराष्ट्रीय E.164 फ़ोन नंबर (उदाहरण के लिए `+11234567890`) दर्ज करें और **Send Test Message** पर क्लिक करें। WhatsApp में संदेश प्राप्त होने की पुष्टि करें।
:::

## प्रोजेक्ट्स के लिए WhatsApp सक्षम करें

:::steps
### प्रत्येक प्रोजेक्ट में WhatsApp चालू करें

हर नए प्रोजेक्ट में WhatsApp डिफ़ॉल्ट रूप से बंद रहता है। प्रोजेक्ट स्वामी, **Billing Admin** या **Manage Billing** अनुमति वाला व्यक्ति **प्रोजेक्ट सेटिंग्स → नोटिफ़िकेशन → नोटिफ़िकेशन चैनल** में **WhatsApp** चालू करता है। प्रोजेक्ट एडमिन यह स्विच नहीं बदल सकता।

### रिस्पॉन्डर अपने नंबर जोड़ते और सत्यापित करते हैं

टीम के सदस्य **यूज़र सेटिंग्स → नोटिफ़िकेशन तरीके → WhatsApp** खोलते हैं, **Add WhatsApp Number** पर क्लिक करते हैं और `oneuptime_verification_code` से भेजा गया 6-अंकीय कोड दर्ज करते हैं।

### इवेंट और ऑन-कॉल नियम चुनें

नंबर सत्यापित होते ही उसके लिए डिफ़ॉल्ट ऑन-कॉल नियम जुड़ जाते हैं। रिस्पॉन्डर **यूज़र सेटिंग्स → नोटिफ़िकेशन सेटिंग्स** में WhatsApp अपडेट चुन सकते हैं और **यूज़र सेटिंग्स → मुझसे कैसे संपर्क करें** में पेजिंग नियम समायोजित कर सकते हैं।
:::

## डिलीवरी स्टेटस वेबहुक (वैकल्पिक)

अलर्ट और सत्यापन कोड वेबहुक के बिना भी काम करते हैं। यदि आपका सर्वर पब्लिक HTTPS पर उपलब्ध है और आप चाहते हैं कि Meta `Delivered`, `Read` और `Failed` अपडेट OneUptime को भेजे:

:::steps
### Verify Token जनरेट करें और App Secret सहेजें

**एडमिन डैशबोर्ड → सेटिंग्स → WhatsApp** में पृष्ठ के नीचे **More settings** खोलें। **Generate Verify Token** पर क्लिक करें ताकि OneUptime एक मज़बूत **Webhook Verify Token** बनाकर सहेज दे। फिर [Meta for Developers](https://developers.facebook.com/apps/) खोलें, **Settings → Basic** से **App Secret** कॉपी करें और **Edit Webhook Settings** में सहेजें।

### Meta for Developers में सब्सक्राइब करें

अपने Meta ऐप में **WhatsApp → Configuration → Webhooks** खोलें और **Configure** पर क्लिक करें। **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) और **Webhook Verify Token** पेस्ट करें, सत्यापित करें और `messages` फ़ील्ड की सदस्यता लें।
:::

OneUptime हर इनकमिंग `POST /api/notification/whatsapp/webhook` अनुरोध पर आपके **App Secret** से `X-Hub-Signature-256` हेडर की जांच करता है और बिना हस्ताक्षर वाले या अमान्य अनुरोध अस्वीकार कर देता है। फ़ायरवॉल नोट्स के लिए [VPN या फ़ायरवॉल के पीछे](/docs/self-hosted/behind-a-firewall#whatsapp) देखें।

## समस्या निवारण

:::details "Meta rejected this access token" या समाप्त टोकन त्रुटियां
Meta के API Setup पृष्ठ के अस्थायी टोकन 24 घंटे में समाप्त हो जाते हैं। Meta Business Manager में **Admin** System User के लिए `whatsapp_business_messaging` और `whatsapp_business_management` अनुमतियों के साथ स्थायी टोकन बनाएं और **Edit Credentials** पर क्लिक करके अपडेट करें।
:::

:::details टेस्ट भेजते समय "Template name does not exist in the translation"
Meta WhatsApp Manager में `oneuptime_test_notification` (भाषा `en`) बनाएं और Meta की स्वीकृति की प्रतीक्षा करें। अपना **Business Account ID** सहेजें और **Check Approval Status** पर क्लिक कर जांचें कि Meta इसे **Approved** दिखाता है।
:::

:::details टीम के सदस्य प्रोजेक्ट में WhatsApp नंबर नहीं जोड़ पा रहे
हर प्रोजेक्ट में WhatsApp बंद से शुरू होता है। किसी प्रोजेक्ट स्वामी, **Billing Admin** या **Manage Billing** अनुमति वाले व्यक्ति से **प्रोजेक्ट सेटिंग्स → नोटिफ़िकेशन → नोटिफ़िकेशन चैनल** में **WhatsApp** चालू करने को कहें।
:::

:::details डिलीवरी स्थिति "Delivered" या "Read" के बजाय "Sent" पर अटकी है
**एडमिन डैशबोर्ड → सेटिंग्स → WhatsApp** में **More settings** खोलें और जांचें कि **Webhook Verify Token** और **App Secret** दोनों सेट हैं, आपका सर्वर `/api/notification/whatsapp/webhook` पर पब्लिक HTTPS से उपलब्ध है और आपका Meta ऐप `messages` वेबहुक फ़ील्ड से जुड़ा है।
:::

## अगले चरण

:::cards
- [नोटिफ़िकेशन तरीके](/docs/notifications/notification-methods): रिस्पॉन्डर WhatsApp नंबर कैसे जोड़ते और सत्यापित करते हैं।
- [VPN या फ़ायरवॉल के पीछे](/docs/self-hosted/behind-a-firewall#whatsapp): WhatsApp अलर्ट भेजते हुए OneUptime को पब्लिक इंटरनेट से दूर रखें।
- [नोटिफ़िकेशन डिलीवरी मेट्रिक्स](/docs/self-hosted/notification-delivery-metrics): WhatsApp डिलीवरी दरें और विफलताएं मापें।
- [Telegram एकीकरण](/docs/self-hosted/telegram-integration): WhatsApp के साथ Telegram बॉट भी कनेक्ट करें।
:::
