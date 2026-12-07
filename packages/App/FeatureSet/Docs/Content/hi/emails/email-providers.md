# ईमेल प्रदाता

OneUptime का ईमेल SMTP सर्वर के बजाय किसी ईमेल प्रदाता के HTTPS API से भेजें: Amazon SES, SendGrid, Mailgun, Postmark या Resend। कोई प्रोजेक्ट किसी SMTP कॉन्फ़िगरेशन के लिए इनमें से एक चुनता है, और स्व-होस्टेड इंस्टॉलेशन अपना सारा मेल इनमें से किसी एक से भेज सकता है। API तक HTTPS पर पोर्ट 443 से पहुँचा जाता है, इसलिए जिन नेटवर्क में SMTP पोर्ट ब्लॉक हैं, उनसे भी ईमेल बाहर जाता है, और हर प्रदाता की कुंजी एन्क्रिप्ट करके सहेजी जाती है।

:::cards
- [Amazon SES](#amazon-ses): एक IAM एक्सेस कुंजी, आपके AWS खाते की कोई IAM भूमिका, या सर्वर की अपनी IAM भूमिका, और वह क्षेत्र जिसमें आपका प्रेषक सत्यापित है।
- [SendGrid](#sendgrid): Mail Send एक्सेस वाली API कुंजी।
- [Mailgun](#mailgun): एक API कुंजी, भेजने वाला डोमेन और उसका क्षेत्र।
- [Postmark](#postmark): सर्वर का API टोकन।
- [Resend](#resend): भेजने की अनुमति वाली API कुंजी।
- [एनवायरनमेंट वेरिएबल](#सर्वर-का-ईमेल-एनवायरनमेंट-वेरिएबल-से-सेट-करें): Helm values या `config.env` से स्व-होस्टेड सर्वर का ईमेल सेट करें।
- [समस्या निवारण](#समस्या-निवारण): हर प्रदाता के इनकार का क्या मतलब है।
:::

## प्रदाता चुनना

:::tabs
@tab प्रोजेक्ट
**प्रोजेक्ट सेटिंग्स > सूचनाएं > सूचना चैनल** पर **और सेटिंग्स** खोलें, फिर **कस्टम SMTP कॉन्फ़िग्स** कार्ड में **SMTP कॉन्फ़िगरेशन बनाएँ** क्लिक करें। **प्रदाता** चरण पर एक **नाम** डालें और प्रदाता चुनें। अगला चरण उस प्रदाता की सेटिंग्स पूछता है, और **प्रेषक** चरण में **प्रेषक ईमेल** और **प्रेषक नाम** पूछे जाते हैं। सहेजने के बाद, कॉन्फ़िगरेशन की पंक्ति पर **परीक्षण ईमेल भेजें** से जाँचें कि वह काम करता है।
@tab स्व-होस्टेड इंस्टेंस
Admin Dashboard में **सेटिंग्स** खोलें, फिर **सूचनाएँ > ईमेल**। **ईमेल सर्वर सेटिंग्स** कार्ड में **सर्वर संपादित करें** क्लिक करें और **ईमेल सर्वर प्रकार** के रूप में प्रदाता चुनें। उसके नीचे प्रदाता का कार्ड दिखता है, जैसे **Amazon SES सेटिंग्स**: उसका संपादन बटन क्लिक करें, जैसे **Amazon SES संपादित करें**, और प्रदाता की सेटिंग्स और **प्रेषक** चरण भरें। जब तक ज़रूरी सब कुछ नहीं भरा जाता, कार्ड बताता है कि क्या कमी है, और हर ईमेल यह बताते हुए अस्वीकार किया जाता है कि कौन सी सेटिंग भरनी है। कोड से डिप्लॉय किया गया सर्वर इसके बजाय इन्हें एनवायरनमेंट वेरिएबल से सेट कर सकता है: देखें [सर्वर का ईमेल एनवायरनमेंट वेरिएबल से सेट करें](#सर्वर-का-ईमेल-एनवायरनमेंट-वेरिएबल-से-सेट-करें)।
:::

| प्रदाता | यह क्या पूछता है | OneUptime कहाँ भेजता है |
| --- | --- | --- |
| Amazon SES | एक्सेस कुंजी ID, सीक्रेट एक्सेस कुंजी, क्षेत्र | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | API कुंजी | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API कुंजी, डोमेन, क्षेत्र | `https://api.mailgun.net` या `https://api.eu.mailgun.net` |
| Postmark | सर्वर API टोकन | `https://api.postmarkapp.com/email` |
| Resend | API कुंजी | `https://api.resend.com/emails` |

हर ईमेल अपने टेक्स्ट भाग के साथ जाता है, और उसकी इमेज (OneUptime का लोगो, स्क्रीनशॉट) इनलाइन अटैचमेंट के रूप में जाती हैं। जब कोई प्रदाता भेजने की रफ़्तार सीमित करता है, या उसकी अपनी तरफ़ कोई गड़बड़ी होती है, तो OneUptime प्रदाता के बताए समय तक रुककर फिर से कोशिश करता है; बाकी हर इनकार प्रदाता के जवाब के साथ सूचना लॉग में रखा जाता है।

## Amazon SES

:::steps
### प्रेषक सत्यापित करें

[Amazon SES कंसोल](https://console.aws.amazon.com/ses/) में, उस क्षेत्र में जहाँ से आप भेजेंगे, **Identities** के तहत वह पता सत्यापित करें जिससे आप भेजते हैं, या उसका डोमेन। जब तक आपका खाता SES सैंडबॉक्स में है, हर प्राप्तकर्ता को भी सत्यापित करें, या प्रोडक्शन एक्सेस का अनुरोध करें।

### एक्सेस कुंजी बनाएँ

OneUptime के लिए एक IAM यूज़र बनाएँ, जिसकी पॉलिसी आपकी पहचान पर `ses:SendEmail` की अनुमति देती हो, फिर उसके लिए एक एक्सेस कुंजी बनाएँ:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "ses:SendEmail",
      "Resource": "arn:aws:ses:us-east-1:123456789012:identity/example.com"
    }
  ]
}
```

AWS पर स्व-होस्टेड इंस्टॉलेशन कुंजी छोड़कर उसी पॉलिसी के साथ [सर्वर की IAM भूमिका से साइन इन](#सर्वर-की-iam-भूमिका-से-साइन-इन-करें) भी कर सकता है। किसी प्रोजेक्ट का कॉन्फ़िग भी कुंजी छोड़कर [आपके AWS खाते की IAM भूमिका से साइन इन](#आपके-aws-खाते-की-iam-भूमिका-से-साइन-इन-करें) कर सकता है।

### Amazon SES चरण भरें

**प्रमाणीकरण प्रकार** को **एक्सेस कुंजी** पर रहने दें, **एक्सेस कुंजी ID** और **सीक्रेट एक्सेस कुंजी** डालें, और वह **क्षेत्र** चुनें जिसमें आपकी पहचान सत्यापित है, जैसे `us-east-1`।
:::

### सर्वर की IAM भूमिका से साइन इन करें

स्व-होस्टेड इंस्टॉलेशन अपने ईमेल किसी IAM भूमिका के रूप में भेज सकता है, और OneUptime में कोई एक्सेस कुंजी संग्रहीत नहीं होती: AWS पर वह भूमिका जो AWS सर्वर को देता है, और कहीं और वह भूमिका जिसमें वह IAM Roles Anywhere से साइन इन करता है। क्रेडेंशियल कुछ घंटों में समाप्त हो जाते हैं, और OneUptime उनके समाप्त होने से पहले नए ले लेता है। यह केवल सर्वर के अपने ईमेल के लिए है: सर्वर की भूमिका सर्वर की अपनी AWS पहचान है, किसी प्रोजेक्ट की नहीं। किसी प्रोजेक्ट का Amazon SES कॉन्फ़िग एक्सेस कुंजी से, या [आपके AWS खाते की IAM भूमिका](#आपके-aws-खाते-की-iam-भूमिका-से-साइन-इन-करें) से साइन इन करता है।

भूमिका को ऊपर दी गई पॉलिसी दें, फिर OneUptime को उस भूमिका के रूप में चलाएँ:

:::tabs
@tab Amazon EKS
सर्विस अकाउंट के लिए IAM भूमिकाओं के साथ, अपने क्लस्टर के OIDC प्रदाता के लिए ट्रस्ट पॉलिसी वाली भूमिका बनाएँ, और Helm चार्ट से भूमिका के ARN वाला एक सर्विस अकाउंट बनवाएँ। OneUptime के app और worker पॉड उसी के रूप में चलते हैं:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

EKS Pod Identity के साथ, इसके बजाय भूमिका और उस सर्विस अकाउंट के बीच एक Pod Identity एसोसिएशन बनाएँ, और एनोटेशन छोड़ दें।
@tab Amazon ECS
भूमिका को OneUptime की टास्क परिभाषा की **Task role** के रूप में सेट करें।
@tab Amazon EC2
भूमिका को इंस्टेंस से उसकी इंस्टेंस प्रोफ़ाइल के रूप में जोड़ें। अगर OneUptime इंस्टेंस पर Docker में चलता है, तो इंस्टेंस मेटाडेटा की hop सीमा 2 करें, ताकि कंटेनर उस तक पहुँच सकें:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
AWS के बाहर, आपके अपने सर्वरों पर या किसी दूसरे क्लाउड में, सर्वर IAM Roles Anywhere के ज़रिए एक भूमिका के रूप में साइन इन करता है, जो एक X.509 प्रमाणपत्र के बदले भूमिका के क्रेडेंशियल देता है। IAM Roles Anywhere में अपने प्रमाणपत्र प्राधिकरण के लिए एक trust anchor और भूमिका के लिए एक प्रोफ़ाइल बनाएँ। फिर AWS के क्रेडेंशियल हेल्पर `aws_signing_helper` को प्रमाणपत्र, उसकी निजी कुंजी और एक AWS कॉन्फ़िग फ़ाइल के साथ एक फ़ोल्डर में रखें, जिसकी प्रोफ़ाइल हेल्पर को अपने `credential_process` के रूप में चलाती है:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Docker Compose के साथ, फ़ोल्डर को केवल-पढ़ने के लिए माउंट करें और `docker-compose.yml` के बगल में `docker-compose.override.yml` में फ़ाइल और प्रोफ़ाइल का नाम दें:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Helm चार्ट के साथ, कॉन्फ़िग, प्रमाणपत्र और उसकी कुंजी को `extraVolumes` और `extraVolumeMounts` से किसी Secret से माउंट करें, `extraEnv` से `AWS_CONFIG_FILE` और `AWS_PROFILE` सेट करें, और हेल्पर को OneUptime के इमेज पर बने इमेज में रखें: एक Secret में अधिकतम 1 MB आता है। OneUptime हेल्पर को बिना shell के, उसके पूरे पाथ से, अधिकतम 30 सेकंड तक, और केवल ऐसी कॉन्फ़िग फ़ाइल से चलाता है जिसे वह बदल नहीं सकता: जिस फ़ाइल में वह लिख सकता है, वह अस्वीकार कर दी जाती है।
:::

फिर Admin Dashboard में **Amazon SES संपादित करें** पर क्लिक करें, **प्रमाणीकरण प्रकार** के रूप में **इस सर्वर की IAM भूमिका** चुनें, और **क्षेत्र** डालें। इसे सहेजने पर पहले संग्रहीत कोई भी एक्सेस कुंजी हटा दी जाती है।

OneUptime सर्वर के क्रेडेंशियल वहीं ढूँढता है जहाँ AWS SDK ढूँढते हैं, इस क्रम में: उसके परिवेश में `AWS_ACCESS_KEY_ID` और `AWS_SECRET_ACCESS_KEY`, वह AWS प्रोफ़ाइल जिसका नाम `AWS_PROFILE`, `AWS_CONFIG_FILE` या `AWS_SHARED_CREDENTIALS_FILE` देता है (उसकी कुंजियाँ, या उसका `credential_process`), एक वेब आइडेंटिटी टोकन (`AWS_ROLE_ARN` और `AWS_WEB_IDENTITY_TOKEN_FILE`), Amazon ECS और EKS Pod Identity का कंटेनर क्रेडेंशियल एंडपॉइंट, फिर EC2 की इंस्टेंस मेटाडेटा सेवा (IMDSv2)। इन तीनों में से कोई सेट न हो, तो OneUptime कोई AWS कॉन्फ़िग फ़ाइल नहीं पढ़ता।

### आपके AWS खाते की IAM भूमिका से साइन इन करें

किसी प्रोजेक्ट का Amazon SES कॉन्फ़िग आपके अपने AWS खाते की IAM भूमिका से साइन इन कर सकता है, ताकि OneUptime में कोई कुंजी संग्रहीत न हो। OneUptime अपनी AWS पहचान और एक ऐसी बाहरी ID के साथ भूमिका में साइन इन करता है जिसका उपयोग केवल आपके प्रोजेक्ट का ईमेल करता है, और हर सेशन एक घंटा चलता है। भूमिका को ऊपर दी गई पॉलिसी दें, और एक ट्रस्ट पॉलिसी दें जो उस बाहरी ID के साथ OneUptime के AWS खाते को अंदर आने दे:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

कॉन्फ़िग के **Amazon SES** चरण में, **प्रमाणीकरण प्रकार** के रूप में **आपके AWS खाते में IAM भूमिका** चुनें। **भूमिका ARN** के नीचे, **AWS में भूमिका सेट अप करें** आपके प्रोजेक्ट की **बाहरी ID** और OneUptime के खाते व आपकी ID वाली यह ट्रस्ट पॉलिसी दिखाता है, कॉपी करने के लिए तैयार। इससे भूमिका बनाएँ, उसका **भूमिका ARN** और **क्षेत्र** डालें, फिर कॉन्फ़िग की पंक्ति पर **परीक्षण ईमेल भेजें** पर क्लिक करें। भूमिका सहेजने पर पहले संग्रहीत कोई भी एक्सेस कुंजी हट जाती है।

OneUptime किसी भूमिका के ज़रिए भेजने से पहले उसकी जाँच करता है, और इनमें कभी साइन इन नहीं करता:

- ऐसी भूमिका जिसकी ट्रस्ट पॉलिसी आपके प्रोजेक्ट की बाहरी ID नहीं माँगती: इसका ARN जानने वाला कोई भी प्रोजेक्ट आपके खाते के ज़रिए ईमेल भेज सकता है। `sts:ExternalId` शर्त जोड़ें और एक परीक्षण ईमेल भेजें, जो भूमिका की तुरंत फिर से जाँच करता है। जाँच लगभग दिन में एक बार चलती है, और भूमिका के CloudTrail में `sts:AssumeRole` के लिए एक `AccessDenied` के रूप में दिखती है।
- OneUptime के अपने AWS खाते की भूमिका, उसकी ट्रस्ट पॉलिसी चाहे जो कहे। सर्वर के अपने ईमेल उस खाते के ज़रिए भेजने के लिए जिसमें वह चलता है, इसके बजाय [सर्वर की IAM भूमिका](#सर्वर-की-iam-भूमिका-से-साइन-इन-करें) का उपयोग करें।

बाहरी ID आपके प्रोजेक्ट की अपनी है, और कोई रहस्य नहीं है। Cloud Connect की IAM भूमिकाएँ दूसरी ID का उपयोग करती हैं, इसलिए एक के लिए बनाई गई भूमिका में दूसरा कभी साइन इन नहीं करता। जिस सर्वर की अपनी कोई AWS पहचान नहीं है, न Cloud Connect एक्सेस कुंजी और न AWS क्रेडेंशियल, वह किसी भूमिका में साइन इन नहीं कर सकता, और चरण यह बताता है।

## SendGrid

SendGrid में **Settings > API Keys** खोलें और **Mail Send** एक्सेस वाली कुंजी बनाएँ, और वह पता सत्यापित करें जिससे आप भेजते हैं (Single Sender Verification), या उसका डोमेन (Domain Authentication)। कुंजी को **SendGrid** चरण पर **API कुंजी** में डालें।

## Mailgun

Mailgun में अपना भेजने वाला डोमेन जोड़ें और सत्यापित करें, जैसे `mg.example.com`, फिर उसके लिए एक सेंडिंग कुंजी बनाएँ, या अपने खाते की API कुंजी इस्तेमाल करें। **Mailgun** चरण पर **API कुंजी** और **डोमेन** डालें, और वह **क्षेत्र** चुनें जिसमें डोमेन बनाया गया था: Mailgun के EU क्षेत्र के डोमेन के लिए `EU`, बाकी सबके लिए `US`। **प्रेषक ईमेल** उसी डोमेन का पता होना चाहिए। सैंडबॉक्स डोमेन केवल अपने अधिकृत प्राप्तकर्ताओं को भेजता है।

## Postmark

Postmark में वह सर्वर खोलें जो मेल भेजता है, फिर उसका **API Tokens** टैब, और सर्वर API टोकन कॉपी करें: खाते के टोकन से मेल नहीं भेजा जा सकता। इसे **Postmark** चरण पर **सर्वर API टोकन** में डालें। **प्रेषक ईमेल** एक पुष्टि किया गया सेंडर सिग्नेचर होना चाहिए, या किसी सत्यापित डोमेन का पता। जब तक Postmark आपके खाते को मंज़ूरी नहीं देता, मेल केवल आपके अपने डोमेन के पतों पर जाता है।

## Resend

Resend में **Domains** के तहत अपना डोमेन जोड़ें और सत्यापित करें, फिर **API Keys** के तहत भेजने की अनुमति वाली API कुंजी बनाएँ। इसे **Resend** चरण पर **API कुंजी** में डालें, और **प्रेषक ईमेल** में अपने सत्यापित डोमेन का पता रखें। Resend का अपना टेस्ट डोमेन केवल आपके अपने पते पर भेजता है।

## सर्वर का ईमेल एनवायरनमेंट वेरिएबल से सेट करें

कोड से डिप्लॉय किया गया स्व-होस्टेड सर्वर शुरू होते ही ईमेल भेज सकता है, बिना कुछ हाथ से सेट किए: उसकी ईमेल सेटिंग्स एनवायरनमेंट वेरिएबल से सेट करें, Terraform से या जो भी OneUptime को डिप्लॉय करता है उससे। जैसे ही `GLOBAL_EMAIL_SERVER_TYPE` सेट होता है, सर्वर अपने ईमेल वैसे ही भेजता है जैसा ये वेरिएबल बताते हैं। Admin Dashboard में **सेटिंग्स**, फिर **सूचनाएँ > ईमेल** में सहेजी गई सेटिंग्स इस्तेमाल नहीं होतीं, और वह पेज इन्हें केवल पढ़ने के लिए दिखाता है, हर फ़ील्ड के साथ वह वेरिएबल जो उसे सेट करता है। इसके बजाय Admin Dashboard में ईमेल सेट करने के लिए `GLOBAL_EMAIL_SERVER_TYPE` खाली छोड़ें। प्रोजेक्ट के SMTP कॉन्फ़िगरेशन पर इसका कोई असर नहीं पड़ता।

| वेरिएबल | Helm मान | इसमें क्या होता है |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` या `resend`। इसके सेट होने पर ही OneUptime बाकी वेरिएबल पढ़ता है |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | वह पता जिससे हर ईमेल आता है |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | वह नाम जिससे हर ईमेल आता है। `custom-smtp` और `sendgrid` के लिए ज़रूरी |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (खाली होने पर भी), या OAuth ऐप के साथ Microsoft Graph से भेजने के लिए `microsoft-graph` |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | मेल सर्वर, जैसे `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | उसका पोर्ट, जैसे `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | केवल मान्य सर्टिफ़िकेट वाले एन्क्रिप्टेड कनेक्शन से भेजने के लिए `true`, या `false` (खाली होने पर भी) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (खाली होने पर भी), `oauth` या `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | वह मेलबॉक्स जिससे साइन इन होता है, `oauth` के लिए भी। बिना साइन इन किए भेजने के लिए इसे और पासवर्ड को खाली छोड़ें |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, या `email.existingSecret.name` में नामित Secret | उसका पासवर्ड |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (खाली होने पर भी) या `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | OAuth ऐप का क्लाइंट ID |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, या `email.existingSecret.name` में नामित Secret | उसका क्लाइंट सीक्रेट; `jwt-bearer` के लिए, PEM फ़ॉर्मेट में उसकी प्राइवेट कुंजी |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | उसका टोकन URL |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | उसका scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, या `email.existingSecret.name` में नामित Secret | SendGrid की API कुंजी |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (खाली होने पर भी), या सर्वर की IAM भूमिका से साइन इन करने के लिए `server-iam-role` |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | एक्सेस कुंजी ID |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, या `email.existingSecret.name` में नामित Secret | उसकी सीक्रेट एक्सेस कुंजी |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | वह क्षेत्र जिसमें आपका प्रेषक सत्यापित है, जैसे `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, या `email.existingSecret.name` में नामित Secret | Mailgun की API कुंजी |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | भेजने वाला डोमेन, जैसे `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (खाली होने पर भी) या `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, या `email.existingSecret.name` में नामित Secret | Postmark का सर्वर API टोकन |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, या `email.existingSecret.name` में नामित Secret | Resend की API कुंजी |

केवल वही वेरिएबल इस्तेमाल होते हैं जिन्हें सर्वर प्रकार पढ़ता है: `custom-smtp` के लिए `GLOBAL_EMAIL_SMTP_` वाले, और किसी प्रदाता के लिए उसके अपने। सर्वर का लॉग और Admin Dashboard सेट किए गए किसी भी दूसरे वेरिएबल का नाम अप्रयुक्त के रूप में बताते हैं।

Helm के साथ, इन्हें अपनी values में `email` के नीचे सेट करें। पासवर्ड या कुंजी को उन values से बाहर रखने के लिए जिन्हें Helm हर release के साथ सहेजता है, उसे अपने खुद के Secret में रखें और उस Secret का नाम `email.existingSecret.name` में दें। चार्ट उसे `email.existingSecret.key` में दी गई कुंजी से पढ़ता है, नहीं तो उसके नाम वाली कुंजी से: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` या `resendApiKey`।

```bash
kubectl create secret generic oneuptime-email --namespace oneuptime \
  --from-literal=smtpPassword=YOUR_SMTP_PASSWORD
```

```yaml
email:
  serverType: custom-smtp
  fromEmail: alerts@example.com
  fromName: OneUptime
  smtp:
    host: smtp.example.com
    port: 587
    requireTls: true
    username: alerts@example.com
  existingSecret:
    name: oneuptime-email
```

चार्ट `email.serverType` के बिना दूसरे `email` मान, ऐसी सेटिंग्स जिनमें वह पासवर्ड या कुंजी न हो जिसे वे पढ़ती हैं, values और Secret दोनों में दिया गया पासवर्ड या कुंजी, और ऐसा Secret जिससे सेटिंग्स कुछ नहीं पढ़तीं, अस्वीकार करता है। Terraform के साथ, यही मान किसी `helm_release` पर सेट करें, पासवर्ड या कुंजी को संवेदनशील मान के रूप में।

Docker Compose के साथ, `config.env` में `GLOBAL_EMAIL_` सेटिंग्स सेट करें, फिर कंटेनर दोबारा बनाने के लिए `npm run start` चलाएँ।

OneUptime शुरू होते समय वेरिएबल पढ़ता है। अगर कोई गलत है, जैसे ऐसा पोर्ट जो संख्या नहीं है या पासवर्ड का न होना, तो उसे ठीक किए जाने तक सर्वर कोई ईमेल नहीं भेजता; सर्वर का लॉग, Admin Dashboard की ईमेल सेटिंग्स और `/admin/setup` पर चेकलिस्ट उस वेरिएबल का नाम बताते हैं। पासवर्ड और कुंजियाँ कभी नहीं दिखाई जातीं। सेटिंग्स बदलने के लिए, वेरिएबल बदलें और OneUptime को रीस्टार्ट करें: Admin Dashboard इन्हें नहीं बदलता।

## देखें कि सर्वर ने क्या भेजा

सेल्फ-होस्टेड सर्वर पर, Admin Dashboard में **सेटिंग्स > सूचनाएँ > ईमेल** के आख़िर में **ईमेल लॉग** कार्ड होता है। इसमें हर वह ईमेल होता है जो सर्वर ने अपनी सेटिंग्स से भेजा और जो किसी प्रोजेक्ट का नहीं है, जैसे पासवर्ड रीसेट, साइन-इन लिंक या आमंत्रण, और हर वह ईमेल जिसे वह नहीं भेज सका, किसी प्रोजेक्ट का भी: किसे गया, कब, क्या था और ईमेल सेवा ने क्या जवाब दिया।

- केवल न भेजे गए ईमेल देखने के लिए **केवल विफल ईमेल** चालू करें।
- किसी प्रोजेक्ट का भेजा गया ईमेल उसी प्रोजेक्ट के अपने लॉग में होता है, यहाँ नहीं। किसी प्रोजेक्ट के अपने मेल सर्वर से भेजा गया ईमेल यहाँ कभी नहीं होता।
- लॉग कभी संदेश को नहीं रखता, क्योंकि पासवर्ड रीसेट या साइन-इन लिंक जिसके पास हो उसे अंदर आने देता है। विषय में लिंक `[link]` के रूप में रखा जाता है।
- इसे केवल मास्टर एडमिन पढ़ सकते हैं। हर ईमेल 30 दिन तक रखा जाता है।

## बाउंस और स्पैम शिकायतें पढ़ें

मेल सेवा का ईमेल ले लेना, ईमेल का पहुँच जाना नहीं है: जिस मेलबॉक्स को उसके मालिक के जाने के बाद हटा दिया गया, वह उसे बाद में बाउंस कर देता है, और जो सब्सक्राइबर अब स्थिति पृष्ठ के ईमेल नहीं चाहता, वह किसी ईमेल को स्पैम चिह्नित कर देता है। सर्वर की मेल सेवा को OneUptime की ओर इंगित करें, और वह दोनों पढ़ता है:

- उसके प्रोजेक्ट के **ईमेल लॉग** में ईमेल की पंक्ति **सफलता** से बदलकर **डिलीवर किए गए**, **बाउंस हुआ** (साथ में यह कि प्राप्तकर्ता के मेल सर्वर ने क्या जवाब दिया), या **स्पैम के रूप में चिह्नित** हो जाती है।
- बाउंस हुआ पता **सेटिंग्स > सूचनाएँ > ईमेल** पर **मेल सर्वर द्वारा अस्वीकृत पते** में जुड़ जाता है, और उस पर कोई ईमेल डिलीवर होते ही उससे हट जाता है।
- **OneUptime स्वास्थ्य > डिलीवरी** हर बाउंस को ऐसे ईमेल के रूप में गिनता है जो डिलीवर नहीं हुआ, उसके SMTP रिप्लाई कोड के साथ।
- **सेटिंग्स > सूचनाएँ > ईमेल** पर **बाउंस और स्पैम शिकायतें** कार्ड पिछले 24 घंटों की बाउंस और शिकायत दरें दिखाता है। जब शिकायत दर 0.1% से ऊपर जाती है या बाउंस दर 5% तक पहुँचती है (कम से कम पाँच बाउंस), यानी वे दरें जिन पर Amazon SES किसी खाते की समीक्षा करता है, तो OneUptime स्वास्थ्य चेतावनी देता है, और 0.5% और 10% पर, जहाँ SES खाते को रोक सकता है और हर ईमेल विफल हो जाता है, उसे ठीक करने को कहता है।

सिर्फ़ सर्वर की अपनी मेल सेवा पढ़ी जाती है। किसी प्रोजेक्ट के अपने मेल सर्वर से, Microsoft Graph से, या इसके सेट होने से पहले भेजा गया ईमेल **सफलता** ही रहता है। सॉफ़्ट बाउंस, जैसे भरा हुआ मेलबॉक्स, पढ़ा नहीं जाता: मेल सेवा फिर से कोशिश करती है।

इसे सेट करने के लिए, कार्ड पर **इवेंट URL** से मेल सेवा का पता कॉपी करें, जैसे `https://oneuptime.example.com/api/notification/email/events/sendgrid`, फिर:

| मेल सेवा | मेल सेवा में | **ईमेल इवेंट संपादित करें** में सहेजें |
| --- | --- | --- |
| Amazon SES | एक SNS टॉपिक बनाएँ, और identity या configuration set की बाउंस, शिकायत और डिलीवरी सूचनाएँ उसे भेजें। पहले उसका ARN यहाँ सहेजें, फिर HTTPS पर पते को टॉपिक से सब्सक्राइब करें: OneUptime सब्सक्रिप्शन की पुष्टि करता है। | टॉपिक का ARN, **Amazon SNS टॉपिक ARN** में। |
| SendGrid | **Settings > Mail Settings > Event Webhook**: Post URL के रूप में पता, Delivered, Bounced और Spam Reports के साथ, और **Signed Event Webhook Requests** चालू करके। | SendGrid जो **Verification Key** दिखाता है। |
| Mailgun | **Sending > Webhooks**: Delivered Messages, Permanent Failure और Spam Complaints के लिए पता। | **HTTP webhook signing key**। |
| Postmark | Postmark सर्वर के **Webhooks**: Delivery, Bounce और Spam Complaint के लिए पता, उसमें आपके अपने यूज़रनेम और पासवर्ड के साथ, जैसे `https://name:password@oneuptime.example.com/...`। | वही यूज़रनेम और पासवर्ड। |
| Resend | **Webhooks**: `email.delivered`, `email.bounced` और `email.complained` के लिए पता। | वेबहुक का **Signing Secret**, जो `whsec_` से शुरू होता है। |

जिस इवेंट पर उससे हस्ताक्षर न हो जो आपने सहेजा है, वह अस्वीकार कर दिया जाता है, और उस मेल सेवा का हर इवेंट भी जिसके लिए कुछ सहेजा नहीं गया: सर्वर का लॉग मिनट में एक बार इसका कारण बताता है। Mailgun की साइनिंग कुंजी, Resend का साइनिंग सीक्रेट और Postmark का पासवर्ड एन्क्रिप्ट करके संग्रहीत किए जाते हैं। SendGrid की सत्यापन कुंजी एक सार्वजनिक कुंजी है, और टॉपिक का ARN कोई सीक्रेट नहीं है।

## ईमेल या प्रोब रुकने पर जानकारी पाएँ

जब सर्वर का ईमेल काम करना बंद कर दे, कोई भी ग्लोबल प्रोब रिपोर्ट न करे, कोई ग्लोबल प्रोब पीछे चलने लगे (उसके मॉनिटर तय से कम बार जाँचे जाएँ, या उसके नेटवर्क डिवाइस तय से कम बार पोल किए जाएँ), या App रेप्लिका प्रोब को उनका काम देना बंद कर दें (कई मिनट तक उनके काम के ज़्यादातर अनुरोधों को व्यस्त कहकर लौटाएँ), तो OneUptime मास्टर एडमिन को बताता है, और एक बार फिर जब सब ठीक हो जाए। जिस सर्वर के सारे प्रोब कस्टम प्रोब हैं, उसे भी App रेप्लिका के बारे में बताया जाता है। उसी पेज के **आउटेज सूचनाएँ** कार्ड में चुनें कि कहाँ:

- **मास्टर एडमिन के डिवाइस पर पुश** हर उस डिवाइस पर पुश सूचना भेजता है जिस पर कोई मास्टर एडमिन OneUptime ऐप में साइन इन है। यह तब तक चालू रहता है जब तक आप इसे बंद न करें।
- **इस नंबर पर SMS भेजें** सर्वर की अपनी SMS सेटिंग्स से SMS भेजता है।
- **एडमिन सूचना ईमेल** को ईमेल को छोड़कर हर चीज़ के बारे में बताया जाता है।
- जब इनमें से कोई भी संदेश नहीं लेता, जैसे किसी नए सर्वर पर जिसका पुश अभी किसी डिवाइस तक नहीं पहुँचता, तो वह हर मास्टर एडमिन के अपने ईमेल पते पर जाता है, जब तक कि वह ईमेल के बारे में न हो।

कोई संदेश कभी उस चैनल से नहीं जाता जो रुक गया है, इसलिए ईमेल के बारे में संदेश कभी ईमेल से नहीं जाता, और कभी ऐसे चैनल से भी नहीं जिससे सर्वर अभी भेज नहीं सकता। हर चीज़ का कोई बदलाव घंटे में अधिकतम एक बार बताया जाता है, और जो चीज़ टूटी रहती है वह दिन में एक बार, साथ में यह कि कब से। प्रोजेक्ट सदस्यों को कभी नहीं बताया जाता।

App रेप्लिका के बारे में संदेश उनके नाम बताता है, यह कि वे कितनी देर से प्रोब को उनका काम नहीं दे रहीं, और कितने प्रोब को। वे फिर से काम बाँट रही हैं, यह तभी बताया जाता है जब आधे घंटे तक किसी ने भी मना न किया हो, इसलिए बार-बार रुकने और चलने वाली रेप्लिका के बारे में सिर्फ़ एक बार बताया जाता है। एडमिन डैशबोर्ड का OneUptime स्वास्थ्य उन्हें **प्रोब को काम बाँटना** के नीचे दिखाता है, यह कब शुरू हुआ उसके साथ, आपके टाइम ज़ोन और आपके समय के फ़ॉर्मैट में।

कोई चालू [कस्टम सूचना चैनल](/docs/self-hosted/custom-notification-channels#जब-कोई-चैनल-डिलीवर-करना-बंद-कर-दे) जब पेज डिलीवर करना बंद कर देता है, तो उसके बारे में भी बताया जाता है, **एडमिन सूचना ईमेल** को भी, और चैनलों के फिर से डिलीवर करने पर एक बार और। संदेश चैनल और कारण बताता है, जैसे HTTP 503, उसका URL कभी नहीं।

जब कोई ग्लोबल Runner हार्टबीट भेजना बंद कर देता है, तो OneUptime उन्हें इसी तरह यह भी बताता है। संदेश ऑफ़लाइन हुए Runner का नाम बताता है, या यह कि कितने हुए, और यह कि रनबुक के चरण अब भी किसी दूसरे ग्लोबल Runner पर चलते हैं या नहीं। कोई ग्लोबल Runner तब ऑफ़लाइन गिना जाता है जब उसने 5 मिनट तक हार्टबीट नहीं भेजी, उन मिनटों के लिए कभी नहीं जब OneUptime ख़ुद बंद था, और फिर से हार्टबीट भेजते ही वापस गिना जाता है, ऑफ़लाइन होने के कम से कम 6 मिनट बाद, इसलिए बार-बार रुकने और चलने वाले Runner के बारे में एक ही बार बताया जाता है। [जब कोई ग्लोबल Runner हार्टबीट भेजना बंद कर दे](/docs/runbooks/agents#जब-कोई-ग्लोबल-runner-हार्टबीट-भेजना-बंद-कर-दे) देखें।

जब कोई ग्लोबल प्रोब रिपोर्ट करना बंद कर देता है जबकि कोई दूसरा अब भी रिपोर्ट कर रहा है, तो OneUptime उन्हें इसी तरह यह भी बताता है, और एक बार और जब सभी फिर से रिपोर्ट करने लगते हैं। संदेश प्रोब का नाम बताता है, यह कि उसने कितनी देर से रिपोर्ट नहीं किया, और उसके कितने मॉनिटर कोई दूसरा प्रोब नहीं जाँचता। कोई ग्लोबल प्रोब तब रुका हुआ गिना जाता है जब उसने 3 मिनट तक रिपोर्ट नहीं किया, उन मिनटों के लिए कभी नहीं जब OneUptime ख़ुद बंद था, और हर प्रोब का नाम रुकने पर एक बार बताया जाता है, फिर जब तक वह रुका रहे, दिन में एक बार। जिस प्रोब का कोई मॉनिटर उपयोग नहीं करता और जो 30 दिन से पहले रुका था, उसके बारे में बिल्कुल नहीं बताया जाता। Admin Dashboard में OneUptime स्वास्थ्य हर एक का नाम बताता है, साथ में यह कि उसने आख़िरी बार कब रिपोर्ट किया, आपके टाइम ज़ोन और आपके समय के फ़ॉर्मैट में। [डिस्कनेक्ट हुए प्रोब की जाँच](/docs/probe/custom-probe#डिस्कनेक्ट-हुए-प्रोब-की-जाँच) देखें।

सर्वर के अपने SMS, फ़ोन कॉल, पुश सूचनाएँ, WhatsApp और Telegram जब बाहर जाना बंद कर देते हैं, तब भी बताया जाता है, कभी उस चैनल से नहीं जो रुक गया। SMS या कॉल के बारे में संदेश Twilio का एरर कोड और उसका मतलब बताता है।

विफल हुआ बैकअप, या एक हफ़्ते तक कोई बैकअप न बनना, भी बताया जाता है, जैसा Admin Dashboard में **सर्वर सेटअप** उसे बताता है, और वह सब कुछ भी जिसे OneUptime स्वास्थ्य ठीक करने लायक पाता है: दो जाँचों के उसे देख लेने पर एक बार, जब तक वह बना रहे तब तक दिन में एक बार, और ठीक होने पर एक बार, साथ में यह कि वह कितनी देर रहा। जब एंटरप्राइज़ संस्करण के शेड्यूल किए गए बैकअप रुक जाते हैं, तो संदेश बताता है कि क्यों, और जब किसी मास्टर एडमिन ने उन्हें बंद किया हो, तो यह हर दिन नहीं, बस एक बार भेजा जाता है। जो बात कोई क्षमता ईमेल हर मास्टर एडमिन को पहले ही बता चुका है, वह उन्हें दोबारा ईमेल नहीं की जाती।

अपने विकल्पों के नीचे, कार्ड वह सब कुछ सूचीबद्ध करता है जिसके बारे में वह बताता है, आख़िरी बार कब बताया, और उसका अगला संदेश कहाँ जाएगा। यह बताता है कि पुश कितने डिवाइस तक पहुँचता है, और तब चेतावनी देता है जब ईमेल रुकने के बारे में किसी को नहीं बताया जाएगा। **परीक्षण भेजें** चुने गए हर तरीके से एक परीक्षण भेजता है, और बताता है कि हर एक का क्या हुआ।

### A weekly summary

On Monday mornings, between 08:00 and 09:00 server time, each master admin and the **Admin Notification Email** get one email that sums up the week of OneUptime Health:

- each day's health score: the share of its checks with nothing to fix;
- what is still open, and what opened and cleared in the week, what needs fixing first and then the longest: five of them, each with a link to the page it is fixed on, and a link to OneUptime Health for the rest;
- what runs out within 30 days at its rate, such as a ClickHouse disk or Valkey's memory;
- a newer release of OneUptime, when one is out.

It is sent only when there is something to say: a week with nothing open, nothing that opened or cleared and nothing running out sends nothing. To stop it, turn **Weekly Health Digest** off on the **Outage Notifications** card. Until a master admin chooses, it is on for a self-hosted server and off on OneUptime Cloud.

### Send them somewhere else too

Under **Alert Destinations**, below the **Outage Notifications** card, add up to 10 places every outage notification also goes, so the people who look after OneUptime hear of it where they already work:

- **Webhook**: each event is posted as JSON to the URL, signed with a shared secret. See [A webhook's events](#a-webhooks-events).
- **Slack** and **Microsoft Teams**: a channel's incoming webhook, or the URL of a Teams workflow that posts to one. The message says what the email says, with links to OneUptime Health and to the guide.
- **PagerDuty**: the Events API v2 integration key of a service, in the US or EU region. Each thing opens one incident, resolved when it is over.
- **Opsgenie**: the key of a team's API integration, in the US or EU region. Each thing opens one alert, closed when it is over.
- **Another OneUptime or OneUptime Cloud**: its URL and an API key of the project to open alerts in.
- **A project on this server**.

Prefer another OneUptime or OneUptime Cloud to a project on this server. When this server is down, a project on it is down too, and it pages its on-call through this server's own email, SMS, calls and push. So a project on this server is never sent a message about what would stop it paging: this server's email, SMS, calls, push, WhatsApp, Telegram, custom notification channels, background work, Valkey or PostgreSQL connections.

A OneUptime project gets an alert for each thing, at the project's most severe alert severity, labelled `oneuptime-server`, so the project's alert on-call rules can page whoever they name for that label. Give an on-call policy's ID to page that policy too. The alert is resolved when the thing is over.

A destination that does not take a message keeps no other from getting it. When one destination took it, the master admins' own email does not get it. A resolve that a destination does not take is sent again 5 minutes later. **Send Test** on a destination's row sends it a test, resolved at once where it opens an incident or an alert, and says whether it arrived and, if not, what the receiver answered.

#### A webhook's events

Each event is a `POST` of JSON:

```json
{
  "event": "opened",
  "findingKey": "clickhouse-disk-default",
  "level": "fix",
  "title": "ClickHouse disk",
  "words": "The disk default is 93% full.",
  "fix": "Give the disk more space, or turn on automatic pruning.",
  "adminUrl": "https://oneuptime.example.com/admin/health/clickhouse",
  "guideUrl": null,
  "server": "oneuptime.example.com",
  "at": "2026-12-05T10:00:00.000Z",
  "openedAt": "2026-12-05T09:50:00.000Z"
}
```

- `event` is `opened`, `reminder` (once a day while the thing lasts), `cleared` or `test`.
- `findingKey` names the thing: a finding of OneUptime Health, or `outage:` and what stopped, such as `outage:email`.
- `level` is `fix` or `warn`. `fix` says what to do, and is empty when `words` says it.
- `adminUrl` opens the page where the thing is fixed, or OneUptime Health. `guideUrl` opens its guide, or is `null`.
- The `X-OneUptime-Event` header names the event too, such as `server-alert.opened`.
- The `X-OneUptime-Signature` header is `sha256=` and the HMAC-SHA256 of the body, in hex, keyed with the shared secret. Check it against the body as it arrived before you act on the event:

```javascript
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody).digest("hex");

  return (
    typeof signatureHeader === "string" &&
    signatureHeader.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(signatureHeader), Buffer.from(expected))
  );
}
```

Answer with a 2xx once you have the event. A receiver that answers 429 or a 5xx is sent it again, at most twice, after 1 second and then 2, or after its `Retry-After` when it gives one, up to 5 seconds.

## समस्या निवारण

जो परीक्षण ईमेल नहीं जाता, वह इसकी वजह बताता है। किसी भी दूसरे ईमेल के लिए, **प्रोजेक्ट सेटिंग्स > सूचनाएं > सूचना लॉग** का **ईमेल** टैब खोलें और उसकी पंक्ति पर **स्थिति संदेश देखें** चुनें।

:::details "Amazon SES needs a verified identity in …"
**प्रेषक ईमेल**, या उसका डोमेन, कॉन्फ़िगरेशन में सेट क्षेत्र में सत्यापित नहीं है, या खाता SES सैंडबॉक्स में है और प्राप्तकर्ता सत्यापित नहीं है। उसे उसी क्षेत्र में सत्यापित करें, या प्रोडक्शन एक्सेस का अनुरोध करें।
:::

:::details "Amazon SES does not recognize the access key" या "did not accept the request's signature"
**एक्सेस कुंजी ID** जाँचें, यह भी कि कुंजी IAM में सक्रिय है, और कि **सीक्रेट एक्सेस कुंजी** वही है जो उसके साथ बनाई गई थी। सर्वर की घड़ी गलत होने पर भी सिग्नेचर अस्वीकार किया जाता है।
:::

:::details "The access key may not send with Amazon SES"
IAM यूज़र की पॉलिसी आपकी पहचान पर `ses:SendEmail` की अनुमति नहीं देती। ऊपर दी गई पॉलिसी जोड़ें।
:::

:::details "This server has no AWS credentials"
सर्वर अपनी IAM भूमिका से साइन इन करता है, पर AWS उसे कोई क्रेडेंशियल नहीं देता। उसे उस भूमिका के रूप में चलाएँ, जैसा [सर्वर की IAM भूमिका से साइन इन करें](#सर्वर-की-iam-भूमिका-से-साइन-इन-करें) बताता है, फिर OneUptime के पॉड या टास्क दोबारा शुरू करें: पॉड को अपनी भूमिका की सेटिंग्स शुरू होते समय मिलती हैं। Amazon EC2 पर Docker में, संदेश यह भी बताता है कि इंस्टेंस मेटाडेटा की hop सीमा कब बहुत कम है।
:::

:::details "This server's IAM role may not send with Amazon SES" या "did not let this server assume the role"
भूमिका की पॉलिसी आपकी पहचान पर `ses:SendEmail` की अनुमति नहीं देती: ऊपर दी गई पॉलिसी जोड़ें। या, Amazon EKS पर, भूमिका की ट्रस्ट पॉलिसी आपके क्लस्टर के OIDC प्रदाता और OneUptime के सर्विस अकाउंट के लिए `sts:AssumeRoleWithWebIdentity` की अनुमति नहीं देती।
:::

:::details "This role lets OneUptime sign in without this config's external ID" या "This role is in this OneUptime's own AWS account"
OneUptime इस भूमिका के ज़रिए नहीं भेजता, जैसा कि [आपके AWS खाते की IAM भूमिका से साइन इन करें](#आपके-aws-खाते-की-iam-भूमिका-से-साइन-इन-करें) बताता है। कॉन्फ़िग का **AWS में भूमिका सेट अप करें** जो `sts:ExternalId` शर्त दिखाता है, उसे भूमिका की ट्रस्ट पॉलिसी में जोड़ें, या भूमिका अपने AWS खाते में बनाएँ, फिर एक परीक्षण ईमेल भेजें।
:::

:::details "Mailgun has no domain … in its US region"
डोमेन उस क्षेत्र में नहीं है जहाँ कॉन्फ़िगरेशन भेजता है। **डोमेन** जाँचें, और अगर डोमेन EU क्षेत्र में बनाया गया था, तो **क्षेत्र** को `EU` पर सेट करें।
:::

:::details "is not a confirmed sender signature in Postmark" या "is not a verified domain in Resend"
प्रदाता के डैशबोर्ड में **प्रेषक ईमेल** की प्रेषक के रूप में पुष्टि करें, या उसका डोमेन सत्यापित करें।
:::

:::details "did not accept the API key" या "did not accept the server API token"
कॉन्फ़िगरेशन पर कुंजी जाँचें: SendGrid की कुंजी को Mail Send एक्सेस चाहिए, Mailgun की सेंडिंग कुंजी केवल अपने डोमेन के लिए काम करती है, Postmark को सर्वर का टोकन चाहिए, और Resend की कुंजी को भेजने की अनुमति चाहिए।
:::

## अगले कदम

:::cards
- [SMTP](/docs/emails/smtp): इसके बजाय अपने खुद के मेल सर्वर या Microsoft 365 से भेजें।
- [सब्सक्राइबर और घोषणाएँ](/docs/status-pages/subscribers): प्रोजेक्ट के SMTP कॉन्फ़िगरेशन से स्थिति पृष्ठ के सब्सक्राइबरों को मेल भेजें।
:::
