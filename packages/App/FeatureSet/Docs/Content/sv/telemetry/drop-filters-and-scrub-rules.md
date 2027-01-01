# Drop-filter och scrub-regler

Drop-filter och scrub-regler verkar på dina loggar och spans när de kommer in, innan något lagras. Ett drop-filter kastar de poster du aldrig behöver, eller behåller bara ett stickprov av dem. En scrub-regel maskerar personuppgifter och hemligheter, som e-postadresser, kortnummer och lösenord, så att de aldrig når din lagring.

:::cards
- [Var de körs](#var-de-körs): Före pipelines, före lagring.
- [Kassera poster eller ta stickprov](#kassera-poster-eller-ta-stickprov): Välj ut poster och kassera dem eller behåll en andel.
- [Vad ett filter skulle ta](#vad-ett-filter-skulle-ta): Vad som läser posterna, innan du sparar det.
- [Rensa känsliga data](#rensa-känsliga-data): Maskera, dölj delvis eller hasha det ett mönster hittar.
- [Se vad ett filter kasserade](#se-vad-ett-filter-kasserade): Räknare på varje filter.
:::

## Var de körs

Loggar har sina under **Loggar → Inställningar**, och spans under **Spår → Inställningar**. När en post kommer in kör OneUptime dem i den här ordningen:

```mermaid title="Vad som händer med en loggpost eller ett span när den kommer in"
flowchart TB
    arrive["En loggpost eller<br/>ett span kommer in"] --> drop{"Kasserar ett<br/>drop-filter den?"}
    drop -->|"Ja"| gone["Kasserad:<br/>aldrig lagrad"]
    drop -->|"Nej"| scrub["Scrub-regler<br/>maskerar det<br/>de hittar"]
    scrub --> pipelines["Pipelines ändrar<br/>posten"]
    pipelines --> stored["Lagrad, redo<br/>att sökas i"]
```

- **De verkar bara på nya poster.** En regel som du skapar eller ändrar gäller för poster som kommer in några sekunder senare. Poster som redan är lagrade ändras inte.
- **En kasserad post är borta.** Ingen sökning, graf, övervakning eller inspelningsregel ser den någonsin, och inget undantag skapas från den. På OneUptime Cloud faktureras den inte heller.
- **Varje lista körs i ordning.** Dra raderna i en lista för att ändra ordningen. Bara aktiverade filter och regler körs.
- **En lista rymmer 10 000 aktiverade filter eller regler, sammanlagt 8 MB.** OneUptime vägrar att spara eller slå på fler tills du stänger av eller tar bort några.

Drop-filter och scrub-regler för loggar gäller lika för loggar från OpenTelemetry, Syslog, Fluent Bit och Fluentd. De gäller även loggarna som OneUptime sparar av [SNMP-traps](/docs/monitor/network-device-monitor). [Loggpipelines](/docs/telemetry/log-pipelines) förklarar steget efter dem.

## Innan du börjar

- **Loggar eller spans som kommer in.** Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- **En roll som ändrar telemetriinställningar.** Projektägare eller Projektadministratör, eller en anpassad roll med behörighet för det du ändrar, till exempel Create Log Drop Filter eller Create Trace Scrub Rule. Telemetry-rollerna kan se filter och regler, men inte ändra dem.

## Kassera poster eller ta stickprov

:::steps
### Öppna drop-filter

Gå till **Loggar → Inställningar → Drop-filter**, eller till **Spår → Inställningar → Drop-filter** för spans.

### Välj ut posterna

Klicka på **Skapa Logg Drop Filter**, eller på **Skapa Spår-droppfilter** för spans. Under **Matcha** ger du filtret ett **Namn** och bygger sedan dess **Filterfråga**: ett fält, en operator och ett värde för varje villkor, och om **Alla villkor** eller **Minst ett villkor** måste matcha. Klicka på **Nästa**.

### Välj åtgärden

Under **Åtgärd** behåller du **Kassera** för att kasta varje matchande post, eller väljer **Stickprov** och anger den **Stickprovsprocent** som ska behållas, från 1 till 99. Skapa sedan filtret.
:::

Filtret börjar kassera inom några sekunder. För att spara det utan att kassera något ännu stänger du av **Aktiverad** under **Fler fält** innan du skapar det.

> [!WARNING]
> En kasserad post går inte att få tillbaka. Håll ett filters fråga smal, och håll ett öga på dess **Kasserade**-räknare efter att du har skapat det.

Ett filter kan testa de här fälten, och vilket attribut som helst med **Custom Attribute...**:

| Poster | Fält |
| --- | --- |
| Loggar | **Allvarlighetsgrad**, **Loggkropp**, **Tjänste-ID** |
| Spans | **Span-namn**, **Span-typ**, **Status**, **Statusmeddelande**, **Tjänste-ID**, **Har undantag**, **Är rotspann** |

| Operator | Matchar |
| --- | --- |
| **är lika med** | Det exakta värdet, med sina stora och små bokstäver: `Debug` matchar, `DEBUG` gör det inte. |
| **är inte lika med** | Allt utom det exakta värdet. |
| **innehåller** | Värdet var som helst i fältet, oavsett skiftläge. Ett `%` i värdet är ett jokertecken. |
| **är en av** | Ett av en lista med exakta värden, åtskilda med kommatecken. |

**Preview query** visar frågan som villkoren bildar. Den här kasserar en hälsokontrolls felsökningsrader:

```text
severityText = 'Debug' AND body LIKE 'healthcheck'
```

Stickprov avgörs post för post: med en **Stickprovsprocent** på 10 behålls ungefär en av tio matchande poster. Filtren körs i listans ordning, och det första som kasserar en post avgör; en post som ett stickprov behåller går vidare till nästa filter.

## Vad ett filter skulle ta

En kasserad post är borta för allt som läser den, så medan du skriver ett drop-filter säger dess formulär vad det skulle ta, en stund efter att du slutat skriva: i steget **Matcha** under **Filterfråga**, och i steget **Åtgärd** under åtgärden. En rad säger den viktigaste effekten, och **Visa detaljer** säger resten:

- **Hur mycket det matchar.** Hur många av de poster som lagrades det senaste dygnet som matchar: det filtret håller borta från din lagring och från din faktura. Det räknas på det som lagrades, efter att scrub-regler och pipelines ändrat det, och bara över de tjänster vars poster du kan läsa. En räkning som tar längre tid än 10 sekunder stoppas, och formuläret säger det.
- **Vad Säkerhetshändelser skulle förlora.** Där [Säkerhetshändelser](/docs/telemetry/security-events) läser dina loggar med kortet **Dina loggar**, eller dina spans, säger formuläret hur många av de matchande posterna den läste: de inloggningar, attacker och brandväggsposter den gör till händelser. Ett filter med **Stickprov** nämner också de regler som utlöses vid ett antal, och vad det gör med dem att filtret bara behåller sin andel: vid 10 % behöver en regel som utlöses vid 10 misslyckade inloggningar på fem minuter ungefär 100, så den utlöses mycket mer sällan, eller aldrig.
- **Vad mer som läser samma poster.** De monitorer, SLO:er, instrumentpaneler med sina widgets, inspelningsregler och sparade vyer vars frågor kan ta med en post som filtret tar. En fråga läser dem när den läser samma sorts post, från en tjänst som filtret kan ta från, och inget den låser till ett exakt värde utesluter filtret: ett filter för loggar på nivån **Felsökning** lämnar en monitor för fel i fred, och ett filter för en tjänst lämnar en annan tjänsts SLO i fred. Allt formuläret inte kan utesluta, som en sökning i loggkroppen, räknas som att läsa dem. Var och en är en länk, och de du inte kan öppna räknas, men namnges aldrig.

När något läser det ett filter tar, ber formuläret dig bekräfta när du skapar filtret, aktiverar det eller ändrar frågan eller åtgärden för ett filter som är aktivt. Du kan ändå spara filtret: du tillfrågas bara för att du ska kunna bestämma dig med vetskap om det. Ett filter som inget läser sparas utan att du tillfrågas.

Via API:t ställs ingen fråga, eftersom ett skript eller Terraform inte har någon som kan svara. Ett filter som skapas eller ändras via API:t sparas, och när det tar något som andra läser har svaret headern `X-OneUptime-Write-Warning`, som säger det i antal, och som Terraform-providern visar som en varning. För att fråga först skickar du filtrets `filterQuery`, `action` och `samplePercentage` till `POST /api/telemetry/logs/drop-filter-impact`, eller till `/api/telemetry/traces/drop-filter-impact` för spans: svaret innehåller allt formuläret visar.

De OpenStack-filter som OneUptime lägger till i ett projekt behåller varje rad som Säkerhetshändelser läser, så länge de är som OneUptime skapade dem. Ändrar du ett av dem kasserar det allt det matchar, som ett eget filter.

## Rensa känsliga data

:::steps
### Öppna scrub-regler

Gå till **Loggar → Inställningar → Scrub-regler**, eller till **Spår → Inställningar → Scrub-regler** för spans.

### Välj vad som ska hittas

Klicka på **Skapa Logg Scrub Regel**, eller på **Skapa Trace Scrub Regel** för spans, och välj en **Mönstertyp**. Regeln får namn efter den, till exempel **Rensa e-postadresser**, tills du skriver ett eget namn. För **Anpassad regex** anger du också **Anpassat regex-mönster**, och för **Namngivna attribut** **Attribut att dölja**, ett per rad.

### Välj hur det ska rensas

Under **Fler fält** väljer du **Rensningsåtgärd** och **Fält att rensa**, eller låter dem vara som de är: en ny regel ersätter varje träff med `[REDACTED]`, var den än finns i posten. Skapa sedan regeln.
:::

| Mönstertyp | Vad den hittar |
| --- | --- |
| **E-postadress** | E-postadresser, till exempel `jane@example.com`, även i ett annat skriftsystem, till exempel `张伟@example.com`, i en procentkodad URL och skrivna med full bredd, till exempel `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ` |
| **Kreditkortsnummer** | Kortnummer, till exempel `4111 1111 1111 1111` eller ett American Express-nummer, även i ett annat skriftsystems siffror, till exempel `４１１１ １１１１ １１１１ １１１１`, skrivna helt med full bredd, till exempel `４１１１－１１１１－１１１１－１１１１`, med ett annat streck mellan grupperna, till exempel `4111–1111–1111–1111`, i en URL med ett procentkodat mellanslag eller ett plustecken mellan grupperna, och godtyckliga sexton siffror i grupper om fyra |
| **Personnummer (Social Security Number)** | Amerikanska socialförsäkringsnummer, till exempel `123-45-6789`, även åtskilda av punkter, mellanslag eller ett annat streck, i en URL, i ett annat skriftsystems siffror, till exempel `１２３-４５-６７８９`, och skrivna helt med full bredd, samt nio siffror i följd bredvid ett ord som betecknar dem eller ensamma under en nyckel som betecknar dem, till exempel `customer.ssn` |
| **Telefonnummer** | Telefonnummer, till exempel `555-123-4567` eller `+44 20 7946 0958`, internationella i de grupper man skriver dem i, även åtskilda av ett annat streck, i en procentkodad URL, som ett formulär skriver den, i ett annat skriftsystems siffror och skrivna helt med full bredd, till exempel `＋８１ ３－１２３４－５６７８`, samt ett nationellt nummer bredvid ett ord som betecknar det eller ensamt under en nyckel som betecknar det, till exempel `user.phone`, men inte ett decimaltal, en tidszons förskjutning eller en version |
| **IP-adress** | Offentliga IPv4- och IPv6-adresser, till exempel `203.0.113.7`, `2001:db8::1` eller `2001::1`, även direkt efter en nyckels kolon och i en procentkodad URL, men inte privata, loopback- eller länklokala adresser |
| **Postnummer** | Brittiska och kanadensiska postnummer, till exempel `SW1A 2AA` eller `K1A 0B1`, samt en amerikansk ZIP-kod bredvid ett ord som zip eller postal eller ensam under en nyckel som betecknar den, till exempel `address.zip` |
| **Koordinater** | Par av latitud och longitud, till exempel `51.50722, -0.12750`, samt en enskild koordinat bredvid ett ord som lat eller lng eller ensam under en nyckel som betecknar den, till exempel `location.lat` |
| **Känsliga attributnycklar** | Hela värdet av varje attribut vars nyckel ser hemlig ut, till exempel `password`, `token`, `api_key`, `authorization` eller `cookie` |
| **Namngivna attribut** | Hela värdet av attributen som du namnger, oavsett vad det innehåller, till exempel en persons namn under `customer_name`. En nyckel namnger också attributen som ligger under den: `user` döljer `user.email` |
| **Anpassad regex** | Ditt eget reguljära uttryck, skrivet utan snedstreck eller flaggor, och matchat med hänsyn till skiftläge, även i en procentkodad URL, som ett formulär skriver den, i ett annat skriftsystems siffror och i värden skrivna helt med full bredd, även bokstäver |

| Rensningsåtgärd | Vad en träff blir |
| --- | --- |
| **Maskera** | `[REDACTED]`, standardvalet |
| **Mask** | Mestadels dold: en e-postadress behåller sin första bokstav och slutet av sin domän, ett kort-, telefon- eller socialförsäkringsnummer sina fyra sista siffror, och en anpassad träff, ett postnummer, en koordinat eller ett hemligt värde sitt första och sista tecken. En IP-adress döljs helt. |
| **Hash** | En token som är unik för ditt projekt, samma för samma värde varje gång, så att upprepningar fortfarande kan räknas, men ingen kan räkna ut värdet |

Till exempel lagrar en **E-postadress**-regel den här loggkroppen:

```text
Payment failed for jane@example.com
```

som en av dessa, beroende på dess **Rensningsåtgärd**:

```text
Redact: Payment failed for [REDACTED]
Mask:   Payment failed for j***@***.com
Hash:   Payment failed for [HASHED:5e29db14e508e09a]
```

**Fält att rensa** är **Båda (brödtext och attribut)** för en loggregel, om du inte väljer **Endast brödtext** eller **Endast attribut**, och **Alla (namn, attribut och händelser)** för en span-regel, om du inte väljer **Endast span-namn**, **Endast attribut** eller **Endast händelseattribut**. Attributen på ett spans länkar rensas tillsammans med spanets egna attribut, och **Alla (namn, attribut och händelser)** rensar också ett spans statusmeddelande och namnen på dess händelser. En **Känsliga attributnycklar**-regel läser nycklar och rensar därför alltid värdena under dem: i attribut och i en loggposts JSON-brödtext.

- **En regel kan gälla för en tjänst.** Välj tjänsten under **Fler fält** i **Endast för en tjänst**: regeln rensar den tjänstens poster, och andra tjänsters förblir som de är. Lämnas fältet tomt rensar den alla tjänsters poster. Kolumnen **Omfattning** i listan säger vilken. Om tjänsten tas bort finns regeln kvar: **Omfattning** säger att tjänsten är borttagen, och telemetri som fortfarande kommer in under dess namn rensas som förut. Ta bort regeln när du inte längre behöver den.
- **En regel kan namnge attributen som den läser.** En regel av typen **Namngivna attribut** döljer attributen som den namnger. Alla andra mönster utom **Känsliga attributnycklar** läser bara attributen som står under **Fler fält** i **Endast i dessa attribut**, ett per rad, eller alla attribut när fältet är tomt: loggens brödtext, eller ett spans namn och statusmeddelande, läses fortfarande som **Fält att rensa** säger. En regel som Datasäkerhet skapar för ett fynd läser bara attributet där dessa data hittades, och dess formulär visar det där, så att du kan lägga till ett annat, till exempel `db.password_old`, eller tömma fältet. Listan nämner dem under regelns **Mönstertyp**: attributen som en regel döljer helt, eller de enda som dess mönster läser.
- **Ange ett attribut som det skickas**, även ett som resursen skickar, till exempel `deployment.environment`. Med `resource.` framför, som i `resource.deployment.environment`, menas bara resursens.
- **Listan säger vad varje regel ändrade.** **Ändrade värden** räknar värdena som varje regel dolde de senaste 7 dagarna, och **Per tjänst** öppnar vilka tjänster och versioner de kom från. En version som inte längre skickar det en regel döljer ändrar ingenting mer, och så syns en läcka som har åtgärdats i koden här.
- **En regel som Datasäkerhet har bevisat säger det.** En regel som skapades för ett fynd kördes på posterna där dessa data sågs innan den sparades, och visar **Bevisad** så länge den fortfarande är regeln som bevisades (se [Känsliga data i telemetri](/docs/data-security/telemetry#bevisad-på-posterna-där-det-sågs)). Ändra vad den hittar, attributen den läser, hur den rensar, vad den rensar eller dess tjänst, så försvinner **Bevisad**. Samma attribut i en annan ordning eller med andra versaler och gemener behåller den.
- **Formuläret säger vad en regel skulle ändra för andra.** Innan du skapar en regel, och när du aktiverar en, visar OneUptime vad som läser värdena den skulle dölja: monitorer, instrumentpaneler, sparade vyer, inspelningsregler och SLO:er, var och en som en länk, och vad [Säkerhetshändelser](/docs/telemetry/security-events) skulle förlora. En monitor som filtrerar på ett dolt värde hittar det inte längre. Regeln sparas oavsett.
- **En IP-adressregel döljer de adresser som är personuppgifter.** Det är offentliga IPv4- och IPv6-adresser, hur de än skrivs: förkortade, som `2001:db8::1`, eller till en grupp på var sida om `::`, som `2001::1`, inom hakparenteser med en port, som `[2001:db8::1]:443`, som behåller hakparenteserna och porten, med en zon, som `2001:db8::2%eth0`, som behåller zonen, eller en IPv4-adress skriven som IPv6, som `::ffff:203.0.113.7`, som döljs helt. En adress direkt efter en nyckels kolon, som loggrader i logfmt eller syslog skriver den, till exempel `peer ip:2001:db8::1` eller `remote:2001:db8::1`, döljs för sig, och nyckeln behåller alla sina bokstäver. En adress med en grupp på var sida om `::` är en adress när dess första grupp är fyra hexadecimala siffror som börjar med 2 eller 3, som en offentlig adress har, så text som `10::30` eller `ab::cd` behålls. En adress som är procentkodad i en URL, som `2001%3Adb8%3A%3A1` i `/geo?ip=2001%3Adb8%3A%3A1`, läses avkodad och döljs som den är skriven, med escape-tecknen, och resten av URL:en behålls. Den behåller privata, loopback- och länklokala adresser, till exempel `10.0.0.12`, `127.0.0.1` och `fe80::1`, och molnets metadataadress `169.254.169.254` i en begärans URL, där [Säkerhetshändelser](/docs/telemetry/security-events) letar efter förfalskade begäranden från servern. För att också dölja interna adresser lägger du till en regel med **Anpassad regex** för dem, till exempel `(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?!\.?\d)` för alla IPv4-adresser, som lämnar ett längre tal med punkter, till exempel ett SNMP-OID, som det är. Om inte regeln hashar dem namnger Säkerhetshändelser då ingen adress för attackerna den hittar i loggarna eller spårningarna som regeln rensar: se [Dold av en rensningsregel](/docs/telemetry/security-events#dold-av-en-rensningsregel).
- **En e-postadressregel döljer det som Datasäkerhet kallar en e-postadress.** Utöver det som dess eget mönster hittar döljer den en adress i alla skriftsystem, till exempel `张伟@example.com`, `josé@example.com` eller `user@例え.jp`, och en adress som är procentkodad i en URL, som `jane%40example.com` i `/signup?email=jane%40example.com`, även med dess bokstävers UTF-8-byte, som `jos%C3%A9%40example.com`, som läses avkodad och döljs som den är skriven, medan resten av URL:en behålls. Den döljer också en adress som skrivits med full bredd, som en inmatningsmetod i fullbreddsläge skriver en, till exempel `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ`, eller med bara sitt `＠` med full bredd. **Mask** läser en sådan adress avkodad och i ASCII, så att den, som varje e-postadress, behåller sin första bokstav och slutet av sin domän.
- **En kreditkortsnummerregel döljer det som Datasäkerhet kallar ett kortnummer.** Utöver godtyckliga sexton siffror i grupper om fyra döljer den varje kort som Datasäkerhet hittar, till exempel ett American Express-nummer i grupper om fyra, sex och fem, och ett kort i ett annat skriftsystems siffror: siffror med full bredd, som japansk text skriver ett kort, till exempel `４１１１ １１１１ １１１１ １１１１`, arabisk-indiska och persiska siffror, de andra skriftsystemens siffror eller ett kort som har skrivits i två skriftsystem. Den döljer också ett kort i en URL, där grupperna skiljs åt av ett procentkodat mellanslag eller av plustecknet som ett formulär skriver i stället för ett mellanslag, till exempel `4111%201111%201111%201111` eller `4111+1111+1111+1111` i `/pay?card=4111+1111+1111+1111`, eller av det procentkodade plustecknet i en frågesträng som skrivits inuti en annan, till exempel `next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111`, och resten av URL:en behålls. Likaså döljer den ett kort som skrivits helt med full bredd, med grupperna åtskilda av bindestreck med full bredd eller ideografiska mellanslag, till exempel `４１１１－１１１１－１１１１－１１１１`, eller åtskilda av ett annat streck, som läses som ett bindestreck mellan två siffror: förlängningstecknet `ー` som japansk text skriver i stället för ett bindestreck, ett typografiskt bindestreck, ett siffertankstreck, ett tankstreck eller ett minustecken, till exempel `4111–1111–1111–1111`. Ett kort som skickas som ett tal, så som JSON skriver ett, döljs under vilken nyckel som helst, till exempel `{"payment": {"ref": 4111111111111111}}`, och skrivs som regelns text, medan ett tal som inte är ett kort, till exempel en tidsstämpel eller ett id som inte klarar ett korts kontrollsiffra, behålls. **Mask** behåller dess fyra sista siffror, skrivna som ASCII-siffror.
- **En telefonnummer- eller personnummerregel döljer det som Datasäkerhet kallar ett sådant nummer.** Utöver det som dess eget mönster hittar döljer en regel med **Telefonnummer** varje telefonnummer som Datasäkerhet hittar, och en regel med **Personnummer (Social Security Number)** varje amerikanskt Social Security-nummer, vart och ett även skrivet helt med full bredd, som japansk och kinesisk text skriver ett nummer, även med plustecken, bindestreck, parenteser, punkter och ideografiska mellanslag, till exempel `＋８１ ３－１２３４－５６７８` eller `５３６－２２－８７３１`. Var och en döljer också ett nummer som Datasäkerhet bara räknar som ett sådant bredvid ett ord som betecknar det: ett nationellt telefonnummer på 9 till 12 siffror med ett ord som tel, phone, mobile eller fax direkt före eller efter sig, till exempel `tel 02012345678`, i en enda följd eller i de grupper som dess land skriver det i, till exempel `tel 03-1234-5678`, och nio siffror i följd nära ett ord som SSN eller social security number, till exempel `SSN 536221234`. Ordet måste stå så nära numret som Datasäkerhet letar: `order 02012345678` och `ref 536221234` behålls. Call, cell och contact betecknar ett nummer bara i en fras som call me on, cell number eller contact number, eller före ett nummer med dess nationella prefix (trunkprefix), till exempel `call 02031234567`, så att en storlek eller ett id som bara står efter ett av dessa ord, till exempel `cell 104857600 bytes`, behålls. Ett attributs nyckel är det ordet när dess namn betecknar numret, så som Datasäkerhet läser ett fälts namn: ett nationellt nummer ensamt under `user.phone` och nio siffror under `customer.ssn` döljs, oavsett om de skickas som text eller som tal, och detsamma gäller ett helt värde med ett telefonnummers form under en sådan nyckel, till exempel `020 1234 5678`. En lista eller en map läses som den JSON-text den lagras som, så att ett nummer bredvid en nyckel eller ett ord i den döljs, till exempel `[{"system": "phone", "value": "02012345678"}]`, och detsamma gäller ett nummer som skickas som tal, till exempel `[{"system": "phone", "value": 2012345678}]`, som i stället skrivs som regelns text. Ett nummer under en nyckel som inte betecknar något, till exempel `order.id`, behålls, om inte regelns eget mönster hittar det, så som det hittar godtyckliga tio siffror. Var och en döljer också ett nummer vars grupper skiljs åt av ett annat streck, som bara läses som ett bindestreck mellan två siffror: förlängningstecknet som japansk text skriver i stället för ett bindestreck, till exempel `＋８１ ３ー１２３４ー５６７８`, eller ett typografiskt bindestreck, ett tankstreck eller ett minustecken, till exempel `536–22–8731`. Ett ord som betecknar ett nummer räknas också när det skrivits med full bredd, till exempel `ＴＥＬ`. **Mask** behåller de fyra sista siffrorna, skrivna som ASCII-siffror.
- **En postnummer- eller koordinatregel döljer det som Datasäkerhet kallar ett postnummer eller en koordinat.** Utöver brittiska och kanadensiska postnummer och koordinatpar döljer en regel med **Postnummer** en amerikansk ZIP-kod, fem siffror eller ZIP+4, som Datasäkerhet bara hittar bredvid ett ord som zip, zip code eller postal, till exempel `zip 94107`, eller ensam under en nyckel som betecknar den, till exempel `address.zip`, och en regel med **Koordinater** en enskild koordinat bredvid ett ord som lat, lng eller longitude, till exempel `lat 37.77493`, eller ensam under en sådan nyckel, till exempel `location.lat`, oavsett om de skickas som text eller som tal. En lista eller en map läses som sin JSON-text, så att `{"zip": 94107}` och ett par som skickas som två tal, till exempel `[51.50722, -0.12750]`, också döljs. Fem siffror eller ett decimaltal utan ett sådant ord bredvid sig och under en nyckel som inte betecknar något, till exempel `order 94107` eller `price.total`, behålls. Ett postnummer som skrivits in i ett formulär eller med full bredd, till exempel `postcode=SW1A+2AA` eller `ＳＷ１Ａ ２ＡＡ`, döljs som det är skrivet.
- **En regel med anpassad regex läser ett värde som Datasäkerhet läser det.** Den läser texten som den är skriven, sedan med dess procentkodade tecken lästa, även ett teckens UTF-8-byte, sedan som ett formulär skriver en URL:s frågesträng, med ett plustecken för varje mellanslag, sedan med alla skriftsystems siffror lästa som ASCII-siffror, sedan med ett nummers plustecken, bindestreck, parenteser, punkter och snedstreck med full bredd och ideografiska mellanslag samt de andra strecken mellan två siffror lästa som ASCII-tecken, sedan med varje bokstav, siffra och tecken med full bredd läst som sitt ASCII-tecken, och döljer det den hittar i någon av dem som det är skrivet, med escape-tecknen: `\+44 \d{2} \d{4} \d{4}` döljer `%2B44%2020%207946%200958` och `%2B44+20+7946+0958` i en URL, `+٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨` i arabisk-indiska siffror och `＋４４ ２０ ７９４６ ０９５８` skrivet helt med full bredd. De regler med **Anpassad regex** som **Rensa** skapar för andra datatyper, till exempel en GitHub-token eller ett IBAN, läser ett värde på samma sätt, så att ett IBAN som skrivits in i ett formulär, till exempel `DE44+5001+0517+5407+3249+31`, eller skrivits med bokstäver med full bredd, till exempel `ＤＥ４４　５００１　０５１７　５４０７　３２４９　３１`, döljs helt. En sådan regel döljer också ett nummer av sin datatyp som skickats som ett tal, under vilken nyckel som helst, där Datasäkerhet hittar typen i det, till exempel ett PESEL eller ett CPF, och en sådan regel som är bunden till attributet där dess fynd fanns, så som **Rensa** skapar en för ett routingnummer, läser ett tal där som text. En regel med **Anpassad regex** som du själv har skrivit läser ett heltal i ett attribut som dess siffror och behåller ett tal med decimaler, om inte regeln namnger attributet. **Mask** behåller det första och sista tecknet i en träff så som den läser den. En lista eller en map läses också som den JSON-text den lagras som, så som Datasäkerhet läser den, och det som mönstret hittar där döljs i värdets texter och tal, aldrig i dess nycklar: mönstret som **Rensa** skapar för ett korts säkerhetskod döljer `123` i `{"cvv": "123"}`.
- **En hash-token är ditt projekts egen.** Den skapas med en nyckel som hör till ditt projekt, härledd från installationens `ENCRYPTION_SECRET`, så att samma värde har en annan token i ett annat projekt, och ingen som läser en token kan räkna ut värdet eller hasha en gissning för att jämföra. En IP-adress har en token hur den än skrivs: `::ffff:203.0.113.7` och `203.0.113.7` delar en, liksom `2001%3Adb8%3A%3A1` och `2001:db8::1`. Detsamma gäller en e-postadress som är procentkodad och som den är skriven, till exempel `jane%40example.com` och `jane@example.com`, eller `jos%C3%A9%40example.com` och `josé@example.com`, ett kort i ett annat skriftsystems siffror och i ASCII-siffror, ett kort skrivet i en URL och skrivet som vanligt, till exempel `4111+1111+1111+1111` och `4111 1111 1111 1111`, ett nummer skrivet helt med full bredd och i ASCII, till exempel `＋８１ ３－１２３４－５６７８` och `+81 3-1234-5678`, ett nummer åtskilt av ett annat streck och av bindestreck, till exempel `536–22–8731` och `536-22-8731`, en e-postadress skriven med full bredd och i ASCII, till exempel `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ` och `jane@example.com`, och det som en regel med **Anpassad regex** hittar, utifrån det den läser. Poster som sparades innan tokens hade en nyckel innehåller tokens på 8 tecken, till exempel `[HASHED:8c87b489]`, som skiljer sig från dagens på 16 tecken: sök efter båda tills de posterna når slutet av sin lagringstid. Att ändra `ENCRYPTION_SECRET` ändrar alla tokens, och i en egen installation är tokens bara så hemliga som den.
- **En IP-adressregel som döljer eller maskerar säger vad det kostar Säkerhetshändelser.** Där [Säkerhetshändelser](/docs/telemetry/security-events) läser dina loggar eller spårningar säger en sådan regel på sin rad att den också döljer adresser för Säkerhetshändelser, så att de inte kan tala om vilken adress du ska blockera, med **Hasha i stället**, som byter regeln till **Hash**: Folk ser en token i stället för adressen, och Säkerhetshändelser ser fortfarande adressen. Regelns formulär säger samma sak under regelns åtgärder, och **Rensa** hashar en IP-adress där från början.
- **Säkerhetshändelser kan fortfarande namnge en hashad IP-adress.** När [Säkerhetshändelser](/docs/telemetry/security-events) läser dina loggar eller spårningar sparar en IP-adressregel som hashar också varje adress den döljer bredvid dess token, i ett lager som bara Säkerhetshändelsers skanningar läser: ingen sida, sökning, export, API eller AI-verktyg kan läsa det. Så en attack från en adress som dina loggar bara visar som en token namnger ändå adressen, och dess ärende säger vilken adress som ska blockeras. Varje adress sparas till 30 dagar efter att den senast sågs. En regel som raderar eller maskerar adressen sparar ingenting, så Säkerhetshändelser säger då att en scrub-regel dolde adressen, som den gör för en token som är äldre än 30 dagar eller skapad innan tokens hade en nyckel.
- **Säkerhetshändelser kan fortfarande namnge en hashad användare.** Där [Säkerhetshändelser](/docs/telemetry/security-events) läser en användare i dina loggar eller spårningar, till exempel en begärans `enduser.id`, ett AI-anrops användare eller principal i en granskningslogg från molnet, sparar en regel som hashar användaren också användaren bredvid dess token, i ett lager som bara Säkerhetshändelsers skanningar läser: ingen sida, sökning, export, API eller AI-verktyg kan läsa det. Så ett ärende om ett konto som dina loggar bara visar som en token namnger kontot, och en playbook kan agera på det. Varje användare sparas till 30 dagar efter att den senast sågs. Ett värde som hashas där Säkerhetshändelser inte läser någon användare, till exempel en e-postadress i ett felmeddelande, sparas aldrig, och en regel som raderar eller maskerar sparar ingenting. För att ta bort en person därifrån för gott skickar du in en raderingsbegäran: se [Radera en person](/docs/telemetry/security-events#radera-en-person).
- **Listor och nästlade värden läses också.** En regel läser varje text i en lista, en lista av listor eller en nyckel-värde-lista, till exempel värdena i en HTTP-header, och behåller värdets form: tal och sant eller falskt förblir som de är, utom ett tal som en mönsterregel hittar sin datatyp i, till exempel ett telefonnummer som skickas som tal bredvid nyckeln som betecknar det: det skrivs i stället som regelns text. En **Känsliga attributnycklar**-regel läser också nycklarna inuti ett värde, så `password` inuti en nyckel-värde-lista döljs också, och den döljer ett tal under en sådan nyckel där Datasäkerhet hittar data i det, till exempel ett kort eller ett SSN som skickats som ett tal, `{"card_number": 4111111111111111}`, medan ett antal, en tid eller ett AI-anrops tokenantal under en sådan nyckel förblir tal. Brödtexten i en loggpost som skickas som en map eller en lista lagras som sin JSON-text, och en **Känsliga attributnycklar**-regel läser nycklarna i den, som i en brödtext skriven som JSON. En mönsterregel håller en sådan brödtext som JSON, och även ett attribut skrivet som JSON, till exempel meddelandena i ett AI-anrop: Den läser texten så som ditt program skrev den, med en escape-sekvens som `\n` läst som den radbrytning den står för, och ersätter det den hittar bara inuti dess texter och tal.
- **JSON i en text läses också.** En text som själv är JSON, till exempel ett attribut `http.request.body` som innehåller `{"password":"hunter2"}`, eller `log`-raden i en Fluentd-post inuti en loggposts brödtext, läses som JSON, upp till 4 nivåer av JSON inuti varandra, och djupare som text. En **Känsliga attributnycklar**-regel döljer värdena under de nycklar i den som ser hemliga ut, även ett kort eller ett SSN som skickats som ett tal, och inget annat: Dess övriga tal, mellanslag och texter förblir som ditt program skrev dem. En text som bara liknar JSON, till exempel `{token}`, lämnas som den är.
- **Ett värde som är för stort för att läsas element för element läses som text.** Ett värde som är nästlat mer än 32 nivåer djupt, eller som skulle ta en post över 10 000 värden i dess listor och maps, läses och lagras som sin JSON-text. En mönsterregel rensar det den hittar i den texten, och en **Känsliga attributnycklar**-regel döljer hela värdet när ett ord som `password` eller `token` förekommer i det. I en loggposts brödtext, och i JSON i en text, läses bara delen bortom dessa gränser som text: Resten läses fortfarande nyckel för nyckel.
- **Undantag kommer från den rensade posten.** Ett undantag som hittas i en loggpost skapas efter rensningen, och reglerna som rensar span-händelser rensar också de undantag som registrerats på dem. Varje undantag grupperas fortfarande efter vad det sa före rensningen, så en ny regel gör aldrig ett undantag du redan har till ett nytt och utlöser inte **Nytt undantag** för det igen. När en regel döljer en del av det som ett nytt undantag grupperas efter skapas dess fingeravtryck med en nyckel som hör till ditt projekt, som en hash-token, så att ingen kan räkna ut det som doldes. Ett undantag som skapades före regeln flyttas till ett sådant fingeravtryck vid nästa förekomst som regeln ändrar; dess förekomster som registrerades före behåller det gamla tills deras lagringstid går ut.
- **En syslog-rads råa kopior döljer det som reglerna dolde i dess delar.** Syslog behåller den strukturerade datan i en RFC 5424-rad som den kom i `syslog.structured.raw`, och syslog som skickas över HTTP behåller hela raden i `syslog.raw`. Varje kopia sätts ihop på nytt av det som reglerna lämnade kvar av headerns fält, varje parameter i den strukturerade datan och meddelandet, och reglerna läser den sedan som de läser vilket attribut som helst. Så ett lösenord som en **Känsliga attributnycklar**-regel döljer i `syslog.structured.auth_1.password`, eller en adress som en **Endast brödtext**-regel döljer i meddelandet, är dolt även i kopiorna, skrivet som RFC 5424 skriver ett värde: `password="[REDACTED\]"`. En rad som reglerna inte ändrar något i behåller sina kopior som den kom.
- **En posts sessions-ID behålls.** En **Känsliga attributnycklar**-regel döljer en inloggningssession, till exempel en `session_id`, en `sessionid` eller en cookie, men behåller `session.id` när den innehåller den session som loggposten eller spannet hör till: det slumpmässiga ID som [Session Replay](/docs/telemetry/session-replay) arkiverar posten under, och som posten ändå behåller som sin session. Konversations-ID:t för ett AI-anrop behålls på samma sätt. Skicka inte en inloggningssessions hemlighet som `session.id`.
- **Session Replays rensas också.** Scrub-regler för loggar som gäller för alla tjänster körs också över Session Replay-inspelningar, utöver den maskering som inspelaren gör i webbläsaren. Ett formulärfälts värde, och det som skrivs in i det, läses under fältets namn, id, autocomplete och typ, så som en loggposts värde läses under sin nyckel: en regel med **Telefonnummer** döljer ett nationellt nummer som skrivs in i `<input name="phone">`, och en **Känsliga attributnycklar**-regel hela värdet i ett lösenordsfält. En inspelning når OneUptime i delar, och ett fälts namn sparas under sessionen, så det som skrivs in i ett fält som en del visade läses under dem i varje del efter den. Ett tal som en sida skickar i en anpassad händelse under en nyckel som betecknar dess typ, till exempel `{"phone": 2012345678}`, döljs också, och detsamma gäller ett kort som skickas som ett tal under vilken nyckel som helst.
- **Regler körs i listans ordning.** Varje regel ser det som reglerna före den lämnade kvar.
- **Ett anpassat mönster tar tid i förhållande till posten.** Det behåller JavaScripts syntax och svar, lookaheads och lookbehinds inräknade, hur det än är skrivet. En bakåtreferens, som `\1`, kan inte köras på det sättet: en regel med en sådan avvisas när du sparar den, liksom ett mönster som är för stort för att köras. Om det skulle krävas att ett långt värde lästes om och om igen för att hitta varje träff, rensar regeln hela värdet. Ett projekts drop-filter, scrub-regler och pipelines delar också en arbetskvot för varje sats det skickar, i förhållande till satsens storlek och tillräcklig för att dussintals anpassade mönster ska kunna läsa varje värde. När deras mönster behöver mer rensar en anpassad scrub-regel hela värdet, och ett filter som inte kan besvaras gäller inte för posten.

## Se vad ett filter kasserade

Listan **Drop-filter** visar för varje filter dess **Kasserade**-räknare och när det senast kasserade något, **Last Dropped**. **Nothing dropped yet** betyder att det aldrig har matchat. Ett filters egen sida visar samma sak under **Aktivitet**, uppdaterat inom en minut efter en kassering. Dess kort **Filtervillkor** visar vad det väljer ut, och där kan du ändra villkoren.

## Felsökning

:::details Ett drop-filter kasserar ingenting
**är lika med**, **är inte lika med** och **är en av** jämför exakt text, inklusive stora och små bokstäver. Allvarlighetsgraderna heter `Information` och `Warning`, inte `INFO` eller `WARN`. Kontrollera att filtret är aktiverat, och vänta en minut efter en ändring.
:::

:::details Loggar som jag väntade mig saknas
Titta på **Kasserade**-räknaren och tiden för **Last Dropped** för varje drop-filter. Stäng av **Aktiverad** på det du misstänker, så kommer nästa loggar in igen.
:::

:::details En anpassad scrub-regel säger Rensar ingenting
Dess mönster är tomt, så den rensar ingenting. Redigera regeln och ge den ett mönster som matchar minst ett tecken.
:::

:::details En anpassad scrub-regel säger Döljer hela värden
Dess mönster är inget giltigt reguljärt uttryck, eller kan inte köras, till exempel ett med en bakåtreferens som `\1`. Regeln döljer då varje värde den läser i sin helhet, så att inget av det den skapades för lagras. Redigera regeln och ge den ett mönster som kan köras, eller ta bort den. Värden som den redan har dolt går inte att få tillbaka.
:::

:::details Gamla poster visar fortfarande data som en ny regel rensar
Scrub-regler verkar när poster kommer in. Poster som lagrades före regeln behåller det de hade tills deras lagringstid tar slut. Se [Datalagring](/docs/telemetry/data-retention).
:::

## Nästa steg

:::cards
- [Loggpipelines](/docs/telemetry/log-pipelines): Tolka och berika de loggar du behåller.
- [Loggutforskare](/docs/telemetry/logs-explorer): Sök i det som lagrades.
- [Spårutforskare](/docs/telemetry/traces-explorer): Följ de spans du behåller.
- [Datalagring](/docs/telemetry/data-retention): Bestäm hur länge de sparas.
:::
