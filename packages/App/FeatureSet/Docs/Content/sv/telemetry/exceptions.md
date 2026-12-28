# Undantag

Undantagsspårning samlar in felen som din kod kastar och grupperar varje förekomst av samma fel i ett undantag, med dess stack trace, dess utveckling och de förfrågningar där det inträffade. Gå igenom dem som en att göra-lista: rätta, lös eller arkivera bruset, och låt AI öppna en pull request för dem som den kan rätta.

:::cards
- [Var undantag kommer ifrån](#var-undantag-kommer-ifrån): Spans och loggar som dina tjänster redan skickar.
- [Gå igenom listan](#gå-igenom-listan): Det olösta först, bruset dolt.
- [Ett undantags sida](#ett-undantags-sida): Stack trace, förekomster och sammanhang.
- [Rätta det med AI](#rätta-det-med-ai): En pull request med rättelsen, eller ett regressionstest.
- [Hitta och åtgärda nya och ökande undantag med AI](#hitta-och-åtgärda-nya-och-ökande-undantag-med-ai): Pull requests för de undantag som OneUptime hittar.
:::

## Var undantag kommer ifrån

Du skickar inte undantag separat. OneUptime hittar dem i telemetrin som dina tjänster redan skickar:

- en undantagshändelse på ett span, vilket är vad OpenTelemetrys `recordException()` skriver;
- en logg med attributen `exception.type`, `exception.message` eller `exception.stacktrace`;
- en logg med allvarlighetsgraden Error eller Fatal vars meddelande innehåller en stack trace, när loggen inte skrevs inuti ett span (spannet rapporterar det redan).

Varje förekomst grupperas med de tidigare förekomsterna av samma fel i ett undantag:

```mermaid title="Så hamnar en förekomst i sitt undantag"
flowchart TB
    span["Undantagshändelse<br/>på ett span"] --> fp["Fingeravtryck: tjänst,<br/>typ, meddelande, stack"]
    log["Fellogg med<br/>en stack trace"] --> fp
    fp --> seen{"Sett tidigare?"}
    seen -->|"Nej"| new["Nytt undantag,<br/>olöst"]
    seen -->|"Ja"| count["Räknas igen; öppnas<br/>igen om det var löst"]
```

- **Ett undantag per tjänst och fel.** Fingeravtrycket bildas av tjänsten, undantagstypen, meddelandet och stack trace. Värden som ändras från anrop till anrop tas bort först: UUID:er och andra ID:n, tidsstämplar, IP- och e-postadresser, och tal med sju siffror eller fler. Därför är `Order id=1042 not found` och `Order id=2077 not found` ett och samma undantag. Ett nytt undantag grupperas i stället efter sin typ och funktionerna och filerna i din egen kod i sin stack trace: radnummer, biblioteksramar och meddelandet räknas inte, så varianter som kastas från samma kod är ett undantag. Utan stack trace grupperar meddelandet det, som ovan, och kortnummer skrivna i grupper, amerikanska Social Security-nummer och telefonnummer, även internationella, tas också bort, så `Invalid SSN 123-45-6789 on file` och `Invalid SSN 987-65-4321 on file` är ett undantag, och det är `call +44 20 7946 0958 failed` och `call +49 30 123456 failed` också. Undantag som registrerades före den här grupperingen behåller sin.
- **En ny förekomst öppnar ett löst undantag igen.** Om det händer igen efter att du har löst det höll inte rättelsen, och undantaget markeras som **Regression**. En förekomst från före lösningen som når OneUptime först senare öppnar det inte igen.
- **Ett arkiverat undantag förblir arkiverat.** Dess nya förekomster räknas fortfarande, men de skickar inte längre aviseringar.

> [!TIP]
> För att hålla ett förväntat fel utanför Undantagsspårning, till exempel ogiltiga indata som din tjänst avvisade, sätter du attributet `error.class` till `user-error` eller `expected-denial` på spannets undantagshändelse. OneUptime registrerar då inget undantag för det.

## Innan du börjar

- **Spans eller loggar som kommer in.** Instrumentera dina tjänster med [OpenTelemetry](/docs/telemetry/open-telemetry). Fliken **Installationsguide** visar koden för ditt språk.
- **En roll som får läsa telemetri.** Projektägare, Projektadministratör, Projektmedlem, Tittare, Telemetriadministratör, Telemetrimedlem eller Telemetritittare, eller en anpassad roll med behörigheten Read Exceptions. Att lösa och arkivera kräver Projektägare eller Projektadministratör, eller behörigheten Edit Exceptions.

## Gå igenom listan

:::steps
### Öppna undantagen

Gå till **Produkter → Observerbarhet → Undantag**. Märket på fliken **Undantag** räknar de olösta problemen, och listan öppnas på undantagen under **Olöst**.

### Välj en status

Växla mellan **Olöst**, **Löst**, **Arkiverad** och **Alla**. Diagrammet ovanför listan visar hur många förekomster som var **Ohanterad** och hur många som var **Hanterad** över tid. En rad markerad **Regression** kom tillbaka efter att den lösts, och en markerad **Ny** sågs första gången under de senaste 24 timmarna.

Varje rad visar också hur många användare undantaget drabbade under den valda perioden, och ett litet diagram över dess förekomster under perioden. En förekomst anger sin användare med attributet `user.id`, `enduser.id` eller `enduser.pseudo.id`, på undantagshändelsen, dess span eller loggpost eller dess resurs; förekomster som inte anger någon användare räknas inte. Ett användar-ID som en rensningsregel har dolt räknas aldrig som en användare. Ett hashat ID räknas ändå en gång, som en dold användare; förekomster vars ID har dolts helt eller delvis räknas som händelser med en dold användare, eftersom de inte går att skilja åt.

### Välj vad som räknas som ett problem

**Problem**, som är standard, döljer användarfel och förväntade nekanden, så att listan visar det som behöver rättas. **Användarfel** visar bara dem, och **Alla** visar alla undantag.

### Sök och filtrera

Skriv en fråga som `type:TypeError env:production`, se [Söksyntax](/docs/telemetry/search-syntax#undantag), eller klicka på ett värde i sidopanelen **Filter**: en tjänst, en värd eller en annan resurs, en **Undantagstyp**, en **Miljö** eller en **Error Class**. Klicka på minustecknet bredvid ett värde för att i stället utesluta de undantagen. **Tilldelade till mig** visar bara de undantag som är tilldelade dig, och sorteringsmenyn ordnar listan efter **Senast sedd**, **Först sedd** eller **Flest händelser**.

**Sparade vyer** behåller listan under ett namn, för alla i projektet: sökningen, filtren, tidsintervallet, statusen, vad som räknas som ett problem, **Tilldelade till mig**, sorteringen och sidstorleken. En vy med **Tilldelade till mig** visar var och en de undantag som är tilldelade dem, och **Rensa vy** återställer listan som den öppnas från början. Sidans adress namnger vyn du valde, så en länk du delar öppnar den. I övrigt fungerar sparade vyer som i [Loggutforskare](/docs/telemetry/logs-explorer#spara-en-vy).

### Öppna ett undantag

Klicka på en rad för att öppna undantagets sida.
:::

## Ett undantags sida

Varje sida för ett undantag öppnas under samma rubrik: dess typ och meddelande, dess status, om det hanterades, dess felklass och miljö, och dess uppgifter: hur många gånger det har inträffat, när det sågs första och senaste gången, dess tjänst och vem det är tilldelat. På alla sidor utom **Inställningar**, som har egna knappar, står **Lös** och **Arkivera** bredvid dem, och ⋯ bredvid de knapparna innehåller **Lös i nästa version** och **Skapa monitor**.

Sidans sidomeny samlar det du gör med ett undantag:

| Sida | Vad den visar |
| --- | --- |
| **Översikt** | **Var det hände**: raden i din kod som det kastades från. Dess utveckling över tid, och dess senaste förekomst: release, miljö, fingeravtryck, span, spår och användarsession. Högst upp OneUptime AI:s förklaring av vad som hände, när AI är på. |
| **Stack trace** | Stackens ramar. För webbläsarkod de ursprungliga filerna och raderna, när du har laddat upp [Source maps](/docs/telemetry/source-maps) för releasen. |
| **Förekomster** | Varje förekomst, med tidpunkt, meddelande och spåret där den inträffade. |
| **Kontext** | Den senaste förekomstens attribut, dess sessionsinspelning när en spelades in, och stegen som ledde fram till den. |
| **Loggar** | Loggarna som skrevs runt den senaste förekomsten. |
| **Åtgärda med AI** | En AI-uppgift som rättar undantaget med en pull request, och de andra uppgifterna hopfällda under den. |
| **Inställningar** | Lös eller arkivera undantaget. Sidan ligger under **Hantera**, som är hopfällt från början. |
| **Granskningsloggar** | Vem som löste, arkiverade, tilldelade eller slog ihop undantaget, och när. Sidan ligger också under **Hantera**. |

**Var det hände** visar den första ramen i din egen kod, den mest sannolika platsen där felet kastades: dess ursprungliga fil och rad när en source map har mappat den, koden runt den när source mapen innehöll koden, och upp till tre ramar i din kod som anropade den. Finns ingen ram i din egen kod visas den innersta ramen i stack trace. **Visa hela stack tracen** öppnar alla ramar på sidan **Stack trace**. När den senaste förekomsten inte registrerade några strukturerade ramar visar kortet de första raderna i stack trace som de är (de sista raderna i en Python-traceback, där felet står), och ett undantag utan stack trace har inget kort.

## Lös, öppna igen och arkivera

Knapparna högst upp på undantagets sida och ⋯ bredvid dem, dess sida **Inställningar** och menyn ⋯ på dess rad i listan ändrar dess status:

| Åtgärd | När du använder den | Vad som händer sedan |
| --- | --- | --- |
| **Lös** | Du har driftsatt rättelsen. | Det lämnar listan **Olöst**. En ny förekomst öppnar det igen. |
| **Lös i nästa version** | Rättelsen kommer i din nästa version. | Det lämnar listan **Olöst**. Förekomster från den version där det senast sågs öppnar det inte igen, men en från vilken annan version som helst gör det. |
| **Öppna igen** | Rättelsen fungerade inte. | Det är olöst igen. |
| **Arkivera** | Det är brus som du inte tänker rätta. | Det lämnar listan. Nya förekomster räknas men skickar inte längre aviseringar. |
| **Avarkivera** | Du vill höra om det igen. | Det är tillbaka i den lista där det hör hemma. |

**Lös i nästa version** finns i ⋯ högst upp på undantagets sida, i radens meny ⋯, under **Massåtgärder** och på **Inställningar**, så länge undantagets förekomster anger sin version: resursattributet `service.version`.

**Inställningar** visar vem som senast löste eller arkiverade undantaget, och när. Knapparna där heter **Markera som löst** eller **Markera som olöst**, och **Arkivera** eller **Avarkivera**.

Om du vill ändra flera på en gång markerar du deras rader i listan, eller rutan ovanför raderna för alla undantag på sidan, och använder samma åtgärder under **Massåtgärder**. När alla undantag på sidan är markerade erbjuder fältet ovanför raderna att markera alla undantag som matchar listans sökning och filter, på alla sidor, upp till 10 000 åt gången; en åtgärd frågar då innan den ändrar dem. Resultatet visar vilka undantag som ändrades, vilka som lämnades som de var och varför.

**Tilldela**, under **Ansvarig** i undantagets rubrik, ger det till en person eller ett team; klicka på namnet för att ge det till någon annan, och på × bredvid namnet för att ta bort tilldelningen. Varje rad visar vem den tillhör, dess meny ⋯ erbjuder **Tilldela mig**, och **Tilldela till…** under **Massåtgärder** tilldelar flera på en gång. Personen det tilldelas, eller varje medlem i teamet, får en avisering som raden **Undantag tilldelat mig** i deras [Aviseringsinställningar](/docs/notifications/notification-settings) säger; den som tilldelade det får ingen.

**Skapa monitor**, i ⋯ högst upp på undantagets sida, öppnar en ny [undantagsmonitor](/docs/monitor/exceptions-monitor) för det här undantagets typ i dess tjänst, så att du får ett larm när det händer igen. Den visas för dem som får skapa monitorer.

**Aktivitet** längst ned i undantagets **Översikt** visar vem som ändrade det och när, nyaste först: vem som löste, öppnade igen, arkiverade eller tilldelade det, slog ihop ett annat undantag med det eller delade upp ett, och när det kom tillbaka efter att det hade lösts. Varje ändring finns där, gjord på undantagets sida, i listan, under **Massåtgärder**, via API:et eller av OneUptime självt, och en ändring gjord med en API-nyckel bär nyckelns namn.

## Felklasser

Varje undantag har en felklass, som säger vems problem det är. OneUptime AI sätter den när den går igenom en insikt om undantaget, till exempel ett nytt undantag eller ett som ökar kraftigt: se [AI SRE](/docs/ai/ai-sre#insikter-proaktiv-upptäckt). Ett undantag som den inte har gått igenom förblir `unknown`.

| Klass | Vad den betyder | I **Problem** |
| --- | --- | --- |
| `code-fault` | Ett fel i koden. Den enda klass som AI rättar på egen hand. | Ja |
| `infrastructure` | En tidsgräns, en bruten anslutning eller uttömda resurser. | Ja |
| `unknown` | Inte klassificerat ännu. | Ja |
| `user-error` | Resultatet av ogiltiga indata från en användare. | Nej |
| `expected-denial` | En kontroll som gör sitt jobb, till exempel en nekad inloggning. | Nej |

Med **Arkivera förväntade undantag** påslaget, i inställningarna för AI-insikter, arkiveras undantag som genomgången bedömer vara förväntade nekanden åt dig.

## Förklara det med AI

Högst upp på ett undantags **Översikt** frågar **Förklara med OneUptime AI** OneUptime AI vad som gick fel. Den läser stack trace, spåret och loggarna för den senaste förekomsten och tjänstens driftsättningar runt tidpunkten då undantaget började, och svarar i kortet **Vad som hände**:

| Del | Vad den säger |
| --- | --- |
| **Vad som hände** | En mening eller två, hur säker OneUptime AI är och var felet ligger: koden, ett beroende, infrastrukturen, felaktig indata eller konfigurationen. |
| **Trolig rotorsak** | Orsaken och den ram, det span, den loggrad eller den driftsättning som visar den. |
| **Föreslagen rättelse** | Vad som ska ändras. |
| **Var du ska titta** | De ramar i stack trace som du ska öppna först. |
| **Nästa steg** | Högst tre steg för att bekräfta eller rätta det. |

Förklaringen sparas på undantaget, så nästa person som öppnar det läser den direkt, och **Förklara igen** ber om en ny. **Åtgärda med AI** öppnar undantagets sida **Åtgärda med AI**, och **Ställ en följdfråga** öppnar Ask AI om undantaget.

ID:n, e-post- och IP-adresser samt tokens tas bort från allt som skickas, och av ett spans attribut skickas bara några få, som dess route och statuskod. Förklaringen använder projektets LLM-leverantör och AI-krediter och erbjuds inte medan **Aktivera AI** är av. Alla som kan läsa undantaget kan be om en.

Under korten listar **Liknande undantag** upp till fem andra undantag som liknar det här: **Samma meddelande** när värdena tagits bort, **Samma plats i koden** i din kod, eller ett **Liknande meddelande** med de flesta av samma ord. En orsak kan hamna i flera undantag, så **Kontrollera med OneUptime AI** säger om vart och ett om det är **Troligen samma bugg**, **En relaterad bugg** eller **En annan bugg**, och varför. Kontrollen använder projektets AI-krediter och erbjuds inte medan **Aktivera AI** är avstängt. Svaret sparas till nästa förekomst.

Slå ihop ett som OneUptime AI kallar **Troligen samma bugg**, i samma tjänst, med det här undantaget med **Slå ihop** bredvid: dess förekomster, hittills och varje ny, räknas från och med då på det här undantaget och visas på dess sida, och det lämnar listan. **Ihopslagna med det här undantaget** nedanför listar det som slagits ihop, och **Dela upp** bredvid vart och ett, eller på ett ihopslaget undantags egen sida, ger det tillbaka sin egen plats i listan, med dess förekomster sedan dess. Att slå ihop och dela upp kräver behörighet att redigera undantag. Vem som slog ihop ett undantag, och vem som delade upp det igen, står på dess sida **Granskningsloggar**; undantaget det slogs ihop med får ingen post, eftersom inget som någon har ställt in på det har ändrats.

## Rätta det med AI

Sidan **Åtgärda med AI** inleds med en uppgift, som startas med **Åtgärda med AI**. Den körs som en AI-uppgift som öppnar en pull request i ditt kodförråd, och vad pull requesten gör beror på undantagets [felklass](#felklasser):

| Felklass | Vad pull requesten gör |
| --- | --- |
| `user-error` eller `expected-denial` | Hanterar felet bättre, utan att ändra vad koden gör: kontrollerar indata tidigare med ett tydligt meddelande, håller användardata utanför meddelandet och markerar felet som hanterat. |
| Någon annan, eller inte klassificerat ännu | Hittar grundorsaken i din kod och rättar den. |

Tre steg under den beskriver hur det går till: den läser stack trace och hittar koden som kastade felet, ändrar den koden i ditt förråd på en egen gren och öppnar en pull request som du granskar. Inget ändras förrän du slår ihop den. När den har körts heter knappen **Åtgärda igen**, eller **Försök igen** när försöket misslyckades eller inte hittade någon rättelse.

**Andra AI-uppgifter**, hopfällt under den, öppnar de andra pull requesterna med **Starta**:

| Uppgift | Vad pull requesten gör |
| --- | --- |
| **Åtgärda koden** | Rättar grundorsaken. Den listas när **Åtgärda med AI** hanterar ett förväntat fel. |
| **Hantera felet bättre** | Hanterar ett förväntat fel bättre, som ovan. Den listas när **Åtgärda med AI** rättar koden. |
| **Skriv ett regressionstest** | Lägger till ett test som återskapar undantaget och misslyckas tills buggen är rättad. Den rättar inte buggen. |

AI behöver tre saker först: en LLM-leverantör, ett anslutet förråd (på GitHub, GitLab, Forgejo eller Gitea, eller valfri Git-server), och en AI-agent online som kör uppgiften. Sidan kontrollerar var och en och länkar till det som saknas. Uppgifterna pausas medan undantaget är löst eller arkiverat. Se [Kod](/docs/ai/ai-agent). Att starta en uppgift kräver behörighet att redigera förrådet den arbetar i: Den som bara får läsa undantaget ser dess uppgifter men kan inte starta någon.

## Hitta och åtgärda nya och ökande undantag med AI

Var 15:e minut går OneUptime igenom dina undantag efter nya, efter dem som plötsligt inträffar mycket oftare och efter tjänster vars undantag saknar stack trace, och registrerar det den hittar som AI-insikter, med bevisen. Sedan undersöker OneUptime AI varje fynd som håller i sig och öppnar en pull request för vart och ett den kan åtgärda när åtgärdande är påslaget. Inget slås någonsin ihop: ditt team granskar varje pull request.

| Fynd | När OneUptime registrerar det | Pull requesten |
| --- | --- | --- |
| **Nytt undantag** | Ett undantag som sågs första gången under de senaste 48 timmarna, som har inträffat 3 gånger eller fler och fortfarande inträffar. Under en tjänsts första 24 timmar, när ingen ännu kan säga vilka av dess fel som är nya, krävs 50 eller fler. Ett undantag som kommer tillbaka efter att OneUptime har stängt dess fynd får ett nytt. | Rättar undantaget, eller hanterar det bättre. |
| **Topp i undantag** | Ett undantag som sågs första gången för mer än 48 timmar sedan och som har inträffat 10 gånger eller fler under den senaste timmen, med 5 gånger eller mer sin timtakt under de 24 timmarna innan. | Rättar undantaget, eller hanterar det bättre. |
| **Saknad stack trace** | De undantag som en tjänst registrerade under det senaste dygnet saknar stack trace och har tillsammans inträffat 20 gånger eller fler. | Får tjänsten att registrera en stack trace med varje undantag. |

Pull requesten för ett nytt eller ökande undantag är undantagets egen AI-uppgift, den som undantagets sida **Åtgärda med AI** startar, och den väntar tills OneUptime AI har undersökt fyndet. Hittar den den skyldiga koden (`code-fault`), rättar pull requesten den, som **Åtgärda koden** gör. Hittar den ett förväntat fel (`user-error` eller `expected-denial`), hanterar pull requesten felet bättre, som **Hantera felet bättre** gör. Varje annan slutsats öppnar ingen pull request av sig själv. Med **Arkivera förväntade undantag** påslaget arkiveras ett förväntat nekande i stället och får ingen pull request.

OneUptime AI öppnar bara själv en för ett undantag som kastats i din egen kod: ett undantag vars stack trace har en ram från din kod, och inte bara ramar från bibliotek eller körmiljön. En pull request som någon stängde utan att slå ihop den pausar de automatiska för det undantaget. Vem som helst kan ändå be om vilken som helst av dem med **Åtgärda med AI** på fyndet.

### Slå på det

**Undantag → AI → Inställningar** har två reglage: **Hitta nya och ökande undantag**, på som standard för varje projekt (skrivskyddat; ändrar ingen kod), och **Åtgärda nya och ökande undantag med pull requests**, av tills du slår på det. Så länge **Hitta nya och ökande undantag** är av hör nya och ökande undantag som förut till AI-insikter: se [AI SRE](/docs/ai/ai-sre#insikter-proaktiv-upptäckt). När **Aktivera AI** är av hittas de fortfarande, men OneUptime AI gör ingenting med dem. För att öppna pull requests behöver OneUptime AI ett repository anslutet i [Kod](/docs/ai/ai-agent): sidan säger först vad som saknas. Koden i varje repository ändras på den Runner som repositoryt väljer i Kod.

OneUptime AI öppnar själv högst 5 pull requests per dag (UTC), för all telemetri den åtgärdar tillsammans, en för varje fynd, och aldrig fler än ett repositorys gräns för öppna AI-pull requests.

### AI-regler

Utan regler undersöker OneUptime AI varje undantag den hittar och öppnar en pull request för vart och ett den kan åtgärda medan åtgärdande är påslaget. **AI-regler** under **Fler inställningar** begränsar det, i tre steg:

| Steg | Vad det avgör |
| --- | --- |
| **Matcha** | Vilka tjänster: de valda, de med vissa etiketter eller de vars namn matchar ett mönster. |
| **Utreda** | **Direkt**, eller **Bara om fortfarande hittad efter en väntetid**: ett undantag som försvinner under väntetiden undersöks inte. |
| **Åtgärd** | **Åtgärda inte**, **Fråga innan något åtgärdas** eller **Åtgärda utan att fråga**. Att fråga först lämnar pull requesten till en person: fyndet erbjuder **Åtgärda med AI**. |

Under **Fler fält** väljer en regel de kodrepositorier, MCP-servrar och den LLM-leverantör som OneUptime AI får använda för den. Är inget valt får den använda alla, och projektets standard-LLM-leverantör. Regelns **AI-kontext** är [anteckningar om det den matchar](/docs/ai/ai-context#en-ai-regels-egna-anteckningar), som OneUptime AI läser efter projektets.

### Se vad den gjorde

- **Undantag → AI → Insikter** visar vad OneUptime hittade, varje fynd med sina bevis, ramarna från din kod i dess stack trace inräknade. **View Exception Group** öppnar undantaget, och för en tjänsts saknade stack traces öppnar **Öppna i Undantag** dess olösta undantag från det senaste dygnet.
- **Undantag → AI → Aktivitet** visar varje utredning och varje pull request, nyast först, med hur var och en står och vad varje utredning hittade. En pull request visar hur dess uppgift i Code står nu: en åtgärd som begärdes igen med Försök igen efter att den misslyckades visas inte längre som misslyckad och anger den pull request den öppnade.
- Pull requesten säger varför den öppnades, med en länk till dess fynd. Den för ett nytt eller ökande undantag länkar också till undantaget och visas på undantagets sida **Åtgärda med AI**. I Kod nämner dess uppgift undantaget den rättar, eller fyndet den kom från.

## Insikter i undantag

Fliken **Insikter** räknar dina undantag under **Olöst**, **Löst** och **Arkiverad** och din lösningsgrad, och visar de vanligaste undantagen, tjänsterna de påverkar och de som setts senast.

**Vad är nytt** högst upp på fliken ber OneUptime AI med **Sammanfatta med OneUptime AI** att sammanfatta de undantag som först sågs de senaste 24 timmarna och de som kom tillbaka efter att de lösts: några meningar om alla, sedan vart och ett på en rad, det mest brådskande först, med en länk till undantaget. Sammanfattningen skrivs när du ber om den och sparas till nästa förekomst, så att fråga igen kostar inget; den använder projektets AI-krediter och erbjuds inte medan **Aktivera AI** är avstängt.

## Felsökning

:::details Ett undantag som jag just kastade finns inte i listan
Kontrollera vyn först: **Problem** döljer användarfel och förväntade nekanden, så välj **Alla**. Vidga sedan tidsintervallet, och kontrollera att undantaget registrerades på ett span, eller i en logg med en stack trace.
:::

:::details Ett fel visas som flera undantag
Fingeravtrycket omfattar meddelandet och stack trace. När de skiljer sig åt, till exempel när ett meddelande innehåller ett kort tal eller ett namn som ändras vid varje anrop, blir varje variant ett eget undantag. Nya undantag grupperas i stället efter funktionerna i din egen kod, eller efter ett meddelande utan dess kort-, Social Security- och telefonnummer, så detta gäller mest undantag som registrerades före; slå ihop två som är samma fel från **Liknande undantag**. En scrub-regel delar inte ett undantag: det grupperas efter vad det sa innan reglerna kördes. Ett undantag från loggar som en regel delade i två i en tidigare version av OneUptime förblir delat. Så snart en ny förekomst kommer är båda märkta **Uppdelat** i listan över undantag, och sidan för vart och ett nämner det andra: där gör **Slå ihop undantag** dem till ett igen, utan OneUptime AI. Det äldsta av de två behålls, och **Dela upp** ångrar det.

Slå på **Uppdelade av en scrub-regel** bredvid **Tilldelade till mig** för att bara visa de paren: varje par står då en gång i listan, genom undantaget som regeln delade upp, och diagrammet och siffrorna i sidopanelen räknar bara de undantagen. Knappen visas så länge projektet har ett par att slå ihop, med antalet av dem som listan rymmer i sin status, sitt tidsintervall och sina filter, och sparade vyer och länkar behåller den.

När OneUptime inte kan läsa vilket undantag en förekomst hör till försöker det igen och räknar förekomsten så snart det kan: det skapar aldrig ett andra undantag för ett fel det redan har. Ett undantag som en tidigare version av OneUptime skapade två gånger på det sättet, där det andra larmade som ett nytt undantag, slås ihop med det första igen vid sin nästa förekomst, eller efter en uppgradering när dess fel aldrig inträffar igen: det äldsta behålls, inget larmar, och **Dela upp** ångrar det. Ett par som OneUptime inte kan bevisa är ett och samma fel, till exempel ett vars text en scrub-regel har ändrat, förblir två: slå ihop dem från **Liknande undantag**.
:::

:::details Ett undantags fingeravtryck ändrades
När en scrub-regel döljer en del av det som ett undantags fingeravtryck skapades av, till exempel ett kortnummer i dess meddelande, skulle alla som läser undantaget kunna hasha gissningar om det dolda värdet och jämföra dem med fingeravtrycket. Därför flyttar OneUptime undantaget vid nästa förekomst som regeln ändrar till ett fingeravtryck med en nyckel som hör till ditt projekt. Det förblir samma undantag, med sin status, tilldelning, historik och sina räknare. Förekomsterna som registrerades före behåller det gamla fingeravtrycket tills deras lagringstid går ut, och undantagets sida visar dem fortfarande; sedan tas det gamla fingeravtrycket bort. Ett värde som OneUptime tar bort innan fingeravtrycket skapas, till exempel en e-postadress, ändrar ingenting. Ett undantag från ett Java-program som en tidigare version av OneUptime grupperade efter en klass som JVM:en skapar medan programmet körs, till exempel `$Proxy45`, flyttas på samma sätt vid sin nästa förekomst: sådana namn är nya efter varje omstart, så de räknas inte längre.
:::

:::details Ett löst undantag kommer tillbaka hela tiden
En ny förekomst öppnar ett löst undantag igen med avsikt: felet inträffar fortfarande. Kontrollera att rättelsen nådde den release som rapporterar det, eller arkivera undantaget om du inte längre vill höra om det. Om gamla poddar från versionen fortsätter att rapportera det under en utrullning använder du **Lös i nästa version** i stället.
:::

## Nästa steg

:::cards
- [Undantagsövervakning](/docs/monitor/exceptions-monitor): Få ett larm när undantagen ökar kraftigt.
- [Source maps](/docs/telemetry/source-maps): Läsbara stack traces för webbläsarkod.
- [Kod](/docs/ai/ai-agent): Hur AI rättar kod och öppnar pull requests.
- [Spårutforskare](/docs/telemetry/traces-explorer): Se förfrågan där ett undantag inträffade.
:::
