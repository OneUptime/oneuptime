# Kubernetes एजेंट

OneUptime Kubernetes एजेंट एक Helm चार्ट है जो आपके क्लस्टर के मेट्रिक्स, इवेंट और पॉड लॉग, और eBPF के साथ हर पॉड के ट्रेस, अनुरोध मेट्रिक्स, सेवा ग्राफ़ और नेटवर्क फ़्लो इकट्ठा करता है, बिना किसी कोड बदलाव और बिना SDK के। यह [Kubernetes AI एजेंट](#kubernetes-ai-एजेंट) भी चलाता है, जो OneUptime AI को किसी घटना या अलर्ट की जाँच करते समय केवल-पढ़ने वाला `kubectl` चलाने देता है। एक `helm install` इसे सेट कर देता है; [Kubernetes मॉनिटर](/docs/monitor/kubernetes-monitor) इसके भेजे डेटा पर अलर्ट करते हैं।

> [!NOTE]
> यह पृष्ठ OneUptime Kubernetes Agent Helm चार्ट का मुख्य पूर्ण संदर्भ है। क्या आप इसे पहली बार इंस्टॉल कर रहे हैं? [Kubernetes एजेंट (Helm इंस्टॉल)](/docs/monitor/kubernetes-agent) आपके प्लेटफ़ॉर्म के प्रीसेट के साथ उसी चार्ट को चरण-दर-चरण समझाता है।

:::cards
- [एजेंट इंस्टॉल करें](#एजेंट-इंस्टॉल-करें): Helm के साथ चार चरण।
- [Amazon EKS ऐड-ऑन के रूप में इंस्टॉल करें](#amazon-eks-ऐड-ऑन-के-रूप-में-इंस्टॉल-करें): EKS कंसोल से, Helm के बिना।
- [OpenShift](#openshift): प्रीसेट, उसके बनाए सिक्योरिटी कॉन्टेक्स्ट कंस्ट्रेंट, और OpenShift के अपने अलर्ट।
- [क्लस्टर हार्डनिंग](#क्लस्टर-हार्डनिंग): पॉड सुरक्षा मानकों, CIS Benchmark और NSA/CISA Hardening Guide के स्कोर, kube-bench की नोड जाँचें, और एजेंट की अपनी अनुमतियाँ।
- [कॉन्फ़िगरेशन विकल्प](#कॉन्फ़िगरेशन-विकल्प): फ़िल्टर, सैंपलिंग, कंट्रोल प्लेन, सर्विस मेश, लागत और लेबल।
- [Kubernetes AI एजेंट](#kubernetes-ai-एजेंट): OneUptime AI के लिए केवल-पढ़ने वाला `kubectl`, और आपकी अनुमति होने पर सुधार।
- [कम डेटा भेजें](#इकट्ठा-होने-वाले-डेटा-की-मात्रा-कम-करना): लीवर, असर के क्रम में।
:::

## यह कैसे काम करता है

चार्ट अपने नेमस्पेस में कुछ वर्कलोड चलाता है। हर वर्कलोड जो इकट्ठा करता है उसे आपकी दी गई इंजेशन कुंजी के साथ OTLP पर आपके OneUptime URL को भेजता है, और क्लस्टर `clusterName` में दिए गए नाम से खुद को रजिस्टर करता है।

```mermaid title="आपके क्लस्टर से OneUptime तक"
flowchart TB
    nodes["हर Linux नोड:<br/>नोड कलेक्टर, eBPF"] -->|"लॉग, मेट्रिक्स,<br/>ट्रेस"| oneuptime["OneUptime"]
    collector["क्लस्टर कलेक्टर"] -->|"मेट्रिक्स,<br/>इवेंट"| oneuptime
    oneuptime <-->|"केवल-पढ़ने वाला<br/>kubectl"| ai["Kubernetes AI एजेंट"]
```

| वर्कलोड | प्रकार | यह क्या करता है | कब चलता है |
| --- | --- | --- | --- |
| क्लस्टर कलेक्टर | Deployment | Kubernetes API से क्लस्टर मेट्रिक्स, Kubernetes इवेंट और पॉड, नोड और वर्कलोड के स्पेसिफ़िकेशन। | हमेशा |
| नोड कलेक्टर | DaemonSet | `/var/log/pods` से पॉड लॉग, kubelet मेट्रिक्स, और चालू करने पर cAdvisor मेट्रिक्स और नोड के OS मेट्रिक्स। | EKS Fargate को छोड़कर हर जगह |
| eBPF इंस्ट्रुमेंटेशन (OBI) | DaemonSet | हर पॉड से HTTP, gRPC, SQL और Redis ट्रेस और अनुरोध मेट्रिक्स, और सेवा मैप। | डिफ़ॉल्ट रूप से, GKE Autopilot और EKS Fargate को छोड़कर |
| Kubernetes AI एजेंट | Deployment | किसी घटना या अलर्ट की जाँच करते समय OneUptime AI के लिए केवल-पढ़ने वाला `kubectl`। | डिफ़ॉल्ट रूप से |
| लॉग टेलर | Deployment | Kubernetes API के ज़रिए पॉड लॉग, जहाँ नोड कलेक्टर उन्हें नहीं पढ़ सकता। | `gke-autopilot`, `eks-fargate` और `openshift-restricted` प्रीसेट के साथ |
| लागत इंजन और पोलर | Deployments | हर नेमस्पेस, वर्कलोड और पॉड का खर्च। | डिफ़ॉल्ट रूप से, GKE Autopilot और EKS Fargate को छोड़कर |

हर एजेंट इमेज सिर्फ़ Linux के लिए है, इसलिए हर वर्कलोड Linux नोड पर पिन है।

## शुरू करने से पहले

- v1.23 या उसके बाद का Kubernetes क्लस्टर, और उस तक पहुँचने के लिए कॉन्फ़िगर किया गया `kubectl`।
- Helm 3। अपग्रेड `--reset-then-reuse-values` का उपयोग करते हैं, जिसके लिए Helm 3.14 या उसके बाद का संस्करण चाहिए।
- एक इंजेशन कुंजी। **प्रोजेक्ट सेटिंग्स → टेलीमेट्री और APM → इंजेशन कुंजियाँ** के अंतर्गत एक बनाएँ। एजेंट इसे `x-oneuptime-token` हेडर में भेजता है, इसलिए प्रोजेक्ट API कुंजी यहाँ काम नहीं करती।
- क्लस्टर का एक नाम, जो आपके प्रोजेक्ट में अद्वितीय और स्थिर हो, जैसे `prod-us-east-1`: क्लस्टर OneUptime में इसी नाम से दिखता है।
- क्लस्टर से आपके OneUptime URL तक आउटबाउंड HTTPS।

## एजेंट इंस्टॉल करें

:::steps
### Helm रिपॉज़िटरी जोड़ें

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com
helm repo update
```

### चार्ट इंस्टॉल करें

`YOUR_ONEUPTIME_URL`, `YOUR_ONEUPTIME_API_KEY` (इंजेशन कुंजी) और क्लस्टर नाम को अपने मानों से बदलें, और अपने प्लेटफ़ॉर्म का टैब चुनें ([प्रीसेट चुनें](#प्रीसेट-चुनें) देखें)।

:::tabs
@tab Standard
स्व-प्रबंधित क्लस्टर, EKS on EC2, GKE Standard, AKS, minikube, kind और k3s:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set aiAgent.enabled=true
```
@tab GKE Autopilot
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set aiAgent.enabled=true \
  --set preset=gke-autopilot
```
@tab EKS Fargate
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set aiAgent.enabled=true \
  --set preset=eks-fargate
```
@tab OpenShift
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set aiAgent.enabled=true \
  --set preset=openshift
```
:::

**हर कमांड AI जाँच चालू करती है।** `aiAgent.enabled=true` कलेक्टर के बगल में [Kubernetes AI एजेंट](#kubernetes-ai-एजेंट) चलाता है: जब इस क्लस्टर पर कोई घटना या अलर्ट उठता है, तो OneUptime AI केवल-पढ़ने वाले `kubectl` (`get`, `describe`, `logs`, `events`, `top`) से उसकी जाँच करता है और कुछ नहीं बदलता। जब तक आप अनुमति न दें, सुधार बंद रहते हैं। जब तक `aiAgent.enabled` सेट न हो, चार्ट AI एजेंट को बंद रखता है: इसके बिना इंस्टॉल करने के लिए इसके बजाय `--set aiAgent.enabled=false` का उपयोग करें।

### जाँचें कि पॉड चल रहे हैं

```bash
kubectl get pods -n oneuptime-agent
```

हर पॉड को एक-दो मिनट में `Running` तक पहुँच जाना चाहिए:

:::tabs
@tab Standard
क्लस्टर कलेक्टर, AI एजेंट, और हर नोड पर एक नोड कलेक्टर और एक eBPF पॉड:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-ebpf-xxxxx                   1/1     Running   0          1m
kubernetes-agent-logs-xxxxx                   1/1     Running   0          1m
```
@tab GKE Autopilot
नोड कलेक्टर अब भी चलता है और `hostPath` के बिना kubelet मेट्रिक्स पढ़ता है, और एक लॉग टेलर Deployment Kubernetes API के ज़रिए पॉड लॉग पढ़ता है:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-logs-yyyyyyyyyy-yyyyy        1/1     Running   0          1m
kubernetes-agent-logs-xxxxx                   1/1     Running   0          1m
```
@tab EKS Fargate
तीन Deployment और कोई DaemonSet नहीं: Fargate हर पॉड को उसका अपना माइक्रो-VM देता है और कभी DaemonSet शेड्यूल नहीं करता, इसलिए वहाँ नोड मेट्रिक्स उपलब्ध नहीं हैं:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-logs-yyyyyyyyyy-yyyyy        1/1     Running   0          1m
```
:::

### OneUptime में क्लस्टर खोजें

**उत्पाद → बुनियादी ढांचा → Kubernetes → सभी क्लस्टर** खोलें। क्लस्टर कुछ मिनट में अपने `clusterName` के अंतर्गत दिखता है, और उसके नोड, पॉड और वर्कलोड भर जाते हैं। Kubernetes AI एजेंट क्लस्टर के **एजेंट** पेज पर, **एआई** के अंतर्गत, कनेक्टेड दिखता है। क्लस्टर का **टोपोलॉजी** पेज उसके नेमस्पेस, वर्कलोड, पॉड और नोड एक मैप पर दिखाता है और ध्यान देने वाली चीज़ों को चिह्नित करता है: देखें [टोपोलॉजी](/docs/telemetry/topology#किसी-संसाधन-का-अपना-मैप-खोलें)।
:::

## Amazon EKS ऐड-ऑन के रूप में इंस्टॉल करें

Amazon EKS पर आप एजेंट को EKS कंसोल से भी जोड़ सकते हैं, जहाँ यह AWS Marketplace के ऐड-ऑन में से एक है। यह मुफ़्त है, और EKS इसे आपके लिए इंस्टॉल, अपग्रेड और अनइंस्टॉल करता है। ऐड-ऑन यही चार्ट है, जिसे उस तरह सेट किया गया है जैसा किसी ऐड-ऑन के लिए ज़रूरी है:

- यह डेटा OneUptime Cloud (`https://oneuptime.com`) को भेजता है, जब तक आप इसे अपने खुद के OneUptime का URL न दें।
- यह इंजेशन कुंजी आपके बनाए Kubernetes Secret से पढ़ता है, ऐड-ऑन के कॉन्फ़िगरेशन से कभी नहीं, जिसे EKS सादे टेक्स्ट में दिखाता है।
- यह क्लस्टर को OneUptime में उसके EKS नाम से रिपोर्ट करता है।
- यह `oneuptime-agent` नेमस्पेस में चलता है।

:::steps
### अपनी इंजेशन कुंजी किसी Secret में रखें

```bash
kubectl create namespace oneuptime-agent
kubectl create secret generic oneuptime-ingestion-key \
  --namespace oneuptime-agent \
  --from-literal=api-key="YOUR_ONEUPTIME_API_KEY"
```

### ऐड-ऑन जोड़ें

EKS कंसोल में अपना क्लस्टर खोलें, **Add-ons** चुनें, फिर **Get more add-ons**, और AWS Marketplace के ऐड-ऑन में से OneUptime Kubernetes एजेंट चुनें। इसकी सदस्यता लें, जो मुफ़्त है, और इसे बनाएँ। या AWS CLI से:

```bash
aws eks create-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent
```

### जाँचें कि ऐड-ऑन चल रहा है

```bash
aws eks describe-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent --query addon.status
kubectl get pods -n oneuptime-agent
```

ऐड-ऑन के पॉड चलने लगते ही वह `ACTIVE` हो जाता है, और कुछ मिनट में क्लस्टर OneUptime में अपने EKS नाम से दिखने लगता है। जो पॉड `CreateContainerConfigError` में ही अटका रहता है, उसे Secret नहीं मिल पाता: Secret को पहले चरण की तरह `oneuptime-agent` नेमस्पेस में बनाएँ।
:::

### ऐड-ऑन के कॉन्फ़िगरेशन मान

इन्हें EKS कंसोल की **Optional configuration settings** में सेट करें, या ऐड-ऑन बनाते या अपडेट करते समय `--configuration-values` से। हर मान वैकल्पिक है:

- `oneuptime.url`: आपके OneUptime का पता। डिफ़ॉल्ट `https://oneuptime.com` है।
- `oneuptime.existingSecretName`: वह Secret जिसमें इंजेशन कुंजी `api-key` के अंतर्गत रखी है। डिफ़ॉल्ट `oneuptime-ingestion-key` है।
- `oneuptime.labels`: यह क्लस्टर जो कुछ भी भेजता है, उस सब के लिए प्रोजेक्ट लेबल, जैसे `{"team": "payments"}`।
- `preset`: सिर्फ़ Fargate पर चलने वाले क्लस्टर के लिए `eks-fargate`, वरना `standard`, जो डिफ़ॉल्ट है।
- `logs.enabled`, `ebpf.enabled` और `aiAgent.enabled`: पॉड लॉग, eBPF ट्रेस और [Kubernetes AI एजेंट](#kubernetes-ai-एजेंट), तीनों डिफ़ॉल्ट रूप से चालू हैं।
- `kubeStateMetrics.enabled`: kube-state-metrics, डिफ़ॉल्ट रूप से बंद।
- `cost.enabled`: [लागत ऑब्ज़र्वेबिलिटी](/docs/telemetry/kubernetes-cost), डिफ़ॉल्ट रूप से `auto`: `eks-fargate` प्रीसेट को छोड़कर चालू।
- `kubeletstats.nodesProxy`: एजेंट का ClusterRole `nodes/proxy` देता है या नहीं, जो पूरे kubelet API तक पहुँचता है और CIS 5.1.10 में विफल होता है। `auto`, यानी डिफ़ॉल्ट, इसे EKS 1.34 और 1.35 पर देता है, जिनके नोड 1.33 से पुराने kubelet चला सकते हैं। जब हर नोड पर 1.33 या उसके बाद का संस्करण चलने लगे, तो `false` सेट करें (`kubectl get nodes` हर नोड का संस्करण दिखाता है): तब पुराने kubelet वाला नोड वे नोड, पॉड, कंटेनर और वॉल्यूम मेट्रिक्स बिल्कुल नहीं भेजेगा जो उसका kubelet बताता है।

```bash
aws eks update-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent \
  --configuration-values '{"oneuptime": {"url": "https://oneuptime.example.com"}, "kubeStateMetrics": {"enabled": true}}'
```

अपडेट पूरे कॉन्फ़िगरेशन को बदल देता है: जो मान आप छोड़ देते हैं, वह अपने डिफ़ॉल्ट पर लौट जाता है। चार्ट की बाकी सेटिंग के लिए, जैसे प्रोफ़ाइलर, OneUptime AI के सुधार और नेमस्पेस फ़िल्टर, [Helm इंस्टॉल](#एजेंट-इंस्टॉल-करें) चाहिए। किसी क्लस्टर को Helm इंस्टॉल से ऐड-ऑन पर ले जाने के लिए पहले Helm रिलीज़ अनइंस्टॉल करें।

## प्रीसेट चुनें

`preset` वे डिफ़ॉल्ट चुनता है जो आपके प्लेटफ़ॉर्म पर काम करते हैं: पॉड लॉग नोड से `hostPath` के ज़रिए पढ़े जाएँ या Kubernetes API के ज़रिए, और कौन-से वर्कलोड विशेषाधिकार के साथ चल सकते हैं।

| `preset` | किसके लिए | पॉड लॉग | नोड मेट्रिक्स |
| --- | --- | --- | --- |
| `standard` (डिफ़ॉल्ट) | स्व-प्रबंधित क्लस्टर, **EKS on EC2**, **GKE Standard**, **AKS**, minikube, kind, k3s | नोड कलेक्टर `hostPath` के ज़रिए `/var/log/pods` पढ़ता है (सबसे कम ओवरहेड) | Kubelet मेट्रिक्स, और चालू करने पर cAdvisor और नोड के OS मेट्रिक्स |
| `gke-autopilot` | **GKE Autopilot** | लॉग टेलर उन्हें Kubernetes API के ज़रिए पढ़ता है (कोई `hostPath` नहीं, होस्ट तक कोई पहुँच नहीं) | Kubelet मेट्रिक्स, और चालू करने पर cAdvisor, `hostPath` के बिना |
| `eks-fargate` | **EKS Fargate** | लॉग टेलर उन्हें Kubernetes API के ज़रिए पढ़ता है (कोई `hostPath` नहीं, होस्ट तक कोई पहुँच नहीं) | कोई नहीं: Fargate कोई DaemonSet नहीं चलाता |
| `openshift` | **OpenShift**: OpenShift Container Platform, ROSA, ARO, OKD | नोड कलेक्टर `hostPath` के ज़रिए `/var/log/pods` पढ़ता है, उस सिक्योरिटी कॉन्टेक्स्ट कंस्ट्रेंट के तहत जिसे चार्ट उसके लिए बनाता है | Kubelet मेट्रिक्स, और चालू करने पर cAdvisor और नोड के OS मेट्रिक्स |
| `openshift-restricted` | **OpenShift**, जहाँ कोई एडमिन SCC नहीं जोड़ना चाहता | लॉग टेलर उन्हें Kubernetes API के ज़रिए पढ़ता है (कोई `hostPath` नहीं, होस्ट तक कोई पहुँच नहीं) | Kubelet मेट्रिक्स, और चालू करने पर cAdvisor, `hostPath` के बिना |

अगर आप निश्चित नहीं हैं, तो `standard` से शुरू करें। अगर इंस्टॉल ऐसी Pod Security त्रुटि के साथ विफल हो जिसमें `hostPath` का नाम हो, तो `preset=gke-autopilot` (या Fargate पर `eks-fargate`) के साथ फिर से इंस्टॉल करें। GKE Autopilot और EKS Fargate विशेषाधिकार वाले पॉड भी अस्वीकार करते हैं, जिनकी eBPF और प्रोफ़ाइलर को ज़रूरत है, इसलिए वे दोनों प्रीसेट दोनों को छोड़ देते हैं। OpenShift पर `openshift` का उपयोग करें, या अगर कोई एडमिन SCC नहीं जोड़ना चाहता तो `openshift-restricted` का: [OpenShift](#openshift) देखें।

## OpenShift

`--set preset=openshift` के साथ इंस्टॉल करें, जैसा ऊपर का **OpenShift** टैब करता है। OpenShift किसी पॉड को केवल ऐसे सिक्योरिटी कॉन्टेक्स्ट कंस्ट्रेंट (SCC) के तहत चलने देता है जिसका उपयोग उसका सेवा खाता कर सके, और जब तक कोई एडमिन इससे ज़्यादा अनुमति न दे, वह `restricted-v2` होता है (OpenShift 4.11 और उसके बाद): कोई `hostPath` वॉल्यूम नहीं, कोई विशेषाधिकार वाला कंटेनर नहीं, और नेमस्पेस की अपनी रेंज से एक यूज़र ID। इसलिए प्रीसेट:

- दो SCC बनाता है, जिनमें से हर एक का उपयोग केवल उसके अपने पॉड का सेवा खाता करता है:
  - एक नोड कलेक्टर के लिए: केवल-पढ़ने वाले `hostPath` माउंट, SELinux टाइप `spc_t` के साथ root के रूप में, बिना विशेषाधिकार के, सभी capabilities हटाकर;
  - एक eBPF इंस्ट्रुमेंटेशन और प्रोफ़ाइलर के लिए: विशेषाधिकार के साथ, होस्ट के PID नेमस्पेस में। केवल तब तक, जब तक इनमें से कोई एक चालू हो।
- बाकी हर पॉड की यूज़र ID OpenShift को चुनने देता है, और वे पॉड `restricted-v2` के तहत चलते हैं।
- एजेंट की टेलीमेट्री पर `oneuptime.kubernetes.distribution=openshift` लगाता है, ताकि क्लस्टर के **प्लेटफ़ॉर्म** में **OpenShift** दिखे, और अगर क्लस्टर किसी क्लाउड पर चलता है तो वह क्लाउड (`cloud.provider`, `cloud.platform`) भी जोड़ता है।

SCC बनाने के लिए cluster-admin अधिकार चाहिए। प्रीसेट के बिना रिलीज़ इंस्टॉल तो हो जाती है, लेकिन OpenShift एजेंट के नोड कलेक्टर और eBPF पॉड कभी शुरू नहीं करता, और इंस्टॉल के बाद Helm जो नोट्स छापता है वे भी यही बताते हैं।

**अगर कोई एडमिन SCC नहीं जोड़ना चाहता,** तो इसके बजाय `--set preset=openshift-restricted` के साथ इंस्टॉल करें। तब चार्ट कोई SCC नहीं बनाता और हर पॉड `gke-autopilot` की तरह `restricted-v2` के तहत चलता है। क्लस्टर फिर भी OpenShift के रूप में दिखता है। बदले में ये चीज़ें नहीं मिलतीं:

- नोड से पॉड लॉग: लॉग टेलर उन्हें Kubernetes API के ज़रिए पढ़ता है, हर कंटेनर के लिए एक लंबे समय तक चलने वाले कनेक्शन के साथ।
- नोड के OS मेट्रिक्स। नोड, पॉड और कंटेनर मेट्रिक्स बने रहते हैं: नोड कलेक्टर kubelet को नेटवर्क पर पढ़ता है।
- eBPF ट्रेस और प्रोफ़ाइलर, चाहे `ebpf.enabled` और `profiling.enabled` कुछ भी कहें। अपनी सेवाओं को ट्रेस करने के लिए उनसे OpenTelemetry SDK के साथ ट्रेस भेजें।
- ऑडिट लॉग, जो नोड से पढ़े जाते हैं।

इन्हें वापस पाने के लिए, अपग्रेड पर cluster-admin के रूप में `--set preset=openshift` के साथ `openshift` पर जाएँ।

**OneUptime में आप क्या देखते हैं।** एजेंट OpenShift के अपने ऑब्जेक्ट भी केवल-पढ़ने वाली पहुँच से पढ़ता है और उन्हें क्लस्टर के पेजों पर दिखाता है:

- क्लस्टर का **अवलोकन** एक **OpenShift** कार्ड से शुरू होता है: वह कौन-सा संस्करण चलाता है, कोई अपडेट चल रहा है या विफल हो रहा है, और उसके कितने क्लस्टर ऑपरेटर स्वस्थ हैं, साथ में बाकी हर ऑपरेटर क्या रिपोर्ट करता है। कोई अनुपलब्ध ऑपरेटर क्लस्टर को **अस्वस्थ** बना देता है, और गिरावट वाला ऑपरेटर या विफल होता अपडेट उसे **प्रदर्शन में गिरावट** की स्थिति में ले जाता है।
- **नेटवर्क** के अंतर्गत **रूट** और **सेवाएं**: हर Route कहाँ जवाब देता है, वह TLS को कैसे टर्मिनेट करता है, किन सेवाओं को और किस हिस्से में ट्रैफ़िक भेजता है, और किसी राउटर ने उसे क्यों अस्वीकार किया। किसी Route की TLS कुंजी कभी क्लस्टर से बाहर नहीं जाती: एजेंट Route भेजने से पहले उसे बदल देता है।
- **वर्कलोड** के अंतर्गत **DeploymentConfigs** Deployments की तरह दिखते हैं: उनके रोलआउट, उनके पॉड का CPU और मेमोरी, और उनके चलाए ReplicationControllers और पॉड के इवेंट।

**ऑपरेटर और अपडेट पर अलर्ट।** किसी OpenShift क्लस्टर का **सुझाव** पेज **Cluster Operator Unavailable**, **Cluster Operator Degraded** और **Cluster Update Failing** पेश करता है। हर एक उन स्नैपशॉट पर एक लॉग मॉनिटर है जो एजेंट हर `resourceSpecs.interval` पर भेजता है। यह तब अलर्ट करता है जब दो स्नैपशॉट ऐसा बताएँ, इसलिए अपडेट के दौरान एक पल के लिए बदलने वाला ऑपरेटर कुछ भी ट्रिगर नहीं करता, और यह तब हल होता है जब कोई स्नैपशॉट बताए कि समस्या खत्म हो गई है, कभी इसलिए नहीं कि एजेंट ने भेजना बंद कर दिया।

**OpenShift के अपने अलर्ट।** OpenShift के साथ Prometheus और Alertmanager आते हैं, जिनमें उसके ऑपरेटर, etcd और नोड के लिए अलर्ट होते हैं। हर अलर्ट के लिए OneUptime में एक घटना खोलने के लिए, वेब कंसोल में **Administration → Cluster Settings → Configuration → Alertmanager** के अंतर्गत OneUptime के लिए एक वेबहुक रिसीवर जोड़ें, जैसा [Prometheus Alertmanager](/docs/integrations/prometheus-alertmanager) में बताया गया है।

**आपके कोड से ट्रेस।** eBPF इंस्ट्रुमेंटेशन बिना कोड बदले HTTP, gRPC और SQL को ट्रेस करता है। OpenTelemetry SDK से, या Red Hat build of OpenTelemetry से ट्रेस भेजने के लिए, उनके OTLP एक्सपोर्टर को OneUptime की ओर पॉइंट करें, जैसा [OpenTelemetry](/docs/telemetry/open-telemetry) में बताया गया है।

## क्या इकट्ठा होता है

| श्रेणी | डेटा |
| --- | --- |
| नोड मेट्रिक्स | CPU, मेमोरी, फ़ाइल सिस्टम और नेटवर्क का उपयोग |
| पॉड मेट्रिक्स | CPU, मेमोरी, नेटवर्क और रीस्टार्ट |
| कंटेनर मेट्रिक्स | हर कंटेनर का CPU और मेमोरी |
| क्लस्टर मेट्रिक्स | नोड की स्थितियाँ, आवंटन योग्य संसाधन, पॉड की संख्या |
| Kubernetes इवेंट | हर नेमस्पेस और हर तरह के ऑब्जेक्ट का हर इवेंट, Warning और Normal दोनों: देखें [Kubernetes इवेंट](#kubernetes-इवेंट) |
| पॉड लॉग | हर कंटेनर का stdout और stderr (मानक क्लस्टर पर `hostPath` के ज़रिए, Autopilot और Fargate पर Kubernetes API के ज़रिए) |
| OpenShift ऑब्जेक्ट (OpenShift प्रीसेट) | ClusterOperators, ClusterVersion, Routes, DeploymentConfigs और Services: देखें [OpenShift](#openshift) |
| RBAC, सेवा खाते और NetworkPolicies | Roles, ClusterRoles और उनकी बाइंडिंग, ServiceAccounts और NetworkPolicies, केवल-पढ़ने वाली पहुँच से, हर बदलाव होते ही और सभी को फिर से हर `resourceSpecs.watchResyncInterval` पर, क्लस्टर की हार्डनिंग स्कोर करने के लिए: देखें [क्लस्टर हार्डनिंग](#क्लस्टर-हार्डनिंग)। कोई Secret कभी नहीं पढ़ा जाता |
| एप्लिकेशन ट्रेस (eBPF, डिफ़ॉल्ट रूप से बंद) | हर पॉड से HTTP, gRPC, SQL और Redis स्पैन, बिना SDK या कोड बदलाव के |
| HTTP RED मेट्रिक्स (eBPF) | `http.server.request.duration`, और हर सेवा के अनुरोध और प्रतिक्रिया बॉडी के आकार |
| सेवा ग्राफ़ (eBPF) | कॉल करने वाले से कॉल पाने वाले तक अनुरोध दर, लेटेंसी और त्रुटि वाले किनारे, जो सेवा मैप बनाते हैं |
| नेटवर्क फ़्लो मेट्रिक्स (eBPF) | पॉड से पॉड तक TCP और UDP बाइट और पैकेट काउंटर, Kubernetes मेटाडेटा के साथ |
| TCP आँकड़े (eBPF) | नोड स्तर पर राउंड-ट्रिप समय, विफल कनेक्शन और रीट्रांसमिट काउंटर |
| वर्कलोड लागत (डिफ़ॉल्ट रूप से बंद) | हर नेमस्पेस, वर्कलोड और पॉड का खर्च, निष्क्रिय क्षमता और दक्षता के साथ, अलर्ट करने लायक मेट्रिक्स के रूप में भी, और नोड और वॉल्यूम की प्रति घंटा लागत: [Kubernetes लागत ऑब्ज़र्वेबिलिटी](/docs/telemetry/kubernetes-cost) देखें |

## Kubernetes इवेंट

एजेंट क्लस्टर का हर Kubernetes इवेंट OneUptime को भेजता है: हर नेमस्पेस से, `kube-system` और `aks-istio-system` जैसे सिस्टम नेमस्पेस समेत, हर तरह के ऑब्जेक्ट के बारे में, पॉड की तरह नोड और ऑटोस्केलर भी, Warning और Normal दोनों। एजेंट की कोई सेटिंग इन्हें फ़िल्टर नहीं करती। Kubernetes किसी इवेंट को लगभग एक घंटे रखता है; OneUptime उसे लॉग के रूप में तब तक रखता है जब तक आपका [डेटा रिटेंशन](/docs/telemetry/data-retention) लॉग रखता है।

### चेतावनी इवेंट ढूँढें

- क्लस्टर का **इवेंट** पेज, **टेलीमेट्री** के अंतर्गत, हर इवेंट सबसे नया पहले दिखाता है, और चेतावनियां होने पर उन्हीं पर खुलता है: किसी नोड पर `OOMKilling`, किसी पॉड पर `BackOff`, किसी HPA पर `FailedGetResourceMetric`। इसे नेमस्पेस, प्रकार या कारण से सीमित करें, और क्लस्टर जितने समय इवेंट रखता है उससे पीछे देखने के लिए समय सीमा चुनें।
- हर नोड, पॉड, वर्कलोड, ऑटोस्केलर, वॉल्यूम और नेमस्पेस पेज पर एक **इवेंट** टैब है, जिसके नाम में चेतावनियों की संख्या दिखती है। किसी वर्कलोड के टैब में उसके पॉड के इवेंट भी होते हैं, जहाँ क्रैश लूप और विफल माउंट की रिपोर्ट होती है।
- क्लस्टर का **अवलोकन** नवीनतम चेतावनियां **हाल की चेतावनियां** में दिखाता है, हर कारण और ऑब्जेक्ट की एक पंक्ति।

### एक इवेंट क्या दिखाता है

| कॉलम | यह क्या दिखाता है |
| --- | --- |
| इवेंट | कारण, Warning या Normal, संदेश, और इसे किसने रिपोर्ट किया: किसी नोड पर `kernel-monitor`, `kubelet`, `horizontal-pod-autoscaler` |
| ऑब्जेक्ट | यह किसके बारे में है, OneUptime में उसके पेज के लिंक के साथ, और उसके नाम के पास वह नेमस्पेस जिसमें इवेंट है; किसी नोड के इवेंट `default` में होते हैं, जैसे `kubectl get events` उन्हें दिखाता है |
| गणना | यह कितनी बार हुआ: दोहराव नई पंक्ति जोड़ने के बजाय गिनती बढ़ाता है |
| आख़िरी बार देखा गया | यह आख़िरी बार कब हुआ; पहली बार कब हुआ, यह देखने के लिए पॉइंटर ऊपर ले जाएँ |

1024 पिक्सेल से संकरी स्क्रीन पर **इवेंट** कॉलम **गणना** और **आख़िरी बार देखा गया** भी दिखाता है, जिनके वहाँ अपने कॉलम नहीं होते।

### इवेंट खोजें और उन पर अलर्ट पाएँ

हर इवेंट एक लॉग भी है। चेतावनी **चेतावनी** गंभीरता के साथ सहेजी जाती है, और इवेंट जो कहता है वह उसके एट्रिब्यूट में होता है:

| एट्रिब्यूट | उदाहरण |
| --- | --- |
| `k8s.event.type` | `Warning` |
| `k8s.event.reason` | `OOMKilling` |
| `k8s.event.message` | `Memory cgroup out of memory: Killed process 318623 (MainThread)` |
| `k8s.event.count` | `2` |
| `k8s.event.reporting_controller` | `kernel-monitor` |
| `k8s.object.kind` | `Node` |
| `k8s.object.name` | `aks-userpool-11935137-vmss00000o` |
| `k8s.namespace.name` | `default` |

उन्हें **लॉग** में खोजें, या जो नहीं चाहिए उन्हें ड्रॉप फ़िल्टर से हटाएँ। कोई इवेंट होने पर सूचना पाने के लिए, क्लस्टर के **सुझाव** पेज पर **Warning Events** चालू करें, या उसके **इवेंट** पेज के नीचे **चेतावनी अलर्ट चालू करें** चुनें: यह क्लस्टर की चेतावनियों पर एक [लॉग मॉनिटर](/docs/monitor/logs-monitor) है, जो हर ऑब्जेक्ट और कारण के लिए एक अलर्ट बनाता है, और उसके बारे में नई चेतावनी के बिना 5 मिनट बीतने पर उसे हल कर देता है। केवल कुछ कारणों की सूचना पाने के लिए, उसके फ़िल्टर में `k8s.event.reason` जोड़ें।

## क्लस्टर हार्डनिंग

क्लस्टर का **अनुपालन** पेज, **सुरक्षा** के अंतर्गत, अपने **क्लस्टर हार्डनिंग** सेक्शन में खुद क्लस्टर को चार फ्रेमवर्क के आधार पर स्कोर करता है। यह वही पढ़ता है जो एजेंट पहले से भेजता है: क्लस्टर के पॉड, उसके नेमस्पेस और, CIS Benchmark और NSA/CISA गाइड के लिए, उसका RBAC, उसके सेवा खाते और NetworkPolicies। kube-bench चालू होने पर यह वह भी स्कोर करता है जिसका जवाब सिर्फ़ नोड दे सकते हैं: देखें [नोड और कंट्रोल प्लेन के नियंत्रण](#नोड-और-कंट्रोल-प्लेन-के-नियंत्रण)। जैसे ही एजेंट क्लस्टर के पॉड रिपोर्ट करता है, क्लस्टर के मेनू में यह पेज दिखने लगता है, चाहे क्लस्टर कोई डेटाबेस चलाता हो या नहीं।

| फ्रेमवर्क | यह क्या स्कोर करता है |
| --- | --- |
| **पॉड सुरक्षा मानक: Baseline** | क्लस्टर पर चल रहा हर वर्कलोड, क्लस्टर के Kubernetes संस्करण की Baseline नीति के आधार पर: विशेषाधिकार वाले कंटेनर, होस्ट के नेमस्पेस, पोर्ट और पाथ, जोड़ी गई capabilities, और हर वह दूसरा फ़ील्ड जिसका नीति नाम लेती है, हर पॉड के स्पेसिफ़िकेशन से पढ़कर |
| **पॉड सुरक्षा मानक: Restricted** | वही वर्कलोड, Restricted नीति के आधार पर: Baseline के नियंत्रण, और साथ में केवल वे वॉल्यूम प्रकार जिनकी यह अनुमति देती है, root के अलावा किसी दूसरे उपयोगकर्ता के रूप में चलना, विशेषाधिकार बढ़ाने पर रोक, एक seccomp प्रोफ़ाइल और सभी capabilities हटाना |
| **CIS Kubernetes Benchmark v2.0** | सेक्शन 5 के वे 27 नियंत्रण जिनका जवाब Kubernetes API दे सकता है: cluster-admin, Secrets, `nodes/proxy` और इसके नियंत्रणों में बताए गए दूसरे अधिकार देने वाली बाइंडिंग, वाइल्डकार्ड वाली भूमिकाएँ, डिफ़ॉल्ट सेवा खाते, हर नेमस्पेस में Pod Security Admission या कोई नीति इंजन, NetworkPolicies, और हर पॉड क्या चलाता है। kube-bench चालू होने पर, नोड और कंट्रोल प्लेन के वे नियंत्रण भी जिन्हें वह नोड पर जाँचता है |
| **NSA/CISA Kubernetes Hardening Guide v1.2** | गाइड की वे सिफ़ारिशें जिन्हें OneUptime पढ़ सकता है: root के रूप में न चलने वाले कंटेनर, अपरिवर्तनीय फ़ाइल सिस्टम, कोई विशेषाधिकार वाला कंटेनर या होस्ट नेमस्पेस नहीं और हर कंटेनर पर संसाधन सीमाएँ, हर पॉड के स्पेसिफ़िकेशन से पढ़कर; पॉड चलाने वाले हर नेमस्पेस में दोनों दिशाओं के लिए डिफ़ॉल्ट रूप से सब कुछ रोकने वाली NetworkPolicy; RBAC में न्यूनतम विशेषाधिकार; और, kube-bench चालू होने पर, कंट्रोल प्लेन और kubelet की TLS, प्रमाणीकरण, प्राधिकरण और ऑडिट सेटिंग |

हर फ्रेमवर्क की टाइल उसका स्कोर दिखाती है, और यह भी कि उसने कितने वर्कलोड का मूल्यांकन किया और कितने उसमें विफल हैं। उसके नियंत्रणों में विफल नियंत्रण सबसे पहले आते हैं: हर नियंत्रण बताता है कि उसे क्या गलत मिला और उसे कैसे ठीक करें, और उन वर्कलोड, भूमिकाओं, बाइंडिंग, सेवा खातों या नेमस्पेस की सूची देता है जो उसमें विफल होते हैं, हर एक अपने पेज से लिंक किया हुआ, कंटेनर या वॉल्यूम और फ़ील्ड तक, जैसे `securityContext.privileged`। जहाँ डेटा सुरक्षा क्लस्टर पर चल रहे डेटाबेस को स्कोर करती है, वे नीचे, **इस क्लस्टर के डेटाबेस** के अंतर्गत, बने रहते हैं।

पॉड सुरक्षा मानक क्लस्टर के अपने Kubernetes संस्करण के लिए स्कोर किए जाते हैं: उसके सबसे नए kubelet का संस्करण, OneUptime को ज्ञात सबसे नए संस्करण तक। जिस नियंत्रण को किसी बाद के संस्करण ने जोड़ा, वह उसी संस्करण से गिना जाता है, और पेज बताता है कि उसने किस संस्करण के आधार पर स्कोर किया।

kube-bench के बिना, बेंचमार्क के बाकी 104 नियंत्रण नोड की फ़ाइलें और kubelet या कंट्रोल प्लेन के फ़्लैग जाँचते हैं, या किसी व्यक्ति की समीक्षा माँगते हैं। कोई API उनका जवाब नहीं देता, इसलिए वे **यहाँ स्कोर नहीं किए जाते** के अंतर्गत, कारण के अनुसार समूहों में, सूचीबद्ध होते हैं, और कभी पास या विफल नहीं होते। प्रबंधित कंट्रोल प्लेन पर, जैसे EKS, GKE या AKS, पेज बताता है कि वे प्रदाता के बेंचमार्क के हैं।

NSA/CISA गाइड की वे सिफ़ारिशें जिनका जवाब OneUptime जो कुछ भी पढ़ता है उससे नहीं मिल सकता, जैसे इमेज में कमज़ोरियों की स्कैनिंग या Secrets को स्टोरेज में एन्क्रिप्ट करना, उसी तरह उसके अपने **यहाँ स्कोर नहीं किए जाते** के अंतर्गत सूचीबद्ध होती हैं, हर एक के साथ गाइड में उसका सेक्शन। जिस नियंत्रण का स्रोत क्लस्टर ने नहीं भेजा, जैसे kube-bench चलने से पहले kubelet की कोई सेटिंग, उसका *मूल्यांकन नहीं होता* और वह न पास गिना जाता है, न विफल।

### नोड और कंट्रोल प्लेन के नियंत्रण

बेंचमार्क के नोड और कंट्रोल प्लेन नियंत्रण, यानी API सर्वर, कंट्रोलर मैनेजर, शेड्यूलर, etcd और kubelet के फ़्लैग और उनकी फ़ाइलों की अनुमतियाँ, सिर्फ़ नोड पर ही पढ़े जा सकते हैं। `compliance.nodeBenchmark.enabled` के साथ, एजेंट वहाँ हर छह घंटे पर [kube-bench](https://github.com/aquasecurity/kube-bench) चलाता है, और पेज उसकी हर जाँच को CIS Benchmark के एक नियंत्रण के रूप में स्कोर करता है, जो उसमें विफल होने वाले हर नोड को सूचीबद्ध करता है, हर नियंत्रण की तरह स्विच और **स्वीकार करें** के साथ। यह डिफ़ॉल्ट रूप से बंद रहता है, क्योंकि इसके लिए यह सब चाहिए:

- हर रन का पॉड नोड के प्रोसेस नेमस्पेस (`hostPID`) में root के रूप में चलता है, जिसकी kube-bench को कंपोनेंट की कमांड लाइन पढ़ने के लिए ज़रूरत होती है। यह विशेषाधिकार वाला नहीं है: यह `DAC_OVERRIDE` को छोड़कर हर Linux capability हटा देता है, विशेषाधिकार बढ़ाने पर रोक लगाता है और केवल-पढ़ने वाले रूट फ़ाइल सिस्टम पर चलता है।
- यह नोड की Kubernetes डायरेक्टरी केवल-पढ़ने के लिए माउंट करता है: `/etc/kubernetes`, जिसमें कंट्रोल प्लेन नोड पर क्लस्टर की CA कुंजी और `admin.conf` होते हैं, और `/var/lib/kubelet`, जिसमें उस नोड के हर पॉड के वॉल्यूम होते हैं, Secrets भी।
- इसकी इमेज Aqua Security की है, OneUptime की नहीं। इसे `compliance.nodeBenchmark.image.digest` से डाइजेस्ट पर पिन करें, और `compliance.nodeBenchmark.image.repository` से मिरर करें।
- इसका सेवा खाता कोई टोकन माउंट नहीं करता और किसी भूमिका से बँधा नहीं है, और एक NetworkPolicy इसके पॉड को नेटवर्क से दूर रखती है। यह हर जाँच का नंबर और नतीजा अपने कंटेनर के टर्मिनेशन संदेश के रूप में लिखता है, जिसे एजेंट के रिसोर्स स्नैपशॉट पहले से भेजते हैं।

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set compliance.nodeBenchmark.enabled=true
```

शेड्यूल के अगले समय का इंतज़ार किए बिना इसे अभी चलाने के लिए:

```bash
kubectl create job --from=cronjob/kubernetes-agent-kube-bench-workers kube-bench-now -n oneuptime-agent
```

kube-bench क्लस्टर के प्लेटफ़ॉर्म का बेंचमार्क चलाता है, जो उसके Kubernetes संस्करण से चुना जाता है: EKS पर CIS Amazon EKS Benchmark, GKE पर CIS GKE Benchmark और बाकी जगह सामान्य बेंचमार्क। AKS पर `--set compliance.nodeBenchmark.benchmark=aks-1.8` जोड़ें; जहाँ किसी प्रबंधित क्लस्टर ने सामान्य बेंचमार्क चलाया, वहाँ पेज बताता है कि कौन-सा सेट करना है। प्रबंधित कंट्रोल प्लेन पर kube-bench वर्कर नोड को स्कोर करता है, और कंट्रोल प्लेन के नियंत्रण प्रदाता के ही रहते हैं, क्योंकि कोई पॉड उन्हें पढ़ नहीं सकता। GKE Autopilot, EKS Fargate और OpenShift पर इसे छोड़ दिया जाता है। चार्ट का README हर मान बताता है, और यह भी कि हर प्लेटफ़ॉर्म का बेंचमार्क क्या अज्ञात छोड़ता है।

**kube-bench द्वारा पढ़े गए नोड** उन नोड की सूची देता है जिन पर वह पिछली बार चला, साथ में वह बेंचमार्क जो उसने चलाया, कब चलाया, और कोई रन क्यों पूरा नहीं हो सका। जिन जाँचों को उसका बेंचमार्क मैन्युअल चिह्नित करता है, वे किसी व्यक्ति की समीक्षा के लिए नंबर के अनुसार **यहाँ स्कोर नहीं किए जाते** के अंतर्गत सूचीबद्ध होती हैं।

### एक निष्कर्ष स्वीकार करें

किसी विफल निष्कर्ष पर **स्वीकार करें** कारण पूछता है, फिर उस ऑब्जेक्ट को उस नियंत्रण में, या फ्रेमवर्क के हर नियंत्रण में, पास गिनता है, जब तक स्वीकृति समाप्त न हो जाए या आप **रद्द करें** से उसे रद्द न कर दें। हर नियंत्रण अपने स्वीकृत निष्कर्ष अलग से सूचीबद्ध करता है, और **स्वीकृत निष्कर्ष** हर एक को सूचीबद्ध करता है, साथ में यह कि उसे किसने, कब और क्यों स्वीकार किया।

जहाँ विफल वर्कलोड एजेंट का अपना हो, यानी उसका नोड कलेक्टर, eBPF इंस्ट्रुमेंटेशन, प्रोफ़ाइलर या kube-bench, वहाँ निष्कर्ष यह बताता है, साथ में यह भी कि नियंत्रण जिस चीज़ पर विफल होता है उसकी एजेंट को ज़रूरत क्यों है, और कौन-सा मान उसे हटाता है। **इस कारण के साथ स्वीकार करें** डायलॉग को वही कारण भरकर खोलता है, फ्रेमवर्क के हर नियंत्रण के लिए।

### किसी फ्रेमवर्क, नियंत्रण या नेमस्पेस को बंद करें

जो किसी क्लस्टर पर लागू नहीं होता, उसे बंद करें। हर स्विच उसी क्लस्टर का अपना होता है और कारण पूछता है, और पेज सहेजकर रखता है कि उसे किसने, कब और क्यों बंद किया:

- किसी फ्रेमवर्क का **यहाँ लागू** स्विच क्लस्टर को उससे बाहर रखता है। फ्रेमवर्क **बंद** के अंतर्गत सिमट जाता है, उसे फिर से चालू करने वाले अपने स्विच के साथ।
- किसी नियंत्रण का स्विच उस नियंत्रण को क्लस्टर के स्कोर से बाहर रखता है।
- किसी नेमस्पेस का स्विच, हर फ्रेमवर्क के अंतर्गत, उस नेमस्पेस की हर चीज़ को उस फ्रेमवर्क से बाहर रखता है, जैसे Pod Security Admission किसी नेमस्पेस को छूट देता है।

### किसी फ्रेमवर्क को निर्यात करें

**CSV निर्यात करें** और **JSON निर्यात करें** किसी फ्रेमवर्क की रिपोर्ट डाउनलोड करते हैं: हर नियंत्रण, वह पास होता है या नहीं, क्या उसमें विफल होता है और उसे कैसे ठीक करें, क्या स्कोर नहीं किया जाता और क्यों, और वह Kubernetes संस्करण जिसके आधार पर उसे स्कोर किया गया। CIS Benchmark के JSON में वे नोड भी होते हैं जिन्हें kube-bench ने पढ़ा।

### एजेंट इसके लिए क्या पढ़ता है

`resourceSpecs.compliance` (डिफ़ॉल्ट रूप से चालू) Roles, ClusterRoles और उनकी बाइंडिंग, ServiceAccounts और NetworkPolicies पढ़ता है, उन पर केवल `get`, `list` और `watch` के साथ, इससे ज़्यादा कुछ नहीं। एजेंट उन पर नज़र रखता है, इसलिए हर बदलाव होते ही OneUptime तक पहुँचता है, और वह हर `resourceSpecs.watchResyncInterval` पर उन सभी को फिर से पढ़ता है; `resourceSpecs.watch=false` होने पर वह उन्हें इसके बजाय हर `resourceSpecs.interval` पर पढ़ता है। कोई Secret कभी नहीं पढ़ा जाता: ServiceAccount अपने टोकन वाले Secrets का सिर्फ़ नाम बताता है, और OneUptime वे नाम भी हटा देता है। इसके बंद होने पर (`--set resourceSpecs.compliance=false`), बेंचमार्क के RBAC, सेवा खाते और NetworkPolicy नियंत्रणों का *मूल्यांकन नहीं होता*, और पॉड सुरक्षा मानक फिर भी पॉड के आधार पर स्कोर किए जाते हैं।

### एजेंट की अपनी अनुमतियाँ

एजेंट हर kubelet को उन सबरिसोर्स के ज़रिए पढ़ता है जिनके रूप में kubelet अपने पाथ अधिकृत करता है: उसके आँकड़ों के लिए `nodes/stats`, cAdvisor के लिए `nodes/metrics`, और किसी नोड की पॉड सूची के लिए `nodes/pods`, जिसकी अनुमति kubelet Kubernetes 1.33 से देता है। `nodes/proxy` पूरे kubelet API तक पहुँचता है, और CIS 5.1.10 उसे देने वाली बाइंडिंग को विफल मानता है, इसलिए एजेंट उसे सिर्फ़ वहीं देता है जहाँ उससे सीमित कोई भी विकल्प काम नहीं करता:

| मान | एजेंट `nodes/proxy` कब देता है |
| --- | --- |
| `kubeletstats.nodesProxy` | `auto` (डिफ़ॉल्ट) इसे तब तक देता है जब तक क्लस्टर 1.36 से पुराना Kubernetes चलाता है, जिसके kubelet 1.33 से पुराने हो सकते हैं और किसी नोड के पॉड सिर्फ़ `nodes/proxy` से सूचीबद्ध करते हैं। जब हर नोड पर 1.33 या उसके बाद का संस्करण चलने लगे, तो `false` सेट करें, या `KubeletFineGrainedAuthz` बंद वाले kubelet के लिए `true` |
| `cost.prometheus.nodesProxy` | `auto` (डिफ़ॉल्ट) इसे सिर्फ़ `eks-fargate` प्रीसेट पर देता है, जहाँ कोई पॉड किसी नोड के kubelet तक नहीं पहुँचता और एजेंट का लागत वाला Prometheus API सर्वर के ज़रिए cAdvisor पढ़ता है। बाकी हर जगह यह हर नोड के kubelet को पोर्ट 10250 पर पढ़ता है |

जहाँ एजेंट की अपनी बाइंडिंग 5.1.10 में विफल होती है, वहाँ पेज बताता है कि यह बाइंडिंग एजेंट की अपनी है, वह `nodes/proxy` क्यों देती है, और कौन-सा मान इसे हटाता है।

Amazon EKS ऐड-ऑन पर, जो Helm का `--set` नहीं लेता, पेज इसकी जगह ऐड-ऑन का कॉन्फ़िगरेशन मान बताता है: `{"kubeletstats": {"nodesProxy": false}}`, जब हर नोड पर 1.33 या उसके बाद का संस्करण चलने लगे। ऐड-ऑन में `cost.prometheus.nodesProxy` नहीं है: `eks-fargate` प्रीसेट और चालू लागत के साथ, सिर्फ़ `{"cost": {"enabled": false}}` ही `nodes/proxy` हटाता है।

## कॉन्फ़िगरेशन विकल्प

नीचे का हर विकल्प एक Helm मान है। इसे इंस्टॉल के समय सेट करें, या इंस्टॉल किए गए एजेंट पर `helm upgrade ... --reset-then-reuse-values --set <value>` से।

### इंजेशन कुंजी को Secret में रखें

`--set oneuptime.ingestionKey` (या पुराना `--set oneuptime.apiKey`) कुंजी को रिलीज़ के मानों में रखता है, जिन्हें Helm हर रिविज़न के साथ सहेजता है। कुंजी को उनसे बाहर रखने के लिए उसे एजेंट के नेमस्पेस में किसी Secret में, `api-key` के अंतर्गत, रखें, और इसके बजाय उस Secret का नाम दें:

```bash
kubectl create secret generic oneuptime-ingestion-key \
  --namespace oneuptime-agent \
  --from-literal=api-key="YOUR_ONEUPTIME_API_KEY"
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set oneuptime.ingestionKey="" \
  --set oneuptime.existingSecretName=oneuptime-ingestion-key
```

इसके बाद एजेंट का हर वर्कलोड कुंजी उसी Secret से पढ़ता है, और चार्ट अपना कोई Secret नहीं बनाता। `oneuptime.ingestionKey` (या पुराना `oneuptime.apiKey`) या `oneuptime.existingSecretName` सेट करें, दोनों नहीं: चार्ट दोनों को एक साथ अस्वीकार करता है। Secret किसी भी ऐसी चीज़ से आ सकता है जो Secret लिखती हो, जैसे External Secrets Operator।

### नेमस्पेस फ़िल्टरिंग

`namespaceFilters.rules` नेमस्पेस पैटर्न को चार दायरों पर, हर एक पर अलग से, लागू करता है:

| दायरा | यह कहाँ फ़िल्टर करता है | यह किस पर असर डालता है |
| --- | --- | --- |
| `podLogs` | hostPath filelog रिसीवर पर या API लॉग टेलर पर | सिर्फ़ पॉड stdout और stderr; Kubernetes इवेंट और ऑडिट लॉग पर असर नहीं |
| `ebpfDiscovery` | OBI की प्रक्रिया खोज पर | मेल खाने वाले वर्कलोड के eBPF ट्रेस और eBPF मेट्रिक्स दोनों |
| `metrics` | कलेक्टर में, Kubernetes मेटाडेटा जुड़ने के बाद | नेमस्पेस वाली मेट्रिक सीरीज़; बिना नेमस्पेस वाली नोड और क्लस्टर सीरीज़ रखी जाती हैं |
| `traces` | कलेक्टर में, Kubernetes मेटाडेटा जुड़ने के बाद | eBPF स्पैन और एप्लिकेशन के OTLP पर भेजे स्पैन, दोनों |

पैटर्न पूरे नेमस्पेस नाम से मेल खाता है और `*` (`team-*`) का उपयोग कर सकता है। अगर किसी दायरे में कोई `include` नियम है, तो उस दायरे के लिए सिर्फ़ मेल खाने वाले नेमस्पेस रखे जाते हैं, और `exclude` नियम हमेशा जीतते हैं। डिफ़ॉल्ट नियम `kube-system` को सिर्फ़ `podLogs` और `ebpfDiscovery` से बाहर रखता है।

पॉड लॉग और eBPF खोज को कुछ नेमस्पेस तक सीमित रखने के लिए:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set-json 'namespaceFilters.rules=[{"action":"include","namespaces":["default","production","staging"],"scopes":["podLogs","ebpfDiscovery"]}]'
```

किसी शोर वाले नेमस्पेस के लॉग रोकने और उसके eBPF ट्रेस, सेवा मैप और मेट्रिक्स रखने के लिए, बहिष्करण को `podLogs` तक सीमित करें:

```bash
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["kube-system"],"scopes":["podLogs","ebpfDiscovery"]},{"action":"exclude","namespaces":["noisy-*"],"scopes":["podLogs"]}]'
```

`podLogs` और `ebpfDiscovery` नियम स्रोत पर फ़िल्टर करते हैं: बाहर रखी गई लॉग फ़ाइलें कभी खोली नहीं जातीं, और बाहर रखे गए वर्कलोड कभी इंस्ट्रुमेंट नहीं होते। `metrics` और `traces` नियम बाद में, कलेक्टर में, डेटा से नेमस्पेस जुड़ने के बाद काम करते हैं।

#### नेमस्पेस के आधार पर मेट्रिक्स और ट्रेस फ़िल्टर करना

नेमस्पेस वाले मेट्रिक्स या स्पैन भी फ़िल्टर करने के लिए ये दायरे किसी नियम में जोड़ें:

```bash
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["kube-system","noisy-*"],"scopes":["podLogs","ebpfDiscovery","metrics","traces"]}]'
```

> [!NOTE]
> नोड और क्लस्टर स्तर के मेट्रिक्स हमेशा रखे जाते हैं। नेमस्पेस किसी पॉड का होता है, नोड का नहीं, इसलिए नोड CPU, नोड मेमोरी और फ़ाइल सिस्टम उपयोग जैसी सीरीज़ के पास मेल खाने को कुछ नहीं होता और वे कभी नहीं हटतीं: `metrics` दायरे वाला नियम प्रति-पॉड सीरीज़ घटाता है, खराब होते नोड को छिपाए बिना।

Kubernetes इवेंट एजेंट पर नेमस्पेस के आधार पर फ़िल्टर नहीं होते: एजेंट सभी भेजता है, सिस्टम नेमस्पेस वाले भी। कुछ हटाने के लिए OneUptime में **लॉग → सेटिंग्स → ड्रॉप फ़िल्टर** का उपयोग करें, जो किसी इवेंट के `k8s.namespace.name` से मेल कर सकते हैं।

### किसी पॉड के लॉग छोड़ना

जो पॉड अपने लॉग ख़ुद OTLP से भेजता है, वह उन्हें stdout पर भी लिखता है, इसलिए एजेंट हर लाइन दूसरी बार भेजता: उसके ट्रेस ID के बिना, स्ट्रीम से अंदाज़ा लगाई गई गंभीरता के साथ, और वर्कलोड के नाम से। ऐसे वर्कलोड के पॉड टेम्पलेट पर एनोटेशन लगाएँ, तो एजेंट दोनों लॉग मोड में उसके stdout और stderr को नहीं छूता:

```yaml
spec:
  template:
    metadata:
      annotations:
        oneuptime.com/pod-logs: "false"
```

नोड कलेक्टर पॉड के रिकॉर्ड नोड से निकलने से पहले ही हटा देता है, और लॉग टेलर उसके लिए कोई स्ट्रीम नहीं खोलता। सिर्फ़ मान `"false"` गिना जाता है। पॉड के eBPF ट्रेस, उसके मेट्रिक्स और उसके बारे में Kubernetes इवेंट पर असर नहीं पड़ता।

OneUptime का Helm चार्ट अपने पॉड पर यही एनोटेशन तब लगाता है जब `openTelemetryExporter` उनके लॉग भेजता है; एजेंट की कॉपी रखने के लिए `openTelemetryExporter.skipAgentPodLogs` को `false` पर सेट करें। जो आउटपुट पॉड का अपना लॉगर कभी नहीं देखता, जैसे किसी रनटाइम का क्रैश संदेश, वह तब सिर्फ़ `kubectl logs` में रहता है; एजेंट फिर भी रीस्टार्ट और उसका कारण बताता है।

### लॉग गंभीरता द्वारा फ़िल्टरिंग

`filters.logs.minSeverity` किसी गंभीरता से नीचे के पॉड लॉग रिकॉर्ड एजेंट पर ही, कुछ भी भेजे जाने से पहले, हटा देता है:

```bash
  --set filters.logs.minSeverity=WARN
```

यह `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` और `FATAL` स्वीकार करता है। `WARN` WARN, ERROR और FATAL रखता है और INFO, DEBUG और TRACE हटाता है; डिफ़ॉल्ट (`""`) सब कुछ रखता है। यह दोनों लॉग मोड में लागू होता है (`daemonset` मोड में कलेक्टर के ज़रिए, `api` मोड में लॉग टेलर के भीतर), इसलिए कोई प्रीसेट इसे चुपचाप बंद नहीं करता।

कंटेनर रनटाइम कोई गंभीरता दर्ज नहीं करते, इसलिए एजेंट वह स्तर पढ़ता है जो हर लाइन बताती है: स्तर का कोई शब्द (`[ERROR]`, `WARN:`, `"level":"info"`, …), klog लाइन का पहला अक्षर (`I`, `W`, `E`, `F`), PostgreSQL का `LOG:` या pino का `"level":30`। किसी एक्सेप्शन का ट्रेसबैक या panic ERROR गिना जाता है। जो लाइन कोई स्तर नहीं बताती उसका क्या होता है, यह लॉग मोड पर निर्भर है, क्योंकि दोनों मोड अलग-अलग बातें जानते हैं:

| मोड | बिना स्तर वाली लाइन | क्यों |
| --- | --- | --- |
| `daemonset` | `stdout` INFO गिनी जाती है (WARN सीमा से हटाई जाती है); `stderr` की लाइन को कोई गंभीरता नहीं मिलती, वह अनिर्दिष्ट दिखती है और रखी जाती है | कंटेनर रनटाइम दर्ज करता है कि हर लाइन किस स्ट्रीम से आई। stdout किसी प्रोग्राम का सामान्य आउटपुट है, पर प्रोग्राम हर स्तर के अपने डायग्नॉस्टिक stderr पर लिखते हैं, इसलिए stderr की कोई लाइन अपने स्तर के बारे में कुछ नहीं बताती। |
| `api` | हमेशा रखी जाती है | Kubernetes `pods/log` API stdout और stderr को हर लाइन के किसी चिह्न के बिना एक स्ट्रीम में मिला देता है, इसलिए अनुमान लगाने के बजाय एजेंट लाइन रखता है। |

इसलिए `api` मोड जानबूझकर `daemonset` मोड से कम हटाता है: वह stderr की ऐसी लाइन को, जो कोई स्तर नहीं बताती, जैसे `npm ERR!`, सामान्य आउटपुट से अलग नहीं कर सकता, और उसे चुपचाप हटाना ठीक वही गलती है जिससे सीमा को आपको बचाना चाहिए। हाइब्रिड मोड (`logs.windowsPods.enabled`) में नोड OS के अनुसार दोनों पंक्तियाँ लागू होती हैं: Linux पॉड `daemonset` का पालन करते हैं, Windows पॉड `api` का।

दोनों मोड में कई लाइनों वाले इवेंट फ़िल्टरिंग से पहले फिर से जोड़े जाते हैं, इसलिए Java स्टैक ट्रेस का फ़ैसला उसकी पहली लाइन से होता है और वह पूरा रखा या हटाया जाता है।

> [!IMPORTANT]
> Kubernetes इवेंट और संसाधन स्पेसिफ़िकेशन इससे कभी फ़िल्टर नहीं होते। वे Kubernetes API से अपनी किसी गंभीरता के बिना आते हैं, इसलिए कोई सीमा पूरी फ़ीड हटा देती, जिसमें `FailedScheduling`, `BackOff` और `OOMKilling` चेतावनियाँ भी होतीं जो आपको सबसे ज़्यादा चाहिए। वे कम और कीमती हैं, इसलिए एजेंट उन्हें हमेशा भेजता है; उन्हें कम करने के लिए OneUptime में **लॉग → सेटिंग्स → ड्रॉप फ़िल्टर** का उपयोग करें।

### अपना खुद का लॉग फ़ॉर्मेट पढ़ना

एजेंट उन फ़ॉर्मेट के स्तर पढ़ता है जिनमें ज़्यादातर प्रोग्राम लॉग लिखते हैं। जिस फ़ॉर्मेट को वह नहीं पढ़ता, जैसे आपके संगठन में बना कोई फ़ॉर्मेट, उसके लिए `logs.extraOperators` से अपने खुद के कलेक्टर operators जोड़ें। ये `daemonset` मोड में हर पॉड लॉग लाइन पर चलते हैं: एजेंट द्वारा लाइन को फिर से जोड़ने और उसका पॉड और स्ट्रीम पढ़ने के बाद, और लाइन का स्तर पढ़ने से पहले।

किसी लाइन का स्तर सेट करने के लिए उसे `attributes.severity_text` में ऐसे शब्द के रूप में लिखें जिसे एजेंट पढ़ता है, जैसे `ERROR`, `warn`, `critical` या कोई klog अक्षर। एजेंट इसे स्तर पढ़ने के अपने किसी भी तरीके से पहले पढ़ता है, और इसे वैसे ही सहेजता है जैसे OneUptime उस शब्द को बाकी हर जगह सहेजता है। फिर लाइन को `severity-router` को सौंपें, जो एजेंट का पहला चरण है, या उसे अपने अगले operator तक आगे जाने दें।

`<<E>> payment failed` और `SEV1 checkout is down` जैसी लाइनों के लिए:

```yaml
logs:
  extraOperators:
    # The letter is the level: D I W E F, which the agent reads.
    - type: regex_parser
      id: inhouse-level
      if: 'body matches "^<<[DIWEF]>> "'
      regex: '^<<(?P<severity_text>[DIWEF])>> '
    # SEV1 and SEV2 are words the agent does not read: name the level.
    - type: router
      id: sev-route
      routes:
        - output: sev-fatal
          expr: 'body matches "^SEV1 "'
        - output: sev-error
          expr: 'body matches "^SEV2 "'
      default: severity-router
    - type: add
      id: sev-fatal
      field: attributes.severity_text
      value: FATAL
      output: severity-router
    - type: add
      id: sev-error
      field: attributes.severity_text
      value: ERROR
      output: severity-router
```

जब आप इंस्टॉल या अपग्रेड करते हैं, तब चार्ट operators को जाँचता है। कलेक्टर जिस मान को अस्वीकार कर देता, वह बार-बार फिर से शुरू होने वाला DaemonSet छोड़ने के बजाय `helm install` को उस operator का नाम बताने वाले संदेश के साथ विफल कर देता है: ऐसा टाइप जो `image.tag` वाले कलेक्टर में नहीं है, टाइप की कोई ज़रूरी सेटिंग, कोई फ़ील्ड, पहले से ली गई कोई ID, ऐसा `output` जो किसी भी operator की ओर इशारा नहीं करता, कोई रेगुलर एक्सप्रेशन, या किसी एक्सप्रेशन में कोई स्ट्रिंग। एक्सप्रेशन की स्ट्रिंग में रेगुलर एक्सप्रेशन का बैकस्लैश दो बार लिखा जाता है, जैसे `"^\\d+ "` में, या रेगुलर एक्सप्रेशन बैकटिक के बीच किसी रॉ स्ट्रिंग में रखा जाता है। एक्सप्रेशन का बाकी हिस्सा कलेक्टर शुरू होते समय कंपाइल करता है।

चार्ट तीन तरह के ऐसे operators भी अस्वीकार करता है जिन्हें कलेक्टर चला लेता, और कारण बताता है:

- ऐसा operator जो लाइन की गंभीरता खुद सेट करता है, जैसे `severity_parser`, `syslog_parser` या किसी पार्सर का `severity` ब्लॉक। एजेंट आपके operators के बाद हर लाइन का स्तर पढ़ता है और उसे ओवरराइट कर देता, इसलिए इसके बजाय स्तर को `attributes.severity_text` में लिखें।
- बिना `default` वाला राउटर, या बिना `output` वाला रूट। जो लाइनें वह किसी operator को नहीं सौंपता, वे हटा दी जाती हैं।
- `container` पार्सर। एजेंट कंटेनर रनटाइम का फ़ॉर्मेट पहले ही पढ़ चुका होता है, इसलिए आपके operators प्रोग्राम की अपनी लाइन देखते हैं।

`logs.extraOperators` के लिए `daemonset` मोड चाहिए। `api` मोड का लॉग टेलर कोई कलेक्टर operators नहीं चलाता, इसलिए चार्ट वहाँ यह सेटिंग अस्वीकार करता है, और हाइब्रिड इंस्टॉल (`logs.windowsPods.enabled`) के Windows पॉड को यह नहीं मिलती।

### नाम के आधार पर मेट्रिक्स शामिल करना या बाहर रखना

`filters.metrics` तय करता है कि कौन-से मेट्रिक्स क्लस्टर छोड़ें, हर रिसीवर के लिए।

कुछ शोर वाले मेट्रिक्स हटाएँ (एक डिनायलिस्ट, जो आम तौर पर आप चाहते हैं):

```bash
  --set-json 'filters.metrics.exclude=["k8s.pod.network.errors","k8s.node.network.errors"]'
```

सिर्फ़ एक तय सेट भेजें (एक अलाउलिस्ट: बाकी सब हटाया जाता है):

```bash
  --set-json 'filters.metrics.include=["k8s.pod.cpu.utilization","k8s.pod.memory.usage"]'
```

सटीक नाम के बजाय पैटर्न से मिलाएँ:

```bash
  --set filters.metrics.matchType=regexp \
  --set-json 'filters.metrics.exclude=["^container_network_"]'
```

| कुंजी | अर्थ |
| --- | --- |
| `filters.metrics.exclude` | हटाए जाने वाले मेट्रिक नाम। `include` के बाद लागू होता है, इसलिए बहिष्करण हमेशा जीतता है। |
| `filters.metrics.include` | खाली न होने पर सिर्फ़ यही मेट्रिक्स भेजे जाते हैं। |
| `filters.metrics.matchType` | `strict` (सटीक नाम, डिफ़ॉल्ट) या `regexp` (RE2, बिना एंकर)। |

- `regexp` बिना एंकर है: `system.cpu` `system.cpu.time` से भी मेल खाता है। जब आपका मतलब ठीक एक मेट्रिक से हो, तो उसे एंकर करें (`^system\.cpu$`)।
- RE2 में लुकअहेड नहीं है, इसलिए `^(?!container_)` कंपाइल नहीं होता। "इसके अलावा सब कुछ" को नकारात्मक पैटर्न से नहीं, `include` से कहें।
- `include` एक साथ हर रिसीवर पर लागू होता है। जो अलाउलिस्ट किसी मेट्रिक को भूल जाती है, वह उस पर बने मॉनिटर चुपचाप हटा देती है, इसलिए जब तक आपको बंद सेट न चाहिए, `exclude` को प्राथमिकता दें।
- सूचियों के लिए `--set-json` (या वैल्यूज़ फ़ाइल) का उपयोग करें: साधारण `--set` सूची में जोड़ने के बजाय उसे बदल देता है।

> [!WARNING]
> किसी पैटर्न को रोल आउट करने से पहले परखें। कलेक्टर शुरू होते समय पैटर्न कंपाइल करता है, इसलिए अमान्य पैटर्न चुपचाप गलत व्यवहार नहीं करता: कलेक्टर शुरू होने से मना कर देता है और बार-बार क्रैश होता है, और अपने मेट्रिक्स के साथ उस कलेक्टर के लॉग भी बंद कर देता है। Helm RE2 कंपाइल नहीं कर सकता, इसलिए `helm upgrade` खराब पैटर्न बिना शिकायत स्वीकार कर लेता है।

### ट्रेस सैंपलिंग

ऊपर के फ़िल्टर टेलीमेट्री की एक श्रेणी हटाते हैं: एक नेमस्पेस, एक गंभीरता, एक मेट्रिक नाम। सैंपलिंग हर श्रेणी रखती है और इसके बजाय आबादी को पतला करती है। रखे जाने वाले ट्रेस का हिस्सा `sampling.traces.percentage` में सेट करें:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set sampling.traces.percentage=10
```

यह दस में से एक ट्रेस रखता है और बाकी नौ को एजेंट पर ही, आपके क्लस्टर से निकलने से पहले, हटा देता है।

- **आपको पूरे ट्रेस मिलते हैं, टुकड़े नहीं।** फ़ैसला ट्रेस ID का हैश है, हर स्पैन के लिए सिक्का उछालना नहीं, इसलिए किसी ट्रेस के सभी स्पैन एक साथ रखे या हटाए जाते हैं, और बचे हुए ट्रेस शुरू से अंत तक पढ़े जा सकते हैं।
- **आपके मेट्रिक-आधारित मॉनिटर नहीं बदलते।** OBI eBPF RED मेट्रिक्स (अनुरोध दर, त्रुटि दर, अवधि) हर अनुरोध से गिनता है, और वे मेट्रिक्स पाइपलाइन से गुज़रते हैं, जिसमें सैंपलर नहीं है। 10% पर आपको ट्रेस का दसवाँ हिस्सा और सटीक दर, त्रुटियाँ और लेटेंसी मिलती है।
- **आपके स्पैन-आधारित मॉनिटर बदलते हैं।** OneUptime जो कुछ खुद स्पैन से गिनता है, वह दर के अनुपात में घट जाता है: नीचे की चेतावनी देखें।

| कुंजी | अर्थ |
| --- | --- |
| `sampling.traces.percentage` | रखे जाने वाले ट्रेस का प्रतिशत, 0 से 100। डिफ़ॉल्ट `100` (सब रखें)। |
| `sampling.traces.hashSeed` | ट्रेस-ID हैश का सीड। डिफ़ॉल्ट `22`। |

- `0` कोई भी ट्रेस नहीं रखता। यह एक दर है, बंद करने का स्विच नहीं: यह हर ट्रेस हटाता है जबकि eBPF DaemonSet चलता रहता है और आपकी लागत बढ़ाता रहता है। कोई ट्रेस न चाहिए तो `ebpf.enabled=false` का उपयोग करें; ट्रेस न चाहिए पर RED मेट्रिक्स और सेवा मैप चाहिए, तो eBPF चालू रखें और जानबूझकर `0` सेट करें।
- यह सिर्फ़ तब लागू होता है जब `ebpf.enabled` चालू हो: वरना कोई ट्रेस पाइपलाइन नहीं होती, और मान कुछ नहीं करता।
- यह सिर्फ़ ट्रेस सैंपल करता है। जानबूझकर कोई `sampling.logs` या `sampling.metrics` नहीं है: नीचे की टिप्पणी देखें।
- भिन्नों के लिए `--set-json` चाहिए, और उनकी एक न्यूनतम सीमा है। `--set sampling.traces.percentage=0.5` विफल होता है, क्योंकि Helm `0.5` को स्ट्रिंग पढ़ता है: `--set-json 'sampling.traces.percentage=0.5'` या वैल्यूज़ फ़ाइल का उपयोग करें। लगभग `0.0061` से नीचे दर शून्य तक गोल हो जाती है और बिना किसी त्रुटि के ठीक `0` की तरह व्यवहार करती है; `0.01` (दस हज़ार में एक) सबसे छोटा मान है जो वही करता है जो वह कहता है।
- कई क्लस्टर डिफ़ॉल्ट रूप से काम करते हैं। दो एजेंट एक ही ट्रेस तभी रखते हैं जब वे `hashSeed` और `percentage` दोनों पर सहमत हों, और दोनों के डिफ़ॉल्ट हर जगह एक जैसे हैं, इसलिए दो क्लस्टर से गुज़रने वाला ट्रेस पूरा बचता है। `hashSeed` सिर्फ़ दो सैंपलिंग स्तरों को स्वतंत्र बनाने के लिए बदलें: एक ही सीड के साथ कम दर ज़्यादा दर के ट्रेस का एक उपसमुच्चय रखती है।
- पॉड लॉग कभी सैंपल नहीं होते, इसलिए `ebpf.logToTraceCorrelation: true` के साथ हर लॉग रिकॉर्ड में अब भी ट्रेस ID होती है, जबकि उन ट्रेस का सिर्फ़ रखा गया हिस्सा मौजूद होता है। तब लगभग (100 − `percentage`)% लॉग रिकॉर्ड ऐसे ट्रेस से जुड़ते हैं जो मौजूद नहीं है; किसी ट्रेस से उसके लॉग तक जाना प्रभावित नहीं होता।

> [!WARNING]
> इसे सेट करते समय अपने स्पैन-आधारित मॉनिटर फिर से ट्यून करें। सैंपलिंग OneUptime तक पहुँचने वाले स्पैन घटाती है, इसलिए उन्हें गिनने वाली हर चीज़ कम गिनती है: `Span Count` पर **ट्रेस** मॉनिटर और `Exception Count` पर **अपवाद** मॉनिटर कल की मात्रा का लगभग `percentage`% देखते हैं। बिना सैंपल वाले ट्रैफ़िक पर ट्यून की गई सीमा चुपचाप पार होना बंद हो जाती है: मॉनिटर कोई त्रुटि नहीं देता, बस चुप हो जाता है। उन सीमाओं को उसी गुणक से भाग दें; दर पूरे क्लस्टर पर लागू है, इसलिए किसी सेवा को छूट नहीं दी जा सकती। त्रुटि समूहन रैखिक से भी बदतर होता है: आम अपवाद अब भी दिखता है, पर किसी दुर्लभ एक-बार के अपवाद के दसवें हिस्से जितनी बार दिखने के बजाय गायब हो जाने की संभावना ज़्यादा है।

> [!NOTE]
> लॉग या मेट्रिक सैंपलिंग क्यों नहीं है: कलेक्टर का सैंपलर मेट्रिक्स बिल्कुल सैंपल नहीं कर सकता। वह लॉग सैंपल कर सकता है, पर अपनी यादृच्छिकता ट्रेस ID से लेता है, जो पॉड लॉग में नहीं होती, इसलिए हर लॉग रिकॉर्ड एक ही तरह हैश होता, और लॉग दर सीड के आधार पर या तो सब कुछ रखती या सब कुछ हटा देती। आपके लॉग चुपचाप हटाने वाली सेटिंग देने के बजाय चार्ट कोई सेटिंग नहीं देता। लॉग को [लॉग गंभीरता द्वारा फ़िल्टरिंग](#लॉग-गंभीरता-द्वारा-फ़िल्टरिंग) और [नेमस्पेस फ़िल्टरिंग](#नेमस्पेस-फ़िल्टरिंग) से कम करें, जो सटीक हैं कि वे क्या हटाते हैं।

### लॉग संग्रह बंद करें

अगर आपको पॉड लॉग नहीं चाहिए:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set logs.enabled=false
```

आपके मेट्रिक्स पर असर नहीं पड़ता: नोड कलेक्टर उनके लिए चलता रहता है, और सिर्फ़ पॉड लॉग पढ़ना बंद करता है। लॉग-आधारित अलर्ट बंद हो जाते हैं, और कुछ नहीं।

### कोई खास लॉग संग्रह मोड लागू करें

`logs.mode` प्रीसेट की पसंद को ओवरराइड करता है, और हमेशा उस पर हावी रहता है:

- `logs.mode=daemonset`: hostPath DaemonSet (सबसे कम ओवरहेड; `hostPath` चाहिए)।
- `logs.mode=api`: Kubernetes API लॉग टेलर Deployment (किसी भी क्लस्टर पर काम करता है)।
- `logs.mode=disabled`: कोई पॉड लॉग नहीं।

मोड सिर्फ़ यह तय करता है कि पॉड लॉग कहाँ से आएँ: नोड मेट्रिक्स दोनों ही तरह इकट्ठा होते हैं, इसलिए `api` और `disabled` आपके kubelet, cAdvisor और होस्ट मेट्रिक्स रखते हैं। अपवाद प्लेटफ़ॉर्म है: EKS Fargate DaemonSet शेड्यूल ही नहीं कर सकता, इसलिए उसमें कोई नोड कलेक्टर नहीं होता और कोई नोड, पॉड या कंटेनर मेट्रिक्स नहीं। GKE Autopilot नोड कलेक्टर चलाता है पर `hostPath` रोकता है, इसलिए वह kubelet मेट्रिक्स इकट्ठा करता है, पर वे `hostmetrics` मेट्रिक्स (डिस्क I/O, inode, NIC त्रुटियाँ) नहीं जो होस्ट के `/proc` और `/sys` पढ़ते हैं।

Windows नोड पूल वाले क्लस्टर पर `daemonset` मोड सिर्फ़ Linux नोड को कवर करता है, क्योंकि हर एजेंट इमेज सिर्फ़ Linux के लिए है। सिर्फ़ Windows नोड के पॉड के लिए API लॉग टेलर को इसके बगल में चलाने के लिए `--set logs.windowsPods.enabled=true` जोड़ें: Linux पॉड नोड-लोकल फ़ाइल टेलिंग रखते हैं, और दोनों कभी एक ही लाइन दो बार नहीं भेजते। टेलर `oneuptime/agent` इमेज से चलता है, जो इस प्रतिबंध का पालन करती है, और चार्ट उन वैल्यू को अस्वीकार करता है जो अब भी उसकी जगह ली गई `kubernetes-log-tailer` इमेज का नाम लेती हैं।

### कंट्रोल प्लेन निगरानी चालू करें

क्लस्टर का **कंट्रोल प्लेन** पेज etcd, API सर्वर, शेड्यूलर और कंट्रोलर मैनेजर के चार्ट दिखाता है। `controlPlane.enabled` चालू करें, और एजेंट API सर्वर को वहाँ पढ़ता है जहाँ वह किसी भी क्लस्टर के भीतर जवाब देता है, `https://kubernetes.default.svc:443/metrics`, अपने सेवा खाते के टोकन के साथ:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set "controlPlane.apiServer.endpoints={https://kubernetes.default.svc:443/metrics}"
```

यह पता `controlPlane.apiServer.endpoints` के लिए चार्ट का डिफ़ॉल्ट है; इसे साथ में सेट करने से वह रिलीज़ भी बदल जाती है जिसने किसी पुराने चार्ट का `localhost` डिफ़ॉल्ट रखा था।

etcd, शेड्यूलर और कंट्रोलर मैनेजर कंट्रोल-प्लेन नोड पर चलते हैं, और स्क्रैप एजेंट के पॉड में चलता है, जिसका कोई होस्ट नेटवर्क नहीं है: वहाँ `localhost` वही पॉड है। इसलिए `controlPlane.etcd.endpoints`, `controlPlane.scheduler.endpoints` और `controlPlane.controllerManager.endpoints` तब तक खाली रहते हैं जब तक आप हर नोड का पता न डालें, और बिना एंडपॉइंट वाले घटक को स्क्रैप नहीं किया जाता:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set "controlPlane.scheduler.endpoints={https://10.0.0.10:10259/metrics}" \
  --set "controlPlane.controllerManager.endpoints={https://10.0.0.10:10257/metrics}" \
  --set "controlPlane.etcd.endpoints={http://10.0.0.10:2381/metrics}"
```

हर एंडपॉइंट को सेवा खाते के टोकन के साथ HTTPS पर स्क्रैप किया जाता है, जब तक वह `http://` से शुरू न हो; तब उसे साधारण HTTP पर स्क्रैप किया जाता है। किसी घटक के सभी एंडपॉइंट एक ही स्कीम रखते हैं। जहाँ कोई घटक अपने एंडपॉइंट पर नहीं पहुँचा जा सकता, वहाँ उसका स्क्रैप हर अंतराल पर विफल होता है: कलेक्टर एक स्क्रैप त्रुटि लॉग करता है और लक्ष्य को डाउन बताता है, और कुछ नहीं बदलता।

- **शेड्यूलर** (`10259`) और **कंट्रोलर मैनेजर** (`10257`) HTTPS परोसते हैं और टोकन स्वीकार करते हैं, पर kubeadm उन्हें कंट्रोल-प्लेन नोड पर `127.0.0.1` से बाँधता है: उन्हें ऐसा `--bind-address` चाहिए जिस तक एजेंट का पॉड पहुँच सके।
- **etcd** अपने मेट्रिक्स `2381` पर साधारण HTTP में देता है (kubeadm का `--listen-metrics-urls`, जो नोड का पता जोड़ने तक `127.0.0.1` से बँधा रहता है), जैसा ऊपर है। इसका क्लाइंट पोर्ट, `2379`, HTTPS परोसता है और क्लाइंट प्रमाणपत्र माँगता है: एक प्रमाणपत्र एजेंट के नेमस्पेस में किसी Secret में `ca.crt`, `tls.crt` और `tls.key` कुंजियों के तहत रखें, और उस Secret का नाम `controlPlane.etcd.clientCertSecret` में दें। kubeadm के कंट्रोल-प्लेन नोड पर स्वास्थ्य-जाँच क्लाइंट का प्रमाणपत्र काम करता है:

```bash
kubectl -n oneuptime-agent create secret generic etcd-client-cert \
  --from-file=ca.crt=/etc/kubernetes/pki/etcd/ca.crt \
  --from-file=tls.crt=/etc/kubernetes/pki/etcd/healthcheck-client.crt \
  --from-file=tls.key=/etc/kubernetes/pki/etcd/healthcheck-client.key
```

**OpenShift पर,** शेड्यूलर और कंट्रोलर मैनेजर के लिए `--set controlPlane.enabled=true` काफ़ी है, दोनों OpenShift प्रीसेट पर। OpenShift हर एक की कई प्रतिकृतियाँ एक Service के पीछे चलाता है, इसलिए एजेंट Service के EndpointSlices में हर प्रतिकृति ढूँढता है और उसे अपने सर्विस अकाउंट के टोकन के साथ अलग से स्क्रैप करता है। `controlPlane.scheduler.endpoints` और `controlPlane.controllerManager.endpoints` सेट करने पर वे अब भी प्राथमिकता पाते हैं। etcd क्लाइंट प्रमाणपत्र माँगता है, इसलिए वह तब तक स्क्रैप नहीं होता जब तक `controlPlane.etcd.clientCertSecret` ऐसे Secret का नाम न दे जिसमें वह हो। OpenShift की मॉनिटरिंग के पास एक है: उसे cluster-admin के रूप में ऐसे Secret में कॉपी करें जिसमें वे तीन कुंजियाँ हों जिन्हें चार्ट पढ़ता है:

```bash
oc extract secret/etcd-metric-client --namespace openshift-etcd-operator --to=etcd-cert --confirm
oc extract configmap/etcd-metric-serving-ca --namespace openshift-etcd-operator --to=etcd-cert --confirm
oc create secret generic etcd-client-cert \
  --namespace oneuptime-agent \
  --from-file=ca.crt=etcd-cert/ca-bundle.crt \
  --from-file=tls.crt=etcd-cert/tls.crt \
  --from-file=tls.key=etcd-cert/tls.key
rm -r etcd-cert
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set controlPlane.etcd.clientCertSecret=etcd-client-cert
```

यह कॉपी OpenShift द्वारा उस प्रमाणपत्र के रोटेशन का पालन नहीं करती, इसलिए जब etcd के मेट्रिक्स रुक जाएँ तो ये कमांड फिर से चलाएँ। होस्टेड कंट्रोल प्लेन (ROSA with HCP, HyperShift) इन घटकों को क्लस्टर के बाहर चलाता है: एजेंट उनमें से कोई नहीं ढूँढ पाता, और वहाँ वे टैब खाली रहते हैं।

प्रबंधित Kubernetes सेवाएँ (EKS, GKE, AKS) etcd, शेड्यूलर या कंट्रोलर मैनेजर उजागर नहीं करतीं, इसलिए वहाँ वे टैब खाली रहते हैं। जब तक किसी टैब के मेट्रिक्स न आएँ, **कंट्रोल प्लेन** पेज उसके चार्ट की जगह दिखाता है कि क्या सेट करना है, कॉपी करने के लिए कमांड के साथ।

### CoreDNS मेट्रिक्स चालू करें

**कंट्रोल प्लेन** पेज का **CoreDNS** टैब DNS क्वेरी, लेटेंसी, कैश और फ़ॉरवर्डिंग के चार्ट दिखाता है। इन्हें इकट्ठा करना डिफ़ॉल्ट रूप से बंद है:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set coreDns.enabled=true
```

एजेंट `kube-system` में `k8s-app=kube-dns` लेबल वाले पॉड का पोर्ट `9153` स्क्रैप करता है, जो kubeadm क्लस्टर, EKS और AKS पर CoreDNS चलने का तरीका है। अगर आपका कहीं और चलता है, तो `coreDns.namespace`, `coreDns.service` (`k8s-app` लेबल) और `coreDns.port` भी सेट करें। GKE CoreDNS के बजाय kube-dns (dnsmasq) या Cloud DNS चलाता है, इसलिए वहाँ टैब खाली रहता है।

### सर्विस मेश मेट्रिक्स चालू करें

क्लस्टर का **सर्विस मेश** पेज Istio और Linkerd के चार्ट दिखाता है। एजेंट एक मेश स्क्रैप करता है, वह जिसका नाम `serviceMesh.provider` देता है (`istio` या `linkerd`):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set serviceMesh.enabled=true \
  --set serviceMesh.provider=istio
```

Istio के लिए यह हर `istio-proxy` साइडकार (पोर्ट `15090`) के Envoy आँकड़े पढ़ता है; Linkerd के लिए, हर `linkerd-proxy` का एडमिन पोर्ट। किसी भी मेश का कंट्रोल प्लेन स्क्रैप नहीं होता: istiod (**Pilot** कार्ड) और Linkerd के identity, destination और proxy-injector घटक (**कंट्रोल प्लेन** कार्ड) अपने मेट्रिक्स अपने एडमिन पोर्ट पर परोसते हैं, इसलिए वे कार्ड अपने चार्ट की जगह यही बताते हैं। हर साइडकार से यह केवल वे मेट्रिक्स रखता है जिनके चार्ट वह पेज दिखाता है, और पर्सेंटाइल के लिए अनुरोध विलंब के बकेट, हर 30 सेकंड में: एक साइडकार सैकड़ों सीरीज़ देता है, और मेश के हर पॉड में एक होता है। और रखने के लिए, उनके नाम `serviceMesh.istio.metricsAllowlist` या `serviceMesh.linkerd.metricsAllowlist` में जोड़ें, या सभी रखने के लिए सूची को `[]` पर सेट करें।

### वे मेट्रिक्स जिन्हें एजेंट इकट्ठा नहीं करता

कुछ चार्ट ऐसे मेट्रिक्स दिखाते हैं जिनके लिए एजेंट के पास कोई स्क्रैप नहीं है: **कंट्रोल प्लेन** पेज पर **kube-proxy**; **सर्विस मेश** पेज पर **Cilium** (Hubble के साथ); और Istio और Linkerd टैब पर मेश के अपने कंट्रोल प्लेन (**istiod**, और Linkerd के identity, destination और proxy-injector घटक)। ये तब भरते हैं जब वे मेट्रिक्स किसी और रास्ते से OneUptime तक पहुँचते हैं, उदाहरण के लिए आपके अपने [OpenTelemetry Collector](/docs/telemetry/open-telemetry) से जो उन्हें स्क्रैप करता है, `k8s.cluster.name` रिसोर्स एट्रिब्यूट को क्लस्टर के नाम (एजेंट का `clusterName`) पर सेट करके। जो क्लस्टर kube-proxy के बिना चलते हैं, उनमें kube-proxy मेट्रिक्स होते ही नहीं।

### लागत ऑब्ज़र्वेबिलिटी चालू करें

लागत ऑब्ज़र्वेबिलिटी डिफ़ॉल्ट रूप से बंद है। इसके चालू होने पर, क्लस्टर का अवलोकन और उसका **लागत** पेज दिखाते हैं कि हर नेमस्पेस, वर्कलोड और पॉड की लागत कितनी है, निष्क्रिय क्षमता और हर request का कितना हिस्सा उपयोग होता है, इसके साथ, और लागत मेट्रिक्स को चार्ट किया जा सकता है और उन पर अलर्ट किया जा सकता है। `cost.enabled=auto` और `profile=full` भी इसे चालू करते हैं, सिवाय `gke-autopilot` और `eks-fargate` प्रीसेट के, जो हर पॉड का बिल उसके request के हिसाब से बनाते हैं। इसे एक अपग्रेड से चालू करें:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set cost.enabled=true
```

बस इतना ही एक पूरा इंस्टॉल है: चार्ट ओपन-सोर्स [OpenCost](https://opencost.io) इंजन (उसके लिए ज़रूरी छोटे Prometheus के साथ) बंडल करता है और आपके नोड और वॉल्यूम की कीमत आपके क्लाउड प्रदाता के सार्वजनिक सूची मूल्यों से, बिना किसी क्रेडेंशियल के, तय करता है। यह तीन छोटे पॉड जोड़ता है, और पहली लागत पहले बंद घंटे के बाद दिखती है। इसे बंद करने के लिए, इसी तरह `--set cost.enabled=false` सेट करें। पहले से Kubecost या OpenCost चला रहे हैं? लागत एजेंट उसे ढूँढ लेता है और बंडल किए गए इंजन के बजाय उसी को पढ़ता है; दूसरा इंजन बंडल करना बंद करने के लिए `--set cost.engine.url=auto` जोड़ें। ऑन-प्रेम क्लस्टर `cost.opencost.customPricing` से रेट कार्ड सेट कर सकते हैं। ऑन-प्रेम मूल्य निर्धारण और समस्या निवारण के साथ पूरी गाइड [Kubernetes लागत ऑब्ज़र्वेबिलिटी](/docs/telemetry/kubernetes-cost) है।

### प्रोजेक्ट लेबल से अपने-आप टैग करें

`oneuptime.label.` से शुरू होने वाला हर रिसोर्स एट्रिब्यूट एक प्रोजेक्ट लेबल बन जाता है, जो क्लस्टर से और इस एजेंट द्वारा बताई गई सेवाओं और होस्ट से जुड़ता है: `oneuptime.label.<dimension>=<value>` लेबल `<dimension>:<value>` है। इंस्टॉल के समय लेबल `--set oneuptime.labels.<key>=<value>` से दें:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="prod" \
  --set oneuptime.labels.team=payments \
  --set oneuptime.labels.env=production \
  --set oneuptime.labels.region=us-east-1
```

या उन्हें वैल्यूज़ फ़ाइल में रखें:

```yaml title="values.yaml"
oneuptime:
  url: YOUR_ONEUPTIME_URL
  apiKey: YOUR_ONEUPTIME_API_KEY
  labels:
    team: payments
    env: production
    region: us-east-1
clusterName: prod
```

लेबल केस-असंवेदी रूप से मिलाए जाते हैं, इसलिए हाथ से बनाया गया मौजूदा `Production` लेबल दोबारा उपयोग होता है, उसकी नकल नहीं बनती, और OneUptime में जोड़े गए लेबल एजेंट कभी नहीं हटाता। एक क्लस्टर ज़्यादा से ज़्यादा 100 लेबल देता है, और बाकी छोड़ दिए जाते हैं।

## eBPF के ज़रिए एप्लिकेशन ट्रेस और HTTP मेट्रिक्स (डिफ़ॉल्ट रूप से बंद)

`ebpf.enabled=true` (या `profile=full`) के साथ, चार्ट हर नोड पर [OpenTelemetry eBPF Instrumentation (OBI)](https://opentelemetry.io/docs/zero-code/obi/) के साथ एक DaemonSet चलाता है। यह कर्नेल में eBPF प्रोग्राम लोड करता है और हर समर्थित रनटाइम (Go, .NET, Java, Node.js, Python, Ruby, Rust) का HTTP और HTTPS, gRPC, SQL और Redis ट्रैफ़िक पकड़ता है, बिना SDK और बिना साइडकार के। फिर ट्रेस और अनुरोध मेट्रिक्स क्लस्टर के भीतर के कलेक्टर से होते हुए OneUptime तक जाते हैं।

इसके लिए BTF के साथ Linux कर्नेल 5.8 या उसके बाद का संस्करण चाहिए (Debian 11+, Ubuntu 20.10+, Fedora 34+, RHEL और Stream 9+ पर डिफ़ॉल्ट), और इसका DaemonSet विशेषाधिकार के साथ चलता है, क्योंकि eBPF प्रोग्राम लोड करने के लिए यही चाहिए।

### eBPF ट्रेस कैसे दिखते हैं

eBPF नेटवर्क कॉल देखता है, आपका कोड नहीं, इसलिए ट्रेस उन अनुरोधों से बनता है जिन्हें कोई सेवा संभालती है और उन कॉल से जो वह उन्हें संभालते समय करती है:

- **एक अनुरोध और उसकी कॉल एक ट्रेस बनाते हैं।** किसी सेवा में आने वाला अनुरोध रूट स्पैन है, जिसका नाम `<METHOD> <route>` है, और सेवा उसे संभालते समय जो HTTP, gRPC, SQL और Redis कॉल करती है वे उसके चाइल्ड हैं। (Node.js के लिए यह OBI के Node.js एजेंट पर निर्भर है, जिसे चार्ट `ebpf.nodejs.enabled` से चालू करता है।) समवर्ती अनुरोध एक साझा कनेक्शन पर जो कॉल भेजते हैं, जैसा Redis क्लाइंट में आम है, उन्हें हमेशा अलग नहीं किया जा सकता, इसलिए उनमें से कुछ अपने अनुरोध के ट्रेस में नहीं रखी जातीं।
- **किसी दूसरे नोड की सेवा को की गई कॉल, कॉल करने वाले के ट्रेस से जुड़ जाती है**, संदर्भ प्रसार के ज़रिए, जो डिफ़ॉल्ट रूप से चालू है और नीचे बताया गया है। इसके बंद होने पर ऐसी कॉल एक नया ट्रेस शुरू करती है, जब तक कोई OpenTelemetry SDK ट्रेस संदर्भ को आगे न ले जाए। जब दोनों सिरे एक ही नोड पर चलते हैं, तो OBI दोनों को देखता है और उन्हें खुद जोड़ देता है।
- **जिस काम को किसी अनुरोध ने शुरू नहीं किया, वह अकेला रहता है।** Redis को पोल करने वाले क्यू वर्कर या किसी cron जॉब के पास कोई अनुरोध नहीं होता जिससे उसकी कॉल जुड़ें।
- **डेटाबेस सर्वर आम तौर पर अकेले रहते हैं।** डेटाबेस वायर प्रोटोकॉल कोई ट्रेस संदर्भ नहीं ले जाते, इसलिए जब तक कॉल करने वाला उसी नोड पर न चले, OBI किसी डेटाबेस सर्वर के भीतर हर कमांड के लिए जो स्पैन दर्ज करता है, वह एक स्पैन का ट्रेस होता है।

ये अकेली डेटाबेस कॉल एक स्पैन वाले ट्रेस के रूप में आती हैं, जिनका नाम एक खाली कमांड (`set`, `evalsha`, `SELECT`) होता है, और व्यस्त क्लस्टर पर ये OBI की पकड़ का ज़्यादातर हिस्सा हो सकती हैं। डिफ़ॉल्ट रूप से एजेंट इन्हें क्लस्टर छोड़ने से पहले हटा देता है: डेटाबेस सर्वर का अपना स्पैन, जो हमेशा कॉल करने वाले के स्पैन की नकल होता है (`ebpf.dropDatabaseServerSpans=true`), और एप्लिकेशन की वह कॉल जो किसी ट्रेस से संबंधित नहीं है (`ebpf.dropUnlinkedDatabaseCalls=true`)। किसी अनुरोध के ट्रेस के भीतर एप्लिकेशन की डेटाबेस कॉल रखी जाती हैं, आपके एप्लिकेशन अपने SDK से जो स्पैन भेजते हैं उन्हें कभी छुआ नहीं जाता, और डेटाबेस मेट्रिक्स अब भी हर कमांड गिनते हैं।

एक समझौता: OneUptime डेटाबेस क्लाइंट स्पैन से डेटाबेस खोजता है, और उन्हें सेवा मैप पर बनाता है। जिस डेटाबेस से सिर्फ़ बैकग्राउंड काम बात करता है (किसी वर्कर की क्यू, किसी cron जॉब का वेयरहाउस), वह तब ट्रेस से खोजा नहीं जाता, और सेवा मैप पर एक रिमोट एंडपॉइंट के रूप में दिखता है। उसके मेट्रिक्स पर असर नहीं पड़ता। उन स्पैन को रखने के लिए `ebpf.dropUnlinkedDatabaseCalls=false` सेट करें।

डेटाबेस प्रॉक्सी या कनेक्शन पूलर, जैसे PgBouncer, ProxySQL या mongos, एक ही समय में डेटाबेस सर्वर भी है और क्लाइंट भी: OBI एप्लिकेशन द्वारा उसे भेजी गई हर कमांड के लिए एक सर्वर स्पैन दर्ज करता है, और जो कमांड वह आगे भेजता है उसके लिए, उस सर्वर स्पैन के नीचे, एक क्लाइंट स्पैन। चूँकि सर्वर स्पैन हटा दिया जाता है, इसलिए एजेंट डिफ़ॉल्ट रूप से प्रॉक्सी का हर डेटाबेस स्पैन भी हटा देता है (`ebpf.dropDatabaseProxySpans=true`), ताकि कोई ऐसा स्पैन न पहुँचे जो किसी गायब पैरेंट स्पैन की ओर इशारा करे; एप्लिकेशन की अपनी कॉल में कमांड और उसकी लेटेंसी पहले से होती है, और प्रॉक्सी के डेटाबेस मेट्रिक्स रखे जाते हैं। एजेंट प्रॉक्सी को उसके कंटेनर, सेवा या वर्कलोड के नाम से पहचानता है, `ebpf.databaseProxyNames` की सूची के आधार पर; अपने पूलर का नाम वहाँ जोड़ें। इसके बजाय प्रॉक्सी का हॉप रखने के लिए `ebpf.dropDatabaseProxySpans=false` सेट करें: तब किसी अनुरोध के ट्रेस के भीतर आपको कॉल, प्रॉक्सी और उसके पीछे का डेटाबेस दिखता है, जहाँ भी OBI कनेक्शन के प्रॉक्सी वाले हिस्से को कॉल से जोड़ता है (नोड के पार इसके लिए `ebpf.contextPropagationMode` का `tcp` या `all` होना ज़रूरी है)।

बैकग्राउंड काम की HTTP और gRPC कॉल (HTTP पर ClickHouse से क्वेरी करने वाला वर्कर, अपनी Kubernetes लीज़ नवीनीकृत करने वाला कंट्रोलर) भी एक स्पैन वाले ट्रेस के रूप में आती हैं (`PUT /apis/*/...`; OneUptime HTTP पर होने वाली ClickHouse कॉल का नाम उसकी कमांड के आधार पर रखता है, जैसे `INSERT LogItemV3`, और उसे डेटाबेस कॉल के रूप में दिखाता है)। इन्हें भी हटाने के लिए `ebpf.dropUnlinkedClientCalls=true` सेट करें, उन कॉल के साथ जिन्हें OBI उनके अनुरोध के ट्रेस में नहीं रख पाया और जो एक जैसी दिखती हैं; डेटाबेस, मैसेजिंग और GenAI कॉल (MCP सहित) यह कभी नहीं हटाता। यह डिफ़ॉल्ट रूप से बंद है क्योंकि इसमें डेटा खोता है: जब कॉल की गई सेवा उसी नोड पर चलती है, तो OBI उस सेवा द्वारा संभाले गए अनुरोध को कॉल के नीचे जोड़ता है, इसलिए कॉल उस ट्रेस की रूट होती है, और उसे हटाने से ट्रेस बिना रूट के रह जाता है। `ebpf.contextPropagation` चालू होने पर यह किसी भी नोड पर होता है, और अपनी OpenTelemetry SDK वाली सेवा के साथ भी। सेवा मैप भी इन कॉल को पढ़ता है: जिस निर्भरता को सिर्फ़ बैकग्राउंड काम कॉल करता है, वह तब सिर्फ़ OBI के सेवा ग्राफ़ मेट्रिक्स से बनती है, और जो किनारा अनुरोधों के भीतर भी दिखता है वह सिर्फ़ वही कॉल गिनता है। किसी सेवा का अवलोकन उसके स्पैन गिनता है, इसलिए जिस वर्कर या प्रोब के ज़्यादातर स्पैन ऐसी कॉल हैं, वह बहुत कम अनुरोध दिखाता है, बचे हुए स्पैन पर त्रुटि दर और p95 लेटेंसी के साथ। OBI के क्लाइंट अनुरोध मेट्रिक्स अब भी हर कॉल गिनते हैं।

हर प्रोसेस एक ऐसी सेवा के तहत रिपोर्ट होती है जिसका नाम इस क्रम में इनसे तय होता है: उसके कंटेनर में `OTEL_SERVICE_NAME`, पॉड एनोटेशन `resource.opentelemetry.io/service.name`, उसके पॉड का `app.kubernetes.io/instance` लेबल, उसका `app.kubernetes.io/name` लेबल, या उसका Deployment, StatefulSet या DaemonSet। Helm किसी रिलीज़ के हर पॉड पर, उसके सबचार्ट के पॉड सहित, `app.kubernetes.io/instance` को रिलीज़ के नाम पर सेट करता है, इसलिए एक अंब्रेला रिलीज़ के सभी घटक एक ही सेवा साझा कर सकते हैं। उन्हें इसके बजाय घटक के नाम पर रखने के लिए `ebpf.serviceNameLabels` को `["app.kubernetes.io/name", "app.kubernetes.io/instance"]` पर सेट करें; जिन सेवाओं पर यह लागू होता है, उनके नाम बदल जाते हैं।

सेल्फ़-होस्टेड OneUptime पर एजेंट से पहले सर्वर अपग्रेड करें: यह चार्ट जो eBPF ट्रेसर चलाता है (OBI v0.14), वह कॉल की गई सेवाओं के नाम और मैसेज ब्रोकर के अपने स्पैन ऐसे तरीकों से बताता है जिन्हें पुराने OneUptime सर्वर नहीं पढ़ते।

नाम ट्रैफ़िक से आते हैं। HTTP स्पैन ऐप के रूट टेम्पलेट का उपयोग करते हैं जब OBI उसे पढ़ पाता है, और वरना URL से बना एक पैटर्न जिसमें ID जैसे सेगमेंट `*` से बदले जाते हैं; उन्हें खुद नाम देने के लिए `ebpf.routes.patterns` सेट करें। OBI Go (net/http, Gorilla mux, Gin), Java (Spring, JAX-RS), Node.js (Express, Fastify, Koa, NestJS, Next.js), Python (Django, FastAPI, Flask), Ruby (Rails), .NET (ASP.NET Core attribute routes) और PHP (Symfony, Laravel, Slim) ऐप के रूट टेम्पलेट पढ़ता है। `OrderService.charge` जैसे एप्लिकेशन-स्तर के नाम सिर्फ़ कोड में होते हैं और उनके लिए OpenTelemetry SDK चाहिए।

अगर कोई ऐप पहले से OpenTelemetry SDK से ट्रेस एक्सपोर्ट करता है, तो OBI यह देखकर उसके लिए eBPF ट्रेस भेजना बंद कर देता है, ताकि वह दो बार ट्रेस न हो (`ebpf.excludeOtelInstrumentedServices=true`, OBI का डिफ़ॉल्ट)। अगर वह SDK किसी दूसरे प्रोजेक्ट को रिपोर्ट करता है और आपको इस प्रोजेक्ट में भी ऐप के eBPF ट्रेस चाहिए, तो इसे `false` पर सेट करें।

### eBPF ऑटो-इंस्ट्रुमेंटेशन चालू करें

eBPF डिफ़ॉल्ट रूप से बंद है। इसे नीचे दिए अपग्रेड से चालू करें, सिवाय तब जब:

- आप **GKE Autopilot** या **EKS Fargate** पर इंस्टॉल करते हैं: वे प्लेटफ़ॉर्म विशेषाधिकार वाले पॉड अस्वीकार करते हैं, इसलिए `preset=gke-autopilot` और `preset=eks-fargate` पहले ही आपके लिए eBPF छोड़ देते हैं, और उसके साथ प्रोफ़ाइलर भी। `preset=openshift-restricted` OpenShift पर यही करता है।
- नोड BTF बैकपोर्ट के बिना 5.8 से पुराना कर्नेल चलाते हैं।
- आप पहले से हर ऐप में OpenTelemetry SDK से ट्रेस भेजते हैं और eBPF मेट्रिक्स भी नहीं चाहते। (सिर्फ़ ट्रेस के लिए ज़रूरत नहीं: जिस ऐप को OBI अपने ट्रेस खुद एक्सपोर्ट करते देखता है, उसके लिए वह eBPF ट्रेस भेजना बंद कर देता है, जैसा ऊपर बताया।)

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set ebpf.enabled=true
```

### अलग-अलग सिग्नल परिवार चालू या बंद करें

एक को छोड़कर सभी डिफ़ॉल्ट रूप से चालू हैं। किसी को भी `--set ebpf.features.<name>=false` से बंद करें:

| `ebpf.features.*` | डिफ़ॉल्ट | यह क्या जोड़ता है |
| --- | --- | --- |
| `httpMetrics` | चालू | हर सेवा के HTTP और gRPC RED मेट्रिक्स (अनुरोध दर, लेटेंसी, त्रुटियाँ) |
| `spanMetrics` | चालू | स्पैन कॉल की संख्या और अवधि (`traces.span.metrics.*`) |
| `serviceGraph` | चालू | कॉल करने वाले से कॉल पाने वाले तक किनारे के मेट्रिक्स, जो सेवा मैप बनाते हैं |
| `networkMetrics` | चालू | पॉड से पॉड तक TCP और UDP फ़्लो काउंटर |
| `networkInterZoneMetrics` | बंद | नेटवर्क मेट्रिक्स का इंटर-ज़ोन रूप (उनकी कार्डिनैलिटी दोगुनी करता है) |
| `tcpStats` | चालू | नोड स्तर पर TCP राउंड-ट्रिप समय, विफल कनेक्शन और रीट्रांसमिट काउंटर |

सेवाओं के बीच ट्रेस संदर्भ प्रसार, जिसमें OBI एक W3C `traceparent` डालता है ताकि पॉड A से पॉड B तक जाने वाला अनुरोध कहीं भी SDK के बिना एक ट्रेस के रूप में दिखे, डिफ़ॉल्ट रूप से चालू है। इसे `--set ebpf.contextPropagation=false` से बंद करें। इसके लिए बाकी एजेंट की ज़रूरत से ज़्यादा कोई कर्नेल नहीं चाहिए, और कोई कर्नेल संस्करण इसे निष्प्रभावी नहीं बनाता।

हेडर डालने का अर्थ है पहले से चल रहे ट्रैफ़िक को फिर से लिखना: सादा HTTP अनुरोध कर्नेल में अपनी जगह पर चौड़े किए जाते हैं, जबकि TLS और रॉ TCP में Traffic Control हुक से एक TCP विकल्प जोड़ा जाता है। अगर कनेक्शन का बाइट हिसाब ठीक-ठीक सुधारा न जाए, तो स्ट्रीम तालमेल खो देती है; बताया गया लक्षण यह है कि nginx जैसे L7 प्रॉक्सी से होने वाले ट्रांसफ़र, प्रतिक्रिया के लगभग 64KB पार करते ही बॉडी के बीच में अटक जाते हैं, जबकि छोटे अनुरोध काम करते रहते हैं। इसे कर्नेल की उम्र के आधार पर खारिज न करें: कर्नेल 5.17 से नीचे OBI सीमित-स्कैन प्रोग्राम पर लौट जाता है और ट्रैफ़िक को उसी तरह फिर से लिखता है। अगर आपको यह लक्षण दिखे, या कोई सर्विस मेश या eBPF नेटवर्क प्लगइन पॉड को विफल करने लगे, तो प्रसार बंद करें: ट्रेस, RED मेट्रिक्स और सेवा मैप इस पर निर्भर नहीं हैं, और OpenTelemetry SDK यूज़रस्पेस में, बिना कर्नेल पुनर्लेखन के, `traceparent` फैलाता है। `--reuse-values` से अपग्रेड किया गया एजेंट वही मान रखता है जो उसके पास था, और पहले के चार्ट इसे बंद रखते थे: नया डिफ़ॉल्ट पाने के लिए `--reset-then-reuse-values` से अपग्रेड करें।

## Kubernetes AI एजेंट

जब इस क्लस्टर पर कोई घटना या अलर्ट उठता है, तो OneUptime AI उसकी जाँच करता है। चार्ट का **Kubernetes AI एजेंट** उसे एक टर्मिनल देता है: यह केवल-पढ़ने वाला `kubectl` वैसे ही चलाता है जैसे कोई ऑन-कॉल इंजीनियर चलाता (विफल पॉड का वर्णन करता है, उसके इवेंट पढ़ता है, क्रैश हो रहे कंटेनर के लॉग देखता है, नोड की क्षमता जाँचता है) और घटना पेज पर हर कमांड का हवाला देता है।

एजेंट **डिफ़ॉल्ट रूप से बंद** और **केवल-पढ़ने वाला** है: ऊपर का हर इंस्टॉल कमांड इसे चालू करता है (`--set aiAgent.enabled=true`), और `profile=full` भी। यह एक छोटा Deployment (`kubernetes-agent-ai-agent`, पॉड लेबल `component=ai-agent`, इमेज `oneuptime/agent`) जिसका ServiceAccount सिर्फ़ पढ़ सकता है। यह खुद को उसी `oneuptime.ingestionKey` (या पुराना `oneuptime.apiKey`) और `clusterName` से रजिस्टर करता है जिनका कलेक्टर उपयोग करता है, इसलिए डैशबोर्ड में कुछ सेट नहीं करना पड़ता: क्लस्टर का **AI एजेंट** पेज (Kubernetes → क्लस्टर → एआई → एजेंट) एक मिनट में उसे कनेक्टेड दिखाता है, और उस स्थिति के बगल के **⋯** मेनू में **कनेक्शन का परीक्षण करें** उसके ज़रिए `kubectl version` और `kubectl auth can-i --list` चलाता है। AI ने इसके साथ जो कुछ किया वह क्लस्टर के **AI लॉग** पेज (एआई → लॉग) पर है, और क्लस्टर के बारे में जानने लायक बातें — बार-बार लौटने वाली समस्याएँ और उनका कारण, उनमें से ज़्यादातर के पीछे का नोड या वर्कलोड, AI ने क्या ठीक किया — **एआई इनसाइट्स** पेज (एआई → Insights) पर हैं। एजेंट एक पिन किया गया kubectl (v1.37.4) साथ लाता है। यह Runner नहीं है और कभी Runbooks → Runners के अंतर्गत नहीं दिखता: OneUptime इसे कभी क्रेडेंशियल नहीं देता, इस पर कभी रनबुक नहीं चलाता, और यह किसी AI नियम के कमांड Runner के रूप में कभी स्वीकार नहीं होता।

AI एजेंट आने से पहले इंस्टॉल किए गए एजेंट पर, पहले अपना चार्ट इंडेक्स रीफ़्रेश करें, फिर अपग्रेड करें (सेल्फ़-होस्टेड OneUptime पर पहले OneUptime अपग्रेड करें — [एजेंट अपग्रेड करना](#एजेंट-अपग्रेड-करना) देखें):

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

अगर रिलीज़ नाम और नेमस्पेस अलग हैं, तो वही उपयोग करें जिनसे आपने एजेंट इंस्टॉल किया था (`helm list -A | grep kubernetes-agent` उन्हें दिखाता है)। `helm repo update` के बिना Helm उसी चार्ट को चुन सकता है जिससे आपने इंस्टॉल किया था, जो `aiAgent` नहीं जानता और `Additional property aiAgent is not allowed` के साथ विफल होता है। प्रकाशित चार्ट संस्करण OneUptime संस्करण का पालन करते हैं, इसलिए अगर `helm show values oneuptime/kubernetes-agent | grep aiAgent` कुछ नहीं छापता, तो आपका इंडेक्स अब भी पुराना है। AI एजेंट के बिना चार्ट चलाने के लिए `--set aiAgent.enabled=false` दें।

### AI क्या कर सकता है

OneUptime AI क्लस्टर पर क्या कर सकता है, यह चार्ट में दो मानों से सेट होता है, और क्लस्टर का AI एजेंट पेज उन्हें **AI क्या कर सकता है** के अंतर्गत दिखाता है, वहाँ उन्हें बदलने के किसी तरीके के बिना:

- `aiAgent.investigation` — `true`: क्लस्टर पर किसी घटना या अलर्ट की जाँच करते समय AI केवल-पढ़ने वाला `kubectl` चलाता है। `false`: यह फिर भी जाँच करता है, OneUptime के पास पहले से मौजूद डेटा से।
- `aiAgent.fixes` — `off`, `ask-for-approval`, `automatic` या `bypass-approval` (नीचे)। `off` को छोड़कर हर स्तर AI एजेंट को लिखने की पहुँच देता है; `off` कोई पहुँच नहीं देता, और तब एजेंट खुद हर लिखने को अस्वीकार करता है।

AI एजेंट दोनों को OneUptime को बताता है, जो उन्हें क्लस्टर पर लागू करता है और कहीं और किया गया बदलाव — AI एजेंट पेज, API या Terraform — अस्वीकार करता है। उस पेज पर **बदलें** आपके चुने विकल्प का कमांड दिखाता है। दोनों `values.yaml` में सेट नहीं हैं: जो रिलीज़ इनमें से कोई सेट नहीं करती वह एजेंट को उसके डिफ़ॉल्ट उपयोग करने देती है (जाँच चालू, सुधार बंद), और OneUptime इन्हें सिर्फ़ उस क्लस्टर पर लागू करता है जिसकी सेटिंग किसी ने उसके AI एजेंट पेज पर नहीं चुनीं — वहाँ किसी की चुनी सेटिंग जैसी हैं वैसी रहती हैं, और पेज दिखाता है कि उन्हें चार्ट में कैसे ले जाएँ।

### AI को जो मिले उसे ठीक करने दें

सुधार तब तक बंद रहते हैं जब तक आप उन्हें `aiAgent.fixes` से चालू न करें — एक अलग, वैकल्पिक चरण जो AI एजेंट को लिखने की पहुँच भी देता है। सुझाया गया रूप यह पहुँच सिर्फ़ उन नेमस्पेस में देता है जिन्हें AI ठीक कर सकता है, नोड ऑपरेशन बंद रखकर:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true \
  --set aiAgent.investigation=true \
  --set aiAgent.fixes=ask-for-approval \
  --set "aiAgent.remediation.namespaces={web,api}" \
  --set aiAgent.remediation.nodeOperations=false
```

या पूरे क्लस्टर पर:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true \
  --set aiAgent.investigation=true \
  --set aiAgent.fixes=ask-for-approval \
  --set-json 'aiAgent.remediation.namespaces=[]'
```

आप जो भी नेमस्पेस सूचीबद्ध करें वह पहले से मौजूद होना चाहिए: चार्ट हर एक में एक RoleBinding बनाता है और कभी नेमस्पेस नहीं बनाता, इसलिए कोई गायब नेमस्पेस पूरे अपग्रेड को — कलेक्टर के अपग्रेड को भी — `namespaces "api" not found` के साथ विफल कर देता है। पहले उसे बनाएँ, या सूची से हटाएँ, और किसी नेमस्पेस को हटाने से पहले उसे सूची से निकालें। अपग्रेड में फ़्लैग न देने पर सहेजी गई सूची बनी रहती है; `--set-json 'aiAgent.remediation.namespaces=[]'` (Helm 3.10+) पूरे क्लस्टर पर लौटाता है — `={}` नहीं, जिसे Helm एक खाली नाम पढ़ता है। `--set aiAgent.remediation.namespaces=null` `--reuse-values` के अंतर्गत सहेजी गई सूची रीसेट नहीं करता: Helm सहेजी गई सूची रखता है। `aiAgent.remediation.nodeOperations=false` सुधारों को नोड से दूर रखता है; AI को नोड को cordon, uncordon, drain और taint करने देने के लिए इसे `true` पर सेट करें।

`aiAgent.fixes` चुनता है कि सुधार कैसे चलें; उन्हें फिर से बंद करने के लिए `--set aiAgent.fixes=off` के साथ अपग्रेड करें, जो लिखने की पहुँच भी हटा देता है:

- **ask-for-approval** — OneUptime AI सटीक `kubectl` योजना बनाता है और एक व्यक्ति घटना पर एक क्लिक से उसे मंज़ूरी देता है;
- **automatic** — सुरक्षित बदलाव अपने-आप चलते हैं; ज़्यादा जोखिम वाला बदलाव कभी नहीं। जब किसी राउंड को सिर्फ़ ज़्यादा जोखिम वाले सुधार मिलते हैं, तो वह ठीक उन्हीं को एक-क्लिक मंज़ूरी के लिए प्रस्तावित करके खत्म होता है; जब उसने कोई सुरक्षित सुधार भी चलाया हो, तो ज़्यादा जोखिम वाला सुधार तभी प्रस्तावित होता है जब सत्यापन दिखाए कि सुरक्षित सुधार ने सिग्नल ठीक नहीं किया (फ़ॉलो-अप राउंड, जो पूछता है);
- **bypass-approval** — AI पूछता नहीं: नीति जिस बदलाव की अनुमति देती है वह अपने-आप चलता है, फ़ॉलो-अप राउंड सहित, सिवाय इसके कि कोई राउंड तब पूछता है जब प्रति घंटा सर्किट ब्रेकर ट्रिप हो, जब कोई दूसरा बिना निगरानी वाला OneUptime AI राउंड अब भी उसी क्लस्टर को बदल या सत्यापित कर रहा हो, या जब वह किसी ऐसे सुधार के बाद आए जिसका रोलबैक पूरा नहीं हुआ।

मोड चाहे जो हो, kube-system, kube-public या kube-node-lease में लिखने के लिए हमेशा एक व्यक्ति चाहिए, और इसी तरह किसी नोड के `drain`, `taint` और `patch` के लिए भी (drain हर नेमस्पेस के पॉड निकालता है, एजेंट के अपने पॉड सहित, और `NoExecute` taint भी यही करता है, चाहे उसे `kubectl taint` सेट करे या नोड का `patch`); कस्टम रिसोर्स को उसके नेमस्पेस से आँका जाता है, भले उसका नाम किसी बिल्ट-इन प्रकार जैसा हो; और AI एजेंट कभी अपने नेमस्पेस में, `aiAgent.remediation.namespaces` के बाहर, या `aiAgent.remediation.nodeOperations=false` वाले नोड पर कुछ नहीं बदलता। OneUptime यह दायरा AI एजेंट की रिपोर्ट से पढ़ता है और ऐसे सुधार को प्रस्तावित या मंज़ूर होते समय अस्वीकार करता है, सिर्फ़ एजेंट में नहीं। दोनों बिना निगरानी वाले मोड में, जब प्रति घंटा सर्किट ब्रेकर ट्रिप हो या कोई दूसरा बिना निगरानी वाला राउंड पहले से क्लस्टर पकड़े हो, तो राउंड अपनी योजना चलाने के बजाय मंज़ूरी के लिए प्रस्तावित करता है। हर मोड क्या चला सकता है और कमांड नीति क्या सीधे अस्वीकार करती है, इसके लिए [AI SRE — क्लस्टर एक्सेस](/docs/ai/ai-sre) देखें।

**लिखने की पहुँच का असल मतलब।** किसी नेमस्पेस में वर्कलोड, पॉड और CronJob पर patch/update, और Job पर create, उस नेमस्पेस में किसी भी ServiceAccount के रूप में कोई भी इमेज चलाने और उसके Secret पढ़ने के बराबर है — पॉड टेम्पलेट कोई भी इमेज, ServiceAccount और Secret वॉल्यूम बता सकता है। इसलिए चार्ट का RBAC यह सीमित करता है कि AI एजेंट *कहाँ* लिख सकता है, यह नहीं कि लिखना क्या कर सकता है: कमांड नीति पॉड-टेम्पलेट सुरक्षा पैच, पॉड स्पेसिफ़िकेशन या पूरी `containers` सूची बदलने वाले पैच, `set serviceaccount`, `create … --image`, `expose --overrides` (जो Service के बजाय कोई Job या किसी भी दूसरे प्रकार का ऑब्जेक्ट बना सकता है) और JSON न होने वाली पैच बॉडी अस्वीकार करती है। यह `set image` या किसी इमेज फ़ील्ड का पैच अस्वीकार नहीं करती: यह ज़्यादा जोखिम वाला बदलाव है — नई इमेज वर्कलोड के अपने ServiceAccount के रूप में, उसके Secret के साथ चलती है — जिसे एक व्यक्ति मंज़ूर करता है, जब तक क्लस्टर मंज़ूरी छोड़ता न हो या उसकी अलाउलिस्ट उस कमांड का नाम न लेती हो। `aiAgent.remediation.namespaces` खाली होने पर लिखने की भूमिका पूरे क्लस्टर पर बँधती है, जिसे RBAC kube-system, kube-public, kube-node-lease या एजेंट के अपने नेमस्पेस से दूर नहीं रख सकता; वहाँ नीति और AI एजेंट सीमा संभालते हैं। नेमस्पेस सूचीबद्ध करें, तो चार्ट उसे सिर्फ़ उन्हीं में बाँधता है, और कहीं और लिखना प्रस्तावित या मंज़ूर होते समय अस्वीकार होता है, और फिर AI एजेंट द्वारा भी।

### AI एजेंट के मान

`aiAgent.remediation.*` और `aiAgent.extraEnv` `values.yaml` में सेट नहीं हैं, इसलिए पुरानी `aiAccess` कुंजी के अंतर्गत सहेजा गया मान तब तक लागू रहता है जब तक आप उन्हें सेट न करें ([एजेंट अपग्रेड करना](#एजेंट-अपग्रेड-करना) देखें)। तालिका उनके लिए जो डिफ़ॉल्ट देती है, वे सिर्फ़ तब लागू होते हैं जब न `aiAgent` कुंजी सेट हो न `aiAccess` कुंजी। `aiAgent.investigation` और `aiAgent.fixes` भी सेट नहीं हैं, इसलिए किसी क्लस्टर के AI एजेंट पेज पर चुनी गई AI सेटिंग तब तक बनी रहती हैं जब तक आप इनमें से कोई सेट न करें।

| मान | डिफ़ॉल्ट | यह क्या करता है |
| --- | --- | --- |
| `aiAgent.enabled` | `false` | केवल-पढ़ने वाले RBAC (पूरे क्लस्टर पर) के साथ Kubernetes AI एजेंट चलाता है। `false` इसे हटा देता है। |
| `aiAgent.investigation` | सेट नहीं (`true`) | जाँच के दौरान OneUptime AI केवल-पढ़ने वाला `kubectl` चलाए या नहीं। क्लस्टर का AI एजेंट पेज इसे केवल-पढ़ने के रूप में दिखाता है। |
| `aiAgent.fixes` | सेट नहीं (`off`) | `off`, `ask-for-approval`, `automatic` या `bypass-approval`। `off` को छोड़कर हर स्तर नीचे के लिखने वाले वर्ब देता है। क्लस्टर का AI एजेंट पेज इसे केवल-पढ़ने के रूप में दिखाता है। |
| `aiAgent.remediation.enabled` | `false` | `aiAgent.fixes` से अप्रचलित, और सिर्फ़ तब पढ़ा जाता है जब वह सेट न हो। OneUptime AI के सुधार जिन लिखने वाले वर्ब का उपयोग करते हैं वे भी देता है: Deployments, StatefulSets, DaemonSets, ReplicaSets (और उनके scale सबरिसोर्स), Jobs, CronJobs, Pods और HPA पर patch/update; Jobs और HPA पर create; सिर्फ़ Pods और Jobs पर delete। यह कभी Secrets, `exec`, `attach`, `port-forward`, CRD या RBAC लिखने की पहुँच नहीं देता, इसलिए किसी दूसरे प्रकार का बदलाव — किसी Deployment को हटाना, किसी Service या ConfigMap को लेबल करना — मंज़ूरी के बाद भी `Forbidden` के साथ विफल होता है। |
| `aiAgent.remediation.namespaces` | `[]` | लिखने की भूमिका सिर्फ़ इन नेमस्पेस में बाँधता है, हर एक में एक RoleBinding; कहीं और लिखना प्रस्तावित या मंज़ूर होते समय, और AI एजेंट द्वारा, अस्वीकार होता है। हर एक पहले से मौजूद होना चाहिए, वरना अपग्रेड विफल होता है। खाली होने पर यह पूरे क्लस्टर पर बँधता है; `--set-json 'aiAgent.remediation.namespaces=[]'` सहेजी गई सूची रीसेट करता है (`--set aiAgent.remediation.namespaces=null` `--reuse-values` के अंतर्गत सहेजी गई सूची रीसेट नहीं करता)। एजेंट का अपना नेमस्पेस सूचीबद्ध नहीं किया जा सकता। |
| `aiAgent.remediation.nodeOperations` | `true` | `remediation.enabled` के साथ, पूरे क्लस्टर पर cordon/uncordon/taint (नोड पर patch) और drain (पॉड निष्कासन) भी देता है। सुधारों को नोड से दूर रखने के लिए `false` सेट करें: कोई नोड RBAC नहीं, नोड ऑपरेशन प्रस्तावित या मंज़ूर होते समय अस्वीकार होते हैं, और AI एजेंट उन्हें अस्वीकार करता है (`ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS=false`)। |
| `aiAgent.image.repository` | `oneuptime/agent` | एजेंट इमेज। अगर नोड Docker Hub से पुल नहीं कर सकते तो इसे अपने मिरर की ओर इंगित करें। |
| `aiAgent.image.tag` | चार्ट का `appVersion` (देव बिल्ड पर `release`) | प्रकाशित चार्ट पर डिफ़ॉल्ट रूप से चार्ट का OneUptime रिलीज़ संस्करण या देव बिल्ड पर `release` उपयोग करता है; इसे ओवरराइड करने के लिए कोई संस्करण सेट करें। |
| `aiAgent.image.pullPolicy` | `release` के लिए `Always`, पिन किए गए टैग के लिए `IfNotPresent` | उसी डिफ़ॉल्ट के लिए खाली छोड़ें, ताकि नोड पर कैश किया गया एजेंट कभी अपग्रेड के बाद न बचे। |
| `aiAgent.imagePullSecrets` | `[]` | निजी रजिस्ट्री या मिरर के लिए पुल सीक्रेट, `[{name: <secret>}]` के रूप में। |
| `aiAgent.resources` | `25m` / `32Mi` requests, `250m` / `128Mi` limits | एजेंट कमांड के बीच निष्क्रिय रहता है। |
| `aiAgent.extraEnv` | `[]` | एजेंट कंटेनर के लिए अतिरिक्त `EnvVar` ऑब्जेक्ट — जैसे इग्रेस प्रॉक्सी के पीछे `HTTPS_PROXY` / `NO_PROXY`, जिनका एजेंट पालन करता है। चार्ट जो नाम खुद सेट करता है (जैसे `ONEUPTIME_KUBECTL_ALLOW_WRITES`, `ONEUPTIME_KUBECTL_WRITE_NAMESPACES`, `ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS` या `ONEUPTIME_KUBERNETES_CLUSTER_NAME`) वे चार्ट का मान चुपचाप बदलने के बजाय रेंडर को विफल कर देते हैं। |

### अगर AI एजेंट कनेक्ट नहीं होता

अगर कुछ मिनट बाद भी AI एजेंट पेज कहता है कि एजेंट कनेक्ट नहीं है, तो उसका लॉग पढ़ें:

```bash
kubectl logs -n oneuptime-agent -l component=ai-agent --tail=100
```

- **"This OneUptime server does not have the Kubernetes AI agent API"** — चार्ट आपके OneUptime सर्वर से नया है। OneUptime अपग्रेड करें, या अपने सर्वर से मेल खाने वाला चार्ट संस्करण इंस्टॉल करें (`--version <your OneUptime version>`)। एजेंट हर 5 मिनट में फिर से कोशिश करता है।
- **खुद हट जाने वाला अस्वीकार** — पिछला एजेंट पॉड जो अब भी रिपोर्ट कर रहा है (साफ़ शटडाउन के बिना बदला गया पॉड), या क्लस्टर के भीतर का पुराना Runner जो अपग्रेड के दौरान अब भी बंद हो रहा है। एजेंट सर्वर के बताए इंतज़ार के बाद फिर से कोशिश करता है।
- **आपकी ज़रूरत वाला अस्वीकार** — खाली या बहुत लंबा `clusterName`, या ऐसा प्रोजेक्ट जो AI एजेंट की अपनी सीमा तक पहुँच गया है; लॉग बताता है कि क्या बदलना है। अगर कोई एजेंट कभी कनेक्ट नहीं होता और उसका लॉग कहता है `Another Kubernetes AI agent for cluster "<name>" is online`, तो दो इंस्टॉल एक ही `clusterName` साझा कर रहे हैं (AI एजेंट पेज भी इसकी चेतावनी देता है): जो पहले से कनेक्ट है वह चलते रहने तक उसे रखता है, इसलिए हर क्लस्टर को उसका अपना `clusterName` दें या अतिरिक्त रिलीज़ हटाएँ। **पिन किया गया सेवा नाम** वाली इंजेशन कुंजी एजेंट को रजिस्टर नहीं कर सकती — चार्ट को उसके बिना वाली कुंजी दें।

AI एजेंट पेज पर एजेंट की स्थिति के बगल के **⋯** मेनू में **एजेंट रीसेट करें**, आपकी पुष्टि के बाद सर्वर से एजेंट की कुंजी भुलवा देता है (प्रोजेक्ट स्वामी, प्रोजेक्ट एडमिन या **Edit AI Rule** ऐसे क्लस्टर पर यह कर सकता है जिसे वह संपादित कर सकता हो); पॉड कुछ मिनट में अपने-आप फिर से कनेक्ट होता है। एजेंट की रेडीनेस OneUptime पर निर्भर नहीं है, इसलिए गलत कॉन्फ़िगर किया गया AI एजेंट कभी `helm upgrade --wait` को विफल नहीं करता — सिर्फ़ वह पॉड करता है जो अपनी इमेज पुल नहीं कर पाता।

## एजेंट अपग्रेड करना

जब एजेंट आपके OneUptime से पुराना होता है, तो क्लस्टर के **क्लस्टर विवरण** में **एजेंट संस्करण** के बगल में एक चेतावनी चिह्न दिखता है। यह कमांड देखने के लिए उसे चुनें।

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values
```

`--reset-then-reuse-values` (Helm 3.14+) आपके सेट किए मान (प्रीसेट, क्लस्टर नाम, फ़िल्टर) रखता है और बाकी हर मान नए चार्ट से लेता है; कोई भी नया `--set` ओवरराइड इसके ऊपर दें। Helm 3.13 या उससे पुराने पर इसके बजाय अपने सेट किए मानों के साथ अपग्रेड करें:

```bash
helm repo update
helm get values kubernetes-agent --namespace oneuptime-agent -o yaml > values.yaml && \
  helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent -f values.yaml
```

`--reuse-values` का उपयोग न करें: यह उस चार्ट के डिफ़ॉल्ट भी रखता है जिससे आप अपग्रेड करते हैं, इसलिए नए चार्ट के डिफ़ॉल्ट (उनमें उसकी eBPF इमेज भी) कभी लागू नहीं होते। जब कोई रिलीज़ पुराने चार्ट के डिफ़ॉल्ट पर चलती है, तो इंस्टॉल या अपग्रेड के बाद Helm जो नोट्स छापता है वे एक चेतावनी और उसे ठीक करने वाले कमांड के साथ खत्म होते हैं।

अगर अपग्रेड `namespaces "<name>" not found` के साथ विफल हो, तो `aiAgent.remediation.namespaces` (या पुराना `aiAccess.remediation.namespaces`) ऐसा नेमस्पेस सूचीबद्ध करता है जो मौजूद नहीं है (या अब नहीं है): चार्ट हर सूचीबद्ध नेमस्पेस में एक RoleBinding रखता है और कभी नेमस्पेस नहीं बनाता। नेमस्पेस बनाएँ, या उस नेमस्पेस के बिना वाली सूची के साथ अपग्रेड करें (`--set "aiAgent.remediation.namespaces={web}"`), या पूरे क्लस्टर वाली बाइंडिंग पर लौटने के लिए `--set-json 'aiAgent.remediation.namespaces=[]'` के साथ। `--set aiAgent.remediation.namespaces=null` `--reuse-values` के अंतर्गत सहेजी गई सूची रीसेट नहीं करता, इसलिए वही त्रुटि देता है।

> **Kubernetes AI एजेंट, eBPF ऑटो-इंस्ट्रुमेंटेशन और लागत निगरानी अब तभी चलते हैं जब आप उन्हें चालू करें।** पुराने चार्ट तीनों को डिफ़ॉल्ट रूप से चलाते थे (`aiAgent.enabled` और `ebpf.enabled` `true` थे, और `cost.enabled` `auto` था), और ऊपर का अपग्रेड हर उस मान के लिए नए चार्ट के डिफ़ॉल्ट लेता है जिसे आपने सेट नहीं किया, इसलिए यह उनमें से हर उस को बंद कर देता है जिसे आपके एजेंट ने उसके पुराने डिफ़ॉल्ट पर छोड़ा था। जो क्लस्टर AI एजेंट के लिए पुराने डिफ़ॉल्ट पर निर्भर था, उसे `aiAgent.enabled: true` सेट करना होगा, वरना OneUptime AI क्लस्टर पर अपना `kubectl` खो देता है; eBPF ट्रेस के लिए `ebpf.enabled: true` और लागत निगरानी के लिए `cost.enabled: auto` के साथ भी ऐसा ही करें। उन्हें अपग्रेड में जोड़ें (`--set aiAgent.enabled=true`), या `profile=full` सेट करें, जो तीनों को चालू करता है।

> **CIS Benchmark के RBAC नियंत्रणों के लिए अपग्रेड किया गया एजेंट चाहिए।** जिस एजेंट में अभी `resourceSpecs.compliance` नहीं है, वह कोई RBAC, सेवा खाते या NetworkPolicies नहीं भेजता, इसलिए क्लस्टर का **अनुपालन** पेज बताता है कि बेंचमार्क के RBAC, सेवा खाते और NetworkPolicy नियंत्रणों का *मूल्यांकन नहीं होता*, और इसे कैसे ठीक करें। एजेंट को `resourceSpecs.compliance` चालू रखकर अपग्रेड करें, जैसा वह डिफ़ॉल्ट रूप से रहता है: इसके लिए कलेक्टर 0.125.0 या उसके बाद का संस्करण चाहिए। अपग्रेड उन जगहों पर `nodes/proxy` देना भी बंद कर देता है जहाँ किसी नोड को उसकी ज़रूरत नहीं: देखें [एजेंट की अपनी अनुमतियाँ](#एजेंट-की-अपनी-अनुमतियाँ)।

> **eBPF स्पैन मेट्रिक्स के नाम बदल गए हैं।** `ebpf.features.spanMetrics` अब `traces_spanmetrics_calls_total` और `traces_spanmetrics_latency` के बजाय `traces.span.metrics.calls` और `traces.span.metrics.duration` (सेकंड) भेजता है: वही सीरीज़, उन नामों से जिन्हें OBI रखता है (उसने पुराने नाम अप्रचलित कर दिए)। किसी पुराने नाम पर बना डैशबोर्ड, चार्ट या मेट्रिक मॉनिटर अपग्रेड के बाद कोई नया डेटा नहीं पाता, बिना किसी त्रुटि के — उसे नए नाम पर ले जाएँ, और पुराने नाम वाली हर `filters.metrics` प्रविष्टि अपडेट करें।

### Kubernetes AI एजेंट पर अपग्रेड करना

चार्ट [Kubernetes AI एजेंट](#kubernetes-ai-एजेंट) तब चलाता है जब `aiAgent.enabled` true हो, या `profile=full` के साथ: अपग्रेड में `--set aiAgent.enabled=true` जोड़ें। यह क्लस्टर के भीतर के उस Runner (`component=ai-runner`) की जगह लेता है जिसे पुराने संस्करणों में `aiAccess.enabled=true` इंस्टॉल करता था। अपग्रेड करने से पहले:

- **सेल्फ़-होस्टेड OneUptime: पहले OneUptime सर्वर अपग्रेड करें।** AI एजेंट को एक ऐसा API चाहिए जो पुराने सर्वर में नहीं है। ऐसे सर्वर के सामने यह "This OneUptime server does not have the Kubernetes AI agent API" लॉग करता है और हर 5 मिनट में फिर से कोशिश करता है — और अपग्रेड पहले ही क्लस्टर के भीतर का पुराना Runner हटा चुका होता है, इसलिए सर्वर अपग्रेड होने तक OneUptime AI के पास कोई kubectl पहुँच नहीं होती। अगर आप अभी सर्वर अपग्रेड नहीं कर सकते, तो उससे मेल खाने वाला चार्ट संस्करण इंस्टॉल करें (`--version <your OneUptime version>`)।
- **अपग्रेड एक ऐसा पॉड जोड़ता है जो `docker.io/oneuptime/agent` पुल करता है।** अगर आपके नोड किसी मिरर या इमेज अलाउलिस्ट से पुल करते हैं, और आप `--wait` या `--atomic` के साथ, Terraform से या Flux से (दोनों डिफ़ॉल्ट रूप से इंतज़ार करते हैं) अपग्रेड करते हैं, तो पहले इमेज मिरर करें और `aiAgent.image.repository` सेट करें (और निजी रजिस्ट्री के लिए `aiAgent.imagePullSecrets`) — या `--set aiAgent.enabled=false` दें। वरना पॉड कभी तैयार नहीं होता, अपग्रेड का समय खत्म हो जाता है, और `--atomic` पूरी रिलीज़ को, कलेक्टर सहित, वापस ले लेता है।

आपकी `aiAccess` सेटिंग आगे बढ़ती हैं:

- लिखने की पहुँच (`aiAccess.remediation.enabled` के साथ `aiAccess.enabled`), `aiAccess.remediation.namespaces`, `aiAccess.remediation.nodeOperations` और `aiAccess.extraEnv` तब तक लागू रहते हैं जब तक आप संबंधित `aiAgent.*` मान सेट न करें, जो हमेशा जीतता है। लिखने की पहुँच `--set aiAgent.fixes=off` से वापस लें, `--set-json 'aiAgent.remediation.namespaces=[]'` से पूरे क्लस्टर पर लौटें, और सहेजी गई प्रॉक्सी सेटिंग `--set-json 'aiAgent.extraEnv=[]'` से साफ़ करें।
- `aiAccess.enabled=false` AI एजेंट को बंद नहीं करता; `--set aiAgent.enabled=false` करता है।
- `aiAccess.image` और `aiAccess.resources` आगे नहीं बढ़ते: AI एजेंट एक अलग इमेज है, जिसके अपने `aiAgent.image` और `aiAgent.resources` हैं।
- OneUptime में हर क्लस्टर अपनी AI सेटिंग रखता है, सर्वर अपग्रेड होने पर किए जाने वाले दो बदलावों के साथ: जिस क्लस्टर का Runner (क्लस्टर के भीतर का Runner या कोई दूसरा) किसी ने अनबाइंड या डिलीट किया था, वह **kubectl से जाँच करें** और सुधार बंद रखकर शुरू होता है (उन्हें उसके AI एजेंट पेज पर फिर से चालू करें), और जिस क्लस्टर के प्रोजेक्ट ने कभी **Enable AI Command Execution** चालू नहीं किया, उस पर **स्वचालित** या **अनुमोदन छोड़ें** बदलकर **अनुमोदन माँगें** हो जाता है — वह स्विच पहले उन सुधारों को रोकता था, और AI एजेंट के ज़रिए होने वाले सुधारों को अब उसकी ज़रूरत नहीं।

वापस जाने के लिए `helm rollback kubernetes-agent <revision> --namespace oneuptime-agent` का उपयोग करें (`helm history` रिविज़न सूचीबद्ध करता है), `helm upgrade --version <older version>` का नहीं: पुराने चार्ट का स्कीमा रिलीज़ पर सहेजे गए `aiAgent` मान अस्वीकार करता है। अपग्रेड के एक हफ़्ते के भीतर रोलबैक क्लस्टर के भीतर का Runner वापस लाता है, और AI एजेंट रुकते ही वह अपने-आप फिर से कनेक्ट हो जाता है। उसके बाद OneUptime पुराना Runner हटा चुका हो सकता है (क्लस्टर का **फ़ीड** बताता है कब)। तब वापस लाया गया Runner कनेक्ट होता है पर तब तक उपयोग नहीं होता जब तक आप उसे API या Terraform से फिर से क्लस्टर से बाँध न दें (क्लस्टर का **AI Access Runner**; प्रोजेक्ट स्वामी, प्रोजेक्ट एडमिन या **Edit AI Rule** यह कर सकता है), या चार्ट फिर से अपग्रेड न करें।

Kubernetes AI एजेंट का OneUptime 12 में रिटायर किए गए AI Agent से कोई संबंध नहीं है।

## एजेंट अनइंस्टॉल करना

```bash
helm uninstall kubernetes-agent --namespace oneuptime-agent
kubectl delete namespace oneuptime-agent
```

क्लस्टर अपने भेजे डेटा के साथ OneUptime में बना रहता है, डिस्कनेक्टेड दिखते हुए। अगर अब आपको उसकी ज़रूरत नहीं, तो उसके मेनू में **क्लस्टर हटाएं** से उसे हटाएँ।

## इकट्ठा होने वाले डेटा की मात्रा कम करना

शुरुआत में एजेंट कवरेज के लिए ट्यून किया गया है: यह पूरे क्लस्टर से मेट्रिक्स, पॉड लॉग और eBPF ट्रेस भेजता है, ताकि हर डैशबोर्ड और मॉनिटर पहले दिन से काम करे। बड़े या व्यस्त क्लस्टर पर यह आपकी ज़रूरत से ज़्यादा हो सकता है, जो ज़्यादा इंजेशन (और OneUptime Cloud पर ज़्यादा लागत) के रूप में दिखता है। यहाँ कुछ भी अनिवार्य नहीं है, पर अगर कोई क्लस्टर आपकी चाहत से ज़्यादा भेजता है, तो ये बदलने वाली सेटिंग हैं, लगभग असर के क्रम में। हर एक एक Helm मान है: इसे `helm upgrade --reset-then-reuse-values` पर `--set` से लागू करें, और उसी तरह वापस लें।

### मात्रा कहाँ से आती है

| सिग्नल | सबसे बड़ा कारण | इससे घटाएँ |
| --- | --- | --- |
| पॉड लॉग | पूरे क्लस्टर में हर कंटेनर की हर लाइन | `namespaceFilters`, `filters.logs.minSeverity`, `logs.enabled`, `logs.mode` |
| eBPF ट्रेस और स्पैन मेट्रिक्स | हर इंस्ट्रुमेंटेड प्रक्रिया से हर अनुरोध का एक ट्रेस | `sampling.traces.percentage`, `ebpf.enabled`, `ebpf.features.*`, `ebpf.autoTargetExe`, `ebpf.excludeExePaths` |
| मेट्रिक डेटापॉइंट | एजेंट कितनी बार स्क्रैप करता है, गुणा पॉड और कंटेनर | `collectionInterval`, `hostMetrics.collectionInterval`, `cadvisor.scrapeInterval` |
| मेट्रिक कार्डिनैलिटी | अलग-अलग सीरीज़ की संख्या (हर कंटेनर, हर PVC, …) | `filters.metrics.exclude`, `metrics` दायरे के साथ `namespaceFilters.rules`, `cadvisor.metricsAllowlist`, `kubeletstats.volumeMetrics` |
| वैकल्पिक अतिरिक्त | प्रोफ़ाइलिंग, ऑडिट लॉग, कंट्रोल प्लेन, इंटर-ज़ोन मेट्रिक्स | उन्हें बंद रहने देना, जैसे वे डिफ़ॉल्ट रूप से हैं |

मात्रा घटाने के तीन तरीके हैं, और यह जानना उपयोगी है कि आप कौन-सा उपयोग कर रहे हैं:

- **रिसीवर पर**: डेटा कभी इकट्ठा ही नहीं होता। पॉड लॉग पर `namespaceFilters`, `cadvisor.metricsAllowlist`, लंबा `collectionInterval`। इसे चलाने में कुछ खर्च नहीं होता और यह CPU, इग्रेस और इंजेशन तीनों बचाता है, इसलिए जहाँ यह आपकी ज़रूरत पूरी करे वहाँ इसे प्राथमिकता दें।
- **फ़िल्टर प्रोसेसर पर**: डेटा इकट्ठा होता है, फिर भेजे जाने से पहले हटा दिया जाता है। `filters.logs.minSeverity`, `filters.metrics.*`, और `metrics` या `traces` दायरे वाले `namespaceFilters.rules`। कलेक्टर में थोड़ा ज़्यादा CPU, पर यह हर रिसीवर पर काम करता है और वह कह सकता है जो कोई रिसीवर नहीं कह सकता।
- **सैंपलर पर**: डेटा इकट्ठा होता है, फिर एक प्रतिनिधि हिस्सा रखा जाता है। `sampling.traces.percentage`। बाकी दो तरीके टेलीमेट्री की पूरी श्रेणी हटाते हैं; सैंपलिंग हर श्रेणी रखती है और उसे पतला करती है, इसलिए जो बचता है वह अब भी पूरा और प्रतिनिधि होता है।

तीनों अपरिवर्तनीय हैं: आप जो हटाते हैं वह कभी OneUptime तक नहीं पहुँचता, और तीनों किसी मॉनिटर को चुप करा सकते हैं। पहले दो मॉनिटर जिस चीज़ को देखता है उसे हटाकर उसे चुप कराते हैं। सैंपलिंग का असर संकरा है: eBPF RED मेट्रिक्स सैंपलर से पहले गिने जाते हैं, इसलिए मेट्रिक मॉनिटर सटीक रहते हैं, पर स्पैन गिनने वाले मॉनिटर (`Span Count` पर **ट्रेस**, `Exception Count` पर **अपवाद**) अनुपात में कम देखते हैं और उनकी सीमाएँ फिर से ट्यून करनी पड़ती हैं। इसके बजाय बाद में तय करने के लिए OneUptime में डेटा हटाएँ (**लॉग → सेटिंग्स → ड्रॉप फ़िल्टर**, **मेट्रिक्स → सेटिंग्स → पाइपलाइन नियम**): इसमें इग्रेस का खर्च तब भी होता है, पर आप इसे बिना दोबारा डिप्लॉय किए बदल सकते हैं।

### पहले पॉड लॉग घटाएँ

कंटेनर लॉग लगभग हमेशा इंजेशन का सबसे बड़ा हिस्सा होते हैं: क्लस्टर के हर कंटेनर से, हर लाइन का एक रिकॉर्ड।

- सिर्फ़ कुछ नेमस्पेस के लॉग चाहिए? `podLogs` के लिए include नियम का उपयोग करें। मिलान स्रोत पर होता है, इसलिए फ़िल्टर किए गए नेमस्पेस कभी पढ़े नहीं जाते, और eBPF टेलीमेट्री पर असर नहीं पड़ता:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set-json 'namespaceFilters.rules=[{"action":"include","namespaces":["default","production"],"scopes":["podLogs"]}]'
```

- शोर वाले नेमस्पेस के एक परिवार को छोड़कर हर नेमस्पेस रखने के लिए `"namespaces":["noisy-*"]` और `"scopes":["podLogs"]` वाले exclude नियम का उपयोग करें।
- सिर्फ़ चेतावनियों और त्रुटियों की परवाह है? `filters.logs.minSeverity` बाकी को एजेंट पर ही हटा देता है। बातूनी क्लस्टर पर यह अक्सर सबसे बड़ी अकेली कटौती है, क्योंकि एप्लिकेशन जो लिखते हैं उसका ज़्यादातर हिस्सा INFO और DEBUG होता है (गंभीरता कैसे पढ़ी जाती है, इसके लिए [लॉग गंभीरता द्वारा फ़िल्टरिंग](#लॉग-गंभीरता-द्वारा-फ़िल्टरिंग) देखें):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set filters.logs.minSeverity=WARN
```

- OneUptime में पॉड लॉग बिल्कुल नहीं चाहिए? उन्हें बंद करें:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set logs.enabled=false
```

यह सिर्फ़ पॉड लॉग रोकता है। नोड, पॉड और कंटेनर मेट्रिक्स आते रहते हैं, और उन पर बने मॉनिटर (क्रैश लूप, तैयार न हुए नोड, अपनी सीमा पर अटके पॉड, भरी हुई नोड डिस्क) काम करते रहते हैं: नोड कलेक्टर बना रहता है, बस `/var/log/pods` पढ़ना बंद करता है। यही बात `logs.mode: api` और `logs.mode: disabled` पर भी लागू है।

### eBPF ऑटो-इंस्ट्रुमेंटेशन घटाएँ

eBPF बिना कोड बदले आपको ट्रेस, RED मेट्रिक्स, सेवा मैप और नेटवर्क फ़्लो मेट्रिक्स देता है, पर यह डेटा का दूसरा सबसे बड़ा स्रोत भी है: हर अनुरोध का एक स्पैन, और हर सेवा के कई मेट्रिक परिवार।

- पहले से OpenTelemetry SDK से ट्रेस भेजते हैं, या अपने-आप बनने वाले ट्रेस नहीं चाहिए? eBPF बंद करें:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.enabled=false
```

- ट्रेस रखें, और भारी मेट्रिक परिवार हटाएँ। [सिग्नल परिवार तालिका](#अलग-अलग-सिग्नल-परिवार-चालू-या-बंद-करें) हर `ebpf.features.*` फ़्लैग सूचीबद्ध करती है; नेटवर्क और स्पैन मेट्रिक्स सबसे बड़े हैं, और उन्हें बंद करने से ट्रेस, HTTP RED मेट्रिक्स और सेवा मैप बने रहते हैं:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.features.networkMetrics=false \
  --set ebpf.features.tcpStats=false \
  --set ebpf.features.spanMetrics=false
```

- `ebpf.features.networkInterZoneMetrics` को उसके डिफ़ॉल्ट की तरह बंद रहने दें: यह नेटवर्क फ़्लो सीरीज़ दोगुनी करता है।
- सिर्फ़ वे रनटाइम इंस्ट्रुमेंट करें जिनकी आपको परवाह है। डिफ़ॉल्ट रूप से OBI हर पहचानी गई प्रक्रिया से जुड़ता है (`ebpf.autoTargetExe: "*"`); इसे सीमित करें, या बाइनरी को छोड़ने वाली सूची में जोड़ें (चार्ट के मानों में `ebpf.excludeExePaths`), ताकि एजेंट जो सेवाएँ और ट्रेस बनाता है वे कम हों। `--set` कॉमा पर विभाजित करता है, इसलिए दोनों पैटर्न के बीच वाले कॉमा को एस्केप करें:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set 'ebpf.autoTargetExe=*/python\,*/java'
```

### कम बार स्क्रैप करें

मेट्रिक की मात्रा इस पर निर्भर करती है कि एजेंट कितनी बार स्क्रैप करता है। अंतराल दोगुना करने से उस मेट्रिक के डेटापॉइंट लगभग आधे हो जाते हैं, उसी कवरेज और मोटे रिज़ॉल्यूशन के साथ। अगर 30 सेकंड का रिज़ॉल्यूशन आपकी ज़रूरत से ज़्यादा है, तो 60 या 120 सेकंड एक बड़ी, सुरक्षित कटौती है:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set collectionInterval=60s \
  --set hostMetrics.collectionInterval=60s \
  --set cadvisor.scrapeInterval=60s
```

- `collectionInterval` (डिफ़ॉल्ट `30s`) नोड, पॉड और कंटेनर मेट्रिक्स (`kubeletstats`) और क्लस्टर स्थिति मेट्रिक्स (`k8s_cluster`) को चलाता है: मेट्रिक मात्रा का ज़्यादातर हिस्सा।
- `hostMetrics.collectionInterval` और `cadvisor.scrapeInterval` नोड के OS मेट्रिक्स और थ्रॉटलिंग और OOM काउंटर को कवर करते हैं, जो डिफ़ॉल्ट रूप से बंद हैं।
- `resourceSpecs.interval` (डिफ़ॉल्ट `300s`) तय करता है कि पूरे संसाधन स्पेसिफ़िकेशन (लेबल, एनोटेशन, स्थिति) कितनी बार पढ़े जाएँ: अगर स्पेसिफ़िकेशन बदलाव जल्दी दिखने ज़रूरी नहीं हैं तो इसे बढ़ाएँ। जो ऑब्जेक्ट पिछली बार पढ़े जाने के बाद से नहीं बदला, वह घंटे में अधिक से अधिक एक बार लॉग रिकॉर्ड के रूप में सहेजा जाता है, इसलिए लंबा अंतराल लॉग स्टोरेज से ज़्यादा एजेंट का काम और बाहर जाने वाला ट्रैफ़िक बचाता है। OpenShift के ClusterOperators और ClusterVersion उनके अलर्ट के लिए हर बार पढ़े जाने पर सहेजे जाते हैं।
- `resourceSpecs.watch` (डिफ़ॉल्ट `true`) एजेंट से इसके बजाय Roles, ClusterRoles और उनकी बाइंडिंग, ServiceAccounts, NetworkPolicies और PersistentVolumes पर नज़र रखवाता है: हर बदलाव होते ही भेजा जाता है, हटाया गया ऑब्जेक्ट उसके हटने की सूचना पहुँचते ही क्लस्टर के पेजों से हट जाता है, और हर `resourceSpecs.watchResyncInterval` (डिफ़ॉल्ट `1h`) पर सभी फिर से पढ़े जाते हैं। बाकी प्रकार `resourceSpecs.interval` पर ही रहते हैं, क्योंकि उनका स्वास्थ्य इस आधार पर आँका जाता है कि कोई स्थिति कितनी देर से बनी हुई है, जैसे पाँच मिनट से पेंडिंग पॉड। सेल्फ़-होस्टेड OneUptime पर एजेंट से पहले सर्वर अपग्रेड करें, या `resourceSpecs.watch=false` सेट करें: पुराना सर्वर ऐसी दो रीड के बीच नज़र रखे गए ऑब्जेक्ट को क्लस्टर के पेजों से हटा देता है।
- वैकल्पिक स्क्रैपर के अपने अंतराल हैं: `kubeStateMetrics.scrapeInterval`, `serviceMesh.*.scrapeInterval`, `coreDns.scrapeInterval`, `csi.scrapeInterval`।

### मेट्रिक कार्डिनैलिटी सीमित रखें

कार्डिनैलिटी, यानी अलग-अलग सीरीज़ की संख्या, आवृत्ति जितनी ही मायने रखती है, क्योंकि हर सीरीज़ अलग से सहेजी और बिल की जाती है।

- cAdvisor जानबूझकर अलाउलिस्टेड है। cAdvisor रिसीवर (डिफ़ॉल्ट रूप से बंद) सैकड़ों मेट्रिक्स भेज सकता है; चार्ट सिर्फ़ `cadvisor.metricsAllowlist` में दिए CPU थ्रॉटलिंग और OOM kill काउंटर आगे भेजता है, आपके अपने चार्ट और मेट्रिक मॉनिटर के लिए: कोई बिल्ट-इन टेम्पलेट इन्हें नहीं पढ़ता। सूची छोटी रखें: हर प्रविष्टि हर कंटेनर के लिए रखी जाती है, इसलिए एक और मेट्रिक क्लस्टर के कंटेनरों की संख्या से गुणा होता है। kube-state-metrics डिफ़ॉल्ट रूप से बंद है; अगर आप इसे चालू करते हैं (`kubeStateMetrics.enabled=true`), तो इसकी `kubeStateMetrics.metricsAllowlist` उसी तरह काम करती है, और हर प्रविष्टि को किसी मेट्रिक के पूरे नाम से मेल खाना चाहिए।
- वॉल्यूम मेट्रिक्स (`kubeletstats.volumeMetrics.enabled`, डिफ़ॉल्ट रूप से चालू) हर पॉड के डेटा रखने वाले हर वॉल्यूम (क्लेम, emptyDir, hostPath) की पाँच सीरीज़ भेजते हैं, और Persistent Volume Claims पेजों पर उपयोग, खाली जगह और क्षमता, क्लस्टर के **ध्यान देने की ज़रूरत** में लगभग भरे हुए क्लेम तथा PVC Almost Full टेम्पलेट इन्हीं से चलते हैं। पॉड के configMap, secret, downwardAPI और service account token वॉल्यूम, जिनसे इनमें से ज़्यादातर सीरीज़ आती थीं, नोड पर ही छोड़ दिए जाते हैं। हज़ारों PVC वाले स्टेटफ़ुल वर्कलोड (Kafka, डेटाबेस) पर यह अब भी बहुत ज़्यादा है: अगर आप PVC डिस्क स्पेस नहीं देखते, तो वहाँ उन्हें `--set kubeletstats.volumeMetrics.enabled=false` से बंद करें।
- सैचुरेशन मेट्रिक्स (`kubeletstats.utilizationMetrics.enabled`, डिफ़ॉल्ट रूप से चालू) "request या limit का %" वाले 8 व्युत्पन्न परिवार जोड़ते हैं। इनके लिए कोई अतिरिक्त स्क्रैप नहीं चाहिए, पर अगर आप limit के मुकाबले CPU और मेमोरी वाले मॉनिटर उपयोग नहीं करते, तो इन्हें `--set kubeletstats.utilizationMetrics.enabled=false` से हटाएँ।
- नाम के आधार पर मेट्रिक्स `filters.metrics.exclude` से हटाएँ, जो हर रिसीवर पर लागू होता है, उन सबके लिए जिन्हें रिसीवर अलाउलिस्ट नहीं कह सकतीं ([नाम के आधार पर मेट्रिक्स शामिल करना या बाहर रखना](#नाम-के-आधार-पर-मेट्रिक्स-शामिल-करना-या-बाहर-रखना) देखें):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set filters.metrics.matchType=regexp \
  --set-json 'filters.metrics.exclude=["^container_network_"]'
```

- किसी पूरे नेमस्पेस के मेट्रिक्स `metrics` दायरे वाले exclude नियम से हटाएँ। प्रति-पॉड और प्रति-कंटेनर सीरीज़ फ़िल्टर होती हैं, और बिना नेमस्पेस वाली नोड और क्लस्टर सीरीज़ हमेशा रखी जाती हैं:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["noisy-*"],"scopes":["metrics"]}]'
```

### भारी वैकल्पिक सुविधाएँ बंद रहने दें

ये डिफ़ॉल्ट रूप से बंद हैं क्योंकि ये लोड बढ़ाती हैं। किसी को तभी चालू करें जब आप उसका दिया हुआ उपयोग करें, और अगर सिर्फ़ आज़मा रहे थे तो फिर से बंद करें:

| मान | जोड़ता है |
| --- | --- |
| `profiling.enabled` | एक निरंतर CPU प्रोफ़ाइलिंग DaemonSet, eBPF ट्रेस से भारी |
| `auditLogs.enabled` | हर Kubernetes API अनुरोध एक लॉग रिकॉर्ड के रूप में (ज़्यादा मात्रा) |
| `controlPlane.enabled` | etcd, API सर्वर, शेड्यूलर और कंट्रोलर मैनेजर मेट्रिक्स |
| `kubeStateMetrics.enabled` | CrashLoop, ImagePull और शेड्यूलिंग-कारण मेट्रिक्स (एक kube-state-metrics Deployment और एक स्क्रैप जोड़ता है) |
| `ebpf.features.networkInterZoneMetrics` | नेटवर्क फ़्लो सीरीज़ दोगुनी करता है |
| `serviceMesh.enabled` / `csi.enabled` / `coreDns.enabled` | ज़्यादा Prometheus स्क्रैप जॉब |

लागत ऑब्ज़र्वेबिलिटी (`cost.enabled`) भी डिफ़ॉल्ट रूप से बंद है: इसे चालू करने पर तीन छोटे पॉड, हर कंटेनर की प्रति घंटा एक लागत पंक्ति, और हर नोड, वॉल्यूम और लोड बैलेंसर की एक मूल्य सीरीज़ का स्क्रैप जुड़ जाता है। जब आपको यह चाहिए, तो `--set cost.enabled=auto` (या `--set profile=full`) से चालू करें।

### ट्रेस हटाने के बजाय उन्हें सैंपल करें

ऊपर की हर सेटिंग कुछ छोड़कर मात्रा घटाती है: एक नेमस्पेस जिसे आप देखना बंद करते हैं, एक गंभीरता जिसे रखना बंद करते हैं, एक मेट्रिक परिवार जिसे इकट्ठा करना बंद करते हैं। सैंपलिंग अपवाद है, और व्यस्त क्लस्टर पर यह अक्सर सबसे कम नुकसान में सबसे बड़ी कटौती होती है:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set sampling.traces.percentage=10
```

यह ट्रेस मात्रा में 90% की कटौती है, और आप जो ट्रेस रखते हैं वे पूरे होते हैं, जबकि आपके RED मेट्रिक्स सटीक रहते हैं। आप जो छोड़ते हैं वह ज़्यादातर उदाहरण ट्रेस हैं: जब कोई मॉनिटर चलता है, तो खोलने के लिए आपके पास दसवाँ हिस्सा होता है। हर सेकंड हज़ारों एक जैसे अनुरोध संभालने वाले क्लस्टर पर यह आम तौर पर अच्छा सौदा है; शांत क्लस्टर पर नहीं, क्योंकि हो सकता है आपके पास उस दुर्लभ अनुरोध का कोई उदाहरण न हो जो टूटा। पहले स्पैन गिनने वाले मॉनिटर जाँचें ([ट्रेस सैंपलिंग](#ट्रेस-सैंपलिंग) देखें), और जब आप किसी चीज़ को इंस्ट्रुमेंट करना पूरी तरह बंद करना चाहें तो eBPF सुविधाएँ बंद करना बेहतर है।

### एक हल्का शुरुआती बिंदु

हर मॉनिटर के काम करते रहते हुए कम भेजने के लिए, यह प्रोफ़ाइल पूरा मेट्रिक कवरेज रखती है और मात्रा बढ़ाने वाली दो चीज़ें घटाती है, लॉग लाइनें और eBPF स्पैन:

```yaml title="lean-values.yaml"
# lean-values.yaml
oneuptime:
  url: YOUR_ONEUPTIME_URL
  apiKey: YOUR_ONEUPTIME_API_KEY
clusterName: my-cluster

# Halve the metric data points. Coarser resolution, same coverage.
collectionInterval: 60s
hostMetrics:
  collectionInterval: 60s
cadvisor:
  scrapeInterval: 60s

# Keep pod logs, but only ship the ones worth alerting on. (Metrics do
# not depend on this — the node collector runs either way.)
logs:
  enabled: true
  mode: daemonset

filters:
  logs:
    minSeverity: WARN # drop INFO / DEBUG / TRACE at the agent

namespaceFilters:
  rules:
    - action: exclude
      namespaces: [kube-system]
      scopes: [podLogs, ebpfDiscovery]
    - action: exclude
      namespaces: [noisy-*]
      scopes: [podLogs]

ebpf:
  enabled: true
  features:
    networkMetrics: false # the heaviest eBPF families
    tcpStats: false
    spanMetrics: false
```

```bash
helm upgrade --install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --create-namespace \
  -f lean-values.yaml
```

ज़रूरत के अनुसार और कसें: `minSeverity` को `ERROR` तक बढ़ाएँ, किसी नेमस्पेस नियम के दायरों में `metrics` जोड़ें, या अगर आप पहले से OpenTelemetry SDK से ट्रेस भेजते हैं तो `ebpf.enabled=false` सेट करें।

> [!CAUTION]
> ध्यान दें कि आप क्या काट रहे हैं। कुछ मॉनिटर खास सिग्नल पर निर्भर हैं: `kubeletstats.utilizationMetrics` बंद करने से वे दो टेम्पलेट चुप हो जाते हैं जो पॉड को उनके कंटेनर की सीमाओं से मापते हैं, लॉग बंद करने से लॉग-आधारित अलर्ट हट जाते हैं, `kubeletstats.volumeMetrics` बंद करने से PVC Almost Full टेम्पलेट चुप हो जाता है और Persistent Volume Claims पेजों पर उपयोग नहीं दिखता, और `cadvisor` बंद करने से थ्रॉटलिंग और OOM-kill की वे सीरीज़ हट जाती हैं जिन्हें आपके अपने चार्ट और मेट्रिक मॉनिटर पढ़ सकते हैं। `sampling.traces.percentage` कोई मॉनिटर नहीं हटाता पर स्पैन-आधारित मॉनिटर (`Span Count` पर **ट्रेस**, `Exception Count` पर **अपवाद**) घटा देता है, इसलिए उनकी सीमाएँ फिर से ट्यून करें। वे सिग्नल घटाएँ जिन पर आप कार्रवाई नहीं करते, वे नहीं जिन्हें कोई मॉनिटर देख रहा है।

### असर मापें

टेलीमेट्री उपयोग प्रति दिन गिना जाता है, इसलिए एक-दो दिन तक **प्रोजेक्ट सेटिंग्स → टेलीमेट्री और APM → उपयोग** के अंतर्गत रुझान देखें: बदलाव लागू करते ही वह नहीं बदलता। एक बार में एक सेटिंग बदलें (लॉग बंद, फिर अंतराल ऊपर, फिर eBPF घटाया), ताकि आप बता सकें कि हर एक ने क्या किया, बजाय सब कुछ एक साथ घटाने और किसी भरोसेमंद मॉनिटर को खो देने के।

## समस्या निवारण

डायग्नोस्टिक स्क्रिप्ट से शुरू करें। यह पॉड का स्वास्थ्य जाँचती है, इंजेशन कुंजी को डिकोड और सत्यापित करती है, जाँचती है कि क्लस्टर OneUptime तक पहुँच सकता है, और OneUptime से पूछती है कि वह आपकी कुंजी स्वीकार करता है या नहीं, फिर सबसे संभावित कारण बताने वाला एक निष्कर्ष छापती है:

```bash
curl -fsSL https://oneuptime.com/install/kubernetes-agent/troubleshoot.sh \
  | bash -s -- -n oneuptime-agent
```

हर OneUptime अपनी रिलीज़ की यह स्क्रिप्ट ख़ुद देता है: सेल्फ़-होस्टेड OneUptime पर `https://oneuptime.com` की जगह अपना URL इस्तेमाल करें। स्क्रिप्ट चलाने से पहले उसे पढ़ने के लिए, उसका पता किसी ब्राउज़र में खोलें।

यह सिर्फ़ क्लस्टर की स्थिति पढ़ती है और कुछ प्रोब चलाती है; यह कुछ नहीं बदलती। इग्रेस की सबसे सटीक जाँच के लिए पहले `--set debug.enabled=true` के साथ इंस्टॉल करें: यह एजेंट के पॉड में नेटवर्क टूल वाला एक छोटा साइडकार जोड़ता है, ताकि स्क्रिप्ट कलेक्टर का अपना बाहरी रास्ता जाँचे।

:::details इंस्टॉल "hostPath volumes are not allowed" या Pod Security त्रुटि के साथ विफल होता है
आपका क्लस्टर `hostPath` अस्वीकार करता है, जैसा GKE Autopilot और EKS Fargate करते हैं। API-मोड प्रीसेट पर जाएँ। यह eBPF और प्रोफ़ाइलर को भी छोड़ देता है, जिन्हें वे विशेषाधिकार वाले पॉड चाहिए जिन्हें ये प्लेटफ़ॉर्म अस्वीकार करते हैं:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set preset=gke-autopilot   # or eks-fargate
```
:::

:::details क्लस्टर डिस्कनेक्टेड दिखता है
क्लस्टर की कनेक्टेड स्थिति आने वाली टेलीमेट्री का पालन करती है: अगर लगभग 15 मिनट तक कोई डेटा नहीं आता, तो क्लस्टर डिस्कनेक्टेड दिखता है। इसलिए "डिस्कनेक्टेड" और "कोई मेट्रिक्स नहीं" का कारण लगभग हमेशा एक ही होता है: OneUptime एजेंट की टेलीमेट्री स्वीकार नहीं कर रहा।

सबसे आम कारण, खासकर दोबारा इंस्टॉल के बाद, गलत या रद्द की गई इंजेशन कुंजी है। OneUptime ऐसी कुंजी अस्वीकार करता है: OTLP एंडपॉइंट गायब, अज्ञात या समाप्त कुंजी के लिए HTTP `401` और अक्षम कुंजी या ब्राउज़र कुंजी के लिए `422` लौटाते हैं। किसी का भी फिर से प्रयास नहीं होता, इसलिए कलेक्टर हर बैच हटा देता है और हर बैच के लिए एक `Exporting failed. Dropping data.` त्रुटि लॉग करता है, जबकि पॉड Running और Ready बने रहते हैं, जिससे यह लाइन आसानी से छूट जाती है।

1. जाँचें कि एजेंट के पॉड चल रहे हैं: `kubectl get pods -n oneuptime-agent`
2. मेट्रिक्स कलेक्टर के लॉग जाँचें: `kubectl logs -n oneuptime-agent -l component=metrics-collector -c otel-collector` (`HTTP Status Code 401` या `422` बताने वाली `Exporting failed` लाइन का अर्थ है कि कुंजी अस्वीकार हुई)
3. OneUptime से पूछें कि आपकी कुंजी स्वीकार होती है या नहीं (`200` यानी मान्य, `401` यानी अज्ञात या रद्द):

```bash
curl -i -H "x-oneuptime-token: <YOUR_INGESTION_KEY>" https://oneuptime.com/otlp/v1/validate
```

4. अगर जवाब `401` है, तो आपकी रिलीज़ की कुंजी गलत है या रद्द कर दी गई है। **प्रोजेक्ट सेटिंग्स → टेलीमेट्री और APM → इंजेशन कुंजियाँ** से एक चालू कुंजी कॉपी करें और उसे डिप्लॉय करें:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set oneuptime.ingestionKey=<LIVE_KEY>
```

5. जाँचें कि `oneuptime.url` सही है और क्लस्टर नेटवर्क पर उस तक पहुँच सकता है।
6. अगर दोबारा इंस्टॉल करते समय आपने `clusterName` बदला, तो एजेंट नए क्लस्टर के रूप में दिखता है, और पुराना डिस्कनेक्टेड रहता है: यह अपेक्षित है, वह पुराना पड़ चुका है।
:::

:::details कोई मेट्रिक्स नहीं दिखते
1. पहले अस्वीकार हुई इंजेशन कुंजी की संभावना खत्म करें: यह सबसे आम कारण है, और एजेंट की ओर से इसे देखना कठिन है। ऊपर *क्लस्टर डिस्कनेक्टेड दिखता है* देखें, या डायग्नोस्टिक स्क्रिप्ट चलाएँ।
2. जाँचें कि क्लस्टर का **क्लस्टर नाम (clusterName)** आपके दिए `clusterName` से मेल खाता है। यह क्लस्टर के **सेटिंग्स** पेज पर, **क्लस्टर विवरण** में है; इसे ठीक करने के लिए **विवरण संपादित करें** चुनें और **और फ़ील्ड** खोलें।
3. RBAC अनुमतियाँ जाँचें: `kubectl get clusterrolebinding | grep kubernetes-agent`
4. कलेक्टर के लॉग में एक्सपोर्ट त्रुटियाँ देखें।
:::

:::details कोई पॉड लॉग नहीं दिखते (API मोड)
1. जाँचें कि लॉग टेलर पॉड Ready है: `kubectl get pods -n oneuptime-agent -l component=log-collector`
2. उसका `/healthz` जाँचें: लॉग टेलर पोर्ट `13133` पर अपनी सक्रिय स्ट्रीम की संख्या और अपनी आखिरी एक्सपोर्ट त्रुटि के साथ जवाब देता है।
3. उसके लॉग पढ़ें: `kubectl logs -n oneuptime-agent deployment/kubernetes-agent-logs`
4. बहुत बड़े क्लस्टर पर एक रेप्लिका अड़चन बन सकती है: `namespaceFilters.rules` में `podLogs` दायरे वाले include नियमों से नेमस्पेस को कई रिलीज़ में बाँटें।
:::

:::details Kubernetes चेतावनी इवेंट नहीं दिखते
1. जाँचें कि Kubernetes ने उनकी रिपोर्ट की है: `kubectl get events -A --field-selector type=Warning`। Kubernetes किसी इवेंट को लगभग एक घंटे रखता है, और एजेंट वे इवेंट भेजता है जो उसके चलते समय होते हैं या दोहराए जाते हैं, उसके शुरू होने से पहले के नहीं।
2. क्लस्टर के **इवेंट** पेज पर **चेतावनियां** या **सभी** चुनें, और ऐसी समय सीमा चुनें जिसमें इवेंट होने का समय आता हो।
3. **लॉग → सेटिंग्स → ड्रॉप फ़िल्टर** जाँचें: जिस इवेंट से कोई ड्रॉप फ़िल्टर मेल खाता है, वह सहेजे जाने से पहले हटा दिया जाता है।
4. एक्सपोर्ट त्रुटियों के लिए मेट्रिक्स कलेक्टर के लॉग पढ़ें: `kubectl logs -n oneuptime-agent -l component=metrics-collector -c otel-collector`
:::

:::details eBPF पॉड बार-बार क्रैश होते हैं या शुरू नहीं होते
उनके लॉग पढ़ें:

```bash
kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200
```

- **कर्नेल बहुत पुराना है, या उसमें BTF नहीं है।** OBI को BTF के साथ Linux 5.8 या उसके बाद का संस्करण चाहिए; किसी नोड पर `uname -r` चलाएँ। अगर आप अपग्रेड नहीं कर सकते, तो `--set ebpf.enabled=false` से eBPF बंद करें।
- **विशेषाधिकार वाले पॉड अस्वीकार होते हैं।** GKE Autopilot और EKS Fargate पर उनके प्रीसेट पहले से eBPF छोड़ देते हैं; दूसरे लॉक-डाउन क्लस्टर पर eBPF बंद करें।
- **होस्ट पर `debugfs` या `tracefs` माउंट नहीं है।** `tcpStats` परिवार उन कर्नेल ट्रेसपॉइंट से जुड़ता है जिन्हें इनकी ज़रूरत है। चार्ट दोनों को `hostPath` के ज़रिए माउंट करता है; अगर आपके होस्ट पर ये नहीं हैं, तो सिर्फ़ उस परिवार को `--set ebpf.features.tcpStats=false` से बंद करें।
:::

:::details कोई एप्लिकेशन ट्रेस नहीं दिखते
1. जाँचें कि eBPF DaemonSet स्वस्थ है: `kubectl get pods -n oneuptime-agent -l component=ebpf-instrument`
2. OBI का ट्रेस प्रिंटर चालू करके जाँचें कि वह ट्रैफ़िक पकड़ता है: `--set ebpf.printTraces=true --set ebpf.logLevel=debug`, फिर `kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200` पढ़ें।
3. अगर OBI ऐसे स्पैन छापता है जिन्हें डैशबोर्ड नहीं दिखाता, तो समस्या कलेक्टर से OneUptime तक के एक्सपोर्ट में है: मेट्रिक्स कलेक्टर के लॉग पढ़ें।
:::

## अगले कदम

:::cards
- [Kubernetes मॉनिटर](/docs/monitor/kubernetes-monitor): क्रैश लूप, तैयार न हुए नोड, अपनी सीमा पर अटके पॉड और भरी हुई नोड डिस्क पर अलर्ट करें।
- [Kubernetes लागत ऑब्ज़र्वेबिलिटी](/docs/telemetry/kubernetes-cost): देखें कि हर वर्कलोड की लागत कितनी है, और कौन-से request घटाने हैं।
- [डेटाबेस](/docs/telemetry/databases): क्लस्टर के डेटाबेस वर्कलोड खोजे जाते हैं और उन्हें अपने पेज मिलते हैं।
- [होस्ट OpenTelemetry कलेक्टर](/docs/telemetry/host-otel-collector): Kubernetes के बाहर की Linux, macOS और Windows मशीनों की निगरानी करें।
:::
