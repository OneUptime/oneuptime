# Integrationer för Datasäkerhet

Datasäkerhet har ingen egen personsökning eller säkerhetskö. Den lämnar det den hittar till de delar av OneUptime som redan har det: ett kritiskt problem blir ett säkerhetsärende, det kan larma den som har jour eller deklarera en incident, och varje nytt problem skickas med e-post till datalagrets ägare. Arbetsflöden, OneUptime AI, API:t, Terraform och MCP-servern når allt som den sparar.

:::cards
- [Security Operations](#security-operations): Ett säkerhetsärende för varje datalager med ett kritiskt problem.
- [Var det ett dataintrång?](#var-det-ett-dataintrång): Varje kritisk exponering bedöms: hur länge, vem som kunde läsa data, vems data det var och vilka lagar om dataintrång som kan gälla.
- [Larm och jour](#larm-och-jour): Larma den som har jour när ett problem öppnas som kritiskt eller blir kritiskt.
- [Incidenter](#incidenter): Deklarera en incident för ett intrång som din incidentprocess ska hantera.
- [Ägare](#ägare): Vem som äger varje datalager, angivet för hand eller av regler, och e-postmeddelandet ägarna får.
- [OneUptime AI](#oneuptime-ai): Analysera ett problem, öppna en pull request som åtgärdar det, eller ställ frågor om dina data till Fråga AI och låt den agera, med ditt godkännande.
- [Stäng en exponering](#stäng-en-exponering): Blockera offentlig åtkomst eller sluta dela, från ett problem eller en playbook, och slå på ett skydd som saknas från ett problem.
:::

## Så fungerar det

```mermaid title="Vad som följer på ett problem"
flowchart TB
    issue["Ett problem<br/>öppnas,<br/>eller<br/>öppnas igen"] --> critical{"Är det kritiskt?"}
    worse["Ett öppet problem<br/>blir kritiskt"] --> critical
    critical -->|"Ja"| soc["Ett<br/>säkerhetsärende<br/>om datalagret"]
    critical -->|"Ja, om larm är på"| alert["Ett larm som når<br/>den som har jour"]
    critical -->|"Ja, om<br/>incidenter är på"| incident["En incident<br/>som din<br/>process hanterar"]
    issue --> owners["Ett<br/>e-postmeddelande<br/>till datalagrets<br/>ägare"]
    issue --> flows["Arbetsflöden som<br/>bevakar problem"]
```

Var och en av dessa körs när en utvärdering öppnar ett problem, eller öppnar ett igen, och ingen av dem väntar tills projektets andra datalager har kontrollerats. Ett öppet problem som blir kritiskt, som när en skanning hittar kortnummer i en bucket som redan är offentlig, startar sitt ärende, sitt larm och sin incident i det ögonblicket. Det som ett problem startar skrivs tillsammans med problemet: om databasen inte svarar eller servern startar om just då försöker OneUptime igen i en kvart. Ärendet, larmet, incidenten och e-postmeddelandet kommer en gång varje gång problemet öppnas, och inte en gång till för att någon har löst eller tagit bort något av dem under tiden, eller för att problemet en tid var mindre allvarligt. Larmet för ett problem som stängs löses på samma sätt. Det som var och en gjorde, och det som inte gick att göra, skrivs till problemets **Tidslinje**, och problemets sida länkar till ärendet, larmet och incidenten som det startade.

| Inställning | Standard | Vad den gör |
| --- | --- | --- |
| **Öppna säkerhetsärenden** | På | Ett kritiskt problem öppnar ett säkerhetsärende, grupperat efter datalager. |
| **Skapa larm** | Av | Ett kritiskt problem skapar ett larm, som larmar den som har jour. |
| **Larmallvar** | Tom | Allvarlighetsgraden för de larmen. Tom är projektets allvarligaste. |
| **Deklarera incidenter** | Av | Ett kritiskt problem deklarerar en incident, som din incidentprocess hanterar. |
| **Incidentallvar** | Tom | Allvarlighetsgraden för de incidenterna. Tom är projektets allvarligaste. |
| **Avisera ägare** | På | Varje nytt problem skickas med e-post till datalagrets ägare. |

## Security Operations

Varje datalager är en egen entitet i Security Operations, av typen **Datalager**. Med **Öppna säkerhetsärenden** påslaget skickas ett kritiskt problem till Security Operations som en detektion om datalagret:

- dess källa är **Datasäkerhet**, och dess regel är uppkallad efter kontrollen, till exempel `Data Security: public-read`;
- den är kritisk, så ärendet den öppnar får projektets kritiska prioritet;
- den grupperas efter datalagret: ett andra kritiskt problem på samma datalager läggs till i det öppna ärendet om det i stället för att öppna ett nytt.

Därifrån hanteras ärendet som vilket annat som helst: det tilldelas, får anteckningar, stängs och besvaras av projektets playbooks. Datalagrets detektioner räknas in i dess risk under [Entitetsrisk](/docs/telemetry/security-entity-risk), precis som för alla andra entiteter. Se [Säkerhetsärenden och playbooks](/docs/telemetry/security-cases).

Varje säkerhetsärende, oavsett vad som öppnade det, visar data i riskzonen under **Påverkan**: de datalager med känsliga data som ärendet gäller, och varje datalager som dess användare och roller kan nå, det känsligaste först, med vad vart och ett innehåller, ungefär hur många poster, hur exponerat det är och hur många identiteter som kan nå det. En antagen rollsession som ärendet nämner räknas som sin roll, och en e-postadress som de molnanvändare den hör till. Det läses med läsarens egna behörigheter, så en roll som inte får läsa Datasäkerhet ser att den här delen är utelämnad.

Ändringar i dina känsligaste datalager når Security Operations som [säkerhetshändelser](/docs/telemetry/security-events). När aktivitetsloggen för ett anslutet AWS-konto visar en ändring av vem som kan nå ett datalager med känsligheten **Begränsad** eller **Konfidentiell**, av dess skydd eller av dess ögonblicksbilder, blir ändringen en händelse: vad som gjordes, med vilket datalager, hur känsligt det är, när och av vem, och om OneUptime gjorde det självt. Fyra färdiga regler under **Datasäkerhet** i **Regelbibliotek** hittar de ändringar som kräver åtgärd: en bucket som gjordes offentlig, en databasögonblicksbild som delades, en databas som exporterades och en bucket vars kryptering, versionshantering eller åtkomstloggning stängdes av.

## Var det ett dataintrång?

En kritisk exponering av ett datalager med känsligheten **Begränsad** eller **Konfidentiell** - datalagret är öppet för vem som helst på internet, delat med konton utanför dina, eller en ögonblicksbild som andra kan återställa - får sitt ärende bedömt på egen hand när ärendet öppnas. Alla andra ärenden om ett datalager bedöms när en person trycker på **Bedöm denna exponering** på ärendets **Översikt**. Vanlig kod räknar ut bedömningen utifrån det som OneUptime har registrerat, och räknar ut den på nytt varje gång den läses:

- **Hur länge det var öppet**: från den ändring i molnets logg som exponerade datalagret, när en sådan loggades under de 30 dagarna innan det hittades, annars åtminstone sedan Datasäkerhet hittade det; tills Datasäkerhets egen åtgärd stängde det, en ändring stängde det eller en kontroll fann det stängt.
- **Vem som kunde läsa det**: om datalagret loggade läsningar. Där det inte gjorde det säger bedömningen ”Läsningar loggades inte. Behandla data som lästa.” Den räknar de konton utanför ditt företag som kunde läsa datalagret, och hur många av dem som använde sin åtkomst medan det var öppet, utan att någonsin nämna dem vid namn. Är datalagret en S3-bucket som loggar sina serveråtkomster läser **Läs åtkomstloggarna** de loggarna för perioden, och Data Security läser dem själv innan OneUptime AI skriver bedömningen: hur många läsningar som kom från vem som helst på internet, från konton utanför ditt företag och från begärare som den inte kan placera, hur många objekt som lästes och hur mycket som skickades. Den som får se vem som når datalagret ser vilka externa konton som läste det; ärendet, OneUptime AI och en export behåller bara siffrorna. Loggar som bara lästs delvis visar aldrig att ingen läste uppgifterna.
- **Vems data det var**: vad datalagret innehåller, ungefär hur många poster, vilka de gäller och var personerna bor, så som data visar och så som en person anger. En person anger en region, eller varje amerikansk delstat, District of Columbia, Puerto Rico, Guam och Amerikanska Jungfruöarna. En person anger också om din organisation förvarar data åt en annan organisation, som dess leverantör, tjänsteleverantör eller personuppgiftsbiträde: först då läggs de meddelanden till som lagen kräver att den som förvarar data skickar till uppgifternas ägare.
- **Hemligheterna att byta ut**: varje hemlighet som hittades i datalagret medan det var öppet, efter typ och var den hittades, aldrig dess värde.
- **Lagarna om dataintrång som kan gälla**: varje rad i OneUptimes tabell över lagar om dataintrång, med vad den kräver, av vem, dess tidsfrist räknad från när Datasäkerhet hittade exponeringen och vad en person fortfarande kontrollerar innan den gäller.

Tabellen omfattar artikel 33 och 34 i GDPR, artikel 33 och 34 i UK GDPR, HIPAA:s Breach Notification Rule, PCI DSS-krav 12.10.1 med kortmärkenas egna publicerade regler bredvid - Visas, Mastercards och American Express -, Brasiliens LGPD, Indiens DPDP Rules och CERT-In:s direktiv samt lagarna om överträdelser i alla amerikanska delstater utom West Virginia, och i District of Columbia, Puerto Rico, Guam och Amerikanska Jungfruöarna. För varje delstat finns dess meddelande till personerna och, där dess lag kräver dem av ett företag, dess meddelanden till justitieministern (attorney general) eller ett annat delstatligt kontor och till kreditupplysningsföretagen, vart och ett läst ur lagens egen text. För en organisation som förvarar data åt en annan finns också varje delstats meddelande till uppgifternas ägare, med dess tidsfrist så som lagen anger den - omedelbart, så snart det är möjligt eller inom ett antal timmar eller dagar -, och GDPR:s och UK GDPR:s meddelande från ett personuppgiftsbiträde till dess personuppgiftsansvarige och HIPAA:s från en affärspartner (business associate) till dess täckta enhet (covered entity). Ett meddelande som lagen kräver omedelbart är det meddelande som förfaller först. Där en lags text ändras en bestämd dag har tabellen en rad för varje text, och dagen då Datasäkerhet hittade exponeringen avgör vilken som gäller: Vermonts text från den 1 januari 2027 gäller för en exponering som hittats från den dagen, och texten före den för en som hittats tidigare. Varje rad länkar till lagens egen text, källan, och anger dagen den senast kontrollerades. Så länge ingen har sagt vilka delstater personerna bor i står delstaternas lagar samlade på kortet, varje delstats meddelanden under dess namn, och OneUptime AI får bara veta hur många som kan gälla. Det tabellen inte omfattar - ett annat land; West Virginia, vars lag inte gick att läsa från en officiell källa; meddelandena till uppgifternas ägare, så länge ingen har sagt vems data det är; kortmärkena som inte publicerar någon frist; var din organisation är etablerad; dina avtal - säger bedömningen i klartext.

OneUptime AI sammanställer bedömningen så som dina AI-regler för Datasäkerhet tillåter, eller när en person ber om det: vad den betyder, ett meddelande till tillsynsmyndigheten, ett meddelande till de berörda personerna och en intern sammanfattning och, där din organisation förvarar uppgifterna åt en annan, ett meddelande till uppgifternas ägare med varje lags tidsfrist och det lagen kräver att det säger (se [OneUptime AI i Datasäkerhet](/docs/data-security/ai)). Varje utkast håller sig till bedömningens fakta: ett utkast med ett tal eller en lag som inget av dem innehåller kasseras. Inget skickas någonstans: ett meddelande är text som en person redigerar och kopierar, och bedömningen och varje utkast säger att de inte är juridisk rådgivning.

Ärendets läsare som också får läsa datalagret och dess fynd ser bedömningen, eftersom den nämner vad datalagret innehåller. Att bedöma, skriva utkast, redigera ett meddelande och ange var personerna bor och vems data det är kräver dessutom behörighet att redigera ärendet. Se [Var det ett dataintrång?](/docs/telemetry/security-cases#var-det-ett-dataintrång) för ärendets kort.

## Larm och jour

Med **Skapa larm** påslaget skapar ett kritiskt problem ett larm, med namnet ”Data Security:” följt av problemets titel och datalagret. Larmet når den som har jour via sina egna regler, som vilket annat larm som helst (se [Larm](/docs/alerts/index) och [Jour](/docs/on-call/index)). Ett problem har högst ett öppet larm åt gången, hur ofta det än utvärderas. **Larmallvar** anger larmets allvarlighetsgrad; lämnas den tom är det projektets allvarligaste.

Ett larm avslutas tillsammans med sitt problem: när problemet inte längre är öppet – dess kontroll godkänns, eller en person markerar det som löst, accepterar dess risk eller säger att det inte är ett problem – löses larmet, och problemets **Tidslinje** anger det. Ett problem som öppnas igen skapar ett nytt larm.

Larm är avstängda som standard eftersom de flesta team vill se ett fynd från datasäkerheten i ett säkerhetsärende först. Slå på dem när en offentlig bucket med kortnummer ska väcka någon.

## Incidenter

Med **Deklarera incidenter** påslaget deklarerar ett kritiskt problem en incident, namngiven på samma sätt som problemets larm, för ett intrång som din incidentprocess ska hantera: jour, kanaler i arbetsytan, statussidor och en postmortem (se [Incidenter](/docs/incidents/index)). Ett problem har högst en öppen incident åt gången. **Incidentallvar** anger incidentens allvarlighetsgrad; lämnas den tom är det projektets allvarligaste.

Datasäkerhet löser aldrig en incident, inte ens när dess problem har lösts: en incident kan ha en statussida och en postmortem, så den som hanterar den stänger den. Ett säkerhetsärende är den andra vägen till en incident: **Deklarera incident** på ärendet öppnar en som är länkad till det (se [Deklarera en incident](/docs/telemetry/security-cases#deklarera-en-incident)).

## Ägare

Ett datalagers ägare är personer och team, på datalagrets sida **Ägare**. Det är dem ett problem är till för: de får e-postmeddelandet, och **Ingen äger detta känsliga datalager** misslyckas för ett känsligt datalager som inte har några.

Med **Avisera ägare** påslaget skickar varje utvärdering som öppnar problem på ett datalager ett e-postmeddelande till dess ägare – personerna som äger det, och medlemmarna i de team som gör det, upp till 50 – med en rubrik som anger hur många nya problem datalagret har, till exempel ”Data Security: 2 new issues on orders-db”. Det listar varje nytt problems allvarlighetsgrad och titel och datalagrets känslighet, och länkar till datalagret. Det innehåller aldrig något prov. Problemets **Tidslinje** anger hur många av ägarna meddelandet gick till.

Medan OneUptime AI själv arbetar med nya problem väntar e-postmeddelandet på dess analys, i upp till 10 minuter, och ger varje analyserat problem två rader till: dess bedömning och varför, och den kortaste vägen till åtgärdat. Varje ägare får de rader ägaren får läsa: en ägare som inte får läsa problemet får inga, och en rad som bygger på något ägaren inte får läsa utelämnas.

### Ägarregler och etikettregler

Regler anger ägare och etiketter åt dig, när datalager hittas:

| Regel | Var | Vad den gör |
| --- | --- | --- |
| **Ägarregler** | **Datasäkerhet → Regler → Ägarregler** | Lägger till ägaranvändare och ägarteam på varje datalager som matchar |
| **Etikettregler** | **Datasäkerhet → Regler → Etikettregler** | Lägger till etiketter på varje datalager som matchar |

En regel matchar ett datalager via dess etiketter, via ett mönster för dess namn eller beskrivning, eller via **Molntaggmönster**: ett mönster som matchas mot var och en av datalagrets molntaggar, skrivna `key=value`. `^team=payments$` matchar varje datalager som är taggat `team=payments`, och `^env=` varje datalager med en `env`-tagg. Ett nytt datalager får projektets regler i samma ögonblick som det hittas, och en ägarregels **Avisera ägare** anger om de ägare som den lägger till underrättas. [Etikett- och ägarregler](/docs/configuration/label-and-owner-rules) beskriver hur varje regel matchar och när regler körs.

### Ägare som OneUptime AI föreslår

Ett datalager utan ägare kan få dem från OneUptime AI. Den läser det som redan pekar på en ägare - datalagrets molntaggar, tjänsterna som använder det, kodägarna för filen som deklarerar det, och vem som ändrade eller lade till det - och föreslår utifrån det ditt eget projekts team och personer. Inget ändras förrän en person godkänner det under **Ägare att granska**, under **Datalager** eller **Datasäkerhet → AI**, och de ägare som läggs till får besked som alla ägare. När ägarna till tre eller fler datalager vilar på en tagg eller en början på namnet föreslår den också den ägarregel som håller nästa liknande datalager med en ägare, och som kommer med bland **Ägarregler** när den har godkänts. [OneUptime AI i Datasäkerhet](/docs/data-security/ai) säger vad den skickar och när den körs.

## Arbetsflöden

**Datalager** och **Datasäkerhetsproblem** är utlösare för arbetsflöden, var och en med **Vid skapande**, **Vid uppdatering**, **Vid skapande eller uppdatering** och **Vid borttagning**. Välj dem i panelen **Lägg till utlösare**, under **OneUptime-resurser**.

- **Datasäkerhetsproblem → Vid skapande** körs när ett problem öppnas för första gången. Läs dess allvarlighetsgrad i ett block av typen **Om / Annars**, och posta kritiska problem i en kanal eller öppna en ticket i ditt ärendesystem.
- **Datasäkerhetsproblem → Vid uppdatering**, med **Fält att bevaka** inställt på dess status, körs när ett problem löses, accepteras eller öppnas igen.
- **Datalager → Vid skapande** körs när upptäckten hittar ett datalager, till exempel för att berätta för ett team om varje ny bucket.
- **Datalager → Vid uppdatering**, med **Exponering** och **Känslighet** under **Fält att bevaka**, körs när OneUptime ser att ett datalager nu är offentligt, eller att det innehåller känsligare data än förut. Bevaka **Arkiverad** för att få veta att ett datalager är borta från ditt moln, eller är tillbaka.

OneUptime går igenom varje datalager om och om igen. Det som ändras vid varje genomgång startar bara ett arbetsflöde som bevakar just det fältet: när datalagret senast sågs, lästes, skannades eller användes, när det skannas nästa gång, hur mycket det innehåller, och när dess tabeller senast samlades in, hur många de var och vad som utelämnades. Ett arbetsflöde utan **Fält att bevaka** körs för alla andra ändringar.

Se [Utlösare för arbetsflöden](/docs/workflows/triggers) för de fält som varje utlösare skickar vidare.

## Pull requests

En läcka är billigast att rätta innan den mergas. I ett repository som är anslutet under **Kod** med produktionsgranskningar påslagna har granskningen av varje pull request ett avsnitt **Känsliga data**, läst från dess diff: kod som skriver personuppgifter eller en hemlighet till telemetri, i en logg, ett span, ett mätvärde, ett undantags meddelande, en felspårares rapport eller en inspelad sessions användare eller taggar, infrastrukturkod som gör ett datalager offentligt eller stänger av dess kryptering, säkerhetskopior eller loggning, och migreringar som lägger till kolumner för personuppgifter, lösenord eller kortdata. Varje punkt nämner den datasäkerhetskontroll som ändringen skulle misslyckas med när den väl rullats ut, och dina egna datatyper läses utifrån sina namntips, så som skanningarna läser dem. Se [Produktionsgranskning av pull requests](/docs/ai/ai-agent#produktionsgranskning-av-pull-requests).

Det som Datasäkerhet vet gör de punkterna skarpare, i ett privat repositorys kommentar och, i Kod, för dem som får läsa alla Datasäkerhets fynd: var tjänstens telemetri innehöll samma typ av data de senaste 7 dagarna - eller, för en webb- eller mobilapps kod, dess RUM-applikations sessionsuppspelningar - den rensningsregel som maskerar dem vid inmatning, och det datalager som en resurs är, med dess känslighet. För en migrering, bara i ett privat repository, nämner granskningen det datalager som tabellen finns i, vad det datalagret innehåller, om datalagret kan nås utifrån eller inte är krypterat i vila, och de kolumner i tabellen där samma typ av data redan har hittats. Ett datalager markerat **Offentlig avsiktligt** ger ingen punkt för att det är offentligt. Ett offentligt repositorys kommentar säger bara vad diffen visar.

**Läckor fångade före merge** på **Projektinställningar → AI → AI-resultat** räknar de läckor som granskningar fångade i pull requests, rättade där eller ännu inte, bredvid de problem som skanningarna öppnade för samma kontroller efter att koden rullats ut.

## OneUptime AI

Två åtgärder på ett problem ber OneUptime AI om hjälp. Båda skickar till OneUptime AI problemets titel och allvarlighetsgrad, datalagrets namn, typ och region, dess känslighet och datatyper, var och en med sitt namn (dina egna datatyper med namnet du gav dem), bevisen, varför kontrollen spelar roll och stegen som åtgärdar det – aldrig ett fynds prov. För ett telemetriproblem skickar de också var varje sorts data hittades: datatypen och attributet, loggtexten eller prompten den finns i, aldrig ett prov eller en post. Båda körs under projektets reglage och gränser för OneUptime AI. Vad var och en skickar, vad den aldrig skickar och vilken modell den körs på finns på [OneUptime AI i Datasäkerhet](/docs/data-security/ai).

- **Analysera problemet**, högst upp på problemets sida, låter OneUptime AI skriva sin analys: om problemet är verkligt, vad det sätter på spel, vad åtgärden skulle förstöra och den kortaste vägen till åtgärdat (se [Datasäkerhetskontroller och problem](/docs/data-security/checks-and-issues)). Den skickar också vem som kan nå lagret - varje behörighet och ungefär när den senast användes, och de tjänster som setts använda det -, kopior av dess data i andra lager, dess säkerhetsärenden, den responsåtgärd som åtgärdar problemet, det repository och de filer som deklarerar lagret, och hur många ägare det har, aldrig vilka de är. Analysen sparas på problemet, dess bedömning i problemets **Tidslinje**. Varken det som skickades eller svaret sparas i **Projektinställningar → AI → AI-aktivitet**, som alla med rollen Projektmedlem eller Tittare kan läsa: den raden säger bara att anropet gjordes och vad det kostade. Alla som kan läsa problemet kan be om den, och **Förklara med AI** via API:et och MCP-servern svarar med samma analys.
- **Åtgärda med AI** ber OneUptime AI att åtgärda problemet i din infrastrukturkod – Terraform, CloudFormation, Bicep eller liknande – med den minsta ändring som får kontrollen att godkännas, och att öppna en pull request. För ett telemetriproblem ber den i stället om en ändring i koden för tjänsten som skriver datan, på varje ställe där den hittades: utelämna värdet, eller maskera eller hasha det innan det loggas eller sätts på ett span. Den kräver att arkivet som innehåller datalagrets infrastrukturkod – eller tjänstens kod, för ett telemetriproblem – är anslutet under **Kod**: välj det under **Arkiv** när du kan fråga i flera. Pull requesten visas under **Kod** (se [Kod](/docs/ai/ai-agent)). Rollen Säkerhetsmedlem och högre kan fråga, i ett arkiv som de får ändra under **Kod**, som det krävs för att fråga AI där: en säkerhetsroll läser och ändrar inga arkiv på egen hand, så ge också deras team **Read Code Repository** och **Edit Code Repository**. När AI inte kan arbeta nu – den är avstängd, projektet har slut på AI-krediter, de dagliga gränserna är nådda eller ingen Runner är online – säger Åtgärda med AI vad som behöver åtgärdas och startar ingenting. För ett problem i en tjänsts telemetri visar den först en pull request för varje läcka i tjänsten, med var posterna säger att varje läcka skrivs - aldrig ett värde - och där datan skrivs på fler än tre ställen lägger den i stället till ett redigeringssteg med ett test: se [Åtgärda det i koden](/docs/data-security/telemetry#åtgärda-det-i-koden).

OneUptime AI arbetar också på egen hand med varje nytt problem, som dina AI-regler tillåter: se [OneUptime AI i datasäkerhet](/docs/data-security/ai).

### Fråga AI

**Fråga AI** läser Datasäkerhet och agerar i den med ditt godkännande. På vilken sida som helst i Datasäkerhet kan du fråga vilka datalager som innehåller kortnummer, vad du ska åtgärda först eller vilka datalager en roll kunde nå om den läckte; på ett datalagers eller ett problems sida läser det först den posten. Det läser med de här verktygen, som körs med dina egna behörigheter:

| Verktyg | Vad det läser |
| --- | --- |
| `query_data_stores` | Datalagren, de mest riskfyllda först, efter känslighet, datatyp, exponering, leverantör eller namn – eller ett datalager med vad som hittades var, vem som kan nå det och dess öppna problem |
| `query_data_security_issues` | Problemen, de mest riskfyllda först, efter status, allvarlighetsgrad, datalager eller kontroll – eller ett problem med dess bevis och åtgärden för dess moln |
| `query_data_store_access` | Vem som kan nå ett datalager, eller varje datalager som ett huvudkonto kan nå |

De läser datatyper, platser och antal, aldrig ett fynds prov, maskerade eller inte. Två till läser det som OneUptime AI arbetar med: `query_data_security_proposals` listar vad det föreslår, och de datatyper det har hittat som genomsökningar ännu inte letar efter, var och en med hur den bevisades och fälten den finns i, aldrig ett värde; `draft_data_security_rule` skriver ett regelutkast utifrån din mening och säger vilka datalager den träffar i dag. Det sparar ingenting.

Fråga AI gör det som Datasäkerhetens knappar gör, var och en genom att göra exakt den ändring som dess knapp gör, som du och med dina behörigheter:

| Åtgärd | Vad den gör | Frågar dig först |
| --- | --- | --- |
| `scrub_data_security_finding` | **Rensa** för ett fynd i telemetrin: dess bevisade, snäva rensningsregel | I **Fråga före åtgärd**, och i alla lägen när något läser det den döljer |
| `judge_data_security_finding` | **Bekräfta**, eller **Inte känsligt** med din motivering, och detsamma för liknande fynd | **Inte känsligt** i alla lägen; **Bekräfta** i alla lägen när ett kritiskt problem larmar någon i ditt projekt |
| `change_data_security_issue` | **Acceptera risk** med din motivering och ett slutdatum, **Inte ett problem** med din motivering, **Öppna igen** eller **Tilldela** | **Acceptera risk** och **Inte ett problem** i alla lägen |
| `set_data_store_owners` | Lägger till eller tar bort ett datalagers ägare | I alla lägen |
| `save_data_security_rule` | Sparar en hemvist-, ägar- eller etikettregel skriven utifrån din mening, och tillämpar en ägar- eller etikettregel på de datalager den träffar i dag | I alla lägen |
| `respond_on_data_store` | En responsåtgärd via datalagrets molnanslutning, som **Blockera offentlig åtkomst** | I alla lägen |
| `fix_data_security_issue_with_ai` | **Åtgärda med AI**: en pull request som någon granskar och slår ihop. En åtgärd som redan är på väg startas inte två gånger | I **Fråga före åtgärd** |
| `decide_data_security_proposal` | **Godkänn** eller **Avfärda** för det OneUptime AI föreslår. En hittad datatyp läggs till via dess formulär i **Inställningar → Datatyper**, så här kan den bara avvisas | I alla lägen |

Varje åtgärd visar först ett kort som med enkla ord säger vad som ändras, vad som slutar fungera och vad det kostar. I **Fråga före åtgärd** tillåter eller hoppar du över varje åtgärd. I **Kör automatiskt** väntar åtgärderna ovan som frågar i alla lägen fortfarande på dig: De ändrar vem som kan nå dina data, gör att ett fynd eller ett problem slutar räknas, ändrar vem som får veta om ett datalager eller skulle låta OneUptime AI godkänna sitt eget förslag. Namn på datalager, platser för fynd och bevis kommer från dina moln och från alla som skriver till dem, så Fråga AI agerar aldrig för att sådan text ber om det, och varje åtgärd kontrolleras igen, med dina behörigheter, när den körs.

## Stäng en exponering

Två ändringar stänger ett molndatalagers exponering, var och en via datalagrets molnanslutning med **Datasäkerhetsrespons** påslaget (se [Konfigurera Datasäkerhet](/docs/data-security/setup#låt-datasäkerhet-stänga-en-exponering)), och sex till slår på en inställning som skyddar ett datalager, bara från dess problem:

- **Blockera offentlig åtkomst**, på en S3-bucket, ett Azure-lagringskonto eller en Cloud Storage-bucket.
- **Återkalla delning**, på en RDS-ögonblicksbild, eller på de delade manuella ögonblicksbilderna av en RDS-databas, ett Aurora-kluster eller ett DocumentDB-kluster.
- **Slå på versionshantering**, **Slå på mjuk borttagning**, **Stäng av objekt-ACL:er**, **Slå på enhetlig åtkomst**, **Kräv säker överföring** och **Slå på återställning till en tidpunkt**, på de datalager som [Åtgärda härifrån](/docs/data-security/checks-and-issues#åtgärda-härifrån) listar.

En person kör en av dem från ett öppet problem som den åtgärdar, med **Åtgärda härifrån** (se [Kontroller och problem i Datasäkerhet](/docs/data-security/checks-and-issues#åtgärda-härifrån)). En playbook i Security Operations kör dem som steg i kategorin **Begränsa**, **Blockera offentlig åtkomst till datalager** och **Återkalla delning av datalager**: på varje datalager som ärendet gäller, högst 10, vart och ett ett steg som börjar med **Kräver godkännande** påslaget. Ett datalager som är markerat **Offentlig avsiktligt** blockeras aldrig. I båda fallen anger datalagrets tidslinje vad som gjordes, och datalagret kontrolleras igen direkt, så problemet löses när ändringen har fått effekt.

Playbook-mallen **Stäng en dataexponering** besvarar de ärenden som Datasäkerhet öppnar: den skickar e-post till datalagrets ägare, blockerar offentlig åtkomst och återkallar delning när en person har godkänt varje steg, och lägger till responsens checklista i ärendet som uppgifter – vem som läste data medan de var exponerade, om det är ett intrång som du måste anmäla, vilka hemligheter som ska roteras och vad som ska skrivas när ärendet stängs. Lägg till den från **Skapa från mall** bland projektets playbooks. Ärendets kort **Var det ett dataintrång?** besvarar var och en av de uppgifterna (se [Var det ett dataintrång?](#var-det-ett-dataintrång)).

## API, Terraform och MCP

Allt som Datasäkerhet sparar är en post i OneUptimes API, som läses med samma behörigheter som i instrumentpanelen (se [API-referensen](/docs/api-reference/api-reference)):

| Poster | API-sökväg |
| --- | --- |
| Datalager, deras tidslinjer, deras fynd, vem som kan nå dem och varje identitet som kan det | `/data-store`, `/data-store-feed`, `/data-store-finding`, `/data-store-access`, `/data-security-identity` |
| Problem, deras tidslinjer, deras länkade pull requests och dataflöden | `/data-security-issue`, `/data-security-issue-feed`, `/data-security-issue-pull-request`, `/data-security-flow` |
| Skanningar | `/data-security-scan` |
| Anpassade datatyper, kontrollinställningar, efterlevnadsinställningar och hemvistregler | `/data-security-custom-data-type`, `/data-security-check-setting`, `/data-security-compliance-setting`, `/data-security-residency-rule` |
| Projektets inställningar | `/data-security-setting` |
| Ägare, ägarregler och etikettregler | `/data-store-owner-user`, `/data-store-owner-team`, `/data-store-owner-rule`, `/data-store-label-rule` |
| Vad OneUptime AI föreslår för ett problem, och varför den agerade eller inte agerade på ett | `/data-security-ai-proposal`, `/data-security-ai-decision` |

Några svar räknas ut på begäran i stället för att lagras. Vart och ett är en `POST`. En API-nyckel får det som dess behörigheter och etiketter låter den läsa. Det som kräver en person, som att godkänna en ändring som OneUptime AI föreslår, nekar en API-nyckel och säger det.

| Sökväg | Vad den gör | Vem som kan anropa den |
| --- | --- | --- |
| `/data-security/overview` | Översiktens siffror: datalager efter känslighet och kategori, öppna problem efter allvarlighetsgrad, de mest riskfyllda problemen och de senaste 30 dagarna av dem | En person eller en API-nyckel |
| `/data-security/compliance` | Varje ramverks poäng och krav | En person eller en API-nyckel |
| `/data-security/resource-scope` | Datalagren för en resurs – ett Kubernetes-kluster, en Docker- eller Podman-värd, en databas, en tjänst eller en molnresurs – och vilken resurs efterlevnadsreglage de följer | En person eller en API-nyckel |
| `/data-security/resource-compliance` | En resurs ramverk: deras poäng för resursens datalager, och vad som är avstängt för den | En person eller en API-nyckel |
| `/data-security/record-of-processing` | GDPR-registret över behandling, en rad för varje datalager som innehåller personuppgifter. Ett datalager som OneUptime sparar för din säkerhet har ett objekt `declared`: sitt eget syfte och sin egen lagringstid, och vem som kan läsa det | En person eller en API-nyckel |
| `/data-store/<id>/declared` | Vad registret säger om ett datalager som OneUptime sparar för din säkerhet: vad det innehåller, varför, hur länge och vem som kan läsa det | En person eller en API-nyckel |
| `/data-store/<id>/scan-now` | **Skanna nu**: tar prov på datalagrets innehåll nu | En person eller en API-nyckel |
| `/data-store/<id>/check-now` | **Kontrollera nu**: läser datalagrets konfiguration igen och kör dess kontroller | En person eller en API-nyckel |
| `/data-store-finding/<id>/scrub` | **Rensa** på ett telemetrifynd | En person |
| `/data-store-finding/<id>/drop-metric-impact` | Vad **Kassera det här mätvärdet** skulle kassera för ett fynd i ett mätvärdes namn: hur många mätvärden, och de monitorer, instrumentpaneler, SLO:er och inspelningsregler som läser dem | En person eller en API-nyckel |
| `/data-store-finding/<id>/drop-metric` | **Kassera det här mätvärdet**: en pipelineregel för mätvärden som för gott kasserar de nya datapunkterna från tjänstens mätvärden med ett sådant namn. Den tar `{"confirmDataLoss": true}` | En person |
| `/data-security-issue/<id>/explain` | **Förklara med AI**: OneUptime AI:s analys av ett problem, så som **Analysera problemet** skriver den. Den svarar med den analys som problemet sparar när inget som den bygger på har ändrats, och skriver annars en ny; `{"force": true}` skriver en ny, som **Analysera igen** | En person |
| `/data-security-issue/<id>/analysis` | Den analys som problemet sparar, så som du får läsa den. Den frågar aldrig OneUptime AI | En person eller en API-nyckel |
| `/data-security-issue/<id>/fix-with-ai` | **Åtgärda med AI** på ett problem | En person |
| `/data-store/<id>/response-actions` | Vilka responsåtgärder datalagret kan utföra nu, och varför inte | En person eller en API-nyckel |
| `/data-store/<id>/respond` | En responsåtgärd på datalagret, till exempel **Blockera offentlig åtkomst** eller **Slå på versionshantering**, med problemet som den kördes från | En person |
| `/data-security-ai-proposal/<id>/approve` | **Godkänn** på en ändring som OneUptime AI föreslår, som görs med dina egna behörigheter. Tar `expectedPlanFingerprint` för förslaget som du visades, och avvisar ett som har ändrats sedan dess | En person |
| `/data-security-ai-proposal/<id>/dismiss` | **Avfärda förslaget**, med `{"reason": "..."}`, som läggs på problemets tidslinje | En person |
| `/data-security-ai-proposal/<id>/undo` | **Ångra** på en ändring som OneUptime AI gjorde: den tas tillbaka, och datalagret kontrolleras igen | En person |
| `/security-case/<id>/exposure-assessment` | Ett säkerhetsärendes exponeringsbedömning, så som du får läsa den: det som vanlig kod räknar ut om datalagret som ärendet gäller, och OneUptime AI:s sammanställning | En person eller en API-nyckel |
| `/security-case/<id>/exposure-assessment/assess` | **Bedöm denna exponering**: startar ärendets bedömning, av det datalager som `{"dataStoreId": "..."}` anger när ärendet gäller fler än ett | En person |
| `/security-case/<id>/exposure-assessment/draft` | **Skriv utkast med OneUptime AI**: OneUptime AI sammanställer varje del som ingen person har redigerat. Inget skickas | En person |
| `/security-case/<id>/exposure-assessment/edit` | En del med en persons egna ord, till exempel `{"part": "regulatorNotice", "markdown": "..."}`, som aldrig får något nytt utkast | En person |
| `/security-case/<id>/exposure-assessment/people` | Var personerna som data gäller bor, till exempel `{"places": ["EEA", "GB"]}`; en tom lista tar tillbaka svaret | En person |
| `/security-case/<id>/exposure-assessment/held-for` | Om din organisation förvarar data åt en annan organisation, `{"forAnother": true}` eller `false`; `null` tar tillbaka svaret | En person |

[Terraform-providern](/docs/terraform/index) har en resurs för varje sorts post som du skapar – datalager som du lägger till själv, anpassade datatyper, kontrollinställningar, efterlevnadsinställningar, hemvistregler, ägar- och etikettregler – uppkallad efter posten, till exempel `oneuptime_residency_rule`.

[MCP-servern](/docs/ai/mcp-server) har verktyg för att skapa, hämta, lista, uppdatera, ta bort och räkna för de här posterna: Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Custom Data Type, Check Setting, Compliance Setting, Residency Rule och Data Security Setting. En AI-assistent kan då fråga vilka datalager som innehåller kortnummer, eller vad som är öppet på en bucket, med dina behörigheter. Den har också [Fråga AI:s åtgärder](#fråga-ai), ett anrop var, och var och en gör exakt den ändring som dess knapp gör, som du. MCP-servern kan inte visa någon ett kort, så en åtgärd som Fråga AI frågar om i alla lägen avvisas där: Svaret säger varför och nämner sidan i OneUptime där du gör ändringen. Detsamma gäller en skrivning till en av de här posterna som gör samma ändring, till exempel att ett problems `status` sätts till `Accepted` via `update_data_security_issue`, att en datatyp stängs av eller att en plats utesluts från ett datalagers skanningar; alla andra fält ändras som tidigare.

## Nästa steg

:::cards
- [Säkerhetsärenden och playbooks (SOAR)](/docs/telemetry/security-cases): Hantera de ärenden som Datasäkerhet öppnar.
- [Etikett- och ägarregler](/docs/configuration/label-and-owner-rules): Hur regler matchar, och när de körs.
- [Utlösare för arbetsflöden](/docs/workflows/triggers): Kör ett arbetsflöde när ett problem öppnas eller ett datalager hittas.
- [Kontroller och problem i Datasäkerhet](/docs/data-security/checks-and-issues): Vad varje problem betyder, och hur du åtgärdar det.
:::
