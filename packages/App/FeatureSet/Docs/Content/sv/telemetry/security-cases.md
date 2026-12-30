# Säkerhetsärenden och playbooks (SOAR)

Säkerhetshändelser gör det som dina detektionsregler, hotunderrättelser och anslutna säkerhetsprodukter hittar till ärenden: ett ärende för varje sak som är värd att titta närmare på, med alla detektioner om samma användare, värd eller adress samlade i det. Analytiker arbetar med ärendena i en kö, och playbooks reagerar på dem, av sig själva eller med ett klick.

:::cards
- [Var ärenden kommer ifrån](#var-ärenden-kommer-ifrån): Detektionsregler, hotunderrättelser, anslutna produkter, entitetsrisk och personer.
- [Arbeta med ett ärende](#arbeta-med-ett-ärende): Tilldela det, utred dess entiteter och stäng det med en bedömning.
- [Ärendeprioriteter och ärendestatusar](#ärendeprioriteter-och-ärendestatusar): Byt namn, färg och ordning på dem, och lägg till egna.
- [Svarsmål](#svarsmål): Hur snabbt ett ärende med varje prioritet måste tas om hand och begränsas.
- [Aviseringar](#aviseringar): Vem som får veta om ett nytt ärende, en tilldelning, ett svarsmål, en uppgift och ett steg som väntar på godkännande.
- [Playbooks](#playbooks): Steg som körs på ett ärende, med godkännande där det spelar roll.
- [Översikten](#översikten): Vad som behöver någon just nu, och hur snabbt ärenden hanteras.
:::

## Så fungerar det

```mermaid title="Från en detektion till ett stängt ärende"
flowchart TB
    subgraph sources["Detektioner"]
        direction LR
        rules["Detektions-<br/>regler"] ~~~ intel["Hotunder-<br/>rättelser"] ~~~ products["Anslutna<br/>produkter"]
    end
    sources --> group{"Ett öppet ärende om<br/>samma entitet?"}
    group -->|"Ja"| join["Detektionen<br/>läggs till i det"]
    group -->|"Nej"| open["Ett nytt ärende öppnas"]
    join --> playbooks["Playbooks körs"]
    open --> playbooks
    playbooks --> work["En analytiker<br/>arbetar med ärendet"]
    work --> close["Stängs med en bedömning"]
```

Öppna **Produkter → Säkerhetshändelser → Säkerhetsärenden → Öppna ärenden** för kön. **Tilldelade mig**, **Ej tilldelad**, **Stängda ärenden** och **Alla ärenden** är egna sidor bredvid, och var och en listar de ärenden som namnet säger.

## Innan du börjar

Ärenden och playbooks följer de tre Security-rollerna. Projektägare och Projektadministratör kan göra allt.

| Roll | Vad den kan göra |
| --- | --- |
| Säkerhetsadministratör | Allt, inklusive att ta bort ärenden, ta bort bevis och konfigurera playbooks |
| Säkerhetsmedlem | Öppna, tilldela, ändra och stänga ärenden, skriva anteckningar, arbeta med uppgifter, lägga till bevis, köra playbooks samt godkänna eller avvisa deras steg |
| Säkerhetstittare | Läsa ärenden, detektioner, anteckningar, uppgifter, bevis, playbooks och deras körningar |

Var och en av dessa behörigheter kan också ges för sig, från att skapa ett ärende till att godkänna en playbooks steg; se [Behörighetsreferens](/docs/permissions/reference).

## Var ärenden kommer ifrån

| Källa | Öppnar ett ärende när | Stängs av med |
| --- | --- | --- |
| Detektionsregler | En regel träffar | **Öppna ett ärende vid matchning**, i regelns steg **Vid träff** |
| Hotunderrättelser | En händelse nämner en känd indikator | **Öppna ett ärende vid matchning**, i flödets steg **Vid träff** |
| Anslutna produkter | Ett larm från produkten själv importeras på eller över anslutningens tröskel | **Öppna ärenden från** satt till **Aldrig**, i anslutningens steg **Hämtning** |
| Säkerhetsprodukter i dina loggar | Ett hot som en brandvägg, ett IDS eller en endpointprodukt skriver i dina loggar ligger på eller över tröskeln för Dina loggar | **Öppna ärenden från** satt till **Aldrig**, på **Dina loggar** |
| Entitetsrisk | En användares, värds eller adress risk når projektets tröskel | **Riskärenden** under **Inställningar → Riskbedömning** |
| Personer | Någon öppnar ett från **Säkerhetsärenden**, eller med **Öppna ärende** i en händelses panel | Går inte |

Alla källor öppnar ärenden som standard, utom entitetsrisk i projekt som skapades innan den fanns: slå först på **Riskärenden** där ([Entitetsrisk](/docs/telemetry/security-entity-risk)). En anslutning öppnar ärenden för **Hög och högre** om du inte väljer en annan nivå; larmen under den nivån importeras ändå som händelser. **Dina loggar** gör detsamma för hoten i dina loggar.

När fler hot kommer på en gång än som kan öppna ärenden direkt öppnar de allvarligaste sina först, och de andra väntar. OneUptime går igenom dem minut för minut, och **Anslutningar** visar hur många som fortfarande väntar och sedan när, under en produkts **Hälsa** eller på **Dina loggar**. Högst 10 000 väntar för en anslutning eller för **Dina loggar**: de minst allvarliga därutöver öppnar inget ärende och sparas bara som händelser. Av de larm som en produkt redan hade när du anslöt den öppnar bara de 200 allvarligaste ärenden. För en aktiverad anslutning öppnar **Importera det här tidsintervallet** ärenden för de larm som ingen avsökning har läst ännu; äldre sparas bara som händelser.

### Så grupperas detektioner

En detektion handlar om en entitet: värdet som dess regel grupperar efter, till exempel IP-adressen för en brute force-regel, eller indikatorn som en träff i hotunderrättelserna nämner. En detektion utan entitet står för sig själv.

- När ett öppet ärende redan handlar om den entiteten läggs detektionen till i det. Ärendets entiteter och ATT&CK-mappning växer, och dess prioritet höjs till detektionens, aldrig nedåt.
- När inget öppet ärende gör det öppnas ett nytt ärende, uppkallat efter detektionen, med detektionens prioritet.
- En detektion som löser ut igen räknas upp på sin rad i stället för att lägga till en ny.

Ett ärendes prioritet kommer från detektionens allvarlighetsgrad, som projektets inbyggda prioritet för den nivån, vad du än har döpt den till:

| Allvarlighetsgrad | Prioritet |
| --- | --- |
| Critical eller Fatal | Critical |
| High | High |
| Medium, Unknown eller Other | Medium |
| Low | Low |
| Informational | Informational |

## Arbeta med ett ärende

Ärendena i ett nytt projekt går igenom fyra statusar, som du kan byta namn på och lägga till fler av (se [Ärendeprioriteter och ärendestatusar](#ärendeprioriteter-och-ärendestatusar)). Ett ärende kan hoppa över en, till exempel när ett falsklarm stängs direkt från New, och det kan öppnas igen.

| Status | Betyder |
| --- | --- |
| New | Ingen har tittat på det ännu |
| Investigating | Någon håller på att reda ut vad som hände |
| Contained | Hotet kan inte längre göra skada; saneringen återstår |
| Closed | Klart, med en bedömning av vad det var |

Ett ärende har en egen sidomeny, som en incident har, och varje del av ärendet är en egen sida:

| Avsnitt i sidomenyn | Sidor |
| --- | --- |
| **Översikt** | **Översikt**, **Tidslinje** |
| **Utredning** | **Förlopp**, **Detektioner**, **Entiteter**, **Kopplade signaler**, **Bevis**, **Uppgifter**, **Playbooks** |
| **Anteckningar** | **Privata anteckningar** |
| **Avancerad** | **Anpassade fält**, **Granskningsloggar**, **Ta bort ärende**, hopfällda tills du klickar på **Avancerad** |

Varje sida behåller ärendets sidhuvud överst: nummer, prioritet, status och titel, **Tilldela mig**, **Kör playbook**, **Deklarera incident** och **Stäng ärende**, och i menyn ⋯ bredvid dem **Ange prioritet**, **Tilldela någon annan**, **Ändra status**, **Redigera ärende** och **Ta bort ärende**. Så kan ärendet hanteras från vilken av dess sidor som helst, och en länk till ärendet öppnar fortfarande dess **Översikt**. När ärendets prioritet har svarsmål visar huvudet också när nästa förfaller ([Svarsmål](#svarsmål)).

- **Översikt**: ärendets beskrivning, etiketter och statussteg, vem som har det och vad som öppnade det, och dess siffror: hur många detektioner det har, hur länge det har varit öppet, och hur lång tid det tog att kvittera och begränsa det. Under **Tid till bekräftelse** och **Tid till begränsning** står hur ärendet ligger till mot sina svarsmål.
- **Varför ärendet öppnades**, på **Översikt**: detektionen som öppnade ärendet och hur dess regel löser ut (dess tröskel, vad den grupperar efter och fönstret den räknar i), hur många händelser den matchade, från vad och mellan vilka tidpunkter, vad regeln letar efter och hur långt förfrågningarna kom. Under **Träffar** står själva händelserna, de äldsta först: var och en med det som regeln letar efter framhävt, hur långt dess förfrågan kom, loggraden eller produkten den kom från, och dess **Spår**, **Loggar** och **Undantag** ett klick bort; loggraden den kom från öppnas i loggutforskaren vid just den raden. Klicka på en händelse för att se den i sin helhet, med loggraden den lästes från. **Spara i det här ärendet**, på dess rad eller i dess panel, sparar händelsen på ärendets sida **Bevis** och anger vilken detektion som matchade den; en händelse som ärendet redan sparar visar det och öppnas där. En detektion sparar upp till 25 av händelserna den matchade när den löser ut, och listar dem även när de har passerat sin lagringstid; din roll ser dem som kommer från källor den kan läsa. En regel som löser ut för många grupper samtidigt, även en korrelationsregel, sparar händelser för var och en av dem: högst 1 000 totalt, så var och en sparar minst 10, och upp till 25 när den löser ut igen. För en detektion från tiden innan den sparade dem är en regels träffar händelserna som uppfyller dess eget villkor, för detektionens grupp, i de fönster där den löste ut; en träff i hotunderrättelserna listar händelserna som innehåller dess indikator, och ett larm från en ansluten produkt visar den händelse det skickades som. **Titta vidare** öppnar allt om adressen eller användaren som detektionen handlar om, händelserna och loggraderna som nämner den, loggarna från tjänsterna som dess loggrader kom från och spåren för dess förfrågningar, var och en i detektionens tidsfönster, samt ärendets **Förlopp** och **Kopplade signaler**. Ärendets övriga detektioner ligger hopfällda under **Även på ärendet**.
- **Var det ett dataintrång?** och **Meddelanden om dataintrång**, på **Översikt** för ett ärende om ett datalager: hur länge datalagret var öppet, vem som kunde läsa det, vems data det var, hemligheterna att byta ut och de lagar om dataintrång som kan gälla, med de meddelanden som OneUptime AI har skrivit utkast till, för en person att redigera och kopiera. Se [Var det ett dataintrång?](#var-det-ett-dataintrång).
- **Responsplan**, på **Översikt**: vad som ska göras med ärendet nu, det mest brådskande först, under **Bekräfta att det är verkligt**, **Begränsa det**, **Åtgärda det som gjorde det möjligt** och **Stäng ärendet**. Varje steg gäller just det här ärendet: dess adresser, användare och värdar, hur långt dess förfrågningar kom, vad dess regel säger att den också kan lösa ut vid, ATT&CK-taktikerna och -teknikerna som dess detektioner mappas till, och de playbooks som projektet har. De egna steg som en detektionsregel har, skrivna under **Responssteg** i dess formulär, kommer först i den del av planen som de hör till, och regelbibliotekets regler har egna steg med sig. Ett steg som OneUptime kan utföra har en egen knapp: **Tilldela mig**, **Lägg till undantag** med regeln och adressen ifyllda, **Kör playbook** för den playbook som stänger av kontot eller begränsar värden, eller den som OneUptime AI föreslår, **Deklarera incident**, **Markera som begränsat** och **Stäng ärende**. Steget för en offentlig adress blockerar den med ett klick, **Blockera i 24 timmar**, så snart ett mål tillämpar din blocklista (se [Blockera en adress från ett ärende](#blockera-en-adress-från-ett-ärende)). Ett steg som OneUptime inte kan utföra, till exempel att blockera en domän i ditt DNS-filter, är märkt **Utanför OneUptime**, och värdet kopieras till urklipp med ett klick. Där en anslutning blockerar på varje maskin (se [Blocklista](#blocklista)) är det också ett klick att blockera ärendets domän, fil eller command-and-control-server: **Blockera i 7 dagar**, eller **Blockera fil** i 30 dagar, sätter det på blocklistan, och steget är klart så snart Microsoft Defender eller CrowdStrike Falcon tillämpar blockeringen. Bocka av ett steg när det är klart: det sparas som en klar uppgift bland ärendets **Uppgifter**, med vem som gjorde den och när. Steg som ärendet självt avgör bockar av sig själva: ärendet är tilldelat, en incident har deklarerats, en playbook har körts, ärendet är begränsat eller stängt. När alla steg som begränsar hotet är klara erbjuder planen **Markera som begränsat**, som registrerar ärendets tid till begränsning. När OneUptime AI har bedömt ärendet inleds planen med dess bedömning, och de steg den föreslår ligger hopfällda under planens egna. OneUptime kontrollerar själv de flesta steg och visar vid varje steg vad det hittade: se [Så kontrollerar OneUptime ett steg](#så-kontrollerar-oneuptime-ett-steg).
- **OneUptime AI**, på **Översikt**: vad OneUptime AI fick ut av ärendet, den prioritet och playbook som den föreslår, och bevisen bakom. Se [OneUptime AI i säkerhet](/docs/telemetry/security-ai).
- **Påverkan**, på **Översikt**: vad ärendet sätter på spel: om OneUptime har sett dess poster nås från internet, vem som äger dem, vad som senast ändrades på dem, och data i riskzonen – de datalager med känsliga data som ärendet nämner eller som dess användare och roller kan nå (se [Integrationer för Datasäkerhet](/docs/data-security/integrations#security-operations)). Fäll ut den för att se vad varje post anropar och vad som anropar den, de monitorer och statussidor som bevakar den, och de maskiner som ärendets adresser pratade med.
- **MITRE ATT&CK**, på **Översikt**: taktikerna och teknikerna som dess detektioner mappas till, var och en länkad till sin sida på attack.mitre.org.
- **Tidslinje**: allt som hände med ärendet, med vem som gjorde det.
- **Förlopp**: vad som hände, i ordning, i hela OneUptime: varje detektion och säkerhetshändelserna bakom den, hur långt deras förfrågningar kom, de undantag de kastade, ändringarna på de poster som ärendet nämner, de incidenter och larm som uppstod på dem, och vad teamet gjorde. En skanners många försök är en rad, och varje rad öppnar det den nämner, till exempel förfrågans trace eller undantaget.
- **Detektioner**: det som löste ut och öppnade ärendet eller lades till i det, hur ofta, och den senaste händelsen som träffade.
- **Entiteter**: användarna, värdarna och adresserna som ärendet handlar om, med deras aktivitet i alla dina säkerhetshändelser under de senaste 7 dagarna. Var och en öppnas i **Korrelera**.
- **Kopplade signaler**: de värdar, kluster, tjänster och medlemmar som ärendet nämner, som OneUptime känner dem, och vad som hände på var och en kring dess detekteringar: deras loggar, spår och mätvärden, vad som är öppet på dem och vad som ändrades. Se [Kopplade signaler](/docs/telemetry/security-connected-signals).
- **Bevis**: filerna, länkarna och säkerhetshändelserna som sparas i ärendet, var och en med vem som lade till den och när. Med **Lägg till fil** laddar du upp en fil på upp till 10 MB, och SHA-256 för det som laddades upp sparas, så att den som laddar ner den senare kan kontrollera att det är det som sparades; med **Lägg till länk** pekar du på bevis som sparas någon annanstans. Bara en Säkerhetsadministratör kan ta bort bevis, och ärendets **Tidslinje** visar vad som lades till och togs bort. En säkerhetshändelse sparas här som den var, med **Lägg till i ärende** under **Händelser** eller på en [hunts](/docs/telemetry/security-events#hunts) sida, eller med **Spara i det här ärendet** på en händelse som en detektion matchade, och **Visa händelse** öppnar den. En playbooks steg **Preserve the evidence** sparar också här händelserna bakom ärendets detektioner.
- **Uppgifter**: vad som måste göras i ärendet, vem som gör det och om det är gjort. Lägg till en uppgift som en rad, ge den till någon och bocka av den när den är klar. Den som får uppgiften får veta det, om inte personen tog den själv, och menyn visar bredvid **Uppgifter** hur många uppgifter som är öppna. En playbooks steg **Lägg till uppgifter** lägger också till uppgifter och hoppar över dem som ärendet redan har.
- **Playbooks**: vad varje playbook gjorde i ärendet, steg för steg, och stegen som väntar på godkännande. Medan körningar väntar visar menyn hur många bredvid **Playbooks**.
- **Privata anteckningar**: vad teamet skrev om ärendet. Redigerarens meny **Mallar** lägger in en av projektets anteckningsmallar i en anteckning.
- **Anpassade fält**: projektets egna fält, ifyllda för det här ärendet, och **Redigera fält** för att ändra dem. Så snart projektet har ett fält visar **Översikt** dem också, i sitt sista kort. Se [Anpassade fält, anteckningsmallar och numrering](#anpassade-fält-anteckningsmallar-och-numrering).
- **Granskningsloggar**: varje ändring av ärendet, och vem som gjorde den. Se [Granskningsloggar](/docs/configuration/audit-logs).
- **Ta bort ärende**: tar bort ärendet för gott, med dess detektioner, anteckningar, tidslinje och playbook-körningar. För att behålla det som dokumentation, stäng det i stället med en bedömning.

### Så kontrollerar OneUptime ett steg

En bock säger att någon har utfört ett steg. OneUptime kontrollerar också själv stegen i ett ärendes **Responsplan** mot det som faktiskt hände: varje minut medan ärendet är öppet, och direkt när ett steg bockas av, en uppgift ändras eller en playbook begränsar något. Vid varje steg det har kontrollerat visar planen vad det hittade:

| Vid steget | Betyder |
| --- | --- |
| **Kontrollerad av OneUptime** | OneUptime såg steget utfört, och det håller. Ingen behöver bocka av det |
| **Ser utfört ut** | Det OneUptime ser stämmer med ett utfört steg, men bevisar det inte. **Bekräfta** bockar av det som ditt |
| **Inte utfört än** | OneUptime ser att steget återstår |
| **OneUptime kan inte säga det** | OneUptime har inget att kontrollera steget mot och säger varför, med **Så låter du OneUptime kontrollera detta** |
| **Håller inte längre** | Steget var utfört och fungerar inte längre, till exempel när en blockerad adress kommer igenom igen |
| **Inte nödvändigt hittills** | Inget har hänt som kräver steget |

**Hur vi vet det**, vid det OneUptime hittade, öppnar resten: vad det mer såg, en länk till spåren eller produkten det läste, och när det kontrollerade. Planens förlopp räknar de steg OneUptime har kontrollerat själv, som i "4 av 9 utförda, 3 kontrollerade av OneUptime".

| Steg | Vad OneUptime läser |
| --- | --- |
| Blockera adressen | Om ett mål håller en blockering av adressen på din [blocklista](#blocklista) och har läst tillbaka den, och om begäranden från adressen fortfarande når din app, i dess spår och åtkomstloggar. En blockering som ett mål håller är kontrollerad; en blockering som inget tillämpar är det inte. En adress som tystnar utan en blockering ser utförd ut: den kan ha blockerats, eller kan helt enkelt ha slutat |
| Kontrollera att inget annat kom igenom | Hur varje begäran från adressen har slutat sedan ärendets första identifiering. När din app avvisade alla är steget kontrollerat |
| Stäng av kontot | Kontot i Okta, Microsoft Entra ID eller Google Workspace: avstängt, eller inaktiverat med sessionerna avslutade efter att ärendet öppnades |
| Ta värden av nätverket | Värden i CrowdStrike Falcon eller Microsoft Defender for Endpoint: begränsad eller isolerad |
| Blockera domänen, filen eller servern på varje maskin | Dess blockering på blocklistan: klar så länge Microsoft Defender eller CrowdStrike Falcon tillämpar den, inte klar så länge den är på väg eller avvisad, vilket steget säger |
| Deklarera en incident | Om en begäran tog sig förbi din apps kontroller, eller en monitor för de tjänster den nådde gick ner, medan ärendet var öppet. Fram till dess är steget inte nödvändigt hittills |
| Uteslut en falsk positiv | Inget: bara du kan utesluta den. Steget visar vad OneUptime vet om adressen: om någon av dina poster har den, flödena med hotinformation som listar den, och de inloggade användare som har använt den under de senaste 30 dagarna |
| Åtgärda rutten som attacken riktades mot | Attackbegärandena till rutten, i din apps spår och loggar, före och efter att en ändring driftsattes i tjänsten bakom den: en pull request som en playbooks steg **Fix the code with AI** öppnade, en som du har länkat med **Länka pull request**, eller vilken driftsättning eller ny version av tjänsten som helst. När tillräckligt många begäranden från samma attack har avvisats sedan dess, eller hållits borta från databasen där de tidigare nådde den, är steget kontrollerat. Utan någon attack sedan dess säger det att det inte har förekommit några försök sedan åtgärden, och ser utfört ut |
| Återställ lösenordet | Kontot i Okta eller Microsoft Entra ID: lösenordet har ändrats och sessionerna har avslutats efter att ärendet öppnades. Google Workspace anger inte när ett lösenord ändrades, så OneUptime kan inte säga det |
| Se till att kontona använder MFA | Varje konto som attacken riktades mot, i Okta, Microsoft Entra ID eller Google Workspace: en aktiv faktor, en MFA-metod eller 2-stegsverifiering. Med MFA på alla ser steget utfört ut: ingen produkt säger om konton spärras efter misslyckade inloggningar, så det bekräftar du själv |
| Ångra oväntade ändringar på kontot | Det som ärendets händelser säger att attacken gav konton - en administratörsroll, en policy, en grupp, en app, en MFA-enhet, en nyckel eller ett lösenord, ett konto som den skapade - och i AWS de roller den skapade, gav en policy eller fick att lita på någon annan, var och en kontrollerad i Okta, Microsoft Entra ID, Google Workspace eller AWS IAM. När allt som OneUptime kunde kontrollera är ångrat ser steget utfört ut, men är aldrig kontrollerat: en ändring som gjordes på annat sätt finns kanske inte bland ärendets händelser. Det som OneUptime inte kan kontrollera, till exempel en ändring i en produkt som det inte har någon anslutning till, nämner steget ett i taget så att du kan bekräfta det, och säger vilken åtkomst OneUptime behöver för att kunna kontrollera det |

- Ett steg som har utförts utanför OneUptime räknas också. Blockera adressen i din egen brandvägg, så ser OneUptime att dess begäranden upphör; stäng av kontot i Okta, så läser OneUptime tillbaka det.
- Du kan fortfarande bocka av ett steg själv, även ett som OneUptime inte ser utfört. Ett steg som OneUptime har kontrollerat behöver ingen bock.
- När ett utfört steg inte längre håller säger planen det överst, ärendets **Tidslinje** säger vad OneUptime såg, och de som är på ärendet får veta det: se [Aviseringar](#aviseringar).
- OneUptime kan inte se en adress begäranden när din app inte skickar spår eller loggar till det, när dess spår inte säger vilken adress varje begäran kom från, eller när de bär adresserna från Cloudflare eller en lastbalanserare framför din app i stället för dina besökares. Registrera anslutningens egen adress och headern `X-Forwarded-For` på din apps serverspann, och se till att proxyn framför den är en som Säkerhetshändelser litar på: se [Vilken adress en händelse nämner](/docs/telemetry/security-events#vilken-adress-en-händelse-nämner).
- OneUptime läser konton och värdar via projektets anslutningar till de produkter som har dem, samma som [Agera genom OneUptime](#agera-genom-oneuptime) använder. Utan någon kan det inte säga det.
- En produkt som inte svarar, eller en läsning som misslyckas, räknas aldrig som ett steg som inte är utfört: steget säger att OneUptime inte kunde kontrollera det just nu, och OneUptime försöker igen om några minuter, därefter efter dubbelt så lång tid varje gång det fortfarande inte går, och minst en gång i timmen. En adress begäranden till din app räknas en gång, en kvart i taget, när kvarten är en timme gammal. Varje kontroll läser därför bara ungefär den senaste timmen av dina spår och loggar, hur mycket din app än skickar: ett spår eller en loggrad som når OneUptime mer än en timme efter sin begäran räknas inte. Ett ärende vars begäranden ännu inte är räknade, till exempel ett som var öppet innan du uppgraderade, räknas en timmes begäranden i taget, med en ny kontroll varje minut. Fram till dess säger dess steg att OneUptime inte kunde läsa din apps begäranden just nu.
- En åtgärd av en rutt kontrolleras först när själva attacken avvisas: en driftsättning ensam är ingen åtgärd. OneUptime väntar på så många avvisade attacker sedan åtgärden driftsattes att minst en nästan säkert (95 %) skulle ha kommit igenom i den takt de kom igenom tidigare, om inget hade ändrats, och aldrig färre än 3. Steget säger hur många det väntar på och bevakar rutten i 7 dagar efter att åtgärden har driftsatts, som i "Bevakar /api/search fram till 27 november". När nästan inga kom igenom tidigare kan attackerna inte visa att en åtgärd fungerade, och steget stannar på **Ser utfört ut** så att du kan bekräfta det.
- OneUptime ser att en åtgärd driftsätts när det ser tjänstens driftsättningar: skicka dem till OneUptime, eller rapportera `service.version` i din apps telemetri (se [Driftsättningar och ändringar](/docs/telemetry/change-events)). En pull request som **Fix the code with AI** öppnade sparas i ärendet, och dess driftsättning matchas mot dess commit. Begäranden som stoppades vid kanten, till exempel av Cloudflare, nådde aldrig din app, så de säger inget om åtgärden.
- Har du åtgärdat rutten i en egen pull request? **Länka pull request**, på ruttens åtgärdssteg, tar dess adress. OneUptime följer den som det följer sina egna: det ser när den slås ihop, matchar dess merge-commit mot driftsättningen som tog ut den, och steget säger sedan "Sedan v2.4.1 driftsattes ..." med pull requesten ett klick bort. Dess arkiv måste vara anslutet under Kod (GitHub, GitLab, Forgejo eller Gitea) så att OneUptime kan läsa den; en pull request någon annanstans avvisas med en förklaring, och åtgärden räknas ändå när en driftsättning av tjänsten har registrerats. Att länka en kräver en roll som kan arbeta med ärendets uppgifter; alla som kan se ärendet ser länkarna och, när de sker, utan att ladda om, en länk som läggs till eller tas bort, dess sammanfogning och driftsättningen som levererade den. Ärendets **Tidslinje** säger vem som länkade en, när den driftsattes och vem som tog bort en.
- De ändringar som en attack gjorde på konton läses från ärendets händelser: Oktas System Log, granskningsloggen i Microsoft Entra ID, granskningsloggen i Google Workspace och AWS CloudTrail. En ändring som finns kvar gör steget **Inte utfört än** och nämner den; en som har ångrats och sedan kommit tillbaka gör det **Håller inte längre**. OneUptime ångrar aldrig en ändring själv: den kan vara kontoägarens egen. För att kontrollera dem krävs i Okta en API-token från en administratör som hanterar användarna och apparna; i Microsoft Entra ID programbehörigheterna Directory.Read.All och UserAuthenticationMethod.Read.All; i Google Workspace de omfång som [Begränsning](#begränsning) listar, och `https://www.googleapis.com/auth/admin.directory.group.member.readonly` för en grupp; i AWS kontots [molnanslutning](/docs/telemetry/cloud-accounts#kontroller-för-säkerhetsärenden) med **Kontroller för säkerhetsärenden** påslaget.
- Varje ändring i AWS läses bara via en molnanslutning som når kontot där den gjordes: den vars **Molngranskningsloggar** läste dess CloudTrail-händelse, en roll i det kontot, din organisations eller en åtkomstnyckel till det kontot. En anslutning med **Kontroller för säkerhetsärenden** avstängt tillfrågas inte om något, så inget nekat anrop syns i din CloudTrail: steget nämner ändringen så att du kan bekräfta den, och säger att du ska slå på kontrollerna. Under steget är varje ändring markerad som ångrad, kvar eller upp till dig att bekräfta, bredvid hur du låter OneUptime läsa resten, som länkar till anslutningen under Moln → Anslut, eller till Moln → Anslut för att ansluta kontot, om du kan se det: till anslutningens formulär om du får ändra den, och annars till listan över anslutningar, öppnad på just den och med dess namn, tills du väljer **Visa alla anslutningar**. Raden som säger vilket omfång en Google Workspace-anslutning saknar länkar på samma sätt till den anslutningen under Säkerhetshändelser → Anslutningar.
- En rolls ändringar läses på samma sätt. En roll som attacken skapade finns kvar tills den tas bort, och en policy den gav en roll tills den tas bort. Läsning kan inte ångra en förtroendepolicy, så rollens nuvarande förtroendepolicy jämförs med dem som attacken satte: ångrad så snart rollen inte släpper in något av de externa konton eller någon av de identitetsleverantörer de släppte in, kvar så länge den är den sista som attacken satte, och annars upp till dig att bekräfta. OneUptime tar aldrig bort eller redigerar en roll.
- Under en roll nämner steget vem den släpper in: de externa konton som dess förtroendepolicy litar på, och varje identitetsleverantör den släpper in, till exempel GitHub Actions OIDC-leverantör, Google, Amazon Cognito eller en SAML-leverantör, med det anspråk som dess villkor binder tokenen till, som i "Tokens från token.actions.githubusercontent.com kan anta rollen Deploy när deras anspråk sub matchar repo:octo-org/app:*". En väg in som står öppen för vem som helst markeras: en förtroendepolicy som litar på alla AWS-konton, en som släpper in GitHub Actions eller en annan leverantör som alla organisationer delar utan att begränsa det anspråk som skiljer organisationer åt (`sub` för GitHub Actions, `aud` för Amazon Cognito och Google), även med ett jokertecken där organisationen står, och en som släpper in en egen leverantör utan att begränsa `sub` eller `aud`.
- En inbäddad policy som attacken skrev på en användare eller en roll läses utifrån sitt dokument, eftersom att skriva en ersätter dokumentet i en policy med det namnet: kvar så länge dess dokument är det som attacken skrev, och ångrad så snart policyn tas bort eller dess dokument är ett annat, till exempel det gamla som satts tillbaka. OneUptime sparar de första 1 000 tecknen av varje värde i en CloudTrail-händelse, så ett längre dokument, eller en längre förtroendepolicy, läses helt på nytt från kontots CloudTrail-händelsehistorik, som sparar händelser i 90 dagar. Du bekräftar den själv när OneUptime inte kan avgöra det: AWS vägrade läsa dokumentet, händelsehistoriken har inte längre attackens, eller policyn är tillbaka till ett dokument som ärendets händelser visar skrevs tidigare, vilket kan vara det gamla eller attackens första.
- För att läsa MFA för ett konto i Microsoft Entra ID krävs programbehörigheten UserAuthenticationMethod.Read.All, utöver dem som [Begränsning](#begränsning) listar.

**Markera ärenden som begränsade när de är verifierade**, under **Produkter → Säkerhetshändelser → Inställningar → Ärendestatusar**, flyttar ett ärende till Begränsad så snart varje steg som begränsar det är **Kontrollerad av OneUptime** eller **Inte nödvändigt hittills**. Dess tid till begränsning registreras, och ärendets **Tidslinje** säger att OneUptime har verifierat varje steg som begränsar hotet. Ett steg som bara ser utfört ut, eller en bock, flyttar aldrig ett ärende av sig självt. Inställningen är påslagen i alla projekt, och en Projektägare eller Projektadministratör kan stänga av den: då stannar ett ärende där det är tills någon markerar det som Begränsad.

Alla som kan se ett ärende ser vad OneUptime hittade. Ingen redigerar det: den som inte håller med bockar av steget själv, vilket kräver en roll som kan arbeta med ärendets uppgifter.

### Blockera en adress från ett ärende

En offentlig adress som ärendet gäller har ett eget steg i **Responsplan**. Så länge ett mål tillämpar din blocklista, till exempel Cloudflare, [AWS WAF](/docs/telemetry/cloud-aws-waf-blocklist) eller en brandvägg som läser en lista, nämner steget målet, som i ”Blockera 35.205.11.131 hos Cloudflare.” **Blockera i 24 timmar** blockerar adressen där, och menyn bredvid har **Utmana i stället**, **Blockera i 7 dagar** och **Blockera tills den hävs**, som bara en Säkerhetsadministratör, en Projektadministratör eller en Projektägare kan välja. Människor klarar en utmaning, skript och API-klienter gör det inte. På ärendets sida **Entiteter** gör **Blockera…** vid en adress samma sak och frågar hur länge.

- En blockering går genom playbook-motorn, som en playbooks blockering gör: den sparas på ärendets sida **Playbooks**, på dess **Tidslinje** och i granskningsloggen. Den väntar på någon annans godkännande, om du inte är Säkerhetsadministratör, Projektadministratör eller Projektägare.
- Den avvisas, med orsaken, för en adress som ärendets begäranden bara uppgav, för en av dina egna eller en skyddad adress, och för en som en blockering redan täcker.
- En adress som kom genom en privat proxy som du inte har listat kan vara en som klienten skrev själv: steget säger vilken proxy den kom genom, varför OneUptime inte litar på den proxyn och hur du listar den under **Betrodda proxyservrar**, innan du blockerar den. Inget blockerar en sådan adress automatiskt (se [Proxyservrar som arbetar på TCP-nivå](/docs/telemetry/security-events#proxyservrar-som-arbetar-på-tcp-nivå)).
- Så snart ett mål håller blockeringen är steget utfört och visar var, sedan när, av vem och till när, med **Häv**. Så länge inget mål håller den säger steget det och är inte utfört.
- Så länge inget tillämpar din blocklista visar steget hur du ansluter Cloudflare, AWS WAF eller en brandvägg, och **Så blockerar du den** visar adressen i Cloudflare-instrumentpanelen, AWS CLI, nginx och nftables.
- När ett ärende stängs som **Falsk positiv** eller **Ofarlig positiv** erbjuds det att häva de blockeringar det har gjort, förbockade och med namn på var och en.
- En adress som blockerades de 30 dagarna innan ärendet öppnades säger det, som i "Blockerad två gånger tidigare, senast den 12 nov. (ärende CASE-812).", och dess knapp erbjuder nästa steg på den stege som [automatisk respons](/docs/telemetry/security-automatic-response) klättrar: 1 timme, sedan 24 timmar, sedan 7 dagar, aldrig mindre än 24 timmar härifrån. När den senaste blockeringen höll adressen som en del av ett större nätverk nämner raden nätverket, som i "Utmanad en gång tidigare som en del av AS14061, den 12 nov. (ärende CASE-812).": ett nätverk som utmanats utifrån sitt ASN på [Kampanjer](/docs/telemetry/security-events#campaigns) räknas för en adress vars Cloudflare-händelser anger det ASN:et.
- När andra adresser har skickat samma förfrågningar med samma verktyg de senaste 7 dagarna säger steget hur många, och **Blockera hela kampanjen** blockerar dem tillsammans med ärendets adress i en enda blockering som väntar på ett enda godkännande, och listar varje adress. Varje adress du behåller är förbockad; en av dina egna eller en skyddad, en som redan är blockerad och en som en inloggad användare har använt de senaste 30 dagarna utelämnas, med skälet.

### Arbeta med ärenden från kön

Du behöver inte öppna ett ärende för att arbeta med det. I köns listor har menyn ⋯ på ett ärendes rad **Tilldela mig**, **Tilldela någon annan**, **Ändra status** och **Ändra prioritet**. För att arbeta med flera ärenden samtidigt markerar du dem och använder samma åtgärder under **Massåtgärder**: där står vilka ärenden som ändrades, vilka som lämnades som de var, och varför.

- För att ge ett ärende till någon annan använder du **Tilldela någon annan** och väljer en person eller ett team. Ett teams ärende väntar under **Ej tilldelad** tills någon i teamet tar det.
- En status som stänger ett ärende ber om en bedömning och en avslutande anteckning, som **Stäng ärende** gör.
- Ett stängt ärende tilldelas ingen. För att arbeta med det igen öppnar du det på nytt med **Ändra status**.

### Stäng ett ärende

**Stäng ärende** ber om en bedömning och en valfri avslutande anteckning:

| Bedömning | Betyder |
| --- | --- |
| True Positive | Skadlig eller obehörig aktivitet ägde verkligen rum |
| Benign Positive | Aktiviteten var verklig men väntad, till exempel ett penetrationstest eller en administrativ uppgift |
| False Positive | Detektionen var fel: regeln eller datan feltolkade normal aktivitet |
| Undetermined | Det fanns inte tillräckligt med information för att avgöra |

Bedömningarna räknas på översikten. En regel vars ärenden gång på gång stängs som False Positive är en regel som behöver finjusteras.

Så länge uppgifter i ärendet fortfarande är öppna säger dialogen **Stäng ärende** hur många.

Ett ärende som öppnats från Google SecOps-larm stänger dem också i Google SecOps, med utlåtandet och avslutningsanteckningen, när dess anslutning har **Stäng larm när deras ärende stängs** påslaget: se [Google SecOps](/docs/integrations/google-secops#stäng-larm-när-deras-ärende-stängs).

### Deklarera en incident

**Deklarera incident** öppnar en OneUptime-incident för ärendet, med den allvarlighetsgrad du väljer, och länkar dem åt båda hållen: incidentens beskrivning nämner ärendet, och ärendets rubrik länkar till incidenten. Därifrån tar jour, statussidor och postmortem över. Det kräver en roll som både kan arbeta med ärenden och skapa incidenter.

### Var det ett dataintrång?

Ett ärende om ett datalager besvarar på sin **Översikt** frågan som varje exponering väcker. Datasäkerhet bedömer en kritisk exponering av ett datalager med begränsade eller konfidentiella data på egen hand när den öppnar ärendet; alla andra ärenden om ett datalager väntar på **Bedöm denna exponering**, som frågar vilket datalager när ärendet gäller fler än ett (se [Var det ett dataintrång?](/docs/data-security/integrations#var-det-ett-dataintrång) för hur bedömningen räknas ut). **Var det ett dataintrång?** säger först att det inte är juridisk rådgivning och att inget skickas därifrån, och sedan:

- den lag om dataintrång som förfaller först: vad den kräver och av vem, dess tidsfrist i lagens egna enheter - timmar, kalenderdagar, arbetsdagar - när den infaller och hur lång tid som återstår, räknat från när Datasäkerhet hittade exponeringen. Ett meddelande som lagen kräver omedelbart kommer före alla andra. Så länge ingen vet var personerna som data gäller bor frågar den efter det först i stället;
- om läsningar loggades, som ”Läsningar loggades inte. Behandla data som lästa.” där de inte gjorde det, och hur många konton utanför ditt företag som kunde läsa datalagret. Är datalagret en S3-bucket som loggar sina åtkomster räknar **Läs åtkomstloggarna** läsningarna utanför dina konton medan det var öppet, och namnger de externa kontona för den som får se vem som når datalagret;
- hur länge datalagret var öppet, vems data det var och hemligheterna att byta ut, under **Hur länge det var öppet**, **Vems data** och **Hemligheter att byta ut**;
- under **Lagar om dataintrång**, varje lag i tabellen som kan gälla, sedan de som kan gälla om någon av personerna bor någon annanstans, och resten hopfällda tills du visar dem. **Visa detaljer** säger vem som underrättas, vad en person kontrollerar innan lagen gäller, eller varför den inte gäller, och länkar till lagens egen text med den dag den kontrollerades. Det som tabellen inte täcker följer, i klartext. Så länge ingen har sagt vilka delstater personerna bor i står de amerikanska delstaternas lagar samlade, varje delstats meddelanden under dess namn;
- under **Var personerna bor**, de länder som data visar och de platser som en person anger, som lagarna följer från och med då. Regionerna är brickor, och de amerikanska delstaterna en lista att söka i, med District of Columbia, Puerto Rico, Guam och Amerikanska Jungfruöarna bland dem;
- under **Uppgifternas ägare**, reglaget **Vi förvarar dessa uppgifter åt en annan organisation**. Påslaget lägger det till de meddelanden som lagen kräver att en leverantör eller tjänsteleverantör skickar till uppgifternas ägare, och kortet visar vem som slog på eller av det. Så länge ingen har sagt något säger det tabellen inte omfattar att de meddelandena väntar på svaret;
- under **Ärendets checklista**, varje uppgift som playbooken **Stäng en dataexponering** lägger till, besvarad av bedömningen, med **Öppna uppgifter**. Under ärendets **Uppgifter** visar var och en av de uppgifterna samma svar under sin rubrik, med en länk tillbaka till **Var det ett dataintrång?**.

**Meddelanden om dataintrång**, under det, innehåller OneUptime AI:s sammanställning: **Vad detta betyder**, sedan **Meddelande till tillsynsmyndigheten**, **Meddelande till de berörda personerna** och **Intern sammanfattning**, var och en hopfälld tills du öppnar den, med **Kopiera** bredvid och en rad som säger att det är ett utkast, inte juridisk rådgivning. Där någon har sagt att din organisation förvarar uppgifterna åt en annan kommer **Meddelande till uppgifternas ägare** först av meddelandena: det som varje lag som kan gälla kräver att du berättar för uppgifternas ägare inom dess tidsfrist, till exempel en amerikansk delstats meddelande till ägaren, HIPAA:s från en affärspartner (business associate) till dess täckta enhet (covered entity) inom 60 dagar, som namnger varje person så långt den kan, och GDPR:s eller UK GDPR:s från ett personuppgiftsbiträde till dess personuppgiftsansvarige utan onödigt dröjsmål, med det som artikel 33.3 kräver att den personuppgiftsansvarige anmäler. Så länge uppgifterna tillhör din egen organisation finns det ingen sådan del, och ett utkast som sparats från ett tidigare svar väntar tills det sägs igen. **Skriv utkast med OneUptime AI** skriver utkast till varje del som ingen har redigerat; **Redigera** gör en del till din, och den får aldrig något nytt utkast. Ett utkast som skrevs innan fakta ändrades säger det. **Exportera PDF** och **Exportera Markdown** laddar ner meddelandena som ett dokument - bedömningen, varje lag med sin källa och varje del som den senast sparades -, fortfarande utkast, som inleds med att det inte är juridisk rådgivning och att inget har skickats.

Korten visas för de av ärendets läsare som också får läsa datalagret och dess fynd. Att bedöma, skriva utkast, redigera och ange var personerna bor och vems data det är kräver dessutom behörighet att redigera ärendet.

## Ärendeprioriteter och ärendestatusar

Varje projekt har sina egna ärendeprioriteter och ärendestatusar, under **Produkter → Säkerhetshändelser → Inställningar → Ärendeprioriteter** och **Ärendestatusar**. Byt namn och färg på dem, dra dem i en annan ordning och lägg till egna, till exempel en status "Triage" eller en prioritet "Nödläge" ovanför **Kritisk**. Ett nytt namn syns överallt på en gång: i kön, på ärendesidorna och översikten, i aviseringar, i Slack, Microsoft Teams, Mattermost och Matrix och i playbook-meddelanden.

Några är inbyggda, eftersom OneUptime läser vad de betyder. De kan byta namn och färg men inte tas bort eller arkiveras, och de behåller sin ordning:

| Inbyggd | Vad OneUptime gör med den |
| --- | --- |
| Den nya statusen | Nya ärenden börjar i den |
| Den kvitterade statusen | När ett ärende når den sparas när det kvitterades, och **Öppna igen** flyttar tillbaka ett stängt ärende dit |
| Den begränsade statusen | När ett ärende når den sparas när det begränsades |
| Den stängda statusen | **Stäng ärende** flyttar ett ärende dit, med en bedömning |
| Prioriteterna Critical, High, Medium, Low och Informational | En detektion öppnar sitt ärende med prioriteten för sin allvarlighetsgrad, och ett ärende som någon öppnar börjar på Medium |

- Var en status står avgör vad ett ärende i den räknas som, som kolumnen **Räknas som** visar: från den kvitterade statusen och nedåt som kvitterat, från den begränsade statusen och nedåt som begränsat, från den stängda statusen och nedåt som stängt. En status du lägger till hamnar strax ovanför den stängda statusen, och när du flyttar ett ärende till en status som stänger det får du först ange en bedömning.
- En prioritets plats är hur brådskande den är, den mest brådskande först: **För ärenden med minst**, valen för aviseringar och reglerna för Slack, Microsoft Teams, Mattermost och Matrix läser den här ordningen. En prioritet du lägger till hamnar sist, och kolumnen **Detekteringens allvarlighetsgrad** visar vilka detektioner som öppnar sina ärenden med varje inbyggd prioritet.

För att sluta använda en egen status eller prioritet använder du **Arkivera** på dess rad. Ingen kan välja den igen, och API:t, Terraform och MCP avvisar den, men ärendena som har den behåller den, och du kan fortfarande filtrera på den. Arkiverade värden listas i den hopfällda sektionen **Arkiverade ärendestatusar** eller **Arkiverade ärendeprioriteter** under tabellen, där **Avarkivera** tar tillbaka ett. **Ta bort** avvisas så länge ärenden har värdet eller en playbook körs från prioriteten.

## Svarsmål

Ett svarsmål är hur snabbt ett ärende måste hanteras: **Bekräfta inom**, hur länge ett nytt ärende får vänta på att någon tar det, och **Begränsa inom**, hur lång tid det får ta innan det är begränsat eller stängt. Varje ärendeprioritet har sina egna, under **Produkter → Säkerhetshändelser → Inställningar → Svarsmål**: med **Redigera** på en prioritets rad ställer du in dess två mål, i minuter, timmar eller dagar, upp till ett år, och ett tomt mål betyder inget mål. Ett nytt projekts prioriteter börjar med dessa:

| Prioritet | Bekräfta inom | Begränsa inom |
| --- | --- | --- |
| Critical | 15 minuter | 4 timmar |
| High | 1 timme | 1 dag |
| Medium | 12 timmar | 3 dagar |
| Low | 1 dag | 7 dagar |
| Informational | Inget mål | Inget mål |

Ett projekt som skapades före svarsmålen har inga förrän någon ställer in dem.

- Ett ärendes förfallotider sätts när det öppnas, utifrån prioritetens mål. Ett mål som ändras senare gäller de ärenden som öppnas därefter.
- Ett ärende är bekräftat så snart någon tar det: en person tilldelas, eller det flyttas till en status som räknas som bekräftad. Det är begränsat så snart det når en status som räknas som begränsad, eller stängs.
- När ett ärendes prioritet ändras förblir ett mål som det har nått eller missat som det var. En högre prioritet flyttar en förfallotid närmare: det nya målet räknas från ändringen, om inte den gamla förfallotiden kommer först. En lägre prioritet flyttar den senare, aldrig tidigare: det nya målet räknas från när ärendet öppnades. En prioritet utan mål behåller förfallotiden för ett höjt ärende och tar bort den för ett sänkt.
- Ett stängt ärende som öppnas igen innan det någonsin har begränsats får en ny förfallotid för begränsning, räknad från återöppningen.
- Under den sista femtedelen av ett mål håller ärendet på att missa det: de som är på ärendet får veta det, och får veta det igen när målet är missat. Se [Aviseringar](#aviseringar).

Här syns målen:

- Ärendets huvud nämner nästa mål och hur mycket tid som är kvar, eller hur länge det har varit försenat: grått medan det finns tid, bärnstensgult under den sista femtedelen, rött när det är missat.
- På ärendets **Översikt**, under **Tid till bekräftelse** och **Tid till begränsning**: hur ärendet ligger till mot varje mål, eller hur långt över det ärendet gick.
- I köns listor: raden under varje ärendes prioritet, och en kolumn **Förfaller** som du kan slå på och sortera efter. Medan kolumnen är på visas inte raden under prioriteten. Listorna visar dem bara när någon av projektets prioriteter har ett mål.

## Anpassade fält, anteckningsmallar och numrering

Tre inställningar till gör ärendena till ditt projekts egna, under **Produkter → Säkerhetshändelser → Inställningar**:

- **Anpassade fält**: fälten ditt team fyller i för varje ärende, till exempel affärsenheten det gäller eller dess biljett i ett annat verktyg. Ett fält rymmer text, ett tal, ett datum, ett ja eller nej, ett val ur en lista eller en fil. Ett ärendes sida **Anpassade fält**, under **Avancerad**, visar varje fält med ärendets värde, och **Redigera fält** ändrar dem. I köns listor är varje fält en kolumn som du kan slå på under **Kolumner**.
- **Anteckningsmallar**: färdig text för anteckningarna ditt team skriver i ärende efter ärende, till exempel en checklista för begränsning eller en överlämning till nästa skift. På ett ärendes **Privata anteckningar** lägger redigerarens meny **Mallar** in en i anteckningen, som du kan redigera innan den publiceras, och **Hantera mallar** öppnar listan.
- **Numrering**: texten framför ärendenumren, `CASE-` i `CASE-42` om du inte väljer en egen, och numret som nästa ärende får. Byter du från ett annat verktyg? Börja efter dess sista ärendenummer, så att ett nummer aldrig betyder två ärenden. Ett nytt prefix eller en ny start gäller bara nya ärenden, och en start måste vara högre än det högsta numret hittills.

En Säkerhetsadministratör hanterar de anpassade fälten och anteckningsmallarna, och en Säkerhetsmedlem fyller i ett ärendes fält; på OneUptime Cloud kräver de Growth-planen eller högre. Numreringen ställs in av en Projektägare eller Projektadministratör, precis som för incidenter och larm.

## Aviseringar

OneUptime berättar för personer om sju saker som händer i ett ärende. Ingen behöver ställa in något: ett projekt som bara har klickat på **Slå på rekommenderat** får veta om sina ärenden med High och Critical via e-post och push.

| Avisering | Vem som får veta | Som standard |
| --- | --- | --- |
| Nytt säkerhetsärende | Alla som kan se projektets ärenden, när ett ärende öppnas med, eller stiger till, den prioritet de har valt eller högre | E-post och push, för ärenden med High och Critical |
| Säkerhetsärende tilldelat mig | Personen som ärendet är tilldelat, och medlemmarna i teamet som det är tilldelat | E-post och push |
| Playbook-steg väntar på mitt godkännande | De personer i ärendet som kan godkänna steget: personen som ärendet är tilldelat och medlemmarna i dess team. När ingen av dem kan godkänna, alla i projektet som kan | E-post och push |
| Svarsmål för säkerhetsärende | De som är på ärendet: personen som ärendet är tilldelat och medlemmarna i dess team. När ingen är på det, eller ingen på det kan se det, de som får veta om nya ärenden med dess prioritet | E-post och push |
| Uppgift i säkerhetsärende tilldelad mig | Personen som får en uppgift i ärendet, om inte personen tog den själv | E-post och push |
| Steg i säkerhetsärende håller inte längre | De som är på ärendet, när ett steg som OneUptime såg utfört inte längre håller: personen som ärendet är tilldelat och medlemmarna i dess team. När ingen är på det, eller ingen på det kan se det, de som får veta om nya ärenden med dess prioritet | E-post och push |
| OneUptime AI lämnade över ett säkerhetsärende till personer | De som är på ärendet, när OneUptime AI slutar arbeta med det och säger varför: personen som ärendet är tilldelat och medlemmarna i dess team. När ingen är på det, eller ingen på det kan se det, de som får veta om nya ärenden med dess prioritet | E-post och push |

- Bara personer som kan se ärendet får veta om det: Projektägare, Projektadministratör och rollerna Säkerhetsadministratör, Säkerhetsmedlem och Säkerhetstittare. Den som har en roll som är begränsad till vissa etiketter får bara veta om ärenden med de etiketterna.
- Ingen får veta om det den själv har gjort: den som öppnar ett ärende manuellt, tilldelar det eller startar en körning aviseras inte om det.
- Varje person får bara veta om ett ärende en gång. Ett ärende som öppnas med Medium och senare stiger till Critical når dem som valde High eller Critical när det stiger, men inte igen dem som valde Medium, som fick veta om det när det öppnades.
- Testattacken från **Skicka en testattack** öppnar ett ärende som inte aviserar någon.
- Med **Låt OneUptime AI agera först** påslaget väntar ett nytt ärende på OneUptime AI om dess prioritet ligger under den valda: personer får veta om det först när OneUptime AI behöver dem, och då direkt och med en förklaring. Se [Låt OneUptime AI agera först](/docs/telemetry/security-ai#låt-oneuptime-ai-agera-först).
- Ett ärende med Critical och ett steg som väntar på godkännande skickas direkt och hålls aldrig kvar i en [e-postsammanfattning](/docs/emails/notification-rollup). Detsamma gäller ett svarsmål som håller på att missas eller har missats, ett steg som inte längre håller och ett ärende som OneUptime AI har lämnat över till personer.
- Tiderna i de här aviseringarna, till exempel förfallotiden för ett svarsmål, står i din egen tidszon och i det tidsformat du valde i [din profil](/docs/introduction/your-account#redigera-dina-uppgifter).
- Ärendets **Tidslinje** visar vem som fick veta, och när.

### Välj vad du får veta

Var och en väljer själv, under **Användarinställningar → Aviseringsinställningar → Säkerhet**: kanalerna för varje avisering (e-post, SMS, samtal, push, Telegram, Slack, Microsoft Teams, Mattermost eller webhook) och, under **Nytt säkerhetsärende**, från vilken prioritet de aviseras:

| Val | Aviserar om ärenden med |
| --- | --- |
| Endast Kritisk | Critical |
| Hög och högre | Critical och High (standard) |
| Medel och högre | Critical, High och Medium |
| Låg och högre | Alla prioriteter utom Informational |
| Alla ärenden | Alla prioriteter |

Valen följer projektets ärendeprioriteter, under deras egna namn: det här är ett nytt projekts val.

WhatsApp-meddelanden skickas inte för säkerhetsärenden. En push-avisering öppnar ärendet i appen OneUptime On-Call (1.7.0 eller senare), där du kan godkänna eller avvisa ett väntande playbook-steg, ta ärendet och stänga det. Dess länk öppnar ärendet i webbläsaren. En push-avisering om ett steg som väntar på ditt godkännande öppnar själva godkännandet, med bevisen; har någon beslutat om det sedan dess säger ärendet vem, när och hur steget gick.

Ett steg som väntar på ditt godkännande når dig i Slack eller Microsoft Teams som ett meddelande du kan godkänna från, och dess mejl säger vad steget kommer att göra och varför: se [Godkänn från Slack och Microsoft Teams](#godkänn-från-slack-och-microsoft-teams).

### Posta i kanaler i Slack, Microsoft Teams, Mattermost och Matrix

För att posta i en kanal lägger du till en regel under **Produkter → Säkerhetshändelser → Arbetsyta → Slack** (eller **Microsoft Teams**, **Mattermost** eller **Matrix**). När inget av dem är anslutet är avsnittets enda post **Anslut en arbetsyta**. En regel anger vilka kanaler den postar i (och, i Microsoft Teams, vilka chattar) och, om du vill, vilka ärenden den gäller:

| Villkor | Matchar på |
| --- | --- |
| Prioritet för säkerhetsärende | En av projektets ärendeprioriteter, till exempel Critical eller High |
| Titel på säkerhetsärende, Beskrivning av säkerhetsärende | Text som ärendets titel eller beskrivning innehåller, börjar med eller slutar med |
| Status för säkerhetsärende | En av projektets ärendestatusar, till exempel New eller Closed |
| Källa för säkerhetsärende | Detection Rule, Threat Intel, Connected Product, Entitetsrisk, Datasäkerhet eller Manual |
| Etiketter för säkerhetsärende | Ärendets etiketter |

Varje avisering utom en uppgifts postas i kanalerna för varje regel som ärendet matchar just då. En regel där **Prioritet för säkerhetsärende** innehåller någon av **Kritisk** och **Hög** postar ärenden med High och Critical när de öppnas, och ett ärende med Medium när det stiger till High. Ett säkerhetsärende får aldrig en egen kanal.

Steget **Uppdateringar** i en regel väljer vilka av dessa meddelanden den publicerar: **Nya ärenden och höjda prioriteter**, **Tilldelningar**, **Väntande godkännanden**, **Svarsmål** och **Överlämnat till personer av OneUptime AI**, en ruta var under **Välj uppdateringar**. **Bara viktiga uppdateringar** publicerar alla utom tilldelningarna, för en kanal som bara ska höra det någon måste agera på. En regel som sparades före steget, och en ny regel, publicerar alla meddelanden.

## Playbooks

En playbook är en lista med steg som körs på ett ärende. Skapa en under **Produkter → Säkerhetshändelser → Playbooks**, från en mall eller tom, och lägg till dess steg på dess sida. Ett projekt utan playbooks ser mallarna i stället för en tom lista; när det finns playbooks öppnar **Skapa från mall** vid listan dem, med **Tillagd** vid de som projektet redan har.

### När en playbook körs

| Körs | När |
| --- | --- |
| Case Opened | En gång, när ett ärende öppnas |
| Detection Added | Varje gång en ny detektion läggs till i ett öppet ärende |
| Bedömd som troligen skadlig | En gång, när OneUptime AI:s bedömning läser ärendet som Troligen skadlig |
| Manual | Bara när någon kör den från ett ärende |

Alla aktiverade playbooks kan också köras manuellt, med **Kör playbook** på ett ärende. En playbook som körs av sig själv kan begränsas:

- **För ärenden med minst**: bara ärenden med den här prioriteten eller högre.
- **Bara för detektioner från**: bara när detektionen bakom ärendet kom från den här källan.
- **Bara för de här detektionsreglerna**: bara när den kom från någon av de här reglerna.

En inaktiverad playbook körs varken av sig själv eller manuellt.

OneUptime sparar det som ett ärende ska starta tillsammans med ärendet. Om databasen inte svarar eller servern startar om just då försöker den igen i omkring 40 minuter, och varje playbook startar ändå bara en gång. En playbook som inte kunde startas står på ärendets **Tidslinje**: starta den med **Kör playbook**.

### Steg

| Kategori | Steg | Vad det gör |
| --- | --- | --- |
| Ärende | Tilldela ärendet | Ger ärendet till en person, ett team eller båda |
| Ärende | Ange prioriteten | Höjer eller sänker ärendets prioritet |
| Ärende | Ange status | Flyttar ärendet till en annan av projektets statusar, med den bedömning du väljer när den statusen stänger det |
| Ärende | Lägg till en anteckning | Skriver en anteckning i ärendet, till exempel kontext för analytikern |
| Ärende | Lägg till etiketter | Märker ärendet med etiketter |
| Ärende | Lägg till uppgifter | Lägger till uppgifter i ärendets checklista, för en person eller för den som arbetar med ärendet |
| Utredning | Kontrollera entiteter mot hotinformation | Slår upp varje entitet i dina hotunderrättelser och kan höja prioriteten vid en träff |
| Utredning | Slå upp entitetsaktivitet | Räknar varje entitets säkerhetshändelser under ett fönster bakåt i tiden och antecknar resultatet i ärendet |
| Utredning | Bevara bevisen | Behåller händelserna bakom ärendets detektioner och sessionsinspelningarna av dess förfrågningar och antecknar deras spår och undantag i ärendet |
| Avisering | Mejla personer | Mejlar användare och team en sammanfattning av ärendet, med en länk till det |
| Avisering | Meddela datalagerägare | Mejlar ägarna till varje datalager som ärendet gäller, med en länk till ärendet |
| Avisering | Posta i Slack | Postar en sammanfattning av ärendet i en Slack-kanal |
| Avisering | Posta i Microsoft Teams | Postar en sammanfattning av ärendet i en Microsoft Teams-kanal |
| Avisering | Publicera ett meddelande på statussidan | Publicerar ett meddelande du har skrivit på de statussidor du väljer |
| Eskalering | Larma jouren | Kör en jourpolicy |
| Eskalering | Deklarera en incident | Öppnar en OneUptime-incident som är länkad till ärendet |
| Begränsning | Stäng av användaren i Okta | Stänger av användaren som ärendet handlar om i Okta |
| Begränsning | Avsluta användarens Okta-sessioner | Loggar ut användaren som ärendet handlar om från Okta och återkallar användarens tokens |
| Begränsning | Begränsa värden i CrowdStrike | Isolerar värden som ärendet handlar om från nätverket med CrowdStrike Falcon |
| Begränsning | Isolera enheten i Microsoft Defender | Isolerar värden som ärendet handlar om med Microsoft Defender for Endpoint |
| Begränsning | Sätt containern i karantän i NeuVector | Sätter containern eller Kubernetes-podden som ärendet handlar om i karantän i NeuVector och blockerar all nätverkstrafik |
| Begränsning | Inaktivera användaren i Microsoft Entra ID | Inaktiverar i Microsoft Entra ID kontot för användaren som ärendet handlar om |
| Begränsning | Logga ut användaren från Microsoft Entra ID | Loggar ut användaren som ärendet handlar om från Microsoft Entra ID överallt och återkallar användarens uppdateringstoken |
| Begränsning | Stäng av användaren i Google Workspace | Stänger av användaren som ärendet handlar om i Google Workspace |
| Begränsning | Logga ut användaren från Google Workspace | Loggar ut användaren som ärendet handlar om från Google Workspace i alla webbläsare och på alla enheter |
| Begränsning | Häv avstängningen av användaren i Okta | Återaktiverar användaren som ärendet handlar om i Okta |
| Begränsning | Häv begränsning i CrowdStrike | Häver CrowdStrike Falcons nätverksisolering av värden som ärendet handlar om |
| Begränsning | Släpp enheten i Microsoft Defender | Frigör värden som ärendet handlar om från isoleringen i Microsoft Defender for Endpoint |
| Begränsning | Släpp containern fri i NeuVector | Släpper containern eller Kubernetes-podden som ärendet handlar om ur karantän i NeuVector |
| Begränsning | Aktivera användaren i Microsoft Entra ID | Aktiverar kontot för användaren som ärendet handlar om i Microsoft Entra ID igen |
| Begränsning | Häv avstängningen av användaren i Google Workspace | Häver i Google Workspace avstängningen av användaren som ärendet handlar om |
| Begränsning | Blockera offentlig åtkomst till datalager | Blockerar offentlig åtkomst till varje bucket eller lagringskonto som ärendet handlar om, via dess molnanslutning |
| Begränsning | Återkalla delning av datalager | Slutar dela ögonblicksbilderna av varje databas som ärendet handlar om utanför dina konton, via dess molnanslutning |
| Begränsning | Blockera adressen | Blockerar eller utmanar adressen som ärendet gäller hos varje mål som tillämpar din blocklista |
| Begränsning | Häv blockeringen av adressen | Häver blockeringen av adressen som ärendet gäller |
| Automatisering | Skicka en webhook | Postar ärendet som JSON till en URL |
| Automatisering | Kör ett arbetsflöde | Startar ett OneUptime-arbetsflöde med ärendet som indata |
| Automatisering | Kör en runbook | Startar en av dina OneUptime-runbooks med ärendet som indata |
| Automatisering | Åtgärda koden med AI | Ber OneUptime AI om en pull request som åtgärdar undantagen som ärendets förfrågningar orsakade |
| Flödeskontroll | Stoppa körningen | Avslutar körningen där som klar: stegen efter det körs inte |

En playbook har högst 25 steg. De körs i ordning, vart och ett när det föregående är klart. Varje steg har också de här inställningarna:

- **Kräver godkännande**: stoppar körningen före steget tills någon godkänner det i ärendet. För de tio stegen som stänger ute någon är den alltid påslagen, om inte en Säkerhetsadministratör slår av den. **Run a runbook**, **Post a status page announcement** och de två datalagerstegen börjar med godkännande påslaget, eftersom de kör kommandon på era system, vänder sig till era kunder eller ändrar ett molns inställningar; den som lägger till steget kan slå av det.
- **Kör det här steget**: **Alltid**, eller bara efter resultat av steg före det, till exempel att **Kontrollera entiteter mot hotinformation** hittar en känd skadlig entitet; se [Förgrena efter ett stegs resultat](#förgrena-efter-ett-stegs-resultat).
- **Fortsätt om det misslyckas**: kör nästa steg även om det här misslyckas. Är den avstängd stoppar ett misslyckat steg körningen. Den finns under **Fler fält**, tillsammans med **Kör det här steget**.

### Förgrena efter ett stegs resultat

**Kör det här steget** låter ett steg vänta på hur ett steg före det slutade. Varje steg före det erbjuder sina resultat:

| Ett steg före det | Dess resultat |
| --- | --- |
| Kontrollera entiteter mot hotinformation | Hittade en känd skadlig entitet, eller hittade inget känt skadligt |
| Slå upp entitetsaktivitet | Hittade aktivitet, eller hittade ingen aktivitet |
| Alla andra steg | Lyckades, och misslyckades när det har **Fortsätt om det misslyckas** påslaget |

Två steg som väntar på motsatta resultat av samma steg är ett om och ett annars: stäng bara av en användare när hotinformationen känner till hen, och lägg annars till en uppgift om att bekräfta inloggningen med hen. När steget som det väntas på slutar på ett annat sätt hoppas det väntande steget över, och körningen anger varför under det; detsamma gäller ett steg som väntar på ett steg som hoppades över. Ett stegs kort visar vad det väntar på, och ett steg som ett annat väntar på kan inte flyttas under det eller tas bort förrän det andra körs på ett annat sätt. Mallen **Eskalera kända skadliga indikatorer** höjer ett ärendes prioritet och status bara vid träff i hotinformation, och ett steg som sparades med den gamla brytaren för hotinformation behåller den som **Bara om en tidigare kontroll mot hotinformation hittade en känd skadlig entitet**.

Ett steg kan vänta på upp till fem resultat: välj vart och ett i **Kör det här steget**, och **Kör när** frågar hur de läses, **När alla har inträffat** eller **När något av dem har inträffat**. Stäng av en användare bara när hotinformationen känner till hen och hens aktivitet hittades, eller larma jouren när någon av de två sökningarna hittade något. Ett steg som väntar på alla sina resultat kan inte vänta på två resultat av samma steg, till exempel hittade och hittade inget, eftersom ingen körning har båda.

### Stoppa körningen

**Stoppa körningen**, under **Flödeskontroll**, avslutar körningen där den är, som klar: stegen efter det hoppas över och anger var för sig var körningen stoppade, och körningen lyckas. Med **Kör det här steget** stoppar det bara efter ett resultat: stoppa när hotinformationen inte hittade något känt skadligt, och låt annars begränsningsstegen under det köras. Det du skriver i **Anledning till stopp** anges på ärendets tidslinje när körningen stoppar där. Det har inget att godkänna och misslyckas aldrig, så det har varken **Kräver godkännande** eller **Fortsätt om det misslyckas**, och inget steg kan vänta på det. Ett som alltid körs avslutar varje körning och kan därför bara vara det sista steget.

### Skicka en webhook

**Skicka en webhook** skickar ärendet som JSON till stegets **Webhook-URL**, signerat så att mottagaren kan kontrollera att den kom från OneUptime. En mottagare vars certifikat den själv har signerat, eller som din egen CA har signerat, avvisas tills steget litar på den: inget skickas, och steget misslyckas och säger vad du ska ändra. Under **Fler fält** klistrar du in certifikatet som signerade det i **CA-certifikat**: CA:ns, eller mottagarens eget när det är självsignerat. Steget kontrollerar då mottagarens certifikat mot det, värdnamn och giltighetsdatum inräknade, så en server som bara utger sig för att vara mottagaren avvisas fortfarande. Slå på **Tillåt självsignerade certifikat** bara när du inte kan klistra in ett: steget kontrollerar då inget certifikat alls, så vem som helst på nätverksvägen kan läsa ärendet och ändra svaret. Båda är av som standard, och båda gäller bara det här stegets begäran, aldrig ett annat steg, en annan begäran från OneUptime eller anslutningen till en utgående proxy. En mottagare med ett sådant certifikat finns oftast i ditt eget nätverk, som en playbook bara når om en administratör för en självhostad installation tillåter privata nätverksadresser för webhooks: se [Webhooks och arbetsflöden](/docs/self-hosted/private-network-access#webhooks-och-arbetsflöden).

Varje begäran innehåller `X-OneUptime-Signature`: `sha256=` följt av HMAC-SHA256 för den råa bodyn, i hex, beräknad med stegets egen hemlighet. Du ser hemligheten en gång: när du sparar ett nytt steg, eller första gången du öppnar **Signeringshemlighet** i stegets meny. Ge den till mottagaren och låt mottagaren kontrollera huvudet innan den litar på en begäran: [Webhooks](/docs/notifications/notification-methods#webhooks) visar kontrollen i kod. Därefter säger **Signeringshemlighet** vad hemligheten slutar på, och **Rotera hemlighet** skapar en ny, som signerar varje begäran från och med då. Bara de som kan redigera playbooken kan öppna eller rotera den.

### Agera genom OneUptime

Fyra steg agerar genom resten av OneUptime i stället för genom en ansluten produkt:

- **Run a runbook** startar en av dina [runbooks](/docs/runbooks/index) med ärendet som indata, som ett Bash-steg läser som miljövariabler (se [Anropa webhooken](/docs/runbooks/triggers#anropa-webhooken)). `ONEUPTIME_INPUT_IP`, `ONEUPTIME_INPUT_USER` och `ONEUPTIME_INPUT_HOST` är adressen, användaren och värden som ärendet gäller, valda enligt samma regel som för ett begränsningssteg, och tomma när det inte gäller någon. `ONEUPTIME_INPUT_IPS`, `ONEUPTIME_INPUT_USERS` och `ONEUPTIME_INPUT_HOSTS` listar som JSON alla som ärendet nämner, och `ONEUPTIME_INPUT_CASE_NUMBER`, `ONEUPTIME_INPUT_CASE_TITLE` och `ONEUPTIME_INPUT_CASE_URL` anger vilket ärende det är. En skyddad användare eller värd finns aldrig bland dem. Runbookens körning visar att den startades av **Security playbook** för ärendet.
- **Preserve the evidence** sparar den senaste händelsen för var och en av ärendets detektioner, upp till 100, som den är nu, på ärendets sida **Bevis**, behåller sessionsinspelningarna av förfrågningarna bakom ärendet längre än deras lagringstid och skriver en anteckning i ärendet som länkar till varje förfrågans spår, varje inspelning och varje undantag. Loggar och spår kan inte sparas längre än projektet sparar telemetri, så exportera det du behöver innan dess.
- **Post a status page announcement** publicerar det du skrev, som du skrev det, på de statussidor du väljer. Inget från ärendet läggs till. Deras prenumeranter meddelas bara när **Avisera prenumeranter** är påslaget.
- **Fix the code with AI** ber OneUptime AI om en pull request som åtgärdar varje undantag som ärendets förfrågningar orsakade, upp till tre. Steget kräver att OneUptime AI är påslaget, ett repository med koden som är anslutet via GitHub-appen och en Runner. Utan dem hoppas steget över och säger vad som saknas. Varje pull request sparas i ärendet, och Responsplanens åtgärdssteg läser om den driftsattes och avvisade attacken: se [Så kontrollerar OneUptime ett steg](#så-kontrollerar-oneuptime-ett-steg). I ett datasäkerhetsärende åtgärdar den i stället ärendets problem i koden, vart och ett beställt så som **Åtgärda med AI** beställer det: den enda pull request som åtgärdar orsaken till de problem som ett enda fel orsakade, och för varje annat problem, upp till fem, en egen pull request i det repository där koden som deklarerar dess datalager finns, eller, för en läcka i en tjänsts telemetri, tjänstens enda pull request för dess läckor, i det repository där de skrivs. Ett datalager som skapades i konsolen har ingen kod att åtgärda: steget lämnar det åt en person och säger varför. Det ändrar aldrig ett datalager via dess molnanslutning (se [Problem med en orsak](/docs/data-security/checks-and-issues#problem-med-en-orsak)).

### Begränsning

Begränsningsstegen agerar via en anslutning som behöver mer än läsbehörighet: en [anslutning för säkerhetshändelser](/docs/telemetry/security-events#anslut-en-säkerhetsprodukt) till produkten, eller datalagrets [molnanslutning](/docs/telemetry/cloud-accounts):

| Steg | Anslutning | Behöver |
| --- | --- | --- |
| Stäng av användaren i Okta, Avsluta användarens Okta-sessioner, Häv avstängningen av användaren i Okta | Okta System Log | En API-token som får hantera användare |
| Begränsa värden i CrowdStrike, Häv begränsning i CrowdStrike | CrowdStrike Falcon | En API-klient med skrivbehörighet i scopet Hosts |
| Isolera enheten i Microsoft Defender, Släpp enheten i Microsoft Defender | Microsoft Defender XDR | En app med behörigheten Machine.Isolate |
| Sätt containern i karantän i NeuVector, Släpp containern fri i NeuVector | NeuVector | En controller-URL och en API-nyckel eller ett användarkonto med behörighet att visa och sätta arbetslaster i karantän |
| Inaktivera användaren i Microsoft Entra ID, Logga ut användaren från Microsoft Entra ID, Aktivera användaren i Microsoft Entra ID | Microsoft Entra ID | En app med programbehörigheterna User.Read.All, User.EnableDisableAccount.All och User.RevokeSessions.All |
| Stäng av användaren i Google Workspace, Logga ut användaren från Google Workspace, Häv avstängningen av användaren i Google Workspace | Google Workspace | Domänomfattande delegering med omfången admin.directory.user och admin.directory.user.security, för en administratör som hanterar användaren |
| Blockera offentlig åtkomst till datalager, Återkalla delning av datalager | Datalagrets molnanslutning | **Datasäkerhetsrespons** påslaget, och dess installationskommando kört igen |

Ett steg för användare eller värdar agerar bara på de användare eller värdar som ärendet handlar om, aldrig på alla som det nämner:

- Värdet som en detektion i ärendet grupperas efter, till exempel kontot som en regel för omöjliga resor grupperar efter, eller värden som ett larm från en ansluten produkt nämner.
- En användare eller värd i ärendet som dina hotunderrättelser känner till som en indikator.

Ett ärende som grupperas efter en adress, till exempel en brute force-attack mot ditt VPN, handlar om ingetdera: dess begränsningssteg hoppas över, och kontot som attacken prövade och gatewayen som den träffade lämnas i fred. Ett steg agerar på högst 10 användare eller värdar. Det letar upp var och en i produkten efter namn och skriver i körningen vad det gjorde med var och en: klart, redan klart, hittades inte, nekades eller skyddad. Microsoft Entra ID hittar en användare efter inloggningsnamn eller e-postadress och ändrar en administratörs konto bara för en app som också har rollen Privileged Authentication Administrator; Google Workspace hittar användaren efter primär adress eller alias.

**Blockera adressen** och **Häv blockeringen av adressen** verkar genom din [blocklista](#blocklista), som dess mål tillämpar, så de behöver ingen egen anslutning. De verkar på ärendets offentliga adresser som en detektion grupperade det efter eller som din hotinformation känner till, högst 10, aldrig på en som dess begäranden bara uppgav. En av dina egna adresser, till exempel en värds eller en lastbalanserares, är skyddad och lämnas orörd, med besked om vad den är. En playbooks blockering löper ut: efter 24 timmar, om inte steget säger 1 timme, 7 dagar eller 30 dagar. En blockering som inget tillämpar får steget att misslyckas: ”Not enforced anywhere: connect Cloudflare, AWS WAF or a firewall.”

De två datalagerstegen agerar på de datalager som ärendet handlar om, högst 10: de som hör till de datasäkerhetsproblem som det har tagit in, och alla som en detektion grupperade det efter. De lämnar ett datalager som är markerat **Offentlig avsiktligt** i fred, ändrar hur ett datalager delas men aldrig dess data, och skriver i körningen vad de gjorde med varje datalager (se [Stäng en exponering](/docs/data-security/integrations#stäng-en-exponering)).

#### Skyddade entiteter

**Skyddade entiteter**, under **Playbooks** i menyn, listar de användare, värdar, containrar, IP-adresser, domäner och filer som ingen playbook begränsar och blocklistan aldrig blockerar, till exempel konton för nödåtkomst, domänkontrollanter, VPN-gatewayer, kontorsadresser, dina domäner och dina byggen. Ett värde matchar oavsett skiftläge, och `*` står för en valfri följd av tecken: `svc-*` skyddar alla tjänstkonton. En adresspost är en adress eller ett intervall, till exempel `203.0.113.0/24`, som skyddar varje adress i det. En domänpost, till exempel `status.acme.com`, blockeras aldrig, och det gör inte heller en domän ovanför den, vars blockering skulle blockera den också; skriv `*.` före en domän, till exempel `*.acme.com`, för att också skydda varje namn under den. En filhashpost, MD5, SHA-1 eller SHA-256, skyddar den filen: Lista hasharna för programvaran du levererar. Ett steg rapporterar en skyddad användare eller värd som skyddad och lämnar den i fred. Listan sköts av användare med rollen Säkerhetsadministratör.

#### Godkännande

De tio stegen som stänger ute någon väntar på godkännande. Bara en Säkerhetsadministratör kan slå av **Kräver godkännande** för ett av dem, och OneUptime registrerar vem som gjorde det. Godkännandet listar användarna eller värdarna som steget skulle agera på under **Agera på**, alla förbockade: avmarkera dem som steget ska lämna i fred. Skyddade finns inte med bland alternativen. Den som startade en körning kan inte godkänna dess steg: det gör någon annan, men den som startade körningen kan fortfarande avvisa steget.

#### Godkänn från Slack och Microsoft Teams

Ett steg som väntar på godkännande är ett meddelande med **Godkänn**, **Avvisa** och **Öppna ärende**; när det agerar på mer än en användare eller värd kan du också godkänna bara några av dem. Det går till kanalerna och chattarna för varje regel för säkerhetsärenden vars **Uppdateringar** postar **Väntande godkännanden**, och till varje godkännare som har valt Slack eller Microsoft Teams för **Playbook-steg väntar på mitt godkännande**, på språket på deras konto. Det säger vad steget kommer att göra och genom vilken anslutning, varje användare eller värd det agerar på och varför, de skyddade det lämnar ifred, vem eller vad som frågade, bevisen bakom ärendet (hur långt förfrågningarna bakom det kom, vad threat intel vet, att inget det agerar på är skyddat) och om det kan ångras. Mejlet som ber om godkännandet säger samma sak; dess knapp öppnar godkännandet på ärendet och beslutar aldrig något, eftersom e-postskannrar följer länkar.

- Godkänner du bara några listas de användare eller värdar som steget skulle agera på, alla markerade: avmarkera dem det ska lämna ifred. Minst en blir kvar, annars avvisar du steget i stället.
- Ett tryck på en knapp beslutar som du, genom det Slack- eller Microsoft Teams-konto du har kopplat till OneUptime. Har du inte kopplat det ännu blir du ombedd att koppla det och sedan trycka igen. Du behöver en roll som kan köra playbooks och kunna se ärendet; den som startade körningen kan inte godkänna den, men kan avvisa den. Ett avslag säger varför: i Slack är det bara du som ser det.
- OneUptime kontrollerar att varje tryck kom från Slack eller Microsoft Teams och beslutar en gång: ett tryck som upprepas, skickas igen eller görs på ett meddelande om ett annat steg beslutar ingenting, och ett tryck efter att någon har beslutat säger vem och när.
- När någon beslutar, i Slack, i Microsoft Teams, på ärendet eller i appen, säger varje kopia av meddelandet vem som godkände eller avvisade det och när, sedan hur steget gick och vad som hände med varje användare eller värd, utan andra knappar än **Öppna ärende**. Beslutet sparas på ärendets tidslinje, med att det kom från Slack eller Microsoft Teams, och i projektets granskningslogg.

Mattermost får godkännandet som text, utan knappar.

#### Ångra

Ångringsstegen agerar på de användare eller värdar som ärendet handlar om, precis som stegen de ångrar. När körningen har stannat har en begränsad användare, värd eller container också en egen knapp på sitt steg: **Häv avstängning**, **Häv begränsning**, **Frigör**, **Aktivera** eller **Häv**. En utloggning kan inte ångras. Varje ångring sparas på ärendets tidslinje och i projektets granskningslogg. I appen OneUptime On-Call listar ärendet vad dess playbooks har begränsat, och vart och ett kan ångras därifrån.

### Blocklista

**Blocklista**, under **Playbooks** i menyn, listar det som ditt projekt blockerar, på en flik för varje sort, **Adresser**, **Domäner och URL:er** och **Filer**: varför, till när, ärendet och vem eller vad som lade till det. **Blockera adress** blockerar en adress eller ett intervall i 24 timmar om du inte väljer 1 timme, 7 dagar eller 30 dagar. Bara en Säkerhetsadministratör, en Projektadministratör eller en Projektägare kan behålla en blockering tills någon häver den, eller blockera ett intervall som är bredare än ett /24 (ett /48 för IPv6), och ingen blockerar ett intervall som är bredare än ett /8 (ett /16 för IPv6). **Häv** avslutar en blockering, på en rad eller flera på en gång, och **Förläng** flyttar dess slut. Ett helt nätverk som har utmanats utifrån sitt ASN från **Kampanjer** listas också på **Adresser**.

**Blockera domän eller URL** och **Blockera fil** blockerar på varje maskin, via en [Microsoft Defender](/docs/integrations/microsoft-defender-xdr)- eller [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon)-anslutning med blockering påslagen: en domän med varje namn under den, en URL, eller en fil utifrån dess MD5-, SHA-1- eller SHA-256-hash, som också sätts i karantän om du inte stänger av **Sätt i karantän**. En domän eller en URL blockeras i 7 dagar och en fil i 30, om du inte väljer något annat. **Blockera även på varje maskin**, i **Blockera adress**, blockerar en adress i kanten och på varje maskin, för en command-and-control-server som dina maskiner kontaktar. En blockering som inget av det du har anslutit kan tillämpa avvisas, med besked om vad som ska slås på.

Ditt projekts egna adresser blockeras aldrig: posterna i **Skyddade entiteter**, dina värdar, Kubernetes-noder, molnresurser, nätverksenheter och slutpunkter, dina adressnamn och sonder, OneUptime Clouds sonder, de intervall som inte finns på internet och edge-nätverket framför din app. Inte heller Google Clouds front-ends och hälsokontroller, som `35.191.0.0/16` och `130.211.0.0/22`, som ingen annan än Google ansluter från, blockeras någonsin: att blockera en av dem skulle stänga ute besökarna hos en Google Cloud-lastbalanserare framför din app och få dess hälsokontroller att misslyckas, oavsett om du har anslutit dess Google Cloud-projekt eller inte. Inte heller dina **Betrodda proxyservrar**, som OneUptime litar på som dina egna, blockeras någonsin: att blockera en av dem skulle stänga ute alla som den vidarebefordrar. En blockering som skulle träffa en av dem avvisas med besked om vad adressen är, och **Skyddade entiteter** listar dem under **Automatiskt skyddade**. Projektets egna domäner blockeras inte heller: OneUptimes, Microsoft Defenders och CrowdStrike Falcons, värdarna som dina monitorer kontrollerar, dina statussidors domäner, dina verifierade domäner och dina molnresursers DNS-namn och zoner, och inte heller hashen för en tom fil. En blockering av någon av dem avvisas på samma sätt. När OneUptime inte kan avgöra om en adress, en domän eller en fil är skyddad blockerar den den inte.

**Tillämpad hos** visar varje ställe där en blockering tillämpas och om den håller där. En brandvägg eller en proxy tillämpar den genom att läsa ett [blocklistflöde](/docs/telemetry/blocklist-feeds), en hemlig URL som den hämtar med några minuters mellanrum. AWS WAF tillämpar den i de webb-ACL:er du väljer, när du slår på det för en AWS-molnanslutning: [Blockera adresser i AWS WAF](/docs/telemetry/cloud-aws-waf-blocklist). Azure WAF och Cloud Armor tillämpar den i de policyer du väljer, när du slår på det för en Azure- eller Google Cloud-anslutning: [Blockera adresser i Azure WAF](/docs/telemetry/cloud-azure-waf-blocklist) och [Blockera adresser i Cloud Armor](/docs/telemetry/cloud-armor-blocklist). CrowdSecs bouncers tillämpar blocklistan för dess adresser och intervall, när du slår på **Blockera adresser med CrowdSec** för en [CrowdSec](/docs/integrations/crowdsec)-anslutning. Så länge inget tillämpar blocklistan säger sidan det, och en blockering registreras men blockerar ingenting. Varje blockering, hävning och utgång sparas i projektets granskningslogg, och på ärendets tidslinje när den har ett ärende. En blockering av ett ärendes adress står också i dess **Responsplan**, där **Häv** avslutar den. På [Kampanjer](/docs/telemetry/security-events#campaigns) blockerar **Blockera adress** på en rad den kampanjens adress, **Blockera adresser** blockerar raderna du markerar, och **Utmana det här nätverket** utmanar nätverket som en angripare med skiftande adresser kommer från. För att blockera skannrar och lösenordsgissning så fort de upptäcks, innan någon har bedömt ärendet, slår du på en policy för [automatisk respons](/docs/telemetry/security-automatic-response).

### Meddelanden

En anteckning, ett mejl, ett Slack-inlägg och ett Teams-inlägg kan använda ärendets värden:

| Platshållare | Blir |
| --- | --- |
| `{{case.number}}` | Ärendenumret, till exempel CASE-42 |
| `{{case.title}}` | Ärendets titel |
| `{{case.priority}}` | Ärendets prioritet, som ditt projekt kallar den, till exempel High |
| `{{case.status}}` | Ärendets status, som ditt projekt kallar den, till exempel Investigating |
| `{{case.assignee}}` | Vem ärendet är tilldelat |
| `{{case.url}}` | En länk till ärendet i OneUptime |
| `{{case.entities}}` | Användarna, värdarna och adresserna som ärendet handlar om |
| `{{case.detections}}` | Hur många detektioner ärendet innehåller |

Ett mejl eller ett inlägg utan eget meddelande skickar en sammanfattning av ärendet.

### Körningar och godkännanden

Varje körning listas, steg för steg, i sitt ärende och under **Produkter → Säkerhetshändelser → Playbooks → Playbook-körningar**:

| Körningsstatus | Betyder |
| --- | --- |
| Queued | Väntar på en worker |
| Running | Kör sina steg |
| Waiting for Approval | Stoppad före ett steg som kräver godkännande |
| Väntar på OneUptime AI | Stoppad före ett steg **Larma jouren** medan [OneUptime AI agerar först](/docs/telemetry/security-ai#låt-oneuptime-ai-agera-först) i körningens ärende |
| Succeeded | Varje steg kördes eller hoppades över, eller ett steg **Stoppa körningen** avslutade den |
| Failed | Ett steg misslyckades och körningen stoppades |
| Cancelled | Någon avbröt den eller avvisade ett steg |

Ett steg som väntar på godkännande visar **Godkänn** och **Avvisa** på körningen, med en valfri kommentar. Ett godkännande låter körningen fortsätta från det steget; ett avvisande avslutar den. Beslutet, vem som fattade det och kommentaren sparas på steget, på ärendets tidslinje och i projektets granskningslogg. Sidan **Godkännanden**, under **Playbooks** i menyn, listar körningarna som väntar på ett beslut och räknar dem; **Playbook-körningar** listar varje körning. På **Playbook-körningar**, på en playbooks sida och under ett ärendes **Playbooks** är varje körning en rad som säger hur långt den kom, eller vid vilket steg den stannade; **Visa steg** öppnar dess steg. En körning som väntar på godkännande öppnas av sig själv, liksom ett ärendes senaste körning.

En körning vars worker slutar höra av sig, till exempel efter en omstart, tas upp igen: en köad körning läggs i kö på nytt efter 2 minuter, och en körning som inte har hörts av på 30 minuter markeras som misslyckad.

## Översikten

**Produkter → Säkerhetshändelser → Översikt** är där produkten öppnas:

- De öppna ärenden som är tilldelade dig, de öppna ärenden som ingen har tagit sig an, och playbook-stegen som väntar på godkännande; varje tal öppnar sidan som listar dem.
- **Genomsnittlig tid till kvittering**, **Genomsnittlig tid till begränsning** och **Genomsnittlig tid till stängning**, över ärendena som öppnats under de senaste 30 dagarna: från att ett ärende öppnas till att någon tar sig an det (en person tilldelas, eller det flyttas till en status som räknas som kvitterad), till en status som räknas som begränsad och till en som räknas som stängd. Ett ärende som fortfarande väntar räknas inte in i något medelvärde.
- Ärendena som öppnats varje dag i 30 dagar, efter prioritet, och detektionerna som skapats varje dag i 14 dagar, efter källa.
- De öppna ärendena efter prioritet och efter status, de mest riskfyllda entiteterna efter riskpoäng, detektionerna som löste ut oftast, ATT&CK-taktikerna bakom ärendena och bedömningarna från de senaste 30 dagarna.

Ovanför visar en remsa hur säkerhet är uppsatt: dess källor, detektioner, ärenden och playbooks, var och en med sina siffror, och under den varje rekommenderad regel som ditt projekt inte har än, med **Slå på**. Ett projekt som ännu inte har satt upp det ser **Slå på rekommenderat** och **Skicka en testattack** där; se [Kom igång med säkerhet](/docs/telemetry/security-getting-started). När inget behöver någon säger sidan **Allt är lugnt**, och diagrammen visas så snart det finns något att visa.

## Hitta hot

- **Entitetsrisk** rangordnar användarna, värdarna och adresserna efter riskpoäng, de mest riskfyllda först, och **Mest riskfyllda entiteter** på översikten visar toppen av samma lista. Välj en entitet för att se varför den är riskfylld. Under listan slår **Slå upp en entitet** upp vilket värde som helst i 30 dagars händelser, även en domän eller en filhash, och öppnar det i **Korrelera**.
- **Regelbibliotek** har färdiga detektionsregler för hot mot identiteter, slutpunkter, moln, nätverk, webb och Kubernetes. Var och en är en Sigma-regel skriven för fälten som varje ansluten källa normaliseras till. Dess rad visar vad den hittar, MITRE ATT&CK-taktikerna och -teknikerna den är märkt med, händelserna den läser och om några har kommit in de senaste 7 dagarna (**Tas emot** eller **Tas inte emot**), och dess allvarlighetsgrad. Begränsa listan efter kategori, efter de data reglerna läser och efter om du har lagt till dem, eller sök i den efter namn, ATT&CK-teknik eller allvarlighetsgrad; sidans adress behåller filtren. Välj en regel för dess detaljer: hur du börjar skicka händelserna den läser, hur den körs och dess Sigma-regel. **Lägg till** skapar den som en egen detektionsregel, påslagen och med ärenden i stället för larm; ändra den under **Detektionsregler** som vilken annan regel som helst. Reglerna markerade **Rekommenderade** hittar hot i data som OneUptime redan har, och en knapp lägger till dem du inte har än.
- **ATT&CK-täckning** listar taktikerna i MITRE ATT&CK, var och en med hur många av dess tekniker dina aktiverade regler täcker och för hur många fler **Regelbibliotek** har regler. Öppna en taktik för dess tekniker, eller byt till **ATT&CK-matris** för hela matrisen. Välj en teknik för att se reglerna i biblioteket som täcker den, och öppna **Regelbibliotek** med dem.

## Automatisera

- **Arbetsflöden**: ett ärende eller en anteckning kan starta ett arbetsflöde när det skapas, uppdateras eller tas bort. Ett steg **Kör ett arbetsflöde** startar ett arbetsflöde vars utlösare är en webhook.
- **API**: ärenden, anteckningar, uppgifter, bevis, detektioner, playbooks, körningar, skyddade entiteter, blockeringar och ärendeprioriteter och ärendestatusar har samma REST API som resten av OneUptime, under `/security-case`, `/security-case-note`, `/security-case-task`, `/security-case-evidence`, `/security-detection`, `/security-playbook`, `/security-playbook-run`, `/security-protected-entity`, `/security-block`, `/security-case-priority` och `/security-case-status`. Se [API-referens](/docs/api-reference/api-reference).
- AI-agenter: MCP-servern har verktyg för ärenden, anteckningar, uppgifter, bevis, detektioner, playbooks och ärendeprioriteter och ärendestatusar. Se [MCP-server](/docs/ai/mcp-server).
- Terraform: resurserna `oneuptime_security_case_priority` och `oneuptime_security_case_status` håller ett projekts prioriteter och statusar som kod.

## Felsökning

:::details En regel träffar, men inget ärende öppnas
Kontrollera **Öppna ett ärende vid matchning** i regelns steg **Vid träff**. En detektion om en entitet som redan har ett öppet ärende läggs till i det ärendet i stället för att öppna ett nytt: leta efter den under **Detektioner** i det öppna ärendet.
:::

:::details Ingen fick veta om ett ärende
Titta på ärendets **Tidslinje**, som visar vem som aviserades. En avisering om **Nytt säkerhetsärende** går till de personer vars valda prioritet ärendet når, så ett ärende med Medium aviserar ingen som har kvar standardvalet, **Hög och högre**. Kontrollera att de som borde få veta kan se säkerhetsärenden (en Security-roll, eller Projektägare eller Projektadministratör), och att aviseringen är påslagen för dem under **Användarinställningar → Aviseringsinställningar → Säkerhet**.
:::

:::details Ett ärende visar ingen förfallotid
Dess prioritet har inget svarsmål, eller fick ett först efter att ärendet öppnades: ett ärendes förfallotider sätts när det öppnas. Testattackens ärende har ingen. Se [Svarsmål](#svarsmål).
:::

:::details Ett steg säger "OneUptime kan inte säga det"
Steget säger varför, alldeles intill. Oftast skickar din app inga spår eller loggar till OneUptime, dess spår bär inte klientens adress, eller så har projektet ingen anslutning till den produkt som har kontot eller värden. Se [Så kontrollerar OneUptime ett steg](#så-kontrollerar-oneuptime-ett-steg).
:::

:::details En playbook kördes inte
Titta först på ärendets **Tidslinje**: en playbook som OneUptime inte kunde starta står där, och du startar den med **Kör playbook**. Kontrollera att den är aktiverad, att dess inställning **Utlösare** passar (Case Opened körs en gång, när ett ärende öppnas), och att ärendet uppfyller dess inställningar **För ärenden med minst**, **Bara för detektioner från** och **Bara för de här detektionsreglerna**. Ett ärende som öppnats manuellt har ingen detektion, så en playbook som är begränsad till en källa eller till regler körs inte på det.
:::

:::details Ett begränsningssteg misslyckades
Öppna körningen i ärendet: steget anger, för varje användare eller värd, om produkten nekade, inte hittade den eller inte gick att nå. Kontrollera att anslutningens autentiseringsuppgift får göra ändringen, och använd **Testa anslutningen** i dess rad.
:::

:::details Ett begränsningssteg hoppades över
Ärendet handlar inte om någon användare eller värd, utan till exempel bara om en adress, eller så är alla användare och värdar som det handlar om skyddade. Öppna körningen i ärendet: steget anger vilket.
:::

:::details Ett steg som bara körs efter ett annat hoppades över
Steget som det väntar på slutade på ett annat sätt eller hoppades själv över: det hittade till exempel inget känt skadligt där steget väntar på en känd skadlig entitet. Öppna körningen i ärendet: det överhoppade steget anger vilket steg det väntade på och vilket resultat. Om du vill ändra det redigerar du steget och öppnar **Fler fält**.
:::

:::details En körning slutade före sina sista steg
Ett steg **Stoppa körningen** kördes: resultatet det väntar på kom, eller det körs alltid. Öppna körningen i ärendet: stegen efter det anger var körningen stoppade, och stoppsteget anger varför om du gav det en anledning. Om du vill ändra när det stoppar redigerar du steget och öppnar **Fler fält**.
:::

:::details En status eller prioritet går inte att ta bort eller arkivera
En inbyggd kan byta namn och färg, men aldrig tas bort eller arkiveras: dess **Arkivera** är låst, med orsaken. En egen går inte att ta bort så länge ärenden har den eller en playbook körs från den: flytta ärendena till en annan först, eller arkivera den.
:::

## Nästa steg

:::cards
- [Säkerhetshändelser](/docs/telemetry/security-events): Skicka händelser, skriv detektionsregler och anslut säkerhetsprodukter.
- [Hotunderrättelser](/docs/telemetry/threat-intelligence): Matcha dina händelser mot STIX/TAXII-flöden.
- [OneUptime AI i säkerhet](/docs/telemetry/security-ai): Bedöm ärenden, skriv utkast till detektionsregler och fråga om säkerhet, med AI.
- [Behörighetsreferens](/docs/permissions/reference): Security-rollerna, och vad var och en kan göra.
:::
