# Känsliga data i telemetri

Telemetri innehåller allt som din kod skriver: en e-postadress i en loggrad, ett kortnummer i ett span-attribut, en token i en stackspårning, en kunds fråga i en prompt, en användares IP-adress i ett mätvärdes etikett. Datasäkerhet behandlar varje tjänsts loggar, spår, mätvärden, undantag och AI-konversationer, och varje RUM-applikations sessioner, som egna datalager. Den tar prov ur dem varje timme, hittar känsliga data i dem på samma sätt som i en bucket, och **Rensa** gör om ett fynd till en regel som döljer dessa data vid intaget från och med då, i tjänsten där de hittades.

Det finns inget att konfigurera: varje tjänsts telemetri skannas varje timme, om inte **Skanna telemetri** är avstängt i projektets inställningar. Om du vill utesluta en tjänsts loggar, spårningar eller en annan av dess signaler stänger du av **Skanna innehåll** i det datalagrets **Inställningar**: från nästa skanning läses inget av det.

:::cards
- [Vad som läses](#vad-som-läses): Attributen, kropparna, meddelandena och promptarna i varje signal.
- [Hur en skanning tar prov](#hur-en-skanning-tar-prov): De nyaste posterna för varje tjänst, varje timme.
- [Rensa](#rensa): Dölj ett fynd vid intaget, i tjänsten där det hittades.
- [Begränsat på egen hand](#begränsat-på-egen-hand): En hemlighet dold utan att någon trycker på något, där det är bevisat säkert.
- [Åtgärda det i koden](#åtgärda-det-i-koden): En pull request som får en tjänst att sluta skriva alla sina läckor.
- [Kassera det här mätvärdet](#kassera-det-här-mätvärdet): Sluta lagra de mätvärden vars namn innehåller känsliga data.
- [Vad som räknas som rensat](#vad-som-räknas-som-rensat): När en rensningsregel redan täcker ett fynd.
:::

## Så fungerar det

```mermaid title="Från en loggrad till en rensningsregel"
flowchart TB
    code["Din kod skriver en<br/>e-postadress i en loggrad"] --> stored["OneUptime lagrar<br/>loggen"]
    stored --> scan["Timskanningen tar<br/>prov ur loggarna"]
    scan --> finding["Ett fynd: E-postadress<br/>i attributes.user.email"]
    finding --> issue["Ett problem i tjänstens<br/>datalager Loggar"]
    finding --> scrub["Rensa skapar en<br/>loggrensningsregel"]
    scrub --> ingest["Nya loggar maskeras<br/>innan de lagras"]
```

Ett fynd som en rensningsregel täcker markeras som rensat: det som OneUptime lagrar av dessa data är gamla data som väntar på att lagringstiden ska ta slut. Koden skriver dem dock fortfarande, så de två telemetrikontrollerna räknar fyndet som begränsat, inte åtgärdat: deras problem löses som **Begränsat vid inmatning** när varje fynd är rensat, och som **Åtgärdat i koden** först när en kodåtgärds nya version slutar skriva dessa data (se [Vad som händer med ett problem](/docs/data-security/checks-and-issues#vad-som-händer-med-ett-problem)).

## Vad som läses

| Datalager | Vad som läses | Vart ett fynd pekar |
| --- | --- | --- |
| Loggar | Varje attribut, och kroppen | `attributes.<key>`, `body` |
| Spår | Varje span-attribut, och attributen i varje span-händelse | `attributes.<key>`, `events.<event>.<key>` |
| Undantag | Meddelandet, stackspårningen och attributen | `message`, `stackTrace`, `attributes.<key>` |
| AI-konversationer | Promptarna och svaren i varje AI-anrop, under de nycklar som GenAI-konventionerna lägger dem i, och varje annat attribut | Nyckeln de finns i, till exempel `gen_ai.input.messages` eller `gen_ai.prompt[].content` |
| Sessionsuppspelningar | Attributen i en RUM-applikations spans och loggar, dess sessioners attribut, taggarna som `setTags()` och `addTag()` gav dess sessioner, egenskaperna som `identify()` gav dess användare och den användarreferens den har fått | `spans.attributes.<key>`, `logs.attributes.<key>`, `sessions.attributes.<key>`, `sessions.tags.<key>`, `sessions.identifiedUserTraits.<key>`, `sessions.identifiedUserLabel` |
| Mätvärden | Varje attribut i en datapunkt, även resursens, och mätvärdenas namn | `attributes.<key>`, `attributes.resource.<key>`, `name` |

Numrerade nycklar slås ihop till en plats: `gen_ai.prompt.3.content` blir `gen_ai.prompt[].content`, så de tjugo meddelandena i en chatt är ett fynd, inte tjugo. Attribut som OneUptime lägger till själv, och som börjar med `oneuptime.`, läses inte. En sessions taggar läses oavsett nyckel, eftersom sessionsinspelaren inte lägger till några egna. En tagg lagras som den skickades, i alla maskeringslägen, och alla som får lista sessioner kan läsa den: fler än de som får läsa en sessions användare och egenskaper.

### Mätvärden

Ett mätvärdes attribut är dess seriers etiketter. De är desamma i varje datapunkt i en serie, så ett mätvärde som skriver tusen punkter i minuten kan innehålla bara tre värden, och en etikett som läcker en användares e-postadress lägger till en serie, inte en punkt. Därför tas prov ur ett mätvärde efter dess serier, inte efter dess punkter:

- **En punkt från varje serie.** Varje mätvärde läses vid den senaste minut som det skrev under den senaste timmen: en datapunkt från var och en av upp till 100 av den minutens serier, oavsett hur ofta mätvärdet skickas, så att en aktiv serie aldrig tränger undan en lugn. Ett värde klassificeras en gång, oavsett hur många serier som upprepar det, så ett fynd räknar de olika värdena på sin plats.
- **Nya mätvärden först, sedan resten i tur och ordning.** Vilka mätvärden en tjänst skrev, och när vart och ett först skrev under det senaste dygnet, hämtas från den sammanställning per minut som mätvärdestabellen har, aldrig från dess punkter. Varje skanning läser en tjänsts mest aktiva mätvärden, de som troligast har många serier. Sedan kommer de mätvärden som den började skriva de senaste 2 timmarna, eftersom en ny läcka oftast kommer från ny kod, och sedan nästa av dess andra mätvärden, i en fast ordning, från där den förra skanningen slutade. Nya mätvärden tar högst hälften av de platserna, så att de andra alltid behåller sina.
- **Varje mätvärde inom en fast tid.** En skanning ger varje tjänst 10 av sina läsningar, färre när projektet har fler än 10 tjänster. De läsningar en tjänst lämnar oanvända, eftersom den har färre mätvärden, går en i taget till de tjänster som fortfarande har mätvärden som väntar på sin tur, så ingen går till spillo och ingen tjänst får mindre än sin andel. En tjänsts 5 mest aktiva mätvärden tar 5 av dess läsningar, och resten läser dess andra mätvärden i tur och ordning: för en tjänst med M mätvärden som får r läsningar i tur och ordning läses vart och ett minst en gång under M ÷ r timmar, avrundat uppåt. Det är 60 timmar för en tjänst med 300 mätvärden som bara får sina egna 5, och 11 timmar när två andra tjänster med 300 mätvärden delar dess projekt, eftersom var och en då får 28 eller 29. Så länge den fortsätter att starta nya mätvärden varje timme är det högst dubbelt så lång tid.
- **Varje mätvärdes eget intervall.** Mätvärdena läses tillsammans, vart och ett efter sitt eget intervall av tabellens primärnyckel. Ett mätvärde vars senaste minut innehåller fler än 16 384 punkter, till exempel ett som har varje användares e-postadress som etikett, läses för sig, och läsningen avbryts vid dess första punkter, så det kostar inte mer än något annat mätvärde.

Ett fynd anger attributet, till exempel `attributes.user.email`, eller `name` för data i ett mätvärdes namn. Dess poster är de datapunkter som det hittades i: var och en visar sitt mätvärde och attributets värde, maskerat, och öppnas i **Mätvärden** på det mätvärdet, grupperat efter det attributet. Där ett mätvärdes namn innehåller känsliga data maskeras även namnet, och posten öppnar tjänstens mätvärden i stället.

### Varför en uppspelnings inspelning aldrig läses

En sessionsuppspelnings inspelning innehåller texten på sidorna som personer såg. Att titta på den kräver en egen behörighet, och ett fynd som lästs ur den skulle visa maskerad sidtext för alla som kan läsa Datasäkerhet. Därför läses en uppspelning bara via sina attribut: de spans, loggar och sessionsuppgifter som finns bredvid inspelningen. Inspelaren maskerar redan det den spelar in i webbläsaren, och loggrensningsregler körs också över inspelningar (se [Sessionsuppspelning](/docs/telemetry/session-replay)).

### AI-konversationer

Ett AI-anrops prompt bär med sig hela chatten före personens senaste meddelande, så upp till 16 384 tecken av varje värde i ett AI-anrop läses. När AI-konversationer innehåller känsliga data följer två saker till: AI-leverantören som anropen gick till blir ett dataflöde för dessa data, och [Känsliga data skickas till en AI-leverantör](/docs/data-security/checks-and-issues#ai) misslyckas för datalagret.

Konversationerna i ett [AI-verktyg för företaget](/docs/telemetry/ai-company-tools) lämnas utanför. Bara rollerna Projektägare och Projektadministratör får läsa dem, och ett fynd hamnar där alla som läser Datasäkerhet kan läsa det, så de tjänsternas spans läses aldrig, och deras AI-konversationer rapporteras som inte lästa.

## Hur en skanning tar prov

Varje timme läses varje signals nyaste poster från den senaste timmen, och de klassificeras fält för fält precis som i alla andra datalager (se [Fält och kolumner](/docs/data-security/data-types#fält-och-kolumner)):

| Gräns | Värde |
| --- | --- |
| Poster per tjänst och signal | **Provstorlek för telemetri**, 500 som standard, aldrig fler än 1 000 |
| Tjänster eller RUM-applikationer som läses per signal | De 200 mest aktiva |
| Poster i en läsning | 5 000, delade mellan tjänsterna; 500 för AI-anrop |
| Tecken i en loggkropp, ett undantagsmeddelande eller en stackspårning | 8 192 |
| Tecken i ett attributvärde | 4 096 |
| Tecken i ett värde i ett AI-anrop | 16 384 |
| Attribut i en post | 128; 64 för ett AI-anrop |
| Händelser i ett span, och attribut i en händelse | 16 och 32 |
| Platser i ett datalager | 500 |
| Mätvärden som läses i en skanning | 100, delade mellan tjänsterna, minst ett från varje; 10 från varje tjänst, hälften bland dess mest aktiva och hälften bland dess nya och andra i tur och ordning, och de läsningar en tjänst lämnar oanvända går i tur och ordning till de andra |
| Ett nytt mätvärde | Ett mätvärde vars första punkt under de senaste 24 timmarna kom under de senaste 2 timmarna |
| Serier i ett mätvärde | En datapunkt från varje, från dess senaste minut, högst 100 |

Varje värde kortas av redan i databasen, så inget långt värde lämnar den, och varje läsning avbryts efter 30 sekunder. En läsning som misslyckas blir en varning på de datalager den gällde; skanningen fortsätter med nästa.

För att utesluta något lägger du till det i datalagrets **Skanningsundantag**: en plats angiven i sin helhet (`attributes.http.url`), allt under en plats (`attributes.http`), eller en attributnyckel angiven ensam (`http.url`).

## Rensa

**Rensa** på ett fynd skapar den regel som döljer den datatypen på den platsen från och med då, eller pekar på den aktiverade regel som redan gör det:

:::steps
### Öppna fyndet

Öppna problemet – **Var det hittades** listar varje fynd bakom det – eller **Datasäkerhet > I din telemetri**, där **Visa poster** öppnar posterna som ett fynd hittades i bredvid listan.

### Klicka på Rensa

Klicka på **Rensa**. En dialogruta säger vad regeln skulle göra innan något skapas: vems poster den ändrar, vad den gör med det den hittar och vad som läser värdena den skulle dölja. Klicka på **Rensa** i den för att skapa regeln. OneUptime skapar en loggrensningsregel för loggar och för en RUM-applikations loggar, en spårrensningsregel för spans, undantag och AI-anrop, på den del av posten som fyndet finns i, och en pipelineregel för mätvärden för ett mätvärdes attribut.

### Åtgärda koden också

Regeln döljer nya data innan de lagras. Data som redan har lagrats finns kvar tills lagringstiden tar slut, så åtgärda koden som skriver dem: fyndet anger tjänsten och attributet, och på problemets sida visar **Visa posterna de sågs i** de loggrader, spans, undantag, sessioner eller mätdatapunkter som de hittades i, med data markerade i var och en (se [Var data i ett telemetriproblem hittades](/docs/data-security/checks-and-issues#var-data-i-ett-telemetriproblem-hittades)). **Åtgärda med AI** på problemet öppnar en pull request för varje läcka i tjänsten: se [Åtgärda det i koden](#åtgärda-det-i-koden).
:::

Regeln namnges efter det den döljer, till exempel ”Data Security: Email address in log attributes of checkout”, eller ”Data Security: Password or secret in db.password of checkout” för en regel som namnger sitt attribut, och listas bland dina andra rensningsregler (se [Kasseringsfilter och rensningsregler](/docs/telemetry/drop-filters-and-scrub-rules#rensa-känsliga-data)). Den är den smalaste regel som döljer fyndets data, den första av dessa som passar:

| Fynd | Regel som Rensa skapar |
| --- | --- |
| E-postadress, kortnummer, amerikanskt socialförsäkringsnummer, telefonnummer, IP-adress, postnummer eller exakt position | Det inbyggda mönstret för den typen, maskerat. En IP-adress döljs helt, eller hashas där [Säkerhetshändelser](/docs/telemetry/security-events) läser de posterna, så att den fortfarande kan nämna adressen som ska blockeras. |
| Varje annan datatyp som ett mönster hittar på egen hand, till exempel en GitHub-token | En regel av typen **Anpassad regex**, skapad av datatypens egna mönster. En hemlighet döljs helt. Där en del av fyndets värden bara hittades bredvid de ord som betecknar dess typ, eller under en nyckel som betecknar den, till exempel nio siffror bredvid ITIN, behåller de mönstren dem: då skapas i stället den regel som namnger attributet, och i en loggposts brödtext, där ingen regel kan namnge dem, förblir fyndet orensat. |
| En av dina egna datatyper, med ett mönster | Det mönstret, bara i attributet där det hittades |
| En datatyp som skiljs ut genom orden runt den, till exempel ett routingnummer | Dess form, bara i attributet där den hittades |
| En datatyp som hittas utifrån fältets namn, till exempel en persons namn under `customer_name` eller under en URL:s parameter `full_name`, eller ett värde under en nyckel som nämner en hemlighet | En regel av typen **Namngivna attribut**, som döljer hela värdet i det attributet |
| Ett värde under en nyckel som ser känslig ut, där inget smalare döljer det | En regel av typen **Känsliga attributnycklar**, som döljer hela värdet i varje sådant attribut |
| Varje datatyp i ett mätvärdes attribut | En pipelineregel för mätvärden av typen **Maskera attribut** för tjänsten, som ersätter de av attributets värden som innehåller datatypen med `[REDACTED]`. För en IP-adress, en e-postadress, ett kortnummer, ett telefonnummer, ett amerikanskt Social Security-nummer, ett postnummer eller en exakt position är dess filter **Matchar mönstertyp** med den typen, som hittar det som en regel för loggar eller spår med den **Mönstertyp** hittar, däribland IPv6-adresser, värden som är procentkodade, i ett annat skriftsystem eller skrivna med full bredd, och ett nummer bredvid det ord som betecknar det, eller ensamt under ett attribut vars nyckel betecknar det. För en annan datatyp är det typens eget mönster, och där inget mönster hittar datatypen, eller en del av fyndets värden bara hittades bredvid sina ord, ersätter regeln varje värde i attributet |

### Bevisad på posterna där det sågs

Innan dialogen säger vad regeln skulle göra kör OneUptime varje regel som den kunde skapa på posterna där fyndet sågs, och på de nyaste posterna från dess tjänst med ett värde på den platsen, med samma kod som intaget kör, och frågar skannern vad som är kvar. Den första regel som döljer dessa data i varje värde som innehöll dem, och ändrar högst 5 av 100 av de andra värdena där, är den som väljs. Dialogen säger hur många poster den kördes på, hur många värden som innehöll dessa data och hur många andra den ändrade. Ett mönster som skulle ändra mer erbjuds aldrig: Det gör regeln som namnger attributet, och den säger vad mer den ändrar.

Beviset sparas med regeln, och listan över rensningsregler visar **Bevisad** på dess rad tills regeln ändras. Ett undantags regel körs på de undantag där dessa data sågs, så som inmatningen rensar undantaget som ett span registrerar. En sessionsuppspelnings regel körs på de sessioner, webbläsarloggar eller webbläsarspans där dessa data sågs, och på de senaste från dess RUM-applikation med ett värde på den platsen: en sessions taggar så som inmatningen av sessionsuppspelningar rensar dem, som en loggs attribut. Där ingen post finns kvar att köra en regel på, till exempel poster som har passerat sin lagringstid, skapas regeln som den är planerad, och dialogen säger det. För en hemlighet är det regeln som döljer hela värdet av dess attribut, där det finns en: ingen post har bevisat att typens mönster hittar allt av den.

En regel för loggar eller spår gäller för tjänsten där fyndet hittades: den rensar den tjänstens loggar eller spans, och andra tjänsters förblir som de är, så inget som läser deras ändras. Kolumnen **Omfattning** i listan över rensningsregler säger vilken tjänst en regel gäller för. Ett fynd i en RUM-applikations sessionsinspelningar skapar en regel för alla tjänster och appar i projektet, eftersom regler för loggar också rensar inspelningar och sessioners taggar, och dialogrutan säger det. Om tjänsten inte längre finns säger **Rensa** det och skapar ingen regel.

Dialogrutan nämner, var och en som en länk, de monitorer, instrumentpaneler med sina widgetar, sparade vyer, inspelningsregler och SLO:er som läser värdena regeln skulle dölja, och vad som händer med dem: ett filter på ett dolt värde slutar matcha, och en gruppering efter det visar inte längre de verkliga värdena. Den säger också vad [Säkerhetshändelser](/docs/telemetry/security-events) skulle förlora när de läser dessa poster: med IP-adresserna dolda kan händelserna inte ange adressen som ska blockeras. Det du inte kan se räknas, men nämns aldrig. Dialogrutan stoppar aldrig regeln: den säger det, och du bestämmer. Formulären för rensningsregler visar samma sak innan en regel sparas eller aktiveras.

Vissa fynd kan inte rensas av en regel, och **Rensa** säger varför. Ett mätvärdes attribut kan alltid rensas, eftersom dess regel kan dölja varje värde i attributet:

- En datatyp som bara hittas utifrån fältnamn i en loggs text, till exempel en persons namn: ingen regel kan skilja den från resten av meddelandet. Skicka den som ett attribut, som en regel av typen **Namngivna attribut** döljer, eller sluta skicka den.
- Varje regel som prövades dolde mycket mer än dessa data: Var och en kördes på posterna där de sågs och ändrade för mycket annat. Sluta skicka dem i koden som skriver dem.
- En dokumentmärkning: att dölja ordet skulle inte dölja dokumentet.
- En sessions användare, dess egenskaper och dess attribut (`sessions.identifiedUserLabel`, `sessions.identifiedUserTraits.*`, `sessions.attributes.*`): intaget av sessionsuppspelningar kör inga rensningsregler över dem. En sessions taggar (`sessions.tags.*`) kan rensas: intaget kör loggrensningsregler över dem, som över en loggs attribut.
- Ett mätvärdes namn (`name`): koden som skapar mätvärdet sätter det, och en pipelineregel kan bara byta namn på ett mätvärde i sin helhet. Byt namn på mätvärdet och skicka det som varierar i namnet som ett attribut i stället. Till dess kan **Kassera det här mätvärdet** sluta lagra de mätvärdena.

**Rensa** skapar regeln i ditt namn, med dina egna behörigheter: rollerna Projektägare och Projektadministratör kan klicka på den, och det kan även ett team som får skapa loggrensningsregler, spårrensningsregler för spans, undantag och AI-anrop, och pipelineregler för mätvärden.

## Begränsat på egen hand

Medan OneUptime AI arbetar med problem i Datasäkerhet (se [OneUptime AI i Datasäkerhet](/docs/data-security/ai)) begränsas ett telemetriproblem utan att någon trycker på något, där det är bevisat säkert. För varje plats som problemet räknar planerar OneUptime AI den regel som **Rensa** skulle skapa, bevisad på samma sätt, och skapar den bara på egen hand när allt detta gäller:

- **Dessa data är en hemlighet**, till exempel ett lösenord, en token eller en nyckel.
- **Regeln är bevisad** på posterna där dessa data sågs: Den dolde dessa data i varje värde som innehöll dem.
- **Den ändrar inget annat där**: inget av de andra värdena på dess plats.
- **Inget läser det den döljer**: ingen monitor, instrumentpanel, sparad vy, inspelningsregel eller SLO, och inget som Säkerhetshändelser behöver.
- **Den gäller för tjänsten** där dessa data sågs. En regel kan inte gälla för en enda RUM-applikation, så en sessionsuppspelnings regel gäller för alla tjänster och appar i projektet, och inget någonstans i projektet får läsa det den döljer.

Allt annat föreslås i stället, på **Datasäkerhet → AI** och på problemets sida, med hur regeln bevisades och vad som läser det den skulle dölja: personuppgifter, en regel som något läser, en som ändrar andra värden, en utan någon post att köras på, en för alla tjänster där dessa data sågs i en enda tjänsts telemetri, och varje plats där en person ångrade eller avfärdade en tidigare regel. En AI-regel för Datasäkerhet som sätter **Begränsa** till **Automatiskt** för ett problem låter också bevisade personuppgifter döljas på egen hand. Ingen regel låter en ändring som inte är bevisat säker köras på egen hand.

Ett mätvärdes attribut hålls till samma villkor. Dess regel körs på de datapunkter där fyndet sågs, och på de senaste från dess tjänst med ett värde i det attributet, genom den mätvärdespipeline som inmatningen kör, och det som läser den är varje monitor, instrumentpanel, inspelningsregel och SLO som läser något av tjänstens mätvärden som hade attributet det senaste dygnet.

Där ingen av reglerna från **Rensa** kan dölja dessa data, till exempel en av dina egna datatyper utan mönster, skriver OneUptime AI en: ett mönster för dessa data, eller attributet som ska döljas helt. Den får datatypen, var den finns, namnen på attributen bredvid och formerna på värdena, till exempel `AA-9999` för `AB-1234`, aldrig ett värde, och det den skriver bevisas på posterna som vilken annan regel som helst innan det föreslås eller skapas. Den tillfrågas en gång för varje plats: det den skrev, eller att den inte kunde skriva något, sparas med fyndet, så när problemet bearbetas igen bevisas det den skrev på nytt på de senaste posterna och inga AI-krediter går åt. Den tillfrågas igen när det den skulle få veta ändras: datatypen, var dessa data finns, namnen bredvid eller värdenas former. Ett anrop som misslyckas sparar ingenting, så platsen tillfrågas nästa gång.

En ändring som OneUptime AI gjorde på egen hand:

- **Finns på problemets tidslinje**, med reglerna den skapade, hur var och en bevisades, och **Ångra**, som tar bort dem. **Datasäkerhet → AI** har samma **Ångra**. En plats vars regel du ångrar begränsas aldrig på egen hand igen: OneUptime AI föreslår den i stället.
- **Skickas med e-post** till datalagrets ägare och tjänstens ägare.
- **Säger att en hemlighet ska roteras.** Att dölja en hemlighet stoppar bara nya kopior: Hemligheten fungerar fortfarande, och posterna som lagrades före regeln behåller den tills deras lagringstid löper ut. Tidslinjen och e-postmeddelandet säger var den sågs.

Nya fynd i en tjänst vars problem redan är öppet begränsas på samma sätt så snart skanningen varje timme hittar dem.

## Åtgärda det i koden

En scrub-regel döljer ny data vid inmatning, men koden skriver den fortfarande. **Åtgärda med AI** på ett telemetriproblem ber OneUptime AI om en pull request som får tjänsten att sluta skriva varje läcka som OneUptime fortfarande ser i dess telemetri: det här problemets och tjänstens andra, även de som begränsats vid inmatning. En dialog visar vad pull requesten kommer att göra innan något startar, och **Öppna pull request** ber om exakt det.

:::steps
### Hitta var varje läcka skrivs

Innan OneUptime AI börjar läser Datasäkerhet om posterna som varje läcka setts i, inne i OneUptime, och behåller bara var koden skrev dem:

- **Ett span eller ett AI-anrop**: filen, raden och funktionen som dess attribut `code.*` nämner, och spannets namn.
- **Ett undantag**: dess egna översta ramar, de i tjänstens kod.
- **En loggrad**: filen, raden och funktionen som dess attribut nämner, när den har dem, dess loggare och raden som mall, där varje värde ersatts av namnet på sin typ, till exempel `User <Email address> signed up`, och varje ord som inte är ett av de ord som kod skriver loggrader med, till exempel en persons namn eller ett användarnamn, av `<value>`, hur många av dess poster som än delar ordet: `Payment declined for Maria Gonzalez` blir `Payment declined for <value>`, och `Ticket assigned to jdoe`, läst från alla radens poster, blir `Ticket assigned to <value>`. En rad som skrivits på tyska, franska, spanska, portugisiska, italienska, nederländska eller japanska behåller också de ord på det språket som kod skriver loggrader med: `Zahlung für Maria Gonzalez abgelehnt` blir `Zahlung für <value> abgelehnt`, och `田中さんの注文が失敗しました`, där orden skrivs ihop, blir `<value>の注文が失敗しました`. En rad på ett annat språk behåller inget av sina ord, och OneUptime AI hittar var den skrivs utifrån resten: dess fil och rad, dess funktion eller dess loggare. Ett spans namn och ett mätvärdes namn läses på samma sätt.
- **Ett mätvärde**: mätvärdets namn.
- **Varje läcka**: dess attributnyckel, till exempel `user.email`, som koden oftast skriver som den är.

### Välj arkivet

Pull requesten går till det arkiv som innehåller filerna som posterna nämner, matchade som filerna i en stackspårning. En läcka vars poster inte nämner någon fil går dit där tjänstens andra läckor finns, annars till det arkiv som heter som tjänsten, eller till projektets enda. I ett arkiv med flera tjänster arbetar OneUptime AI i tjänstens mapp: den som filerna delar, annars den som tjänstens produktionsgranskningar använder. När inget avgör väljer du själv, bland de arkiv där du får be OneUptime AI arbeta.

### Öppna pull requesten

Dialogen säger hur koden kommer att ändras, listar varje läcka med var den skrivs och namnger arkivet, varför det är det, och filerna som OneUptime AI börjar från. **Öppna pull request** ber om exakt den planen: om en läcka har hittats eller åtgärdats sedan du öppnade den startar inget, och planen visas igen.
:::

Hur koden ändras beror på hur många ställen som skriver datan:

| Var datan skrivs | Vad pull requesten gör |
| --- | --- |
| På tre ställen eller färre | Ändrar koden på varje ställe: utelämnar värdet, eller maskerar eller hashar det innan det skickas |
| På fler än tre ställen | Lägger till ett redigeringssteg med ett test där tjänsten konfigurerar sin telemetri, i stället för att ändra varje ställe |
| Där dina scrub-regler redan döljer den vid inmatning | Lägger till redigeringssteget även för de nycklarna, så att koden gör det som inmatningen gör |

En pull request åtgärdar en tjänst i ett arkiv: en tjänst vars läckor skrivs i två arkiv får en i vart och ett. Medan den skrivs pekar **Åtgärda med AI** på vilket som helst av tjänstens problem på den, och ingen ny startas.

OneUptime AI får ställena, nycklarna, datatyperna och mallarna, aldrig ett värde ur din data, ett maskerat exempel eller en post, och kodagenten läser ingenting av din telemetri medan den arbetar. Pull requestens beskrivning listar läckorna och länkar till problemen den åtgärdar, och citerar aldrig en post.

Varje problem som pull requesten åtgärdar behåller den: kortet **Så åtgärdar du det** visar om den skrivs, är öppen, sammanfogad eller stängd, med länkar till pull requesten och uppgiften, och när den sammanfogats, vad produktionen visade. Problemets tidslinje visar när den öppnades. Problemet löses som **Åtgärdat i koden** så snart tjänstens nya version inte längre skriver datan (se [Vad som händer med ett problem](/docs/data-security/checks-and-issues#vad-som-händer-med-ett-problem)).

En hemlighet behöver mer än en kodändring: koden stoppar bara nya kopior, och hemligheten fungerar fortfarande. Pull requesten, problemets tidslinje och kortet **Så åtgärdar du det** säger att den ska roteras, och kortet listar var den setts.

Med **Arbeta med nya problem** påslaget föreslår OneUptime AI också på egen hand varje tjänsts åtgärd, den mest riskfyllda tjänsten först, under **Datasäkerhet → AI** och på tjänstens mest riskfyllda problem. Som standard väntar den på dig. En AI-regel i Datasäkerhet som sätter **Åtgärd** till **Automatiskt** för tjänstens mest riskfyllda problem öppnar pull requesten utan att fråga, i ett arkiv som något har avgjort. Arkivets **Max antal öppna pull requests med korrigeringar** begränsar båda: vid gränsen väntar en pull request som en regel skulle öppna på dig, och ingen ny pull request med korrigeringar öppnas förrän en har sammanfogats eller stängts.

### Frontenden i en RUM-applikation

**Åtgärda med AI** på ett problem i sessionsuppspelningar gör detsamma för en RUM-applikation: en pull request som får dess frontendkod att sluta skicka varje läcka som OneUptime fortfarande ser i dess webbläsarloggar, dess webbläsarspans och dess sessioners detaljer. Var varje läcka skrivs kommer från posterna den sågs i, lästa inuti OneUptime:

- **En webbläsarlogg eller ett webbläsarspan**: filen, raden och funktionen som dess JavaScript-stack löses upp till via de source maps som dina byggen har laddat upp (se [Source Maps](/docs/telemetry/source-maps)), annars dess `code.*`-attribut; loggens rad eller spannets namn som mall; och sidan den skrevs på, bara med sin sökväg, med varje ID och varje värde maskerat.
- **En sessions användardetaljer**: sessionsinspelarens `identify()`-anrop som gav dem, och sidan som sessionen började på.
- **En sessions taggar**: det `setTags()`- eller `addTag()`-anrop som gav dem, och sidan som sessionen började på.

Pull requesten går till den lagringsplats som innehåller de filerna, annars till den som innehåller flest av de filer som den senaste versionens source maps nämner, annars till den lagringsplats som heter som applikationens **App-identifierare**, eller till projektets enda; när inget avgör väljer du. Den ändrar webbläsarkoden på varje ställe, där en sessions användare identifieras med ett ogenomskinligt ID och aldrig med en e-postadress, och en tagg har ett ogenomskinligt värde eller utelämnas, eller lägger till ett redigeringssteg där applikationen konfigurerar sin webbläsartelemetri. En sessions inspelning läses aldrig, och kodagenten läser inget av din telemetri. Varje problem löses som **Åtgärdat i koden** så snart applikationens nya version inte längre skickar datan. OneUptime AI föreslår ännu inte en applikations åtgärd på egen hand: be om den med **Åtgärda med AI**.

## Kassera det här mätvärdet

Ingen regel tar bort data ur ett mätvärdes namn, så tills koden som namnger mätvärdet är rättad fortsätter data att komma in. **Kassera det här mätvärdet** på ett fynd i ett mätvärdes namn slutar lagra de mätvärden vars namn innehåller dem, på bekostnad av deras data, och sker därför bara när du ber om det:

- **En tjänsts mätvärden.** Den skapar en pipelineregel för mätvärden av typen **Kassera** för fyndets tjänst: varje ny datapunkt från ett mätvärde vars namn innehåller den datatypen kasseras innan den lagras. Dess filter är datatypens eget mönster, tillämpat på mätvärdets namn, så en typ som inget mönster kan hitta, som en persons namn, eller ett fynd som bara hittades bredvid de ord som betecknar dess typ, kan inte kasseras, och dialogen säger varför.
- **Sagt innan det görs.** Dialogen säger att de datapunkterna går förlorade för gott, hur många av tjänstens mätvärden som skrevs det senaste dygnet som har ett sådant namn, vad som läser dem och därför inte får några nya data, att det som redan är lagrat finns kvar tills lagringstiden löper ut, och hur det ångras. Inget kasseras förrän du har kryssat i att du förstår det.
- **Vad som läser dem, och vad som händer med det.** Dialogen nämner, var och en som en länk, varje monitor, varje instrumentpanel med de widgetar på den som läser de mätvärdena, varje mätvärdesbaserat SLO för tjänsten och varje inspelningsregel för mätvärden som läser dem. Monitorer kan inte längre larma på deras värden, widgetar visar inga nya data, SLO:er räknar inga nya händelser från dem, och inspelningsreglernas utdatamätvärden tar inte längre med dem. Under varje inspelningsregel nämner den också vad som läser regelns utdatamätvärde, och vad som i sin tur läser deras, upp till tre utdatamätvärden längre ner i kedjan. En widgets länk öppnar dess instrumentpanel vid den widgeten. Det du inte kan se räknas, men nämns aldrig vid namn.
- **I ditt namn, och loggat.** Regeln skapas med din egen behörighet att skapa pipelineregler för mätvärden: rollerna Projektägare och Projektadministratör kan skapa den, och det kan även ett team som får skapa pipelineregler för mätvärden. Granskningsloggarna registrerar vem som skapade den.
- **Ångras genom att ta bort regeln.** Regeln namnges efter det den kasserar, till exempel ”Data Security: drop metrics named with Email address”, och listas med dina andra pipelineregler för mätvärden under **Mätvärden → Inställningar → Pipelineregler**. Ta bort den eller stäng av den, så lagras de mätvärdena igen från och med då. Det som kasserades under tiden kommer inte tillbaka.

Fyndet markeras då **Kasserade** och räknas som rensat: inget mer av de data lagras.

## Vad som räknas som rensat

Ett fynd markeras som rensat bara när intaget skulle köra en aktiverad regel över det och regeln skulle hitta dess datatyp:

- **Rätt poster.** Loggregler täcker loggar, en RUM-applikations loggar och dess sessioners taggar. Spårregler täcker spans, undantag och AI-anrop: ett undantag är en kopia av sitt spans undantagshändelse, så de regler som rensar händelser rensar det.
- **Rätt del.** Regelns **Fält att rensa** omfattar den del av posten som fyndet finns i, eller så lämnar regeln dem som standard.
- **Rätt tjänst.** En regel för loggar eller spår för en tjänst täcker bara den tjänstens fynd. En regel utan tjänst täcker alla tjänsters.
- **Ett mönster som hittar typen.** En inbyggd **Mönstertyp** hittar sin egen datatyp: **E-postadress** hittar e-postadresser, **Kreditkortsnummer** kortnummer, **Personnummer (Social Security Number)** amerikanska socialförsäkringsnummer, **Telefonnummer** telefonnummer, **IP-adress** IP-adresser, **Postnummer** postnummer och **Koordinater** exakta positioner. En regel med **Telefonnummer**, **Personnummer (Social Security Number)**, **Postnummer** eller **Koordinater** läser ett värde under ett attributs nyckel så som Datasäkerhet läser fältet, så att den också täcker ett nationellt nummer, nio siffror, en amerikansk ZIP-kod eller en enskild koordinat som står ensamma under en nyckel som betecknar dem, till exempel `user.phone`, `customer.ssn`, `address.zip` eller `location.lat`. **Känsliga attributnycklar** täcker varje värde under en nyckel som ser känslig ut, oavsett vad värdet är.
- **En regel som är bevisad på fyndets poster.** En regel som OneUptime skapade och bevisade på posterna där ett fynd sågs täcker det fyndet, oavsett mönster, så länge den är regeln som bevisades: Ändra dess mönster, dess attribut, dess åtgärd, dess fält eller dess tjänst, så täcker den det inte längre.
- **En regel av typen Namngivna attribut** täcker ett fynd i ett attribut som den namnger, eller i ett som ligger under det.
- **Annars räknas dina egna anpassade mönster aldrig.** En **Anpassad regex** som du själv skrev täcker ett fynd bara när den är exakt det mönster som **Rensa** skapar för dess typ, och bara när det mönstret hittade varje värde i fyndet: ett fynd med värden som bara hittades bredvid de ord som betecknar dess typ, eller under en nyckel som betecknar den, till exempel nio siffror bredvid ITIN eller en `123` under `cvv`, eller av modellen för namn och adresser, innehåller värden som mönstret behåller. Ett fynd från innan OneUptime sparade hur ett fynd hittades räknas fram till nästa skanning som hittat på det sättet, där dess typ kan hittas så. En regel av typen **Anpassad regex** som **Rensa** skapade för ett postnummer eller en exakt position flyttas till mönstertypen **Postnummer** eller **Koordinater** när du uppgraderar, så att den även döljer ZIP-koderna och de enskilda koordinaterna bredvid sina ord eller under sina nycklar, och täcker sitt fynd. Ett fynd sparar bara maskerade prov, som inget mönster kan provas mot, så OneUptime kan inte bevisa att ditt mönster döljer dessa data, och ett fynd som felaktigt kallas rensat är en läcka som ingen tittar på.
- **Ett mätvärdes attribut.** En pipelineregel för mätvärden av typen **Maskera attribut** eller **Ta bort attribut** för attributets nyckel, för fyndets tjänst eller hela projektet, täcker fyndet när den inte har något filter, eller exakt det filter som **Rensa** skapar. Ett filter som du har skrivit själv räknas aldrig, av samma skäl. En regel som **Rensa** skapade för en IP-adress, en e-postadress, ett kortnummer, ett telefonnummer, ett amerikanskt Social Security-nummer, ett postnummer eller en exakt position innan dess filter var **Matchar mönstertyp** flyttas till det filtret när du uppgraderar, så att den även döljer IPv6-adresser, nummer skrivna med full bredd och nummer bredvid det ord som betecknar dem, och täcker sitt fynd.
- **Ett mätvärdes namn.** En pipelineregel för mätvärden av typen **Kassera** för fyndets tjänst eller hela projektet täcker fyndet när den har exakt det filter som **Kassera det här mätvärdet** skapar, eller inget filter alls, och då lagrar den inga av tjänstens mätvärden. En sådan regel utan filter täcker alla fynd i de mätvärdena.

En regel som är avstängd, eller som inte rensar något, räknas aldrig. Täckningen räknas ut på nytt efter varje skanning, så en regel som du lägger till eller tar bort för hand ändrar vad som markeras som rensat inom en timme.

## Nästa steg

:::cards
- [Kasseringsfilter och rensningsregler](/docs/telemetry/drop-filters-and-scrub-rules): Varje alternativ för rensningsregler, och de regler som du skriver själv.
- [Kontroller och problem i Datasäkerhet](/docs/data-security/checks-and-issues): De två telemetrikontrollerna och AI-kontrollerna.
- [Dataflöden, åtkomst och hemvist](/docs/data-security/flows-access-residency): AI-leverantörerna och värdarna som dina tjänster skickar data till.
:::
