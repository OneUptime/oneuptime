# Kubernetes-monitor

En Kubernetes-monitor advarer på de metrikker, som OneUptimes Kubernetes-agent sender fra en klynge: noder, pods, containere, arbejdsbyrder, autoskalere og kontrolplanet. Start fra en færdig advarselsskabelon, vælg en enkelt metrik, eller skriv din egen forespørgsel, og angiv derefter den tærskel, der åbner en advarsel eller en hændelse.

:::cards
- [Installér agenten](/docs/monitor/kubernetes-agent): Én Helm-kommando bringer klyngen ind i OneUptime.
- [Opret monitoren](#opret-en-kubernetes-monitor): Vælg klyngen, og derefter en skabelon, en metrik eller en forespørgsel.
- [Advarselsskabeloner](#færdige-advarselsskabeloner): Seksogtyve færdige advarsler, fra en tavs klynge til etcd.
- [Kriterier](#overvågningskriterier): Statiske tærskler og anomalidetektion.
:::

## Sådan virker det

Agenten sender klyngens metrikker til OneUptime over OTLP, hver mærket med klyngens navn (`k8s.cluster.name`, chartets `clusterName`). De første data fra et nyt navn registrerer klyngen under **Kubernetes**, og fra da af kan klyngen vælges i en Kubernetes-monitor. Hvert minut forespørger monitoren disse metrikker over sit **Tidsinterval**, aggregerer dem og sammenligner resultatet med sine kriterier.

```mermaid title="Fra klyngemetrikker til en hændelse"
flowchart TB
    agent["Kubernetes-agent"] -->|"OTLP-metrikker"| metrics["Klyngemetrikker"]
    metrics --> monitor["Kubernetes-monitor"]
    monitor -->|"Kriterier opfyldt"| incident["Advarsel eller hændelse"]
```

## Før du begynder

- OneUptimes Kubernetes-agent kører i klyngen. Se [Kubernetes-agent (Helm-installation)](/docs/monitor/kubernetes-agent); klyngen vises under **Kubernetes** et par minutter efter installationen.
- Til kontrolplan-skabelonerne (**etcd No Leader**, **API Server Request Saturation**, **Scheduler Backlog**): agentens indsamling fra kontrolplanet, `controlPlane.enabled`, som læser API-serveren med det samme; etcd og scheduleren skal desuden have deres endpoints angivet (se [Slå overvågning af kontrolplanet til](/docs/telemetry/kubernetes-agent#slå-overvågning-af-kontrolplanet-til)). Administrerede klynger (EKS, GKE, AKS) eksponerer ikke disse endpoints, så der modtager de monitorer aldrig data.
- Til omkostningsskabelonerne (**Cluster Daily Cost Over Budget**, **Namespace Daily Cost Over Budget**, **High Idle Spend**): agentens omkostningsovervågning, som er slået fra, indtil du slår den til med `--set cost.enabled=true` (se [Observability for Kubernetes-omkostninger](/docs/telemetry/kubernetes-cost)).

## Opret en Kubernetes-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Vælg **Kubernetes** under **Flere monitortyper** – eller skriv `k8s` i søgefeltet.

### Vælg klyngen

Vælg den i **Kubernetes-klynge**. Listen indeholder hver klynge, agenten har rapporteret fra. Når du har valgt, viser en linje under feltet, om der kommer data. **Tilføj Kubernetes-klynge** åbner opsætningstrin med dine nøgler udfyldt, som venter på de første data.

### Vælg, hvad der skal overvåges

En ny monitor starter med **Cluster Stopped Reporting** under **Hvad der skal advares om**; **Skift** vælger en anden skabelon. **Custom Metric** og **Avanceret** ligger under **Flere felter**:

| Hvor | Hvad du vælger |
| --- | --- |
| **Hvad der skal advares om** | En [færdig advarselsskabelon](#færdige-advarselsskabeloner). Den udfylder metrikken, omfanget, tidsintervallet og kriterierne; du kan stadig ændre **Tidsinterval**. |
| **Custom Metric** | Én metrik fra [metrikkataloget](#metrikkatalog), derefter dens **Ressourceomfang**, filtre, **Aggregering** (Gennemsnit, Maksimum, Minimum, Sum eller Antal) og **Tidsinterval**. |
| **Avanceret** | **Ressourceomfang**, filtre og **Tidsinterval** samt dine egne metrikforespørgsler og formler under **Vælg metrikker**, med et livediagram over resultatet. |

### Angiv kriterierne

Angiv, hvornår monitoren skifter status, og hvornår den åbner en advarsel eller en hændelse – se [Overvågningskriterier](#overvågningskriterier). En skabelon har allerede udfyldt dem: gennemgå tærsklerne, alvorlighederne og vagtpolitikkerne.

### Gem monitoren

Gør formularen færdig, og gem. Monitoren vises under **Monitorer**, og dens status følger dine kriterier fra den første evaluering.
:::

## Konfigurationsmuligheder

### Ressourceomfang og filtre

**Ressourceomfang** angiver det niveau, metrikken evalueres på, og afgør, hvilke filtre formularen viser. Hvert filter er valgfrit.

| Omfang | Overvåger | Filtre |
| --- | --- | --- |
| Klynge | Hele klyngen | — |
| Navnerum | Ressourcer i et navnerum | **Navnerum** |
| Arbejdsbyrde | En deployment, statefulset, daemonset, job eller cronjob | **Navnerum**, **Arbejdsbelastningstype**, **Arbejdsbelastningsnavn** |
| Node | En node i klyngen | **Nodenavn** |
| Pod | En pod | **Navnerum**, **Pod-navn** |

En containers og en pods metrikker bærer navnene på de arbejdsbyrder, poden hører til (en Deployments pod bærer Deploymentens navn og dens ReplicaSets), så omfanget Arbejdsbyrde overvåger den arbejdsbyrdes containere og pods. En arbejdsbyrdes egne metrikker, som et Jobs fejlede pods, bærer kun deres egen arbejdsbyrdes navn: afgræns dem til den arbejdsbyrdes type.

### Tidsinterval

**Tidsinterval** er det vindue, metrikforespørgslen dækker, hver gang monitoren evalueres, fra **Past 1 Minute** op til **Past 365 Days**. Korte vinduer (1 til 15 minutter) passer til advarsler; længere vinduer udjævner støjende metrikker.

### Metrikforespørgsler og formler

På fanen **Avanceret** angiver hver forespørgsel en metrik, hvordan dens værdier aggregeres, og valgfrie attributfiltre. En **formel** kombinerer forespørgsler med aritmetik – skabelonerne for nodeudnyttelse dividerer f.eks. forbruget med den allokerbare kapacitet.

## Metrikkatalog

Fanen **Custom Metric** tilbyder disse metrikker, grupperet efter ressourcetype:

| Kategori | Metrikker |
| --- | --- |
| Pod | Pod'ens CPU-forbrug, Pod-hukommelsesforbrug, Pod'ens fase (kode), Pod'ens filsystemforbrug, Volumenkapacitet, Ledig plads på volumen, Pod'ens udnyttelse af hukommelsesgrænsen, Pod'ens udnyttelse af CPU-grænsen, Pod'ens netværks-I/O (akkumuleret, begge retninger) |
| Node | Nodens CPU-forbrug, Nodens allokerbare CPU, Node-hukommelsesforbrug, Nodens working set for hukommelse, Node-filsystemforbrug, Nodens allokerbare hukommelse, Nodens Ready-betingelse, Nodens MemoryPressure-betingelse, Nodens DiskPressure-betingelse, Nodens PIDPressure-betingelse, Nodens tilgængelige filsystem, Nodens filsystemkapacitet |
| Container | Containerens genstarter, Containerens genstarter (stigning), Containerens CPU-grænse, Containerens CPU-anmodning, Containerens hukommelsesgrænse, Containerens hukommelsesanmodning, Container klar, Containerens tilgængelige filsystem, Containerens filsystemkapacitet |
| Arbejdsbyrde | Deploymentens tilgængelige replikaer, Deploymentens ønskede replikaer, DaemonSettets ønskede noder, DaemonSettets fejlplanlagte noder, DaemonSettets klare noder, StatefulSettets ønskede replikaer, StatefulSettets klare replikaer, Jobbets mislykkede pods, Jobbets mislykkede pods (stigning), Jobbets vellykkede pods |
| HPA | HPA'ens aktuelle replikaer, HPA'ens ønskede replikaer, HPA'ens maksimale replikaer, HPA'ens minimale replikaer |
| Kontrolplan | etcd har en leder, API-serverens igangværende anmodninger, Schedulerens ventende pods |
| Omkostning | Klyngens omkostning, Inaktiv omkostning, Arbejdsbelastningens omkostning, Arbejdsbelastningens omkostningseffektivitet |

> [!NOTE]
> **Pod'ens CPU-forbrug** og **Nodens CPU-forbrug** er i kerner, ikke procent: `0.18` er 0,18 af en kerne. **Pod'ens fase (kode)** er en kode (1 Pending, 2 Running, 3 Succeeded, 4 Failed, 5 Unknown) – aggregér den med Maksimum eller Minimum, aldrig Sum. Kontrolplan-metrikker kommer kun, når agentens indsamling fra kontrolplanet er slået til. **Nodens Ready-betingelse** er 1 ved Ready, 0 ved NotReady og -1 ved Unknown, som er det, en node, der er gået ned, rapporterer: advar ved mindre end 1. **Containerens genstarter** er containerens løbende genstartstæller; **Containerens genstarter (stigning)** er det, agenten sender med hver metrik: genstarterne siden dens forrige metrik af containeren, så summen over et vindue er genstarterne i det. Den bærer det, **Containerens genstarter** bærer, herunder navnene på arbejdsbyrderne for containerens pod, men ikke containerens ID, som skifter ved hver genstart. **Jobbets mislykkede pods** er et Jobs løbende tæller af fejlede pods; **Jobbets mislykkede pods (stigning)** er det, agenten sender med hver metrik: Jobbets pods, der er fejlet siden dens forrige metrik af Jobbet, så summen over et vindue er fejlene i det. Den bærer det, **Jobbets mislykkede pods** bærer: Jobbets navn og navnerum.

## Overvågningskriterier

### Hvad der evalueres

Disse monitorer evaluerer altid **Metrikværdi** – værdien af den konfigurerede metrikforespørgsel eller formel. Kriterieformularen har ingen vælger for filtertype; den viser **Metrik**, **Aggregering**, **Betingelse** og **Tærskel**.

### Aggregeringstyper

| Aggregering | Beskrivelse |
| --- | --- |
| Gennemsnit | Gennemsnitsværdi over tidsvinduet |
| Sum | Summen af alle værdier |
| Maksimumværdi | Højeste værdi i tidsvinduet |
| Minimumværdi | Laveste værdi i tidsvinduet |
| Alle værdier | Alle værdier skal matche kriteriet og dække hele tidsvinduet |
| Vilkårlig værdi | Mindst én værdi skal matche |

### Betingelser

Statiske tærskler sammenlignes med den **Tærskel**, du angiver: **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med**, **Lig med** og **Ikke lig med**. **Har ingen data** passer, når forespørgslen intet sendte i vinduet, og **Har data**, når den sendte noget.

Anomalidetektion mod en baseline kræver ingen tærskel. Vælg en af disse betingelser, så viser formularen i stedet **Følsomhed** og **Baseline-vindue**:

| Betingelse | Matcher, når værdien |
| --- | --- |
| **Unormalt høj** | Stiger over det forventede interval |
| **Unormalt lav** | Falder under det forventede interval |
| **Unormal** | Forlader det forventede interval i en af retningerne |

Hver metrik sammenlignes med en baseline for samme time på ugen, bygget ud fra **Baseline-vindue** (som standard 14 dage; 28, 60 eller 90 dage). **Følsomhed** angiver, hvor bredt det forventede interval er: **Lav (4σ — kun grove afvigelser)**, **Mellem (3σ — anbefalet)**, som er standard, eller **Høj (2σ — mere støjende, meget stabile tjenester)**. Anomalibetingelser forbliver i en "Learning"-tilstand og giver ingen advarsler, før den time på ugen har to ugers historik. Denne monitor filtrerer sine forespørgsler efter attributter, så hver forespørgsel, og hver serie i en grupperet forespørgsel, sammenlignes med sin egen historik, så langt tilbage som dine metrikker gemmes. Er det under to uger, forbliver en sum, en optælling eller en forespørgsel på et histogram i den tilstand for altid, og alt andet sammenlignes med alle metrikkens serier. En percentil af et histogram forbliver altid i den tilstand.

**Hvis ingen data**, under **Flere felter**, afgør, hvad der sker, når forespørgslen intet returnerer i vinduet: **Ignore** (standard) matcher ikke, **Trigger** behandler stilheden som problemet, og **Treat As Zero** sammenligner et nul. Tid, hvor OneUptime selv ikke modtog data, er aldrig manglende data: en kontrol, hvis vindue indeholder sådan tid, venter i stedet, som [Når OneUptime ikke modtager data](/docs/monitor/when-oneuptime-is-not-receiving) forklarer.

## Færdige advarselsskabeloner

Listen under **Hvad der skal advares om** viser disse skabeloner, grupperet efter kategori. Hver udfylder to kriterier: et, der markerer monitoren som offline og åbner en hændelse og en advarsel, mens betingelsen gælder, og et, der bringer den online igen, når betingelsen ophører.

| Skabelon | Kategori | Udløses, når | Alvorlighed |
| --- | --- | --- | --- |
| Cluster Stopped Reporting | Tilgængelighed | Der kommer ingen data fra klyngens agent i 10 minutter | Kritisk |
| CrashLoopBackOff Detection | Arbejdsbyrde | En container genstartede mere end én gang inden for 15 minutter og var klar i mindre end halvdelen af dem | Kritisk |
| Pod Stuck in Pending | Planlægning | En pod er i fasen Pending i hver måling i et vindue på 15 minutter | Advarsel |
| Node Not Ready | Node | En node melder NotReady eller holder op med at melde sin status (Unknown) | Kritisk |
| Node Under Pressure | Node | En node melder MemoryPressure, DiskPressure eller PIDPressure i 10 minutter | Advarsel |
| High Node CPU Utilization | Node | En nodes gennemsnitlige CPU-forbrug er over 90 % af dens allokerbare CPU | Advarsel |
| High Node Memory Utilization | Node | En nodes gennemsnitlige working set-hukommelse er over 85 % af dens allokerbare hukommelse | Advarsel |
| Deployment Replica Mismatch | Arbejdsbyrde | En deployment har færre tilgængelige replikaer end ønsket i 15 minutter | Advarsel |
| StatefulSet Replica Mismatch | Arbejdsbyrde | Et StatefulSet har færre klare replikaer end ønsket i 15 minutter | Advarsel |
| Job Failures | Arbejdsbyrde | En pod i et job fejlede inden for 15 minutter | Advarsel |
| etcd No Leader | Kontrolplan | etcd har ingen valgt leder | Kritisk |
| API Server Request Saturation | Kontrolplan | API-serveren holder 200 eller flere igangværende forespørgsler i hele vinduet | Kritisk |
| Scheduler Backlog | Planlægning | Schedulerens kø af ventende pods er ikke tom i 5 minutter | Advarsel |
| High Node Disk Usage | Lagerplads | En nodes filsystem er mere end 85 % fuldt | Advarsel |
| Node Image Disk Almost Full | Lagerplads | Den disk, en node opbevarer sine containerimages på, er mere end 85 % fuld | Advarsel |
| PVC Almost Full | Lagerplads | Et persistent volume claim er mere end 90 % fuldt | Advarsel |
| DaemonSet Pods Not Ready | Arbejdsbyrde | Et DaemonSet har noder uden en klar pod fra det i 15 minutter | Advarsel |
| DaemonSet Misscheduled Nodes | Arbejdsbyrde | Et DaemonSet kører pods på noder, der ikke længere matcher dets nodeselector, affinitet eller tolerationer | Advarsel |
| High Node CPU Request Commitment | Node | En nodes samlede CPU-requests fra containere overstiger 90 % af dens allokerbare CPU | Advarsel |
| High Node Memory Request Commitment | Node | En nodes samlede hukommelses-requests fra containere overstiger 90 % af dens allokerbare hukommelse | Advarsel |
| HPA Saturated at Max Replicas | Arbejdsbyrde | En HPA, der er skaleret over sin `minReplicas`, kører på 90 % eller mere af sin `maxReplicas` | Kritisk |
| Pod Memory Saturating Container Limit | Arbejdsbyrde | En pod bruger mere end 90 % af sine containeres hukommelsesgrænse | Kritisk |
| Pod CPU Saturating Container Limit | Arbejdsbyrde | En pod bruger mere end 90 % af sine containeres CPU-grænse | Advarsel |
| Cluster Daily Cost Over Budget | Omkostning | Klyngens omkostning over det seneste døgn overstiger 100, et budget, du selv skal sætte | Advarsel |
| Namespace Daily Cost Over Budget | Omkostning | Et navnerums omkostning over det seneste døgn overstiger 20, et budget, du selv skal sætte | Advarsel |
| High Idle Spend | Omkostning | Mere end 40 % af klyngens omkostning over det seneste døgn gik til tomgangskapacitet | Advarsel |

Skabeloner på metrikker pr. objekt evaluerer hver node, pod, deployment, job, DaemonSet eller HPA for sig, så en klynge med flere usunde pods får en hændelse pr. pod i stedet for én for hele klyngen.

Omkostningsskabelonerne læser de metrikker, OneUptime skriver ud fra agentens timevise omkostningsrækker, ét punkt i timen, så de lægger det seneste døgn sammen; deres budgetter er i klyngens valuta, USD som standard.

**High Node CPU Request Commitment** og **High Node Memory Request Commitment** tæller kun requests fra pods, der ikke er færdige, sådan som scheduleren gør. Klyngen bliver ved med at rapportere requests fra en pod, der er Succeeded eller Failed, for eksempel fra et færdigt Job, indtil poden slettes: de tælles ikke med.

**Node Image Disk Almost Full** læser den disk, som kubelet melder, at hver kørende container skriver sine egne filer på, fordi agenten ikke selv melder en nodes image-disk. Det er image-disken i de almindelige opsætninger, men ikke på alle noder: hvor en node opbevarer sine images på sit rodfilsystem, som de fleste gør, er det rodfilsystemet, så skabelonen udløses sammen med **High Node Disk Usage**; med kubelets opdelte image-filsystem (`KubeletSeparateDiskGC`) er det den disk, containerne skriver til, og ikke imagenes disk; og en node uden kørende containere melder intet. En klynges anbefalinger tilbyder den, når en node opbevarer sine images på sin egen disk, hvilket nodelisten så viser i kolonnen **Image-disk**; listen under **Hvad der skal advares om** har den for enhver klynge. Som standard sletter kubelet ubrugte images, når en disk med images er 85 % fuld, og smider pods ud, når under 15 % af den er ledig, så denne skabelon og **High Node Disk Usage** udløses ved 85 % og kommer online igen ved 80 %, det niveau, som kubelets oprydning af images bringer disken ned på. På en node, hvis images har deres egen disk, smider kubelet pods ud efter rodfilsystemet fra 90 %, så dér udløses **High Node Disk Usage**, før udsmidningen begynder.

**Cluster Stopped Reporting** udløses, når der ikke kommer noget fra klyngens agent i ti minutter: agenten er afinstalleret eller går ned igen og igen, dens API-nøgle er tilbagekaldt, den har mistet sin rute til OneUptime, eller klyngens API-server er holdt op med at svare den. Den løser sig selv, når data kommer tilbage. Når data stopper, har de andre skabeloner intet at sammenligne og beholder deres seneste status, så det er denne skabelon, der giver dig besked.

> [!NOTE]
> **CrashLoopBackOff Detection** lægger `k8s.container.restarts.increase` sammen, som agenten sender med hver måling: genstarterne siden dens forrige måling af containeren. Så den tæller hver genstart, uanset hvor langt der er mellem målingerne, den rydder af sig selv, når genstarterne stopper, og en pod, der genskabes, starter en ny tælling i stedet for at blive læst som genstarter. En ældre agent sender ikke `k8s.container.restarts.increase`: [opgradér den](/docs/monitor/kubernetes-agent#opgradering) først. En monitor, der blev oprettet fra skabelonen før da, læser, hvor meget `k8s.container.restarts` voksede inden for hvert minut, og overser derfor omkring halvdelen af et crash loops genstarter: slet den, og opret skabelonen igen.

> [!NOTE]
> **Job Failures** lægger `k8s.job.failed_pods.increase` sammen, som agenten sender med hver måling: Jobbets pods, der er fejlet siden dens forrige måling af Jobbet. Så den tæller hver fejl, uanset hvor langt der er mellem målingerne, den rydder af sig selv, når fejlene stopper, og et Job, der genskabes under samme navn, starter en ny tælling i stedet for at blive læst som fejl. Fejlene før agentens første måling af et Job er dér, hvor dets tælling starter, så et Job, der fejler i sit første halve minut og aldrig prøver igen, kan gå ubemærket hen. En ældre agent sender ikke `k8s.job.failed_pods.increase`: [opgradér den](/docs/monitor/kubernetes-agent#opgradering) først. En monitor, der blev oprettet fra skabelonen før da, læser, hvor meget `k8s.job.failed_pods` voksede inden for hvert minut, og overser derfor omkring halvdelen af fejlene: slet den, og opret skabelonen igen.

### Fang årsager, ikke kun symptomer

Skabelonerne på nodeniveau (High Node CPU Utilization, High Node Memory Utilization, Node Not Ready, Pod Stuck in Pending) udløses i *slutningen* af en kæde af ressourceudtømning, når klyngen allerede er forringet. Tre skabeloner udløses i *starten* af den, hvor løsningen som regel findes:

- **Pod Memory Saturating Container Limit** og **Pod CPU Saturating Container Limit** fanger en arbejdsbyrde, der ligger op ad sine egne grænser. At krydse en hukommelsesgrænse betyder en øjeblikkelig OOMKill; at krydse en CPU-grænse får kernen til at drosle poden, så den bliver langsommere uden nogensinde at fejle. Begge er den sædvanlige årsag bag CrashLoopBackOff og uforklaret latens.
- **HPA Saturated at Max Replicas** fanger en autoskalering uden mere luft. En arbejdsbyrde, hvis grænser pr. pod er for lave, bliver droslet eller dræbt, hvilket puster netop den metrik op, som HPA'en skalerer på – så autoskaleringen bliver ved med at tilføje replikaer, der hver især mangler lige så meget, indtil den rammer sit loft. At hæve grænserne er løsningen; at hæve `maxReplicas` gør det værre.

Slå dem til sammen i ethvert navnerum, der kører en autoskaleret arbejdsbyrde: kombinationen skelner "har reelt brug for mere kapacitet" fra "for få ressourcer pr. pod".

> [!NOTE]
> De to pod-grænseskabeloner dividerer podens forbrug med **summen** af dens containeres grænser, så pods med sidecars måles korrekt. Kubelets tal for podhukommelse omfatter genindvindelig sidecache, så en filtung arbejdsbyrde kan ligge højt på hukommelsesskabelonen uden nogensinde at blive OOMKilled: læs det som "nærmer sig grænsen", ikke "er ved at blive dræbt".

## Fejlfinding

:::details Klyngen er ikke på listen Kubernetes-klynge
Klynger registrerer sig selv ud fra agentens data under det `clusterName`, agenten blev installeret med. Kontrollér, at agentens pods kører, og at klyngen står under **Produkter → Infrastruktur → Kubernetes → Alle klynger**. [Kubernetes-agent (Helm-installation)](/docs/monitor/kubernetes-agent) dækker installationen, og hvad du skal kontrollere, når der ikke kommer data.
:::

:::details En kontrolplan-skabelon udløses aldrig
**etcd No Leader**, **API Server Request Saturation** og **Scheduler Backlog** læser metrikker, som kun agentens indsamling fra kontrolplanet henter. Slå `controlPlane.enabled` til i agentens Helm-værdier; den er slået fra som standard. Det læser API-serveren. etcd og scheduleren kører på kontrolplanets noder, så **etcd No Leader** og **Scheduler Backlog** kræver også `controlPlane.etcd.endpoints` og `controlPlane.scheduler.endpoints` sat til adresser, som agentens pod kan nå (se [Slå overvågning af kontrolplanet til](/docs/telemetry/kubernetes-agent#slå-overvågning-af-kontrolplanet-til)). Administrerede klynger (EKS, GKE, AKS) eksponerer ikke disse endpoints, så på dem modtager disse monitorer aldrig data.
:::

:::details En CPU-tærskel udløses aldrig
**Pod'ens CPU-forbrug** og **Nodens CPU-forbrug** er i kerner, ikke procent, så en tærskel på `80` betyder 80 kerner. Angiv tærsklen i kerner, eller start fra **High Node CPU Utilization** eller **Pod CPU Saturating Container Limit**, som sammenligner en procentdel.
:::

:::details CrashLoopBackOff Detection udløstes ikke ved en genstart
Skabelonen udløses, når en container genstarter mere end én gang inden for 15 minutter, mens den var klar i mindre end halvdelen af dem, så en enkelt genstart (eller en container, der genstartede og straks kom tilbage) sender ingen besked. Den læser `k8s.container.restarts.increase`, som en ældre agent ikke sender: [opgradér agenten](/docs/monitor/kubernetes-agent#opgradering). En monitor, der blev oprettet fra skabelonen før da, læser, hvor meget `k8s.container.restarts` voksede mellem to metrikker i samme minut, og overser genstarterne mellem to minutters metrikker: slet den, og opret skabelonen igen. Hvis `filters.metrics.include` angiver de metrikker, agenten sender, så føj `k8s.container.restarts.increase` til listen. En monitor, der er afgrænset til en arbejdsbyrde, skal også have arbejdsbyrdenavnene på `k8s.container.restarts.increase`, som en ældre agent sender uden dem: [opgradér agenten](/docs/monitor/kubernetes-agent#opgradering).
:::

:::details Job Failures udløstes ikke ved et fejlet Job
Skabelonen udløses, når en pod i et Job fejler inden for 15 minutter, og rydder sig selv femten minutter efter den sidste fejl. Den læser `k8s.job.failed_pods.increase`, som en ældre agent ikke sender: [opgradér agenten](/docs/monitor/kubernetes-agent#opgradering). En monitor, der blev oprettet fra skabelonen før da, læser, hvor meget `k8s.job.failed_pods` voksede mellem to metrikker i samme minut, og overser fejlene mellem to minutters metrikker: slet den, og opret skabelonen igen. Fejlene før agentens første metrik af et Job er dér, hvor dets tælling starter, så et Job, hvis eneste pod fejler i dets første halve minut, går ubemærket hen. Hvis `filters.metrics.include` angiver de metrikker, agenten sender, så føj `k8s.job.failed_pods.increase` til listen. En monitor, der er afgrænset til en arbejdsbyrde, skal nævne selve Jobbet: et Jobs fejlede pods bærer dets navn og navnerum, ikke den CronJob, der oprettede det.
:::

## Næste trin

:::cards
- [Kubernetes-agent (Helm-installation)](/docs/monitor/kubernetes-agent): Installér, opgradér og finjustér agenten med Helm.
- [Kubernetes-agent](/docs/telemetry/kubernetes-agent): Navnerumsfiltre, kontrolplan-metrikker, filtre for logalvorlighed og AI-agenten.
- [Metrik-monitor](/docs/monitor/metrics-monitor): Advar på enhver metrik, også agentens brugerdefinerede metrikker og eBPF-metrikker.
- [Hændelse- og advarselsskabeloner](/docs/monitor/incident-alert-templating): Sæt den pod eller node, der overskrider grænsen, i hændelsestitler.
:::
