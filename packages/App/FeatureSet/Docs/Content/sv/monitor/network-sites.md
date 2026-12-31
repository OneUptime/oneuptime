# Nätverksplatser (hälsosammanfattning och upptid)

En nätverksplats är en plats: en region, en marknad, en franchisetagare, ett distributionscenter, en butik. Platser ligger inuti varandra, nätverksenheter och monitorer kopplas till dem, och OneUptime sammanfattar deras hälsa uppåt i trädet, så att en enda status på en region besvarar "är något fel där ute?".

Du hittar dem under **Nätverk → Platser**, och på en karta under **Nätverk → Karta**. Den här sidan slår fast hur en plats status räknas fram från det som ligger under den, vad dess upptid betyder och hur schemalagt underhåll ändrar båda.

:::cards
- [Lägg till en plats](#lägg-till-en-plats): Tre steg, eller en CSV-fil för en hel miljö.
- [Sätt monitorer på en plats](#monitorer-på-en-plats): En butiks server och kassor räknas också, inte bara dess nätverk.
- [Ange standardvärden för övervakning](#standardvärden-för-övervakning): En sond och autentiseringsuppgifter för varje enhet på en plats.
- [Välj hur hälsan sammanfattas](#så-beräknas-förälderns-hälsa): Sämsta status för en butik, en andel för en region.
- [Läs upptiden](#upptid): Vad procentsatserna räknar, dag för dag.
:::

## Så fungerar det

```mermaid title="Hälsan stiger uppåt i platsträdet"
flowchart BT
    Devices1["Enheter och<br/>monitorer<br/>i butik 1"]
    Devices2["Enheter och<br/>monitorer<br/>i butik 2"]
    Devices3["Enheter och<br/>monitorer<br/>i butik 3"]
    Store1["Butik 1<br/>sämsta<br/>status"]
    Store2["Butik 2<br/>sämsta<br/>status"]
    Store3["Butik 3<br/>sämsta<br/>status"]
    MarketA["Marknad A<br/>andel<br/>nere"]
    MarketB["Marknad B<br/>andel<br/>nere"]
    Region["Region<br/>andel<br/>nere"]
    Devices1 --> Store1
    Devices2 --> Store2
    Devices3 --> Store3
    Store1 --> MarketA
    Store2 --> MarketA
    Store3 --> MarketB
    MarketA --> Region
    MarketB --> Region
```

Varje plats status kommer från varje enhet och monitor i dess underträd, bedömda enligt platsens egen [sammanfattningspolicy](#så-beräknas-förälderns-hälsa). En plats upptid kommer från dess egen statustidslinje, och ett [underhållsfönster](#schemalagt-underhåll-för-nätverksplatser) på en plats tar ut det som finns på den ur omröstningen ovanför den.

## Hierarkin

Platser bildar ett träd. Varje plats har en **Platstyp** och eventuellt en överordnad plats. Platstyperna är projektets egen lista, under **Nätverk → Inställningar → Platstyper**, och ett nytt projekt börjar med Account Type, Region, Franchisee, Market och Unit, i den ordningen uppifrån, plus Data Center och Other. Typerna bildar en egen hierarki (**Överordnad platstyp**), som avgör vilka platser som kan vara förälder till en plats. En typ som är markerad som **Är enhetsnivå** är den lägsta nivån i din miljö, den enskilda butiken eller filialen: dess platser innehåller enheter och monitorer, inte andra platser.

En plats typ, namn, beskrivning, förälder och läge redigeras på ett ställe: kortet **Platsinställningar** på platsens sida **Inställningar**. Platsens översikt visar dem med en länk **Redigera i Inställningar**, och listan **Platser** lägger till platser men redigerar dem inte.

Platser som inte innehåller något försvinner i ett steg: **Ta bort tomma platser** i menyn överst i listan **Platser** visar varje plats utan enheter och monitorer (även arkiverade), utan platser under sig och utan slutpunkt, länk, regel eller underhållshändelse som använder den. Den nämner de tio första och tar bort, när du bekräftar, exakt de visade platserna: En plats som under tiden får en enhet eller en monitor behålls. Den är för alla som får ta bort platser.

Kortet **Hierarki** överst på sidan **Platser** ritar trädet. Det förblir hopfällt tills du trycker på **Visa hierarki**, och förblir visat nästa gång om du låter det vara visat. Det listar först platserna på översta nivån, femtio i taget, och en plats underordnade platser när du öppnar den. **Sök efter platser på namn** hittar en plats var som helst i trädet och öppnar platserna ovanför den, och **Dölj platser utan enheter och monitorer** utelämnar varje plats som inte har någotdera i sig eller under sig.

En enhet eller en monitor finns på en plats i taget. En plats underträd är platsen själv plus varje plats under den, och underträdets enheter och monitorer är det som dess hälsa sammanfattas från, så en region utan något eget har ändå en status, eftersom enheterna under den har det.

> [!NOTE]
> En sammanfattning räknas om när statusen för en enhet eller en monitor ändras, när någon av dem flyttar till en annan plats, när en plats flyttar i trädet, och genom en omgång var femte minut som fångar de fall där bara tidens gång ändrade svaret.

## Lägg till en plats

:::steps
### Börja en ny plats
Gå till **Nätverk → Platser** och klicka på **Lägg till Plats**.

### Ange vad platsen är
I steget **Platsinformation** väljer du **Platstyp** (vilken sorts plats det är: en region, en butik, ett datacenter) och skriver ett **Namn**. Fältet **Platskod**, beskrivningen, adressen och den latitud och longitud som fäster platsen på kartan är hopfällda under **Fler fält**: fyll i dem nu eller senare. En platskod är en kort kod, till exempel ett butiks- eller filialnummer (`1216`); [namngivningsregler](/docs/monitor/network-device-monitor#namnge-enheter-enligt-din-namngivningskonvention) sätter in den i enhetsnamn med `{site.code}`.

### Placera den i trädet
I steget **Hierarki** väljer du **Överordnad plats** om platsen ligger under en annan. Lämna det tomt för att hålla platsen på översta nivån.

### Ange dess standardvärden
I steget **Standardvärden för övervakning** väljer du [standardsonden och standardautentiseringsprofilen](#standardvärden-för-övervakning) för enheter som läggs till på platsen, och klickar på **Lägg till Plats**.
:::

På en plats egen sida **Underordnade platser** frågar **Lägg till Underordnad plats** bara efter typen och namnet, på en sida med läget hopfällt, och placerar den nya platsen under den.

### Importera platser från en CSV-fil

För att ta in en hel miljö på en gång öppnar du menyn överst i listan **Platser** och klickar på **Importera från CSV**. Filen behöver en rubrikrad; kolumnerna kan komma i valfri ordning och deras namn är inte skiftlägeskänsliga:

```csv title="sites.csv"
name,siteType,parentName,address,latitude,longitude
North,Region,,,,
Leeds,Market,North,,,
Store 0660,Unit,Leeds,"1 High Street, Leeds",53.7997,-1.5492
```

- `name` och `siteType` är obligatoriska. `siteType` måste vara en av projektets platstyper.
- `parentName` namnger den överordnade platsen, som kan finnas i samma fil: rader utan förälder, eller med en förälder som redan finns, går först, sedan deras barn. Lämna det tomt för en plats på översta nivån.
- En rad vars förälder inte kan hittas hoppas över, och resultaten listar den. **Förhandsgranska import** visar vad filen kommer att skapa innan något skrivs.

## Ändra många platser på en gång

En import av en Meraki-organisation lägger till en plats för vart och ett av dess nätverk, alla på översta nivån. Du öppnar dem inte en i taget: markera dem i listan **Platser**, genom att bocka för rader eller markera alla platser som filtren matchar, och öppna **Massåtgärder**.

| Åtgärd | Vad den gör |
| --- | --- |
| **Ange överordnad plats** / **Rensa överordnad plats** | Flyttar varje markerad plats under platsen du väljer, med alla platser under den, där den räknas in i den platsens hälsa. **Rensa överordnad plats** flyttar dem till översta nivån. En plats behöver en typ för att ligga under en annan, och en plats som en Meraki-import lägger till saknar typ: när några av de markerade platserna saknar typ frågar dialogrutan efter typen de får, och de andra behåller sin. |
| **Ange standardsond** / **Rensa standardsond** | Anger [standardsonden](#standardvärden-för-övervakning) för varje markerad plats, för de enheter som läggs till senare. Enheterna som redan finns där behåller sina sonder. |
| **Lägg till etiketter** / **Ta bort etiketter** | Etiketter grupperar platser så att du kan filtrera och välja dem tillsammans. De avgör inte vem som kan se en plats. |
| **Lägg till ägare** / **Ta bort ägare** | En plats ägare äger larmet som den utlöser när den inte är felfri. Platsens egen sida **Ägare** listar dem. |

Varje åtgärd är en dialogruta och en sparning för hela urvalet, och varje plats går igenom samma kontroller som en redigering på dess egen sida Inställningar. När en åtgärd är klar listar den hur många platser som ändrades, vilka som misslyckades och varför (en plats kan inte hamna under sig själv eller en plats under sig, eller under en plats av en typ som bara innehåller enheter), och vilka den inte ändrade och varför: en plats som redan låg under den överordnade platsen, eller platsen som valts som överordnad.

## Monitorer på en plats

En butik är mer än sitt nätverk. Servern under disken, kassorna och webbplatsen har var sin monitor: Sätt dem på platsen, så räknas deras status bredvid dess enheter, och en butik vars router svarar medan servern är nere står inte längre som grön.

| Var | Vad du gör |
| --- | --- |
| Platsens sida **Monitorer** | **Lägg till monitorer** sätter monitorer du redan har på platsen, **Skapa monitor** gör en ny där, och **Ta bort från platsen** tar en från den. |
| Monitorn | Välj dess **Nätverksplats** under **Fler fält** när du skapar den, eller senare på kortet **Monitordetaljer** på dess översikt. |
| Listan **Monitorer** | Markera monitorer och välj sedan **Ange nätverksplats** eller **Rensa nätverksplats** under **Massåtgärder**. Filtret **Nätverksplats** visar monitorerna på de platser du väljer. |

En monitor av vilken typ som helst kan finnas på en plats, på en i taget. En monitor som bara säger om en nätverksenhet svarar räknas inte bredvid den enheten, så att ett avbrott är en röst: se [Vad som röstar](#vad-som-röstar).

Platsens översikt räknar dess monitorer i en ruta bredvid dess enheter. Tryck på hur många som är offline för att se vilka, och vad som satte deras status. Kartans verktygstips säger samma sak på en rad, till exempel "2 enheter · 1 av 4 monitorer offline". Den som inte får läsa monitorer ser platsens status utan dem.

Mätvärdena som en monitor skriver har dess plats som `siteId`, `siteName` och `siteCode`, [liksom en enhets](/docs/monitor/network-device-monitor#enheter-per-plats-i-diagram), så ett diagram kan rymma båda.

> [!NOTE]
> **Nätverksplats** erbjuds i projekt som använder Nätverk: de som har en plats eller en nätverksenhet.

## Kartan

**Nätverk → Karta** visar dina platser på en karta, inramad där de än ligger; klicka på en plats för att gå ner i den. En plats med platser under sig visar dem, på kartan och som en graf över länkarna mellan dem. En plats utan platser under sig men med egna enheter, eller en plats vars typ är på enhetsnivå, öppnar de enheternas levande topologi.

En markörs färg säger hur platserna bakom den mår:

| Färg | En plats, eller flera nära varandra | En grupp, till exempel en region |
| --- | --- | --- |
| Grön | Alla platser som har en status fungerar. | Alla units som har en status fungerar. |
| Bärnstensgul | Minst en har försämrats, ingen är offline. | Några units är offline eller har försämrats, men färre än hälften är offline. |
| Röd | Minst en är offline. | Minst hälften av de units som har en status är offline. |
| Grå | Ingen har en status än. | Ingen unit har en status än. |

En plats eller unit utan status har inte kontrollerats än, och det är inget tecken på problem: den ändrar aldrig färgen på en markör som också står för andra, och markörens verktygstips säger hur många de är. [Widgeten Nätverkskarta](/docs/dashboards/widgets#network-map) på en instrumentpanel färgar sina markörer på samma sätt, och var och en står för platserna som ligger nära varandra.

Ett projekt som ännu saknar platser har ändå en karta: Map visar i stället dess enheters topologi, och att gruppera enheter i platser placerar dem på kartan efter läge.

## Standardvärden för övervakning

En plats är också där du en gång anger hur enheterna i den övervakas. **Redigera inställningar** på kortet **Platsinställningar** har ett steg **Standardvärden för övervakning** med två fält:

| Inställning | Effekt |
| --- | --- |
| **Standardsond** | Sonden som pingar enheter på den här platsen, och walkar dem via SNMP när de har autentiseringsuppgifter. En enhet som skapas på platsen utan egen sond tar den, och det gör även en enhet som flyttas dit utan någon. |
| **Standardprofil för SNMP-autentisering** | Den [autentiseringsprofil](/docs/monitor/network-device-monitor#snmp-autentiseringsuppgifter-och-autentiseringsprofiler) som enheter på den här platsen walkas med när varken enheten eller dess egen profil har autentiseringsuppgifter. |

Ange båda på en plats så kan en ny enhet där läggas till med bara sin adress: den pingas från sin första avsökning och walkas från sin första avsökning.

De två beter sig olika, med avsikt:

- Sonden kopieras till enheten när enheten skapas på, eller flyttas till, platsen. Att senare ändra en plats standardsond flyttar inte enheter som redan har en: vilken sond som kan nå en enhet är ett faktum om nätverket, inte en preferens att skriva om i bulk från ett platsformulär.
- Autentiseringsprofilen läses live, vid varje avsökning. Ange en på en plats så börjar varje enhet där utan autentiseringsuppgifter att walkas vid sin nästa avsökning, utan någon redigering per enhet; rensa den så pingas de bara igen.

De når också olika långt ner i trädet:

- Sonden når genom hela trädet. En enhet som hamnar på en plats utan standardsond tar närmaste överordnade plats sond, så en sond som anges på en region täcker varje marknad och enhet under den, och en marknad som anger sin egen åsidosätter den för sitt underträd.
- Autentiseringsprofilen läses bara från enhetens egen plats. En enhet i en Unit tar inte en profil som är angiven på dess Region, så ange den på de platser som enheterna faktiskt är kopplade till.

## Så beräknas förälderns hälsa

Varje plats väljer en av två sammanfattningspolicyer, på kortet **Hälsosammanställning** på dess sida **Inställningar** (**Policy för sammanställning**).

### Sämsta status (standard)

Den sämsta status som någon enhet eller monitor i underträdet rapporterar blir platsens status. Hur allvarlig en status är följer av dess prioritet som monitorstatus: ett nytt projekts statusar är Operational (1), Degraded (2) och Offline (3), och högre är värre. En enda enhet eller monitor som är offline gör platsen offline, hur många friska som än står bredvid den.

Det är rätt svar för en Unit. Fyra switchar och en brandvägg i en byggnad är inte oberoende: att en av dem är mörk är ett problem på den adressen, och att räkna medelvärde döljer ett verkligt avbrott.

Det är oftast fel svar för en region över fyrahundra butiker. En mörk switch i butik 12 000 målar hela regionen Offline: sant i snävaste mening och oanvändbart i varje praktisk mening, eftersom regionen då är röd så fort någon butik någonstans har ett problem, och slutar säga något.

### Procentandel nere

Platsens status avgörs av den andel av underträdets rapporterande enheter och monitorer, räknade tillsammans, som inte har en driftstatus:

| Andel nere | Platsens status |
| --- | --- |
| 0 % | Operational |
| Över 0 %, under tröskelvärdet | Degraded: den projektstatus som varken är i drift eller offline, eller Offline när projektet saknar en sådan |
| Vid eller över tröskelvärdet | Offline |

Tröskelvärdet anges per plats, som **Offline-tröskel (%)**, och är 50 som standard.

Inget nere är Operational hur lågt tröskelvärdet än sätts: ett tröskelvärde på 0 betyder "vad som helst nere gör detta offline", inte "en frisk region är offline".

### Vad som röstar

Båda policyerna är överens här, och det spelar större roll än det låter:

- Arkiverade enheter röstar aldrig. De är avvecklade: de behåller sin plats men hålls utanför.
- Enheter som aldrig har rapporterat något röstar aldrig. En enhet som väntar på sin första avsökning är inget bevis på ett avbrott, så den hålls utanför båda sidorna av andelen, och en region som är halvvägs genom introduktionen bedöms efter den halva som har svarat.
- En enhet som ingen avsöker, eftersom dess avsökning är avstängd eller den saknar sond, röstar inte heller: det dess senaste avsökning såg säger inget om nu. Den röstar igen efter sin första avsökning när något avsöker den igen.
- En sondavsökt enhet, den normala sorten, röstar med utfallet av sin senaste avsökning: nåbar via ping eller SNMP, inte hur länge sedan den senast lyckades. En enhet som svarar på ping medan dess SNMP-walk misslyckas är nåbar och röstar så; platsen säger att den är uppe, och enhetens rad säger **SNMP failing** så att någon rättar autentiseringsuppgifterna.
- En enhet med bunden monitor, en som har bytts till åsidosättningen med bunden monitor på sin sida Inställningar, röstar med statusen för den monitor som är bunden till den, eftersom inget avsöker den. Utan något bundet har den aldrig rapporterat, så den röstar inte alls.
- En enhet med bunden monitor vars monitor inte kontrolleras, eftersom dess övervakning är avstängd eller den är arkiverad, röstar inte heller: den status monitorn har är bara det dess senaste kontroll såg. Enheten står som **Väntar**, med **Övervakning avstängd** eller **Övervakning arkiverad** bredvid, tills monitorns övervakning slås på igen eller den avarkiveras.
- En monitor på platsen röstar med sin egen status. En som är arkiverad, eller som har övervakningen avstängd, röstar inte: dess status är bara det dess senaste kontroll såg.
- En monitor som bara säger om en nätverksenhet svarar röstar inte där den enheten räknas, så att ett avbrott är en röst. Det är monitorn som är bunden till en enhet, en nätverksenhetsmonitor som övervakar den, och en Ping- eller IP-monitor som har lagts till eller gjorts för den. En monitor av en port eller en webbplats på samma enhet röstar för sig själv: den kan vara nere medan enheten svarar.
- En monitor som en pågående underhållshändelse täcker röstar inte förrän händelsen är slut.

En nätverksenhetsmonitor på en sondavsökt enhet ändrar inte hur enheten röstar. En monitor med ett kriterium "gränssnitt nere, alltså Offline" skulle stämpla Offline på en switch som svarar på varje ping, och en enda mörk port skulle göra en hel plats röd medan varje enhetsrad under den visar Up: platsen skulle säga emot den lista som den sammanfattar. För en avsökt enhet är avsökningen källan till dess hälsa; monitorn finns där för att skapa incidenter.

### Välj en policy

En rimlig start för en franchisemiljö:

| Nivå | Policy | Varför |
| --- | --- | --- |
| Unit eller butik | Sämsta status | En enhet eller monitor nere är en plats med problem. |
| Marknad | Procent, tröskelvärde runt 50 % | En marknad med hälften av sina butiker nere är nere. |
| Region | Procent, tröskelvärde 25 % till 50 % | Ett fel i en enskild butik gör regionen Degraded, inte Offline, och den blir Offline när något systematiskt händer. |

Policyn anges per plats, så du kan ge regionraderna procentpolicyn och låta allt under dem ha standardpolicyn.

## Upptid

Varje plats har en statustidslinje: en rad per ändring av dess sammanfattade status, öppnad när statusen ändras och stängd när den ändras igen. Upptiden räknas fram från den:

- Tid i en status som inte är markerad som i drift är nertid.
- Överlappande rader slås ihop, så ingen sekund räknas två gånger.
- Tid som inte täcks av någon rad räknas som uppe. Tidslinjen får rader först när en sammanfattning har körts, och avsaknad av bevis är inget avbrott.
- En rad som fortfarande är öppen löper till slutet av det uppmätta fönstret.

Degraded är inte i drift, så det räknas också som nere. Med båda policyerna är alltså en plats upptid den andel av tiden då inget av det som rapporterar under den var nere: policyn ändrar vilken status ett partiellt avbrott visar, Degraded eller Offline, inte om det räknas.

En plats utan några tidslinjerader alls visar `—` i stället för 100 %: en plats som inget någonsin har sammanfattats för är inte övervakad, inte perfekt.

### Daglig upptid

Bredvid siffran för 30 dagar visar varje plats översikt **Drifttid (24 h)**, och dess sida **Statustidslinje** visar de senaste 24 timmarna, 7, 30 och 90 dagarna, och en stapel per dag för de senaste 30.

Ett medelvärde över 30 dagar kan inte visa en dålig dag. En hel dags avbrott i ett fönster på 30 dagar kostar 3,3 procentenheter, så en plats som var mörk en hel tisdag rapporterar ändå 96,7 % för månaden, en siffra som ser ut som en avrundning. De dagliga staplarna placerar samma data där en dålig dag är en dålig stapel.

Dagar är glidande skivor på 24 timmar som slutar nu, inte kalenderdagar: enheterna, den som tittar och servern kan var och en befinna sig i olika tidszoner, och det finns ingen "dag" som de skulle vara överens om.

### Förälderns upptid är inte ett medelvärde av barnens upptid

En förälders upptid kommer från förälderns egen tidslinje, som dess sammanfattningspolicy har producerat, inte från medelvärdet av barnens procentsatser.

Ett medelvärde över barn väger en butik med två enheter lika tungt som ett distributionscenter med tvåhundra. En förälders egen tidslinje ger i stället en avläsning som du kan säga i en mening: den andel av tiden då ingenting alls i regionen var nere. Den är sträng med avsikt, så läs den på en stor region tillsammans med de dagliga staplarna, och med statusen, som säger om ett partiellt avbrott var Degraded eller Offline.

## Schemalagt underhåll för nätverksplatser

Koppla platser till en underhållshändelse under **Andra påverkade resurser**, i händelsens steg **Berörda resurser**, som du skulle göra med en värd. En plats egen sida **Schemalagt underhåll** listar de händelser som är kopplade till den, och dess **Skapa underhållshändelse** öppnar formuläret med platsen redan vald.

Ett fönster på en förälder täcker allt under den: ett fönster på en region täcker varje marknad och enhet i den, inklusive platser som skapats efter att fönstret schemalades, så ett regionalt operatörsbyte behöver inte räkna upp fyrahundra butiker.

Täckningen når bara nedåt. Ett fönster på en Unit sätter inte dess region i underhåll: regionen förväntas fortfarande vara uppe, och ett verkligt fel i en annan enhet under samma timmar räknas fortfarande mot den.

### Vad ett underhållsfönster ändrar

| Under fönstret | Vad som händer |
| --- | --- |
| Platsens livestatus | Oförändrad. En enhet som är avstängd för planerat arbete visar fortfarande Offline på kartan och i trädet, med en märkning "Under underhåll" bredvid: den som tittar på den behöver veta att den är avstängd. |
| Platsens upptid | Fönstret tas bort från både nertiden och den uppmätta perioden. Två timmars underhåll gör dagen 22 timmar lång, och inget inom de två timmarna räknas åt något håll. |
| Hälsosammanfattningen för dess överordnade platser | Det underhållna underträdets enheter och monitorer slutar rösta, så regionen blir inte röd av ett byte som stod i kalendern. |
| Upptiden för dess överordnade platser | Opåverkad, utan något att rätta, eftersom det planerade avbrottet aldrig nådde deras tidslinjer. |

Den sista raden är skälet till att överordnade platser hanteras genom att hålla tillbaka röster i stället för att ta bort fönstret från deras upptid: att ta bort det från regionens period skulle också radera ett verkligt fel någon annanstans i regionen under samma timmar.

Upptiden rättas med händelsens angivna start- och sluttid, inte med när en process flyttade den mellan tillstånd, så siffran kan kontrolleras för hand mot kalendern. En dag som helt faller inom ett fönster ritas som underhåll i de dagliga staplarna i stället för som en perfekt dag, och bidrar inte till medelvärdet.

### Samspel med monitorer

Att koppla en monitor till samma händelse gör fortfarande det det alltid har gjort: den monitorns aktiva övervakning pausas under fönstret, och den röstar inte på sin plats förrän händelsen är slut. De två är oberoende: koppla platsen för att hålla den utanför sammanfattningen och dess upptid, och koppla monitorerna för att få dem att sluta varna. Ett fönster på bara platsen pausar inte monitorerna på den.

## Larm på en plats

Kortet **Larm** på en plats sida **Inställningar** har **Larma när den inte är felfri**: ett larm öppnas när platsens sammanfattning övergår till en status som inte är i drift, och löser sig själv när platsen återhämtar sig. **Larmallvar** anger dess allvarlighetsgrad; tomt betyder projektets allvarligaste. Platsens ägare, på dess sida **Ägare**, äger larmet.

Den varnar bara för ändringen: att slå på den för en plats som redan är ohälsosam förbereder nästa ändring i stället för att varna om det förflutna. Degraded är inte i drift, så en plats med procentpolicyn varnar så snart en av dess rapporterande enheter eller monitorer är nere, precis som en plats med policyn för sämsta status; larmet förblir öppen, utan en andra, medan platsen växlar mellan Degraded och Offline, och dess titel namnger den status som platsen nådde först.

När inget på en plats rapporterar en status längre, eftersom avsökningen av dess enheter är avstängd, de saknar sond, monitorerna på platsen eller bakom dess enheter har övervakningen avstängd, är arkiverade eller har tagits bort, eller allt har flyttats till andra platser, går platsen tillbaka till ingen status i stället för att behålla den senaste, och dess öppna larm löses med det som orsak. En enhet eller en monitor som rapporterar ett problem igen öppnar ett nytt larm. När en plats tas bort löses även dess öppna larm.

## Felsökning

:::details En region är alltid röd
Platsen har policyn för sämsta status, så en enda enhet eller monitor som är offline någonstans under den gör den offline. Byt regionen till **Procentandel nere** på dess kort **Hälsosammanställning**, med ett tröskelvärde som motsvarar hur mycket av regionen som måste vara nere innan du kallar den nere.
:::

:::details En plats visar — i stället för en upptid
Ingen sammanfattning har någonsin körts för platsen, så den har inga tidslinjerader: den är inte övervakad, inte perfekt. Lägg till enheter eller monitorer på platsen, eller på platserna under den, så startar nästa sammanfattning dess tidslinje.
:::

:::details En enhet räknas inte för sin plats
Arkiverade enheter, och enheter som inte har rapporterat än, röstar aldrig. En enhet med bunden monitor utan någon monitor bunden har inte heller rapporterat. Kontrollera enhetens status: en enhet som står som **Väntar** börjar rösta efter sin första avsökning. En enhet med **Övervakning avstängd** eller **Övervakning arkiverad** bredvid röstar igen så snart dess monitors övervakning slås på igen eller monitorn avarkiveras. En enhet med **Avfrågning avstängd** eller **Ingen sond** bredvid röstar igen efter sin första avsökning när dess avsökning har slagits på igen eller den har en sond.
:::

:::details En monitor räknas inte för sin plats
En arkiverad monitor, en med övervakningen avstängd och en som en pågående underhållshändelse täcker röstar inte. Det gör inte heller en monitor som bara säger om en nätverksenhet svarar, där den enheten själv räknas: [Vad som röstar](#vad-som-röstar) säger vilka det är.
:::

:::details En plats har ingen status längre
Inget på platsen rapporterar en status: dess enheter har avsökningen avstängd eller saknar sond, monitorerna på den eller bakom dess enheter har övervakningen avstängd, är arkiverade eller har tagits bort, eller så har allt flyttats till andra platser, så platsens senaste status togs bort och dess larm löstes. Slå på avsökningen igen för de enheterna, tilldela dem en sond, eller slå på övervakningen igen för de monitorerna eller avarkivera dem, så beräknas platsens status igen.
:::

:::details En plats larm utlöstes inte
**Larma när den inte är felfri** utlöses vid en övergång från en status i drift till vilken annan som helst, så en plats som redan var ohälsosam när du slog på den varnar vid sin nästa ändring, efter att den har återhämtat sig. Kontrollera också att det som finns på den röstar: arkiverade enheter och monitorer, enheter som väntar på sin första avsökning, enheter som ingen avsöker och monitorer med övervakningen avstängd gör det aldrig, och inget på en plats under underhåll röstar i sammanfattningarna ovanför den.
:::

## Nästa steg

:::cards
- [Nätverksenhets-övervakning](/docs/monitor/network-device-monitor): Lägg till, avsök och varna för de enheter som kopplas till de här platserna.
- [Enheter per plats i diagram](/docs/monitor/network-device-monitor#enheter-per-plats-i-diagram): Jämför latens, paketförlust eller porttrafik mellan dina platser.
- [Nätverkstrafik](/docs/monitor/network-traffic): Se en plats trafik utifrån dess enheters flödesposter.
- [Inventarium](/docs/inventory/overview): Nätverksenheter bredvid alla dina andra tillgångar.
:::
