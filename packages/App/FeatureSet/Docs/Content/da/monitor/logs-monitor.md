# Log-monitor

En log-monitor tæller inden for et tidsvindue de logs, dine tjenester sender til OneUptime, som matcher dine filtre (tekst, alvorlighed, tjeneste, attributter). Når antallet opfylder dine kriterier, ændrer den monitorens status, opretter en advarsel eller erklærer en hændelse. Brug den til at opdage en stigning i fejl, en bestemt fejlmeddelelse eller en tjeneste, der er holdt op med at logge.

:::cards
- [Opret monitoren](#opret-en-log-monitor): Vælg, hvilke logs der tælles, og hvornår du får en advarsel.
- [Sådan evalueres den](#sådan-evalueres-den): Tidsvinduet, optællingen og cyklussen på ét minut.
- [Kriterier](#kriterier): Tærskler, anomalidetektion og standardværdierne.
- [Advarsler pr. gruppe](#advarsler-pr-gruppe-group-by): Én advarsel pr. tunnel, bruger eller interface.
:::

## Sådan virker det

```mermaid title="Hvert minut tæller og tjekker en log-monitor"
flowchart TB
    App["Dine tjenester"] -->|OpenTelemetry| Store[("Logs i OneUptime")]
    Store --> Count["Tæl matchende logs<br/>i tidsvinduet"]
    Count --> Check{"Kriterier opfyldt?"}
    Check -->|"Første match"| Act["Skift status,<br/>advarsel eller hændelse"]
    Check -->|Ingen| Default["Standardstatus"]
```

Hvert minut tæller OneUptime de logs, der matcher monitorens filtre og er skrevet inden for dens tidsvindue. Det sammenligner antallet med monitorens kriterier fra top til bund, og det første kriterium, der matcher, afgør, hvad der sker. Når intet matcher, går monitoren tilbage til sin standardstatus.

## Før du starter

- Dine tjenester sender logs til OneUptime via OpenTelemetry (eller en anden logkilde, som OneUptime indlæser). Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- For at filtrere eller gruppere på en værdi inde i loglinjen, såsom navnet på en tunnel eller en bruger, gør du den først til en attribut med en [logpipeline](/docs/telemetry/log-pipelines).

## Opret en log-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Eller søg i log-explorer efter de logs, du vil have besked om, og klik på **Opret monitor** (klokken) i dens værktøjslinje: den nye monitor holder fra starten øje med explorerens søgning, alvorligheder, tjenester og attributter. En tjenestes fane **Protokoller** har den samme knap, og dens monitor holder øje med den tjeneste.

### Vælg Logs

Under **Monitortype** klikker du på **Flere monitortyper** og vælger **Protokoller** under **Telemetri**, eller du skriver `logs` i søgefeltet. Angiv et **Navn**, og klik derefter på **Næste**.

### Vælg, hvad monitoren skal fortælle dig om

Under **Hvad skal denne monitor fortælle dig om?** vælger du **For mange fejl**, **En besked dukker op** eller **Logs udebliver**. Hvert valg udfylder de logs, der skal holdes øje med, og reglen, som du kan ændre længere nede. Vælg **Noget andet** for selv at sætte dem op.

### Vælg de logs, der skal tælles

I **Logs at holde øje med** angiver du **Logalvorlighed** og **Beskeden indeholder**. Et filter, du lader stå tomt, matcher alle logs. **Matchende logs** under filtrene viser de logs, de matcher lige nu.

### Indsnævr dem (valgfrit)

Åbn **Flere felter** for at filtrere efter telemetritjeneste, infrastrukturentitet eller attribut. Vil du have én advarsel pr. tunnel, bruger eller interface i stedet for én for hele monitoren, så tilføj attributten under **Gruppér efter attributter** (se [Advarsler pr. gruppe](#advarsler-pr-gruppe-group-by)).

### Sig, hvornår der skal advares

I **Hvornår der advares** vælger du en **Betingelse**, **Antal logs** og et **Tidsvindue**. Sætningen under dem gentager reglen med almindelige ord. Diagrammet under den tæller de matchende logs i hvert vindue over de seneste timer, tegner reglens tal som en linje og fortæller, hvor ofte reglen ville have advaret. Dens knap foreslår et tal, som reglen ikke ville have overskredet i den periode.

### Vælg, hvad der sker

I **Hvad der sker** vælger du **Opret en advarsel**, **Erklær en hændelse** eller **Begge**, og giver den en titel og en alvorlighed. Mens reglen matcher, viser monitoren statussen under **Flere felter**; når den holder op med at matche, går monitoren tilbage til sin standardstatus, og advarslen eller hændelsen løser sig selv.

### Opret monitoren

Klik på **Opret monitor**. Monitoren åbner på sin side **Oversigt**, og dens første evaluering kører inden for et minut.
:::

## Hvad den forespørger

| Felt | Hvad det matcher | Standard |
| --- | --- | --- |
| **Logalvorlighed** | Logs med en af de valgte alvorligheder. | Tom: alle alvorligheder |
| **Beskeden indeholder** | Logs, hvis brødtekst indeholder denne tekst, uden forskel på store og små bogstaver. | Tom: alle logs |
| **Tidsvindue** (i **Hvornår der advares**) | Logs fra de seneste 5 sekunder op til de seneste 24 timer. | **Seneste 5 minutter** |
| **Gruppér efter attributter** | Intet filter: tæller hver kombination af disse attributters værdier for sig. | Tom: én optælling |
| **Løst af attributter** | Intet filter: den log, der løser en gruppe. Vises, så snart **Gruppér efter attributter** har en attribut; se [Løst af en log](#løst-af-en-log). | Tom: en gruppe løses, når dens logs stopper |
| **Filtrer efter tjeneste** (under **Flere felter**) | Logs fra en af de valgte tjenester. | Tom: alle tjenester |
| **Filtrér efter infrastrukturenhed** (under **Flere felter**) | Logs fra en af de valgte værter, pods, containere og andre entiteter. | Tom: alle entiteter |
| **Filtrér efter attributter** (under **Flere felter**) | Logs, hvis attributter opfylder alle betingelser. Hver betingelse har sin egen operator, såsom "er lig med" eller "indeholder". | Tom: ingen betingelse |

Alle de filtre, du angiver, skal matche, før en log tælles.

### Logalvorlighed

Hver log gemmes med en af syv alvorligheder. For logs fra OpenTelemetry kommer den fra loggens alvorlighedsnummer, så vælg efter alvorlighed og ikke efter den tekst, din logger skrev:

| Alvorlighed | OpenTelemetrys alvorlighedsnumre |
| --- | --- |
| **Spor** | 1–4 |
| **Fejlfinding** | 5–8 |
| **Information** | 9–12 |
| **Advarsel** | 13–16 |
| **Fejl** | 17–20 |
| **Fatal** | 21–24 |
| **Uspecificeret** | Alt andet |

En log uden alvorlighedsnummer får sin alvorlighed fra sin alvorlighedstekst, uanset store og små bogstaver: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` og `FATAL`, deres nummererede trin som `WARN2` og stavemåder som `warning`, `notice`, `critical` og `emerg`. Al anden tekst efterlader alvorligheden uspecificeret.

## Sådan evalueres den

- **Hvert minut.** En log-monitor tjekkes ikke af sonder, så den har intet interval at angive og ingen side **Sonder og interval**.
- **Ét tal pr. evaluering.** Monitoren tæller de logs, der matcher alle filtre og er skrevet inden for **Tidsvindue** før evalueringen. Med **Seneste 5 minutter** kigger hver evaluering fem minutter tilbage, så vinduerne for på hinanden følgende evalueringer overlapper.
- **Ingen logs er et antal på 0.** En tjeneste, der holder op med at logge, giver 0, og det er det, **Logs udebliver** leder efter.
- **OneUptimes egen nedetid er ikke stilhed.** Så længe tidsvinduet rummer tid, hvor OneUptime selv ikke modtog data (det genstartede, blev opgraderet eller indhentede et efterslæb), venter tjekket: statussen ændres ikke, og ingen hændelse eller advarsel åbnes eller løses. Se [Når OneUptime ikke modtager data](/docs/monitor/when-oneuptime-is-not-receiving).
- **Kriterier fra top til bund.** Det første kriterium, der matcher, afgør det, så sæt det alvorligste øverst. En grupperet monitor fungerer anderledes: den tjekker alle kriterier for hver gruppe (se [Evalueringen af kriterier er anderledes](#evalueringen-af-kriterier-er-anderledes)).

Hver statusændring registreres med sin årsag på monitorens **Statustidslinje**.

## Kriterier

En log-monitors kriterier har én **Filtertype**: **Antal logs**, antallet af logs, der matchede i vinduet. **Hvornår der advares** opretter ét kriterium, hvis **Betingelse** er **Mere end**, **Mindst**, **Færre end**, **Højst**, **Præcis**, **Usædvanligt høj**, **Usædvanligt lav** eller **Usædvanligt høj eller lav**. For flere kriterier, eller ét med mere end ét filter, klikker du på **Rediger som egne kriterier** under **Flere felter** i **Hvad der sker**: hvert kriterium der har en **Filterbetingelse** og, for en tærskelbetingelse, en **Værdi**.

| Filterbetingelse | Matcher, når antallet af logs er… |
| --- | --- |
| **Større end** | over værdien |
| **Større end eller lig med** | lig med værdien eller derover |
| **Mindre end** | under værdien |
| **Mindre end eller lig med** | lig med værdien eller derunder |
| **Lig med** | præcis værdien |
| **Unormalt høj** | over det forventede interval for denne time på ugen |
| **Unormalt lav** | under det interval |
| **Unormal** | uden for det interval, i begge retninger |

Anomalibetingelserne har ingen **Værdi**. Vælg en **Følsomhed** (Lav, Middel, som er standard, eller Høj) og, i de egne kriterier, et **Baseline-vindue** på 14 (standard), 28, 60 eller 90 dage. OneUptime omregner antallet til en rate pr. minut og sammenligner den med vinduer af samme længde omkring samme tidspunkt i tidligere uger, så langt tilbage som **Baseline-vindue** rækker; det, der sker nu, indgår aldrig i sammenligningen. Baselinen tæller med alle monitorens filtre, også dens tekst- og attributfiltre. En monitor med et af dem har brug for mere end to ugers gemte logs: gemmes de kortere, bliver kriteriet ved med at lære og udløses aldrig. Minutter uden logs tæller også med, så en tjeneste, der ofte er stille, ikke regnes for usædvanligt lav, fordi den er stille. Et vindue regnes kun for usædvanligt højt i forhold til de vinduer, der indeholdt logs, og kun med mindst 20, 10 eller 5 logs ved følsomheden Lav, Middel eller Høj, så hverken et jobs sædvanlige udbrud eller en stille tjenestes første få linjer udløser det. Indtil monitorens tjenester har to ugers historik, er kriteriet stadig ved at lære og udløses ikke.

En log-monitor, der er oprettet i Opret monitor, starter med reglen for det, du valgte under **Hvad skal denne monitor fortælle dig om?**:

| Valg | Regel | Hvad der sker |
| --- | --- | --- |
| **For mange fejl** | **Logalvorlighed** **Fejl** og **Fatal**, **Mere end** `10` i **Seneste 5 minutter** | Opretter en advarsel, som løser sig selv |
| **En besked dukker op** | **Mere end** `0` i **Seneste 5 minutter** | Opretter en advarsel, som løser sig selv |
| **Logs udebliver** | **Præcis** `0` i **Seneste 10 minutter** | Erklærer en hændelse, som løser sig selv |

En log-monitor, der er oprettet via API'et eller Terraform, har kun de kriterier, du giver den. Uden kriterier bliver den aldrig vurderet og forbliver i den status, den startede i. Disse to er en begyndelse:

| Kriterium | Filter | Effekt |
| --- | --- | --- |
| Check if … is offline | **Antal logs** **Lig med** `0` | Sætter monitoren offline og erklærer en hændelse, der løses automatisk |
| Check if … is online | **Antal logs** **Større end** `0` | Sætter monitoren online |

## Gennemgået eksempel: en stigning i fejl

Du vil have en hændelse, når checkout-tjenesten logger mere end 50 fejl på fem minutter:

- **Logalvorlighed**: **Fejl**
- **Tidsvindue**: **Seneste 5 minutter**
- **Filtrer efter tjeneste**: `checkout`
- **Hvornår der advares**: **Mere end** `50`
- **Hvad der sker**: **Erklær en hændelse**

Fire evalueringer i træk:

| Tid | Fejllogs de seneste 5 minutter | Matcher reglen? | Hvad der sker |
| --- | --- | --- | --- |
| 10:00 | 12 | Nej | Monitoren er online. |
| 10:01 | 64 | Ja | Monitoren går offline, og der erklæres en hændelse. |
| 10:02 | 81 | Ja | Forbliver offline. Hændelsen er allerede åben, så der erklæres ikke en til. |
| 10:06 | 9 | Nej | Monitoren er online igen, og hændelsen løser sig selv, fordi **Løs hændelse automatisk** er slået til. |

Fordi vinduerne overlapper, holder én byge af fejl antallet højt i op til fem minutter, efter at den er slut. Brug et kortere vindue til en monitor, der skal komme sig hurtigere.

## Advarsler pr. gruppe (Group By)

**Gruppér efter attributter** deler en log-monitors optælling op i én optælling pr. særskilt kombination af attributværdier (én pr. IPsec-tunnel, pr. VPN-bruger, pr. firewall-interface) og evaluerer kriterierne for hver gruppe for sig. Det er logmodstykket til en metrik-monitors [Group By](/docs/monitor/metrics-monitor#advarsler-pr-serie-group-by).

### Én advarsel pr. gruppe

Uden Group By er en monitor, der holder øje med afsluttede IPsec-tunneler, én samlet optælling for hele monitoren og giver **én advarsel for hele monitoren**. Mens den advarsel er åben, giver det intet nyt, at en anden tunnel går ned: monitoren advarer allerede.

Med Group By på tunnelnavnet åbner afslutningen af tunnelen `HQ-Branch1` sin egen advarsel, og afslutningen af tunnelen `Branch2` ti minutter senere åbner en **anden, separat advarsel** ved siden af.

```mermaid title="Uden og med Group By"
flowchart TB
    subgraph Without["Uden Group By"]
        direction TB
        A1["HQ-Branch1 går ned"] --> M1["Én optælling"]
        B1["Branch2 går ned"] --> M1
        M1 --> X1["Én advarsel"]
    end
    subgraph With["Grupperet efter con_name"]
        direction TB
        A2["HQ-Branch1 går ned"] --> X2["Advarsel for HQ-Branch1"]
        B2["Branch2 går ned"] --> Y2["Advarsel for Branch2"]
    end
    Without ~~~ With
```

### Uafhængig løsning

Hver gruppes advarsel eller hændelse løses for sig. Så snart en gruppe ikke længere opfylder kriterierne (`HQ-Branch1` logger ikke flere afslutninger inden for tidsvinduet), løses dens advarsel, mens advarslen for `Branch2` forbliver åben, indtil `Branch2` også stopper. Når én gruppe kommer sig, lukker det aldrig en anden gruppes advarsel.

En log-monitor ser hændelser, ikke tilstande: en gruppes advarsel løses, så snart gruppen i et helt tidsvindue ikke har logget noget, der opfylder kriterierne, uanset om tunnelen er oppe igen eller ej - medmindre monitoren nævner den log, der siger, at den er oppe igen, som nedenfor.

### Løst af en log

En enhed, der melder en tunnel nede, melder som regel også, når den er oppe igen. **Løst af attributter** nævner den log: når feltet er sat, forbliver en gruppes advarsel eller hændelse åben, indtil en log med de attributter ankommer for den samme gruppe, i stedet for at blive løst, når gruppens logs stopper.

Tag en monitor, der tæller logs med `event.name` = `vpn.tunnel_down`, grupperet efter `event.device` og `vpn.tunnel.name`, med **Løst af attributter** sat til `event.name` = `vpn.tunnel_up`. Når tunnelen `HQ-Branch1` går ned, åbner det dens advarsel. Advarslen forbliver åben natten igennem, selvom firewallen ikke logger mere om tunnelen, og løses, når firewallen melder `HQ-Branch1` oppe igen. Falder tunnelen igen, åbner det en ny advarsel.

- Feltet vises, så snart **Gruppér efter attributter** har en attribut. Det tager op til 10 attributter, og en løsende log bærer dem alle.
- En løsende log hører til en gruppe, når den har gruppens værdier for group by-attributterne, så begge slags logs skal bære de attributter.
- Monitorens telemetritjenester og tidsvindue gælder også for løsende logs. Dens tekst- og alvorlighedsfiltre gør ikke: de beskriver problemet.
- En gruppe, hvis nyeste log er en løsende, lukkes. En gruppe, der loggede problemet igen bagefter, forbliver åben.
- Du kan stadig selv løse en advarsel.

[Netværksbegivenheder](/docs/monitor/network-events) opretter disse monitorer for dig, ét klik pr. advarsel.

### Eksempel: én advarsel pr. Sophos-IPsec-tunnel

Her antages det, at firewallens syslog-linjer deles op i attributter med en [Key=Value-parser](/docs/telemetry/log-pipelines#keyvalue-parser) uden målpræfiks, så tunnelnavnet er attributten `con_name`:

```text
log_component="IPSec" con_name="HQ-Branch1" status="Terminated" message="IPSec Connection HQ-Branch1 between 10.171.4.117 and 10.171.4.118 for Child HQ-Branch1 terminated."
```

:::steps
1. Opret en monitor af typen **Protokoller**, og vælg **En besked dukker op**.
2. Sæt **Beskeden indeholder** til `terminated` og **Tidsvindue** til **Seneste 5 minutter**.
3. Under **Flere felter** tilføjer du attributfilteret `log_component` = `IPSec`.
4. Under **Gruppér efter attributter** tilføjer du `con_name`.
5. Behold reglen på **Mere end** `0`, og giv advarslen eller hændelsen titlen `IPsec tunnel {{con_name}} terminated`.
:::

Hver tunnel, der logger en afslutning, får nu sin egen advarsel (`IPsec tunnel HQ-Branch1 terminated`, `IPsec tunnel Branch2 terminated`), og hver af dem løses for sig.

### Gruppeværdier i titler og beskrivelser

Værdien af hver Group By-attribut er en [skabelonvariabel](/docs/monitor/incident-alert-templating) i titlen, beskrivelsen og afhjælpningsnoterne for advarslen eller hændelsen, ligesom labels på en metrikserie: gruppering efter `con_name` giver dig `{{con_name}}`. En nøgle med punktummer læses som en sti, så `sophos.con_name` bliver `{{sophos.con_name}}`. Når titlen ikke allerede nævner gruppen, føjes gruppen til den (`IPsec tunnel terminated - Con Name: HQ-Branch1`), og `{{seriesResourceSuffix}}` og `{{seriesResourceSummary}}` virker som på metrik-monitorer.

### Sådan tælles grupper

- Op til 10 attributter. Hver særskilt kombination af deres værdier er en gruppe.
- En log, der mangler en Group By-attribut, tælles med en **tom værdi** for den, så logs uden attributten danner deres egen gruppe, hvis advarsel ikke nævner nogen værdi for den. Kommer alle advarsler uden gruppeværdi, så tjek attributtens nøgle: en logpipeline med et målpræfiks gemmer `con_name` som `sophos.con_name`.
- Gruppeværdier på over 256 tegn afkortes til 256.
- **Hver gruppe evalueres ved hvert tjek**, op til 10.000 grupper. Matcher flere, tager tjekket først grupperne med en åben advarsel eller hændelse og derefter dem med flest logs. For resten åbnes eller løses intet ved det tjek, og monitorens log siger, hvor mange de er. Indsnævr så monitorens filtre, eller gruppér efter attributter med færre værdier.

### Evalueringen af kriterier er anderledes

- **Alle kriterier evalueres**, som på en grupperet metrik-monitor, så forskellige grupper kan opfylde forskellige kriterier samtidig. Alle kriterier læser gruppens antal logs, så to, som én gruppe opfylder, er niveauer af samme tjek: gruppen får stadig kun én advarsel, fra det første; sorter derfor kriterierne fra mest til mindst alvorlige.
- **En gruppe findes kun, hvis den har logget noget i tidsvinduet.** Kriterier som **Lig med 0** og **Mindre end** udløses derfor kun for grupper, der har logget mindst én gang; for at få en advarsel, når logs helt holder op med at komme, bruger du en monitor uden Group By.
- **Anomalidetektion** (**Unormalt høj**, **Unormalt lav**, **Unormal**) evalueres ikke pr. gruppe (dens baseline dækker hele monitoren), så de filtre matcher aldrig på en grupperet monitor.
- Monitorens status følger det første kriterium, som en gruppe opfylder, blandt dem, der ændrer status: et, der kun advarer, sætter ingen. Et kriterium, der kun bringer monitoren tilbage til dens standardstatus og ikke åbner nogen advarsel eller hændelse, venter på de grupper, der opfyldte et kriterium, som satte en anden status, indtil hver af dem opfylder det eller ikke logger noget i tidsvinduet. Når ingen gruppe opfylder et kriterium, der ændrer status, og der ikke ventes på nogen, går monitoren tilbage til sin standardstatus.

## Fejlfinding

:::details Monitoren er offline, men min tjeneste logger
Antallet var 0, så filtrene matcher ingen af de logs, tjenesten sender. Åbn monitorens side **Kriterier** (under **Konfiguration**), og klik på **Rediger kriterier**: **Matchende logs** viser, hvad filtrene udvælger lige nu, og diagrammet i **Hvornår der advares** tæller dem i hvert vindue. De almindeligste årsager er en alvorlighed valgt efter den tekst, loggeren skriver, i stedet for dens alvorlighedsnummer (se [Logalvorlighed](#logalvorlighed)), et tjeneste- eller attributfilter, der ikke matcher, og et tidsvindue, der er kortere end pausen mellem tjenestens logs.
:::

:::details Der var en stigning, men ingen advarsel
Kriterierne tjekkes fra top til bund, og det første match afgør det. Et bredt kriterium over det, du forventede, såsom **Antal logs** **Større end** `0`, matcher først og stopper resten. Sæt det alvorligste kriterium øverst.
:::

:::details Et anomalikriterium udløses aldrig
Det er stadig ved at lære: monitorens tjenester har endnu ikke to ugers historik, eller monitoren filtrerer på tekst eller attribut, og dens logs gemmes ikke i mere end to uger. På en monitor med **Gruppér efter attributter** matcher anomalibetingelser aldrig; brug en tærskel der.
:::

:::details Gruppeadvarsler kommer uden gruppeværdi
Logs, der mangler Group By-attributten, tælles med en tom værdi. Tjek nøglens præcise navn i log-explorer: en logpipeline med et målpræfiks gemmer `con_name` som `sophos.con_name`.
:::

## Næste skridt

:::cards
- [Logpipelines](/docs/telemetry/log-pipelines): Del loglinjer op i attributter, som du kan filtrere og gruppere på.
- [Hændelse- og advarselsskabeloner](/docs/monitor/incident-alert-templating): Sæt gruppeværdier og antal ind i titler og beskrivelser.
- [Metrik-monitor](/docs/monitor/metrics-monitor): Få advarsler om en metrik, pr. vært eller pr. container.
- [Trace-monitor](/docs/monitor/traces-monitor): Få på samme måde advarsler om mislykkede spans.
:::
