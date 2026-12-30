# Nettverkslokasjoner (samlet helsestatus og oppetid)

En nettverkslokasjon er et sted: en region, et marked, en franchisetaker, et distribusjonssenter, én butikk. Lokasjoner ligger inni hverandre, nettverksenheter og monitorer knyttes til dem, og OneUptime oppsummerer helsen deres oppover i treet, slik at én status på en region svarer på "er det noe galt der ute?".

Du finner dem under **Nettverk → Lokasjoner**, og på et kart under **Nettverk → Kart**. Denne siden slår fast hvordan en lokasjons status regnes ut fra det som ligger under den, hva oppetiden betyr, og hvordan planlagt vedlikehold endrer begge deler.

:::cards
- [Legg til en lokasjon](#legg-til-en-lokasjon): Tre trinn, eller en CSV-fil for et helt miljø.
- [Sett monitorer på en lokasjon](#monitorer-på-en-lokasjon): Serveren og kassene i en butikk teller også, ikke bare nettverket.
- [Sett standardverdier for overvåking](#standardverdier-for-overvåking): En sonde og påloggingsinformasjon for hver enhet på en lokasjon.
- [Velg hvordan helsen oppsummeres](#slik-regnes-forelderens-helse-ut): Verste status for en butikk, en andel for en region.
- [Les oppetiden](#oppetid): Hva prosentene teller, dag for dag.
:::

## Slik fungerer det

```mermaid title="Helsen stiger oppover i lokasjonstreet"
flowchart BT
    Devices1["Enheter og<br/>monitorer i<br/>butikk 1"]
    Devices2["Enheter og<br/>monitorer i<br/>butikk 2"]
    Devices3["Enheter og<br/>monitorer i<br/>butikk 3"]
    Store1["Butikk 1<br/>verste<br/>status"]
    Store2["Butikk 2<br/>verste<br/>status"]
    Store3["Butikk 3<br/>verste<br/>status"]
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

Hver lokasjons status kommer fra hver enhet og monitor i undertreet, vurdert etter lokasjonens egen [oppsummeringspolicy](#slik-regnes-forelderens-helse-ut). En lokasjons oppetid kommer fra dens egen statustidslinje, og et [vedlikeholdsvindu](#planlagt-vedlikehold-for-nettverkslokasjoner) på en lokasjon tar det som er på den, ut av avstemningen over den.

## Hierarkiet

Lokasjoner danner et tre. Hver lokasjon har en **Lokasjonstype** og eventuelt en overordnet lokasjon. Lokasjonstypene er prosjektets egen liste, under **Nettverk → Innstillinger → Lokasjonstyper**, og et nytt prosjekt starter med Account Type, Region, Franchisee, Market og Unit, i den rekkefølgen ovenfra, pluss Data Center og Other. Typene danner sitt eget hierarki (**Overordnet lokasjonstype**), som avgjør hvilke lokasjoner som kan være forelder til en lokasjon. En type som er merket **Er enhetsnivå**, er det nederste nivået i miljøet ditt, den enkelte butikken eller filialen: lokasjonene dens inneholder enheter og monitorer, ikke andre lokasjoner.

En lokasjons type, navn, beskrivelse, forelder og plassering redigeres ett sted: kortet **Lokasjonsinnstillinger** på lokasjonens side **Innstillinger**. Lokasjonens oversikt viser dem med en lenke **Rediger i Innstillinger**, og listen **Lokasjoner** legger til lokasjoner, men redigerer dem ikke.

Lokasjoner som ikke inneholder noe, går i ett steg: **Slett tomme lokasjoner** i menyen øverst i listen **Lokasjoner** viser hver lokasjon uten enheter og monitorer (også arkiverte), uten lokasjoner under seg og uten endepunkt, lenke, regel eller vedlikeholdshendelse som bruker den. Den nevner de ti første og sletter, når du bekrefter, nøyaktig de viste lokasjonene: En lokasjon som får en enhet eller en monitor i mellomtiden, beholdes. Den er for alle som kan slette lokasjoner.

Kortet **Hierarki** øverst på siden **Lokasjoner** tegner treet. Det forblir lukket til du trykker på **Vis hierarki**, og forblir vist neste gang hvis du lar det være vist. Det viser først lokasjonene på øverste nivå, femti om gangen, og de underordnede lokasjonene til en lokasjon når du åpner den. **Søk i lokasjoner etter navn** finner en lokasjon hvor som helst i treet og åpner lokasjonene over den, og **Skjul lokasjoner uten enheter og monitorer** utelater hver lokasjon som ikke har noen av delene i seg eller under seg.

En enhet eller en monitor er på én lokasjon om gangen. En lokasjons undertre er lokasjonen selv pluss hver lokasjon under den, og undertreets enheter og monitorer er det helsen oppsummeres fra, så en region uten noe eget har likevel en status, fordi enhetene under den har det.

> [!NOTE]
> En oppsummering regnes ut på nytt når statusen til en enhet eller en monitor endres, når en av dem flytter til en annen lokasjon, når en lokasjon flytter i treet, og ved en runde hvert femte minutt som fanger opp tilfellene der bare tidens gang endret svaret.

## Legg til en lokasjon

:::steps
### Start en ny lokasjon
Gå til **Nettverk → Lokasjoner** og klikk på **Legg til Lokasjon**.

### Si hva lokasjonen er
I trinnet **Lokasjonsdetaljer** velger du **Lokasjonstype** (hva slags sted det er: en region, en butikk, et datasenter) og skriver et **Navn**. Feltet **Lokasjonskode**, beskrivelsen, adressen og breddegraden og lengdegraden som fester lokasjonen på kartet, er foldet sammen under **Flere felt**: fyll dem ut nå eller senere. En lokasjonskode er en kort kode, for eksempel et butikk- eller avdelingsnummer (`1216`); [navneregler](/docs/monitor/network-device-monitor#gi-enheter-navn-etter-navnekonvensjonen-din) setter den inn i enhetsnavn med `{site.code}`.

### Plasser den i treet
I trinnet **Hierarki** velger du **Overordnet lokasjon** hvis lokasjonen ligger under en annen. La det stå tomt for å holde lokasjonen på øverste nivå.

### Sett standardverdiene dens
I trinnet **Standarder for overvåking** velger du [standardsonden og standard påloggingsprofil](#standardverdier-for-overvåking) for enheter som legges til på lokasjonen, og klikker på **Legg til Lokasjon**.
:::

På en lokasjons egen side **Underordnede lokasjoner** spør **Legg til Underordnet lokasjon** bare om typen og navnet, på én side med plasseringen foldet sammen, og plasserer den nye lokasjonen under den.

### Importer lokasjoner fra en CSV-fil

For å hente inn et helt miljø på én gang åpner du menyen øverst i listen **Lokasjoner** og klikker på **Importer fra CSV**. Filen trenger en overskriftsrad; kolonnene kan komme i hvilken som helst rekkefølge, og navnene skiller ikke mellom store og små bokstaver:

```csv title="sites.csv"
name,siteType,parentName,address,latitude,longitude
North,Region,,,,
Leeds,Market,North,,,
Store 0660,Unit,Leeds,"1 High Street, Leeds",53.7997,-1.5492
```

- `name` og `siteType` er påkrevd. `siteType` må være en av prosjektets lokasjonstyper.
- `parentName` navngir den overordnede lokasjonen, som kan ligge i den samme filen: rader uten forelder, eller med en forelder som allerede finnes, går først, deretter barna deres. La det stå tomt for en lokasjon på øverste nivå.
- En rad der forelderen ikke finnes, hoppes over, og resultatene viser den. **Forhåndsvis import** viser hva filen vil opprette før noe skrives.

## Endre mange lokasjoner samtidig

En import av en Meraki-organisasjon legger til en lokasjon for hvert av nettverkene dens, alle på øverste nivå. Du åpner dem ikke én om gangen: merk dem i listen **Lokasjoner**, ved å krysse av rader eller merke alle lokasjonene filtrene treffer, og åpne **Massehandlinger**.

| Handling | Hva den gjør |
| --- | --- |
| **Angi overordnet lokasjon** / **Fjern overordnet lokasjon** | Flytter hver merkede lokasjon under lokasjonen du velger, sammen med alle lokasjonene under den, der den teller i tilstanden til den lokasjonen. **Fjern overordnet lokasjon** flytter dem til øverste nivå. En lokasjon trenger en type for å ligge under en annen, og en lokasjon som en Meraki-import legger til, har ingen: når noen av de merkede lokasjonene ikke har noen type, spør dialogen om typen de får, og de andre beholder sin. |
| **Angi standardsonde** / **Fjern standardsonde** | Angir [standardsonden](#standardverdier-for-overvåking) for hver merkede lokasjon, for enhetene som legges til senere. Enhetene som allerede er der, beholder sondene sine. |
| **Legg til etiketter** / **Fjern etiketter** | Etiketter grupperer lokasjoner slik at du kan filtrere og velge dem samlet. De avgjør ikke hvem som kan se en lokasjon. |
| **Legg til eier** / **Fjern eier** | Eierne av en lokasjon eier varselet den gir når den ikke er feilfri. Lokasjonens egen side **Eiere** viser dem. |

Hver handling er én dialog og én lagring for hele utvalget, og hver lokasjon går gjennom de samme kontrollene som en redigering på sin egen side Innstillinger. Når en handling er ferdig, viser den hvor mange lokasjoner som ble endret, hvilke som feilet og hvorfor (en lokasjon kan ikke legges under seg selv eller en lokasjon under seg, eller under en lokasjon av en type som bare inneholder enheter), og hvilke den ikke endret og hvorfor: en lokasjon som allerede lå under den overordnede lokasjonen, eller lokasjonen som er valgt som overordnet.

## Monitorer på en lokasjon

En butikk er mer enn nettverket sitt. Serveren under disken, kassene og nettstedet har hver sin monitor: Sett dem på lokasjonen, så teller statusen deres ved siden av enhetene, og en butikk der ruteren svarer mens serveren er nede, står ikke lenger som grønn.

| Hvor | Hva du gjør |
| --- | --- |
| Lokasjonens side **Monitorer** | **Legg til monitorer** setter monitorer du allerede har, på lokasjonen, **Opprett monitor** lager en ny der, og **Fjern fra lokasjonen** tar en av den. |
| Monitoren | Velg **Nettverkslokasjon** under **Flere felt** når du oppretter den, eller senere på kortet **Monitordetaljer** på oversikten. |
| Listen **Monitorer** | Velg monitorer, og velg så **Angi nettverkslokasjon** eller **Fjern nettverkslokasjon** under **Massehandlinger**. Filteret **Nettverkslokasjon** viser monitorene på lokasjonene du velger. |

En monitor av hvilken som helst type kan være på en lokasjon, på én om gangen. En monitor som bare sier om en nettverksenhet svarer, telles ikke ved siden av den enheten, så ett avbrudd er én stemme: se [Hva som stemmer](#hva-som-stemmer).

Lokasjonens oversikt teller monitorene i en flis ved siden av enhetene. Trykk på hvor mange som er offline, for å se hvilke, og hva som satte statusen deres. Verktøytipset på kartet sier det samme på én linje, for eksempel "2 enheter · 1 av 4 monitorer offline". Den som ikke kan lese monitorer, ser lokasjonens status uten dem.

Målingene en monitor skriver, har lokasjonen som `siteId`, `siteName` og `siteCode`, [slik en enhets målinger har](/docs/monitor/network-device-monitor#enheter-etter-lokasjon-i-diagrammer), så ett diagram kan romme begge.

> [!NOTE]
> **Nettverkslokasjon** tilbys i prosjekter som bruker Nettverk: de som har en lokasjon eller en nettverksenhet.

## Kartet

**Nettverk → Kart** viser lokasjonene dine på et kart, rammet inn der de enn ligger; klikk på en lokasjon for å gå inn i den. En lokasjon med lokasjoner under seg viser dem, på kartet og som en graf over lenkene mellom dem. En lokasjon uten lokasjoner under seg, men med egne enheter, eller en lokasjon der typen er på enhetsnivå, åpner den levende topologien til de enhetene.

Fargen på en markør sier hvordan det står til med lokasjonene bak den:

| Farge | Én lokasjon, eller flere nær hverandre | En gruppe, for eksempel en region |
| --- | --- | --- |
| Grønn | Alle lokasjoner som har en status, er i drift. | Alle units som har en status, er i drift. |
| Ravgul | Minst én er redusert, ingen er offline. | Noen units er offline eller reduserte, men færre enn halvparten er offline. |
| Rød | Minst én er offline. | Minst halvparten av units som har en status, er offline. |
| Grå | Ingen har en status ennå. | Ingen unit har en status ennå. |

En lokasjon eller unit uten status er ikke sjekket ennå, og det er ikke et tegn på problemer: den endrer aldri fargen på en markør som også står for andre, og verktøytipset til markøren sier hvor mange det er. [Widgeten Nettverkskart](/docs/dashboards/widgets#network-map) på et dashbord farger markørene sine på samme måte, og hver av dem står for lokasjonene som ligger nær hverandre.

Et prosjekt som ennå ikke har lokasjoner, har likevel et kart: Map viser i stedet topologien til enhetene, og å gruppere enheter i lokasjoner plasserer dem på kartet etter plassering.

## Standardverdier for overvåking

En lokasjon er også der du én gang sier hvordan enhetene i den overvåkes. **Rediger innstillinger** på kortet **Lokasjonsinnstillinger** har et trinn **Standarder for overvåking** med to felt:

| Innstilling | Virkning |
| --- | --- |
| **Standardsonde** | Sonden som pinger enhetene på denne lokasjonen, og walker dem via SNMP når de har påloggingsinformasjon. En enhet som opprettes på lokasjonen uten egen sonde, tar den, og det gjør også en enhet som flyttes dit uten noen. |
| **Standard SNMP-påloggingsprofil** | [Påloggingsprofilen](/docs/monitor/network-device-monitor#snmp-påloggingsinformasjon-og-påloggingsprofiler) som enhetene på denne lokasjonen walkes med når verken enheten eller dens egen profil har påloggingsinformasjon. |

Sett begge på en lokasjon, så kan en ny enhet der legges til med bare adressen: den pinges fra første polling og walkes fra første polling.

De to oppfører seg forskjellig, med vilje:

- Sonden kopieres til enheten når enheten opprettes på, eller flyttes til, lokasjonen. Å endre en lokasjons standardsonde senere flytter ikke enheter som allerede har en: hvilken sonde som kan nå en enhet, er et faktum om nettverket, ikke en preferanse som skal skrives om samlet fra et lokasjonsskjema.
- Påloggingsprofilen leses fortløpende, ved hver polling. Sett en på en lokasjon, så begynner hver enhet der uten påloggingsinformasjon å bli walket ved neste polling, uten noen redigering per enhet; fjern den, så blir de bare pinget igjen.

De når også ulikt langt ned i treet:

- Sonden når gjennom hele treet. En enhet som havner på en lokasjon uten standardsonde, tar den nærmeste overordnede lokasjonens, så én sonde satt på en region dekker hvert marked og hver enhet under den, og et marked som angir sin egen, overstyrer den for undertreet sitt.
- Påloggingsprofilen leses bare fra enhetens egen lokasjon. En enhet i en Unit tar ikke en profil som er satt på Region, så sett den på lokasjonene enhetene faktisk er knyttet til.

## Slik regnes forelderens helse ut

Hver lokasjon velger én av to oppsummeringspolicyer, på kortet **Samlet helse** på siden **Innstillinger** (**Policy for samlet status**).

### Dårligste status (standard)

Den dårligste statusen en enhet eller monitor i undertreet rapporterer, blir lokasjonens status. Hvor alvorlig en status er, følger av prioriteten som monitorstatus: et nytt prosjekts statuser er Operational (1), Degraded (2) og Offline (3), og høyere er verre. Én offline enhet eller monitor gjør lokasjonen offline, uansett hvor mange friske som står ved siden av.

Det er riktig svar for en Unit. Fire svitsjer og en brannmur i én bygning er ikke uavhengige: at én av dem er mørk, er et problem på den adressen, og å ta gjennomsnittet skjuler et virkelig avbrudd.

Det er som regel feil svar for en region over fire hundre butikker. Én mørk svitsj i butikk 12 000 maler hele regionen Offline: sant i snevreste forstand og ubrukelig i enhver praktisk forstand, fordi regionen da er rød hver gang en hvilken som helst butikk har et problem, og slutter å fortelle deg noe.

### Prosentandel nede

Lokasjonens status avgjøres av andelen av undertreets rapporterende enheter og monitorer, talt sammen, som ikke har en driftsstatus:

| Andel nede | Lokasjonens status |
| --- | --- |
| 0 % | Operational |
| Over 0 %, under terskelen | Degraded: prosjektets status som verken er i drift eller offline, eller Offline når prosjektet ikke har noen slik |
| Ved eller over terskelen | Offline |

Terskelen settes per lokasjon, som **Offline-terskel (%)**, og er 50 som standard.

Ingenting nede er Operational uansett hvor lavt terskelen settes: en terskel på 0 betyr "hva som helst nede gjør dette offline", ikke "en frisk region er offline".

### Hva som stemmer

Begge policyene er enige her, og det betyr mer enn det høres ut som:

- Arkiverte enheter stemmer aldri. De er tatt ut av drift: de beholder lokasjonen sin, men holdes utenfor.
- Enheter som aldri har rapportert noe, stemmer aldri. En enhet som venter på første polling, er ikke bevis på et avbrudd, så den holdes utenfor begge sider av andelen, og en region som er halvveis gjennom innføringen, vurderes etter halvparten som har svart.
- En enhet som ingen poller, fordi pollingen er slått av eller den ikke har noen sonde, stemmer heller ikke: det den siste pollingen så, sier ingenting om nå. Den stemmer igjen etter første polling når noe poller den igjen.
- En sondepollet enhet, den vanlige typen, stemmer med utfallet av siste polling: tilgjengelig via ping eller SNMP, ikke hvor lenge siden den sist lyktes. En enhet som svarer på ping mens SNMP-walket feiler, er tilgjengelig og stemmer slik; lokasjonen sier at den er oppe, og enhetens rad sier **SNMP failing** slik at noen retter påloggingsinformasjonen.
- En enhet med bundet monitor, en som er byttet til overstyringen med bundet monitor på siden Innstillinger, stemmer med statusen til monitoren som er bundet til den, fordi ingenting poller den. Uten noe bundet har den aldri rapportert, så den stemmer ikke i det hele tatt.
- En enhet med bundet monitor der monitoren ikke kontrolleres, fordi overvåkingen er slått av eller den er arkivert, stemmer heller ikke: statusen monitoren har, er bare det den siste kontrollen så. Enheten står som **Venter**, med **Overvåking slått av** eller **Monitor arkivert** ved siden av, til overvåkingen av monitoren slås på igjen eller den fjernes fra arkivet.
- En monitor på lokasjonen stemmer med sin egen status. En som er arkivert, eller som har overvåkingen slått av, stemmer ikke: statusen er bare det den siste kontrollen så.
- En monitor som bare sier om en nettverksenhet svarer, stemmer ikke der den enheten teller, så ett avbrudd er én stemme. Det er monitoren som er bundet til en enhet, en nettverksenhetsmonitor som overvåker den, og en Ping- eller IP-monitor som er lagt til eller laget for den. En monitor av en port eller et nettsted på den samme enheten stemmer for seg selv: den kan være nede mens enheten svarer.
- En monitor som en pågående vedlikeholdshendelse dekker, stemmer ikke før hendelsen er over.

En nettverksenhetsmonitor på en sondepollet enhet endrer ikke hvordan enheten stemmer. En monitor med et kriterium "grensesnitt nede, altså Offline" ville stemplet Offline på en svitsj som svarer på hvert ping, og én mørk port ville gjort en hel lokasjon rød mens hver enhetsrad under den viser Up: lokasjonen ville vært uenig med listen den oppsummerer. For en pollet enhet er pollingen kilden til helsen; monitoren er der for å opprette hendelser.

### Velg en policy

En fornuftig start for et franchisemiljø:

| Nivå | Policy | Hvorfor |
| --- | --- | --- |
| Unit eller butikk | Dårligste status | Én enhet eller monitor nede er én lokasjon med problemer. |
| Marked | Prosent, terskel rundt 50 % | Et marked med halvparten av butikkene nede, er nede. |
| Region | Prosent, terskel 25 % til 50 % | En feil i én enkelt butikk gjør regionen Degraded, ikke Offline, og den blir Offline når noe systematisk skjer. |

Policyen settes per lokasjon, så du kan gi regionradene prosentpolicyen og la alt under dem stå på standarden.

## Oppetid

Hver lokasjon har en statustidslinje: én rad per endring i den oppsummerte statusen, åpnet når statusen endres og lukket når den endres igjen. Oppetiden regnes ut fra den:

- Tid i en status som ikke er merket som i drift, er nedetid.
- Overlappende rader slås sammen, så ingen sekund telles to ganger.
- Tid som ikke dekkes av noen rad, teller som oppe. Tidslinjen får rader først når en oppsummering har kjørt, og fravær av bevis er ikke et avbrudd.
- En rad som fortsatt er åpen, løper til slutten av det målte vinduet.

Degraded er ikke i drift, så det teller også som nede. Med begge policyene er altså en lokasjons oppetid andelen av tiden da ingenting som rapporterer under den, var nede: policyen endrer hvilken status et delvis avbrudd viser, Degraded eller Offline, ikke om det teller.

En lokasjon uten noen tidslinjerader i det hele tatt viser `—` i stedet for 100 %: en lokasjon som ingenting noen gang er oppsummert for, er ikke overvåket, ikke perfekt.

### Daglig oppetid

Ved siden av tallet for 30 dager viser hver lokasjons oversikt **Oppetid (24 t)**, og siden **Statustidslinje** viser de siste 24 timene, 7, 30 og 90 dagene, og én stolpe per dag for de siste 30.

Et gjennomsnitt over 30 dager kan ikke vise en dårlig dag. En hel dags avbrudd i et vindu på 30 dager koster 3,3 prosentpoeng, så en lokasjon som var mørk en hel tirsdag, rapporterer likevel 96,7 % for måneden, et tall som ser ut som en avrunding. De daglige stolpene plasserer de samme dataene der én dårlig dag er én dårlig stolpe.

Dagene er glidende utsnitt på 24 timer som slutter nå, ikke kalenderdager: enhetene, den som ser på, og serveren kan hver befinne seg i en annen tidssone, og det finnes ingen "dag" de ville vært enige om.

### Forelderens oppetid er ikke et gjennomsnitt av barnas oppetid

En forelders oppetid kommer fra forelderens egen tidslinje, som oppsummeringspolicyen har produsert, ikke fra gjennomsnittet av barnas prosenter.

Et gjennomsnitt over barn vekter en butikk med to enheter like tungt som et distribusjonssenter med to hundre. En forelders egen tidslinje gir i stedet en avlesning du kan si i én setning: andelen av tiden da absolutt ingenting i regionen var nede. Den er streng med vilje, så på en stor region bør du lese den sammen med de daglige stolpene, og med statusen, som sier om et delvis avbrudd var Degraded eller Offline.

## Planlagt vedlikehold for nettverkslokasjoner

Knytt lokasjoner til en vedlikeholdshendelse under **Andre berørte ressurser**, i hendelsens trinn **Berørte ressurser**, slik du ville gjort med en vert. En lokasjons egen side **Planlagt vedlikehold** viser hendelsene som er knyttet til den, og dens **Opprett vedlikeholdshendelse** åpner skjemaet med lokasjonen allerede valgt.

Et vindu på en forelder dekker alt under den: et vindu på en region dekker hvert marked og hver enhet i den, inkludert lokasjoner som er opprettet etter at vinduet ble planlagt, så et regionalt operatørbytte trenger ikke å liste opp fire hundre butikker.

Dekningen når bare nedover. Et vindu på én Unit setter ikke regionen i vedlikehold: regionen forventes fortsatt å være oppe, og en virkelig feil i en annen enhet i de samme timene teller fortsatt mot den.

### Hva et vedlikeholdsvindu endrer

| I vinduet | Hva som skjer |
| --- | --- |
| Lokasjonens fortløpende status | Uendret. En enhet som er slått av for planlagt arbeid, vises fortsatt som Offline på kartet og i treet, med et merke "Under vedlikehold" ved siden av: den som ser på den, må vite at den er slått av. |
| Lokasjonens oppetid | Vinduet trekkes ut av både nedetiden og den målte perioden. To timers vedlikehold gjør dagen 22 timer lang, og ingenting innenfor de to timene teller noen vei. |
| Helseoppsummeringen for overordnede lokasjoner | Enhetene og monitorene i undertreet som er under vedlikehold, slutter å stemme, så regionen blir ikke rød på grunn av et bytte som sto i kalenderen. |
| Oppetiden for overordnede lokasjoner | Upåvirket, uten noe å rette, fordi det planlagte avbruddet aldri nådde tidslinjene deres. |

Den siste raden er grunnen til at overordnede lokasjoner håndteres ved å holde tilbake stemmer i stedet for å trekke vinduet ut av oppetiden deres: å trekke det ut av regionens periode ville også slettet en virkelig feil et annet sted i regionen i de samme timene.

Oppetiden rettes med hendelsens oppgitte start- og sluttidspunkt, ikke med når en prosess flyttet den mellom tilstander, så tallet kan kontrolleres for hånd mot kalenderen. En dag som faller helt innenfor et vindu, tegnes som vedlikehold i de daglige stolpene i stedet for som en perfekt dag, og bidrar ikke til gjennomsnittet.

### Samspill med monitorer

Å knytte en monitor til den samme hendelsen gjør fortsatt det den alltid har gjort: den aktive overvåkingen av den monitoren settes på pause i vinduet, og den stemmer ikke på lokasjonen sin før hendelsen er over. De to er uavhengige: knytt lokasjonen for å holde den utenfor oppsummeringen og oppetiden, og knytt monitorene for å få dem til å slutte å varsle. Et vindu på bare lokasjonen setter ikke monitorene på den på pause.

## Varsling på en lokasjon

Kortet **Varsler** på en lokasjons side **Innstillinger** har **Varsle når den ikke er feilfri**: et varsel åpnes når lokasjonens oppsummering går over til en status som ikke er i drift, og løser seg selv når lokasjonen kommer seg. **Varselsalvor** setter alvorlighetsgraden; står den tom, er det prosjektets mest alvorlige. Lokasjonens eiere, på siden **Eiere**, eier varselet.

Den varsler bare om endringen: å slå den på for en lokasjon som allerede er usunn, gjør klar for neste endring i stedet for å varsle om fortiden. Degraded er ikke i drift, så en lokasjon med prosentpolicyen varsler så snart én av de rapporterende enhetene eller monitorene er nede, slik en lokasjon med policyen for dårligste status gjør; varselet forblir åpent, uten et nytt, mens lokasjonen veksler mellom Degraded og Offline, og tittelen navngir statusen lokasjonen nådde først.

Når ingenting på en lokasjon rapporterer en status lenger, fordi pollingen av enhetene er slått av, de ikke har noen sonde, monitorene på lokasjonen eller bak enhetene har overvåkingen slått av, er arkivert eller er slettet, eller alt er flyttet til andre lokasjoner, går lokasjonen tilbake til ingen status i stedet for å beholde den siste, og det åpne varselet løses med den grunnen som årsak. En enhet eller en monitor som rapporterer et problem igjen, åpner et nytt varsel. Når en lokasjon slettes, løses også det åpne varselet.

## Feilsøking

:::details En region er alltid rød
Lokasjonen har policyen for dårligste status, så én offline enhet eller monitor et sted under den gjør den offline. Bytt regionen til **Prosentandel nede** på kortet **Samlet helse**, med en terskel som svarer til hvor mye av regionen som må være nede før du kaller den nede.
:::

:::details En lokasjon viser — i stedet for en oppetid
Det har aldri kjørt en oppsummering for lokasjonen, så den har ingen tidslinjerader: den er ikke overvåket, ikke perfekt. Legg til enheter eller monitorer på lokasjonen, eller på lokasjonene under den, så starter neste oppsummering tidslinjen.
:::

:::details En enhet teller ikke for lokasjonen sin
Arkiverte enheter, og enheter som ikke har rapportert ennå, stemmer aldri. En enhet med bundet monitor uten noen monitor bundet har heller aldri rapportert. Sjekk enhetens status: en enhet som står som **Venter**, begynner å stemme etter første polling. En enhet med **Overvåking slått av** eller **Monitor arkivert** ved siden av stemmer igjen så snart overvåkingen av monitoren slås på igjen eller monitoren fjernes fra arkivet. En enhet med **Spørringer slått av** eller **Ingen sonde** ved siden av stemmer igjen etter første polling når pollingen er slått på igjen eller den har en sonde.
:::

:::details En monitor teller ikke for lokasjonen sin
En arkivert monitor, en som har overvåkingen slått av, og en som en pågående vedlikeholdshendelse dekker, stemmer ikke. Det gjør heller ikke en monitor som bare sier om en nettverksenhet svarer, der den enheten selv teller: [Hva som stemmer](#hva-som-stemmer) sier hvilke det er.
:::

:::details En lokasjon har ikke lenger noen status
Ingenting på lokasjonen rapporterer en status: enhetene har pollingen slått av eller ingen sonde, monitorene på den eller bak enhetene har overvåkingen slått av, er arkivert eller er slettet, eller alt er flyttet til andre lokasjoner, så lokasjonens siste status er fjernet og varselet løst. Slå på pollingen igjen for disse enhetene, gi dem en sonde, eller slå på overvåkingen igjen for disse monitorene eller fjern dem fra arkivet, så beregnes lokasjonens status igjen.
:::

:::details En lokasjons varsel ble ikke utløst
**Varsle når den ikke er feilfri** utløses ved en overgang fra en status i drift til en hvilken som helst annen, så en lokasjon som allerede var usunn da du slo den på, varsler ved neste endring, etter at den har kommet seg. Sjekk også at det som er på den, stemmer: arkiverte enheter og monitorer, enheter som venter på første polling, enheter som ingen poller, og monitorer med overvåkingen slått av gjør det aldri, og ingenting på en lokasjon under vedlikehold stemmer i oppsummeringene over den.
:::

## Neste steg

:::cards
- [Monitor for nettverksenhet](/docs/monitor/network-device-monitor): Legg til, poll og varsle om enhetene som knyttes til disse lokasjonene.
- [Enheter etter lokasjon i diagrammer](/docs/monitor/network-device-monitor#enheter-etter-lokasjon-i-diagrammer): Sammenlign ventetid, pakketap eller porttrafikk på tvers av lokasjonene dine.
- [Nettverkstrafikk](/docs/monitor/network-traffic): Se en lokasjons trafikk ut fra enhetenes flytposter.
- [Inventar](/docs/inventory/overview): Nettverksenheter ved siden av alle de andre ressursene dine.
:::
