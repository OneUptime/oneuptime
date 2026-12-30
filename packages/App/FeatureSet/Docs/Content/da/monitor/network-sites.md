# Netværkslokationer (tilstandsoversigt og oppetid)

En netværkslokation er et sted: en region, et marked, en franchisetager, et distributionscenter, én butik. Lokationer ligger inden i hinanden, netværksenheder og monitorer knyttes til dem, og OneUptime opsummerer deres tilstand op gennem træet, så én status på en region besvarer "er der noget galt derude?".

Du finder dem under **Netværk → Lokationer** og på et kort under **Netværk → Kort**. Denne side fastlægger, hvordan en lokations status udledes af det, der ligger under den, hvad dens oppetid betyder, og hvordan planlagt vedligeholdelse ændrer begge dele.

:::cards
- [Tilføj en lokation](#tilføj-en-lokation): Tre trin, eller en CSV-fil til et helt miljø.
- [Sæt monitorer på en lokation](#monitorer-på-en-lokation): En butiks server og kasser tæller også med, ikke kun dens netværk.
- [Sæt overvågningsstandarder](#overvågningsstandarder): En sonde og loginoplysninger til hver enhed i en lokation.
- [Vælg, hvordan tilstand opsummeres](#sådan-beregnes-forælderens-tilstand): Den værste status til en butik, en andel til en region.
- [Læs oppetid](#oppetid): Hvad procenterne tæller, dag for dag.
:::

## Sådan virker det

```mermaid title="Tilstand stiger op gennem lokationstræet"
flowchart BT
    Devices1["Enheder og<br/>monitorer<br/>i butik 1"]
    Devices2["Enheder og<br/>monitorer<br/>i butik 2"]
    Devices3["Enheder og<br/>monitorer<br/>i butik 3"]
    Store1["Butik 1<br/>værste<br/>status"]
    Store2["Butik 2<br/>værste<br/>status"]
    Store3["Butik 3<br/>værste<br/>status"]
    MarketA["Marked A<br/>andel<br/>nede"]
    MarketB["Marked B<br/>andel<br/>nede"]
    Region["Region<br/>andel<br/>nede"]
    Devices1 --> Store1
    Devices2 --> Store2
    Devices3 --> Store3
    Store1 --> MarketA
    Store2 --> MarketA
    Store3 --> MarketB
    MarketA --> Region
    MarketB --> Region
```

Hver lokations status kommer fra hver enhed og monitor i dens undertræ, vurderet efter lokationens egen [opsummeringspolitik](#sådan-beregnes-forælderens-tilstand). En lokations oppetid kommer fra dens egen statustidslinje, og et [vedligeholdelsesvindue](#planlagt-vedligeholdelse-for-netværkslokationer) på en lokation tager det, der er på den, ud af afstemningen over den.

## Hierarkiet

Lokationer danner et træ. Hver lokation har en **Lokationstype** og eventuelt en overordnet lokation. Lokationstyper er projektets egen liste, under **Netværk → Indstillinger → Lokationstyper**, og et nyt projekt starter med Account Type, Region, Franchisee, Market og Unit, i den rækkefølge oppefra, plus Data Center og Other. Typerne danner deres eget hierarki (**Overordnet lokationstype**), som afgør, hvilke lokationer der kan være forælder til en lokation. En type, der er markeret som **Er enhedsniveau**, er det nederste niveau i dit miljø, den enkelte butik eller filial: dens lokationer rummer enheder og monitorer, ikke andre lokationer.

En lokations type, navn, beskrivelse, forælder og placering redigeres ét sted: kortet **Lokationsindstillinger** på lokationens side **Indstillinger**. Lokationens oversigt viser dem med et link **Rediger i Indstillinger**, og listen **Lokationer** tilføjer lokationer, men redigerer dem ikke.

Lokationer, der ikke indeholder noget, forsvinder i ét trin: **Slet tomme lokationer** i menuen øverst på listen **Lokationer** viser hver lokation uden enheder og monitorer (også arkiverede), uden lokationer under sig og uden endepunkt, link, regel eller vedligeholdelseshændelse, der bruger den. Den nævner de første ti og sletter, når du bekræfter, præcis de viste lokationer: En lokation, der imens får en enhed eller en monitor, bevares. Den er for alle, der må slette lokationer.

Kortet **Hierarki** øverst på siden **Lokationer** tegner træet. Det forbliver foldet sammen, indtil du trykker på **Vis hierarki**, og forbliver vist næste gang, hvis du lader det være vist. Det viser først lokationerne på øverste niveau, halvtreds ad gangen, og en lokations underordnede lokationer, når du åbner den. **Søg i lokationer efter navn** finder en lokation hvor som helst i træet og åbner lokationerne over den, og **Skjul lokationer uden enheder og monitorer** udelader hver lokation, der ikke har nogen af delene i sig eller under sig.

En enhed eller en monitor er på én lokation ad gangen. En lokations undertræ er lokationen selv plus hver lokation under den, og undertræets enheder og monitorer er det, dens tilstand opsummeres fra, så en region uden noget af sit eget stadig har en status, fordi enhederne under den har.

> [!NOTE]
> En opsummering beregnes igen, når en enheds eller en monitors status ændres, når en af dem flytter til en anden lokation, når en lokation flytter i træet, og ved en runde hvert femte minut, der fanger de tilfælde, hvor kun tidens gang ændrede svaret.

## Tilføj en lokation

:::steps
### Start en ny lokation
Gå til **Netværk → Lokationer**, og klik på **Tilføj Lokation**.

### Sig, hvad lokationen er
I trinnet **Lokationsdetaljer** vælger du **Lokationstype** (hvilken slags sted det er: en region, en butik, et datacenter) og skriver et **Navn**. Feltet **Lokationskode**, beskrivelsen, adressen og den bredde- og længdegrad, der placerer lokationen på kortet, er foldet sammen under **Flere felter**: udfyld dem nu eller senere. En lokationskode er en kort kode som et butiks- eller afdelingsnummer (`1216`); [navngivningsregler](/docs/monitor/network-device-monitor#navngiv-enheder-efter-din-navngivningskonvention) sætter den ind i enhedsnavne med `{site.code}`.

### Placér den i træet
I trinnet **Hierarki** vælger du **Overordnet lokation**, hvis lokationen ligger under en anden. Lad det være tomt for at holde lokationen på øverste niveau.

### Sæt dens standarder
I trinnet **Standarder for overvågning** vælger du [standardsonden og standardloginprofilen](#overvågningsstandarder) til enheder, der tilføjes til lokationen, og klikker på **Tilføj Lokation**.
:::

På en lokations egen side **Underordnede lokationer** spørger **Tilføj Underordnet lokation** kun om typen og navnet, på én side med placeringen foldet sammen, og placerer den nye lokation under den.

### Importér lokationer fra en CSV-fil

For at hente et helt miljø ind på én gang åbner du menuen øverst på listen **Lokationer** og klikker på **Importér fra CSV**. Filen skal have en overskriftsrække; kolonnerne kan komme i vilkårlig rækkefølge, og deres navne skelner ikke mellem store og små bogstaver:

```csv title="sites.csv"
name,siteType,parentName,address,latitude,longitude
North,Region,,,,
Leeds,Market,North,,,
Store 0660,Unit,Leeds,"1 High Street, Leeds",53.7997,-1.5492
```

- `name` og `siteType` er påkrævede. `siteType` skal være en af projektets lokationstyper.
- `parentName` navngiver den overordnede lokation, som kan ligge i samme fil: rækker uden forælder, eller med en forælder, der allerede findes, går først, derefter deres børn. Lad det være tomt for en lokation på øverste niveau.
- En række, hvis forælder ikke kan findes, springes over, og resultaterne viser den. **Vis importen** viser, hvad filen vil oprette, før noget skrives.

## Ændr mange lokationer på én gang

En import af en Meraki-organisation tilføjer en lokation for hvert af dens netværk, alle på øverste niveau. Du åbner dem ikke én ad gangen: markér dem på listen **Lokationer**, ved at sætte kryds ved rækker eller markere alle lokationer, filtrene matcher, og åbn **Massehandlinger**.

| Handling | Hvad den gør |
| --- | --- |
| **Angiv overordnet lokation** / **Ryd overordnet lokation** | Flytter hver markeret lokation under den lokation, du vælger, sammen med alle lokationerne under den, hvor den tæller med i den lokations tilstand. **Ryd overordnet lokation** flytter dem til øverste niveau. En lokation skal have en type for at ligge under en anden, og en lokation, som en Meraki-import tilføjer, har ingen: når nogle af de markerede lokationer ikke har nogen type, spørger dialogen om den type, de får, og de andre beholder deres. |
| **Angiv standardsonde** / **Ryd standardsonde** | Angiver [standardsonden](#overvågningsstandarder) for hver markeret lokation, for de enheder, der tilføjes til den senere. De enheder, der allerede er der, beholder deres sonder. |
| **Tilføj etiketter** / **Fjern etiketter** | Etiketter grupperer lokationer, så du kan filtrere og vælge dem samlet. De bestemmer ikke, hvem der kan se en lokation. |
| **Tilføj ejer** / **Fjern ejer** | En lokations ejere ejer den advarsel, den udløser, når den er usund. En lokations egen side **Ejere** viser dem. |

Hver handling er én dialog og én gemning for hele markeringen, og hver lokation går gennem de samme kontroller som en redigering på dens egen side Indstillinger. Når en handling er færdig, viser den, hvor mange lokationer der blev ændret, hvilke der fejlede og hvorfor (en lokation kan ikke komme under sig selv eller en lokation under den, eller under en lokation af en type, der kun indeholder enheder), og hvilke den ikke ændrede og hvorfor: en lokation, der allerede lå under den overordnede lokation, eller den lokation, der er valgt som overordnet.

## Monitorer på en lokation

En butik er mere end sit netværk. Serveren under disken, kasserne og hjemmesiden har hver en monitor: Sæt dem på lokationen, så tæller deres status med ved siden af dens enheder, og en butik, hvis router svarer, mens dens server er nede, står ikke længere som grøn.

| Hvor | Hvad du gør |
| --- | --- |
| Lokationens side **Monitorer** | **Tilføj monitorer** sætter monitorer, du allerede har, på lokationen, **Opret monitor** laver en ny der, og **Fjern fra lokationen** tager en af den. |
| Monitoren | Vælg dens **Netværkslokation** under **Flere felter**, når du opretter den, eller senere på kortet **Monitordetaljer** på dens oversigt. |
| Listen **Monitorer** | Vælg monitorer, og vælg så **Angiv netværkslokation** eller **Ryd netværkslokation** under **Massehandlinger**. Filteret **Netværkslokation** viser monitorerne på de lokationer, du vælger. |

En monitor af enhver type kan være på en lokation, på én lokation ad gangen. En monitor, der kun siger, om en netværksenhed svarer, tæller ikke med ved siden af den enhed, så ét nedbrud er én stemme: se [Hvad der får en stemme](#hvad-der-får-en-stemme).

Lokationens oversigt tæller dens monitorer i et felt ved siden af dens enheder. Tryk på, hvor mange der er offline, for at se hvilke, og hvad der satte deres status. Kortets værktøjstip siger det samme på én linje, for eksempel "2 enheder · 1 af 4 monitorer offline". Den, der ikke må læse monitorer, ser lokationens status uden dem.

De metrikker, en monitor skriver, har dens lokation som `siteId`, `siteName` og `siteCode`, [ligesom en enheds](/docs/monitor/network-device-monitor#enheder-i-grafer-efter-lokation), så én graf kan rumme begge dele.

> [!NOTE]
> **Netværkslokation** tilbydes i projekter, der bruger Netværk: dem med en lokation eller en netværksenhed.

## Kortet

**Netværk → Kort** viser dine lokationer på et kort, beskåret til der, hvor de ligger; klik på en lokation for at gå ned i den. En lokation med lokationer under sig viser dem, på kortet og som en graf over forbindelserne mellem dem. En lokation uden lokationer under sig, men med egne enheder, eller en lokation, hvis type er på enhedsniveau, åbner disse enheders live topologi.

En markørs farve siger, hvordan det står til med lokationerne bag den:

| Farve | Én lokation, eller flere tæt på hinanden | En gruppe, for eksempel en region |
| --- | --- | --- |
| Grøn | Alle lokationer, der har en status, er i drift. | Alle units, der har en status, er i drift. |
| Ravgul | Mindst én er forringet, ingen er offline. | Nogle units er offline eller forringede, men færre end halvdelen er offline. |
| Rød | Mindst én er offline. | Mindst halvdelen af de units, der har en status, er offline. |
| Grå | Ingen har en status endnu. | Ingen unit har en status endnu. |

En lokation eller unit uden status er ikke blevet tjekket endnu, og det er ikke tegn på problemer: den ændrer aldrig farven på en markør, der også står for andre, og markørens værktøjstip siger, hvor mange der er. [Widgetten Netværkskort](/docs/dashboards/widgets#network-map) på et dashboard farver sine markører på samme måde, og hver af dem står for de lokationer, der ligger tæt på hinanden.

Et projekt uden lokationer endnu har stadig et kort: Map viser i stedet dets enheders topologi, og at gruppere enheder i lokationer sætter dem på kortet efter placering.

## Overvågningsstandarder

En lokation er også der, hvor du én gang siger, hvordan enhederne i den overvåges. **Rediger indstillinger** på kortet **Lokationsindstillinger** har et trin **Standarder for overvågning** med to felter:

| Indstilling | Virkning |
| --- | --- |
| **Standardsonde** | Den sonde, der pinger enheder i denne lokation og walker dem via SNMP, når de har loginoplysninger. En enhed, der oprettes i lokationen uden egen sonde, overtager den, og det gør en enhed, der flyttes ind uden en, også. |
| **Standardprofil for SNMP-legitimation** | Den [loginprofil](/docs/monitor/network-device-monitor#snmp-loginoplysninger-og-loginprofiler), som enheder i denne lokation walkes med, når hverken enheden eller dens egen profil har loginoplysninger. |

Sæt begge på en lokation, så kan en ny enhed dér tilføjes alene med sin adresse: den pinges fra sin første polling og walkes fra sin første polling.

De to opfører sig forskelligt, med vilje:

- Sonden kopieres til enheden, når enheden oprettes i eller flyttes ind i lokationen. At ændre en lokations standardsonde senere flytter ikke enheder, der allerede har en: hvilken sonde der kan nå en enhed, er et faktum om netværket, ikke en præference, der skal omskrives samlet fra en lokationsformular.
- Loginprofilen læses live, ved hver polling. Sæt en på en lokation, og hver enhed i den uden loginoplysninger begynder at blive walket ved sin næste polling, uden redigering pr. enhed; ryd den, og de bliver igen kun pinget.

De rækker også forskellige afstande ned gennem træet:

- Sonden rækker gennem hele træet. En enhed, der lander i en lokation uden standardsonde, overtager den nærmeste overordnede lokations, så én sonde sat på en region dækker hvert marked og hver enhed under den, og et marked, der navngiver sin egen, tilsidesætter den for sit undertræ.
- Loginprofilen læses kun fra enhedens egen lokation. En enhed i en Unit overtager ikke en profil, der er sat på dens Region, så sæt den på de lokationer, enhederne faktisk er knyttet til.

## Sådan beregnes forælderens tilstand

Hver lokation vælger én af to opsummeringspolitikker, på kortet **Samlet sundhed** på dens side **Indstillinger** (**Politik for samlet status**).

### Værste status (standard)

Den værste status, nogen enhed eller monitor i undertræet rapporterer, bliver lokationens status. Hvor slem en status er, kommer fra dens prioritet som monitorstatus: et nyt projekts statusser er Operational (1), Degraded (2) og Offline (3), og højere er værre. Én offline enhed eller monitor gør lokationen offline, uanset hvor mange sunde der står ved siden af den.

Det er det rigtige svar for en Unit. Fire switches og en firewall i én bygning er ikke uafhængige: at én af dem er mørk, er et problem på den adresse, og at tage gennemsnittet skjuler et reelt nedbrud.

Det er som regel det forkerte svar for en region over fire hundrede butikker. Én mørk switch i butik 12.000 maler hele regionen Offline: sandt i den snævreste forstand og ubrugeligt i enhver praktisk forstand, fordi regionen så er rød, hver gang en butik et eller andet sted har et problem, og holder op med at fortælle dig noget.

### Procentdel nede

Lokationens status afgøres af den andel af undertræets rapporterende enheder og monitorer, talt sammen, der ikke er i en driftsklar status:

| Andel nede | Lokationens status |
| --- | --- |
| 0 % | Operational |
| Over 0 %, under tærsklen | Degraded: projektets status, der hverken er driftsklar eller offline, eller Offline, når projektet ingen har |
| Ved eller over tærsklen | Offline |

Tærsklen sættes pr. lokation som **Offline-tærskel (%)** og er 50 som standard.

Intet nede er Operational, uanset hvor lavt tærsklen sættes: en tærskel på 0 betyder "hvad som helst nede gør dette offline", ikke "en sund region er offline".

### Hvad der får en stemme

Begge politikker er enige her, og det betyder mere, end det lyder:

- Arkiverede enheder stemmer aldrig. De er taget ud af drift: de beholder deres lokation, men holdes udenfor.
- Enheder, der aldrig har rapporteret noget, stemmer aldrig. En enhed, der venter på sin første polling, er ikke bevis på et nedbrud, så den holdes uden for begge sider af andelen, og en region, der er halvvejs gennem onboarding, vurderes på den halvdel, der har svaret.
- En enhed, som ingen poller, fordi dens polling er slået fra, eller den ingen sonde har, stemmer heller ikke: det, dens seneste polling så, siger intet om nu. Den stemmer igen efter sin første polling, når noget poller den igen.
- En sonde-pollet enhed, den normale slags, stemmer med udfaldet af sin seneste polling: tilgængelig via ping eller SNMP, ikke hvor længe siden den sidst lykkedes. En enhed, der svarer på ping, mens dens SNMP-walk fejler, er tilgængelig og stemmer derefter; lokationen siger, at den er oppe, og enhedens række siger **SNMP failing**, så nogen retter loginoplysningerne.
- En enhed med bundet monitor, en der er skiftet til tilsidesættelsen med bundet monitor på sin side Indstillinger, stemmer med status på den monitor, der er bundet til den, fordi intet poller den. Uden noget bundet har den aldrig rapporteret, så den stemmer slet ikke.
- En enhed med bundet monitor, hvis monitor ikke kontrolleres, fordi dens overvågning er slået fra, eller den er arkiveret, stemmer heller ikke: den status, monitoren har, er kun det, dens seneste kontrol så. Enheden står som **Afventer**, med **Overvågning slået fra** eller **Monitor arkiveret** ved siden af, indtil monitorens overvågning slås til igen, eller den fjernes fra arkivet.
- En monitor på lokationen stemmer med sin egen status. En, der er arkiveret, eller hvis overvågning er slået fra, stemmer ikke: dens status er kun det, dens seneste kontrol så.
- En monitor, der kun siger, om en netværksenhed svarer, stemmer ikke, hvor den enhed tæller, så ét nedbrud er én stemme. Det er den monitor, der er bundet til en enhed, en netværksenheds-monitor, der overvåger den, og en Ping- eller IP-monitor, der er tilføjet eller lavet til den. En monitor af en port eller et websted på den samme enhed stemmer for sig selv: den kan være nede, mens enheden svarer.
- En monitor, som en igangværende vedligeholdelseshændelse dækker, stemmer ikke, før hændelsen slutter.

En netværksenheds-monitor på en sonde-pollet enhed ændrer ikke, hvordan enheden stemmer. En monitor med et kriterie "interface nede, altså Offline" ville stemple Offline på en switch, der svarer på hvert ping, og én mørk port ville gøre en hel lokation rød, mens hver enhedsrække under den viser Up: lokationen ville være uenig med den liste, den opsummerer. For en pollet enhed er pollingen kilden til dens tilstand; monitoren er der for at oprette hændelser.

### Vælg en politik

En fornuftig start for et franchisemiljø:

| Niveau | Politik | Hvorfor |
| --- | --- | --- |
| Unit eller butik | Værste status | Én enhed eller monitor nede er én lokation i problemer. |
| Marked | Procentdel, tærskel omkring 50 % | Et marked med halvdelen af sine butikker nede er nede. |
| Region | Procentdel, tærskel 25 % til 50 % | En fejl i en enkelt butik gør regionen Degraded, ikke Offline, og den bliver Offline, når der sker noget systemisk. |

Politikken sættes pr. lokation, så du kan give regionsrækkerne procentpolitikken og lade alt under dem stå på standarden.

## Oppetid

Hver lokation har en statustidslinje: én række pr. ændring af dens opsummerede status, åbnet når statussen ændres og lukket når den ændres igen. Oppetid beregnes ud fra den:

- Tid i en status, der ikke er markeret som driftsklar, er nedetid.
- Overlappende rækker flettes, så intet sekund tæller to gange.
- Tid, der ikke dækkes af nogen række, tæller som oppe. Tidslinjen får først rækker, når en opsummering har kørt, og manglende beviser er ikke et nedbrud.
- En række, der stadig er åben, løber til slutningen af det målte vindue.

Degraded er ikke driftsklar, så det tæller også som nede. Under begge politikker er en lokations oppetid altså den andel af tiden, hvor intet, der rapporterer under den, var nede: politikken ændrer den status, et delvist nedbrud viser, Degraded eller Offline, ikke om det tæller.

En lokation helt uden tidslinjerækker viser `—` i stedet for 100 %: en lokation, intet nogensinde er blevet opsummeret for, er ikke overvåget, ikke perfekt.

### Daglig oppetid

Ved siden af tallet for 30 dage viser hver lokations oversigt **Oppetid (24t)**, og dens side **Statustidslinje** viser de seneste 24 timer, 7, 30 og 90 dage og en søjle pr. dag for de seneste 30.

Et gennemsnit over 30 dage kan ikke vise en dårlig dag. En hel dags nedbrud i et vindue på 30 dage koster 3,3 point, så en lokation, der var mørk en hel tirsdag, stadig rapporterer 96,7 % for måneden, et tal, der ligner en afrunding. De daglige søjler placerer de samme data, så én dårlig dag er én dårlig søjle.

Dage er glidende udsnit på 24 timer, der slutter nu, ikke kalenderdage: enhederne, den, der kigger, og serveren kan hver især være i en anden tidszone, og der er ingen "dag", de ville være enige om.

### Forælderens oppetid er ikke et gennemsnit af børnenes oppetid

En forælders oppetid kommer fra forælderens egen tidslinje, som dens opsummeringspolitik har produceret, ikke fra gennemsnittet af dens børns procenter.

Et gennemsnit over børn vægter en butik med to enheder lige så højt som et distributionscenter med to hundrede. En forælders egen tidslinje giver i stedet en aflæsning, du kan sige i én sætning: den andel af tiden, hvor slet intet i regionen var nede. Den er streng med vilje, så på en stor region skal du læse den sammen med de daglige søjler og med statussen, som siger, om et delvist nedbrud var Degraded eller Offline.

## Planlagt vedligeholdelse for netværkslokationer

Knyt lokationer til en vedligeholdelseshændelse under **Andre berørte ressourcer**, i hændelsens trin **Berørte ressourcer**, som du ville gøre med en vært. En lokations egen side **Planlagt vedligeholdelse** viser de hændelser, der er knyttet til den, og dens **Opret vedligeholdelseshændelse** åbner formularen med lokationen allerede valgt.

Et vindue på en forælder dækker alt under den: et vindue på en region dækker hvert marked og hver enhed i den, inklusive lokationer oprettet efter, at vinduet blev planlagt, så et regionalt skift af operatør ikke behøver at opremse fire hundrede butikker.

Dækningen rækker kun nedad. Et vindue på én Unit sætter ikke dens region i vedligeholdelse: regionen forventes stadig at være oppe, og en reel fejl i en anden enhed i de samme timer tæller stadig imod den.

### Hvad et vedligeholdelsesvindue ændrer

| I vinduet | Hvad der sker |
| --- | --- |
| Lokationens live status | Uændret. En enhed, der er slukket for planlagt arbejde, viser stadig Offline på kortet og i træet, med et mærke "I vedligeholdelse" ved siden af: den, der kigger på den, skal vide, at den er slukket. |
| Lokationens oppetid | Vinduet tages ud af både nedetiden og den målte periode. To timers vedligeholdelse gør dagen 22 timer lang, og intet inden for de to timer tæller nogen vej. |
| Tilstandsopsummeringen for dens overordnede lokationer | Det vedligeholdte undertræs enheder og monitorer holder op med at stemme, så regionen ikke bliver rød på grund af et skift, der stod i kalenderen. |
| Oppetiden for dens overordnede lokationer | Upåvirket, uden noget at rette, fordi det planlagte nedbrud aldrig nåede deres tidslinjer. |

Den sidste række er grunden til, at overordnede lokationer håndteres ved at holde stemmer tilbage i stedet for at tage vinduet ud af deres oppetid: at tage det ud af regionens periode ville også slette en reel fejl andre steder i regionen i de samme timer.

Oppetiden rettes med hændelsens erklærede start- og sluttidspunkt, ikke med det tidspunkt, hvor en proces flyttede den mellem tilstande, så tallet kan kontrolleres i hånden mod kalenderen. En dag, der falder helt inden for et vindue, tegnes som vedligeholdelse i de daglige søjler i stedet for som en perfekt dag og bidrager ikke til gennemsnittet.

### Samspil med monitorer

At knytte en monitor til den samme hændelse gør stadig det, det altid har gjort: aktiv overvågning af den monitor sættes på pause i vinduet, og den stemmer ikke på sin lokation, før hændelsen slutter. De to er uafhængige: knyt lokationen for at holde den uden for opsummeringen og dens oppetid, og knyt monitorerne for at få dem til at holde op med at advare. Et vindue på lokationen alene sætter ikke monitorerne på den på pause.

## Advarsler på en lokation

Kortet **Advarsler** på en lokations side **Indstillinger** har **Advar, når den er usund**: en advarsel åbnes, når lokationens opsummering skifter til en status, der ikke er driftsklar, og løses af sig selv, når lokationen kommer sig. **Advarselsalvor** sætter dens alvor; tom er det projektets mest alvorlige. Lokationens ejere, på dens side **Ejere**, ejer advarslen.

Den advarer kun om ændringen: at slå den til for en lokation, der allerede er usund, gør klar til den næste ændring i stedet for at advare om fortiden. Degraded er ikke driftsklar, så en lokation på procentpolitikken advarer, så snart en af dens rapporterende enheder eller monitorer er nede, ligesom en lokation på politikken for værste status; advarslen forbliver åben, uden en ekstra, mens lokationen skifter mellem Degraded og Offline, og dens titel nævner den status, lokationen nåede først.

Når intet på en lokation længere rapporterer en status, fordi pollingen af dens enheder er slået fra, de ingen sonde har, monitorerne på lokationen eller bag dens enheder har overvågningen slået fra, er arkiveret eller er slettet, eller alt er flyttet til andre lokationer, går lokationen tilbage til ingen status i stedet for at beholde den sidste, og dens åbne advarsel løses med den grund som årsag. En enhed eller en monitor, der igen rapporterer et problem, åbner en ny advarsel. Når en lokation slettes, løses dens åbne advarsel også.

## Fejlfinding

:::details En region er altid rød
Lokationen er på politikken for værste status, så én offline enhed eller monitor et sted under den gør den offline. Skift regionen til **Procentdel nede** på dens kort **Samlet sundhed**, med en tærskel, der svarer til, hvor meget af regionen der skal være nede, før du kalder den nede.
:::

:::details En lokation viser — i stedet for en oppetid
Der har aldrig kørt en opsummering for lokationen, så den har ingen tidslinjerækker: den er ikke overvåget, ikke perfekt. Tilføj enheder eller monitorer til lokationen, eller til lokationerne under den, og den næste opsummering starter dens tidslinje.
:::

:::details En enhed tæller ikke med i sin lokation
Arkiverede enheder, og enheder, der endnu ikke har rapporteret, stemmer aldrig. En enhed med bundet monitor uden nogen monitor bundet har heller aldrig rapporteret. Tjek enhedens status: en enhed, der står som **Afventer**, begynder at stemme efter sin første polling. En enhed med **Overvågning slået fra** eller **Monitor arkiveret** ved siden af stemmer igen, så snart dens monitors overvågning slås til igen, eller monitoren fjernes fra arkivet. En enhed med **Forespørgsler slået fra** eller **Ingen sonde** ved siden af stemmer igen efter sin første polling, når dens polling er slået til igen, eller den har fået en sonde.
:::

:::details En monitor tæller ikke med i sin lokation
En arkiveret monitor, en, hvis overvågning er slået fra, og en, som en igangværende vedligeholdelseshændelse dækker, stemmer ikke. Det gør en monitor, der kun siger, om en netværksenhed svarer, heller ikke, hvor den enhed selv tæller: [Hvad der får en stemme](#hvad-der-får-en-stemme) siger, hvilke det er.
:::

:::details En lokation har ikke længere en status
Intet på lokationen rapporterer en status: dens enheder har pollingen slået fra eller ingen sonde, monitorerne på den eller bag dens enheder har overvågningen slået fra, er arkiveret eller er slettet, eller alt er flyttet til andre lokationer, så lokationens sidste status er fjernet og dens advarsel løst. Slå pollingen til igen for de enheder, giv dem en sonde, eller slå overvågningen til igen for de monitorer eller fjern dem fra arkivet, så beregnes lokationens status igen.
:::

:::details En lokations advarsel blev ikke udløst
**Advar, når den er usund** udløses ved et skift fra en driftsklar status til en hvilken som helst anden, så en lokation, der allerede var usund, da du slog den til, advarer ved sin næste ændring, efter den er kommet sig. Tjek også, at det, der er på den, stemmer: arkiverede enheder og monitorer, enheder, der venter på deres første polling, enheder, som ingen poller, og monitorer med overvågningen slået fra gør det aldrig, og intet på en lokation i vedligeholdelse stemmer i opsummeringerne over den.
:::

## Næste trin

:::cards
- [Netværksenheds-monitor](/docs/monitor/network-device-monitor): Tilføj, poll og advar om de enheder, der knyttes til disse lokationer.
- [Enheder i grafer efter lokation](/docs/monitor/network-device-monitor#enheder-i-grafer-efter-lokation): Sammenlign svartid, pakketab eller porttrafik på tværs af dine lokationer.
- [Netværkstrafik](/docs/monitor/network-traffic): Se en lokations trafik ud fra dens enheders flowposter.
- [Inventar](/docs/inventory/overview): Netværksenheder ved siden af alle dine andre aktiver.
:::
