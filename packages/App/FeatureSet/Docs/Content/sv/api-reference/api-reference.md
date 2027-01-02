# OneUptime API-referens

Allt du kan göra i OneUptimes instrumentpanel kan du också göra via dess REST-API: automatisera återkommande arbete, koppla OneUptime till dina andra verktyg eller bygga egna integrationer. Den här sidan visar hur du gör din första begäran och vilka regler varje begäran följer. Varje slutpunkt och varje fält finns i den [fullständiga API-referensen](/reference).

:::cards
- [Gör din första begäran](#gör-din-första-begäran): En API-nyckel, ett huvud och ett curl-kommando.
- [Begäranden och svar](#begäranden-och-svar): De sex begäranden som varje resurs har, och vad varje statuskod betyder.
- [Planer och API:t](#planer-och-apit): Vad en plan säljer, och vad som fortfarande fungerar under den.
- [Namnge och skriva poster](#namnge-och-skriva-poster): ID:n, referenser, brytare och fälten som OneUptime fyller i.
- [Tillstånd och episoder](#tillstånd-och-episoder): Tillståndet som en post börjar i och går igenom.
- [Vad en begäran kan nå](#vad-en-begäran-kan-nå): Läsningar, ändringar och raderingar, ett projekt i taget.
:::

## Så besvaras en begäran

API:t är uppbyggt kring REST: vanliga HTTP-metoder och statuskoder, JSON in och JSON ut. Varje begäran har med sig en API-nyckel och går igenom några kontroller. Den första kontrollen som den inte klarar svarar med en statuskod och `{ "message": "..." }`, så meddelandet säger vad som stoppade den.

```mermaid title="Kontrollerna som en begäran går igenom"
flowchart TB
    R["En begäran med<br/>ett ApiKey-huvud"] --> K["Är API-nyckeln giltig?<br/>Om inte: 400"]
    K --> P["Har projektet rätt<br/>plan? Om inte: 402"]
    P --> A["Får nyckeln göra detta?<br/>Om inte: 404 eller 422"]
    A --> V["Är varje post den<br/>namnger din?<br/>Om inte: 400"]
    V --> OK["Svaret, med 200"]
```

## Gör din första begäran

Alla API-begäranden autentiseras med en API-nyckel. En nyckel tillhör ett projekt och gör det som dess behörigheter tillåter.

:::steps
### Skapa en API-nyckel

Öppna **Projektinställningar → Avancerad → API-nycklar** och klicka på **Skapa API-nyckel**. Ge den ett **Namn** och välj under **Åtkomst** vad den får göra: **Projektadministratör**, **Projektmedlem**, **Tittare** eller **Välj behörigheter senare** för att lägga till enskilda behörigheter på nyckelns sida. Nyckeln upphör om ett år, om du inte väljer ett annat datum under **Avancerad**.

### Kopiera nyckeln

OneUptime visar nyckeln en gång, i dialogrutan **Kopiera din API-nyckel**: kopiera den innan du trycker på **Klar**, eftersom ingen sida visar den igen. Håll den utanför din kod:

```bash
export ONEUPTIME_API_KEY="your-api-key"
```

### Skicka en begäran

Lista de tio första monitorerna. Nyckeln läser sitt eget projekt, så begäran namnger inget projekt:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/get-list?skip=0&limit=10' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "select": { "name": true } }'
```

Svaret är `{ "data": [...], "count": ... }`: monitorerna, och hur många det finns totalt. På en egendriven installation använder du din egen OneUptime-adress i stället för `https://oneuptime.com`.
:::

### Exempel för varje resurs

Varje resurs i OneUptimes instrumentpanel har en sektion **Utvecklare** i sidomenyn, hopfälld tills du öppnar den. Dess sida **API** har `curl`-kommandon som är klara att köra för den resursen, riktade mot ditt OneUptime och ifyllda från ditt eget projekt: läs, ändra och radera den från resursens egen sida, eller lista, räkna och skapa från en listsida (till exempel **Monitorer**). Kommandona läser din API-nyckel från miljövariabeln `ONEUPTIME_API_KEY`.

Exemplen är skrivna för resursen. På listan **Incidenter** visar till exempel listbegäran sitt svar med din första incident, filtren hittar incidenter som inte är lösta, av en allvarlighetsgrad, om en monitor eller från de senaste sju dagarna, med dina egna tillstånd, allvarlighetsgrader och monitorer, och begäran om att skapa deklarerar en incident med en av dina allvarlighetsgrader, med en rad om vad varje fält är till för. En incidents egen sida läser den med sitt verkliga svar, flyttar den till en annan av dina allvarlighetsgrader och har de vanliga uppgifterna: bekräfta och lös den (med projektets egna tillstånd), och lägg till interna eller offentliga anteckningar. Varje API-sida slutar med resursens slutpunkter.

## Begäranden och svar

Varje resurs har samma begäranden, under `https://oneuptime.com/api` och resursens sökväg, som `/monitor` eller `/incident`:

| Begäran | Metod och sökväg | Vad kroppen innehåller |
| --- | --- | --- |
| Lista | `POST /api/<resource>/get-list` | `query`, `select` och `sort` |
| Räkna | `POST /api/<resource>/count` | `query` |
| Läs en | `POST /api/<resource>/<id>/get-item` | `select` |
| Skapa | `POST /api/<resource>` | `{ "data": { ... } }` |
| Ändra en | `PUT /api/<resource>/<id>` | `{ "data": { ... } }`, fälten som ska ändras |
| Radera en | `DELETE /api/<resource>/<id>` | Ingenting |

`POST /api/<resource>/<id>/update-item` och `POST /api/<resource>/<id>/delete-item` ändrar och raderar också en post, för klienter som bara skickar `POST`.

### Filtrera, sortera och bläddra

En lista eller en räkning tar en `query`. Ett fält med ett värde matchar det värdet; ett objekt med en `_type` jämför:

| `_type` | Matchar |
| --- | --- |
| `Search` | Text som innehåller `value` |
| `NotEqual` | Allt utom `value` |
| `GreaterThan`, `LessThan` | Senare datum eller större tal, eller tidigare och mindre |
| `InBetween` | Datum eller tal mellan `startValue` och `endValue` |
| `Includes` | Något av värdena i `value` |
| `IsNull`, `NotNull` | Inget värde, eller vilket värde som helst |

Ett fält i en post som resursen namnger filtreras under dess relation: `"user": { "name": { "_type": "Search", "value": "ada" } }` hittar de teammedlemmar vars användare har ett namn som innehåller ”ada”. Att filtrera på ett fält kräver behörighet att läsa det, genom en relation som på själva resursen: ett filter på ett fält du inte får läsa avvisas med en `422` som namnger fältet. Genom en relation avvisas ett fält som bara personen själv får läsa, till exempel en användares tidszon eller personens aviseringsmetoder och jourloggar, för alla, både i ett filter och i en sortering, eftersom relationen kan namnge vems post som helst.

En resurs med ägare - en monitor, en incident, en jourpolicy och varje annan med användar- och teamägare - filtreras också efter vem som äger den, under `owners`: `"owners": { "_type": "OwnedBy", "userIds": ["..."], "teamIds": ["..."] }` hittar de poster som en eller flera av de personerna och teamen äger. `match` är `AnyOf` om du inte anger den: `NoneOf` hittar de poster som ingen av dem äger, även poster utan ägare, och `AnyOwner` och `NoOwner` hittar de poster som har någon ägare eller ingen, utan att namnge någon. Ett teams medlemmar är inte ägare till det som teamet äger. Ett filter namnger högst 1 000 personer och team tillsammans, en resurs utan ägare avvisar det med en `400`, och att filtrera på ägare utan behörighet att läsa dem nekas med en `422`.

Ett filter kan också namnge personen som skickar det, och personens team, i stället för ID:n: `"me": true` står för dig, och `"myTeams": true` för de team du är medlem i i projektet, så `"owners": { "_type": "OwnedBy", "me": true, "myTeams": true }` hittar de poster som du eller något av dina team äger. De läses varje gång begäran skickas, så en sparad fråga som någon annan skickar igen hittar den personens poster, och `myTeams` följer dig när du går med i och lämnar team. De används med `userIds`, `teamIds` och `NoneOf` som ID:n. En API-nyckel är ingen person och har inga team: ett filter med något av dem, skickat med en API-nyckel, avvisas med en `400`.

`select` namnger fälten som ska returneras, och `_id` kommer alltid med. `sort` ordnar dem, `ASC` eller `DESC`; utan sortering kommer de nyaste först. En lista returnerar 10 poster om du inte anger `limit`, upp till 10 000, och `skip` hoppar först över så många: fortsätt att öka `skip` med `limit` tills du har `count` av dem. På en lång lista tar det tid att räkna varje träff: lägg till `countUpTo`, till exempel `10000`, så slutar räkningen där, eller vid sidans slut om det är längre fram. När fler poster matchar är `count` där räkningen slutade, och svaret har också `"isCountCapped": true`: med `"countUpTo": 1` säger det om fler poster följer efter sidan. Lägg till `?output-type=csv` i en listbegäran för CSV i stället för JSON. Ett `select` som namnger ett fält dina behörigheter inte låter dig läsa avvisas med en `422` som namnger fältet; lägg till `"readableColumnsOnly": true` i en list- eller `get-item`-begäran, så utelämnas de fälten ur svaret i stället.

Ett fälts ordning kan också säga var posterna utan värde i det hamnar: `{ "declaredAt": { "direction": "DESC", "nulls": "LAST" } }` sätter de senaste först och de utan värde sist, och `FIRST` sätter dem först. En relation till en post sorterar efter ett fält i posten den namnger: `{ "incidentSeverity": { "order": "ASC" } }` listar incidenter i ordningen för deras allvarlighetsgrader. En relation som bara får en riktning, som i `{ "incidentSeverity": "DESC" }`, avvisas med en `400` som i stället namnger ett fält att sortera efter, och detsamma gäller en relation till många poster, som en incidents `labels`: varje incident har en lista av dem, och en lista har inget enda värde att ordna incidenter efter. Att sortera efter ett fält kräver också behörighet att läsa det, genom en relation som på själva resursen: en sortering efter ett fält du inte får läsa avvisas med en `422`.

Till exempel de monitorer vars namn innehåller ”checkout”, skapade sedan början av 2026, de nyaste först:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/get-list' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "query": {
      "name": { "_type": "Search", "value": "checkout" },
      "createdAt": { "_type": "GreaterThan", "value": "2026-01-01T00:00:00.000Z" }
    },
    "select": { "name": true, "createdAt": true },
    "sort": { "createdAt": "DESC" },
    "limit": 100
  }'
```

Datum och id:n utöver `_id` kommer inslagna, som `{ "_type": "DateTime", "value": "..." }` och `{ "_type": "ObjectID", "value": "..." }`: läs dem från `value`.

Varje id som en begäran filtrerar på eller skriver - `_id`, ett fält som `monitorId` och varje post som en relation listar, som `"labels": [{ "_id": "..." }]` - är ett UUID, skickat som text eller inslaget så som det kommer tillbaka. Allt annat, som text som inte är ett UUID eller ett objekt i stället för ett id, avvisas med en `400` som namnger fältet och säger om det stod i `query` eller i `data`, och ingenting läses eller skrivs:

```text
Invalid ID for "currentIncidentStateId" in the query: "resolved". An ID is a UUID, such as "550e8400-e29b-41d4-a716-446655440000".
```

### Räkna per grupp

`POST /api/<resource>/count-by-group` berättar i en enda begäran hur många av posterna som en `query` matchar som har varje värde av ett till tre fält: monitorerna med varje status, till exempel, och hur många av dem som är pausade. Ange fälten i `groupBy`, vart och ett en gång:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/count-by-group' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "query": {}, "groupBy": ["currentMonitorStatusId", "disableActiveMonitoring"] }'
```

Svaret är `{ "groups": [{ "values": { ... }, "count": 12 }], "hasMore": false }`: varje grupps värde i varje fält, och hur många poster som har dem. Ett värde är JSON: ett ID som text, ett datum som ISO-text, `null` för inget. De största grupperna kommer först, högst 1 000 av dem, och `hasMore` är `true` när det fanns fler.

Ett fält med få värden kan grupperas: ID:t för en annan post, en brytare, kort text som en status eller en typ, eller ett tal. Postens eget `_id`, ett fält som är unikt för varje post, en hemlighet och ett datum kan inte det, och en `groupBy` som anger ett av dem avvisas med en `400`, liksom en som inte anger något fält, fler än tre eller ett fält två gånger. Ett fält du inte får läsa avvisas med en `422`, som en lista som väljer det skulle avvisas. Liksom `/count` räknar den bara de poster du får läsa: en privat incident bara för dem som får se den. Vissa resurser avvisar en räkning per grupp med en `400`, bland dem larm: deras läsningar döljer poster för vissa läsare på sätt som en räkning per grupp inte kan följa. Räkna dem med `/count`, ett värde i taget. Den [fullständiga API-referensen](/reference) visar fälten som varje resurs kan grupperas efter.

### Statuskoder

| Kod | Vad den betyder | Läs mer |
| --- | --- | --- |
| `200` | Den gick igenom. En lista eller en räkning svarar med de poster du får läsa, inga när det inte finns några. | [Läsa en post via dess ID](#läsa-en-post-via-dess-id) |
| `400` | Begäran är felaktig: API-nyckeln är ogiltig, ett värde är inte tillåtet, ett fält kan inte skrivas, en post som den namnger är inte din, eller den ändrar flera projekt på en gång. Meddelandet säger vad som är fel. | [Poster som en begäran namnger](#poster-som-en-begäran-namnger) |
| `402` | Projektets plan omfattar inte det som begäran använder. Meddelandet namnger planen. | [Funktioner som din plan inte omfattar](#funktioner-som-din-plan-inte-omfattar) |
| `404` | Posten finns inte, ligger i ett annat projekt eller är en som du inte får läsa: samma svar för var och en. | [Ändra eller radera en post som du inte får läsa](#ändra-eller-radera-en-post-som-du-inte-får-läsa) |
| `413` | Kroppen är större än vad OneUptime tar emot i begäran: 1 MB med högst 100 000 JSON-värden i de flesta begäranden, och 50 MB i en som skickar en fil, en instrumentpanel eller en statussida. Meddelandet anger gränsen. På en server som du själv driver höjer `REQUEST_BODY_MAX_BYTES` och `REQUEST_BODY_MAX_JSON_VALUES` gränsen för de flesta begäranden. | [Begäranden och svar](#begäranden-och-svar) |
| `422` | Du får inte göra detta: API-nyckeln har ingen behörighet för den här sortens post, du får läsa posten men inte ändra den, eller så utesluter en behörighets etiketter den. Meddelandet säger varför. | [Ändra eller radera en post som du inte får läsa](#ändra-eller-radera-en-post-som-du-inte-får-läsa) |
| `500` | Något misslyckades på servern. När ägaren till en ny post inte kan skrivas tas posten bort igen, så att skapandet kan försökas igen. | [Poster som en begäran namnger](#poster-som-en-begäran-namnger) |

## Planer och API:t

### Funktioner som din plan inte omfattar

I OneUptime Cloud säljs vissa resurser i en plan: SSO-leverantörer och SCIM-anslutningar i **Scale**; API-nycklar, jourscheman samt aviseringsregler och sammanfattningar för Slack och Microsoft Teams i **Growth**, bland andra. Att skapa en, ändra en eller slå på en kräver den planen. Under den avvisas begäran med `402 Payment Required`, och meddelandet namnger planen.

Vissa inställningar för en resurs säljs i en plan på samma sätt. Till exempel: en statussida som är privat, som döljer en av sina listor, eller som har anpassad HTML, CSS eller JavaScript, e-postrapporter, prenumeranter via SMS, Slack, Microsoft Teams eller webhook, eller en lista över tillåtna IP-adresser; en instrumentpanel som delas offentligt, eller dess lista över tillåtna IP-adresser; ett formulärs lista över tillåtna IP-adresser; ett projekts granskningsloggar. Guiden för var och en, och instrumentpanelen bredvid inställningen, namnger planen som den kräver. En sådan inställning kräver sin plan varje gång den skrivs - när resursen skapas med den som när den ändras senare - så ett skapande som slår på en av dem under planen avvisas också med `402`. En inställning som står kvar på sitt standardvärde, eller återställs till det, fungerar på alla planer: ett skapande som lämnar de här inställningarna orörda går igenom, och det gör också en Terraform-konfiguration som inte anger dem.

Det som ett projekt redan har går fortfarande att hantera oavsett plan, till exempel när en provperiod tar slut eller planen sänks:

- du kan radera de posterna;
- du kan slå av en, på en resurs med ett fält `isEnabled`, genom att skicka `"isEnabled": false` och inget annat;
- du kan lista och läsa dem som ett projekt behöver hitta efter att planen har sänkts - för att slå av dem, eller för att se vad som har stoppats: SSO-leverantörer, SCIM-anslutningar, API-nycklar och deras behörigheter, jourscheman samt aviseringsregler och sammanfattningar för Slack och Microsoft Teams.

De vanliga behörigheterna avgör fortfarande vem som får göra vad, precis som på planen. Att läsa de andra resurser som en plan säljer, som mallar, anpassade fält, monitorgrupper, jourloggar och formulärsvar, kräver fortfarande planen: att läsa dem är att använda funktionen. En API-nyckels behörigheter raderas inte en i taget under **Growth**, eftersom en raderad blockeringsbehörighet skulle ge nyckeln mer åtkomst; radera nyckeln i stället.

### API-nycklar och SCIM under sin plan

I OneUptime Cloud fungerar ett projekts API-nycklar bara medan projektet har **Growth** eller högre, och dess SCIM-anslutningar - projektets egna och dess statussidors - fungerar fullt ut bara medan det har **Scale** eller högre. När projektet hamnar under den planen:

- Varje begäran som görs med en av projektets API-nycklar avvisas med `402 Payment Required`, vad den än ber om: REST-API:t, och allt som anropar det med en API-nyckel - Terraform, CLI:t `oneuptime`, MCP-klienter som är anslutna med en API-nyckel, arbetsflöden som skickar en i ett begärandehuvud, och dina egna skript. Meddelandet namnger planen: `API keys need the Growth plan. This project's plan does not include them, so its API keys stopped working. The keys are kept: upgrade the project to Growth in Project Settings > Billing and Invoices > Billing and they work again.`
- Dess SCIM-anslutningar tar bara bort personer. Att inaktivera och radera personer, och ta bort dem från grupper, fungerar fortfarande, så den som slutar förlorar fortfarande sin åtkomst; varje SCIM-begäran som skulle lägga till eller ändra personer eller grupper avvisas med `402`, i SCIM-felformatet, så att din identitetsleverantör visar varför ([SCIM under planen Scale](/docs/identity/scim#under-planen-scale)).

Inget raderas eller slås av. Nycklarna och anslutningarna behålls, och de fungerar fullt ut igen, som de är, så snart projektet är tillbaka på planen: inga nya nycklar att skapa, inget att konfigurera om i din identitetsleverantör. En planändring får effekt inom en minut.

Under **Growth** listar **Projektinställningar** > **Avancerad** > **API-nycklar** de nycklar som projektet fortfarande har och säger att de har stoppats, så att vilken som helst av dem kan raderas (återkallas) på alla planer. Att skapa eller ändra nycklar kräver **Growth**. **Projektinställningar** > **Fakturering och fakturor** > **Fakturering** anger hur många API-nycklar en lägre plan stoppar och hur många SCIM-anslutningar den begränsar, för varje plan du kan välja, och vad projektets plan har stoppat; Projektägare får ett e-postmeddelande när en planändring stoppar dem. Ägarna till projekt som redan låg under de här planerna när detta började får ett e-postmeddelande som säger vad som stoppades och hur det slås på igen.

Bara ett projekts API-nycklar och SCIM-anslutningar påverkas. Personer påverkas inte: inloggning i instrumentpanelen, och MCP-klienter som är anslutna genom inloggning, fungerar som förut. Intagningsnycklar för telemetri, sondnycklar och agentnycklar är inte API-nycklar och fortsätter att fungera. Egendrivna installationer har inga planer, så för dem ändras ingenting.

## Namnge och skriva poster

### Hitta ID:t för en resurs

Begäranden som läser, ändrar eller raderar en resurs namnger den med dess ID, ett UUID. På resursens egen sida slutar dess detaljkort med en liten rad **ID** som visar början av ID:t: klicka på ID:t, eller på kopieringsknappen bredvid det, för att kopiera hela ID:t. Listor som erbjuder det har **Visa ID** i en rads meny **⋯**, och ID:t är också den sista delen av sidans adress. Ditt projekts ID är det första på kortet **Projektdetaljer** under **Projektinställningar → Projekt**.

### Poster som en begäran namnger

Många resurser namnger andra poster: en monitor sina etiketter och sonder, en prenumerant på en statussida sin statussida, en nätverksenhet sin plats, en incidentmedlem incidenten och rollen. Varje regel nedan gäller lika för API:t, Terraform och arbetsflöden:

| När en begäran | måste den | Annars |
| --- | --- | --- |
| namnger en post med dess ID | namnge en post i ditt projekt | `400` |
| skapar en post som läses via en annan, som en anteckning | skapa den under en som du får läsa | `400`, eller `422` utan behörighet att läsa den sortens post |
| flyttar en post under en annan | flytta den under en som du får läsa | `400` |
| listar poster, eller namnger en i ett eget fält | namnge poster som din läsbehörighet når | `400` |
| namnger en inställning som innehåller autentiseringsuppgifter | komma från någon som får läsa den sortens inställning | `400` |
| skapar en post eller ger den nya etiketter med en behörighet som är begränsad till etiketter | ge posten en av de etiketterna | `422` |
| namnger en post på två sätt | namnge samma post båda gångerna | `400` |

#### Varje ID måste tillhöra ditt projekt

Varje ID som du skickar för en post som en resurs namnger måste vara en post i ditt projekt — instrumentpanelens väljare erbjuder inget annat — och begäranden från Terraform och arbetsflöden hålls till samma sak. Ett ID för ett annat projekts post och ett ID som inte finns avvisas likadant, med en `400` som namnger fältet och ID:t:

```text
This network device references records that are not in this project: Network Site "…". Please pick values from this project and try again.
```

Personer kontrolleras genom medlemskap: den som inte är medlem i projektet avvisas på samma sätt. En global sond, som alla projekt kan använda, räknas som ditt projekts. En ändring av en resurs kontrollerar bara de ID:n som ändringen lägger till, så en resurs som namnger något som sedan har försvunnit kan fortfarande sparas.

#### Poster som läses via en annan

En post som läses via en annan - en incidents eller ett larms anteckningar och tillståndstidslinje, en statussidas meddelanden, domäner och grupper - måste också namnge en som du får läsa, enligt den regel som en läsning av den följer: en incident utanför de etiketter eller ägare som din behörighet att läsa incidenter når, med en etikett som en blockering av läsning av incidenter tar bort, eller markerad som privat utan att du är bland dess ägare, direkt eller via ett team (Projektägare och Projektadministratörer ser varje privat incident, larm och episod), avvisas med samma `400`, och inget skrivs. Varje statussida som ett meddelande namnger måste vara en som du får läsa, och en nyckel vars behörighet att läsa statussidor bara når några av dem måste namnge minst en. En behörighet att skapa en sådan post kräver en att läsa posten som den skapas under; utan en sådan avvisas skapandet med en `422` som namnger de behörigheter som skulle släppa in den:

```text
You do not have permissions to create Incident Internal Note. It is read through its Incident, and you need one of these permissions to read Incidents: …
```

En ändring som flyttar en sådan post följer samma regel: varje post som den lägger till som överordnad - en annan statussida för ett meddelande, en annan tjänst för en post som läses via sin tjänst - måste vara en som du får läsa, annars avvisas ändringen med samma `400` och inget skrivs. De överordnade som en post redan har kontrolleras inte igen, och en ändring som lämnar den under ingen kräver en behörighet att läsa den sortens post som når alla, precis som ett skapande som inte namnger någon.

#### Ägare

Ägarna till en resurs - användar- och teamägarposterna för en monitor, en jourpolicy, en instrumentpanel och varje annan resurs med ägare - läses på samma sätt via resursen som de äger: att lista, läsa, lägga till och ta bort dem kräver en behörighet att läsa den resursen, under dess etiketter och ägare, och en ägarpost för en resurs som du inte får läsa besvaras som om den inte fanns. Att lägga till och ta bort dem håller sig också till omfattningen av den behörighet som tillåter det: en med omfattningen `Owned` når bara ägarna till resurser som du eller något av dina team äger, och att lägga till en ägare på någon annan resurs nekas med en `422` som säger det.

#### Poster som en skrivning listar eller namnger

De poster som ett skapande eller en ändring listar - en incidents monitorer och jourpolicyer, ett larms tjänster, en underhållshändelses statussidor, en regels runbooks - håller sig till din behörighet att läsa den sortens post när du har en, och i vilket fall som helst till en blockering med etiketter på läsningen av den: en post utanför dem avvisas med samma `400`. En ändring kontrollerar bara de poster som den lägger till i en lista, så de som listan redan innehåller står kvar.

Den enda post som ett skapande eller en ändring namnger i ett eget fält - ett larms monitor, monitorn som en statussidesresurs visar, en kostnadsbudgets tjänst, incidenten som en runbook-körning är kopplad till - håller sig till samma regel, under vilket som helst av sina namn: en post utanför din behörighet att läsa den sortens post, eller med en etikett som en blockering av läsningen tar bort, avvisas med samma `400`. En ändring kontrollerar den bara när den namnger en annan post än den som fältet redan innehåller. OneUptimes globala sonder och AI-agenter, som alla projekt kan använda, är fortfarande öppna för alla projekt. De poster som en mall fyller i åt dig kontrolleras på samma sätt när de har fyllts i, innan något sparas: de monitorer, statussidor och jourpolicyer som en incidentmall lägger till en incident som deklareras från den måste vara sådana som du får läsa, som om du hade valt dem.

#### Inställningar som innehåller autentiseringsuppgifter

En inställning som innehåller autentiseringsuppgifter - en SMTP-server, en leverantör för samtal och SMS, SNMP-autentiseringsuppgifter, en anslutning för videosamtal, en API-nyckel, en extern MCP-server - namnges bara av en anropare som får läsa den sortens inställning: en statussidas `smtpConfig` och `callSmsConfig`, en policy för inkommande samtals `projectCallSMSConfig`, en nätverksenhets eller en plats `snmpCredentialProfile`, en incidents eller ett larms videosamtal `videoCallConnection`, en API-nyckelbehörighets `apiKey` och `externalMcpServers` i en AI-regel. Att namnge en utan behörighet att läsa den sortens inställning - eller med en som en blockering utan etiketter tar bort - avvisas med samma `400`, under vilket som helst av dess namn; en ändring som behåller den inställning som en post redan namnger tillfrågas inte. Nummersökningen och listan över ägda nummer i en policy för inkommande samtal kräver samma läsning av den samtals- och SMS-konfiguration som de namnger.

#### Etiketter och ägare när en post skapas

En behörighet att skapa som är begränsad till etiketter skapar bara poster som har en av dess etiketter - för en post utan egna etiketter, poster under en som har en - om inte en annan behörighet att skapa den sortens post når hela projektet, och en blockering med etiketter på en behörighet att skapa avvisar en post som har en av dess etiketter. Ett skapande utanför dem avvisas med en `422` som namnger etiketterna:

```text
Your access lets you create Status Pages only with one of these labels: Production. Add one of them and try again.
```

En behörighet att skapa med omfånget **Owned** skapar en monitor, en statussida eller en annan post med egna ägare bara för en person, som blir en av dess ägare, och en anteckning eller en annan post som tar sina ägare från posten som den hör till bara under en som du eller ett av dina team äger.

Skaparen görs till ägare direkt efter att posten har sparats, innan något annat händer med den. Om ägarraden inte kan skrivas tas posten bort igen och skapandet avvisas med en `500`, så att ingen post blir kvar som dess skapare inte kunde nå.

#### En ändring av etiketter

En ändring av de etiketter som en post har - dess egna etiketter, eller för en post utan egna etiketter de poster som den namnger - håller sig på samma sätt till din behörighet att ändra den sortens post: med en som är begränsad till etiketter behåller posten minst en av dem, om inte en annan behörighet att ändra den når hela projektet, och en blockering med etiketter på en behörighet att ändra avvisar att ge den en av dess etiketter. En sådan ändring avvisas med en `422` som namnger etiketterna:

```text
Your access lets you change Monitors only with one of these labels: Production. Keep one of them and try again.
```

#### Namnge en post på två sätt

En post kan namnges på två sätt: med dess ID-fält (`monitorId`), eller med relationen (`"monitor": { "_id": "…" }`), vilket är vad instrumentpanelens formulär skickar. Skicka ett av dem. Om en begäran skickar båda måste de namnge samma post: en begäran där de två inte stämmer överens — två olika ID:n, eller ett ID och ett tomt värde — avvisas med en `400` som namnger båda fälten:

```text
Conflicting Monitor references were provided. monitorId and monitor are names for the same field and must hold the same value: send only one of them, or the same id in each.
```

Båda namnen kontrolleras på samma sätt. Reglerna om posten som du namnger gäller vilket namn du än skickar den under: en statussidegrupps överordnade grupp måste ligga på samma statussida, en statussida tar högst tre länkar i sidhuvudet, och en grupps namn måste vara unikt på dess statussida.

#### Namn som en annan post redan har

Team, etiketter, jourpolicyer och jourscheman har var sitt eget namn i ett projekt, oavsett stora och små bokstäver och mellanslag: `Primary`, ` primary` och `PRIMARY` är ett och samma namn. Ett skapande, eller en uppdatering som byter namn på en av dem, till ett namn som en annan av samma slag har avvisas med en `400` som säger det:

```text
There is already an on-call policy called Primary in this project. Pick another name.
```

Många andra slag har också ett eget namn, till exempel allvarlighetsgrader för incidenter, monitorstatusar, statussidor och arbetsflöden, och avvisar ett upptaget namn på samma sätt, både när en post skapas och när den byter namn:

```text
Incident Severity with the same name already exists.
```

Utöver meddelandet innehåller varje sådant avslag en `refusalCode` som säger vad som har namnet. Känn igen avslaget på den koden, inte på meningen, som kan formuleras om:

- `"refusalCode": "name_taken"`: en post i drift har det. Ingenting skrevs, så samma begäran kan skickas igen så snart den posten lämnar namnet: Terraform-providern frågar igen i upp till 30 sekunder.
- `"refusalCode": "name_taken_by_archived"`: bara en arkiverad post har det. Avarkivera den posten, eller välj ett annat namn: att skicka begäran igen hjälper inte, och Terraform-providern gör det inte.

Varje sådant avslag har också `takenById`, ID:t för posten som har namnet, när din nyckel får läsa den, så att ett program kan öppna den posten, eller importera den till Terraform, i stället för att leta efter den. Om en post som din nyckel inte får läsa säger avslaget bara att namnet är upptaget.

En uppdatering som skickar en posts eget namn igen, oavsett skiftläge, är inget namnbyte, så poster som tidigare delade ett namn kan fortfarande ändras och få var sitt namn, men aldrig en annan posts namn. För team, etiketter, jourpolicyer och jourscheman svarar `GET /api/shared-names/team` (eller `label`, `on-call-policy`, `on-call-schedule`) på vilka som delar ett namn: `{"groups": [["<id>", "<id>"]]}`, där varje grupp är de ID:n som din nyckel får läsa, för de poster vars namn läses likadant. Arkiverade etiketter och jourpolicyer räknas inte med.

Ett projekt som kräver unika namn, som ett nytt projekt gör, håller de flesta andra slag som du namnger till samma regel, bland dem monitorer, monitorgrupper, sonder, mallar, API-nycklar och pipelines, med samma koder. Projektets `requireUniqueNames` säger om det gör det, och en Projektägare eller Projektadministratör ändrar det under projektinställningarna i instrumentpanelen:

```text
Another monitor in this project is already called API Health Check, and the project requires unique names. Pick another name.
```

Poster som delade ett namn innan projektet krävde unika namn behåller det tills de byter namn, och en uppdatering kan inte ge flera poster av samma slag samma namn. `GET /api/unique-names/check?tableName=Monitor&name=API%20Health%20Check` svarar på om ett namn är upptaget innan du skickar det, och `GET /api/unique-names/duplicates` listar de namn som projektet har mer än en gång, slag för slag. `GET /api/shared-names/Monitor`, eller tabellnamnet för vilket annat slag som helst som inställningen gäller, svarar på vilka av dess poster som delar ett namn, så som instrumentpanelens listor märker dem: `{"groups": [["<id>", "<id>"]], "createdAt": {"<id>": "<date>"}}`, där varje grupp är två eller fler poster som din nyckel får läsa, med när var och en skapades. Arkiverade poster grupperas för sig, skilda från posterna i drift.

#### Värden som en annan post redan har

Även vissa värden som inte är ett namn hör till en post var: domänen för en statussida, en instrumentpanel eller ett formulär, en projektdomän, identifieraren för en värd eller ett Kubernetes-kluster och behörigheten för en API-nyckel, bland andra. Ett skapande, eller en uppdatering som ändrar ett av dem, till ett värde som en annan post har avvisas med en `400` som säger det:

```text
Status Page Domain with the same fullDomain already exists.
```

Utöver meddelandet innehåller avslaget en `refusalCode` som säger vad som har värdet, och ett `field` som namnger fältet vars värde är upptaget, till exempel `"field": "fullDomain"`. Ett värde av flera fält tillsammans kommer utan `field`. Känn igen avslaget på koden, inte på meningen, som kan formuleras om:

- `"refusalCode": "value_taken"`: en post i drift har det. Ingenting skrevs, så samma begäran kan skickas igen så snart den posten lämnar värdet: Terraform-providern frågar igen i upp till 30 sekunder. Koden gäller också en nyckel som ett annat projekt har haft tidigare, till exempel en monitors hemliga nyckel: välj då en annan.
- `"refusalCode": "value_taken_by_archived"`: bara en arkiverad post har det. Avarkivera den posten, eller välj ett annat värde: att skicka begäran igen hjälper inte, och Terraform-providern gör det inte.

En uppdatering som skickar en posts eget värde igen, oavsett skiftläge, är ingen ändring, så poster som tidigare delade ett värde kan fortfarande ändras och få var sitt värde.

### Brytare

Ett fält som är på eller av - `isEnabled`, `isVisibleOnStatusPage`, `isArchived` och varje annat `true`- eller `false`-fält - tar `true` eller `false`. Text och tal som databasen läser som ett av dem tas som det värdet, på samma sätt för API:t, Terraform och arbetsflöden: `"true"`, `"yes"`, `"on"`, `"1"` och `1` är `true`, och `"false"`, `"no"`, `"off"`, `"0"` och `0` är `false`, oavsett skiftläge. Allt som OneUptime gör med posten behandlar den också som det värdet: en underhållshändelse som skickas med `"isVisibleOnStatusPage": "true"` visar sina bilder på statussidan, och `"isEnabled": "false"` slår av en resurs under dess plan som `false` gör. Varje annat värde, som `"maybe"`, `""` eller `2`, avvisas med en `400` som namnger fältet:

```text
isVisibleOnStatusPage must be true or false.
```

En uppdatering som skriver en posts värden som de redan är ändrar ingenting: den startar inte postens **On Update**-arbetsflöden, skickar inga liveuppdateringar och lägger inte till någon rad i granskningsloggen. `false` skrivet över `false` räknas som samma värde, och det gör även `"false"` skrivet över `false`, ett tal skrivet som sin text, en tid skriven som samma ögonblick i ett annat format, och etiketter skrivna som samma etiketter i valfri ordning. När en uppdatering ändrar några värden och skriver tillbaka andra som de är listar dess rad i granskningsloggen bara de värden som ändrades, och ett arbetsflödes **Fält att bevaka** hör bara dem.

### Värden som skrivs som JSON

Vissa fält innehåller ett JSON-värde med en egen form, till exempel `rotation` och `restrictionTimes` för ett lager i ett jourschema; API-referensen visar varje form bland sina datatyper. OneUptime läser bara nycklarna i den formen, så ett värde som utelämnar nyckeln som säger vad det betyder, stavar den nyckeln på ett annat sätt eller ger den ett värde som OneUptime inte känner till avvisas med en `400` som nämner nyckeln, i stället för att sparas som ett värde som inte gör något:

```text
restrictionTimes.value.restrictionType is missing. Set it to None (on call around the clock), Daily or Weekly.
```

En nyckel som byter namn läses fortfarande under sitt gamla namn: ett lagers begränsningstyp skrivs under `restrictionType`, eller under den äldre stavningen `restictionType`, och ett svar har båda. Den äldre stavningen är inaktuell i svar: de har den fram till den första huvudversionen som släpps den 1 juni 2027 eller senare. Skrivningar läser den alltid.

Ett värde tas också på orden. Ett lagers veckofönster har jour de dagar det nämner, så dess `startTime` och `endTime` måste infalla på dess `startDay` och `endDay` i schemats tidszon. Ett fönster som är daterat på andra dagar avvisas med en `400` som nämner fönstret och ger en tid på den nämnda dagen att skicka i stället:

```text
restrictionTimes.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the schedule's time zone, but its startDay is Monday. A window is on call on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.
```

En jourregels `workingHours` och ett monitorkriteriums `activeHours` innehåller veckofönster av samma form och binds till sina dagar på samma sätt: i regelns `workingHoursTimezone` eller kriteriets `activeHoursTimezone`. Ett kriteriums avvisning nämner kriteriet först. En regels lyder:

```text
workingHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the rule's time zone, but its startDay is Monday. A window of working hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.
```

`serviceHours` för ett SLO och för en statussida innehåller samma fönster och binds till sina dagar i `serviceHoursTimezone`. `null` mäter dygnet runt, och en servicetid som aldrig öppnar avvisas.

### Var ett projekt köptes

Ett projekts återförsäljare, återförsäljarplan och återförsäljarlicens (`resellerId`, `resellerPlanId`, `resellerLicenseId`, och relationerna `reseller` och `resellerPlan`) anges av OneUptime ensamt: när ett projekt skapas med en återförsäljares kampanjkod, och när återförsäljaren ändrar planen. Ett skapande eller en ändring av ett projekt som skickar ett av dem avvisas med en `400` som namnger fältet, vem som än skickar det:

```text
User is not allowed to create on resellerId column of Project. No permission allows it: the column is set by the server, not by a request.
```

### Vem som skapade en post

OneUptime registrerar vem som skapade en post — och vem som arkiverade den, löste den, bekräftade den eller utlöste den — från själva begäran: den person som är inloggad, eller ingen när begäran kommer med en API-nyckel eller från ett arbetsflöde. De här fälten (`createdByUserId` och de andra fälten som slutar på `ByUserId`, med sina relationer som `createdByUser`) är skrivskyddade, och det är även när en post arkiverades eller löstes (`archivedAt`, `markedAsResolvedAt`, `markedAsArchivedAt`): att slå på `isArchived` eller `isResolved` registrerar vem som gjorde det och när, och att slå av det rensar båda. Att skicka en brytare som den redan står behåller vem som slog om den, och när.

API-referensen markerar de här fälten som skrivskyddade. Ett värde som en begäran skickar för ett av dem bredvid andra ändringar ignoreras, så att resten av ändringen går igenom; en uppdatering som inte skickar något annat avvisas med ett meddelande som namnger fälten. Poster som OneUptime självt skapar för någons räkning — en anteckning som postats från Slack eller Microsoft Teams, ett konto som skapats genom en inbjudan — namnger den personen.

### Fält som bara OneUptime skriver

Vissa fält skrivs av OneUptime ensamt: när en telemetrimonitor senast kördes och när den körs nästa gång, vad en agent senast rapporterade, tidsgränserna för ett SLA, när en SCIM-klienthemlighet slutar fungera. API-referensen markerar dem som skrivskyddade och utelämnar dem ur kroppen för skapande och uppdatering. Ett skapande som skickar ett av dem, som en kopia av en post du har läst gör, går igenom utan fältet, och den nya posten får OneUptimes värde. En uppdatering som skickar ett av dem avvisas, och svaret namnger varje sådant fält den skickade:

```text
User is not allowed to update on telemetryMonitorLastMonitorAt column of Monitor. No permission allows it: the column is changed by the server, not by a request.
```

Utelämna de här fälten i en uppdatering. De få som en person ändrar har en egen begäran: att byta ut en SCIM-klienthemlighet anger när den slutar fungera, och `POST /api/host/:id/try-collector-config-again` skickar igen till en värd den insamlarkonfiguration som misslyckades på den. Ett fält som både du och OneUptime ändrar, till exempel en posts `labels`, där etikettregler lägger till etiketter, anger du som förut.

Ett skapande som utelämnade ett fält namnger det i svarets huvud `X-OneUptime-Fields-Left-Out`, med fälten åtskilda av kommatecken; ett svar där inget har utelämnats har inget sådant huvud. CLI:t skriver ut fälten i en anteckning, MCP-serverns svar listar dem i `fieldsLeftOut`, och Terraform-providern visar dem i en varning.

### Lägga till element i en lista och ta bort dem

En ändring kan lägga till poster i en lista, eller ta bort några, utan att skicka hela listan: `addToList` och `removeFromList` namnger de ID:n som ska läggas till och tas bort, lista för lista. Varje element som ändringen inte namnger står kvar, även ett som någon annan eller en etikettregel lägger till i samma ögonblick:

```json
{
  "data": { "name": "Checkout API" },
  "addToList": { "labels": ["<label-id>"] },
  "removeFromList": { "labels": ["<other-label-id>"] }
}
```

Skickat till `PUT /api/monitor/<id>` byter detta namn på monitorn, lägger till en etikett på den och tar bort en annan. Utelämna `data` när ändringen bara lägger till och tar bort element. Ett element är postens ID, eller ett objekt med dess `_id`, som i `data`, och att lägga till ett element som listan redan innehåller, eller ta bort ett som den inte innehåller, ändrar ingenting.

De listor som en ändring kan namnge är de som den fullständiga API-referensen listar under `addToList` för resursens `PUT`-begäran. En ändring som görs på det här sättet kontrolleras som hela den lista den lämnar efter sig skulle ha kontrollerats, enligt reglerna ovan: din behörighet att ändra listan, att varje post den lägger till är en av ditt projekts poster som du får läsa, och de etiketter som en behörighet begränsad till etiketter behåller. En lista som skickas både hel, i `data`, och i `addToList` eller `removeFromList` avvisas med en `400`:

```text
labels is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList.
```

Terraform- och Crossplane-providrarna ändrar en posts etiketter på det här sättet, så en etikett som en regel lägger till medan de körs står kvar: se [Etiketter och andra listor som OneUptime också lägger till i](/docs/terraform/complete-guide#etiketter-och-andra-listor-som-oneuptime-också-lägger-till-i).

## Tillstånd och episoder

### Tillståndet som en ny post börjar i

En incident, ett larm, en incidentepisod och en larmepisod kan skapas i vilket som helst av ditt projekts tillstånd, som fältet **Inledande tillstånd** i deras formulär för att skapa gör: skicka `currentIncidentStateId` (incidenter och incidentepisoder) eller `currentAlertStateId` (larm och larmepisoder), eller relationen. Posten börjar i det tillståndet och dess tillståndstidslinje börjar med det. Utelämna det så börjar den i ditt projekts skapat-tillstånd, det som är flaggat `isCreatedState` — eller, för en incident som deklareras från en mall som har ett inledande tillstånd, i mallens. Ett tillstånd i ett annat projekt avvisas som vilken annan post som helst. Terraforms `current_incident_state_id` och `current_alert_state_id` fungerar på samma sätt. En post som skapas i ditt bekräftat-tillstånd eller senare aviserar ingen, och en som skapas löst grupperas inte heller, åtgärdas inte och undersöks inte av AI, och får ingen kanal i Slack eller Microsoft Teams — se [Deklarerad redan bekräftad eller löst](/docs/incidents/declaring-incidents#deklarerad-redan-bekräftad-eller-löst).

### Ändra en posts tillstånd

En posts tillstånd ändras genom en rad i dess tillståndstidslinje - `POST /api/incident-state-timeline`, `/api/alert-state-timeline`, `/api/incident-episode-state-timeline`, `/api/alert-episode-state-timeline` eller `/api/scheduled-maintenance-state-timeline` - eller genom en uppdatering som skriver dess aktuella tillstånd (`currentIncidentStateId`, `currentAlertStateId`, `currentScheduledMaintenanceStateId`, eller relationen), vilket registrerar samma rad. I båda fallen styr en regel övergången, för en episod som för en incident, ett larm eller en underhållshändelse: ett tillstånd som kommer tidigare i ditt projekts ordning än postens aktuella avvisas innan något sparas, liksom det tillstånd som den redan är i:

```text
Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.
```

Ett tillstånd som har satts av misstag rättas genom att radera dess rad från postens tillståndstidslinje. Se [Ordningen är en verklig begränsning](/docs/incidents/states-and-severities#ordningen-är-en-verklig-begränsning-inte-en-visningspreferens).

### Episoden som en incident eller ett larm ingår i

En incidents `incidentEpisodeId` och ett larms `alertEpisodeId` — och deras relationer `incidentEpisode` och `alertEpisode` — namnger den senaste episod som den lades till i och fortfarande är medlem av, eller ingenting. De är skrivskyddade: OneUptime anger dem utifrån episodens medlemmar. För att lägga en incident i en episod skapar du en Incident Episode Member (`POST /api/incident-episode-member` med `incidentEpisodeId` och `incidentId`); för att ta ut den raderar du den medlemmen, och incidenten namnger då den senaste episod som den fortfarande ingår i, eller ingen. Larm fungerar på samma sätt via Alert Episode Members (`/api/alert-episode-member`, med `alertEpisodeId` och `alertId`). Grupperingsregler lägger till incidenter och larm i episoder på samma sätt. Ett skapande eller en uppdatering av en incident eller ett larm som skickar dess episod avvisas, vem som än skickar det — API:t, Terraform, MCP-verktygen eller ett arbetsflöde. I Terraform kan `incident_episode_id` och `alert_episode_id` läsas men inte anges; resurserna `oneuptime_incident_episode_member` och `oneuptime_alert_episode_member` hanterar medlemskapet.

## Vad en begäran kan nå

### Ändra eller radera en post som du inte får läsa

En ändring eller en radering når bara de poster som API-nyckeln - eller den inloggade personen - får läsa. En post utanför dess etiketter eller ägare, bakom en blockering av läsning, eller som läses via en annan post som den inte får läsa (en incidents anteckning, en statussidas meddelande) kan inte heller ändras eller raderas. En behörighet att ändra eller radera en sorts post fungerar tillsammans med behörigheten att läsa den, och en att ändra en incidents anteckningar med en att läsa incidenter.

En begäran som ändrar eller raderar en post via dess ID - `PUT /api/<resource>/<id>` eller `POST /api/<resource>/<id>/update-item`, `DELETE /api/<resource>/<id>` eller `POST /api/<resource>/<id>/delete-item` - och inte når något svarar:

- `404` när posten inte finns, ligger i ett annat projekt eller är en som du inte får läsa - samma svar för var och en:

```text
Incident not found.
```

- `422` när du får läsa posten men inte ändra eller radera den, med orsaken:

```text
You do not have permission to update this incident.
```

En radering som inte nådde något brukade svara `200`. Uppdateringar och raderingar via fråga, som ett arbetsflödes uppdaterings- och raderingssteg, svarar med hur många poster de ändrade, `0` när de inte nådde någon. Terraform läser en `404` vid `terraform destroy` som en resurs som redan är borta.

Telemetri följer samma regel. En radering av loggar, spår, mätvärden, undantag, profiler eller sessionsinspelningar når raderna för de resurser - tjänster, värdar, kluster och liknande - vars telemetri du både får läsa och radera, och görs i ett projekt i taget: en begäran över alla dina projekt avvisas. En radering av en rad via dess ID som inte når något svarar `404` eller `422` som ovan.

### Ändringar görs i ett projekt i taget

En uppdatering eller en radering av ett projekts poster görs i det projekt som begäran namnger: huvudet `tenantid`, eller, för en API-nyckel, nyckelns eget projekt. En inloggad användares uppdatering eller radering som inte namnger något projekt, eller som frågar över alla användarens projekt med huvudet `is-multi-tenant-query`, avvisas med `400`:

```text
Changes to incidents are made in one project at a time. Please pass the project ID in the 'tenantid' header.
```

En sådan begäran brukade misslyckas med `500`. Läsningar får fortfarande fråga över alla dina projekt.

### Läsa en post via dess ID

En läsning av en post via dess ID - `POST /api/<resource>/<id>/get-item` - svarar `404` när posten inte finns, ligger i ett annat projekt eller är en som du inte får läsa, samma svar för var och en:

```text
Incident not found.
```

Den brukade svara `200` med en tom kropp. En lista (`get-list`) och en räkning svarar fortfarande `200` med de poster du får läsa, inga när det inte finns några. Terraform-providern läser en `404` vid en refresh som en resurs som är borta och tar bort den från sitt state, så att nästa plan skapar den igen: ge API-nyckeln som den använder behörigheterna, och etiketterna, för att läsa varje resurs som den hanterar. MCP-verktygen svarar på en `404` med ett fel som pekar på motsvarande listverktyg, och CLI:t avslutas med koden `3`.

### Bilder i en posts Markdown

En bild som klistrats in i Markdown, som en skärmbild i en incidents beskrivning, ett anpassat Markdown-fält eller en anteckning, är en privat fil. Dess adress (`/file/image/access-token/...`) öppnar den bara för en person som är inloggad i projektet och får läsa en post som visar den, eller som lade till den, så en API-nyckel läser den i stället genom posten som visar den:

```bash
curl 'https://oneuptime.com/api/incident/<incident ID>/markdown-files' \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

Posten läses som nyckeln, så som `get-item` läser den: nyckeln behöver behörighet att läsa den, och dess etiketter. Svaret innehåller varje bild som postens Markdown visar, i den ordning den visar dem: dess `name`, `mimeType`, `sizeInBytes`, dess data i `base64`, ett `contentId` för en inbäddad bilaga i ett e-postmeddelande, de `urls` som Markdown visar den med och de `fields` den står i. Under `leftOut` står filerna som Markdown visar men som inte lämnas ut, var och en med en `reason`:

```json
{
  "files": [
    {
      "name": "screenshot.png",
      "mimeType": "image/png",
      "sizeInBytes": 48213,
      "base64": "iVBORw0KGgoAAAANSUhEUgAA...",
      "contentId": "image-3f9a1c0d5e7b2a4c6d8e0f12",
      "urls": ["https://oneuptime.com/file/image/access-token/9e1c..."],
      "fields": ["description"]
    }
  ],
  "leftOut": [
    {
      "name": "diagram.svg",
      "urls": ["https://oneuptime.com/file/image/access-token/4b7d..."],
      "fields": ["description"],
      "reason": "NotAPicture",
      "message": "Only pictures such as PNG, JPEG, GIF and WebP are handed out. An SVG can carry script, so it is left out."
    }
  ]
}
```

Bara bilder som laddats upp till postens eget projekt lämnas ut, upp till 20 och 10 MB totalt, och aldrig en SVG. Varje sorts post med Markdown har samma begäran, som `/api/incident-public-note/<id>/markdown-files` eller `/api/alert/<id>/markdown-files`. En post som inte finns, eller som nyckeln inte får läsa, svarar `404` som `get-item` gör, och `422` när nyckeln inte får läsa den sortens post alls. Ett arbetsflöde läser samma bilder med [Hämta filer från Markdown](/docs/workflows/components#get-files-from-markdown), och filerna som en post innehåller, som en antecknings bilagor och dess anpassade filfält, med [Hämta bilagor från post](/docs/workflows/components#get-attachments-from-record).

## Den fullständiga referensen över slutpunkter

Varje resurs, slutpunkt och fält finns i [OneUptimes API-referens](/reference). Den finns på flera språk: ditt språk väljs utifrån din webbläsare, och du kan byta när som helst med väljaren högst upp på sidan.

## Felsökning

:::details Varje begäran besvaras med 400 Invalid API Key
Huvudet `ApiKey` är tomt, är inte en nyckel, eller namnger en nyckel som har upphört att gälla eller återställts. Hitta nyckeln under **Projektinställningar → Avancerad → API-nycklar** på hur den slutar, och kontrollera dess datum för **Upphör**. En nyckel som du inte längre har kan inte visas igen: återställ den på dess sida för att få en ny.
:::

:::details Varje begäran besvaras med 402 Payment Required
I OneUptime Cloud fungerar API-nycklar bara medan projektet har planen **Growth** eller högre. Nycklarna behålls och fungerar igen som de är när projektet är tillbaka på planen: se [API-nycklar och SCIM under sin plan](#api-nycklar-och-scim-under-sin-plan).
:::

:::details Varje begäran besvaras med 422 You do not have permission
API-nyckeln har ingen behörighet för den sortens post. En nyckel som skapats med **Välj behörigheter senare** kan ingenting förrän den får en: öppna den under **Projektinställningar → Avancerad → API-nycklar** och klicka sedan på **Lägg till roll** eller **Lägg till behörighet**. Meddelandet namnger de behörigheter som skulle släppa igenom begäran, och vem som kan ge en.
:::

:::details En post som jag ser i instrumentpanelen besvaras med 404
API-nyckeln läser bara det som dess behörigheter, och deras etiketter, når, och en nyckel kan nå mindre än ditt eget konto. Ge nyckeln en behörighet som når posten: se [Läsa en post via dess ID](#läsa-en-post-via-dess-id).
:::

:::details En uppdatering besvaras med 400 Invalid request body
En uppdatering skickar fälten som ska ändras inuti `data`, som `{ "data": { "name": "New name" } }`. En kropp utan det avvisas, i stället för att svara `200` och inte ändra något:

```text
Invalid request body. The update payload should be an object of the form { "data": { ...fields to update... } }.
```
:::

:::details En skrivning besvaras med 400 och namnger ett fält och ett ID
ID:t namnger en post i ett annat projekt, en som inte finns, eller en som dina behörigheter inte når. Se [Poster som en begäran namnger](#poster-som-en-begäran-namnger).
:::

## Nästa steg

:::cards
- [Användare, team och behörigheter](/docs/permissions/index): Vad en API-nyckels behörigheter och etiketter når.
- [Terraform-leverantör](/docs/terraform/index): Hantera OneUptime-resurser som kod, via samma API.
- [OneUptime CLI](/docs/cli/index): Anropa API:t från din terminal och dina skript.
- [MCP-server](/docs/ai/mcp-server): Låt AI-assistenter arbeta med ditt projekt.
:::
