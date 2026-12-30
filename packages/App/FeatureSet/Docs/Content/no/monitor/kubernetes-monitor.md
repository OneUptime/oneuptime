# Kubernetes-monitor

En Kubernetes-monitor varsler på målingene som OneUptimes Kubernetes-agent sender fra en klynge: noder, poder, containere, arbeidsbelastninger, autoskalerere og kontrollplanet. Start fra en ferdig varslingsmal, velg én måling, eller skriv din egen spørring, og angi deretter terskelen som åpner et varsel eller en hendelse.

:::cards
- [Installer agenten](/docs/monitor/kubernetes-agent): Én Helm-kommando tar klyngen inn i OneUptime.
- [Opprett monitoren](#opprett-en-kubernetes-monitor): Velg klyngen, og deretter en mal, en måling eller en spørring.
- [Varslingsmaler](#ferdige-varslingsmaler): Tjueseks ferdige varsler, fra en taus klynge til etcd.
- [Kriterier](#overvåkingskriterier): Statiske terskler og avviksdeteksjon.
:::

## Slik fungerer det

Agenten sender klyngens målinger til OneUptime over OTLP, hver merket med klyngens navn (`k8s.cluster.name`, chartets `clusterName`). De første dataene fra et nytt navn registrerer klyngen under **Kubernetes**, og fra da av kan klyngen velges i en Kubernetes-monitor. Hvert minutt spør monitoren etter disse målingene over sitt **Tidsintervall**, aggregerer dem og sammenligner resultatet med kriteriene sine.

```mermaid title="Fra klyngemålinger til en hendelse"
flowchart TB
    agent["Kubernetes-agent"] -->|"OTLP-målinger"| metrics["Klyngemålinger"]
    metrics --> monitor["Kubernetes-monitor"]
    monitor -->|"Kriterier oppfylt"| incident["Varsel eller hendelse"]
```

## Før du begynner

- OneUptimes Kubernetes-agent kjører i klyngen. Se [Kubernetes-agent (Helm-installasjon)](/docs/monitor/kubernetes-agent); klyngen vises under **Kubernetes** noen minutter etter installasjonen.
- For kontrollplanmalene (**etcd No Leader**, **API Server Request Saturation**, **Scheduler Backlog**): agentens innsamling fra kontrollplanet, `controlPlane.enabled`, som leser API-serveren uten videre; etcd og scheduleren trenger i tillegg at endepunktene deres er oppgitt (se [Aktiver overvåking av kontrollplanet](/docs/telemetry/kubernetes-agent#aktiver-overvåking-av-kontrollplanet)). Administrerte klynger (EKS, GKE, AKS) eksponerer ikke disse endepunktene, så der mottar de monitorene aldri data.
- For kostnadsmalene (**Cluster Daily Cost Over Budget**, **Namespace Daily Cost Over Budget**, **High Idle Spend**): agentens kostnadsovervåking, som er av til du slår den på med `--set cost.enabled=true` (se [Kubernetes-kostnadsobserverbarhet](/docs/telemetry/kubernetes-cost)).

## Opprett en Kubernetes-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer** og klikk på **Opprett monitor**. Velg **Kubernetes** under **Flere monitortyper** – eller skriv `k8s` i søkefeltet.

### Velg klyngen

Velg den i **Kubernetes-klynge**. Listen inneholder hver klynge agenten har rapportert fra. Når du har valgt, viser en linje under feltet om det kommer data. **Legg til Kubernetes-klynge** åpner oppsettstrinn med nøklene dine fylt inn, som venter på de første dataene.

### Velg hva som skal overvåkes

En ny monitor starter med **Cluster Stopped Reporting** under **Hva det skal varsles om**; **Endre** velger en annen mal. **Custom Metric** og **Avansert** ligger under **Flere felt**:

| Hvor | Hva du velger |
| --- | --- |
| **Hva det skal varsles om** | En [ferdig varslingsmal](#ferdige-varslingsmaler). Den fyller inn målingen, omfanget, tidsintervallet og kriteriene; du kan fortsatt endre **Tidsintervall**. |
| **Custom Metric** | Én måling fra [målingskatalogen](#målingskatalog), deretter **Ressursomfang**, filtre, **Aggregering** (Gjennomsnitt, Maksimum, Minimum, Sum eller Antall) og **Tidsintervall**. |
| **Avansert** | **Ressursomfang**, filtre og **Tidsintervall**, og dine egne målingsspørringer og formler under **Velg målinger**, med et livediagram over resultatet. |

### Angi kriteriene

Angi når monitoren endrer status, og når den åpner et varsel eller en hendelse – se [Overvåkingskriterier](#overvåkingskriterier). En mal har allerede fylt dem inn: gå gjennom tersklene, alvorlighetsgradene og vaktpolicyene.

### Lagre monitoren

Fullfør skjemaet og lagre. Monitoren vises under **Monitorer**, og statusen følger kriteriene dine fra den første evalueringen.
:::

## Konfigurasjonsalternativer

### Ressursomfang og filtre

**Ressursomfang** angir nivået målingen evalueres på, og avgjør hvilke filtre skjemaet viser. Hvert filter er valgfritt.

| Omfang | Overvåker | Filtre |
| --- | --- | --- |
| Klynge | Hele klyngen | — |
| Navnerom | Ressurser i et navnerom | **Navnerom** |
| Arbeidsbelastning | En deployment, statefulset, daemonset, job eller cronjob | **Navnerom**, **Arbeidslasttype**, **Arbeidslastnavn** |
| Node | En node i klyngen | **Nodenavn** |
| Pod | En pod | **Navnerom**, **Pod-navn** |

Målingene til en container og en pod bærer navnene på arbeidsbelastningene poden hører til (poden til en Deployment bærer navnet på Deploymenten og på dens ReplicaSet), så omfanget Arbeidsbelastning overvåker containerne og podene til den arbeidsbelastningen. En arbeidsbelastnings egne målinger, som de mislykkede podene til en Job, bærer bare navnet på sin egen arbeidsbelastning: avgrens dem til typen til den arbeidsbelastningen.

### Tidsintervall

**Tidsintervall** er vinduet målingsspørringen dekker hver gang monitoren evalueres, fra **Past 1 Minute** opp til **Past 365 Days**. Korte vinduer (1 til 15 minutter) passer til varsling; lengre vinduer jevner ut målinger med mye støy.

### Målingsspørringer og formler

På fanen **Avansert** angir hver spørring en måling, hvordan verdiene aggregeres, og valgfrie attributtfiltre. En **formel** kombinerer spørringer med aritmetikk – malene for nodeutnyttelse deler for eksempel bruken på den allokerbare kapasiteten.

## Målingskatalog

Fanen **Custom Metric** tilbyr disse målingene, gruppert etter ressurstype:

| Kategori | Målinger |
| --- | --- |
| Pod | Podens CPU-forbruk, Pod minnebruk, Podens fase (kode), Podens filsystembruk, Volumkapasitet, Ledig plass på volum, Podens utnyttelse av minnegrensen, Podens utnyttelse av CPU-grensen, Podens nettverks-I/O (akkumulert, begge retninger) |
| Node | Nodens CPU-forbruk, Nodens allokerbare CPU, Node minnebruk, Nodens working set for minne, Node filsystembruk, Nodens allokerbare minne, Nodens Ready-betingelse, Nodens MemoryPressure-betingelse, Nodens DiskPressure-betingelse, Nodens PIDPressure-betingelse, Nodens tilgjengelige filsystem, Nodens filsystemkapasitet |
| Container | Containerens omstarter, Containerens omstarter (økning), Containerens CPU-grense, Containerens CPU-forespørsel, Containerens minnegrense, Containerens minneforespørsel, Container klar, Containerens tilgjengelige filsystem, Containerens filsystemkapasitet |
| Arbeidsbelastning | Deploymentens tilgjengelige replikaer, Deploymentens ønskede replikaer, DaemonSetets ønskede noder, DaemonSetets feilplanlagte noder, DaemonSetets klare noder, StatefulSetets ønskede replikaer, StatefulSetets klare replikaer, Jobbens mislykkede poder, Jobbens mislykkede poder (økning), Jobbens vellykkede poder |
| HPA | HPA-ens gjeldende replikaer, HPA-ens ønskede replikaer, HPA-ens maksimale replikaer, HPA-ens minimale replikaer |
| Kontrollplan | etcd har en leder, API-serverens pågående forespørsler, Planleggerens ventende poder |
| Kostnad | Klyngens kostnad, Inaktiv kostnad, Arbeidsbelastningens kostnad, Arbeidsbelastningens kostnadseffektivitet |

> [!NOTE]
> **Podens CPU-forbruk** og **Nodens CPU-forbruk** er i kjerner, ikke prosent: `0.18` er 0,18 av en kjerne. **Podens fase (kode)** er en kode (1 Pending, 2 Running, 3 Succeeded, 4 Failed, 5 Unknown) – aggreger den med Maksimum eller Minimum, aldri Sum. Kontrollplanmålinger kommer bare når agentens innsamling fra kontrollplanet er slått på. **Nodens Ready-betingelse** er 1 ved Ready, 0 ved NotReady og -1 ved Unknown, som er det en node som har gått ned, rapporterer: varsle ved mindre enn 1. **Containerens omstarter** er containerens løpende omstartteller; **Containerens omstarter (økning)** er det agenten sender med hver måling: omstartene siden dens forrige måling av containeren, så summen over et vindu er omstartene i det. Den bærer det **Containerens omstarter** bærer, også navnene på arbeidsbelastningene til containerens pod, men ikke containerens ID, som endres ved hver omstart. **Jobbens mislykkede poder** er en Jobs løpende teller for mislykkede poder; **Jobbens mislykkede poder (økning)** er det agenten sender med hver måling: Jobbens poder som har mislyktes siden dens forrige måling av Jobben, så summen over et vindu er feilene i det. Den bærer det **Jobbens mislykkede poder** bærer: Jobbens navn og navnerom.

## Overvåkingskriterier

### Hva som evalueres

Disse monitorene evaluerer alltid **Målingsverdi** – verdien av den konfigurerte målingsspørringen eller formelen. Kriterieskjemaet har ingen velger for filtertype; det viser **Måling**, **Aggregering**, **Betingelse** og **Terskel**.

### Aggregeringstyper

| Aggregering | Beskrivelse |
| --- | --- |
| Gjennomsnitt | Gjennomsnittsverdi over tidsvinduet |
| Sum | Summen av alle verdier |
| Maksimumsverdi | Høyeste verdi i tidsvinduet |
| Minimumsverdi | Laveste verdi i tidsvinduet |
| Alle verdier | Alle verdier må samsvare med kriteriet og dekke hele tidsvinduet |
| Minst én verdi | Minst én verdi må samsvare |

### Betingelser

Statiske terskler sammenlignes med **Terskel** du angir: **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik**, **Lik** og **Ikke lik**. **Ingen data** stemmer når spørringen ikke ga noe i vinduet, og **Har data** når den ga noe.

Avviksdeteksjon mot en grunnlinje trenger ingen terskel. Velg en av disse betingelsene, så viser skjemaet i stedet **Følsomhet** og **Grunnlinjevindu**:

| Betingelse | Samsvarer når verdien |
| --- | --- |
| **Unormalt høy** | Stiger over det forventede området |
| **Unormalt lav** | Faller under det forventede området |
| **Avvikende** | Forlater det forventede området i en av retningene |

Hver måling sammenlignes med en grunnlinje for samme time i uken, bygget fra **Grunnlinjevindu** (14 dager som standard; 28, 60 eller 90 dager). **Følsomhet** angir hvor bredt det forventede området er: **Lav (4σ — kun grove avvik)**, **Middels (3σ — anbefalt)**, som er standard, eller **Høy (2σ — mer støy, svært stabile tjenester)**. Avviksbetingelser blir værende i en «Learning»-tilstand og gir ingen varsler før den timen i uken har to ukers historikk. Denne monitoren filtrerer spørringene sine etter attributter, så hver spørring, og hver serie i en gruppert spørring, sammenlignes med sin egen historikk, så langt tilbake som målingene dine beholdes. Er det under to uker, blir en sum, en telling eller en spørring på et histogram værende i den tilstanden for alltid, og alt annet sammenlignes med alle seriene til målingen. En persentil av et histogram blir alltid værende i den tilstanden.

**Hvis ingen data**, under **Flere felt**, avgjør hva som skjer når spørringen ikke returnerer noe i vinduet: **Ignore** (standard) samsvarer ikke, **Utløser** behandler stillheten som problemet, og **Treat As Zero** sammenligner en null. Tid der OneUptime selv ikke mottok data, er aldri manglende data: en kontroll der vinduet inneholder slik tid, venter i stedet, slik [Når OneUptime ikke mottar data](/docs/monitor/when-oneuptime-is-not-receiving) forklarer.

## Ferdige varslingsmaler

Listen under **Hva det skal varsles om** viser disse malene, gruppert etter kategori. Hver fyller inn to kriterier: ett som markerer monitoren som offline og åpner en hendelse og et varsel mens betingelsen gjelder, og ett som setter den tilkoblet igjen når betingelsen opphører.

| Mal | Kategori | Utløses når | Alvorlighetsgrad |
| --- | --- | --- | --- |
| Cluster Stopped Reporting | Tilgjengelighet | Ingen data kommer fra klyngens agent på 10 minutter | Kritisk |
| CrashLoopBackOff Detection | Arbeidsbelastning | En container startet på nytt mer enn én gang innen 15 minutter og var klar mindre enn halvparten av dem | Kritisk |
| Pod Stuck in Pending | Planlegging | En pod er i fasen Pending i hver måling i et vindu på 15 minutter | Advarsel |
| Node Not Ready | Node | En node melder NotReady eller slutter å melde statusen sin (Unknown) | Kritisk |
| Node Under Pressure | Node | En node melder MemoryPressure, DiskPressure eller PIDPressure i 10 minutter | Advarsel |
| High Node CPU Utilization | Node | En nodes gjennomsnittlige CPU-bruk er over 90 % av den allokerbare CPU-en | Advarsel |
| High Node Memory Utilization | Node | En nodes gjennomsnittlige working set-minne er over 85 % av det allokerbare minnet | Advarsel |
| Deployment Replica Mismatch | Arbeidsbelastning | En deployment har færre tilgjengelige replikaer enn ønsket i 15 minutter | Advarsel |
| StatefulSet Replica Mismatch | Arbeidsbelastning | Et StatefulSet har færre klare replikaer enn ønsket i 15 minutter | Advarsel |
| Job Failures | Arbeidsbelastning | En pod i en job mislyktes innen 15 minutter | Advarsel |
| etcd No Leader | Kontrollplan | etcd har ingen valgt leder | Kritisk |
| API Server Request Saturation | Kontrollplan | API-serveren holder 200 eller flere pågående forespørsler i hele vinduet | Kritisk |
| Scheduler Backlog | Planlegging | Schedulerens kø av ventende poder er ikke tom i 5 minutter | Advarsel |
| High Node Disk Usage | Lagring | En nodes filsystem er mer enn 85 % fullt | Advarsel |
| Node Image Disk Almost Full | Lagring | Disken en node lagrer containerimages på, er mer enn 85 % full | Advarsel |
| PVC Almost Full | Lagring | Et persistent volume claim er mer enn 90 % fullt | Advarsel |
| DaemonSet Pods Not Ready | Arbeidsbelastning | Et DaemonSet har noder uten en klar pod fra det i 15 minutter | Advarsel |
| DaemonSet Misscheduled Nodes | Arbeidsbelastning | Et DaemonSet kjører poder på noder som ikke lenger samsvarer med nodeselektoren, affiniteten eller toleransene | Advarsel |
| High Node CPU Request Commitment | Node | En nodes summerte CPU-forespørsler fra containere overstiger 90 % av den allokerbare CPU-en | Advarsel |
| High Node Memory Request Commitment | Node | En nodes summerte minneforespørsler fra containere overstiger 90 % av det allokerbare minnet | Advarsel |
| HPA Saturated at Max Replicas | Arbeidsbelastning | En HPA skalert over sin `minReplicas` kjører på 90 % eller mer av sin `maxReplicas` | Kritisk |
| Pod Memory Saturating Container Limit | Arbeidsbelastning | En pod bruker mer enn 90 % av minnegrensen til containerne sine | Kritisk |
| Pod CPU Saturating Container Limit | Arbeidsbelastning | En pod bruker mer enn 90 % av CPU-grensen til containerne sine | Advarsel |
| Cluster Daily Cost Over Budget | Kostnad | Klyngens kostnad det siste døgnet passerer 100, et budsjett du setter selv | Advarsel |
| Namespace Daily Cost Over Budget | Kostnad | Kostnaden til et navnerom det siste døgnet passerer 20, et budsjett du setter selv | Advarsel |
| High Idle Spend | Kostnad | Mer enn 40 % av klyngens kostnad det siste døgnet gikk til ledig kapasitet | Advarsel |

Maler på målinger per objekt evaluerer hver node, pod, deployment, job, DaemonSet eller HPA for seg, slik at en klynge med flere usunne poder får én hendelse per pod i stedet for én for hele klyngen.

Kostnadsmalene leser målingene OneUptime skriver ut fra agentens kostnadsrader per time, ett punkt i timen, så de summerer det siste døgnet; budsjettene deres er i klyngens valuta, USD som standard.

**High Node CPU Request Commitment** og **High Node Memory Request Commitment** teller bare requests fra pods som ikke er ferdige, slik scheduleren gjør. Klyngen fortsetter å rapportere requests fra en pod som er Succeeded eller Failed, for eksempel fra en ferdig Job, til poden slettes: de telles ikke med.

**Node Image Disk Almost Full** leser disken som kubelet melder at hver kjørende container skriver sine egne filer til, fordi agenten ikke selv melder en nodes image-disk. I de vanlige oppsettene er det image-disken, men ikke på alle noder: der en node lagrer images på rotfilsystemet sitt, slik de fleste gjør, er det rotfilsystemet, så malen utløses sammen med **High Node Disk Usage**; med kubelets delte image-filsystem (`KubeletSeparateDiskGC`) er det disken containerne skriver til, ikke disken til imagene; og en node uten kjørende containere melder ingenting. En klynges anbefalinger tilbyr den når en node lagrer images på sin egen disk, noe nodelisten da viser i kolonnen **Image-disk**; listen under **Hva det skal varsles om** har den for enhver klynge. Som standard sletter kubelet ubrukte images når en disk med images er 85 % full, og kaster ut pods når mindre enn 15 % av den er ledig, så denne malen og **High Node Disk Usage** utløses ved 85 % og setter monitoren tilkoblet igjen ved 80 %, nivået kubelets opprydding av images bringer disken ned til. På en node der imagene har en egen disk, kaster kubelet ut pods etter rotfilsystemet fra 90 %, så der utløses **High Node Disk Usage** før utkastingen begynner.

**Cluster Stopped Reporting** utløses når ingenting kommer fra klyngens agent på ti minutter: agenten ble avinstallert eller krasjer gang på gang, API-nøkkelen dens ble tilbakekalt, den mistet ruten sin til OneUptime, eller klyngens API-server sluttet å svare den. Den løses når data kommer tilbake. Når data stopper, har de andre malene ingenting å sammenligne og beholder sin siste status, så det er denne som sier fra.

> [!NOTE]
> **CrashLoopBackOff Detection** legger sammen `k8s.container.restarts.increase`, som agenten sender med hver måling: omstartene siden dens forrige måling av containeren. Slik teller den hver omstart uansett hvor langt det er mellom målingene, den løser seg selv når omstartene stopper, og en pod som opprettes på nytt, starter en ny telling i stedet for å bli lest som omstarter. En eldre agent sender ikke `k8s.container.restarts.increase`: [oppgrader den](/docs/monitor/kubernetes-agent#oppgradering) først. En monitor som ble opprettet fra malen før det, leser hvor mye `k8s.container.restarts` vokste innenfor hvert minutt, og går dermed glipp av omtrent halvparten av en krasjløkkes omstarter: slett den og opprett malen på nytt.

> [!NOTE]
> **Job Failures** legger sammen `k8s.job.failed_pods.increase`, som agenten sender med hver måling: Jobbens poder som har mislyktes siden dens forrige måling av Jobben. Slik teller den hver feil uansett hvor langt det er mellom målingene, den løser seg selv når feilene stopper, og en Job som opprettes på nytt under samme navn, starter en ny telling i stedet for å bli lest som feil. Feilene før agentens første måling av en Job er der tellingen dens starter, så en Job som mislykkes i sitt første halve minutt og aldri prøver på nytt, kan gå ubemerket hen. En eldre agent sender ikke `k8s.job.failed_pods.increase`: [oppgrader den](/docs/monitor/kubernetes-agent#oppgradering) først. En monitor som ble opprettet fra malen før det, leser hvor mye `k8s.job.failed_pods` vokste innenfor hvert minutt, og går dermed glipp av omtrent halvparten av feilene: slett den og opprett malen på nytt.

### Fang årsaker, ikke bare symptomer

Malene på nodenivå (High Node CPU Utilization, High Node Memory Utilization, Node Not Ready, Pod Stuck in Pending) utløses på *slutten* av en kjede av ressursuttømming, når klyngen allerede er redusert. Tre maler utløses i *starten* av den, der løsningen vanligvis finnes:

- **Pod Memory Saturating Container Limit** og **Pod CPU Saturating Container Limit** fanger en arbeidsbelastning som ligger tett opp mot sine egne grenser. Å krysse en minnegrense gir en umiddelbar OOMKill; å krysse en CPU-grense får kjernen til å strupe poden, så den blir tregere uten noen gang å feile. Begge er den vanlige årsaken bak CrashLoopBackOff og uforklarlig ventetid.
- **HPA Saturated at Max Replicas** fanger en autoskalerer uten mer spillerom. En arbeidsbelastning med for lave grenser per pod blir strupet eller drept, noe som blåser opp nettopp den målingen HPA-en skalerer på – så autoskalereren fortsetter å legge til replikaer som alle mangler like mye, til den når taket sitt. Å heve grensene er løsningen; å heve `maxReplicas` gjør det verre.

Slå dem på sammen i hvert navnerom som kjører en autoskalert arbeidsbelastning: kombinasjonen skiller «trenger virkelig mer kapasitet» fra «for lite ressurser per pod».

> [!NOTE]
> De to podgrensemalene deler podens bruk på **summen** av containernes grenser, slik at poder med sidecars måles riktig. Kubelets tall for podminne inkluderer sidebuffer som kan frigjøres, så en filtung arbeidsbelastning kan ligge høyt på minnemalen uten noen gang å bli OOMKilled: les det som «nærmer seg grensen», ikke «er i ferd med å bli drept».

## Feilsøking

:::details Klyngen står ikke i listen Kubernetes-klynge
Klynger registrerer seg selv fra agentens data, under det `clusterName` agenten ble installert med. Kontroller at agentens poder kjører, og at klyngen står under **Produkter → Infrastruktur → Kubernetes → Alle klynger**. [Kubernetes-agent (Helm-installasjon)](/docs/monitor/kubernetes-agent) dekker installasjonen og hva du skal kontrollere når det ikke kommer data.
:::

:::details En kontrollplanmal utløses aldri
**etcd No Leader**, **API Server Request Saturation** og **Scheduler Backlog** leser målinger som bare agentens innsamling fra kontrollplanet henter. Slå på `controlPlane.enabled` i agentens Helm-verdier; den er av som standard. Det leser API-serveren. etcd og scheduleren kjører på kontrollplannodene, så **etcd No Leader** og **Scheduler Backlog** trenger også `controlPlane.etcd.endpoints` og `controlPlane.scheduler.endpoints` satt til adresser agentens pod kan nå (se [Aktiver overvåking av kontrollplanet](/docs/telemetry/kubernetes-agent#aktiver-overvåking-av-kontrollplanet)). Administrerte klynger (EKS, GKE, AKS) eksponerer ikke disse endepunktene, så på dem mottar disse monitorene aldri data.
:::

:::details En CPU-terskel utløses aldri
**Podens CPU-forbruk** og **Nodens CPU-forbruk** er i kjerner, ikke prosent, så en terskel på `80` betyr 80 kjerner. Angi terskelen i kjerner, eller start fra **High Node CPU Utilization** eller **Pod CPU Saturating Container Limit**, som sammenligner en prosentandel.
:::

:::details CrashLoopBackOff Detection ble ikke utløst ved en omstart
Malen utløses når en container starter på nytt mer enn én gang innen 15 minutter mens den var klar mindre enn halvparten av dem, så én enkelt omstart (eller en container som startet på nytt og kom straks tilbake) varsler ikke. Den leser `k8s.container.restarts.increase`, som en eldre agent ikke sender: [oppgrader agenten](/docs/monitor/kubernetes-agent#oppgradering). En monitor som ble opprettet fra malen før det, leser hvor mye `k8s.container.restarts` vokste mellom to målinger i samme minutt, og går glipp av omstartene mellom målingene i to minutter: slett den og opprett malen på nytt. Hvis `filters.metrics.include` lister opp målingene agenten sender, legg til `k8s.container.restarts.increase`. En monitor som er avgrenset til en arbeidsbelastning, trenger også arbeidsbelastningsnavnene på `k8s.container.restarts.increase`, som en eldre agent sender uten dem: [oppgrader agenten](/docs/monitor/kubernetes-agent#oppgradering).
:::

:::details Job Failures ble ikke utløst ved en mislykket Job
Malen utløses når en pod i en Job mislykkes innen 15 minutter, og løser seg selv femten minutter etter den siste feilen. Den leser `k8s.job.failed_pods.increase`, som en eldre agent ikke sender: [oppgrader agenten](/docs/monitor/kubernetes-agent#oppgradering). En monitor som ble opprettet fra malen før det, leser hvor mye `k8s.job.failed_pods` vokste mellom to målinger i samme minutt, og går glipp av feilene mellom målingene i to minutter: slett den og opprett malen på nytt. Feilene før agentens første måling av en Job er der tellingen dens starter, så en Job der den eneste poden mislykkes i det første halve minuttet, går ubemerket hen. Hvis `filters.metrics.include` lister opp målingene agenten sender, legg til `k8s.job.failed_pods.increase`. En monitor som er avgrenset til en arbeidsbelastning, må nevne selve Jobben: de mislykkede podene til en Job bærer navnet og navnerommet dens, ikke CronJob-en som opprettet den.
:::

## Neste trinn

:::cards
- [Kubernetes-agent (Helm-installasjon)](/docs/monitor/kubernetes-agent): Installer, oppgrader og finjuster agenten med Helm.
- [Kubernetes-agent](/docs/telemetry/kubernetes-agent): Navneromsfiltre, kontrollplanmålinger, filtre for loggalvorlighet og AI-agenten.
- [Målingsmonitor](/docs/monitor/metrics-monitor): Varsle på enhver måling, også agentens egendefinerte målinger og eBPF-målinger.
- [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating): Sett poden eller noden som overskrider grensen, i hendelsestitler.
:::
