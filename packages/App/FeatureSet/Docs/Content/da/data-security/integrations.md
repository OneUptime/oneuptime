# Datasikkerhedsintegrationer

Datasikkerhed har ingen personsøger eller sikkerhedskø af sin egen. Den giver det, den finder, videre til de dele af OneUptime, der allerede har det: et kritisk problem bliver til en sikkerhedssag, det kan tilkalde den, der har vagt, eller erklære en hændelse, og hvert nyt problem sendes på e-mail til datalagerets ejere. Arbejdsgange, OneUptime AI, API'et, Terraform og MCP-serveren når alt, hvad den gemmer.

:::cards
- [Security Operations](#security-operations): En sikkerhedssag for hvert datalager med et kritisk problem.
- [Var det et databrud?](#var-det-et-databrud): Hver kritisk eksponering vurderet: hvor længe, hvem der kunne læse det, hvis data det var, og de love om databrud, der kan gælde.
- [Advarsler og vagtordning](#advarsler-og-vagtordning): Tilkald den, der har vagt, når et problem åbnes som kritisk eller bliver kritisk.
- [Hændelser](#hændelser): Erklær en hændelse for et sikkerhedsbrud, som din hændelsesproces skal håndtere.
- [Ejere](#ejere): Hvem der ejer hvert datalager, angivet i hånden eller af regler, og den e-mail, ejerne får.
- [OneUptime AI](#oneuptime-ai): Analysér et problem, åbn en pull request, der retter det, eller spørg Spørg AI om dine data, og lad den handle med din godkendelse.
- [Luk en eksponering](#luk-en-eksponering): Bloker offentlig adgang, eller stop deling, fra et problem eller en playbook, og slå en manglende beskyttelse til fra et problem.
:::

## Sådan virker det

```mermaid title="Hvad der følger efter et problem"
flowchart TB
    issue["Et problem åbnes<br/>eller genåbnes"] --> critical{"Er det kritisk?"}
    worse["Et åbent problem<br/>bliver kritisk"] --> critical
    critical -->|"Ja"| soc["En sikkerhedssag<br/>om datalageret"]
    critical -->|"Ja, hvis advarsler<br/>er slået til"| alert["En advarsel,<br/>der tilkalder<br/>den, der<br/>har vagt"]
    critical -->|"Ja, hvis hændelser<br/>er slået til"| incident["En hændelse,<br/>som din<br/>proces håndterer"]
    issue --> owners["En e-mail til<br/>datalagerets<br/>ejere"]
    issue --> flows["Arbejdsgange, der<br/>holder øje<br/>med problemer"]
```

Hver af disse kører, når en evaluering åbner et problem eller åbner det igen, og ingen af dem venter på, at projektets andre datalagre er kontrolleret. Et åbent problem, der bliver kritisk, som når en scanning finder kortnumre i en bucket, der allerede er offentlig, starter sin sag, sin advarsel og sin hændelse i det øjeblik. Det, et problem starter, skrives sammen med problemet: Hvis databasen ikke svarer, eller serveren genstarter lige dér, prøver OneUptime igen i et kvarter. Sagen, advarslen, hændelsen og e-mailen kommer én gang, hver gang problemet åbnes, og ikke en gang til, fordi nogen i mellemtiden har løst eller slettet en af dem, eller fordi problemet en tid var mindre alvorligt. Advarslen for et problem, der lukkes, løses på samme måde. Det, hver af dem gjorde, og det, der ikke kunne gøres, skrives på problemets **Tidslinje**, og problemets side linker til den sag, den advarsel og den hændelse, det startede.

| Indstilling | Standard | Hvad den gør |
| --- | --- | --- |
| **Åbn sikkerhedssager** | Til | Et kritisk problem åbner en sikkerhedssag, grupperet efter datalager. |
| **Udløs advarsler** | Fra | Et kritisk problem udløser en advarsel, som tilkalder den, der har vagt. |
| **Advarselsalvor** | Tom | Alvorligheden af de advarsler. Tom er projektets mest alvorlige. |
| **Erklær hændelser** | Fra | Et kritisk problem erklærer en hændelse, som din hændelsesproces håndterer. |
| **Hændelsesalvor** | Tom | Alvorligheden af de hændelser. Tom er projektets mest alvorlige. |
| **Underret ejere** | Til | Hvert nyt problem sendes på e-mail til datalagerets ejere. |

## Security Operations

Hvert datalager er en entitet for sig i Security Operations, af typen **Datalager**. Med **Åbn sikkerhedssager** slået til sendes et kritisk problem til Security Operations som en detektion om datalageret:

- dens kilde er **Datasikkerhed**, og dens regel er opkaldt efter kontrollen, f.eks. `Data Security: public-read`;
- den er kritisk, så den sag, den åbner, får projektets prioritet Kritisk;
- den grupperes efter datalageret: et andet kritisk problem på det samme datalager føjes til den åbne sag om det i stedet for at åbne en ny.

Derfra behandles sagen som enhver anden: den tildeles, får noter, lukkes og besvares af projektets playbooks. Datalagerets detektioner tæller med i dets risiko under [Entitetsrisiko](/docs/telemetry/security-entity-risk), ligesom enhver entitets gør. Se [Sikkerhedssager og playbooks](/docs/telemetry/security-cases).

Enhver sikkerhedssag, uanset hvad der åbnede den, viser data i fare under sin **Påvirkning**: de datalagre med følsomme data, sagen handler om, og hvert datalager, som dens brugere og roller kan nå, det mest følsomme først, med hvad hvert indeholder, cirka hvor mange poster, hvor eksponeret det er, og hvor mange identiteter der kan nå det. En påtaget rollesession, som sagen nævner, tæller som sin rolle, og en e-mailadresse som de cloudbrugere, den hører til. Det læses med læserens egne tilladelser, så en rolle, der ikke må læse Datasikkerhed, ser, at denne del er udeladt.

Ændringer af jeres mest følsomme datalagre når Security Operations som [sikkerhedshændelser](/docs/telemetry/security-events). Når aktivitetsloggen for en forbundet AWS-konto viser en ændring af, hvem der kan nå et datalager med data med følsomheden **Begrænset** eller **Fortrolig**, af dets beskyttelse eller af dets snapshots, bliver ændringen til én hændelse: hvad der blev gjort, ved hvilket datalager, hvor følsomt det er, hvornår og af hvem, og om OneUptime selv gjorde det. Fire færdige regler under **Datasikkerhed** i **Regelbibliotek** finder de ændringer, der kræver handling: en bucket, der blev gjort offentlig, et databasesnapshot, der blev delt, en database, der blev eksporteret, og en buckets kryptering, versionering eller adgangslogning, der blev slået fra.

## Var det et databrud?

En kritisk eksponering af et datalager, der indeholder data med følsomheden **Begrænset** eller **Fortrolig** - åbent for alle på internettet, delt med konti uden for jeres egne eller et snapshot, som andre kan gendanne - får sin sag vurderet af sig selv, når sagen åbnes. Enhver anden sag om et datalager vurderes, når en person trykker på **Vurder denne eksponering** på sagens **Oversigt**. Almindelig kode udleder vurderingen af det, OneUptime har registreret, og udleder den igen, hver gang den læses:

- **Hvor længe det var åbent**: fra den ændring i din clouds log, der eksponerede datalageret, når en sådan blev logget i de 30 dage, før eksponeringen blev fundet, og ellers mindst fra da Datasikkerhed fandt den; indtil Datasikkerheds egen reaktion lukkede den, en ændring lukkede den, eller en kontrol konstaterede, at den var lukket.
- **Hvem der kunne læse det**: om datalageret loggede læsninger. Hvor det ikke gjorde, siger vurderingen "Læsninger blev ikke logget. Gå ud fra, at dataene er blevet læst." Den tæller de konti uden for din virksomhed, der kunne læse datalageret, og hvor mange af dem der brugte deres adgang, mens det var åbent, uden nogensinde at nævne dem ved navn. Er datalageret en S3-bucket, der logger sine serveradgange, læser **Læs adgangslogsene** de logs for perioden, og Data Security læser dem selv, før OneUptime AI skriver vurderingen: hvor mange læsninger der kom fra alle på internettet, fra konti uden for din virksomhed og fra anmodere, den ikke kan placere, hvor mange objekter der blev læst, og hvor meget der blev sendt. Den, der må se, hvem der kan nå datalageret, ser, hvilke eksterne konti der læste det; sagen, OneUptime AI og en eksport gemmer kun tallene. Logs, der kun er læst delvist, viser aldrig, at ingen læste dataene.
- **Hvis data det var**: hvad datalageret indeholder, omtrent hvor mange poster, hvem de handler om, og hvor de registrerede bor, som dataene viser, og som en person angiver. En person angiver en region eller hver amerikansk delstat, District of Columbia, Puerto Rico, Guam og De Amerikanske Jomfruøer. En person angiver også, om din organisation opbevarer dataene for en anden organisation, som dens leverandør, tjenesteudbyder eller databehandler: først da tilføjes de meddelelser, som loven kræver, at den, der opbevarer dataene, sender til dataenes ejer.
- **De hemmeligheder, der skal roteres**: hver hemmelighed, der blev fundet i datalageret, mens det var åbent, efter type og hvor den blev fundet, aldrig dens værdi.
- **De love om databrud, der kan gælde**: hver række i OneUptimes tabel over love om databrud med det, den kræver, af hvem, dens frist regnet fra da Datasikkerhed fandt eksponeringen, og hvad en person stadig kontrollerer, før den gælder.

Tabellen dækker GDPR artikel 33 og 34, UK GDPR artikel 33 og 34, HIPAA's Breach Notification Rule, PCI DSS-krav 12.10.1 med kortmærkernes egne offentliggjorte regler ved siden af - Visas, Mastercards og American Express' -, Brasiliens LGPD, Indiens DPDP Rules og CERT-In-direktiverne samt lovene om brud i alle amerikanske delstater undtagen West Virginia og i District of Columbia, Puerto Rico, Guam og De Amerikanske Jomfruøer. For hver delstat er der dens meddelelse til de registrerede og, hvor dens lov kræver dem af en virksomhed, dens meddelelser til Attorney General eller et andet delstatskontor og til kreditoplysningsbureauerne, hver læst fra lovens egen tekst. For en organisation, der opbevarer dataene for en anden, er der også hver delstats meddelelse til dataenes ejer, med dens frist, som loven angiver den - med det samme, så snart det er muligt eller inden for et antal timer eller dage -, og GDPR's og UK GDPR's meddelelse fra en databehandler til dens dataansvarlige og HIPAA's fra en forretningsforbindelse (business associate) til dens dækkede enhed (covered entity). En meddelelse, som loven kræver med det samme, er den meddelelse, der har den første frist. Hvor en lovs tekst ændres på en fastsat dag, har tabellen en række for hver tekst, og den dag, Datasikkerhed fandt eksponeringen, afgør, hvilken der gælder: Vermonts tekst fra 1. januar 2027 gælder for en eksponering, der er fundet fra den dag, og teksten før den for en, der er fundet tidligere. Hver række linker til lovens egen tekst, kilden, og angiver den dag, den sidst blev tjekket. Så længe ingen har sagt, hvilke delstater de registrerede bor i, står delstaternes love samlet på kortet, hver delstats meddelelser under dens navn, og OneUptime AI får kun at vide, hvor mange der kan gælde. Det, tabellen ikke dækker - et andet land; West Virginia, hvis lov ikke kunne læses fra en officiel kilde; meddelelserne til dataenes ejer, så længe ingen har sagt, hvis data det er; de kortmærker, der ikke offentliggør en frist; hvor din organisation er etableret; dine kontrakter - siger vurderingen i klare ord.

OneUptime AI skriver vurderingen ud, som dine AI-regler for Datasikkerhed tillader, eller når en person beder om det: hvad det betyder, en anmeldelse til myndigheden, en underretning til de berørte registrerede og et internt resumé og, hvor din organisation opbevarer dataene for en anden, en underretning til dataenes ejer med hver lovs frist og det, loven kræver, at den siger (se [OneUptime AI i Datasikkerhed](/docs/data-security/ai)). Hver kladde holdes op mod vurderingens fakta: et tal eller en lov, som ingen af dem indeholder, får kladden kasseret. Intet sendes nogen steder hen: en meddelelse er tekst, som en person redigerer og kopierer, og vurderingen og hver kladde siger, at de ikke er juridisk rådgivning.

De af sagens læsere, der også må læse datalageret og dets fund, ser vurderingen, da den nævner, hvad datalageret indeholder. At vurdere, skrive kladder, redigere en meddelelse og angive, hvor de registrerede bor, og hvis data det er, kræver desuden tilladelse til at redigere sagen. Se [Var det et databrud?](/docs/telemetry/security-cases#var-det-et-databrud) for sagens kort.

## Advarsler og vagtordning

Med **Udløs advarsler** slået til udløser et kritisk problem en advarsel, der er navngivet "Data Security:" efterfulgt af problemets titel og datalager. Advarslen tilkalder den, der har vagt, via sine egne regler, ligesom enhver anden advarsel (se [Advarsler](/docs/alerts/index) og [Vagtordning](/docs/on-call/index)). Et problem har højst én åben advarsel ad gangen, uanset hvor ofte det evalueres. **Advarselsalvor** angiver advarslens alvorlighed; står den tom, er det projektets mest alvorlige.

En advarsel slutter sammen med sit problem: når problemet ikke længere er åbent - dets kontrol består, eller en person markerer det som løst, accepterer dets risiko eller siger, at det ikke er et problem - løses advarslen, og det står på problemets **Tidslinje**. Et problem, der åbnes igen, udløser en ny advarsel.

Advarsler er slået fra som standard, fordi de fleste teams helst vil se et datasikkerhedsfund i en sikkerhedssag først. Slå dem til, når en offentlig bucket med kortnumre skal vække nogen.

## Hændelser

Med **Erklær hændelser** slået til erklærer et kritisk problem en hændelse, navngivet ligesom dets advarsel, for et sikkerhedsbrud, som din hændelsesproces skal håndtere: vagtordning, workspace-kanaler, statussider og en postmortem (se [Hændelser](/docs/incidents/index)). Et problem har højst én åben hændelse ad gangen. **Hændelsesalvor** angiver hændelsens alvorlighed; står den tom, er det projektets mest alvorlige.

Datasikkerhed løser aldrig en hændelse, heller ikke når dens problem er løst: en hændelse kan have en statusside og en postmortem, så den, der håndterer den, lukker den. En sikkerhedssag er den anden vej til en hændelse: **Erklær hændelse** på sagen åbner én, der er knyttet til den (se [Erklær en hændelse](/docs/telemetry/security-cases#erklær-en-hændelse)).

## Ejere

Et datalagers ejere er personer og teams, på datalagerets side **Ejere**. Det er dem, et problem er til: de får e-mailen, og **Ingen ejer dette følsomme datalager** fejler på et følsomt datalager, der ikke har nogen.

Med **Underret ejere** slået til sender hver evaluering, der åbner problemer på et datalager, én e-mail til dets ejere - de personer, der ejer det, og medlemmerne af de teams, der gør, op til 50 - med en titel, der siger, hvor mange nye problemer datalageret har, f.eks. "Data Security: 2 new issues on orders-db". Den viser hvert nyt problems alvorlighed og titel og datalagerets følsomhed og linker til datalageret. Den indeholder aldrig en prøve. Problemets **Tidslinje** siger, hvor mange af ejerne e-mailen gik til.

Mens OneUptime AI selv arbejder med nye problemer, venter e-mailen på dens analyse i op til 10 minutter og giver hvert analyseret problem to linjer mere: dets vurdering og hvorfor, og den korteste vej til rettet. Hver ejer får de linjer, ejeren må læse: en ejer, der ikke må læse problemet, får ingen, og en linje, der bygger på noget, ejeren ikke må læse, udelades.

### Ejerregler og etiketregler

Regler angiver ejere og etiketter for dig, efterhånden som datalagre findes:

| Regel | Hvor | Hvad den gør |
| --- | --- | --- |
| **Ejerregler** | **Datasikkerhed → Regler → Ejerregler** | Tilføjer ejerbrugere og -teams til hvert datalager, der matcher |
| **Etiketregler** | **Datasikkerhed → Regler → Etiketregler** | Tilføjer etiketter til hvert datalager, der matcher |

En regel matcher et datalager ud fra dets etiketter, ud fra et mønster for dets navn eller beskrivelse eller ud fra **Cloud-tag-mønster**: et mønster, der matches mod hvert af datalagerets cloud-tags, skrevet `key=value`. `^team=payments$` matcher hvert datalager med tagget `team=payments`, og `^env=` hvert datalager med et `env`-tag. Et nyt datalager får projektets regler, i det øjeblik det findes, og en ejerregels **Underret ejere** angiver, om de ejere, den tilføjer, får besked. [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules) forklarer, hvordan hver regel matcher, og hvornår regler kører.

### Ejere, som OneUptime AI foreslår

Et datalager uden ejere kan få dem fra OneUptime AI. Den læser, hvad der allerede peger på en ejer - datalagerets cloudmærker, de tjenester, der bruger det, kodeejerne af filen, der erklærer det, og hvem der ændrede eller tilføjede det - og foreslår ud fra det dit eget projekts teams og personer. Intet ændres, før en person godkender det under **Ejere til gennemgang**, under **Datalagre** eller **Datasikkerhed → AI**, og de tilføjede ejere får besked som enhver ejer. Når ejerne af tre eller flere datalagre hviler på ét mærke eller én begyndelse af deres navne, foreslår den også den ejerregel, der holder det næste lignende datalager med en ejer, og som kommer med i **Ejerregler**, når den er godkendt. [OneUptime AI i Datasikkerhed](/docs/data-security/ai) siger, hvad den sender, og hvornår den kører.

## Arbejdsgange

**Datalager** og **Datasikkerhedsproblem** er arbejdsgangsudløsere, hver med **Ved oprettelse**, **Ved opdatering**, **Ved oprettelse eller opdatering** og **Ved sletning**. Vælg dem i panelet **Tilføj udløser** under **OneUptime-ressourcer**.

- **Datasikkerhedsproblem → Ved oprettelse** kører, når et problem åbnes for første gang. Læs dets alvorlighed i en blok af typen **Hvis / Ellers**, og send de kritiske til en kanal, eller opret en ticket i dit sagsstyringsværktøj.
- **Datasikkerhedsproblem → Ved opdatering**, med **Felter, der holdes øje med** sat til dets status, kører, når et problem løses, accepteres eller åbnes igen.
- **Datalager → Ved oprettelse** kører, når discovery finder et datalager, f.eks. for at fortælle et team om hver ny bucket.
- **Datalager → Ved opdatering**, med **Eksponering** og **Følsomhed** under **Felter, der holdes øje med**, kører, når OneUptime ser, at et datalager nu er offentligt, eller at det indeholder mere følsomme data end før. Hold øje med **Arkiveret** for at få at vide, at et datalager er forsvundet fra din cloud, eller at det er tilbage.

OneUptime gennemgår hvert datalager igen og igen. Det, der ændres ved hver gennemgang, starter kun en arbejdsgang, der holder øje med netop det felt: hvornår datalageret sidst blev set, læst, scannet eller brugt, hvornår det scannes næste gang, hvor meget det indeholder, og hvornår dets tabeller sidst blev indsamlet, hvor mange der var, og hvad der blev udeladt. En arbejdsgang uden **Felter, der holdes øje med** kører ved alle andre ændringer.

Se [Arbejdsgangsudløsere](/docs/workflows/triggers) for de felter, hver udløser sender videre.

## Pull requests

En lækage er billigst at rette, før den merges. I et repositorie forbundet under **Kode** med produktionsgennemgange slået til har hver pull requests gennemgang et afsnit **Følsomme data**, læst fra dens diff: kode, der skriver personoplysninger eller en hemmelighed til telemetri, i en log, et span, en metrik, en undtagelses besked, en fejlsporers rapport eller en optaget sessions bruger eller tags, infrastrukturkode, der gør et datalager offentligt eller slår dets kryptering, backups eller logning fra, og migreringer, der tilføjer kolonner til personoplysninger, adgangskoder eller kortdata. Hvert punkt nævner den datasikkerhedskontrol, ændringen ville fejle, når den er udrullet, og dine egne datatyper læses ud fra deres navnehints, sådan som scanningerne læser dem. Se [Produktionsgennemgang af pull requests](/docs/ai/ai-agent#produktionsgennemgang-af-pull-requests).

Det, Datasikkerhed ved, gør de punkter skarpere, i et privat repositories kommentar og i Kode for dem, der må læse alle Datasikkerheds fund: hvor tjenestens telemetri indeholdt den samme type data inden for de seneste 7 dage - eller, for en web- eller mobilapps kode, dens RUM-applikations sessionsafspilninger - den rensningsregel, der maskerer dem ved indtag, og det datalager, en ressource er, med dets følsomhed. For en migrering, kun i et privat repositorie, nævner punktet det datalager, tabellen ligger i, hvad det datalager indeholder, om datalageret kan nås udefra eller ikke er krypteret i hvile, og de kolonner i tabellen, hvor den samme type data allerede er fundet. Et datalager markeret **Offentlig med vilje** giver intet punkt for at være offentligt. Et offentligt repositories kommentar siger kun, hvad diffen viser.

**Lækager fanget før merge** på **Projektindstillinger → AI → AI-resultater** tæller de lækager, gennemgange fangede i pull requests, rettet dér eller endnu ikke, ved siden af de problemer, scanningerne åbnede for de samme kontroller, efter koden blev udrullet.

## OneUptime AI

To handlinger på et problem beder OneUptime AI om hjælp. Begge sender OneUptime AI problemets titel og alvorlighed, datalagerets navn, type og region, dets følsomhed og datatyper, hver ved sit navn - dine egne datatyper ved det navn, du gav dem - beviserne, hvorfor kontrollen betyder noget, og de trin, der retter det - aldrig et funds prøver. For et telemetriproblem sender de også, hvor hver slags data blev fundet: datatypen og den attribut, logbesked eller prompt, den sidder i, aldrig en prøve eller en post. Begge kører under projektets kontakter og grænser for OneUptime AI. Hvad hver af dem sender, hvad den aldrig sender, og den model, den kører på, står på [OneUptime AI i Datasikkerhed](/docs/data-security/ai).

- **Analysér problem** øverst på problemets side får OneUptime AI til at skrive sin analyse: om problemet er reelt, hvad det sætter på spil, hvad rettelsen ville ødelægge og den korteste vej til rettet (se [Datasikkerhedskontroller og problemer](/docs/data-security/checks-and-issues)). Den sender også, hvem der kan nå lageret - hver tildeling og omtrent hvornår den sidst blev brugt, og de tjenester, der er set bruge det -, kopier af dets data i andre lagre, dets sikkerhedssager, den reaktionshandling, der retter problemet, det repository og de filer, der erklærer lageret, og hvor mange ejere det har, aldrig hvem de er. Analysen gemmes på problemet, dens vurdering på problemets **Tidslinje**. Hverken det sendte eller svaret gemmes i **Projektindstillinger → AI → AI-aktivitet**, som alle med rollen Projektmedlem eller Seer kan læse: den række siger kun, at kaldet blev foretaget, og hvad det kostede. Alle, der kan læse problemet, kan bede om den, og **Forklar med AI** gennem API'et og MCP-serveren svarer med den samme analyse.
- **Ret med AI** beder OneUptime AI om at rette problemet i din infrastrukturkode - Terraform, CloudFormation, Bicep eller lignende - med den mindste ændring, der får kontrollen til at bestå, og om at åbne en pull request. For et telemetriproblem beder den i stedet om en ændring i koden til den tjeneste, der skriver dataene, hvert sted de blev fundet: udelad værdien, eller maskér eller hash den, før den logges eller sættes på et span. Det kræver, at det repository, der indeholder datalagerets infrastrukturkode - eller tjenestens kode, når det er et telemetriproblem - er forbundet under **Kode**: vælg det under **Repositorium**, når du kan spørge i flere. Pull requesten vises under **Kode** (se [Kode](/docs/ai/ai-agent)). Sikkerhedsmedlemmer og derover kan spørge, i et repository de må ændre under **Kode**, som det kræver at spørge AI der: en sikkerhedsrolle læser og ændrer ingen repositories på egen hånd, så giv også deres team **Read Code Repository** og **Edit Code Repository**. Når AI ikke kan arbejde nu - det er slået fra, projektet har ikke flere AI-kreditter, dets daglige grænser er nået, eller ingen Runner er online - siger Ret med AI, hvad der skal rettes, og starter intet. For et problem i en tjenestes telemetri viser den først én pull request for hvert af tjenestens læk, med hvor posterne siger, at hvert skrives - aldrig en værdi - og hvor dataene skrives mere end tre steder, tilføjer den i stedet ét redigeringstrin med en test: se [Ret det i koden](/docs/data-security/telemetry#ret-det-i-koden).

OneUptime AI arbejder også selv med hvert nyt problem, som dine AI-regler tillader: se [OneUptime AI i datasikkerhed](/docs/data-security/ai).

### Spørg AI

**Spørg AI** læser Datasikkerhed og handler i den med din godkendelse. På enhver side i Datasikkerhed kan du spørge, hvilke datalagre der indeholder kortnumre, hvad du skal rette først, eller hvilke datalagre en rolle kunne nå, hvis den blev lækket; på et datalagers eller et problems side læser det først den post. Det læser med disse værktøjer, der kører med dine egne tilladelser:

| Værktøj | Hvad det læser |
| --- | --- |
| `query_data_stores` | Datalagrene, de mest risikable først, efter følsomhed, datatype, eksponering, udbyder eller navn - eller ét datalager med det, der blev fundet hvor, hvem der kan nå det, og dets åbne problemer |
| `query_data_security_issues` | Problemerne, de mest risikable først, efter status, alvorlighed, datalager eller kontrol - eller ét problem med dets beviser og rettelsen til dets cloud |
| `query_data_store_access` | Hvem der kan nå et datalager, eller hvert datalager, én principal kan nå |

De læser datatyper, placeringer og antal, aldrig et funds prøver, maskerede eller ej. To til læser det, OneUptime AI arbejder på: `query_data_security_proposals` viser, hvad det foreslår, og de datatyper, det har fundet, og som scanninger endnu ikke leder efter, hver med hvordan den blev bevist og de felter, den står i, aldrig en værdi; `draft_data_security_rule` laver et regeludkast ud fra din sætning og siger, hvilke datalagre den rammer i dag. Det gemmer intet.

Spørg AI gør det, Datasikkerheds knapper gør, hver ved at foretage præcis den ændring, dens knap foretager, som dig og med dine tilladelser:

| Handling | Hvad den gør | Spørger dig først |
| --- | --- | --- |
| `scrub_data_security_finding` | **Rens** på et fund i telemetrien: dets beviste, snævre renseregel | I **Spørg før handling**, og i alle tilstande, når noget læser det, den skjuler |
| `judge_data_security_finding` | **Bekræft**, eller **Ikke følsom** med din begrundelse, og det samme for lignende fund | **Ikke følsom** i alle tilstande; **Bekræft** i alle tilstande, når et kritisk problem kalder nogen i dit projekt |
| `change_data_security_issue` | **Accepter risiko** med din begrundelse og en slutdato, **Ikke et problem** med din begrundelse, **Genåbn** eller **Tildel** | **Accepter risiko** og **Ikke et problem** i alle tilstande |
| `set_data_store_owners` | Tilføjer eller fjerner et datalagers ejere | I alle tilstande |
| `save_data_security_rule` | Gemmer en residens-, ejer- eller etiketregel lavet ud fra din sætning, og anvender en ejer- eller etiketregel på de datalagre, den rammer i dag | I alle tilstande |
| `respond_on_data_store` | En reaktionshandling gennem datalagerets cloudforbindelse, som **Bloker offentlig adgang** | I alle tilstande |
| `fix_data_security_issue_with_ai` | **Ret med AI**: en pull request, som nogen gennemgår og fletter. En rettelse, der allerede er på vej, startes ikke to gange | I **Spørg før handling** |
| `decide_data_security_proposal` | **Godkend** eller **Afvis** på det, OneUptime AI foreslår. En fundet datatype tilføjes via dens formular i **Indstillinger → Datatyper**, så her kan den kun afvises | I alle tilstande |

Hver handling viser først et kort, der med enkle ord siger, hvad der ændres, hvad der holder op med at virke, og hvad det koster. I **Spørg før handling** tillader eller springer du hver handling over. I **Kør automatisk** venter handlingerne ovenfor, der spørger i alle tilstande, stadig på dig: De ændrer, hvem der kan nå dine data, får et fund eller et problem til at holde op med at tælle, ændrer, hvem der får besked om et datalager, eller ville lade OneUptime AI godkende sit eget forslag. Navne på datalagre, placeringer af fund og beviser kommer fra dine clouds og fra alle, der skriver til dem, så Spørg AI handler aldrig, fordi en sådan tekst beder om det, og hver handling tjekkes igen, med dine tilladelser, når den kører.

## Luk en eksponering

To ændringer lukker et cloud-datalagers eksponering, hver gennem datalagerets cloudforbindelse med **Datasikkerhedsrespons** slået til (se [Konfigurer Datasikkerhed](/docs/data-security/setup#lad-datasikkerhed-lukke-en-eksponering)), og seks mere slår en indstilling til, der beskytter et datalager, kun fra dets problem:

- **Bloker offentlig adgang** på en S3-bucket, en Azure storage account eller en Cloud Storage-bucket.
- **Tilbagekald deling** på et RDS-snapshot eller på de delte manuelle snapshots af en RDS-database, en Aurora-klynge eller en DocumentDB-klynge.
- **Slå versionsstyring til**, **Slå blød sletning til**, **Slå objekt-ACL'er fra**, **Slå ensartet adgang til**, **Kræv sikker overførsel** og **Slå gendannelse til et tidspunkt til** på de datalagre, som [Ret det herfra](/docs/data-security/checks-and-issues#ret-det-herfra) viser.

En person kører en af dem fra et åbent problem, den retter, med **Ret det herfra** (se [Datasikkerhedskontroller og problemer](/docs/data-security/checks-and-issues#ret-det-herfra)). En playbook i Security Operations kører dem som trin i kategorien **Inddæm**, **Bloker offentlig adgang til datalagre** og **Tilbagekald deling af datalager**: på hvert datalager, sagen handler om, højst 10, hvert et trin, der starter med **Kræver godkendelse** slået til. Et datalager markeret **Offentlig med vilje** blokeres aldrig. Uanset hvad fortæller datalagerets tidslinje, hvad der blev gjort, og datalageret kontrolleres straks igen, så problemet løses, når ændringen er slået igennem.

Playbook-skabelonen **Luk en dataeksponering** besvarer de sager, Datasikkerhed åbner: den sender e-mail til datalagerets ejere, blokerer offentlig adgang og tilbagekalder deling, når et menneske har godkendt hvert trin, og føjer svarets tjekliste til sagen som opgaver - hvem der læste dataene, mens de var eksponeret, om det er et brud, du skal anmelde, hvilke hemmeligheder der skal roteres, og hvad der skal skrives, når sagen lukkes. Tilføj den fra **Opret fra skabelon** under projektets playbooks. Sagens kort **Var det et databrud?** besvarer hver af de opgaver (se [Var det et databrud?](#var-det-et-databrud)).

## API, Terraform og MCP

Alt, hvad Datasikkerhed gemmer, er en post i OneUptime-API'et, som læses med de samme tilladelser som i dashboardet (se [API-referencen](/docs/api-reference/api-reference)):

| Poster | API-sti |
| --- | --- |
| Datalagre, deres tidslinjer, deres fund, hvem der kan nå dem, og hver identitet, der kan | `/data-store`, `/data-store-feed`, `/data-store-finding`, `/data-store-access`, `/data-security-identity` |
| Problemer, deres tidslinjer, deres tilknyttede pull requests og datastrømme | `/data-security-issue`, `/data-security-issue-feed`, `/data-security-issue-pull-request`, `/data-security-flow` |
| Scanninger | `/data-security-scan` |
| Brugerdefinerede datatyper, kontrolindstillinger, overholdelsesindstillinger og residensregler | `/data-security-custom-data-type`, `/data-security-check-setting`, `/data-security-compliance-setting`, `/data-security-residency-rule` |
| Projektets indstillinger | `/data-security-setting` |
| Ejere, ejerregler og etiketregler | `/data-store-owner-user`, `/data-store-owner-team`, `/data-store-owner-rule`, `/data-store-label-rule` |
| Hvad OneUptime AI foreslår for et problem, og hvorfor den handlede eller ikke handlede på et | `/data-security-ai-proposal`, `/data-security-ai-decision` |

Nogle få svar beregnes på forespørgsel i stedet for at blive gemt. Hver af dem er en `POST`. En API-nøgle får det, som dens tilladelser og labels lader den læse. Det, der kræver en person, såsom at godkende en ændring, som OneUptime AI foreslår, afviser en API-nøgle og siger det.

| Sti | Hvad den gør | Hvem kan kalde den |
| --- | --- | --- |
| `/data-security/overview` | Tallene i Oversigt: datalagre efter følsomhed og kategori, åbne problemer efter alvorlighed, de mest risikable problemer og de seneste 30 dage af dem | En person eller en API-nøgle |
| `/data-security/compliance` | Hver rammes score og krav | En person eller en API-nøgle |
| `/data-security/resource-scope` | Datalagrene for én ressource - en Kubernetes-klynge, en Docker- eller Podman-vært, en database, en tjeneste eller en cloud-ressource - og hvilken ressources overholdelseskontakter de følger | En person eller en API-nøgle |
| `/data-security/resource-compliance` | Én ressources rammer: deres scorer for dens datalagre, og hvad der er slået fra for den | En person eller en API-nøgle |
| `/data-security/record-of-processing` | GDPR-fortegnelsen over behandlingsaktiviteter, en række for hvert datalager, der indeholder persondata. Et datalager, som OneUptime opbevarer for din sikkerhed, har et objekt `declared`: dets eget formål og opbevaring, og hvem der kan læse det | En person eller en API-nøgle |
| `/data-store/<id>/declared` | Hvad fortegnelsen siger om et datalager, som OneUptime opbevarer for din sikkerhed: hvad det indeholder, hvorfor, hvor længe og hvem der kan læse det | En person eller en API-nøgle |
| `/data-store/<id>/scan-now` | **Scan nu**: tager prøver af datalagerets indhold nu | En person eller en API-nøgle |
| `/data-store/<id>/check-now` | **Kontrollér nu**: læser datalagerets konfiguration igen og kører dets kontroller | En person eller en API-nøgle |
| `/data-store-finding/<id>/scrub` | **Rens** på et telemetrifund | En person |
| `/data-store-finding/<id>/drop-metric-impact` | Hvad **Kassér denne metrik** ville kassere for et fund i en metriks navn: hvor mange metrikker, og de monitorer, dashboards, SLO'er og optagelsesregler, der læser dem | En person eller en API-nøgle |
| `/data-store-finding/<id>/drop-metric` | **Kassér denne metrik**: en metrik-pipelineregel, der for altid kasserer de nye datapunkter fra tjenestens metrikker med sådan et navn. Den tager `{"confirmDataLoss": true}` | En person |
| `/data-security-issue/<id>/explain` | **Forklar med AI**: OneUptime AI's analyse af et problem, som **Analysér problem** skriver den. Den svarer med den analyse, problemet gemmer, når intet af det, den bygger på, er ændret, og skriver ellers en ny; `{"force": true}` skriver en ny, som **Analysér igen** | En person |
| `/data-security-issue/<id>/analysis` | Den analyse, problemet gemmer, som du må læse den. Den spørger aldrig OneUptime AI | En person eller en API-nøgle |
| `/data-security-issue/<id>/fix-with-ai` | **Ret med AI** på et problem | En person |
| `/data-store/<id>/response-actions` | Hvilke responshandlinger datalageret kan udføre nu, og hvorfor ikke | En person eller en API-nøgle |
| `/data-store/<id>/respond` | Én responshandling på datalageret, f.eks. **Bloker offentlig adgang** eller **Slå versionsstyring til**, med det problem, den blev kørt fra | En person |
| `/data-security-ai-proposal/<id>/approve` | **Godkend** på en ændring, som OneUptime AI foreslår, og som foretages med dine egne tilladelser. Tager `expectedPlanFingerprint` for det forslag, du fik vist, og afviser et, der er ændret siden | En person |
| `/data-security-ai-proposal/<id>/dismiss` | **Afvis forslaget**, med `{"reason": "..."}`, som kommer på problemets tidslinje | En person |
| `/data-security-ai-proposal/<id>/undo` | **Fortryd** på en ændring, som OneUptime AI har foretaget: den trækkes tilbage, og datalageret kontrolleres igen | En person |
| `/security-case/<id>/exposure-assessment` | En sikkerhedssags eksponeringsvurdering, som du må læse den: hvad almindelig kode udleder om det datalager, sagen handler om, og OneUptime AI's tekst | En person eller en API-nøgle |
| `/security-case/<id>/exposure-assessment/assess` | **Vurder denne eksponering**: starter sagens vurdering af det datalager, som `{"dataStoreId": "..."}` angiver, når sagen handler om mere end ét | En person |
| `/security-case/<id>/exposure-assessment/draft` | **Skriv kladde med OneUptime AI**: OneUptime AI skriver kladde til hver del, som ingen person har redigeret. Intet sendes | En person |
| `/security-case/<id>/exposure-assessment/edit` | En del med en persons egne ord, f.eks. `{"part": "regulatorNotice", "markdown": "..."}`, som aldrig får en ny kladde | En person |
| `/security-case/<id>/exposure-assessment/people` | Hvor de registrerede, som dataene handler om, bor, f.eks. `{"places": ["EEA", "GB"]}`; en tom liste trækker svaret tilbage | En person |
| `/security-case/<id>/exposure-assessment/held-for` | Om din organisation opbevarer dataene for en anden organisation, `{"forAnother": true}` eller `false`; `null` trækker svaret tilbage | En person |

[Terraform-provideren](/docs/terraform/index) har en ressource for hver slags post, du opretter - datalagre, du selv tilføjer, brugerdefinerede datatyper, kontrolindstillinger, overholdelsesindstillinger, residensregler, ejer- og etiketregler - opkaldt efter posten, f.eks. `oneuptime_residency_rule`.

[MCP-serveren](/docs/ai/mcp-server) har værktøjer til at oprette, hente, liste, opdatere, slette og tælle disse poster: Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Custom Data Type, Check Setting, Compliance Setting, Residency Rule og Data Security Setting. En AI-assistent kan så spørge, hvilke datalagre der indeholder kortnumre, eller hvad der er åbent på en bucket, med dine tilladelser. Den har også [Spørg AI's handlinger](#spørg-ai), ét kald hver, og hver foretager præcis den ændring, dens knap foretager, som dig. MCP-serveren kan ikke vise nogen et kort, så en handling, som Spørg AI spørger om i alle tilstande, afvises dér: Svaret siger hvorfor og nævner den side i OneUptime, hvor du foretager ændringen. Det samme gælder en skriveoperation på en af disse poster, der foretager den samme ændring, for eksempel at et problems `status` sættes til `Accepted` gennem `update_data_security_issue`, at en datatype slås fra, eller at en placering udelades fra et datalagers scanninger; alle andre felter ændres som før.

## Næste trin

:::cards
- [Sikkerhedssager og playbooks (SOAR)](/docs/telemetry/security-cases): Behandl de sager, Datasikkerhed åbner.
- [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules): Hvordan regler matcher, og hvornår de kører.
- [Arbejdsgangsudløsere](/docs/workflows/triggers): Kør en arbejdsgang, når et problem åbnes, eller et datalager findes.
- [Datasikkerhedskontroller og problemer](/docs/data-security/checks-and-issues): Hvad hvert problem betyder, og hvordan det rettes.
:::
