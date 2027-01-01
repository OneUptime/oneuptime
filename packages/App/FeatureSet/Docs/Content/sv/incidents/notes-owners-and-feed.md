# Incidentanteckningar, ägare och flöde

Varje incident samlar ett skriftligt register medan du arbetar med den: uppdateringar till dina kunder, arbetsanteckningar till ditt team och ett aktivitetsflöde över allt som hände. Den här sidan beskriver hur du skriver offentliga och privata anteckningar, vem var och en når, incidentens flöde och ägarna som meddelas om varje ändring.

:::cards
- [Publicera en offentlig anteckning](#publicera-en-offentlig-anteckning): Berätta för kunderna vad du vet, på statussidan och med en avisering.
- [När prenumeranterna meddelas](#när-en-offentlig-anteckning-faktiskt-når-prenumeranterna): Kontrollerna som en offentlig anteckning passerar, och dess märke.
- [Incidentens flöde](#incidentens-flöde): Tidslinjen över allt som hände.
- [Ägare](#ägare): Vem som ansvarar, och vad de får veta.
:::

## Så fungerar det

En del av det du skriver är för dina kunder — uppdateringen som går ut på statussidan klockan 02:14 och säger att du har hittat den felaktiga driftsättningen. Resten är för ditt team — stackspårningen som någon klistrade in, grafen som äntligen blev begriplig, beslutet att växla över. OneUptime håller de två målgrupperna isär och registrerar båda på incidenten.

```mermaid title="Vem som läser det du skriver på en incident"
flowchart TB
    subgraph write["Det du skriver"]
        direction LR
        public["Offentlig<br/>anteckning"]
        private["Privat anteckning"]
    end
    public --> page["Statussida och<br/>prenumeranter"]
    public --> owners["Incidentens ägare"]
    private --> owners
    public --> feed["Incident Flöde"]
    private --> feed
```

**Offentliga anteckningar** publiceras på din statussida och kan meddela prenumeranterna. **Privata anteckningar** (modellen `IncidentInternalNote`) stannar inne i instrumentpanelen. Under båda ligger **Incidentflöde**, en tidslinje som bara kan växa och som registrerar allt som hände med incidenten, och listan **Ägare**, som avgör vem som får besked.

Allt hänger på incidentens sidomeny: **Anteckningar → Offentliga anteckningar**, **Anteckningar → Privata anteckningar** och **Team → Ägare**. Flödet finns på incidentens sida **Översikt**.

## Offentliga anteckningar jämfört med privata anteckningar

De två sorternas anteckningar ser likadana ut i instrumentpanelen och beter sig väldigt olika.

|                          | Offentlig anteckning                                                | Privat anteckning                                               |
| ------------------------ | ------------------------------------------------------------------- | --------------------------------------------------------------- |
| Modell                   | `IncidentPublicNote`                                                | `IncidentInternalNote`                                          |
| Visas på statussidor     | Ja, som en del av incidentens tidslinje                             | Aldrig — inget i statussideappen läser dem                      |
| Publiceringstid          | `postedAt`, som du själv kan sätta                                  | Ingen: stämplad och sorterad efter `createdAt`                  |
| Meddelar prenumeranter   | När **Avisera statussidans prenumeranter** är påslagen                  | Aldrig: den har inga fält för prenumeranter alls                |
| Bilagor nåbara för       | Statussidans besökare, via en väg på statussidan                    | Bara det autentiserade instrumentpanels-API:t                   |
| Meddelar ägare           | Ja                                                                  | Ja                                                              |

**Vad "privat" faktiskt betyder.** Det betyder "inte publicerad på statussidan" — inte "begränsad till en mindre grupp personer". De inbyggda rollerna som kan läsa en incident läser båda sorternas anteckningar, så alla som kan läsa incidenten kan oftast också läsa dess privata anteckningar; i en anpassad roll är det separata behörigheter, **Read Incident Status Page Note** och **Read Incident Internal Note**. Måste du begränsa vem som över huvud taget kan se en incident använder du flaggan **Privat incident** (`isPrivate`) på själva incidenten, som döljer incidenten för alla statussidor och begränsar den till användarna som äger den, medlemmarna i teamen som äger den, och Projektadministratörer och Projektägare. En privat incident tar inga offentliga anteckningar alls: se [Privata incidenter tar bara privata anteckningar](#privata-incidenter-tar-bara-privata-anteckningar).

**Ägarna ser båda.** Jobbet som meddelar ägarna hämtar offentliga och privata anteckningar tillsammans. En privat anteckning är privat för dina prenumeranter, inte för de som ingriper.

| Om du vill …                                           | Välj             |
| ------------------------------------------------------ | ---------------- |
| Berätta för kunderna vad du vet och när du vet mer     | **Offentlig anteckning** |
| Bakåtdatera en uppdatering som du redan har skickat någon annanstans | **Offentlig anteckning** |
| Registrera en hypotes, ett kommando du körde eller en återvändsgränd | **Privat anteckning** |
| Bifoga en heapdump eller en skärmbild av en intern instrumentpanel | **Privat anteckning** |

## Publicera en offentlig anteckning

:::steps
### Öppna de offentliga anteckningarna

Öppna incidenten och välj **Anteckningar → Offentliga anteckningar** i dess sidomeny. Redigeraren ovanför anteckningarna säger vem som läser anteckningen innan du publicerar den: **Public · Visible on your status page**, eller **Public · No status page shows this incident yet** så länge ingen statussida visar incidenten.

### Skriv uppdateringen

Skriv anteckningen i Markdown, eller börja från en av dina **Mallar** eller från **Utkast med AI**. Lägg till filer med **Bifoga** om prenumeranterna ska se dem.

### Bestäm vem som får besked

Låt **Avisera statussidans prenumeranter** vara ikryssad för att meddela prenumeranterna, eller kryssa ur den för att publicera tyst. **Meddelar** under den visar vilka statussidor anteckningen når, och **Förhandsgranskning** visar e-postmeddelandet de får.

### Publicera den

Klicka på **Publicera uppdatering**, eller tryck på Ctrl+Enter (⌘+Enter på en Mac). Anteckningen visas överst i listan, med ett märke som följer dess avisering.
:::

Samma redigerare öppnas högst upp i incidentens flöde, på incidentens sida **Översikt** (se [Incidentens flöde](#incidentens-flöde)), så en anteckning skrivs på samma sätt från båda ställena.

| Kontroll                           | Syfte                                                                                                                                         |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| Anteckningen                       | Texten, i Markdown. Obligatoriskt.                                                                                                            |
| **Mallar**                         | Infogar en av dina anteckningsmallar i anteckningen, efter det du redan har skrivit. Se [Anteckningsmallar](#anteckningsmallar).                 |
| **Utkast med AI**                  | Skriver ett utkast till anteckningen utifrån incidenten, som du redigerar. Se [Generera en anteckning med AI](#generera-en-anteckning-med-ai).     |
| **Bifoga**                         | Filer som delas med prenumeranterna på statussidan. Valfritt.                                                                                 |
| **Publicerad nu**                     | När anteckningen säger att den publicerades: ögonblicket då du publicerar den, om du inte väljer en tidigare tidpunkt här, i din aktuella tidszon. |
| **Avisera statussidans prenumeranter** | Kryssruta. Påslagen som standard, om inte incidenten deklarerades utan att meddela prenumeranterna — då börjar den avstängd. Stäng av den för att publicera tyst. |

**En anteckning du har börjat på sparas tills du publicerar den.** Medan du skriver säger redigeraren **Utkast sparat**: din webbläsare sparar anteckningens text, dess tidpunkt och ditt val om prenumeranter, var för sig för varje incident och varje sorts anteckning. **Stäng** fäller ihop redigeraren utan att fråga, och du kan lämna sidan eller stänga fliken och fortsätta där du var, från flödet eller från anteckningssidan. Utkastet försvinner när du publicerar det, när du väljer **Släng utkast**, när du loggar ut och av sig självt sju dagar efter din senaste ändring. Filer som lagts till med **Bifoga** sparas inte: lägg till dem igen när sidan har lästs in på nytt.

**Tysta incidenter förblir tysta.** Deklarerades en incident med **Meddela statussideprenumeranter** avstängt (eller som en privat incident) har dess prenumeranter aldrig fått veta om den, så en offentlig anteckning bör inte vara det första de hör. På en sådan incident börjar kryssrutan avstängd, med en rad under som förklarar varför. Du kan fortfarande kryssa i den för att meddela prenumeranterna om den anteckningen. Anteckningar som publiceras utan ett uttryckligt val följer samma regel: anteckningar från Slack och Microsoft Teams, arbetsflöden och API-begäranden som utelämnar `shouldStatusPageSubscribersBeNotifiedOnNoteCreated`. Ett uttryckligt `true` eller `false` behålls alltid. Offentliga anteckningar på [underhållshändelser](/docs/status-pages/subscribers#underhållshändelser) och [incidentepisoder](/docs/status-pages/subscribers#incidentepisoder) följer en liknande regel, baserad på om händelsen eller episoden själv meddelade prenumeranterna när den skapades. En privat incident eller episod tar inga offentliga anteckningar alls.

**Se vem anteckningen når.** Medan **Avisera statussidans prenumeranter** är ikryssad visar en rad **Meddelar** under den statussidorna som anteckningen går till, med ett "upp till"-antal prenumeranter per kanal, och sidorna som visar incidentens monitorer men inte får besked, med orsaken. Får ingen besked visar den ingenting, om inte incidentens statussideomfång är orsaken; varför ingen får besked (incidenten är dold, ingen statussida visar den, eller sidorna som visar den skickar ingenting) säger raden under kryssrutan. Den följer incidentens statussideomfång, så en anteckning på en incident som är begränsad till två platssidor säger att den når de två. Se [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience).

**Se vad de får.** Bredvid samma kryssruta visar **Förhandsgranskning** e-postmeddelandet som prenumeranterna på var och en av de statussidorna får för anteckningen du skriver, och vilken mall det använder och varför. Den förblir grå tills anteckningen har lite text. **Skicka test till mig** skickar det e-postmeddelandet till ditt eget kontos e-postadress, och till ingen annan. Se [Prenumeranter och meddelanden](/docs/status-pages/subscribers#förhandsgranska-e-postmeddelandet-innan-det-skickas).

> [!TIP]
> **Publiceringstiden är anteckningens verkliga tidsstämpel.** Statussidor sorterar och visar offentliga anteckningar efter `postedAt`, inte efter när du skrev dem — så om du uppdaterar statussidan med en uppdatering som du skickade för 40 minuter sedan väljer du **Publicerad nu** och anger när det faktiskt hände. Kommer en anteckning in via API:t (`/api/incident-public-note`) utan en tidpunkt stämplar OneUptime aktuell tid.

Varje anteckning visar vem som skrev den, dess publiceringstid, den återgivna Markdown-texten med dess bilagor och, i dess rubrik, hur det står till med aviseringen till prenumeranterna. **Sök i anteckningar…** hittar anteckningar utifrån vad de säger, och flödet kan läsas med de senaste eller de äldsta först. Länkar till andra webbplatser och till bilagor öppnas i en ny flik. Rader som börjar med `>` visas som ett citat; inled det med en egen rad, `> [!NOTE]`, `> [!TIP]` eller `> [!WARNING]`, för att i stället visa det som en framhävd ruta.

## Publicera en privat anteckning

**Anteckningar → Privata anteckningar** är medvetet enklare. Det är samma redigerare, som säger **Privat · Bara de som kan se den här incidenten kan läsa detta**, med anteckningen, **Mallar**, **Utkast med AI** och **Bifoga** för filer, som bara de som kan läsa anteckningen kan öppna. Raden **Skriv en privat anteckning…** högst upp i incidentens flöde öppnar den där. Via API:t är privata anteckningar `/api/incident-internal-note`.

Ingen publiceringstid, ingen kryssruta för prenumeranter — anteckningen stämplas när den skapas.

Båda sorternas anteckningar skrivs i Markdown-redigeraren, som kapslar listpunkter med **Öka indrag** och **Minska indrag** — eller Tab och Shift+Tab — och behåller listorna, länkarna och formateringen i det du klistrar in från Word, Google Docs eller en annan OneUptime-sida. Ctrl+Z ångrar ett indrag, och i visuellt läge även blocken och inklistringarna som redigeraren infogade, i ordning med det du skrev. Ett kodblock som kopieras från en anteckning klistras in igen som ett kodblock, och ett ord som kopieras ut ur ett som inline-kod. Se [Deklarera en incident](/docs/incidents/declaring-incidents#steg-1-incidentdetaljer).

## Privata incidenter tar bara privata anteckningar

En privat incident finns inte på någon statussida och meddelar inga prenumeranter (se [Håll en incident borta från statussidan](/docs/incidents/states-and-severities#håll-en-incident-borta-från-statussidan)), så en offentlig anteckning på den skulle inte nå någon av dem den skrevs för. OneUptime erbjuder därför ingen:

- **Sidan med offentliga anteckningar** säger "Den här incidenten är privat, så det går inte att lägga till offentliga anteckningar på den. Använd en privat anteckning." där redigeraren fanns, med knappen **Lägg till privat anteckning** som öppnar dess privata anteckningar. I redigeraren högst upp i dess flöde är **Offentlig** låst och säger samma sak.
- **När dess tillstånd ändras** fäller dialogrutan in en privat anteckning under **Lägg till en privat anteckning** i stället för den offentliga, och frågar inte om prenumeranter. Massåtgärden **Ändra tillstånd** lägger till sin anteckning som en privat anteckning på varje privat incident den flyttar, och meddelar ingen om dem.
- **I Slack och Microsoft Teams** sparar en 📣 eller 📢 på ett meddelande i dess kanal meddelandet som en privat anteckning, och bekräftelsen säger varför.
- **Via API:et, arbetsflöden och OneUptime AI** avvisas en offentlig anteckning på den med samma mening, och en tillståndsändring som skickas med en sådan avvisas helt, så tillståndet ändras inte. En SLA-regels påminnelser om offentliga anteckningar väntar tills den är offentlig igen; dess privata påminnelser publiceras som vanligt.

Offentliga anteckningar som publicerades innan incidenten gjordes privat finns kvar. Du kan fortfarande läsa, redigera och ta bort dem, men inget erbjuder att meddela prenumeranter om dem. Gör incidenten offentlig igen och slå på **Synlig på statussidan**, så visas de på dess statussidor igen och nya offentliga anteckningar kan läggas till. Incidentepisoder fungerar på samma sätt.

## Bilagor på anteckningar

Båda sorternas anteckningar tar emot bifogade filer via redigerarens knapp **Bifoga**, och båda visar en lista över bilagor under anteckningens text med en länk **Download attachment** per fil.

Där de skiljer sig åt är vem som kan hämta filen:

- **Bilagor på offentliga anteckningar** kan laddas ner av statussidans besökare via en väg på statussidan, tillsammans med själva anteckningen.
- **Bilagor på privata anteckningar** kan bara nås via det autentiserade instrumentpanels-API:t. Det finns ingen väg på statussidan för dem.

Det gör bilagor till samma val mellan offentligt och privat som anteckningens text. En bild till tidslinjen som kunderna ser hör hemma på en offentlig anteckning; en konfigurationsdump på en privat.

Bilder följer samma val. En bild som du klistrar in eller drar in i en anteckning, eller lägger till med **Ladda upp bild**, lagras i incidentens projekt och visas inuti anteckningen, och vem som kan se den följer anteckningen:

- **I en privat anteckning** — eller i en offentlig anteckning innan den har publicerats — visas en bild bara för de av projektets medlemmar som får läsa anteckningen, eller en annan post som visar bilden, inloggade på det sätt som projektet kräver, och för personen som lade till den. En medlem vars roll bara läser monitorer ser den inte, inte ens med dess adress. Alla andra som öppnar dess adress ser ingenting, som om det inte fanns någon bild där.
- **I en offentlig anteckning** visas en bild för alla som kan se anteckningen: på statussidan och i e-postmeddelandena som prenumeranterna får. En offentlig anteckning visas med sin incident, aldrig utan: medan incidenten är dold för statussidor eller privat visas bilderna i dess anteckningar också bara för de av projektets medlemmar som får läsa dem.

Varje uppladdning börjar privat, från instrumentpanelen och från API:t. En bild kan bara ses av alla så länge något som dina statussidor visar har den i sig: en offentlig anteckning medan dess incident, episod eller underhållshändelse visas på statussidor, ett meddelande från tidpunkten då det börjar visas, incidentens beskrivning medan incidenten är **Synlig på statussidan** och inte privat, dess efteranalys när den också har publicerats där, en episods eller en underhållshändelses beskrivning medan den visas på statussidor (aldrig medan episoden är privat), och statussidans egna beskrivningar av översikt, grupper och resurser. När det upphör — incidenten döljs eller görs privat, bilden redigeras bort, anteckningen eller incidenten tas bort — är bilden privat igen, om inte något annat som dina statussidor visar fortfarande har den i sig. Ett formulärs beskrivning och tackmeddelande visar sina bilder för alla på samma sätt, medan formuläret tar emot inskick.

En privat bild följer det som medlemmen får läsa, var den än visas: i en anteckning, en beskrivning, en mall, ett anpassat fält eller en monitors incidentinställningar ser en medlem den när medlemmen får läsa någon av posterna som visar den. En bild som ingen post visar längre — borttagen ur texten, eller dess anteckning eller incident raderad — visas bara för personen som lade till den, så att ta bort en bild är sättet att ta tillbaka den. Personen som lade till en bild ser den alltid, vilket gör att den fortsätter att visas medan personen skriver, innan anteckningen har sparats.

Att läsa en anteckning via API:t, Terraform eller ett arbetsflöde visar bara bilagorna som läsaren får öppna: filer från anteckningens projekt och offentliga filer. En bilaga som en anteckning nämner från ett annat projekt utelämnas från listan, som om anteckningen inte hade den.

## Generera en anteckning med AI

Redigeraren har en knapp **Utkast med AI**, på båda anteckningssidorna och högst upp i flödet. Den skickar incidenten till ditt projekts [LLM-leverantör](/docs/ai/llm-provider) och lägger in den genererade Markdown-texten i anteckningen, där du redigerar den innan du publicerar — inget publiceras automatiskt.

| Dialog                             | Vad den skriver                                                      | Mallar                                                            |
| ---------------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------- |
| **Skapa offentlig anteckning med AI**   | En anteckning till kunderna, utifrån en analys av incidentens data.  | **Status Update**, **Resolution Notice**, **Maintenance Update**  |
| **Skapa privat anteckning med AI**  | En intern teknisk anteckning.                                        | **Investigation Update**, **Technical Analysis**, **Shift Handoff** |

Bakom knappen skickar instrumentpanelen en begäran till `/incident/generate-note-from-ai/{incidentId}` med den valda mallen och en anteckningstyp `public` eller `internal`.

Det som skickas är incidentens text. En bild eller en fil som är inbäddad i den — en skärmbild som klistrats in i beskrivningen till exempel — ersätts av en kort notering som `[image omitted: PNG, 340 KB]`, och varje textfält kortas till 16 000 tecken, så att en enda stor inklistring aldrig tränger undan resten. Själva incidenten behåller sina bilder.

## Anteckningsmallar

Skriver ditt team samma tre uppdateringar vid varje avbrott, spara dem en gång. Redigerarens meny **Mallar** visar dem, på båda anteckningssidorna och högst upp i flödet, och väljer du en infogas den i anteckningen.

Mallar delas mellan offentliga och privata anteckningar: en enda lista över mallar tjänar båda, och samma mall kan infogas i båda sorternas anteckningar.

Platshållare i en mall — `{{incident.title}}`, `{{incident.state}}`, `{{incident.customFields.impact}}` och de andra som listas under [Anteckningsmallar](/docs/incidents/settings#anteckningsmallar) — fylls i med incidentens aktuella värden när du väljer den, både på anteckningssidorna och i dialogerna **Bekräfta** och **Lös**. Det du redan hade skrivit ändras aldrig, och en platshållare utan värde står kvar som den skrevs.

> [!IMPORTANT]
> Läs den ifyllda anteckningen innan du publicerar en offentlig: `{{incident.affectedStatusPages}}` nämner varje statussida som incidenten når, och prenumeranterna på alla av dem läser den.

Du hanterar dem under **Incidenter → Inställningar → Mallar och anteckningar → Anteckningsmallar** — kortet heter **Mallar för offentliga eller privata anteckningar för incidenter** och dess formulär är en sida: **Mallnamn** och **Mallbeskrivning**, båda obligatoriska, och sedan texten. Innan du har några säger menyn **Mallar** det och länkar dit.

## Publicera anteckningar från Slack eller Microsoft Teams

Har du anslutit en arbetsyta behöver de som ingriper aldrig lämna kanalen. Både Slack och Microsoft Teams erbjuder en åtgärd för att lägga till en anteckning som öppnar en dialog med en rullgardinsmeny **Note Type** — **Public Note** (publicerad på statussidan) eller **Private Note** (bara de som kan se incidenten kan läsa den) — och en textruta **Note**, och som skriver resultatet direkt på incidenten. På en privat incident frågar den inte efter **Note Type** och lägger till en privat anteckning: se [Privata incidenter tar bara privata anteckningar](#privata-incidenter-tar-bara-privata-anteckningar).

Tre detaljer som är värda att känna till:

- **Skydd mot dubbletter** — varje anteckning registrerar Slack-meddelandet som den kom från (`postedFromSlackMessageId`, i formatet `channel_id:message_ts`), så att flera personer som reagerar på samma meddelande ger en anteckning, inte fem.
- **Anteckningar ekar tillbaka** — att publicera båda sorternas anteckningar skickar också ett meddelande in i den anslutna incidentkanalen, eftersom anteckningens flödespost skapas med aviseringar till arbetsytan påslagna. En offentlig anteckning som väntar på godkännande skickas dit när den har publicerats: se [Godkännande av offentliga anteckningar](#godkännande-av-offentliga-anteckningar).
- **Publicerad som den som frågade** — en anteckning från dialogen eller från en reaktion publiceras med den personens OneUptime-behörigheter, så den kräver personens behörighet att publicera den sortens anteckning på incidenten. Avvisas den får personen veta varför — i ett direktmeddelande i Slack, och i konversationen i Microsoft Teams (i meddelandets tråd, vid en reaktion) — och inget publiceras.

## När en offentlig anteckning faktiskt når prenumeranterna

Att skapa en offentlig anteckning med **Meddela statussideprenumeranter** påslaget garanterar inte i sig att ett e-postmeddelande går ut. Anteckningen måste klara en kedja av kontroller, och varje misslyckande registrerar en specifik orsak i stället för att ge ett fel:

```mermaid title="Kontrollerna som en offentlig anteckning passerar innan prenumeranterna får höra om den"
flowchart TB
    note["Offentlig anteckning publicerad"] --> box{"Aviseringsrutan påslagen?"}
    box -->|Nej| skipped["Prenumeranter inte meddelade"]
    box -->|Ja| incident{"Incident på statussidor?"}
    incident -->|Nej| skipped
    incident -->|Ja| pages{"Sida inom omfånget?"}
    pages -->|Nej| skipped
    pages -->|Ja| prefs{"Prenumerant anmäld?"}
    prefs -->|Ja| sent["Meddelande skickat"]
```

1. **Meddela statussideprenumeranter** måste vara påslaget. Är det inte det stämplas anteckningen som överhoppad i samma ögonblick som den skapas. Det börjar avstängt på incidenter som deklarerades utan att meddela prenumeranterna.
2. Anteckningen måste höra till en incident som fortfarande finns.
3. Incidenten måste ha minst en monitor kopplad — utan monitorer finns det ingen resurs på en statussida att leda anteckningen till.
4. Incidentens flagga **Synlig på statussidan** (`isVisibleOnStatusPage`) måste vara sann, och incidenten får inte vara privat (`isPrivate`). En privat incident är dold för alla statussidor, vad flaggan än säger — se [Håll en incident borta från statussidan](/docs/incidents/states-and-severities#håll-en-incident-borta-från-statussidan).
5. Varje statussida som incidenten når måste ha **Visa incidenter** (`showIncidentsOnStatusPage`) påslaget. Sidorna som den når är de som visar dess monitorer, inskränkta till sidorna som incidenten är begränsad till, om det finns några. En incident som inte är begränsad till någon sida hoppar över sidorna som bara visar incidenter som är begränsade till dem. Se [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience).
6. Varje prenumerant måste klara sina egna inställningar — inte avregistrerad, och prenumererande på den här resursen och på händelsetypen `Incident` där sidan låter prenumeranterna välja.

> [!NOTE]
> **Aviseringar är inte omedelbara.** Jobbet som skickar dem körs en gång i minuten, så räkna med upp till ungefär en minut mellan att anteckningen sparas och att e-posten går iväg. Det är vad **Aviserar prenumeranter snart** betyder på en anteckning, och **Sending Soon** på incidentens egna aviseringar.

En offentlig antecknings rubrik följer hela resan med ett märke. Klicka på det för aviseringens statusmeddelande, som säger vad som hände:

| Märke                          | Vad det betyder                                                                                                                                   |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Prenumeranterna har inte aviserats**   | Inget skickades: anteckningen publicerades med **Meddela statussideprenumeranter** urkryssat, eller en av spärrarna ovan stängde. Orsaken är registrerad. |
| **Aviserar prenumeranter snart** | Köad, väntar på nästa körning av utskicksjobbet.                                                                                                  |
| **Aviserar prenumeranter**      | Jobbet arbetar sig igenom listan över prenumeranter.                                                                                              |
| **Prenumeranterna har aviserats**       | Varje prenumerants meddelande skickades. Statusmeddelandet visar per statussida hur många som gick ut på varje kanal.                             |
| **Aviseringen misslyckades**        | Inte alla prenumeranter fick det skickat, eller jobbet stoppades med ett fel. Statusmeddelandet säger vilket.                                     |

**Skickat betyder skickat.** Jobbet väntar på varje meddelande: ett e-postmeddelande eller ett sms räknas som skickat när e-postservern eller sms-leverantören har tagit emot det, och ett meddelande till Slack, Microsoft Teams eller en webhook när den andra sidan har svarat. Ett meddelande som avvisas, ger ett fel eller inte får något svar inom 4 minuter räknas som misslyckat, och ett misslyckande sätter märket till **Aviseringen misslyckades**; de andra prenumeranterna får det fortfarande skickat. Statusmeddelandet lyder då till exempel `Not every subscriber was sent this notification: 2 of 61 messages failed. Site 03: 41 email sent. Site 07: 16 email, 2 SMS sent; 2 email failed.` "Skickat" är så långt som OneUptime kan se: en e-postserver kan fortfarande studsa ett e-postmeddelande senare.

:::details Stora sidor och långa utskick
En statussidas prenumeranter gås igenom tills alla har nåtts, och 20 meddelanden är på väg samtidigt. Märket står kvar på **Aviserar prenumeranter** tills dess, och ett klick på det säger hur många meddelanden som har skickats hittills. Ett utskick vars server startar om eller slutar svara halvvägs fortsätter av sig självt med de prenumeranter som inte har fått det än. Se [Prenumeranter och meddelanden](/docs/status-pages/subscribers#kontrollera-vad-som-skickades).
:::

### Skicka en antecknings avisering igen

Klicka på en antecknings aviseringsmärke för att se vad som hände. En anteckning vars avisering misslyckades erbjuder **Försök med meddelandet igen**, och en vars avisering gick ut erbjuder **Skicka meddelandet igen**. Båda frågar först: bekräftelsen visar statussidorna som anteckningen skulle nå nu, med ett "upp till"-antal per kanal, eller säger att den inte skulle nå någon, och säger vad som händer. Båda sätter tillbaka anteckningen till väntande så att nästa körning tar den. **Skicka meddelandet igen** skickar den till varje statussida som incidenten når nu, även till de prenumeranter som redan har fått den. **Försök med meddelandet igen** skickar den bara till de prenumeranter som inte har fått den än, om du inte kryssar i **Skicka det igen till alla prenumeranter, även dem som redan har fått det**. Har du ändrat sidorna som incidenten är begränsad till sedan anteckningen publicerades, går den till sidorna som den är begränsad till nu. En anteckning som publicerades med **Meddela statussideprenumeranter** urkryssat erbjuder ingen av dem, eftersom den aldrig var tänkt att skickas, och ingen av dem erbjuds medan en avisering fortfarande är köad eller håller på att skickas. Offentliga anteckningar på underhållshändelser och incidentepisoder behåller bara **Försök med meddelandet igen** efter ett misslyckande.

Att skicka en antecknings avisering igen berättar för varje prenumerant vad anteckningen säger, precis som publiceringen gjorde, så det kräver behörigheten att publicera offentliga anteckningar som meddelar prenumeranterna samt behörigheten att redigera offentliga anteckningar. Via API:t är det samma uppdatering som instrumentpanelen gör, som sätter tillbaka `subscriberNotificationStatusOnNoteCreated` till `Pending`; den avvisas för en anropare utan de behörigheterna, för en anteckning som publicerades utan att meddela prenumeranterna, och medan anteckningens avisering håller på att skickas.

:::details Hur incidentens avisering 'skapad' fortsätter
Incidentens avisering 'skapad' håller också reda på statussidorna som den har skickats till fullt ut, och **Försök igen** på incidentens **Översikt** hoppar över dem. På de andra sidorna fortsätter den med de prenumeranter som inte har fått den än. Bekräftelsen för **Försök igen** erbjuder **Skicka det igen till alla statussidor, även sidorna som redan har nåtts**, vilket gör den till **Skicka igen till alla sidor**, och **Skicka igen** efter ett lyckat utskick skickar den till varje sida igen. Se [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience#lägga-till-statussidor).
:::

### Redigera en offentlig anteckning

**Att redigera en offentlig anteckning sker tyst, om du inte ber om annat.** Anteckningens redigeringsformulär har en kryssruta **Meddela prenumeranter om denna uppdatering**, urkryssad varje gång. Kryssa i den för en ändring som prenumeranterna behöver känna till, så får de den redigerade anteckningen, markerad som en uppdatering; anteckningen visar då ett andra märke för uppdateringen bredvid det ursprungliga, med sitt eget **Försök med meddelandet igen** efter ett misslyckande:

| Uppdateringens märke             | Vad det betyder                                     |
| -------------------------------- | --------------------------------------------------- |
| **Uppdatering i kö**             | Väntar på nästa körning av utskicksjobbet.          |
| **Skickar uppdatering**          | Jobbet arbetar sig igenom listan över prenumeranter. |
| **Uppdatering skickad**          | Varje prenumerant fick den redigerade anteckningen skickad. |
| **Uppdateringen misslyckades**   | Inte alla prenumeranter fick den skickad.           |
| **Uppdatering inte skickad**     | En av spärrarna ovan stoppade den.                  |

En skickad uppdatering erbjuds inte igen: redigera anteckningen med kryssrutan ikryssad för att skicka den senaste texten, eller skicka själva anteckningen igen. Har den ursprungliga aviseringen inte skickats än går ingen separat uppdatering ut — den ursprungliga tar med sig redigeringen. Håller den på att skickas just då väntar uppdateringen tills den är klar och går sedan ut. Kryssrutan och uppdateringens **Försök med meddelandet igen** kräver samma behörigheter som att skicka anteckningens avisering igen; utan dem kan du fortfarande redigera anteckningen, utan att meddela någon. Se [Prenumeranter och meddelanden](/docs/status-pages/subscribers#avisera-prenumeranter-om-en-redigering).

Det faktiska meddelandet som prenumeranterna får byggs med en mall per statussida och per kanal — e-post, sms, Slack och Microsoft Teams har var sin mall för händelsen **Incidentanteckning skapad**, med variabler för statussidans namn och URL, länken till detaljerna, de berörda resurserna, incidentens allvarlighetsgrad och titel, anteckningens text, incidentens etiketter, berörda statussidor och anpassade fält, och en avregistreringslänk per prenumerant. Standardmeddelandena via e-post, i Slack och i Microsoft Teams visar också incidentens anpassade fält som är markerade med **Ta med i aviseringar till prenumeranter**, med deras aktuella värden. Se [Prenumeranter och meddelanden](/docs/status-pages/subscribers) för hur de mallarna och kanalerna konfigureras.

## Godkännande av offentliga anteckningar

Ett projekt kan låta sina offentliga anteckningar godkännas innan kunderna läser dem, så att någon kontrollerar en uppdatering, till exempel om ett säkerhetsintrång, innan den går ut. Godkännande är avstängt tills en Projektägare eller Projektadministratör slår på det och väljer vem som godkänner: under **Incidenter → Inställningar → Mallar och anteckningar → Godkännande av offentliga anteckningar** för incidenter och incidentepisoder, och under **Schemalagt underhåll → Inställningar → Godkännande av offentliga anteckningar** för underhållshändelser. Se [Godkännande av offentliga anteckningar](/docs/incidents/settings#godkännande-av-offentliga-anteckningar).

Medan det är påslaget säger redigeraren att anteckningen publiceras när den har godkänts och nämner vem som godkänner den, och **Publicera uppdatering** blir **Skicka för godkännande**. Anteckningen sparas med märket **Väntar på godkännande** och visar under det vem som kan godkänna den och, när det finns flera steg, vilket den väntar på. Tills den har godkänts gäller för en anteckning att den:

- inte visas på någon statussida och inte i något av deras RSS- och Atom-flöden;
- inte meddelar någon prenumerant: dess avisering skickas när den publiceras, om **Avisera statussidans prenumeranter** var ikryssad. Se [Offentliga anteckningar som väntar på godkännande](/docs/status-pages/subscribers#offentliga-anteckningar-som-väntar-på-godkännande);
- inte publiceras i incidentens Slack-, Microsoft Teams-, Mattermost- eller Matrix-kanaler, och att dess ägare får veta om den först när den har publicerats;
- inte startar något arbetsflöde och hålls utanför det OneUptime AI läser, så att den aldrig dyker upp i en utkastanteckning;
- bara visar sina bilder för projektets medlemmar.

Varje ny offentlig anteckning väntar, var den än skrivs: i instrumentpanelen, via API:et, av ett arbetsflöde eller OneUptime AI, från Slack, Microsoft Teams eller Mattermost, av en SLA-regels påminnelse eller tillsammans med ett tillståndsbyte.

**Godkänna och avvisa.** De personer som steget en anteckning väntar på nämner, och medlemmarna i de team det nämner, ser **Godkänn** och **Avvisa** på anteckningen och får veta att den väntar genom de aviseringsinställningar de har valt: se [Godkännande av offentliga anteckningar](/docs/notifications/notification-settings#godkännande-av-offentliga-anteckningar). På det sista steget heter **Godkänn** i stället **Godkänn och publicera**, och anteckningen publiceras direkt, daterad till ögonblicket den publiceras, om inte dess tid valdes när den skrevs. När den har publicerats bär den märket **Godkänd** och en rad som nämner vem som godkände den, och dess post i flödet och dess meddelande i incidentens kanaler slutar med samma namn. **Avvisa** frågar **Varför avvisar du den?**, och den som skrev anteckningen ser skälet. Ingen godkänner eller avvisar en anteckning som de själva har skickat, ingen godkänner två steg av samma anteckning, och en API-nyckel godkänner ingenting: godkännare är människor.

**Skicka den igen.** En avvisad anteckning hålls borta från statussidor, märkt **Avvisad**. Den som får redigera den kan ändra den eller skicka den som den är med **Skicka för godkännande igen**; i båda fallen börjar dess godkännande om från det första steget. Att redigera en anteckning som fortfarande väntar startar också om dess godkännande: ett godkännande gäller de ord det fick sig förelagda.

**Redigera en publicerad anteckning.** En redigering väntar också. Redigeringsformuläret säger det, och **Skicka redigering för godkännande** sparar den. Statussidor fortsätter att visa anteckningen som den godkändes, anteckningen visar redigeringen under **Föreslagen redigering**, märkt **Redigering väntar på godkännande** eller, när den har avvisats, **Redigering avvisad**, och **Dra tillbaka redigering** kastar den. Filerna på en publicerad anteckning kan inte ändras medan godkännande är påslaget: publicera i stället en ny anteckning med filerna. En redigering som skickas medan någon tar ställning till anteckningen sparas inte: ladda om sidan och gör den igen.

**Stänga av godkännande.** Från och med då publiceras nya anteckningar så snart de skrivs in. En anteckning som fortfarande väntade eller avvisades erbjuder **Publicera nu** till dem som får redigera den, vilket publicerar den som den är, utan godkännande, och flödet säger det.

**Från Slack, Microsoft Teams och Mattermost.** Formuläret för att lägga till en anteckning säger att en offentlig anteckning publiceras på statussidan när den har godkänts. Den som skickar en får veta att den har skickats för godkännande och vem den väntar på: i ett meddelande som bara den personen ser i Slack och Mattermost, och i konversationen i Microsoft Teams. En anteckning som sparas från en 📣- eller 📢-reaktion säger samma sak i sin bekräftelse. Kanalen får höra om anteckningen när den publiceras.

**Godkänna från Slack, Microsoft Teams och Mattermost.** Godkännare som slår på Slack, Microsoft Teams eller Mattermost för **Godkännande av offentliga anteckningar** under **Användarinställningar → Aviseringsinställningar** får anteckningen där, i ett direktmeddelande från OneUptime: vem som skickade den, vilket steg den väntar på och knappar för att godkänna den, avvisa den eller öppna den i OneUptime. Ett tryck avgör som det OneUptime-konto deras chattkonto är kopplat till, enligt samma regler som knapparna på anteckningen, och även där kräver ett avvisande en motivering. Bara de ser svaret. Om någon annan avgjorde först, eller om anteckningen eller dess steg ändrades efter att meddelandet skickades, avgörs ingenting och svaret säger vad som hände. När anteckningen är avgjord ändras varje godkännares meddelande om den så att det säger vad som hände, och bara länken till OneUptime finns kvar. När godkännandestegen ändras medan den väntar ändras meddelandena om ett steg som den inte längre väntar på på samma sätt, och likaså meddelandet till den som dess steg inte längre tillfrågar; de som den nu väntar på får ett eget meddelande med knapparna. Se [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams) och [Mattermost](/docs/workspace-connections/mattermost).

Flödet registrerar varje steg som en post av typen `PublicNoteApproval`: en anteckning skickad för godkännande, godkänd eller avvisad, en tillbakadragen redigering eller en anteckning publicerad utan godkännande. Dessa poster publiceras inte i chattkanaler; den publicerade anteckningen gör det.

## Incidentens flöde

Kortet **Incidentflöde** står längst ner i den vänstra kolumnen på incidentens sida **Översikt**. Det är incidentens historia som en tidslinje. Varje dag har en rubrik med sitt datum, säger när det är i dag eller i går och anger tidszonen som tiderna står i: den från dina användarinställningar, annars webbläsarens. Varje post visar tiden då den hände, om inte posten ovanför hände samma minut, och under den senaste timmen även hur länge sedan; peka på tiden för fullständigt datum och klockslag. Bredvid tiden står ikonen för postens typ och en mening som börjar med avataren och namnet på den som orsakade den. Det som någon har skrivit, som en anteckning eller en grundorsak, står för sig i ett kort under meningen. Tre eller fler poster av samma typ i rad inom fem minuter, som jouruppdateringar, aviseringar till ägare eller prenumeranter eller regler som kördes, fälls ihop under den första, bakom en knapp som visar resten. Som standard står de senaste posterna överst.

Vissa poster har extra detaljer — en avisering till ägarna nämner till exempel ägarna den nådde och dem den inte nådde, med skälet, och en avisering till prenumeranterna listar varje statussida som den gick till, med antalet skickade och misslyckade meddelanden på varje kanal och ämnet som dess e-post gick ut med, följt, när den skickade några, av värdena i anpassade fält som den lade in i ett meddelande, under **Custom fields sent**. De detaljerna fälls ut under posten: **Visa ägare** på en avisering till ägarna, **Visa hela rapporten** på grundorsaken som en AI-utredning publicerade och **Visa detaljer** på de övriga. **Dölj detaljer** fäller ihop dem igen.

En anteckning skrivs högst upp på kortet, i anteckningssidornas redigerare, så att incidenten och dess tidslinje syns medan du skriver:

- **Skriv en privat anteckning…** — redigeraren från sidan **Privata anteckningar**, öppnad från raden med den texten: skriv anteckningen, och sedan **Lägg till anteckning**.
- **Lägg till offentlig anteckning** — redigeraren från sidan **Offentliga anteckningar**, öppnad bredvid den raden eller med **Publicera uppdatering** högst upp på sidan: skriv anteckningen, och sedan **Publicera uppdatering**. Mallar, **Utkast med AI**, bilagor, **Avisera statussidans prenumeranter** med vem den når, och **Förhandsgranskning** finns alla där. Anteckningen publiceras nu; för att bakåtdatera den väljer du **Publicerad nu**.

Den öppna redigeraren säger alltid vilken av de två du skriver. **Privat** och **Offentlig** i den gör om det du har skrivit till den andra sorten, om du inte redan har börjat på en anteckning av den sorten: då går de till det utkastet, och din text stannar där den var. Den som bara får skriva den ena sorten erbjuds den. För den som inte får skriva någon av dem är **Publicera uppdatering** låst, med namnet på den saknade behörigheten. När en anteckning har publicerats fälls redigeraren ihop och flödet visar den.

Kortets rubrik har också en meny **Åtgärder**, så att du kan agera utan att lämna tidslinjen:

- **Kör runbook** — starta ett [runbook](/docs/runbooks/index) för den här incidenten.
- **Kör jourpolicy** — larma en eller flera policyer på begäran. Varje policy du väljer larmar sina personer tills någon av dem svarar eller incidenten är löst, även när någon redan har bekräftat incidenten. Den är avstängd på en löst incident, och arkiverade policyer, som inte larmar någon, erbjuds inte. Slå på **Larma dem som observatörer** för att i stället hålla policyernas personer informerade: deras svar säger bara att de har sett larmet, och incidenten bekräftas inte.

Allt annat finns bakom knappen **⋯** bredvid, samma knapp **Fler alternativ** som en tabellkorts rubrik har, så att rubriken visar så få knappar som möjligt:

- **Nyaste först** / **Äldsta först** — ordningen som flödet läses i. En bock markerar den som används, och din webbläsare kommer ihåg valet för varje incidents flöde.
- **Filtrera efter händelsetyp** — en dialog med flödets händelsetyper, var och en med ikonen som dess poster har, och en sökruta när listan är lång. Kryssa i de som ska visas och välj **Använd filter**; med inget ikryssat visas varje händelsetyp. Medan flödet är filtrerat säger en ruta ovanför det hur många händelsetyper det visar, med ett märke för var och en, **Redigera filter** och **Rensa filter**. Filtret sparas inte: lämna incidenten, så visar dess flöde allt igen.
- **Uppdatera** — hämtar flödet igen.

> [!NOTE]
> **Flödet kan bara växa, och det är inte din granskningslogg.** API:t tillåter att flödesposter skapas och läses men inte att de uppdateras eller tas bort, så att ingen i tysthet kan skriva om en incidents historik. Det är inte heller permanent: på installationer med fakturering tas flödesrader som är äldre än tre år bort. För ett varaktigt register över vem som ändrade vad använder du **Avancerad → Granskningsloggar** i incidentens sidomeny.

## Vad flödet registrerar

Flödesposter skrivs av själva incidenttjänsten, av båda anteckningstjänsterna, av tillståndstidslinjen, av ändringar av ägare och medlemmar, av länkning och avlänkning av larm, av regelmotorerna, av jourens körning, av körningarna av AI-utredningen och efteranalysen, och av cronjobben för aviseringar. Händelsetyperna omfattar:

- **Själva incidenten** — `IncidentCreated`, `IncidentUpdated`, `IncidentStateChanged`. En post `IncidentUpdated` registrerar vad en redigering ändrade: titeln, beskrivningen, rotorsaken, åtgärdsanteckningarna, etiketterna, allvarlighetsgraden, monitorerna och statusen som sattes på dem, och statussidorna som lades till i eller togs bort från incidentens omfång. Den har en rad för varje värde som ändrades och ingen för ett värde som sparades som det var, så att spara ett kort utan ändringar, eller en API-klient eller ett arbetsflöde som skriver tillbaka incidenten som den är, lägger inte till någon post alls. Text som läses likadant är densamma (radbrytningar och blankstegen runt den undantagna), och etiketter är samma uppsättning i vilken ordning som helst; ett värde som rensades läses som borttaget, och att ta bort alla etiketter som "All labels removed.". Ett larms poster **Alert updated** fungerar på samma sätt.
- **Anteckningar och rapporter** — `PublicNote`, `PublicNoteApproval`, `PrivateNote`, `RootCause`, `RemediationNotes`, `PostmortemNote`. En post `PostmortemNote` skrivs när efteranalysens anteckning ändras, inte varje gång efteranalysen sparas.
- **Personer** — `OwnerUserAdded`, `OwnerTeamAdded`, `OwnerUserRemoved`, `OwnerTeamRemoved`, `IncidentMemberAdded`, `IncidentMemberRemoved` och `ChannelMemberAdded`, som visas som **Kanalmedlem tillagd**, för någon som lagts till i incidentens Slack-, Mattermost- eller Matrix-kanal från dess sida. Se [Vem som är i en posts kanal](/docs/workspace-connections/slack#vem-som-är-i-en-posts-kanal).
- **Länkade larm** — `AlertLinked` och `AlertUnlinked`, som visas som **Larm länkat** och **Larm avlänkat**.
- **Aviseringar** — `OwnerNotificationSent`, `SubscriberNotificationSent`, `OnCallPolicy`, `OnCallNotification`.
- **Automatisering** — `LabelRuleExecuted`, `OwnerRuleExecuted`, `PrivacyRuleExecuted`, `OnCallRuleExecuted`, `AutoRemediation` och `EpisodeNotOpened`, som visas som **Episod inte öppnad**, när en grupperingsregel matchade incidenten men inte kunde öppna en episod för den: posten säger varför, och incidenten ligger inte i någon episod förrän du lägger till den i en.
- **Videosamtal** — `VideoCallStarted`, `VideoCallFailed`, `VideoCallTranscriptAdded`, `VideoCallTranscriptRemoved` och `VideoCallSummary`: ett samtal som startades för incidenten, med dess anslutningslänk, orsaken till att en leverantör inte kunde starta ett, ett samtals transkription, tillagd av någon, läst från leverantören eller borttagen, eller det OneUptime AI läste i den, som också publiceras i incidentens kanaler. Se [Videosamtal](/docs/workspace-connections/video-calls).

Jourposterna berättar hur varje larm gick. Posten för ett larm skrivs medan dess aviseringar skickas, innan OneUptime vet om de kommer fram, och nämner de kanaler som de går ut via: "On-call policy Payments is paging Nitin Kumar via push notification and email at Level 1 of 3." En avisering som personens ”Så når man mig” skickar senare, till exempel ett samtal tio minuter senare, får en egen post ("… is paging Nitin Kumar again via phone call …"), och det gör även en som inte kunde skickas ("… could not page Nitin Kumar via email …"). Det gör också ett samtal som personen inte tog, när Twilio meddelar att det ringde ut eller att linjen var upptagen: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3." Ett samtal som röstbrevlådan svarade på räknas också som obesvarat, och posten säger om ett meddelande lämnades: "… It went to voicemail, and a message was left." Varje kanal nämns en gång per larm, så en push som upprepas tills någon svarar lägger inte till en rad varje minut. Ett svar nämner aviseringen det kom från: "Nitin Kumar acknowledged the page from on-call policy Payments at Level 1 of 3 via phone call." Ett larm som kvitterades på annat sätt, till exempel i själva OneUptime eller i appen OneUptime On-Call, nämner ingen kanal. Feeden säger aldrig varför en avisering inte kunde skickas, eftersom en leverantörs orsak kan innehålla ett telefonnummer eller en e-postadress: incidentens **Aviseringsloggar** och personens egna **Jourloggar** visar varför.

Varje typ får sin egen ikon, så att du kan skumma ett långt flöde och plocka ut tillståndsändringarna ur pratet. AI-genererad analys av rotorsaken markeras särskilt och återges i ett begränsat Markdown-läge. Posten **Incident skapad**, posten som registrerar en ny titel och posterna för att gå in i eller lämna en episod visar en titel exakt som den skrevs: de escapar `\`, `[`, `]`, `*`, `_`, `~`, backticks och \< i den, så att en titel inte kan bli en bild, rå HTML, ett Slack-omnämnande som \<!here\>, en länk vars text döljer vart den går, eller fetstil, kursiv eller kod. En adress i en titel visas fortfarande som en länk till samma adress.

Varje post anger vem som gjorde ändringen: personen, med sin bild, eller, för en ändring som gjordes med en API-nyckel för projektet, till exempel en incident som Jira Automation öppnar via API:t eller en anteckning som ett skript publicerar, nyckeln, med det namn den hade då och märkt **API-nyckel**, så som granskningsloggen anger den. En ändring som OneUptime gjorde själv, via en regel eller ett aviseringsjobb, anger ingen. Dess meddelande i incidentens Slack- och Microsoft Teams-kanaler börjar med samma person eller nyckel, aldrig med personen som posten handlar om; den som har kopplat sitt konto där nämns som den arbetsytan känner hen. När ett arbetsflöde eller en monitor ger någon en roll anger posten arbetsflödet eller monitorn, och den som ger sig själv en roll visas som den som tog den. Varje persons namn länkar till hens sida under **Användare**.

Att länka ett larm registreras också på larmet. Larm har ett eget flöde, där samma ändring visas som **Länkat till incident** (`LinkedToIncident`) eller **Avlänkat från incident** (`UnlinkedFromIncident`), med incidentens namn. Bara incidentens poster **Larm länkat** och **Larm avlänkat** publiceras i Slack och Microsoft Teams, så att varje länk tillkännages en gång. En incident som deklareras från larm får en enda post **Larm länkat** som listar dem alla i stället för en per larm, och titeln på ett privat larm eller en privat incident utelämnas från den andra sidans post. Se [Länkade larm](/docs/incidents/linked-alerts).

Flöden respekterar incidenters sekretess: för privata incidenter filtreras flödet på samma sätt som incidenten.

## Ägare

Ägare är personerna och teamen som ansvarar för en incident. De är mottagarna av aviseringarna om allt som händer med den — och de är anledningen till att en incident inte går obemärkt förbi medan alla tror att någon annan tar hand om den.

Öppna **Team → Ägare** i incidentens sidomeny. Kortet **Ägare** visar ett märke med ett antal och beskriver ägare som personerna och teamen som ansvarar för den här incidenten och som meddelas om ändringar, med en löpande räkning som "2 people · 1 team". Ägare visas som överlappande avatarer; håller du muspekaren över en visas personens e-postadress, eller så markeras posten som ett **Team**. Incidentens **Översikt** nämner också ägarna i rubriken, team först: upp till tre, sedan en länk till resten på den här sidan. Så länge incidenten är öppen öppnar **Lägg till** under dem samma lista som **Lägg till ägare** på den här sidan, direkt i rubriken: klicka på en person eller ett team för att göra dem till ägare — rubriken nämner dem direkt, och listan förblir öppen för nästa. Så länge en öppen incident saknar ägare står **Lägg till** på deras plats och öppnar samma lista; en löst incident visar **Inga**.

- Klicka på **Lägg till ägare** för att öppna en väljare med en sökruta för personer eller team.
- Klicka på borttagningskontrollen på en avatar för att öppna bekräftelsen **Ta bort ägare**, och sedan på **Ta bort**.
- Finns det inga ägare än säger kortet det och uppmanar dig att lägga till en kollega eller ett team, så att de meddelas om ändringar.

Användare som äger och team som äger är separata poster — att lägga till ett team gör varje medlem i teamet till ägare när det gäller aviseringar, utan att lista dem var för sig. Via API:t är de `/api/incident-owner-user` och `/api/incident-owner-team`.

Bara projektets egna team och medlemmar kan vara ägare. Väljaren erbjuder bara dem, och ägare som läggs till via API:t, Terraform eller ett arbetsflöde hålls till samma sak: ett team från ett annat projekt, eller någon som inte är medlem i projektet, avvisas.

## Hur ägare tilldelas

Det finns fem vägar in på listan över ägare:

- **Vid deklarering** — den som deklarerar en incident blir ägare, och **Ägare** under **Fler fält** i **Deklarera incident** lägger till fler: varje team som personen är medlem i finns ett klick bort under fältet. Se [Vem som äger den](/docs/incidents/declaring-incidents#vem-som-äger-den).
- **Från en incidentmall** — mallar har ett fält **Ägare**: personerna och teamen som äger incidenten och meddelas när den skapas eller uppdateras, valda från samma lista som **Lägg till ägare**. Att skapa en incident från mallen förifyller dem, och de läggs till innan incidentens Slack- och Microsoft Teams-kanaler skapas, så att en aviseringsregel som frågar vem som äger incidenten matchar dem, och en regel som bjuder in incidentens ägare till en ny kanal också bjuder in dem. Instrumentpanelen, och ett arbetsflödes steg **Skapa Incident (en post)** med en vald **Incidentmall**, lägger till dem utan aviseringen "du har lagts till"; ett [formulär](/docs/forms/on-submit) med en mall meddelar dem och håller tillbaka incidentens avisering **Incident skapad** tills de har lagts till. Se [Deklarera en incident](/docs/incidents/declaring-incidents).
- **Från Ägarregler för incidenter** — matchande regler lägger till ägare automatiskt när incidenten skapas, och igen när dess allvarlighetsgrad eller etiketter ändras.
- **Vid skapande via API:t** — användare och team som anges som ägare med skapandeanropet läggs till på samma sätt, innan kanalerna skapas, och utan aviseringen "du har lagts till".
- **By hand** — kontrollen **Lägg till ägare** på sidan **Ägare**, när som helst under incidenten, eller **Lägg till** under ägarna i rubriken på **Översikt** så länge den är öppen.

Att lägga till samma person två gånger är ofarligt; ägare som redan är tilldelade dupliceras inte.

## Ägarregler för incidenter

**Ägarregler för incidenter** tilldelar automatiskt användare och team som ägare när matchande incidenter skapas — dirigeringslagret som gör att en databasincident hamnar hos databasteamet utan att någon behöver tänka på det. Du hittar dem under **Incidenter → Regler → Ägarregler**, och resten av automatiseringen av incidenter beskrivs i [Incidentinställningar och automatisering](/docs/incidents/settings).

Regelformuläret har två steg — **Matcha**, villkoren som en incident måste uppfylla, och sedan **Ägare**, det som regeln lägger till:

- **Ägare** — **Lägg till ägare** öppnar en lista med personer och team; klicka på var och en för att lägga till den, och ta bort ett val med **×** på dess märke. När regeln matchar läggs varje vald person och varje valt team till som ägare, och ägare som redan är tilldelade dupliceras inte.
- **Ärv ägare**, hopfällt under **Ägare** — tilldela ägare från relaterade enheter i stället för att nämna dem. **Ärv ägare från monitorer** gör varje ägare till incidentens monitorer till ägare av incidenten, och **Ärv ägare från värdar**, **Ärv ägare från Kubernetes-kluster**, **Ärv ägare från Docker-värdar**, **Inherit Owners From Podman Hosts** och **Ärv ägare från tjänster** gör samma sak för de resurserna. Sist i avsnittet listar **Skaparens team** team: när den som deklarerar en matchande incident är med i ett av dem blir det teamet också ägare. Se [Skaparens team](/docs/configuration/label-and-owner-rules#skaparens-team).

En ny regel måste lägga till någon: välj minst en ägare, slå på ett reglage under **Ärv ägare**, eller lägg till ett team under **Skaparens team**. API:t och Terraform avvisar också en ny regel som inte lägger till någon. Dess **Namn** fylls i utifrån ägarna som du väljer — eller, på en regel som bara ärver, utifrån dess reglage (_Ärv ägare från: monitorer_) — tills du skriver ett eget namn. Att redigera en regel kräver aldrig ägare, så en äldre regel som inte lägger till något kan fortfarande byta namn eller stängas av; listan markerar den med **Lägger inte till något**. Se [Etikett- och ägarregler](/docs/configuration/label-and-owner-rules).

**Avisera ägare**, under **Fler fält**, styr om folk får veta det. Låt det vara påslaget för riktig dirigering; stäng av det för att lägga till ägare tyst — användbart när en regel är en administrativ bekvämlighet och inte ett larm.

Varje körning av en regel skrivs i incidentens flöde, så att du alltid kan se om en person lades till av en regel eller av en människa.

Regler körs när en incident deklareras, och igen varje gång dess allvarlighetsgrad eller etiketter ändras medan den är öppen. En incident som höjs till en allvarlighetsgrad som en regel matchar, eller får en etikett som en regel matchar, får då den regelns ägare, aviserade som regeln säger, och dess flöde säger att regeln nu matchar den, och varför: så tar ett team över en incident så snart det visar sig att den berör hela organisationen. Ägare tas aldrig bort när incidenten slutar matcha.

## Vad ägarna meddelas om

Fem jobb meddelar ägarna, och vart och ett körs en gång i minuten:

| Avisering                  | När                                                          | E-postens ämne                                                 |
| -------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------- |
| **Incident skapad**        | Ungefär en minut efter att incidenten har deklarerats.       | `[New Incident {number}] - {title}`                            |
| **En anteckning publicerades** | En offentlig *eller* privat anteckning publiceras.       | `[Update Incident {number}] - {title}`                         |
| **Tillståndet ändrades**   | Incidenten går till ett annat tillstånd.                     | `[{State} Incident {number}] - {title}`                        |
| **Du lades till**          | Du läggs till som ägare.                                     | `You have been added as the owner of Incident {number} - {title}` |
| **Fortfarande inte löst**  | En påminnelse, styrd av tidpunkten för incidentens nästa påminnelse. | `[Reminder] Incident {number} is still {state} - {title}` |

Varje avisering går ut på kanalerna som personen har slagit på under **Användarinställningar → Aviseringsinställningar** — e-post, sms, röstsamtal, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost eller webhook — som avgör vad som faktiskt skickas. Varje mottagare kan stänga av var och en av dem för sig — inställningarna per användare handlar om att skicka dig aviseringarna om skapad incident, publicerad anteckning, ändrat tillstånd, tillagd ägare, tilldelad medlem och påminnelse om att den fortfarande är öppen. Den som bara vill ha ett samtal vid tillståndsändringar kan få exakt det. Se [Incidentstatusar och allvarlighetsgrader](/docs/incidents/states-and-severities) för vad en tillståndsändring betyder. Om OneUptime stannar medan det skickar en avisering får de personer det ännu inte hade nått den när OneUptime är tillbaka, några minuter försenad, och ingen får den två gånger.

**Incidenter utan ägare är inte tysta.** Har en incident inga ägare alls faller aviseringsjobben tillbaka på Projektägare, så att inget tappas bort. Aviseringen **Incident skapad** väntar först på incidentens ägare: den skickas ungefär en minut efter att incidenten har deklarerats till alla ägare den har då, även ägare som ett skript, ett arbetsflöde eller API:et lägger till direkt efter att den skapats, och bara till Projektägare om den fortfarande inte har några. Den som incidentens jourlarm redan har nått får inget nytt besked. Startar OneUptime om medan incidenten deklareras skickas aviseringen ändå, högst några minuter senare.

**Flödet visar i efterhand vem som fick besked.** Under **Visa ägare** nämner aviseringens post ägarna den nådde och dem den inte nådde, med skälet, till exempel att aviseringen är avslagen i deras inställningar. Nådde den ingen säger posten det. En avisering som är avslagen som standard, som den om en anteckning, lämnar ingen post så länge ingen ägare har slagit på den. Kortet **Vem som fick besked** på **Översikt** visar på vilken kanal var och en fick besked, och vad som misslyckades.

## Nästa steg

:::cards
- [Incidentinställningar och automatisering](/docs/incidents/settings): Ägarregler, anteckningsmallar och resten av automatiseringen.
- [Prenumeranter och meddelanden](/docs/status-pages/subscribers): Var offentliga anteckningar hamnar och vem som tar emot dem.
- [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience): Vilka statussidor en incidents anteckningar når.
- [Incidentstatusar och allvarlighetsgrader](/docs/incidents/states-and-severities): Tillståndsmaskinen som driver halva flödet.
:::
