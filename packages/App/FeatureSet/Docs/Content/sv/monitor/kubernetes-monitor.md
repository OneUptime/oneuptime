# Kubernetes-övervakning

En Kubernetes-monitor varnar på de mätvärden som OneUptimes Kubernetes-agent skickar från ett kluster: noder, poddar, containrar, arbetsbelastningar, autoskalare och kontrollplanet. Utgå från en färdig larmmall, välj ett enskilt mätvärde eller skriv din egen fråga, och ange sedan den tröskel som öppnar ett larm eller en incident.

:::cards
- [Installera agenten](/docs/monitor/kubernetes-agent): Ett Helm-kommando tar in klustret i OneUptime.
- [Skapa monitorn](#skapa-en-kubernetes-monitor): Välj klustret, sedan en mall, ett mätvärde eller en fråga.
- [Larmmallar](#färdiga-larmmallar): Tjugosex färdiga larm, från ett tyst kluster till etcd.
- [Kriterier](#övervakningskriterier): Statiska trösklar och avvikelseidentifiering.
:::

## Så fungerar det

Agenten skickar klustrets mätvärden till OneUptime över OTLP, vart och ett märkt med klustrets namn (`k8s.cluster.name`, chartets `clusterName`). De första data från ett nytt namn registrerar klustret under **Kubernetes**, och från och med då kan klustret väljas i en Kubernetes-monitor. Varje minut frågar monitorn efter de mätvärdena över sitt **Tidsintervall**, aggregerar dem och jämför resultatet med sina kriterier.

```mermaid title="Från klustermått till en incident"
flowchart TB
    agent["Kubernetes-agent"] -->|"OTLP-mått"| metrics["Klustermått"]
    metrics --> monitor["Kubernetes-monitor"]
    monitor -->|"Kriterier uppfyllda"| incident["Larm eller incident"]
```

## Innan du börjar

- OneUptimes Kubernetes-agent körs i klustret. Se [Kubernetes-agent (Helm-installation)](/docs/monitor/kubernetes-agent); klustret visas under **Kubernetes** några minuter efter installationen.
- För kontrollplansmallarna (**etcd No Leader**, **API Server Request Saturation**, **Scheduler Backlog**): agentens insamling från kontrollplanet, `controlPlane.enabled`, som läser API-servern direkt; etcd och schemaläggaren behöver dessutom sina slutpunkter angivna (se [Aktivera övervakning av kontrollplanet](/docs/telemetry/kubernetes-agent#aktivera-övervakning-av-kontrollplanet)). Hanterade kluster (EKS, GKE, AKS) exponerar inte de här slutpunkterna, så där får de monitorerna aldrig några data.
- För kostnadsmallarna (**Cluster Daily Cost Over Budget**, **Namespace Daily Cost Over Budget**, **High Idle Spend**): agentens kostnadsövervakning, som är avstängd tills du slår på den med `--set cost.enabled=true` (se [Kubernetes-kostnadsobserverbarhet](/docs/telemetry/kubernetes-cost)).

## Skapa en Kubernetes-monitor

:::steps
### Starta en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Välj **Kubernetes** under **Fler monitortyper** – eller skriv `k8s` i sökrutan.

### Välj klustret

Välj det i **Kubernetes-kluster**. Listan innehåller varje kluster som agenten har rapporterat från. När du har valt visar en rad under fältet om data kommer in. **Lägg till Kubernetes-kluster** öppnar installationssteg med dina nycklar ifyllda, som väntar tills data kommer in.

### Välj vad som ska övervakas

En ny monitor börjar med **Cluster Stopped Reporting** under **Vad som ska larmas om**; **Ändra** väljer en annan mall. **Custom Metric** och **Avancerad** finns under **Fler fält**:

| Var | Vad du väljer |
| --- | --- |
| **Vad som ska larmas om** | En [färdig larmmall](#färdiga-larmmallar). Den fyller i mätvärdet, omfattningen, tidsintervallet och kriterierna; du kan fortfarande ändra **Tidsintervall**. |
| **Custom Metric** | Ett mätvärde från [mätvärdeskatalogen](#mätvärdeskatalog), sedan dess **Resursomfattning**, filter, **Aggregering** (Genomsnitt, Maximum, Minimum, Summa eller Antal) och **Tidsintervall**. |
| **Avancerad** | **Resursomfattning**, filter och **Tidsintervall**, samt dina egna mätvärdesfrågor och formler under **Välj mätvärden**, med ett livediagram över resultatet. |

### Ange kriterierna

Ange när monitorn byter status och när den öppnar ett larm eller en incident – se [Övervakningskriterier](#övervakningskriterier). En mall har redan fyllt i dem: gå igenom trösklarna, allvarlighetsgraderna och jourpolicyerna.

### Spara monitorn

Slutför formuläret och spara. Monitorn visas under **Monitorer**, och dess status följer dina kriterier från den första utvärderingen.
:::

## Konfigurationsalternativ

### Resursomfattning och filter

**Resursomfattning** anger den nivå som mätvärdet utvärderas på och avgör vilka filter formuläret visar. Varje filter är valfritt.

| Omfattning | Övervakar | Filter |
| --- | --- | --- |
| Kluster | Hela klustret | — |
| Namnrymd | Resurser i en namnrymd | **Namnrymd** |
| Arbetsbelastning | En deployment, statefulset, daemonset, job eller cronjob | **Namnrymd**, **Arbetsbelastningstyp**, **Arbetsbelastningsnamn** |
| Nod | En nod i klustret | **Nodnamn** |
| Podd | En podd | **Namnrymd**, **Pod-namn** |

En containers och en podds mätvärden bär namnen på de arbetsbelastningar som podden hör till (en Deployments podd bär Deploymentens namn och dess ReplicaSets), så omfattningen Arbetsbelastning övervakar den arbetsbelastningens containrar och poddar. En arbetsbelastnings egna mätvärden, som ett Jobs misslyckade poddar, bär bara namnet på sin egen arbetsbelastning: avgränsa dem till den arbetsbelastningens typ.

### Tidsintervall

**Tidsintervall** är det fönster som mätvärdesfrågan täcker varje gång monitorn utvärderas, från **Past 1 Minute** upp till **Past 365 Days**. Korta fönster (1 till 15 minuter) passar för larm; längre fönster jämnar ut brusiga mätvärden.

### Mätvärdesfrågor och formler

På fliken **Avancerad** anger varje fråga ett mätvärde, hur dess värden aggregeras och valfria attributfilter. En **formel** kombinerar frågor med aritmetik – mallarna för nodutnyttjande delar till exempel användningen med den allokerbara kapaciteten.

## Mätvärdeskatalog

Fliken **Custom Metric** erbjuder de här mätvärdena, grupperade efter resurstyp:

| Kategori | Mätvärden |
| --- | --- |
| Podd | Poddens CPU-förbrukning, Pod-minnesanvändning, Poddens fas (kod), Poddens filsystemsanvändning, Volymkapacitet, Ledigt utrymme på volym, Poddens utnyttjande av minnesgränsen, Poddens utnyttjande av CPU-gränsen, Poddens nätverks-I/O (ackumulerad, båda riktningarna) |
| Nod | Nodens CPU-förbrukning, Nodens allokerbara CPU, Minnesanvändning för nod, Nodens working set för minne, Filsystemsanvändning för nod, Nodens allokerbara minne, Nodens Ready-villkor, Nodens MemoryPressure-villkor, Nodens DiskPressure-villkor, Nodens PIDPressure-villkor, Nodens tillgängliga filsystem, Nodens filsystemskapacitet |
| Container | Containerns omstarter, Containerns omstarter (ökning), Containerns CPU-gräns, Containerns CPU-begäran, Containerns minnesgräns, Containerns minnesbegäran, Container redo, Containerns tillgängliga filsystem, Containerns filsystemskapacitet |
| Arbetsbelastning | Deploymentens tillgängliga repliker, Deploymentens önskade repliker, DaemonSetets önskade noder, DaemonSetets felschemalagda noder, DaemonSetets redo noder, StatefulSetets önskade repliker, StatefulSetets redo repliker, Jobbets misslyckade poddar, Jobbets misslyckade poddar (ökning), Jobbets lyckade poddar |
| HPA | HPA:ns aktuella repliker, HPA:ns önskade repliker, HPA:ns maximala repliker, HPA:ns minimala repliker |
| Kontrollplan | etcd har en ledare, API-serverns pågående förfrågningar, Schemaläggarens väntande poddar |
| Kostnad | Klusterkostnad, Inaktiv kostnad, Arbetsbelastningens kostnad, Arbetsbelastningens kostnadseffektivitet |

> [!NOTE]
> **Poddens CPU-förbrukning** och **Nodens CPU-förbrukning** anges i kärnor, inte procent: `0.18` är 0,18 av en kärna. **Poddens fas (kod)** är en kod (1 Pending, 2 Running, 3 Succeeded, 4 Failed, 5 Unknown) – aggregera den med Maximum eller Minimum, aldrig Summa. Kontrollplansmätvärden kommer bara när agentens insamling från kontrollplanet är påslagen. **Nodens Ready-villkor** är 1 vid Ready, 0 vid NotReady och -1 vid Unknown, vilket är vad en nod som gått ner rapporterar: larma vid mindre än 1. **Containerns omstarter** är containerns löpande omstartsräknare; **Containerns omstarter (ökning)** är det agenten skickar med varje mätning: omstarterna sedan dess förra mätning av containern, så summan över ett fönster är omstarterna i det. Den bär det som **Containerns omstarter** bär, inklusive arbetsbelastningsnamnen för containerns podd, men inte containerns ID, som ändras vid varje omstart. **Jobbets misslyckade poddar** är ett Jobs löpande räknare för misslyckade poddar; **Jobbets misslyckade poddar (ökning)** är det agenten skickar med varje mätning: Jobbets poddar som har misslyckats sedan dess förra mätning av Jobbet, så summan över ett fönster är felen i det. Den bär det som **Jobbets misslyckade poddar** bär: Jobbets namn och namnrymd.

## Övervakningskriterier

### Vad som utvärderas

De här monitorerna utvärderar alltid **Mätvärde** – värdet av den konfigurerade mätvärdesfrågan eller formeln. Kriterieformuläret har ingen väljare för filtertyp; det visar **Mätvärde**, **Aggregering**, **Villkor** och **Tröskel**.

### Aggregeringstyper

| Aggregering | Beskrivning |
| --- | --- |
| Genomsnitt | Genomsnittligt värde över tidsfönstret |
| Summa | Summan av alla värden |
| Maxvärde | Högsta värdet i tidsfönstret |
| Minvärde | Lägsta värdet i tidsfönstret |
| Alla värden | Alla värden måste matcha kriteriet och täcka hela tidsfönstret |
| Minst ett värde | Minst ett värde måste matcha |

### Villkor

Statiska trösklar jämförs med det **Tröskel** du anger: **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med**, **Lika med** och **Inte lika med**. **Inga data** stämmer när frågan inte gav något i fönstret, och **Har data** när den gav något.

Avvikelseidentifiering mot en baslinje behöver ingen tröskel. Välj ett av de här villkoren så visar formuläret i stället **Känslighet** och **Baslinjefönster**:

| Villkor | Matchar när värdet |
| --- | --- |
| **Onormalt hög** | Stiger över det förväntade intervallet |
| **Onormalt låg** | Sjunker under det förväntade intervallet |
| **Avvikande** | Lämnar det förväntade intervallet åt något håll |

Varje mätning jämförs med en baslinje för samma timme i veckan, byggd från **Baslinjefönster** (14 dagar som standard; 28, 60 eller 90 dagar). **Känslighet** anger hur brett det förväntade intervallet är: **Låg (4σ — endast grova avvikelser)**, **Medel (3σ — rekommenderas)**, som är standard, eller **Hög (2σ — brusigare, mycket stabila tjänster)**. Avvikelsevillkor stannar i ett "Learning"-läge och ger inga larm förrän den timmen i veckan har två veckors historik. Den här monitorn filtrerar sina frågor på attribut, så varje fråga, och varje serie i en grupperad fråga, jämförs med sin egen historik, så långt tillbaka som dina metriker sparas. Är det under två veckor stannar en summa, ett antal eller en fråga på ett histogram i det tillståndet för alltid, och allt annat jämförs med alla serier i metriken. En percentil av ett histogram stannar alltid i det tillståndet.

**Om ingen data**, under **Fler fält**, avgör vad som händer när frågan inte returnerar något i fönstret: **Ignore** (standard) matchar inte, **Utlösare** behandlar tystnaden som problemet och **Treat As Zero** jämför en nolla. Tid då OneUptime själv inte tog emot data är aldrig saknade data: en kontroll vars fönster innehåller sådan tid väntar i stället, som [När OneUptime inte tar emot data](/docs/monitor/when-oneuptime-is-not-receiving) förklarar.

## Färdiga larmmallar

Listan under **Vad som ska larmas om** visar de här mallarna, grupperade efter kategori. Varje mall fyller i två kriterier: ett som markerar monitorn som offline och öppnar en incident och ett larm medan villkoret gäller, och ett som tar den online igen när villkoret upphör.

| Mall | Kategori | Utlöses när | Allvarlighetsgrad |
| --- | --- | --- | --- |
| Cluster Stopped Reporting | Tillgänglighet | Inga data kommer från klustrets agent på 10 minuter | Kritisk |
| CrashLoopBackOff Detection | Arbetsbelastning | En container startades om mer än en gång inom 15 minuter och var redo mindre än hälften av dem | Kritisk |
| Pod Stuck in Pending | Schemaläggning | Någon podd är i fasen Pending i varje mätning under ett fönster på 15 minuter | Varning |
| Node Not Ready | Nod | En nod rapporterar NotReady eller slutar rapportera sin status (Unknown) | Kritisk |
| Node Under Pressure | Nod | En nod rapporterar MemoryPressure, DiskPressure eller PIDPressure i 10 minuter | Varning |
| High Node CPU Utilization | Nod | En nods genomsnittliga CPU-användning är över 90 % av dess allokerbara CPU | Varning |
| High Node Memory Utilization | Nod | En nods genomsnittliga working set-minne är över 85 % av dess allokerbara minne | Varning |
| Deployment Replica Mismatch | Arbetsbelastning | En deployment har färre tillgängliga repliker än önskat i 15 minuter | Varning |
| StatefulSet Replica Mismatch | Arbetsbelastning | Ett StatefulSet har färre redo repliker än önskat i 15 minuter | Varning |
| Job Failures | Arbetsbelastning | En podd i ett job misslyckades inom 15 minuter | Varning |
| etcd No Leader | Kontrollplan | etcd har ingen vald ledare | Kritisk |
| API Server Request Saturation | Kontrollplan | API-servern håller 200 eller fler pågående begäranden under hela fönstret | Kritisk |
| Scheduler Backlog | Schemaläggning | Schemaläggarens kö av väntande poddar är inte tom på 5 minuter | Varning |
| High Node Disk Usage | Lagring | En nods filsystem är mer än 85 % fullt | Varning |
| Node Image Disk Almost Full | Lagring | Disken där en nod lagrar sina containeravbildningar är mer än 85 % full | Varning |
| PVC Almost Full | Lagring | Ett persistent volume claim är mer än 90 % fullt | Varning |
| DaemonSet Pods Not Ready | Arbetsbelastning | Ett DaemonSet har noder utan en redo podd från det i 15 minuter | Varning |
| DaemonSet Misscheduled Nodes | Arbetsbelastning | Ett DaemonSet kör poddar på noder som inte längre matchar dess nodselektor, affinitet eller toleranser | Varning |
| High Node CPU Request Commitment | Nod | En nods summerade CPU-förfrågningar från containrar överstiger 90 % av dess allokerbara CPU | Varning |
| High Node Memory Request Commitment | Nod | En nods summerade minnesförfrågningar från containrar överstiger 90 % av dess allokerbara minne | Varning |
| HPA Saturated at Max Replicas | Arbetsbelastning | En HPA som skalats över sin `minReplicas` kör på 90 % eller mer av sin `maxReplicas` | Kritisk |
| Pod Memory Saturating Container Limit | Arbetsbelastning | En podd använder mer än 90 % av sina containrars minnesgräns | Kritisk |
| Pod CPU Saturating Container Limit | Arbetsbelastning | En podd använder mer än 90 % av sina containrars CPU-gräns | Varning |
| Cluster Daily Cost Over Budget | Kostnad | Klustrets kostnad under det senaste dygnet överstiger 100, en budget som du ändrar till din egen | Varning |
| Namespace Daily Cost Over Budget | Kostnad | En namnrymds kostnad under det senaste dygnet överstiger 20, en budget som du ändrar till din egen | Varning |
| High Idle Spend | Kostnad | Mer än 40 % av klustrets kostnad under det senaste dygnet gick till ledig kapacitet | Varning |

Mallar på mätvärden per objekt utvärderar varje nod, podd, deployment, job, DaemonSet eller HPA för sig, så att ett kluster med flera ohälsosamma poddar får en incident per podd i stället för en för hela klustret.

Kostnadsmallarna läser de mätvärden som OneUptime skriver utifrån agentens kostnadsrader per timme, en punkt i timmen, så de summerar det senaste dygnet; deras budgetar anges i klustrets valuta, USD som standard.

**High Node CPU Request Commitment** och **High Node Memory Request Commitment** räknar bara requests från poddar som inte är klara, så som schemaläggaren gör. Klustret fortsätter att rapportera requests från en podd som är Succeeded eller Failed, till exempel från ett avslutat Job, tills podden tas bort: de räknas inte.

**Node Image Disk Almost Full** läser disken som kubelet rapporterar att varje körande container skriver sina egna filer till, eftersom agenten inte själv rapporterar en nods avbildningsdisk. I de vanliga uppläggen är det avbildningsdisken, men inte på varje nod: där en nod lagrar sina avbildningar på sitt rotfilsystem, som de flesta gör, är det rotfilsystemet, så mallen utlöses tillsammans med **High Node Disk Usage**; med kubelets delade avbildningsfilsystem (`KubeletSeparateDiskGC`) är det disken som containrarna skriver till och inte avbildningarnas disk; och en nod utan körande container rapporterar ingenting. Ett klusters rekommendationer erbjuder den när någon nod lagrar sina avbildningar på en egen disk, vilket nodlistan då visar i kolumnen **Avbildningsdisk**; listan under **Vad som ska larmas om** har den för alla kluster. Som standard tar kubelet bort oanvända avbildningar när en disk med avbildningarna är 85 % full och vräker poddar när mindre än 15 % av den är ledig, så den här mallen och **High Node Disk Usage** utlöses vid 85 % och tar monitorn online igen vid 80 %, den nivå som kubelets rensning av avbildningar för ner disken till. På en nod vars avbildningar har en egen disk vräker kubelet poddar efter rotfilsystemet från 90 %, så där utlöses **High Node Disk Usage** innan vräkningen börjar.

**Cluster Stopped Reporting** utlöses när ingenting kommer från klustrets agent på tio minuter: agenten har avinstallerats eller kraschar hela tiden, dess API-nyckel har återkallats, den har tappat sin väg till OneUptime, eller klustrets API-server har slutat svara den. Den återställs när data kommer tillbaka. När data upphör har de andra mallarna inget att jämföra och behåller sin senaste status, så det är den här mallen som säger till.

> [!NOTE]
> **CrashLoopBackOff Detection** summerar `k8s.container.restarts.increase`, som agenten skickar med varje mätning: omstarterna sedan dess förra mätning av containern. Så den räknar varje omstart hur långt det än är mellan mätningarna, den rensas av sig själv när omstarterna upphör, och en podd som skapas på nytt börjar en ny räkning i stället för att läsas som omstarter. En äldre agent skickar inte `k8s.container.restarts.increase`: [uppgradera den](/docs/monitor/kubernetes-agent#uppgradering) först. En monitor som skapades från mallen innan dess läser hur mycket `k8s.container.restarts` växte inom varje minut, och missar därmed ungefär hälften av en kraschloops omstarter: ta bort den och skapa mallen igen.

> [!NOTE]
> **Job Failures** summerar `k8s.job.failed_pods.increase`, som agenten skickar med varje mätning: Jobbets poddar som har misslyckats sedan dess förra mätning av Jobbet. Så den räknar varje fel hur långt det än är mellan mätningarna, den rensas av sig själv när felen upphör, och ett Job som skapas på nytt under samma namn börjar en ny räkning i stället för att läsas som fel. Felen före agentens första mätning av ett Job är där dess räkning börjar, så ett Job som misslyckas inom sin första halvminut och aldrig försöker igen kan passera obemärkt. En äldre agent skickar inte `k8s.job.failed_pods.increase`: [uppgradera den](/docs/monitor/kubernetes-agent#uppgradering) först. En monitor som skapades från mallen innan dess läser hur mycket `k8s.job.failed_pods` växte inom varje minut, och missar därmed ungefär hälften av felen: ta bort den och skapa mallen igen.

### Fånga orsaker, inte bara symtom

Mallarna på nodnivå (High Node CPU Utilization, High Node Memory Utilization, Node Not Ready, Pod Stuck in Pending) utlöses i *slutet* av en kedja av resursutmattning, när klustret redan är försämrat. Tre mallar utlöses i *början* av den, där lösningen oftast finns:

- **Pod Memory Saturating Container Limit** och **Pod CPU Saturating Container Limit** fångar en arbetsbelastning som ligger an mot sina egna gränser. Att passera en minnesgräns ger en omedelbar OOMKill; att passera en CPU-gräns får kärnan att strypa podden, så att den blir långsammare utan att någonsin ge fel. Båda är den vanliga orsaken bakom CrashLoopBackOff och oförklarad latens.
- **HPA Saturated at Max Replicas** fångar en autoskalare utan marginal kvar. En arbetsbelastning vars gränser per podd är för låga stryps eller dödas, vilket blåser upp just det mätvärde som HPA:n skalar på – så autoskalaren fortsätter att lägga till repliker som alla saknar lika mycket, tills den når sitt tak. Att höja gränserna är lösningen; att höja `maxReplicas` gör det värre.

Slå på dem tillsammans i varje namnrymd som kör en autoskalad arbetsbelastning: kombinationen skiljer "behöver verkligen mer kapacitet" från "för lite resurser per podd".

> [!NOTE]
> De två mallarna för poddgränser delar poddens användning med **summan** av dess containrars gränser, så att poddar med sidecars mäts korrekt. Kubelets siffra för poddminne inkluderar sidcache som kan återvinnas, så en filtung arbetsbelastning kan ligga högt i minnesmallen utan att någonsin få OOMKill: läs det som "närmar sig gränsen", inte "på väg att dödas".

## Felsökning

:::details Klustret finns inte i listan Kubernetes-kluster
Kluster registrerar sig själva utifrån agentens data, under det `clusterName` som agenten installerades med. Kontrollera att agentens poddar körs och att klustret finns under **Produkter → Infrastruktur → Kubernetes → Alla kluster**. [Kubernetes-agent (Helm-installation)](/docs/monitor/kubernetes-agent) beskriver installationen och vad du ska kontrollera när inga data kommer.
:::

:::details En kontrollplansmall utlöses aldrig
**etcd No Leader**, **API Server Request Saturation** och **Scheduler Backlog** läser mätvärden som bara agentens insamling från kontrollplanet hämtar. Slå på `controlPlane.enabled` i agentens Helm-värden; den är avstängd som standard. Det läser API-servern. etcd och schemaläggaren körs på kontrollplanets noder, så **etcd No Leader** och **Scheduler Backlog** behöver också `controlPlane.etcd.endpoints` och `controlPlane.scheduler.endpoints` satta till adresser som agentens podd kan nå (se [Aktivera övervakning av kontrollplanet](/docs/telemetry/kubernetes-agent#aktivera-övervakning-av-kontrollplanet)). Hanterade kluster (EKS, GKE, AKS) exponerar inte de här slutpunkterna, så där får de här monitorerna aldrig några data.
:::

:::details En CPU-tröskel utlöses aldrig
**Poddens CPU-förbrukning** och **Nodens CPU-förbrukning** anges i kärnor, inte procent, så en tröskel på `80` betyder 80 kärnor. Ange tröskeln i kärnor, eller utgå från **High Node CPU Utilization** eller **Pod CPU Saturating Container Limit**, som jämför en procentandel.
:::

:::details CrashLoopBackOff Detection utlöstes inte vid en omstart
Mallen utlöses när en container startar om mer än en gång inom 15 minuter medan den var redo mindre än hälften av dem, så en enstaka omstart (eller en container som startade om och kom tillbaka direkt) larmar inte. Den läser `k8s.container.restarts.increase`, som en äldre agent inte skickar: [uppgradera agenten](/docs/monitor/kubernetes-agent#uppgradering). En monitor som skapades från mallen innan dess läser hur mycket `k8s.container.restarts` växte mellan två mätningar i samma minut, och missar omstarterna mellan två minuters mätningar: ta bort den och skapa mallen igen. Om `filters.metrics.include` listar de mätvärden agenten skickar, lägg till `k8s.container.restarts.increase`. En monitor som är avgränsad till en arbetsbelastning behöver också arbetsbelastningsnamnen på `k8s.container.restarts.increase`, som en äldre agent skickar utan dem: [uppgradera agenten](/docs/monitor/kubernetes-agent#uppgradering).
:::

:::details Job Failures utlöstes inte vid ett misslyckat Job
Mallen utlöses när en podd i ett Job misslyckas inom 15 minuter, och rensas femton minuter efter det senaste felet. Den läser `k8s.job.failed_pods.increase`, som en äldre agent inte skickar: [uppgradera agenten](/docs/monitor/kubernetes-agent#uppgradering). En monitor som skapades från mallen innan dess läser hur mycket `k8s.job.failed_pods` växte mellan två mätningar i samma minut, och missar felen mellan två minuters mätningar: ta bort den och skapa mallen igen. Felen före agentens första mätning av ett Job är där dess räkning börjar, så ett Job vars enda podd misslyckas inom sin första halvminut passerar obemärkt. Om `filters.metrics.include` listar de mätvärden agenten skickar, lägg till `k8s.job.failed_pods.increase`. En monitor som är avgränsad till en arbetsbelastning måste namnge själva Jobbet: ett Jobs misslyckade poddar bär dess namn och namnrymd, inte det CronJob som skapade det.
:::

## Nästa steg

:::cards
- [Kubernetes-agent (Helm-installation)](/docs/monitor/kubernetes-agent): Installera, uppgradera och finjustera agenten med Helm.
- [Kubernetes-agent](/docs/telemetry/kubernetes-agent): Namnrymdsfilter, kontrollplansmätvärden, filter för loggallvarlighet och AI-agenten.
- [Metrikövervakning](/docs/monitor/metrics-monitor): Varna på vilket mätvärde som helst, även agentens anpassade mätvärden och eBPF-mätvärden.
- [Incident- och larmmallar](/docs/monitor/incident-alert-templating): Lägg in podden eller noden som passerar gränsen i incidenttitlar.
:::
