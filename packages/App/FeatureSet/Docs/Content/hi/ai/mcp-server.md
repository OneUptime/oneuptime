# MCP सर्वर

OneUptime का MCP सर्वर किसी AI सहायक को आपके OneUptime प्रोजेक्ट के साथ सीधे काम करने देता है। Claude, Cursor, GitHub Copilot वाला VS Code या Model Context Protocol (MCP) का कोई भी दूसरा क्लाइंट कनेक्ट करें, और उससे किसी घटना की पड़ताल करने, लॉग और ट्रेस क्वेरी करने, किसी अलर्ट को स्वीकार करने या कोई मॉनिटर सेट करने को कहें: वह आपकी अनुमतियों से, या किसी API कुंजी की अनुमतियों से, OneUptime के टूल कॉल करता है।

:::cards
- [क्लाइंट कनेक्ट करें](#क्लाइंट-कनेक्ट-करें): अपने क्लाइंट को सर्वर का पता दें और साइन इन करें।
- [OneUptime से साइन इन करना](#oneuptime-से-साइन-इन-करना): कनेक्टेड क्लाइंट क्या कर सकता है, और उसे डिस्कनेक्ट कैसे करें।
- [अपनी API कुंजी पाना](#अपनी-api-कुंजी-पाना): ऐसे एजेंट के लिए जो बिना निगरानी चलता है।
- [समस्या निवारण](#समस्या-निवारण): साइन-इन, अनुमति और कनेक्शन की समस्याएं।
:::

यह पेज उन AI सहायकों के बारे में है जो OneUptime से कनेक्ट होते हैं। इसके बजाय OneUptime AI से दूसरे MCP सर्वरों के टूल इस्तेमाल करवाने के लिए, जैसे AWS या GitHub के, [बाहरी MCP सर्वर](/docs/ai/external-mcp-servers) देखें।

## यह कैसे काम करता है

MCP सर्वर हर OneUptime इंस्टेंस का हिस्सा है, डैशबोर्ड वाले पते पर ही `/mcp` पर, और streamable HTTP ट्रांसपोर्ट इस्तेमाल करता है। कुछ इंस्टॉल नहीं करना है।

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **सेल्फ-होस्टेड**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="क्लाइंट आपके प्रोजेक्ट तक कैसे पहुंचता है"
flowchart TB
    C["आपका MCP क्लाइंट:<br/>Claude, Cursor,<br/>VS Code"] -->|"/mcp पर HTTP"| M["OneUptime का<br/>MCP सर्वर"]
    M --> W{"क्लाइंट अपनी पहचान<br/>कैसे देता है?"}
    W -->|"उसने साइन<br/>इन किया"| P["आपके रूप में,<br/>चुने गए<br/>प्रोजेक्ट में"]
    W -->|"एक API कुंजी"| K["कुंजी के रूप में,<br/>कुंजी के<br/>प्रोजेक्ट में"]
    W -->|"दोनों में<br/>से कोई नहीं"| U["सिर्फ़ सार्वजनिक<br/>स्थिति पृष्ठ के टूल"]
    P --> A["OneUptime का API,<br/>ठीक उन्हीं<br/>अनुमतियों के साथ"]
    K --> A
```

सर्वर स्टेटलेस है: वह कोई सेशन id जारी नहीं करता, और हर अनुरोध अपने आप में पूरा होता है, इसलिए वह लोड बैलेंसर के पीछे और कई रेप्लिका के साथ काम करता है।

## टूल क्या-क्या करते हैं

- **मॉनिटर**: मॉनिटर बनाएं और कॉन्फ़िगर करें, उनकी स्थिति जांचें और उनका इतिहास देखें।
- **घटना प्रतिक्रिया**: घटनाएं बनाएं, स्वीकार करें और सुलझाएं, आंतरिक या सार्वजनिक नोट जोड़ें, और समाधान तक उनका पीछा करें।
- **अलर्ट**: अलर्ट स्वीकार करें और सुलझाएं, नोट जोड़ें, और अलर्ट की स्थितियां और गंभीरताएं प्रबंधित करें।
- **टीमें और ऑन-कॉल**: टीमें और ऑन-कॉल नीतियां प्रबंधित करें।
- **स्थिति पृष्ठ**: स्थिति पृष्ठ प्रबंधित करें और घोषणाएं पोस्ट करें।
- **अनुसूचित रखरखाव**: रखरखाव इवेंट बनाएं और प्रबंधित करें।
- **टेलीमेट्री**: लॉग, मेट्रिक्स, ट्रेस, अपवाद, मॉनिटर लॉग, सुरक्षा इवेंट और भी बहुत कुछ क्वेरी करें, सिर्फ़ पढ़ने के लिए।

68 तरह के रिकॉर्ड के लिए बनाने, पाने, सूचीबद्ध करने, अपडेट करने, हटाने और गिनने के टूल हैं, 9 तरह की टेलीमेट्री के लिए सूचीबद्ध करने और गिनने के टूल हैं, और घटना प्रतिक्रिया के लिए बने टूल हैं। ऐसे रिकॉर्ड का कोई अपडेट टूल नहीं होता जिसका बनने के बाद कोई भी फ़ील्ड बदला नहीं जा सकता, जैसे किसी घटना का किसी अलर्ट से जुड़ाव। सिर्फ़ पढ़ने वाले टूल पर `readOnlyHint` होता है और कुछ भी बदलने वाले हर टूल पर `destructiveHint` होता है, ताकि क्लाइंट सिर्फ़ पढ़ने वाली कॉल खुद चला सके और कोई भी बदलाव करने से पहले आपसे पूछे। `openWorldHint` उन टूल पर होता है जो आपके प्रोजेक्ट से आगे पहुंचते हैं: सार्वजनिक स्थिति पृष्ठ के टूल; वे बदलाव जो स्थिति पृष्ठ पर दिखते हैं और उसके सब्सक्राइबर को भेजे जाते हैं, जैसे नई घटना, उसकी स्थिति में बदलाव या सार्वजनिक नोट; निमंत्रण, जो उन लोगों को ईमेल किए जाते हैं जिनका अभी आपके प्रोजेक्ट में होना ज़रूरी नहीं; और वे टूल जो मॉनिटर, डेटा स्टोर या BI टूल बनाते या बदलते हैं, क्योंकि उसके बाद OneUptime आपके दिए गए पते तक पहुंचता है। विफल टूल कॉल MCP प्रोटोकॉल त्रुटि के रूप में नहीं, बल्कि टूल नतीजे (`isError: true`) के रूप में `statusCode`, विवरण और एक सुझाव के साथ लौटती है, ताकि एजेंट विफलता पढ़कर खुद को सुधार सके। डिफ़ॉल्ट रूप से `tools/list` चुना हुआ `core` टूलसेट (अधिकतम 60 टूल) लौटाता है ताकि IDE क्लाइंट अपनी टूल सीमा के भीतर रहें; कौन-से टूल समूह सूचीबद्ध हों यह चुनने के लिए `?toolsets=core,incidents,monitors,telemetry` या `?toolsets=all` जोड़ें। दिनांक और रंग फ़ील्ड टाइप किए गए ऑब्जेक्ट के साथ-साथ सादे ISO-8601 स्ट्रिंग (`"2026-07-04T00:00:00Z"`) और हेक्स रंग (`"#ff0000"`) भी स्वीकार करते हैं।

## शुरू करने से पहले

- एक OneUptime इंस्टेंस: OneUptime Cloud या सेल्फ-होस्टेड।
- एक MCP क्लाइंट, जैसे Claude Code, Claude, GitHub Copilot वाला VS Code या Cursor।
- साइन इन करने के लिए एक OneUptime खाता, या बिना निगरानी चलने वाले एजेंट के लिए एक OneUptime API कुंजी। सार्वजनिक स्थिति पृष्ठ के टूल को इनमें से कुछ नहीं चाहिए।
- OneUptime Cloud पर Growth प्लान या उससे ऊपर: MCP क्लाइंट कनेक्ट करना उन्हीं प्लान पर उपलब्ध है जिन पर API कुंजियां हैं।

## क्लाइंट कनेक्ट करें

क्लाइंट को सर्वर का पता दें और कुछ नहीं। जब उसे पहली बार आपके डेटा की ज़रूरत होती है, तो वह साइन इन के लिए आपके ब्राउज़र में OneUptime खोलता है (देखें [OneUptime से साइन इन करना](#oneuptime-से-साइन-इन-करना))। सेल्फ-होस्टेड इंस्टेंस पर `https://oneuptime.com/mcp` की जगह `https://your-oneuptime-domain.com/mcp` इस्तेमाल करें।

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
फिर Claude Code के अंदर `/mcp` चलाएं और साइन इन के लिए **oneuptime** चुनें।
@tab Claude
Claude में **Customize → Connectors** खोलें, **Add custom connector** चुनें, और `https://oneuptime.com/mcp` डालें। जब Claude को पहली बार आपके डेटा की ज़रूरत होती है, तो वह आपसे OneUptime में साइन इन करने को कहता है।
@tab VS Code
इसे अपने MCP कॉन्फ़िगरेशन में जोड़ें (यह कहां रहता है, यह [GitHub Copilot के साथ VS Code](#github-copilot-के-साथ-vs-code) में देखें)। सर्वर शुरू करने पर VS Code साइन इन के लिए OneUptime खोलता है:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
ChatGPT में सेटिंग्स > ऐप्स और कनेक्टर्स खोलें, बनाएँ चुनें और `https://oneuptime.com/mcp` दर्ज करें। जब ChatGPT को पहली बार आपके डेटा की ज़रूरत होगी, वह आपसे OneUptime में साइन इन करने को कहेगा।
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
फिर साइन इन करने के लिए `codex mcp login oneuptime` चलाएँ।
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

MCP ऑथराइज़ेशन का समर्थन करने वाला कोई भी दूसरा क्लाइंट इसी तरह काम करता है: उसे पता दें और बाकी सब वह खुद खोज लेता है। प्रोटोकॉल के लिए [साइन इन करना (OAuth 2.1)](#साइन-इन-करना-oauth-21) देखें।

डैशबोर्ड में भी ये चरण हैं, आपके इंस्टेंस का पता पहले से भरा हुआ: **प्रोजेक्ट सेटिंग्स → एआई → MCP सर्वर**। और किसी भी संसाधन (मॉनिटर, घटना, स्थिति पृष्ठ वगैरह) से, उसके साइड मेन्यू में **डेवलपर** खोलें और **AI सहायक** चुनें: वह पेज ऐसे प्रॉम्प्ट भी सुझाता है जिनमें संसाधन और उसकी ID का नाम होता है, ताकि सहायक उसे तुरंत ढूंढ ले। जिस संसाधन के लिए MCP सर्वर में अभी कोई टूल नहीं है, जैसे मॉनिटर समूह, उसके लिए पेज दिखाता है कि कमांड चला सकने वाला सहायक इसके बजाय REST API के ज़रिए उसके साथ कैसे काम कर सकता है।

## OneUptime से साइन इन करना

कनेक्ट करने का सबसे आसान तरीका है अपने MCP क्लाइंट को सर्वर का पता देना और कुछ नहीं। जब क्लाइंट को पहली बार आपके डेटा की ज़रूरत होती है, तो वह आपके ब्राउज़र में एक OneUptime पेज खोलता है:

:::steps
1. अगर आप पहले से साइन इन नहीं हैं, तो OneUptime में साइन इन करें।
2. वह प्रोजेक्ट चुनें जिसमें क्लाइंट को काम करना है।
3. **पढ़ना और लिखना** या **केवल पढ़ना** चुनें।
4. **अधिकृत करें** पर क्लिक करें।
:::

इसके बाद क्लाइंट उस प्रोजेक्ट में आपके रूप में काम करता है। कोई API कुंजी बनाने, कॉपी करने या बदलने की ज़रूरत नहीं है, और कोई भी गुप्त चीज़ कॉन्फ़िगरेशन फ़ाइल में नहीं रखी जाती।

कनेक्टेड क्लाइंट क्या कर सकता है:

- **उसके पास आपकी अनुमतियां हैं, इससे ज़्यादा कभी नहीं।** प्रोजेक्ट में आपकी टीमें आपको जो करने देती हैं, वही क्लाइंट कर सकता है। अगर आपकी भूमिका बदलती है या आप प्रोजेक्ट छोड़ते हैं, तो यह क्लाइंट के अगले ही अनुरोध से लागू होता है। प्रोजेक्ट छोड़ने पर क्लाइंट भी डिस्कनेक्ट हो जाता है: उसका ऑथराइज़ेशन हटा दिया जाता है, और प्रोजेक्ट में लौटने पर आप उसे फिर से कनेक्ट करते हैं।
- **केवल पढ़ने का मतलब है केवल पढ़ना।** केवल पढ़ने के लिए अधिकृत क्लाइंट `get_`, `list_` और `count_` टूल इस्तेमाल कर सकता है। बनाने, अपडेट करने, हटाने, स्वीकार करने या सुलझाने वाले टूल अस्वीकार किए जाते हैं, MCP सर्वर द्वारा भी और उसके पीछे के OneUptime API द्वारा भी। आप किसी क्लाइंट को उसके मांगे से ज़्यादा एक्सेस कभी नहीं दे सकते।
- **यह एक प्रोजेक्ट के लिए है।** दूसरे प्रोजेक्ट को इस्तेमाल करने के लिए, क्लाइंट को फिर से कनेक्ट करें और वह प्रोजेक्ट चुनें।
- **यह सिर्फ़ MCP सर्वर के ज़रिए काम करता है।** क्लाइंट का एक्सेस टोकन MCP एंडपॉइंट स्वीकार करता है और कहीं और नहीं। इसका इस्तेमाल OneUptime REST API को सीधे कॉल करने के लिए नहीं किया जा सकता।
- **इंस्टेंस एडमिनिस्ट्रेटर को कोई खास बर्ताव नहीं मिलता।** मास्टर एडमिन द्वारा कनेक्ट किए गए क्लाइंट के पास वही होता है जो उस व्यक्ति की टीमें प्रोजेक्ट में देती हैं, पूरे इंस्टेंस का एक्सेस नहीं।

### कनेक्टेड क्लाइंट प्रबंधित करना

साइन इन करके कनेक्ट किया गया हर क्लाइंट **प्रोजेक्ट सेटिंग्स → एआई → MCP सर्वर** पर, **कनेक्ट किए गए MCP क्लाइंट** के तहत सूचीबद्ध होता है, इस जानकारी के साथ कि उसे किसने कनेक्ट किया, वह क्या कर सकता है और आखिरी बार कब इस्तेमाल हुआ। आप वे क्लाइंट देखते हैं जिन्हें आपने कनेक्ट किया; प्रोजेक्ट स्वामी और प्रोजेक्ट एडमिन सबके क्लाइंट देखते हैं।

किसी क्लाइंट को साइन आउट करने के लिए **डिस्कनेक्ट करें** पर क्लिक करें। वह तुरंत काम करना बंद कर देता है।

क्लाइंट तब तक कनेक्टेड रहता है जब तक उसका इस्तेमाल होता रहे। जिसका 30 दिनों से इस्तेमाल नहीं हुआ, उसे फिर से साइन इन करना होगा।

### कौन क्लाइंट कनेक्ट कर सकता है, यह तय करना

डिफ़ॉल्ट रूप से प्रोजेक्ट का हर सदस्य MCP क्लाइंट कनेक्ट कर सकता है। किसी टीम के सदस्यों को ऐसा करने से रोकने के लिए, टीम का **अनुमतियाँ** पेज खोलें, सबसे नीचे **और सेटिंग्स** खोलें, और **अनुमतियां अवरुद्ध करें** के तहत **Authorize MCP Client** अनुमति जोड़ें। उन सदस्यों के पहले से कनेक्ट किए क्लाइंट तुरंत काम करना बंद कर देते हैं।

अगर प्रोजेक्ट को सिंगल साइन-ऑन चाहिए, तो किसी क्लाइंट को अधिकृत करने से पहले अपने ब्राउज़र में SSO से प्रोजेक्ट में साइन इन करें। क्लाइंट का कनेक्शन उतनी ही देर चलता है जितना वह SSO साइन-इन; जब वह खत्म हो जाए, या जिस SSO प्रदाता से आपने साइन इन किया था वह बंद या हटा दिया जाए, तो क्लाइंट को फिर से कनेक्ट करें।

OneUptime Cloud पर MCP क्लाइंट कनेक्ट करना उन्हीं प्लान पर उपलब्ध है जिन पर API कुंजियां हैं (Growth और उससे ऊपर)।

Enterprise Edition में, कनेक्टेड क्लाइंट का किया हर बदलाव ऑडिट लॉग में उसे कनेक्ट करने वाले व्यक्ति के नाम से, क्लाइंट के नाम के साथ दर्ज होता है। API कुंजी से किए गए बदलाव कुंजी का नाम दिखाते हैं।

## अपनी API कुंजी पाना

बिना निगरानी चलने वाले एजेंट के लिए API कुंजी इस्तेमाल करें, जैसे कोई निर्धारित जॉब या CI पाइपलाइन, जहां साइन इन करने के लिए कोई मौजूद नहीं होता।

:::steps
### कुंजी बनाएं

**प्रोजेक्ट सेटिंग्स → उन्नत → API कुंजियाँ** पर जाएं और **API कुंजी बनाएँ** पर क्लिक करें। उसे एक नाम दें, जैसे "MCP Server"।

### चुनें कि वह क्या कर सकती है

**एक्सेस** के तहत, सिर्फ़ पढ़ने वाले एजेंट के लिए **दर्शक** चुनें, या बनाने, अपडेट करने और हटाने वाले एजेंट के लिए **प्रोजेक्ट एडमिन** (देखें [API कुंजी की अनुमतियां](#api-कुंजी-की-अनुमतियां))।

### कुंजी कॉपी करें

**API कुंजी बनाएँ** पर क्लिक करें। OneUptime कुंजी को एक बार, **अपनी API कुंजी कॉपी करें** डायलॉग में दिखाता है: **हो गया** दबाने से पहले उसे कॉपी कर लें।
:::

API कुंजियां एक प्रोजेक्ट की होती हैं: MCP सर्वर प्रोजेक्ट को कुंजी से लेता है, इसलिए बनाने वाले टूल को कभी `projectId` आर्ग्युमेंट की ज़रूरत नहीं पड़ती।

> [!WARNING]
> किसी AI एजेंट को कभी मास्टर कुंजी न दें। OneUptime की मास्टर API कुंजी भी इस हेडर पर स्वीकार की जाती है और पूरे इंस्टेंस का एडमिन एक्सेस देती है। हमेशा प्रोजेक्ट API कुंजी इस्तेमाल करें, उतनी ही अनुमति के साथ जितनी एजेंट को चाहिए: हर `get_`, `list_` और `count_` टूल के लिए सिर्फ़ पढ़ने वाली कुंजी काफ़ी है।

## API कुंजी से कनेक्ट करना

कुंजी `x-api-key` हेडर में भेजें। API कुंजी वाले अनुरोध से कभी साइन इन करने को नहीं कहा जाता। सेल्फ-होस्टेड इंस्टेंस पर `oneuptime.com` की जगह अपना डोमेन इस्तेमाल करें।

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
इसे `claude_desktop_config.json` में जोड़ें, जो macOS पर `~/Library/Application Support/Claude/` में, Windows पर `%APPDATA%\Claude\` में या Linux पर `~/.config/Claude/` में है:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
`"password": true` वाला इनपुट वेरिएबल कुंजी को सादे टेक्स्ट में रखने के बजाय सर्वर शुरू होने पर उसे मांगता है:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## GitHub Copilot के साथ VS Code

VS Code 1.99 और उसके बाद के संस्करण GitHub Copilot Chat में MCP सर्वर को सीधे सपोर्ट करते हैं।

:::steps
### जांचें कि आपको क्या चाहिए

VS Code 1.99 या उसके बाद का संस्करण, GitHub Copilot एक्सटेंशन इंस्टॉल और साइन इन के साथ, और GitHub Copilot Chat चालू।

### MCP कॉन्फ़िगरेशन खोलें

`Ctrl+Shift+P` (macOS पर `Cmd+Shift+P`) दबाएं, "MCP: Open User Configuration" टाइप करें और Enter दबाएं। इससे `mcp.json` फ़ाइल खुलती है, या बनती है। सिर्फ़ एक वर्कस्पेस के लिए, उसके अंदर इसके बजाय `.vscode/mcp.json` बनाएं।

### OneUptime जोड़ें

ऊपर वाला VS Code कॉन्फ़िगरेशन पेस्ट करें: साइन इन के लिए बिना कुंजी वाला, या API कुंजी वाला।

### सर्वर शुरू करें

`Ctrl+Shift+P` (macOS पर `Cmd+Shift+P`) दबाएं, "MCP: List Servers" टाइप करें, और उसे शुरू करने के लिए **oneuptime** चुनें। VS Code पहली बार सर्वर पर भरोसा करने को कहता है, फिर साइन इन करने या अपनी API कुंजी डालने को।

### Copilot से पूछें

GitHub Copilot Chat को एजेंट मोड में खोलें और पूछें, उदाहरण के लिए "OneUptime में मेरे कौन-से मॉनिटर हैं?", "हाल की घटनाएं दिखाओ" या "https://example.com के लिए एक नया मॉनिटर बनाओ"।
:::

## ऑथेंटिकेशन

MCP सर्वर तीन तरीकों से काम करता है।

### सार्वजनिक टूल (ऑथेंटिकेशन की ज़रूरत नहीं)

API कुंजी या साइन-इन के बिना, क्लाइंट सार्वजनिक टूल इस्तेमाल कर सकता है:

- **`oneuptime_help`**: OneUptime के MCP टूल के बारे में मदद और मार्गदर्शन
- **`oneuptime_list_resources`**: संसाधन, और हर एक के साथ आप क्या कर सकते हैं
- **`oneuptime_describe_resource`**: किसी संसाधन के फ़ील्ड, और उन पर फ़िल्टर, सॉर्ट और चयन करने का तरीका
- **`search_docs`**: OneUptime के अंतर्निहित दस्तावेज़ीकरण में खोजें
- **`read_docs`**: दस्तावेज़ीकरण पृष्ठ को पूरे Markdown में पढ़ें
- **`get_public_status_page_overview`**: किसी सार्वजनिक स्थिति पृष्ठ का अवलोकन
- **`get_public_status_page_incidents`**: किसी सार्वजनिक स्थिति पृष्ठ की घटनाएं
- **`get_public_status_page_scheduled_maintenance`**: उसके रखरखाव इवेंट
- **`get_public_status_page_announcements`**: उसकी घोषणाएं

सार्वजनिक स्थिति पृष्ठ के टूल किसी स्थिति पृष्ठ की ID (एक UUID) या उसका डोमेन नाम लेते हैं। सिर्फ़ इन्हें इस्तेमाल करने के लिए, पते के साथ और बिना क्रेडेंशियल के कनेक्ट करें:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

किसी स्थिति पृष्ठ के ओनर उस पेज के लिए MCP एक्सेस बंद कर सकते हैं: स्थिति पृष्ठ पर, उसके साइड मेन्यू के **उन्नत** सेक्शन में **साझाकरण और रिपोर्ट** खोलें, **MCP** टैब खोलें और **MCP सर्वर सक्षम करें** बंद करें। स्विच बदलते ही सहेज लिया जाता है। MCP एक्सेस डिफ़ॉल्ट रूप से चालू है। जब तक यह बंद है, चारों `get_public_status_page_*` टूल उस स्थिति पृष्ठ के लिए त्रुटि लौटाते हैं; स्थिति पृष्ठ की वेबसाइट, उसकी RSS फ़ीड और उसका सार्वजनिक JSON API प्रभावित नहीं होते, और साइन-इन मांगने वाले स्थिति पृष्ठ टूल (`get_status_page`, `list_status_pages` वगैरह) पेज के अपने प्रोजेक्ट के लिए काम करते रहते हैं।

### साइन इन करना (OAuth 2.1)

हर दूसरे टूल को यह जानना होता है कि कौन कॉल कर रहा है। जो क्लाइंट कोई क्रेडेंशियल नहीं भेजता और इनमें से किसी को कॉल करता है, उसे `401 Unauthorized` मिलता है, एक `WWW-Authenticate` हेडर के साथ जो सर्वर के सुरक्षित संसाधन मेटाडेटा की ओर इशारा करता है। यही वह संकेत है जिस पर MCP क्लाइंट आपको साइन इन कराता है; `initialize`, `tools/list` और सार्वजनिक टूल इसे कभी नहीं मांगते।

सर्वर [MCP ऑथराइज़ेशन विनिर्देश](https://modelcontextprotocol.io/specification/latest/basic/authorization) लागू करता है:

- **फ़्लो**: PKCE (सिर्फ़ `S256`) के साथ OAuth 2.1 authorization code। एक्सेस टोकन `Authorization: Bearer` के रूप में भेजे जाते हैं।
- **खोज**: सुरक्षित संसाधन मेटाडेटा (RFC 9728) और ऑथराइज़ेशन सर्वर मेटाडेटा (RFC 8414)। जारीकर्ता और संसाधन दोनों `https://<host>/mcp` हैं।
- **क्लाइंट पहचान**: एक Client ID Metadata Document (क्लाइंट ID एक `https` URL है जिसे सर्वर फ़ेच करता है), या डायनैमिक क्लाइंट रजिस्ट्रेशन (RFC 7591)। किसी क्लाइंट को एडमिनिस्ट्रेटर द्वारा रजिस्टर करने की ज़रूरत नहीं है।
- **दायरे**: `get_`, `list_` और `count_` टूल के लिए `mcp:read`; `mcp:write` कुछ भी बदलने वाले हर टूल को जोड़ता है, और उसमें `mcp:read` शामिल है। लिखने वाला टूल कॉल करने वाले सिर्फ़ पढ़ने वाले टोकन को `error="insufficient_scope"` के साथ `403` मिलता है।
- **टोकन की अवधि**: एक्सेस टोकन एक घंटा चलता है। रिफ़्रेश टोकन 30 दिन चलता है और हर इस्तेमाल पर बदल दिया जाता है; पहले से बदला हुआ रिफ़्रेश टोकन इस्तेमाल करने पर कनेक्शन खत्म हो जाता है।
- **संसाधन संकेतक** (RFC 8707): टोकन `https://<host>/mcp` के लिए जारी होता है और कहीं और स्वीकार नहीं किया जाता।
- **रद्दीकरण** (RFC 7009): दोनों में से किसी भी टोकन को रद्द करने पर कनेक्शन खत्म हो जाता है।

### API कुंजी

बिना निगरानी चलने वाला एजेंट इनमें से किसी एक हेडर में OneUptime API कुंजी भेजता है:

- `x-api-key`: आपकी OneUptime API कुंजी
- `Authorization`: आपकी API कुंजी वाला bearer टोकन (जैसे `Bearer your-api-key-here`)

`Bearer` स्कीम केस-संवेदनशील नहीं है। API कुंजी वाले अनुरोध से कभी साइन इन करने को नहीं कहा जाता।

OneUptime Cloud पर API कुंजियां तभी तक काम करती हैं जब तक प्रोजेक्ट **Growth** या उससे ऊपर हो। उससे नीचे, कुंजी की ज़रूरत वाला हर टूल प्लान का नाम बताने वाले संदेश के साथ `402` लौटाता है, और एजेंट से दोबारा कोशिश न करने को कहा जाता है। कुछ भी हटाया नहीं जाता: प्रोजेक्ट के वापस Growth पर आते ही कुंजी जैसी है वैसी फिर से काम करने लगती है, कुछ भी दोबारा कनेक्ट किए बिना। साइन इन करके कनेक्ट किया गया क्लाइंट एक व्यक्ति के रूप में काम करता है और चलता रहता है ([अपने प्लान से नीचे API कुंजियां और SCIM](/docs/api-reference/api-reference#अपने-प्लान-से-नीचे-api-कुंजियाँ-और-scim))।

## उपलब्ध एंडपॉइंट

| एंडपॉइंट | मेथड | विवरण |
| --- | --- | --- |
| `/mcp` | POST | टूल कॉल और दूसरे ऑपरेशन के लिए JSON-RPC अनुरोध |
| `/mcp` | GET | SSE `Accept` हेडर के बिना: सर्वर का एक छोटा JSON विवरण। उसके साथ: `405`, क्योंकि स्टेटलेस सर्वर कोई अलग SSE स्ट्रीम नहीं देता (विनिर्देश मानने वाले क्लाइंट उसके बिना आगे बढ़ते हैं) |
| `/mcp` | DELETE | कुछ नहीं करता: सर्वर स्टेटलेस है, इसलिए खत्म करने को कोई सेशन नहीं है |
| `/mcp/health` | GET | स्वास्थ्य जाँच |
| `/mcp/tools` | GET | टूल की सूची, सादे REST के रूप में |

साइन इन करने वाले MCP क्लाइंट नीचे के OAuth एंडपॉइंट भी इस्तेमाल करते हैं। क्लाइंट उन्हें खुद ढूंढ लेता है; वे क्लाइंट लिखने वालों या प्रॉक्सी सेट करने वालों के लिए सूचीबद्ध हैं।

| एंडपॉइंट | मेथड | विवरण |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | सुरक्षित संसाधन मेटाडेटा (RFC 9728)। `/.well-known/oauth-protected-resource/mcp` पर भी |
| `/.well-known/oauth-authorization-server/mcp` | GET | ऑथराइज़ेशन सर्वर मेटाडेटा (RFC 8414)। `/mcp/.well-known/oauth-authorization-server` पर भी |
| `/mcp/oauth/authorize` | GET | ऑथराइज़ेशन एंडपॉइंट: जहां क्लाइंट साइन इन के लिए आपके ब्राउज़र को भेजता है |
| `/mcp/oauth/token` | POST | टोकन एंडपॉइंट: ऑथराइज़ेशन कोड या रिफ़्रेश टोकन बदलता है |
| `/mcp/oauth/register` | POST | डायनैमिक क्लाइंट रजिस्ट्रेशन (RFC 7591) |
| `/mcp/oauth/revoke` | POST | टोकन रद्दीकरण (RFC 7009) |

यह जांचने के लिए कि सर्वर चल रहा है, और उसके टूल सूचीबद्ध करने के लिए:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## घटना प्रतिक्रिया के टूल

हर तरह के रिकॉर्ड के टूल के अलावा, सर्वर में घटनाओं और अलर्ट पर प्रतिक्रिया के लिए बने टूल हैं:

- **`acknowledge_incident`** / **`resolve_incident`**: किसी घटना को प्रोजेक्ट की Acknowledged या Resolved स्थिति में ले जाएं, जैसा डैशबोर्ड का बटन करता है
- **`acknowledge_alert`** / **`resolve_alert`**: अलर्ट के लिए वही
- **`add_incident_note`**: किसी घटना में `visibility: "internal"` (सिर्फ़ वे लोग जो घटना देख सकते हैं, डिफ़ॉल्ट) या `visibility: "public"` (स्थिति पृष्ठ पर पोस्ट) के साथ नोट जोड़ें। Markdown समर्थित है
- **`add_alert_note`**: किसी अलर्ट में आंतरिक नोट जोड़ें

एक सामान्य क्रम: `list_incidents` → `acknowledge_incident` → `list_logs` से जांच → `add_incident_note` (सार्वजनिक) → `resolve_incident`।

**`oneuptime_whoami`** टूल वह प्रोजेक्ट लौटाता है जिसके आपके क्रेडेंशियल हैं (उसकी ID और नाम)। साइन इन किए क्लाइंट के लिए यह यह भी बताता है कि वह किसके रूप में साइन इन है और क्या वह बदलाव कर सकता है। एजेंट के लिए दिशा पाने का यह एक अच्छा पहला कॉल है, और चूंकि बनाने वाले टूल `projectId` क्रेडेंशियल से लेते हैं, एजेंट को कभी प्रोजेक्ट ID नहीं देनी पड़ती।

**`get_setup_health`** टूल जांचता है कि प्रोजेक्ट में क्या गलत कॉन्फ़िगर है या अधूरा है (ऑन-कॉल नीति के बिना मॉनिटर, असत्यापित सूचना विधियाँ, डिस्कनेक्ट प्रोब, बिना मॉनिटर वाले स्थिति पृष्ठ) और प्रत्येक निष्कर्ष के लिए अनुशंसित समाधान लौटाता है। यह कुछ भी नहीं बदलता। It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

**`oneuptime_call_read_tool`** टूल `oneuptime_list_resources` के माध्यम से खोजे गए किसी भी प्रोजेक्ट रीड-ओनली टूल को चलाता है — जैसे `list_security_events`, `get_runbook` या `get_data_table_lineage` — भले ही वह डिफ़ॉल्ट `core` टूलसेट में सीधे सूचीबद्ध न हो। `tool` और एक वैकल्पिक `arguments` ऑब्जेक्ट पास करें। यह कुछ भी नहीं बदलता और राइट टूल को अस्वीकार करता है; `core` के बाहर के राइट टूल कॉल करने के लिए `?toolsets=all` या किसी डोमेन टूलसेट से कनेक्ट करें।

**`get_data_table_freshness`** टूल किसी एजेंट को डेटा इस्तेमाल करने से पहले बताता है कि Data Observability जिस टेबल पर नज़र रखता है वह ताज़ा है या नहीं: टेबल की अपनी लय के हिसाब से ताज़ा या देर से, वह आख़िरी बार कब बदली, उसके खुले अलर्ट, और उसे लिखने वाली हर पाइपलाइन का पिछला रन कैसा रहा। `table` को `schema.table`, केवल टेबल के नाम या उसकी ID के रूप में दें। यह कुछ नहीं बदलता।

**`get_data_table_lineage`** टूल किसी एजेंट को टेबल बदलने या उसके डेटा पर भरोसा करने से पहले बताता है कि Data Observability जिस टेबल पर नज़र रखता है वह किससे बनती है और उससे क्या बनता है: अपस्ट्रीम और डाउनस्ट्रीम की वे टेबल जो देर से हैं, हटा दी गई हैं, जिन पर खुले अलर्ट हैं या जिनकी पाइपलाइन अपने पिछले रन में विफल रही, सबसे नज़दीकी पहले, हर एक के साथ यह कि वह कितने कदम दूर है, फिर बाकी, वे पाइपलाइन जो बाहर से उसके स्रोत लोड करती हैं और उस पर बने BI डैशबोर्ड। यह हर दिशा में तीन कदम तक जाता है, या `depth` के साथ पांच तक। `table` को वैसे ही दें जैसे `get_data_table_freshness` को। यह कुछ नहीं बदलता।

**`oneuptime_move_in_list`** टूल किसी क्रमबद्ध सूची की एक पंक्ति को, जैसे किसी घटना की गंभीरता, घटना की स्थिति या मॉनिटर स्थिति, किसी दूसरी पंक्ति की जगह ले जाता है, जैसा डैशबोर्ड में उसे खींचने से होता है: बीच की पंक्तियां एक जगह खिसक जाती हैं, और यह हर उस पंक्ति के साथ जवाब देता है जिसका नंबर बदला। `resource` (जैसे `Incident Severity`), पंक्ति का `id` और `placeOfId` दें, यानी उस पंक्ति का ID जिसकी जगह यह लेती है। किसी पंक्ति का नंबर उसके `update_` टूल से लिखने पर केवल वही पंक्ति रखी जाती है, उस हर पंक्ति के बगल में जिसके पास पहले से वह नंबर है।

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## चीज़ें सेट अप करने के टूल

सर्वर में AI से पूछें की सेटअप कार्रवाइयाँ भी हैं, हर एक के लिए एक कॉल: आप जो सेट अप करते हैं, एक बार में एक रिकॉर्ड के बजाय। हर कार्रवाई वही रिकॉर्ड बनाती है जो AI से पूछें और गाइडेड सेटअप उन्हीं जवाबों के लिए बनाते हैं, उन्हीं जांचों के साथ:

- **`set_up_website_monitoring`**: किसी पते के लिए वेबसाइट या API मॉनिटर, जो पते के जवाब न देने या त्रुटि के साथ जवाब देने पर घटना खोलता है। वह आपका होता है, और जिस पते को कोई मॉनिटर पहले से जांचता है उसे दूसरा नहीं मिलता
- **`set_up_service_monitor`**: टेलीमेट्री भेजने वाली किसी सेवा के लिए टेलीमेट्री गाइडेड सेटअप के सुझाए मॉनिटरों में से एक: विफल अनुरोधों, धीमे अनुरोधों, बिना संभाले गए अपवादों या त्रुटि लॉग में उछाल के लिए। यह आपकी टीम के लिए अलर्ट खोलता है, और जो मॉनिटर सेवा के पास पहले से है उसका दूसरा नहीं बनता
- **`set_up_paging`**: ऐसे प्रोजेक्ट में जो अभी किसी को पेज नहीं करता, उसकी पहली ऑन-कॉल नीति, जो हर नई घटना और हर नए अलर्ट पर आपको और आपके बताए लोगों और टीमों को पेज करती है
- **`add_to_on_call_policy`**: प्रोजेक्ट की मौजूदा ऑन-कॉल नीति में जोड़े गए सदस्य और टीमें, उसके किसी स्तर पर या एक नए स्तर के रूप में, जो कोई स्वीकार न करे तो उन्हें पेज करता है। जिसे कोई स्तर पहले से पेज करता है, उसे दोबारा नहीं जोड़ा जाता। जिसे आमंत्रित किया गया है और जो अभी नहीं जुड़ा है, उसे उस पते से जोड़ा जाता है जिस पर उसे आमंत्रित किया गया था, और जुड़ने के बाद पेज किया जाता है। जिस पते का प्रोजेक्ट में कोई आमंत्रण नहीं है, उसे नहीं जोड़ा जाता
- **`invite_people`**: ईमेल से प्रोजेक्ट में आमंत्रित किए गए लोग। हर एक को आपके नाम से आमंत्रण ईमेल मिलता है, और जो पता पहले से प्रोजेक्ट में है उसे फिर से आमंत्रित नहीं किया जाता। उन्हें जुड़ने के बाद ही पेज किया जाता है, और `add_to_on_call_policy` उससे पहले ही उनके पते से उन्हें किसी ऑन-कॉल नीति में जोड़ सकता है
- **`set_how_to_reach_me`**: पेज आप तक कैसे पहुंचें, जैसे तुरंत एक SMS और पांच मिनट बाद एक कॉल। यह मुझसे कैसे संपर्क करें में आपकी सेटिंग बदल देता है, और सिर्फ़ उन्हीं तरीकों का इस्तेमाल करता है जिन्हें आपने सत्यापित किया है। किसी एडमिन द्वारा आपके लिए जोड़ा गया SMS या कॉल नंबर यहां सत्यापित माना जाता है, अगर आपका सर्वर आपके सत्यापित करने से पहले ही उस पर पेज भेजता है
- **`publish_status_page`**: एक सार्वजनिक स्थिति पृष्ठ, जो आपके बताए मॉनिटर दिखाता है
- **`add_monitors_to_status_page`**: प्रोजेक्ट के मौजूदा स्थिति पृष्ठ पर लगाए गए मॉनिटर
- **`who_is_told`**: मॉनिटर डाउन होने पर किसे बताया जाता है, और किसी तक पहुंचने में क्या रुकावट बनेगी। यह कुछ नहीं बदलता

ये OAuth से साइन इन किए हुए आपके रूप में काम करते हैं: प्रोजेक्ट की API कुंजी कुछ बनाने वाले आठ टूल इस्तेमाल नहीं कर सकती। आपका क्लाइंट हर एक से पहले आपसे पूछता है, और उसका जवाब बताता है कि क्या बनाया गया। जो कमी है, जैसे कोई अनुमति, पता या प्लान में जगह, वह कुछ भी बनाने से पहले बताई जाती है।

## डेटा सुरक्षा के टूल

सर्वर में [AI से पूछें की डेटा सुरक्षा कार्रवाइयाँ](/docs/data-security/integrations#ai-से-पूछें) भी हैं, हर एक एक कॉल में। हर एक उन्हीं जाँचों के बाद, आपके रूप में और आपकी अनुमतियों से, ठीक वही बदलाव करती है जो डेटा सुरक्षा में उसका बटन करता है:

- **`query_data_security_proposals`**: OneUptime AI जो प्रस्तावित करता है और जो किसी व्यक्ति का इंतज़ार कर रहा है, सबसे जोखिम वाले पहले। `which: "data-types"` के साथ, वे डेटा प्रकार जो उसने पाए हैं और जिन्हें स्कैन अभी नहीं खोजते: हर एक का नाम, श्रेणी और संवेदनशीलता, वह कैसे साबित हुआ, और वे स्टोर और फ़ील्ड जिनमें वह है, कोई मान कभी नहीं। यह कुछ नहीं बदलता
- **`draft_data_security_rule`**: किसी वाक्य से बना डेटा रेजिडेंसी, स्वामी या लेबल नियम, जैसे "EU का व्यक्तिगत डेटा EU में ही रहना चाहिए", उन स्टोर के साथ जिनसे वह आज मेल खाता है। यह कुछ नहीं बदलता
- **`scrub_data_security_finding`**: टेलीमेट्री के किसी निष्कर्ष पर **साफ़ करें**
- **`judge_data_security_finding`**: **पुष्टि करें**, या कारण के साथ **संवेदनशील नहीं**, और मिलते-जुलते निष्कर्षों के लिए भी वही
- **`change_data_security_issue`**: **फिर से खोलें**, **असाइन करें**, **जोखिम स्वीकार करें** या **समस्या नहीं**
- **`set_data_store_owners`**: किसी स्टोर के मालिक, जोड़े या हटाए गए
- **`save_data_security_rule`**: `draft_data_security_rule` का बनाया हुआ नियम
- **`respond_on_data_store`**: स्टोर के क्लाउड कनेक्शन से की जाने वाली प्रतिक्रिया कार्रवाई, जैसे **सार्वजनिक एक्सेस ब्लॉक करें**
- **`fix_data_security_issue_with_ai`**: **AI से ठीक करें**, एक पुल रिक्वेस्ट जिसकी कोई समीक्षा करके उसे मर्ज करता है
- **`decide_data_security_proposal`**: किसी प्रस्ताव पर **स्वीकृत करें** या **छिपाएं**

AI से पूछें इनमें से कुछ से पहले हर मोड में एक व्यक्ति से पूछता है, एक कार्ड पर जो बताता है कि क्या बदलता है, क्या काम करना बंद करता है और इसकी क्या लागत है: किसी स्टोर पर प्रतिक्रिया, **संवेदनशील नहीं**, **जोखिम स्वीकार करें**, **समस्या नहीं**, किसी स्टोर के मालिक बदलना, कोई नियम सहेजना, किसी प्रस्ताव पर फ़ैसला, ऐसा स्क्रब जिसे कुछ पढ़ता है, और ऐसे प्रोजेक्ट में **पुष्टि करें** जो किसी गंभीर समस्या पर किसी को पेज करता है। यह सर्वर आपको वह कार्ड नहीं दिखा सकता, इसलिए यह उन्हें अस्वीकार करता है, बताता है क्यों, और OneUptime का वह पेज बताता है जहाँ आप बदलाव करते हैं। कार्ड के बिना कभी कुछ नहीं चलता।

बनाने, अपडेट करने और हटाने वाले टूल पर भी यही लागू होता है, OAuth से साइन इन किए क्लाइंट और API कुंजी दोनों के लिए, चाहे उसकी अनुमतियां कुछ भी हों: इनमें से कोई बदलाव करने वाली लिखने की कार्रवाई उन्हीं शब्दों में अस्वीकार की जाती है, और जवाब वही पेज बताता है। `update_data_security_issue` `status` फ़ील्ड को `Accepted` या `Not an issue` पर सेट नहीं करता, `update_data_store_finding` न तो `isSuppressed` चालू करता है, न ही, जहाँ किसी गंभीर समस्या पर किसी को पेज किया जाता है, वहाँ `isConfirmed`, और `create_residency_rule` कोई नियम नहीं सहेजता। ये टूल वे बदलाव भी नहीं करते जिनसे पहले OneUptime AI एक व्यक्ति से पूछता है, चाहे उसके नियम कुछ भी कहें: `disabledDataTypeIds` में बंद किया गया डेटा प्रकार, `scanExclusions` में किसी स्टोर के स्कैन से बाहर रखी गई जगह, या सुरक्षा प्लेबुक का ऐसा चरण जो किसी के अनुमोदन के बिना किसी खतरे को नियंत्रित करता है या किसी डेटा स्टोर पर प्रतिक्रिया करता है। और `update_label` प्रोडक्शन बताने वाले लेबल, जैसे `Production` या `env: prod`, का नाम ऐसे नाम में नहीं बदलता जो प्रोडक्शन न बताए, न ही `delete_label` ऐसा कोई लेबल हटाता है: ऐसा लेबल जिन क्लाउड संसाधनों पर लगा होता है, उन्हें काम के घंटों के बाहर की अनुसूचियों और बिना पूछे कार्रवाई करने वाले AI नियमों से बचाए रखता है, और अस्वीकृति **प्रोजेक्ट सेटिंग्स → बेसिक → लेबल** बताती है, जहाँ आप यह बदलाव करते हैं।

लिखने की हर दूसरी कार्रवाई पहले की तरह होती है: किसी समस्या को फिर से खोलना, असाइन करना या सुलझाना, किसी निष्कर्ष को फिर से संवेदनशील के रूप में चिह्नित करना, किसी नियम का नाम बदलना या उसे बंद करना, किसी डेटा प्रकार को फिर से चालू करना, किसी और लेबल का नाम बदलना या उसे हटाना। `oneuptime_describe_resource` बताता है कि किसी संसाधन की लिखने की कौन-सी कार्रवाइयाँ अस्वीकार की जाती हैं, और एजेंट से कहा जाता है कि ऐसी किसी कार्रवाई की दोबारा कोशिश न करे, न ही उसे किसी और तरीके से करे।

बाकी कार्रवाइयाँ OAuth से साइन इन किए हुए आपके रूप में चलती हैं: प्रोजेक्ट की API कुंजी उनका इस्तेमाल नहीं कर सकती, और सिर्फ़ वे दो इस्तेमाल करती है जो कुछ नहीं बदलते। सेल्फ़-होस्टेड सर्वर पर `MCP_READ_ONLY=true` सिर्फ़ वे टूल छोड़ता है जो कुछ नहीं बदलते, और `MCP_ALLOW_DESTRUCTIVE=false` किसी स्टोर के मालिकों को हटाने से इनकार करता है, क्योंकि इससे वे मिट जाते हैं।

## टेलीमेट्री क्वेरी करना

लॉग, मेट्रिक्स, ट्रेस (span), अपवाद, मॉनिटर लॉग और दूसरी तरह की टेलीमेट्री सिर्फ़ पढ़ने वाले `list_` और `count_` टूल के रूप में आती है (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` और उनके `count_` जोड़ीदार)। टेलीमेट्री OpenTelemetry से आती है, इसलिए बनाने वाले टूल नहीं हैं।

टेलीमेट्री को हमेशा समय सीमा के साथ क्वेरी करें। क्वेरी फ़ील्ड कोई मान या ऑपरेटर ऑब्जेक्ट लेता है:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

ऑपरेटर हैं `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` और `Includes`। सॉर्ट मान `"ASC"` या `"DESC"` हैं।

`list_` और `count_` टूल कोई भी फ़ील्ड लेते हैं, जिससे टूल की सूची इतनी छोटी रहती है कि क्लाइंट उसे एक बार में लोड कर सके। किसी संसाधन के फ़ील्ड, हर फ़ील्ड का अर्थ और वह कौन-से ऑपरेटर लेता है, यह देखने के लिए एजेंट `oneuptime_describe_resource` को संसाधन या उसके किसी टूल के साथ कॉल करता है, जैसे `Incident` या `list_incidents`।

बाक़ी `list_` टूल, घटनाओं, मॉनिटरों और हर दूसरे तरह के रिकॉर्ड के लिए, वैसे ही क्रमबद्ध करते हैं जैसे API करता है: एक फ़ील्ड एक दिशा लेता है, या `{ "direction": "DESC", "nulls": "LAST" }` ताकि जिन रिकॉर्ड में उसका कोई मान नहीं है वे आख़िर में आएँ, और एक रिकॉर्ड का संबंध उस रिकॉर्ड के किसी फ़ील्ड से क्रमबद्ध करता है जिसका वह नाम लेता है, जैसे `{ "incidentSeverity": { "order": "ASC" } }`। `oneuptime_describe_resource` ऐसे हर संबंध पर `sort` का निशान लगाता है, और `sortBy` के नीचे वे फ़ील्ड बताता है जिनसे वह क्रमबद्ध करता है।

## फ़ील्ड चयन और पेजिनेशन

`get_` और `list_` टूल फ़ील्ड नामों की एक वैकल्पिक `select` ऐरे लेते हैं। डिफ़ॉल्ट रूप से हर पढ़ने योग्य फ़ील्ड लौटता है, सिवाय भारी फ़ील्ड के (JSON, बहुत लंबे टेक्स्ट और HTML कॉलम), जिन्हें `select` में मांगना होता है। स्थिति और गंभीरता अपनी ID के साथ अपना नाम भी लौटाती हैं: किसी घटना का `currentIncidentState` `{"_id": ..., "name": "Resolved", "isResolvedState": true}` के रूप में लौटता है, उसकी `incidentSeverity` अपने `name` के साथ, किसी अलर्ट की स्थिति और गंभीरता भी इसी तरह, और किसी मॉनिटर का `currentMonitorStatus` यह बताते हुए कि वह चालू है या ऑफ़लाइन। इसलिए एजेंट सिर्फ़ `list_incidents` से बता सकता है कि कौन-सी घटनाएं अभी खुली हैं और हर एक कितनी गंभीर है।

सूची टूल `limit` (डिफ़ॉल्ट 10, अधिकतम 100) और `skip` से पेज करते हैं, और हर सूची जवाब ठीक-ठीक बताता है कि उसने क्या लौटाया:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## उपयोग के उदाहरण

### रोज़ के सवाल

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### मॉनिटर और घटनाएं

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### स्थिति पृष्ठ

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### सार्वजनिक स्थिति पृष्ठ क्वेरी (API कुंजी की ज़रूरत नहीं)

ये क्रेडेंशियल के बिना, सिर्फ़ सार्वजनिक स्थिति पृष्ठ के टूल से काम करते हैं:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### एक साथ कई चरण

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## API कुंजी की अनुमतियां

| एजेंट क्या करता है | **एक्सेस** के तहत चुनें |
| --- | --- |
| सिर्फ़ पढ़ता है | **दर्शक**, या कुंजी के पेज पर पढ़ने की अनुमतियां जोड़ें |
| बनाता, अपडेट करता और हटाता भी है | **प्रोजेक्ट एडमिन**, या कुंजी के पेज पर प्रोजेक्ट एडमिन भूमिका जोड़ें |

हर कुंजी को उतना ही दें जितना उसे चाहिए, कुंजियां नियमित रूप से बदलें, हर परिवेश के लिए अलग कुंजी रखें, और OneUptime में देखते रहें कि हर कुंजी क्या करती है।

## सेल्फ-होस्टेड कॉन्फ़िगरेशन

सेल्फ-होस्टेड इंस्टेंस पर साइन-इन बिना किसी सेटअप के काम करता है। दो सेटिंग्स इसे बदलती हैं:

| एनवायरनमेंट वेरिएबल | Helm वैल्यू | यह क्या करता है |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | साइन-इन बंद करने के लिए `true` पर सेट करें। OAuth एंडपॉइंट परोसे जाना बंद हो जाते हैं और MCP सर्वर सिर्फ़ API कुंजियां स्वीकार करता है। कुछ भी हटाया नहीं जाता; इसे फिर से चालू करने पर कनेक्टेड क्लाइंट फिर काम करने लगते हैं। |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | ऐसे इंस्टेंस पर `true` पर सेट करें जो इंटरनेट तक नहीं पहुंच सकता। क्लाइंट अपनी पहचान ऐसे URL से दे सकता है जिसे OneUptime फ़ेच करता है; इस सेटिंग के साथ क्लाइंट इसके बजाय सीधे आपके इंस्टेंस में रजिस्टर होते हैं, जिसके लिए किसी बाहरी अनुरोध की ज़रूरत नहीं होती। |

अगर आप OneUptime के आगे अपना रिवर्स प्रॉक्सी चलाते हैं, तो `/mcp` के साथ `/.well-known/oauth-protected-resource` और `/.well-known/oauth-authorization-server` (और उनके नीचे का सब कुछ) OneUptime तक फ़ॉरवर्ड करें। साथ आने वाला ingress यह पहले से करता है।

सर्वर हर OAuth URL को `HOST` और `HTTP_PROTOCOL` सेटिंग्स से बनाता है, इसलिए उन्हें उस पते से मेल खाना चाहिए जिससे लोग आपके इंस्टेंस तक पहुंचते हैं।

## समस्या निवारण

### साइन-इन की समस्याएं

- **क्लाइंट मुझसे कभी साइन इन करने को नहीं कहता**: हो सकता है क्लाइंट MCP ऑथराइज़ेशन का समर्थन न करता हो, या वह API कुंजी हेडर के साथ कॉन्फ़िगर हो, जिसकी प्राथमिकता होती है। इसके बजाय साइन इन करने के लिए हेडर हटाएं।
- **ऑथराइज़ेशन पेज पर मेरा प्रोजेक्ट धूसर है**: पेज प्रोजेक्ट के नाम के पास कारण बताता है: प्रोजेक्ट के प्लान में MCP क्लाइंट कनेक्ट करना शामिल नहीं है, प्रोजेक्ट को SSO चाहिए और इस ब्राउज़र ने उसमें SSO से साइन इन नहीं किया, या आपकी टीम को क्लाइंट कनेक्ट करने से रोका गया है।
- **कोई टूल "read-only" कहकर अस्वीकार होता है**: क्लाइंट को केवल पढ़ने के लिए अधिकृत किया गया था। उसे फिर से कनेक्ट करें और **पढ़ना और लिखना** चुनें।
- **क्लाइंट ने काम करना बंद कर दिया**: वह डिस्कनेक्ट कर दिया गया, 30 दिनों तक इस्तेमाल नहीं हुआ, आपको प्रोजेक्ट से हटा दिया गया, या प्रोजेक्ट का SSO साइन-इन खत्म हो गया या उसका प्रदाता बंद कर दिया गया। उसे फिर से कनेक्ट करें।
- **सेल्फ-होस्टेड - क्लाइंट कहता है कि उसे ऑथराइज़ेशन सर्वर नहीं मिल रहा**: जांचें कि `HOST` और `HTTP_PROTOCOL` आपके सार्वजनिक पते से मेल खाते हैं, और आपका प्रॉक्सी `/.well-known/oauth-*` पाथ फ़ॉरवर्ड करता है।

### अनुमति त्रुटियां

API कुंजी को, या साइन इन किए क्लाइंट के मामले में आपके अपने खाते को, सही अनुमतियां चाहिए: रिकॉर्ड सूचीबद्ध करने के लिए पढ़ने का एक्सेस, उन्हें बनाने और अपडेट करने के लिए लिखने का एक्सेस, और उन्हें हटाने के लिए हटाने का एक्सेस।

### कनेक्शन की समस्याएं

जांचें कि OneUptime का पता सही है और पहुंच योग्य है, API कुंजी मान्य है, और स्वास्थ्य एंडपॉइंट जवाब देता है (देखें [उपलब्ध एंडपॉइंट](#उपलब्ध-एंडपॉइंट))।

### अमान्य API कुंजी

- अपनी OneUptime सेटिंग्स में API कुंजी जांचें, बिना अतिरिक्त स्पेस या अक्षरों के
- जांचें कि कुंजी की अवधि खत्म नहीं हुई है
- OneUptime Cloud पर, ऐसा `402` जो कहता है कि API कुंजियों को Growth प्लान चाहिए, बताता है कि प्रोजेक्ट उससे नीचे है: **प्रोजेक्ट सेटिंग्स → बिलिंग और चालान → बिलिंग** में प्रोजेक्ट को अपग्रेड करें, और वही कुंजी फिर से काम करने लगती है

### सेशन त्रुटियां

MCP सर्वर स्टेटलेस है: वह न सेशन id जारी करता है न उन्हें ट्रैक करता है, इसलिए हर अनुरोध किसी भी रेप्लिका पर काम करता है। जो क्लाइंट पुराने सर्वर संस्करण से `mcp-session-id` हेडर भेजता है, वह उसे छोड़ सकता है; उसे अनदेखा किया जाता है। ऐसे पुराने क्लाइंट कॉन्फ़िगरेशन को अपडेट करें जो सर्वर से सेशन id लौटाने की उम्मीद करता है।

## उपलब्ध संसाधन

| क्षेत्र | बनाने, पाने, सूचीबद्ध करने, अपडेट करने, हटाने और गिनने के टूल वाले रिकॉर्ड |
| --- | --- |
| मॉनिटरिंग | Monitor, Monitor Status, Monitor Status Event |
| घटनाएं | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| अलर्ट | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| स्थिति पृष्ठ | Status Page, Status Page Announcement |
| अनुसूचित रखरखाव | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| टीमें और ऑन-कॉल | Team, On-Call Policy, On-Call Schedule |
| लेबल | Label |
| सेवाएँ, SLO और होस्ट | Service, Service Level Objective, Host |
| वर्कफ़्लो और रनबुक | Workflow, Runbook |
| सुरक्षा | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| डेटा सुरक्षा | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| डेटा अवलोकनीयता | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| क्लाउड | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| क्षेत्र | सिर्फ़ सूचीबद्ध करने और गिनने के टूल वाली टेलीमेट्री |
| --- | --- |
| अवलोकनीयता | Log, Metric, Span, Exception Instance, Monitor Log |
| सुरक्षा | Security Event, Threat Intel Indicator |
| बदलाव और लागत | Change Event, Kubernetes Cost Allocation |

टूल के नाम snake case में हैं: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` और `count_incidents`, या टेलीमेट्री के लिए `list_logs` और `count_spans`। `create_incident` और `create_alert` भी `ownerUsers` और `ownerTeams` लेते हैं: उन उपयोगकर्ताओं और टीमों की id जो शुरू से रिकॉर्ड के मालिक हैं, जिन्हें बताया जाता है कि वह बना।

## अगले कदम

:::cards
- [AI से पूछें](/docs/ai/ask-ai): इसके बजाय OneUptime के अंदर ही अपने प्रोजेक्ट के बारे में पूछें।
- [OneUptime API संदर्भ](/docs/api-reference/api-reference): हर टूल के पीछे का REST API।
- [अनुमतियां](/docs/permissions/index): कोई भूमिका, टीम या API कुंजी क्या कर सकती है।
:::
