# Undtagelse-monitor

En undtagelse-monitor tæller inden for et tidsvindue de undtagelser, dine tjenester rapporterer til OneUptime, som matcher dine filtre (meddelelse, undtagelsestype, miljø, tjeneste). Når antallet opfylder dine kriterier, ændrer den monitorens status, opretter en advarsel eller erklærer en hændelse. Brug den til at få advarsler om ethvert nyt nedbrud i produktion, om én undtagelsestype eller om en pludselig stigning i fejl.

:::cards
- [Opret monitoren](#opret-en-undtagelse-monitor): Vælg, hvilke undtagelser der tælles, og hvornår du får en advarsel.
- [Miljøer](#miljøer): Begræns monitoren til `production`.
- [Sådan evalueres den](#sådan-evalueres-den): Hvad der tælles, og hvad det gør at løse en undtagelse.
- [Kriterier](#kriterier): Betingelserne og standardværdierne.
:::

## Sådan virker det

```mermaid title="Hvert minut tæller og tjekker en undtagelse-monitor"
flowchart TB
    App["Dine tjenester"] -->|OpenTelemetry| Store[("Undtagelser i OneUptime")]
    Store --> Skip["Udelad løste og<br/>arkiverede undtagelser"]
    Skip --> Count["Tæl matchende undtagelser<br/>i tidsvinduet"]
    Count --> Check{"Kriterier opfyldt?"}
    Check -->|"Første match"| Act["Skift status,<br/>advarsel eller hændelse"]
    Check -->|Ingen| Default["Standardstatus"]
```

Hvert minut tæller OneUptime de undtagelser, der matcher monitorens filtre og opstod inden for dens tidsvindue, og udelader de undtagelser, du har markeret som løst eller arkiveret. Det sammenligner antallet med monitorens kriterier fra top til bund, og det første kriterium, der matcher, afgør, hvad der sker. Når intet matcher, går monitoren tilbage til sin standardstatus.

## Før du starter

- Dine tjenester sender undtagelser til OneUptime via OpenTelemetry. Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- For at begrænse en monitor til et miljø skal dine tjenester angive ressourceattributten `deployment.environment`.

## Opret en undtagelse-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Eller klik på **Opret monitor** ved siden af **Løs** på en undtagelses side: den nye monitor holder fra starten øje med den undtagelses type i dens tjeneste og advarer, når den sker igen.

### Vælg Exceptions

Under **Monitortype** klikker du på **Flere monitortyper** og vælger **Undtagelser** under **Telemetri**, eller du skriver `exceptions` i søgefeltet. Angiv et **Navn**, og klik derefter på **Næste**.

### Vælg, hvad monitoren skal fortælle dig om

Under **Hvad skal denne monitor fortælle dig om?** vælger du **Enhver undtagelse** eller **For mange undtagelser**. Hvert valg udfylder reglen, som du kan ændre længere nede. Vælg **Noget andet** for selv at sætte den op. **En ny undtagelse**, **En løst undtagelse kommer tilbage** og **Undtagelser topper** advarer ved en undtagelse, der ses for første gang, ved en, der kom tilbage, efter du løste den, og ved en stigning langt over det, der er normalt for den time på ugen.

### Vælg de undtagelser, der skal tælles

I **Undtagelser at holde øje med** angiver du **Beskeden indeholder**, **Undtagelsestyper** og **Miljøer**. Et filter, du lader stå tomt, matcher alle undtagelser. **Matchende undtagelser** under filtrene viser de undtagelser, de matcher lige nu.

### Indsnævr dem (valgfrit)

Åbn **Flere felter** for at filtrere efter telemetritjeneste eller infrastrukturentitet, for kun at tælle ikke-håndterede undtagelser eller udelade nogle typer, eller for også at tælle løste og arkiverede undtagelser.

### Sig, hvornår der skal advares

I **Hvornår der advares** vælger du en **Betingelse**, **Antal undtagelser** og et **Tidsvindue**. Sætningen under dem gentager reglen med almindelige ord. Diagrammet under den tæller de matchende undtagelser i hvert vindue over de seneste timer, tegner reglens tal som en linje og fortæller, hvor ofte reglen ville have advaret. Dens knap foreslår et tal, som reglen ikke ville have overskredet i den periode. **Advar ved** vælger, hvad reglen sammenligner: **Undtagelser**, **Nye undtagelser**, **Undtagelser, der kom tilbage** eller **En stigning over det sædvanlige**. Diagrammet tegnes kun for **Undtagelser**. Med **Usædvanligt høj**, som **Undtagelser topper** sætter op, er der intet tal at indtaste: Vælg i stedet en **Følsomhed**.

### Vælg, hvad der sker

I **Hvad der sker** vælger du **Opret en advarsel**, **Erklær en hændelse** eller **Begge**, og giver den en titel og en alvorlighed. Mens reglen matcher, viser monitoren statussen under **Flere felter**; når den holder op med at matche, går monitoren tilbage til sin standardstatus, og advarslen eller hændelsen løser sig selv.

### Opret monitoren

Klik på **Opret monitor**. Monitoren åbner på sin side **Oversigt**, og dens første evaluering kører inden for et minut.
:::

## Hvad den forespørger

| Felt | Hvad det matcher | Standard |
| --- | --- | --- |
| **Beskeden indeholder** | Undtagelser, hvis meddelelse indeholder denne tekst, uden forskel på store og små bogstaver. | Tom: alle undtagelser |
| **Undtagelsestyper** | Undtagelser af en af disse typer, adskilt af kommaer, såsom `TypeError, NullReferenceException`. Typenavnet skal matche præcist. | Tom: alle typer |
| **Miljøer** | Undtagelser fra et af disse miljøer, adskilt af kommaer (se [Miljøer](#miljøer)). | Tom: alle miljøer |
| **Tidsvindue** (i **Hvornår der advares**) | Undtagelser fra de seneste 5 sekunder op til de seneste 24 timer. | **Seneste 5 minutter** |
| **Filtrer efter tjeneste** (under **Flere felter**) | Undtagelser fra en af de valgte tjenester. | Tom: alle tjenester |
| **Filtrér efter infrastrukturenhed** (under **Flere felter**) | Undtagelser fra en af de valgte værter, pods, containere og andre entiteter. | Tom: alle entiteter |
| **Kun ikke-håndterede undtagelser** (under **Flere felter**) | Kun de undtagelser, som ikke blev fanget, fx et nedbrud: dem, som undtagelses-explorer markerer som **Ikke håndteret**. En undtagelse, der ikke angiver, om den blev fanget, tæller som håndteret. | Fra |
| **Udelad undtagelsestyper** (under **Flere felter**) | Ikke undtagelserne af disse typer, adskilt af kommaer, såsom `ANR, Hang`. Typenavnet skal matche præcist. En type, der står her, udelades, selv når **Undtagelsestyper** også nævner den. | Tom: ingen type udelades |
| **Inkluder løste undtagelser** (under **Flere felter**) | Tæl også undtagelser, der er markeret som løst. | Fra |
| **Inkluder arkiverede undtagelser** (under **Flere felter**) | Tæl også arkiverede undtagelser. | Fra |

Alle de filtre, du angiver, skal matche, før en undtagelse tælles.

### Miljøer

Miljøer kommer fra OpenTelemetry-ressourceattributten `deployment.environment` på hver undtagelse, den samme værdi, som undtagelses-explorer filtrerer på med `env:production`. Angiv ét miljø eller flere adskilt af kommaer; en undtagelse tælles, når dens miljø matcher et af dem.

Sammenligningen er præcis og skelner mellem store og små bogstaver: `production` matcher ikke `Production` eller `prod`. Undtagelser uden miljø tælles ikke, når dette filter er angivet. Lad det stå tomt for at tælle undtagelser fra alle miljøer, også dem uden miljø.

Miljøfilteret kombineres med alle andre filtre, så en monitor, der er begrænset til én telemetritjeneste og `production`, kun tæller den tjenestes produktionsundtagelser.

Når du opretter monitoren via API'et, sætter du `environments` på trinnets `exceptionMonitor` til en liste med miljønavne:

```json
{
  "exceptionMonitor": {
    "telemetryServiceIds": [],
    "environments": ["production"],
    "exceptionTypes": [],
    "message": "",
    "includeResolved": false,
    "includeArchived": false,
    "lastXSecondsOfExceptions": 300
  }
}
```

Gennem API'et er **Kun ikke-håndterede undtagelser** `unhandledOnly`, og **Udelad undtagelsestyper** er `excludedExceptionTypes`, en liste over typenavne. En mobilapps anbefaling **App Crashes** sætter begge for at tælle appens nedbrud og ikke dens hæng:

```json
{
  "exceptionMonitor": {
    "unhandledOnly": true,
    "excludedExceptionTypes": ["ANR", "Hang"]
  }
}
```

## Sådan evalueres den

- **Hvert minut.** En undtagelse-monitor tjekkes ikke af sonder, så den har intet interval at angive og ingen side **Sonder og interval**.
- **Forekomster, ikke undtagelsestyper.** Monitoren tæller hver gang, en matchende undtagelse opstod inden for **Tidsvindue**. Én undtagelse, der kastes 40 gange, tæller 40.
- **En mobilapps nedbrud tæller, når det ankommer.** En app, der går ned, sender nedbruddet, næste gang den åbnes, ofte timer senere, med det tidspunkt, hvor det skete. Derfor tæller dens nedbrud, ANR'er og hæng i det vindue, de ankommer i, hver én gang, også for **Nye undtagelser** og andelene af sessioner og installationer, og advarslen siger, hvornår de skete. Det, der ankommer mere end en dag efter, at det skete, tælles ikke, så en skuffe med gamle enheder, der tændes, advarer ingen. Det samme gælder nedbrud, som [Sentrys SDK'er](/docs/telemetry/compatible-endpoints#sentry-sdker) rapporterer.
- **Løste og arkiverede undtagelser udelades.** Medmindre du slår **Inkluder løste undtagelser** eller **Inkluder arkiverede undtagelser** til, tæller forekomsterne af en undtagelse, du har markeret som løst eller arkiveret, ikke med. At markere en undtagelse som løst kan derfor lukke den hændelse, den åbnede. Når en løst undtagelse opstår igen, bliver den automatisk uløst og tælles igen.
- **Ingen undtagelser er et antal på 0.**
- **OneUptimes egen nedetid er ikke stilhed.** Så længe tidsvinduet rummer tid, hvor OneUptime selv ikke modtog data (det genstartede, blev opgraderet eller indhentede et efterslæb), venter tjekket: statussen ændres ikke, og ingen hændelse eller advarsel åbnes eller løses. Se [Når OneUptime ikke modtager data](/docs/monitor/when-oneuptime-is-not-receiving).
- **Kriterier fra top til bund.** Det første kriterium, der matcher, afgør det, så sæt det alvorligste øverst.

Hver statusændring registreres med sin årsag på monitorens **Statustidslinje**.

## Kriterier

En undtagelse-monitors kriterier har otte slags **Filtertype**: **Antal undtagelser**, antallet af undtagelser, der matchede i vinduet, samt **Nye undtagelser**, **Genopståede undtagelser**, **Stigning i undtagelser (i %)**, **Sessioner med undtagelser (i %)**, **Sessioner**, **Installationer med undtagelser (i %)** og **Installationer**, som beskrives nedenfor. **Hvornår der advares** opretter ét kriterium, hvis **Betingelse** er **Mere end**, **Mindst**, **Færre end**, **Højst**, **Præcis**, **Usædvanligt høj**, **Usædvanligt lav** eller **Usædvanligt høj eller lav**. For flere kriterier, eller ét med mere end ét filter, klikker du på **Rediger som egne kriterier** under **Flere felter** i **Hvad der sker**: hvert kriterium der har en **Filterbetingelse** og en **Værdi**.

| Filterbetingelse | Matcher, når antallet af undtagelser er… |
| --- | --- |
| **Større end** | over værdien |
| **Større end eller lig med** | lig med værdien eller derover |
| **Mindre end** | under værdien |
| **Mindre end eller lig med** | lig med værdien eller derunder |
| **Lig med** | præcis værdien |
| **Ikke lig med** | alt andet end værdien |
| **Unormalt høj** | over det forventede interval for denne time på ugen |
| **Unormalt lav** | under det interval |
| **Unormal** | uden for det interval, i begge retninger |

Anomalibetingelserne har ingen **Værdi**. Vælg en **Følsomhed** (Lav, Middel, som er standard, eller Høj) og, i de egne kriterier, et **Baseline-vindue** på 14 (standard), 28, 60 eller 90 dage. Kun **Antal undtagelser** har dem: se [Toppe i forhold til det normale](#toppe-i-forhold-til-det-normale).

En undtagelse-monitor, der er oprettet i Opret monitor, starter med reglen for det, du valgte under **Hvad skal denne monitor fortælle dig om?**:

| Valg | Regel | Hvad der sker |
| --- | --- | --- |
| **Enhver undtagelse** | **Mere end** `0` i **Seneste 5 minutter** | Opretter en advarsel, som løser sig selv |
| **For mange undtagelser** | **Mere end** `20` i **Seneste 5 minutter** | Opretter en advarsel, som løser sig selv |
| **En ny undtagelse** | **Nye undtagelser**: **Mere end** `0` i **Seneste 10 minutter** | Opretter en advarsel, som løser sig selv |
| **En løst undtagelse kommer tilbage** | **Undtagelser, der kom tilbage**: **Mere end** `0` i **Seneste 10 minutter** | Opretter en advarsel, som løser sig selv |
| **Undtagelser topper** | **Usædvanligt høj** i **Seneste 15 minutter** | Opretter en advarsel, som løser sig selv |

En undtagelse-monitor, der er oprettet via API'et eller Terraform, har kun de kriterier, du giver den. Uden kriterier bliver den aldrig vurderet og forbliver i den status, den startede i. Disse to er en begyndelse:

| Kriterium | Filter | Effekt |
| --- | --- | --- |
| Tjek, om … har undtagelser | **Antal undtagelser** **Større end** `0` | Sætter monitoren offline og erklærer en hændelse, der løses automatisk |
| Tjek, om … ikke har nogen undtagelser | **Antal undtagelser** **Lig med** `0` | Sætter monitoren online |

## Nye, tilbagevendte og stigende undtagelser

Ud over hvor mange undtagelser der skete, kan en undtagelse-monitor advare ved det, en fejlsporer starter med. Hver læses kun, når et kriterium tjekker den.

| Filtertype | Hvad den tæller i vinduet |
| --- | --- |
| **Nye undtagelser** | Matchende undtagelser, der ses for første gang og hverken er løst eller arkiveret. |
| **Genopståede undtagelser** | Matchende undtagelser, du har løst, som kom tilbage og stadig er åbne. |
| **Stigning i undtagelser (i %)** | Hvor langt antallet af matchende undtagelser ligger over det sædvanlige: dagen før vinduet, pr. vindue af samme længde, mindst én. Ti undtagelser efter en rolig dag giver 900 %. |

Nye og tilbagevendte undtagelser filtreres efter tjeneste, undtagelsestype, miljø og meddelelse og også efter infrastrukturentitet: en undtagelse tæller med, når en af dens forekomster i vinduet kom fra en af de valgte entiteter.

## En andel af sessionerne

En app på tusindvis af telefoner har altid nogle nedbrud, så det, teamet vil høre om, er, at raten stiger. For en app, hvis spans bærer `session.id`, såsom en mobilapp, kan en undtagelse-monitor advare ved andelen af sessioner, som en undtagelse skete i. Begge læses kun, når et kriterium tjekker dem.

| Filtertype | Hvad den læser i vinduet |
| --- | --- |
| **Sessioner med undtagelser (i %)** | Andelen af vinduets sessioner, hvor en matchende undtagelse skete. Uden nogen session i vinduet er der ingen andel, og intet kriterium på den matcher. |
| **Sessioner** | Vinduets sessioner: de forskellige `session.id` på spans fra monitorens tjenester. Kombinér denne filtertype med andelen, så en andel af nogle få sessioner ikke udløser en advarsel. |

Med **Kun ikke-håndterede undtagelser** slået til og typerne `ANR` og `Hang` udeladt er andelen en mobilapps nedbrudsrate. En mobilapps anbefaling **App Crash Rate** advarer, når mere end 1,09 % af en times sessioner går ned, den rate, som Android vitals kalder dårlig adfærd, så snart timen har mindst 250 sessioner. **App ANR Rate** tæller kun `ANR` og `Hang`, over 0,47 %. For selv at skrive sådan en regel vælger du **En andel af sessionerne** under **Advar ved** i **Hvornår der advares**.

## En andel af installationerne

Over et døgn er den rate, som Android vitals bedømmer, og som Play Console viser, andelen af en apps installationer, der gik ned: en person, hvis app går ned fem gange, er én installation, der gik ned. For en mobilapp, hvis telemetri angiver dens installation, kan en undtagelse-monitor advare ved den andel, ved siden af eller i stedet for andelen af sessioner.

| Filtertype | Hvad den læser i vinduet |
| --- | --- |
| **Installationer med undtagelser (i %)** | Andelen af vinduets installationer, hvor en matchende undtagelse skete. Uden nogen installation i vinduet er der ingen andel, og intet kriterium på den matcher. |
| **Installationer** | Vinduets installationer: de forskellige installationer, som spans fra monitorens tjenester angiver. Kombinér denne filtertype med andelen, så en andel af nogle få installationer ikke udløser en advarsel. |

En installation er det, som appens ressource angiver: det `app.installation.id`, som OpenTelemetry Android 1.1 og nyere sætter, ellers en iOS-apps `device.id`, dens leverandør-id. En Android-installation slutter, når appen afinstalleres, så en geninstallation er en ny installation. En iOS-installation varer, så længe en af leverandørens apps bliver på enheden, så en geninstallation af den eneste app er en ny installation, mens en geninstallation af én af to ikke er. En installation hører til vinduet, når dens app sendte et span i det. Et nedbrud tæller stadig, når dets installation ikke sendte noget span, for eksempel et iOS-nedbrud, som MetricKit rapporterer en dag senere, og andelen overstiger aldrig 100 %.

**Daily Crash Rate** advarer, når mere end 1,09 % af mindst 250 installationer går ned på en dag, og **Daily ANR Rate**, når mere end 0,47 % af dem har en ANR eller en hængning. For selv at skrive sådan en regel vælger du **En andel af installationerne** under **Advar ved** i **Hvornår der advares**.

## Toppe i forhold til det normale

**Undtagelser topper** sammenligner vinduet med de samme timer i ugerne før, ikke med et fast tal. En top mandag morgen er normal en mandag morgen, det samme antal klokken 3 en søndag er ikke, og en langsom stigning over flere dage ses, så snart den forlader sidste uges interval.

| Indstilling | Hvad den gør | Standard |
| --- | --- | --- |
| **Følsomhed** | Hvor langt uden for det sædvanlige interval et vindue skal være: 4 standardafvigelser ved Lav, 3 ved Middel, 2 ved Høj. | Middel |
| **Baseline-vindue** (under **Flere felter**) | Hvor meget historik der læres af: 14, 28, 60 eller 90 dage. | 14 dage |
| **Standardafvigelser** (under **Flere felter**) | Dit eget tal i stedet for det, **Følsomhed** sætter. | Tom |
| **Mindste antal undtagelser** (under **Flere felter**) | Det mindste antal undtagelser i et vindue, der kan advare: 20 ved Lav, 10 ved Middel, 5 ved Høj. | Tom |

- **Den bruger dine filtre.** Historikken læses med monitorens egne filtre, så en monitor på én undtagelsestype sammenlignes med den types historik, og løste og arkiverede undtagelser holdes uden for begge.
- **Stille tid tæller.** Et vindue uden undtagelser er en del af det normale, så en stille tjenestes interval forbliver lille. Dens første få undtagelser advarer ikke på grund af **Mindste antal undtagelser**, og et ægte udbrud gør.
- **En ny tjeneste venter.** Indtil en tjeneste har to ugers historik, lærer kriteriet stadig og udløses ikke, uanset hvor mange undtagelser den kaster. Historikken rækker kun så langt tilbage, som OneUptime gemmer undtagelser: 15 dage, medmindre du har ændret det, og en tjeneste, der gemmes i under to uger, har aldrig nok.
- **Advarslen siger hvorfor.** Den nævner det forventede interval, og hvor langt uden for det vinduet var. Hvert tjek skriver det samme på **Statustidslinje**, eller at det stadig lærer.

## Gennemgået eksempel: kun produktionsundtagelser

Du vil have en hændelse, hver gang API'et kaster en undtagelse i produktion, og intet for staging. Du vælger **Enhver undtagelse**, sætter **Miljøer** til `production`, beholder **Tidsvindue** på **Seneste 5 minutter** og vælger **Erklær en hændelse** under **Hvad der sker**. De seneste fem minutter:

| Undtagelser | Miljø | Tilstand | Tælles? |
| --- | --- | --- | --- |
| `TypeError` × 3 | `production` | Aktiv | Ja: 3 |
| `TypeError` × 40 | `staging` | Aktiv | Nej: et andet miljø |
| `TimeoutError` × 2 | intet | Aktiv | Nej: intet miljø |
| `NullReferenceException` × 4 | `production` | Løst, efter at de opstod | Nej: løst |

**Antal undtagelser** er 3, så **Mere end** `0` matcher: monitoren går offline, og der erklæres en hændelse. Når der er gået fem minutter uden nogen aktiv produktionsundtagelse, holder reglen op med at matche, monitoren går tilbage til sin standardstatus, og hændelsen løser sig selv.

## Fejlfinding

:::details Undtagelser vises i explorer, men monitoren tæller 0
Sammenlign værdien i **Miljøer** med explorerens filter `env:`: sammenligningen er præcis og skelner mellem store og små bogstaver, og undtagelser uden miljø udelades, når filteret er angivet. Tjek derefter, om de undtagelser er løst eller arkiveret. Åbn monitorens side **Kriterier** (under **Konfiguration**), og klik på **Rediger kriterier**: **Matchende undtagelser** viser, hvad filtrene matcher.
:::

:::details Hændelsen blev løst, da jeg løste undtagelsen
Det er forventet. Løste undtagelser tælles ikke, så antallet faldt, og kriteriet holdt op med at matche. Hvis undtagelsen opstår igen, bliver den uløst og tælles igen. Slå **Inkluder løste undtagelser** til for at tælle dem alligevel.
:::

:::details Et filter på undtagelsestype matcher intet
**Undtagelsestyper** sammenlignes præcist med det typenavn, undtagelsen blev rapporteret med, såsom `TypeError`. Kopiér typen fra undtagelses-explorer.
:::

:::details En regel for toppe i undtagelser advarer aldrig
Se på **Statustidslinje**: Den viser det forventede interval, det antal, der skal til for at advare, eller at reglen stadig lærer. En tjeneste skal have to ugers historik, så en opbevaring på under to uger får den til at blive ved med at lære. Hvis antallet bliver under **Mindste antal undtagelser**, så sænk det under **Flere felter**, eller vælg en højere **Følsomhed**.
:::

## Næste skridt

:::cards
- [Trace-monitor](/docs/monitor/traces-monitor): Få advarsler om mislykkede spans og endpoints.
- [Log-monitor](/docs/monitor/logs-monitor): Få advarsler om logmængde og -indhold.
- [Hændelse- og advarselsskabeloner](/docs/monitor/incident-alert-templating): Skriv nyttige titler og beskrivelser til advarsler.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Send undtagelser til OneUptime.
:::
