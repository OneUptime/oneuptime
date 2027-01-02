# Bjud in personer

Personer kommer in i ett projekt genom en inbjudan. Du bjuder in en persons e-postadress till ett team, personen accepterar, och därefter bestämmer teamet vad personen kan göra. Den här sidan visar hur du bjuder in personer, vad de ser och hur du ändrar eller avslutar deras åtkomst senare.

:::cards
- [Bjud in någon](#bjud-in-någon): En e-postadress och ett team.
- [Acceptera en inbjudan](#acceptera-en-inbjudan): Vad den inbjudna ser och gör.
- [Ändra någons team](#ändra-någons-team): Ge mer åtkomst, eller mindre.
- [Ta bort någon](#ta-bort-någon-från-projektet): Vad det innebär att lämna projektet.
:::

## Så fungerar en inbjudan

```mermaid title="Från inbjudan till medlem"
flowchart TB
    invite["Du bjuder in en e-post-<br/>adress till ett team"] --> sent["Inbjudan skickad:<br/>ingen åtkomst ännu"]
    sent --> mail["Personen får ett e-post-<br/>meddelande: skapa ett<br/>konto eller logga in"]
    mail --> decide{"Accepterar<br/>personen?"}
    decide -->|"Acceptera"| member["Medlem: teamets<br/>behörigheter gäller"]
    decide -->|"Avböj"| deleted["Inbjudan<br/>tas bort"]
```

- **Teamet bestämmer vad personen kan göra.** Ingen har egna behörigheter: en person kan göra det som teamen personen är med i tillåter. Se [Användare, team och behörigheter](/docs/permissions/index).
- **Ingenting ges innan personen accepterar.** En väntande inbjudan visas som **Inbjudan skickad** och ger ingen åtkomst till projektet. På en egenvärdad server kan en huvudadministratör [låta personer gå med utan inbjudan](#lägg-till-personer-utan-inbjudan).
- **En accept gäller hela projektet.** När en inbjudan accepteras, accepteras också alla personens andra inbjudningar till samma projekt. En medlem som du senare lägger till i ett annat team är med direkt, utan något att acceptera.

## Innan du börjar

- **En roll som kan bjuda in.** Projektägare, Projektadministratör eller en roll med behörigheten **Invite New Members**. Du kan bara bjuda in personer till ett team där du själv har behörigheterna, eftersom en inbjudan ger dem teamets åtkomst.
- **I OneUptime Cloud: plats i din plan.** Varje person i projektet är en plats på fakturan, från det ögonblick personen bjuds in. Free-planen har plats för en person. Se [Fakturering och användning](/docs/configuration/billing#din-plan-och-dina-platser).
- **Inga SCIM Push Groups.** Så länge din identitetsleverantör styr projektets team via SCIM Push Groups bjuder du in och tar bort personer där, inte i OneUptime.

## Bjud in någon

:::steps
### Öppna Användare

Gå till **Produkter → Inställningar → Användare**. Listan **Användare** visar alla i projektet, deras team och om de har gått med.

### Klicka på Bjud in användare

Klicka på **Bjud in användare**. Dialogen **Bjud in ny användare** öppnas.

### Ange e-postadressen

Skriv adressen i **E-post**. Medan du skriver föreslår **E-post** projektets personer efter namn eller adress och visar vem som är **Inbjuden** och vem som är **Redan i det här teamet**: klicka på en av dem för att fylla i adressen. På en egenvärdad server får en huvudadministratör också serverns andra konton föreslagna, markerade med **Inte i det här projektet än**, och det får även alla som får bjuda in personer, när en huvudadministratör tillåter det i Admin Dashboard. För en adress du skriver själv ber dialogen också om ett **Namn**, som är valfritt: har personen inget OneUptime-konto ännu skapas det med det namnet. Tills personen accepterar visar projektet personen med det namnet, eller bara med adressen, aldrig med namnet eller bilden från personens eget konto. Inbjudningsformulären i Admin Dashboard föreslår personer på samma sätt.

### Välj teamet

**Team** börjar på projektets medlemsteam: teamet som har Projektmedlem för hela projektet, annars det som heter Members. Välj ett annat team för att ge mer eller mindre åtkomst. **Team** är tomt när projektet inte har något sådant team, eller när du inte själv kunde bjuda in någon till det.

### Skicka inbjudan

Klicka på **Bjud in**. OneUptime skickar inbjudan via e-post och öppnar personens sida. Personen visas som **Inbjudan skickad** tills inbjudan har accepterats.

På en egenvärdad server som inte kan skicka e-post ännu skickas inget mejl, och personen visas som **Inbjuden**. En huvudadministratör ser först **Skicka deras inbjudningslänk**: kopiera länken, skicka den själv till personen och klicka sedan på **Klar**. Alla andra ber serverns administratör att [konfigurera e-post](/docs/emails/smtp#öppna-formuläret). E-post som konfigureras senare skickar inte inbjudningarna som gjordes innan: personen kommer in med sin inbjudningslänk, eller genom att registrera sig med den inbjudna adressen.
:::

> [!TIP]
> Bjud in personer till det minsta team som låter dem göra sitt jobb. Du kan lägga till dem i fler team senare, och varje team de går med i utökar vad de kan göra.

## Acceptera en inbjudan

Inbjudningsmeddelandet nämner projektet och vem som bjöd in personen. Knappen i det är **Create Your Account** för den som inte har ett OneUptime-konto ännu, och **Sign In to OneUptime** för den som har ett. När SSO ska hantera personens inloggning, eftersom projektet hanterar sina personers inloggning med SSO och det gör alla andra projekt personen tillhör också, eller eftersom hela servern kräver SSO, säger meddelandet det i stället, och knappen i det är **Sign In with SSO**.

**Create Your Account** öppnar registreringssidan med personens adress och namnet du skrev redan ifyllda, och säger vilket projekt som bjöd in personen, och vem. Den som registrerar sig där går med i projektet utan något mer att acceptera. **Sign In with SSO** öppnar samma sida, som erbjuder enkel inloggning i stället för ett lösenord: den som loggar in där med en av projektets identitetsleverantörer går med i projektet.

På en egenvärdad server som inte kan skicka e-post ännu får ingen något mejl: inbjudningslänken som personen får i stället öppnar samma registreringssida, eller inloggningssidan för den som redan har ett konto.

Den som loggar in, eller registrerar sig på annat sätt, accepterar på ett av två ställen:

| Var personen är | Vad personen ser | Vad personen klickar på |
| --- | --- | --- |
| Ännu inte med i något projekt | Inbjudan, på sidan personen kommer till efter inloggningen | **Accept & Join** eller **Avböj** |
| Redan med i ett annat projekt | Den väntande inbjudan vid klockan uppe till höger, som öppnar **Projektinbjudningar** | **Acceptera** eller **Avvisa** |

När personen accepterar är den med i projektet direkt, med teamets behörigheter och de aviseringsinställningar som alla medlemmar börjar med: se [Det här börjar du med](/docs/notifications/index#det-här-börjar-du-med). Att avböja tar bort alla inbjudningar personen har till projektet, så det krävs en ny för att gå med senare.

## Lägg till personer utan inbjudan

På en egenvärdad server som bara en organisation använder kan en huvudadministratör låta alla gå med direkt: den som läggs till i ett team är med i det på en gång, i alla projekt, utan någon inbjudan att acceptera. Det är av tills en huvudadministratör slår på det, och OneUptime Cloud har det inte.

:::steps
### Öppna inställningarna för inloggning

Gå till **Inställningar → Autentisering** i Admin Dashboard.

### Slå på det

Slå på **Lägg till personer i team utan inbjudan** och klicka på **Lägg till utan inbjudan**. OneUptime ber dig först [bekräfta att det är du](/docs/introduction/your-account#bekräfta-att-det-är-du): ingen API-nyckel kan slå på det.
:::

Från och med då gäller det alla som läggs till i ett team, i dashboarden, via API:et, med Terraform eller av Fråga AI:

- **De är med direkt.** De visas som **Medlem**, och ett mejl berättar vilket projekt de har lagts till i. Den som inom en timme läggs till i flera av ett projekts team får ett enda mejl.
- **De behöver inget konto ännu.** OneUptime skapar ett åt adressen och mejlar den länken för att slutföra kontot, även när registrering är avstängd. Bara den som kan läsa adressens e-post kan använda kontot.
- **Allt annat gäller fortfarande.** Du kan bara lägga till personer i ett team där du själv har behörigheterna, och ett projekt som kräver SSO ber fortfarande om det innan det släpper in dem.
- **Inbjudningar som redan har skickats väntar fortfarande.** Personen accepterar dem som förut. De accepteras också när du lägger till personen i ett annat av projektets team.

> [!WARNING]
> Låt det vara av om servern har mer än en organisation. Annars kan alla som får lägga till personer i ett team hämta in vilket konto som helst på servern i sitt projekt utan att fråga dess ägare. Projektet ser personens namn och bild, och projektets regler för inloggning, till exempel krav på SSO, gäller för personen.

## Se vem som är med i projektet

**Användare** har en rad per person:

| Kolumn | Vad den visar |
| --- | --- |
| **Användare** | Namn och e-postadress. Tills personen accepterar, namnet du skrev för personen, om det finns. |
| **Team** | Vart och ett av projektets team som personen är med i eller inbjuden till. |
| **Status** | **Medlem** när personen har gått med, med antalet inbjudningar till andra team som inte har accepterats ännu. **Inbjudan skickad** fram till dess, **Mejl inte skickat** när e-posttjänsten avvisade det senaste inbjudningsmejlet, eller **Mejl studsat** när personens egen e-postserver avvisade det. På en egenvärdad server som inte kan skicka e-post ännu visas **Inbjuden** i stället: inbjudan skapas, men inget mejl skickas. |

Filtrera listan efter **Användare**, **Status** eller **Team**. Klicka på en rad för att öppna personens sida:

| Sida | Vad den används till |
| --- | --- |
| **Profil** | Namn, e-postadress, bild och användar-ID. |
| **Team** | Teamen personen är med i. Lägg till eller ta bort ett team här. |
| **Beredskap**, **Aviseringsmetoder**, **Så når man mig** | Om personen kan larmas, och hur. Visas för Projektägare, Projektadministratörer, personen själv och alla som kan läsa andras aviseringsregler. Se [Beredskap och rapporter](/docs/on-call/readiness). |
| **Anpassade fält** | Projektets anpassade fält för personer, om det har några. |
| **Ta bort från projekt** | Ta bort personen från projektet. |

## Ändra någons team

:::steps
### Öppna personens Team-sida

Under **Användare** klickar du på personen och sedan på **Team**.

### Lägg till personen i ett team

Klicka på **Bjud in**, välj **Team** och klicka på **Bjud in** i dialogen. En medlem är med i det nya teamet direkt. Den som inte har gått med ännu får en inbjudan till, och när den ena accepteras, accepteras båda.

Ditt projekt mejlar en person högst en inbjudan i timmen. En inbjudan inom en timme efter det senaste mejlet, till ett annat team eller efter att du har tagit bort personen, skapas, men inget andra mejl skickas förrän personen accepterar eller avböjer en av dem. **Skicka inbjudan igen** i personens radmeny under **Användare** skickar fortfarande ett mejl.

### Ta bort personen från ett team

Klicka på **Ta bort** i teamets rad. Om det är det sista teamet personen har gått med i tar borttagningen bort personen från projektet, och dialogen säger det innan något ändras.
:::

Owners-teamet behåller alltid minst en medlem som har gått med, så att ett projekt aldrig förlorar sin sista ägare.

## Ta bort någon från projektet

Under **Användare** öppnar du personens radmeny, **⋯**, och klickar på **Ta bort från projekt**. Eller öppna personen och välj **Ta bort från projekt** i sidomenyn. För att ta bort flera personer på en gång markerar du deras rader och tar bort urvalet: var och en tas bort på samma sätt.

Om din roll bara tar bort personer från vissa team, till exempel de du äger, är **Ta bort från projekt** låst för någon som också finns i ett team du inte kan ta bort personen från, och nämner de team som håller kvar personen i projektet, de du får se. När du tar bort flera personer på en gång hoppas personen över, och det sägs.

Där single sign-on eller SCIM självt lägger till personer i projektet kan någon vars sista team [blockerar en behörighet](/docs/permissions/index#tillåt-och-blockera) inte lämna det på egen hand, eftersom personen skulle komma tillbaka utan blockeringen: någon som själv har behörigheten, till exempel en Projektägare, måste ta bort personen från teamet.

Att ta bort någon tar bort personen från alla projektets team. Personen förlorar åtkomsten direkt, även om den är inloggad, tas bort från jourscheman och eskaleringsregler och får inte längre projektets aviseringar. OneUptime-kontot tas inte bort, och du kan bjuda in personen igen. [Användare, team och behörigheter](/docs/permissions/index#användare) visar allt som det innebär att lämna ett projekt.

## Andra sätt att gå med

- **Single sign-on.** Den som loggar in med projektets identitetsleverantör för första gången går med i de team som leverantören anger. Se [Roller och team för SSO-användare](/docs/identity/sso#roller-och-team-för-sso-användare).
- **SCIM.** Din identitetsleverantör skapar personer och lägger till dem i anslutningens standardteam. Se [SCIM](/docs/identity/scim#så-etableras-en-projektanvändare).
- **Admin Dashboard.** På en självhostad installation kan en huvudadministratör lägga till någon i ett projekt och acceptera inbjudan åt personen. Se [Användare, team och behörigheter](/docs/permissions/index#användare). En huvudadministratör kan också skapa ett konto åt någon under **Användare** med **Skapa Användare**: hen anger ett namn och en e-postadress, och OneUptime mejlar adressen en länk för att välja ett lösenord, som fungerar en gång, i 7 dagar. För att själv ange lösenordet öppnar hen **Fler fält**. Skickas inte e-postmeddelandet visas länken, så att hen kan skicka den själv.

## Felsökning

:::details "This person has already been invited to this team, or is a member of it"
Personen är redan med i teamet, som medlem eller med en inbjudan som inte har accepterats. Öppna personen under **Användare** för att se teamen, eller bjud in personen till ett annat team. Har personen inte gått med än skickar **Skicka inbjudan igen** i personens radmeny inbjudningsmejlet en gång till.
:::

:::details "You have reached the user limit for the free plan"
I OneUptime Cloud har ett projekt på Free-planen plats för en person. Byt plan och bjud in igen. Se [Byt plan](/docs/configuration/billing#byt-plan).
:::

:::details "Too many invitations were sent to this email address in the last hour"
Ditt projekt kan skicka 10 inbjudningar i timmen till en adress, till projektets team och privata statussidor tillsammans. Andra projekts inbjudningar räknas inte. Vänta en timme och bjud sedan in personen igen.
:::

:::details "This invitation cannot be sent right now"
OneUptime skickar högst 50 inbjudningar i timmen till en adress från alla projekt tillsammans, och den här skulle gå över det. Inget skapades. Försök igen om en timme.
:::

:::details "You can remove this person from only some of their teams, so you can't remove them from the project"
Din roll tar bara bort personer från vissa av projektets team, till exempel de du äger, och den här personen finns också i andra. Ta bort personen från dina egna team på personens sida **Team**, eller be en Projektägare eller Projektadministratör att ta bort personen från projektet.
:::

:::details Inbjudningsmeddelandet kom aldrig fram, eller länken har gått ut
Inbjudan beror inte på e-postmeddelandet. Be personen registrera sig med den inbjudna adressen: OneUptime skickar en ny länk till den adressen för att slutföra kontot. Den som redan har ett konto loggar in och hittar inbjudan.

För att se om det skickades öppnar du fliken **E-post** under projektets **Aviseringsloggar**: raden för varje inbjudan säger om den skickades, och varför inte. På en egenvärdad server hittar en huvudadministratör också varje mejl som servern inte kunde skicka i dess [e-postlogg](/docs/emails/email-providers#se-vad-servern-har-skickat).

På en egenvärdad server som inte kan skicka e-post ännu kan inte heller registreringen mejla en ny länk: i stället ber den personen att be om sin inbjudningslänk. När serverns administratör har [konfigurerat e-post](/docs/emails/smtp#öppna-formuläret) fungerar registreringen som ovan. Till dess kan en huvudadministratör skicka personen en ny länk, som fungerar en gång, bara för den adressen, i 7 dagar: under **Användare** öppnar du personens radmeny, **⋯**, och klickar på **Hämta inbjudningslänk**.
:::

:::details En person visar Mejl inte skickat
E-posttjänsten avvisade det senaste inbjudningsmejlet, så inget nådde personen. Peka på **Mejl inte skickat**, eller tryck på den, för att se varför, så som fliken **E-post** under projektets **Aviseringsloggar** säger det. Kontrollera adressen du bjöd in, och när e-posten fungerar öppnar du personens radmeny under **Användare**, **⋯**, och klickar på **Skicka inbjudan igen**: personen visas som **Inbjudan skickad** igen när mejlet har skickats. På en egenvärdad server kan serverns administratör i stället skicka personen dess inbjudningslänk: en huvudadministratör klickar på **Hämta inbjudningslänk** i samma meny.
:::

:::details En person visar Mejl studsat
E-posttjänsten skickade det senaste inbjudningsmejlet, och personens egen e-postserver avvisade det permanent, som den gör för en adress som inte finns eller en brevlåda som är stängd. Peka på **Mejl studsat**, eller tryck på den, för att se serverns svar, så som fliken **E-post** under projektets **Aviseringsloggar** säger det. Kontrollera adressen du bjöd in, och öppna sedan personens radmeny under **Användare**, **⋯**, och klicka på **Skicka inbjudan igen**: personen visas som **Inbjudan skickad** igen när mejlet har skickats. Om adressen är fel klickar du på **Ta bort från projekt** i samma meny och bjuder in rätt adress.
:::

:::details Bjud in användare säger att användarna hanteras av SCIM Push Groups
Din identitetsleverantör styr projektets team. Bjud in eller ta bort personer i identitetsleverantören, eller stäng av Push Groups under **Projektinställningar → Säkerhet → SCIM** för att hantera dem här.
:::

## Nästa steg

:::cards
- [Användare, team och behörigheter](/docs/permissions/index): Bestäm vad varje team kan göra.
- [Projektinställningar](/docs/configuration/project-settings): Allt som gäller för hela projektet.
- [Ditt konto](/docs/introduction/your-account): Inloggning, profil och projekten du är med i.
- [SCIM](/docs/identity/scim): Låt din identitetsleverantör hantera personer och team.
:::
