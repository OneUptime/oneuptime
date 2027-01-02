# Inviter personer

Folk kommer ind i et projekt via en invitation. Du inviterer en persons e-mailadresse til et team, personen accepterer, og fra da af bestemmer teamet, hvad personen må. Denne side viser, hvordan du inviterer folk, hvad de ser, og hvordan du ændrer eller fjerner deres adgang senere.

:::cards
- [Inviter nogen](#inviter-nogen): En e-mailadresse og et team.
- [Accepter en invitation](#accepter-en-invitation): Hvad den inviterede ser og gør.
- [Skift en persons teams](#skift-en-persons-teams): Giv mere adgang, eller mindre.
- [Fjern nogen](#fjern-nogen-fra-projektet): Hvad det tager med sig at forlade projektet.
:::

## Sådan fungerer en invitation

```mermaid title="Fra invitation til medlem"
flowchart TB
    invite["Du inviterer en e-mail-<br/>adresse til et team"] --> sent["Invitation sendt:<br/>endnu ingen adgang"]
    sent --> mail["Personen får en e-mail:<br/>opret en konto<br/>eller log ind"]
    mail --> decide{"Accepterer<br/>personen?"}
    decide -->|"Accepter"| member["Medlem: teamets<br/>tilladelser gælder"]
    decide -->|"Afvis"| deleted["Invitationen<br/>slettes"]
```

- **Teamet bestemmer, hvad personen må.** Ingen har egne tilladelser: en person må det, de teams, personen er med i, tillader. Se [Brugere, teams og tilladelser](/docs/permissions/index).
- **Intet gives, før personen accepterer.** En ventende invitation vises som **Invitation sendt** og giver ingen adgang til projektet. På en selvhostet server kan en masteradministrator [lade folk komme med uden invitation](#tilføj-personer-uden-invitation).
- **Én accept gælder hele projektet.** Når en invitation accepteres, accepteres alle personens andre invitationer til samme projekt også. Et medlem, du senere tilføjer til et andet team, er med med det samme, uden noget at acceptere.

## Før du går i gang

- **En rolle, der må invitere.** Projektejer, Projektadministrator eller en rolle med tilladelsen **Invite New Members**. Du kan kun invitere folk til et team, hvis tilladelser du selv har, fordi en invitation giver dem teamets adgang.
- **I OneUptime Cloud: plads i din plan.** Hver person i projektet er en plads på regningen, fra det øjeblik de inviteres. Free-planen har plads til én person. Se [Fakturering og forbrug](/docs/configuration/billing#din-plan-og-dine-pladser).
- **Ingen SCIM Push Groups.** Så længe din identitetsudbyder styrer projektets teams via SCIM Push Groups, inviterer og fjerner du folk dér, ikke i OneUptime.

## Inviter nogen

:::steps
### Åbn Brugere

Gå til **Produkter → Indstillinger → Brugere**. Listen **Brugere** viser alle i projektet, deres teams, og om de er kommet med.

### Klik på Inviter bruger

Klik på **Inviter bruger**. Dialogen **Inviter ny bruger** åbner.

### Skriv e-mailadressen

Skriv adressen i **E-mail**. Mens du skriver, foreslår **E-mail** projektets personer ud fra navn eller adresse og viser, hvem der er **Inviteret**, og hvem der er **Allerede i dette team**: klik på en af dem for at udfylde adressen. På en selvhostet server får en masteradministrator også serverens andre konti foreslået, markeret med **Ikke i dette projekt endnu**, og det gør alle, der må invitere personer, når en masteradministrator tillader det i Admin Dashboard. For en adresse, du selv skriver, beder dialogen også om et **Navn**, som er valgfrit: har personen endnu ingen OneUptime-konto, oprettes den med det navn. Indtil personen accepterer, viser projektet personen med det navn eller kun med adressen, aldrig med navnet eller billedet fra personens egen konto. Invitationsformularerne i Admin Dashboard foreslår personer på samme måde.

### Vælg teamet

**Team** starter på projektets medlemsteam: det team, der har Projektmedlem for hele projektet, ellers det, der hedder Members. Vælg et andet team for at give mere eller mindre adgang. **Team** er tomt, når projektet ikke har sådan et team, eller når du ikke selv kunne invitere nogen til det.

### Send invitationen

Klik på **Inviter**. OneUptime sender invitationen pr. e-mail og åbner personens side. Personen vises som **Invitation sendt**, indtil invitationen er accepteret.

På en selvhostet server, der endnu ikke kan sende e-mails, sendes der ingen e-mail, og personen vises som **Inviteret**. En masteradministrator ser først **Send dem deres invitationslink**: kopiér linket, send det selv til personen, og klik så på **Færdig**. Alle andre beder serverens administrator om at [sætte e-mail op](/docs/emails/smtp#åbn-formularen). E-mail, der sættes op senere, sender ikke de invitationer, der blev lavet før: Personen kommer ind med sit invitationslink eller ved at tilmelde sig med den inviterede adresse.
:::

> [!TIP]
> Inviter folk til det mindste team, der lader dem gøre deres arbejde. Du kan tilføje dem til flere teams senere, og hvert team, de kommer med i, udvider, hvad de må.

## Accepter en invitation

Invitationsmailen nævner projektet og hvem der inviterede personen. Dens knap er **Create Your Account** for den, der ikke har en OneUptime-konto endnu, og **Sign In to OneUptime** for den, der har en. Når SSO kommer til at styre personens login, fordi projektet styrer sine personers login med SSO, og det gør alle de andre projekter, personen hører til, også, eller fordi hele serveren kræver SSO, siger mailen det i stedet, og dens knap er **Sign In with SSO**.

**Create Your Account** åbner tilmeldingssiden med personens adresse og det navn, du skrev, allerede udfyldt, og siger, hvilket projekt der inviterede personen, og hvem. Den, der tilmelder sig der, kommer med i projektet uden mere at acceptere. **Sign In with SSO** åbner samme side, der tilbyder single sign-on i stedet for en adgangskode: den, der logger ind der med en af projektets identitetsudbydere, kommer med i projektet.

På en selvhostet server, der endnu ikke kan sende e-mails, får ingen en e-mail: Invitationslinket, som personen får i stedet, åbner den samme tilmeldingsside, eller login-siden for den, der allerede har en konto.

Den, der logger ind eller tilmelder sig på en anden måde, accepterer et af to steder:

| Hvor personen er | Hvad personen ser | Hvad personen klikker på |
| --- | --- | --- |
| Endnu ikke i noget projekt | Invitationen, på siden personen lander på efter login | **Accept & Join** eller **Afvis** |
| Allerede i et andet projekt | Den ventende invitation ved klokken øverst til højre, som åbner **Projektinvitationer** | **Accepter** eller **Afvis** |

Når personen accepterer, er den med i projektet med det samme, med teamets tilladelser og den notifikationsopsætning, alle medlemmer starter med: se [Det, du starter med](/docs/notifications/index#det-starter-du-med). Afvisning sletter alle personens invitationer til projektet, så det kræver en ny at komme med senere.

## Tilføj personer uden invitation

På en selvhostet server, som kun én organisation bruger, kan en masteradministrator lade alle komme med med det samme: den, der tilføjes til et team, er straks med i det, i alle projekter, uden en invitation at acceptere. Det er slået fra, indtil en masteradministrator slår det til, og OneUptime Cloud har det ikke.

:::steps
### Åbn indstillingerne for login

Gå til **Indstillinger → Godkendelse** i Admin Dashboard.

### Slå det til

Slå **Føj personer til teams uden invitation** til, og klik på **Tilføj uden invitation**. OneUptime beder dig først [bekræfte, at det er dig](/docs/introduction/your-account#bekræft-at-det-er-dig): ingen API-nøgle kan slå det til.
:::

Fra da af gælder det for alle, der tilføjes til et team, i dashboardet, via API'et, med Terraform eller af Spørg AI:

- **De kommer med med det samme.** De vises som **Medlem**, og en e-mail fortæller dem, hvilket projekt de er tilføjet til. Den, der inden for en time tilføjes til flere af et projekts teams, får én e-mail.
- **De behøver ikke have en konto endnu.** OneUptime opretter en til adressen og sender den linket til at gøre kontoen færdig, også mens tilmelding er slået fra. Kun den, der kan læse adressens e-mails, kan bruge kontoen.
- **Alt andet gælder stadig.** Du kan kun tilføje folk til et team, hvis tilladelser du selv har, og et projekt, der kræver SSO, beder stadig om det, før det lukker dem ind.
- **Tidligere sendte invitationer venter stadig.** Personen accepterer dem som før. De bliver også accepteret, når du tilføjer personen til et andet af projektets teams.

> [!WARNING]
> Lad det være slået fra, hvis serveren huser mere end én organisation. Ellers kan alle, der må tilføje folk til et team, hente enhver konto på serveren ind i deres projekt uden at spørge dens ejer. Projektet ser personens navn og billede, og dets regler for login, for eksempel krav om SSO, gælder for personen.

## Se, hvem der er i projektet

**Brugere** har én række pr. person:

| Kolonne | Hvad den viser |
| --- | --- |
| **Bruger** | Navn og e-mailadresse. Indtil personen accepterer, det navn, du skrev til personen, hvis der er et. |
| **Teams** | Hvert af projektets teams, personen er med i eller inviteret til. |
| **Status** | **Medlem**, når personen er kommet med, med antallet af invitationer til andre teams, der ikke er accepteret endnu. **Invitation sendt** indtil da, **E-mail ikke sendt**, når mailtjenesten afviste den seneste invitationsmail, eller **E-mail afvist**, når personens egen mailserver afviste den. På en selvhostet server, der endnu ikke kan sende e-mails, **Inviteret** i stedet: invitationen oprettes, men der sendes ingen e-mail. |

Filtrér listen efter **Bruger**, **Status** eller **Team**. Klik på en række for at åbne personens side:

| Side | Hvad den bruges til |
| --- | --- |
| **Profil** | Navn, e-mailadresse, billede og bruger-ID. |
| **Teams** | De teams, personen er med i. Tilføj eller fjern et team her. |
| **Parathed**, **Notifikationsmetoder**, **Sådan når man mig** | Om personen kan blive tilkaldt, og hvordan. Vises for Projektejere, Projektadministratorer, personen selv og alle, der må læse andres notifikationsregler. Se [Parathed og rapporter](/docs/on-call/readiness). |
| **Brugerdefinerede felter** | Projektets brugerdefinerede felter for personer, hvis det har nogen. |
| **Fjern fra projekt** | Tag personen ud af projektet. |

## Skift en persons teams

:::steps
### Åbn personens Teams-side

Under **Brugere** klikker du på personen og derefter på **Teams**.

### Tilføj personen til et team

Klik på **Inviter**, vælg **Team**, og klik på **Inviter** i dialogen. Et medlem er med i det nye team med det samme. Den, der ikke er kommet med endnu, får en invitation mere, og når den ene accepteres, accepteres begge.

Dit projekt sender en person højst én invitation pr. e-mail i timen. En invitation inden for en time efter den seneste e-mail, til et andet team eller efter at du har fjernet personen, bliver oprettet, men der sendes ingen ny e-mail, før personen accepterer eller afviser en af dem. **Send invitation igen** i rækkemenuen for personen under **Brugere** sender stadig en e-mail.

### Tag personen ud af et team

Klik på **Fjern** i teamets række. Er det det sidste team, personen er kommet med i, tager fjernelsen personen ud af projektet, og dialogen siger det, før noget ændres.
:::

Owners-teamet beholder altid mindst ét medlem, der er kommet med, så et projekt aldrig mister sin sidste ejer.

## Fjern nogen fra projektet

Under **Brugere** åbner du rækkemenuen for personen, **⋯**, og klikker på **Fjern fra projekt**. Eller åbn personen, og vælg **Fjern fra projekt** i sidemenuen. For at fjerne flere personer på én gang markerer du deres rækker og sletter markeringen: hver af dem fjernes på samme måde.

Hvis din rolle kun fjerner personer fra nogle teams, for eksempel dem, du ejer, er **Fjern fra projekt** låst for en person, der også er i et team, du ikke kan fjerne personen fra, og nævner de teams, der holder personen i projektet, dem du må se. Når du fjerner flere personer på én gang, springes personen over, og det bliver sagt.

Hvor single sign-on eller SCIM selv føjer personer til projektet, kan en person, hvis sidste team [blokerer en tilladelse](/docs/permissions/index#tillad-og-blokér), ikke forlade det på egen hånd, fordi personen ville komme tilbage uden blokeringen: en, der selv har tilladelsen, for eksempel en Projektejer, skal tage personen ud af teamet.

At fjerne nogen tager personen ud af alle projektets teams. Personen mister adgangen med det samme, også selvom den er logget ind, tages af vagtplaner og eskaleringsregler og får ikke længere projektets notifikationer. Personens OneUptime-konto slettes ikke, og du kan invitere personen igen. [Brugere, teams og tilladelser](/docs/permissions/index#brugere) viser alt, hvad det tager med sig at forlade et projekt.

## Andre måder at komme med på

- **Single sign-on.** Den, der logger ind med projektets identitetsudbyder første gang, kommer med i de teams, udbyderen nævner. Se [Roller og teams for SSO-brugere](/docs/identity/sso#roller-og-teams-for-sso-brugere).
- **SCIM.** Din identitetsudbyder opretter personer og tilføjer dem til forbindelsens standardteams. Se [SCIM](/docs/identity/scim#sådan-klargøres-en-projektbruger).
- **Admin Dashboard.** På en selvhostet installation kan en masteradministrator tilføje nogen til et projekt og acceptere invitationen for personen. Se [Brugere, teams og tilladelser](/docs/permissions/index#brugere). En masteradministrator kan også oprette en konto til nogen under **Brugere** med **Opret Bruger**: vedkommende angiver et navn og en e-mail, og OneUptime sender adressen et link til at vælge en adgangskode, som virker én gang i 7 dage. For selv at angive adgangskoden åbner vedkommende **Flere felter**. Bliver e-mailen ikke sendt, vises linket, så vedkommende selv kan sende det.

## Fejlfinding

:::details "This person has already been invited to this team, or is a member of it"
Personen er allerede med i teamet, som medlem eller med en invitation, der ikke er accepteret. Åbn personen under **Brugere** for at se teamene, eller inviter personen til et andet team. Er personen ikke kommet med endnu, sender **Send invitation igen** i personens rækkemenu invitationsmailen igen.
:::

:::details "You have reached the user limit for the free plan"
I OneUptime Cloud har et projekt på Free-planen plads til én person. Skift plan, og inviter så igen. Se [Skift plan](/docs/configuration/billing#skift-plan).
:::

:::details "Too many invitations were sent to this email address in the last hour"
Dit projekt kan sende én adresse 10 invitationer i timen, til projektets teams og private statussider tilsammen. Andre projekters invitationer tæller ikke med. Vent en time, og inviter så personen igen.
:::

:::details "This invitation cannot be sent right now"
OneUptime sender højst 50 invitationer i timen til én adresse fra alle projekter tilsammen, og denne invitation ville overskride det. Der blev ikke oprettet noget. Prøv igen om en time.
:::

:::details "You can remove this person from only some of their teams, so you can't remove them from the project"
Din rolle fjerner kun personer fra nogle af projektets teams, for eksempel dem, du ejer, og denne person er også i andre. Fjern personen fra dine egne teams på personens side **Teams**, eller bed en Projektejer eller Projektadministrator om at fjerne personen fra projektet.
:::

:::details Invitationsmailen kom ikke frem, eller linket er udløbet
Invitationen afhænger ikke af e-mailen. Bed personen om at tilmelde sig med den inviterede adresse: OneUptime sender den adresse et nyt link til at gøre kontoen færdig. Den, der allerede har en konto, logger ind og finder invitationen.

For at se, om den gik ud, skal du åbne fanen **E-mail** under projektets **Notifikationslogs**: Rækken for hver invitation siger, om den blev sendt, og hvorfor ikke. På en selvhostet server finder en masteradministrator desuden hver e-mail, serveren ikke kunne sende, i dens [e-mail-log](/docs/emails/email-providers#se-hvad-serveren-har-sendt).

På en selvhostet server, der endnu ikke kan sende e-mails, kan en tilmelding heller ikke e-maile personen et nyt link: tilmeldingen beder i stedet personen om at bede om sit invitationslink. Når serverens administrator har [sat e-mail op](/docs/emails/smtp#åbn-formularen), virker tilmeldingen som ovenfor. Indtil da kan en masteradministrator sende personen et nyt link, som virker én gang, kun for den adresse, i 7 dage: under **Brugere** åbner du rækkemenuen for personen, **⋯**, og klikker på **Hent invitationslink**.
:::

:::details En person viser E-mail ikke sendt
Mailtjenesten afviste personens seneste invitationsmail, så intet nåede frem. Peg på **E-mail ikke sendt**, eller tryk på den, for at se hvorfor, sådan som fanen **E-mail** under projektets **Notifikationslogs** siger det. Tjek den adresse, du inviterede, og når e-mail virker, så åbn rækkemenuen for personen under **Brugere**, **⋯**, og klik på **Send invitation igen**: Personen vises som **Invitation sendt** igen, når den er sendt. På en selvhostet server kan serverens administrator i stedet sende personen sit invitationslink: En masteradministrator klikker på **Hent invitationslink** i samme menu.
:::

:::details En person viser E-mail afvist
Mailtjenesten sendte personens seneste invitationsmail, og personens egen mailserver afviste den permanent, sådan som den gør ved en adresse, der ikke findes, eller en lukket postkasse. Peg på **E-mail afvist**, eller tryk på den, for at se serverens svar, sådan som fanen **E-mail** under projektets **Notifikationslogs** siger det. Tjek den adresse, du inviterede, og åbn så rækkemenuen for personen under **Brugere**, **⋯**, og klik på **Send invitation igen**: Personen vises som **Invitation sendt** igen, når den er sendt. Er adressen forkert, så klik på **Fjern fra projekt** i samme menu, og invitér den rigtige adresse.
:::

:::details Inviter bruger siger, at brugerne styres af SCIM Push Groups
Din identitetsudbyder styrer projektets teams. Inviter eller fjern folk i identitetsudbyderen, eller slå Push Groups fra under **Projektindstillinger → Sikkerhed → SCIM** for at styre dem her.
:::

## Næste skridt

:::cards
- [Brugere, teams og tilladelser](/docs/permissions/index): Bestem, hvad hvert team må.
- [Projektindstillinger](/docs/configuration/project-settings): Alt, hvad der gælder for hele projektet.
- [Din konto](/docs/introduction/your-account): Login, profil og de projekter, du er med i.
- [SCIM](/docs/identity/scim): Lad din identitetsudbyder styre personer og teams.
:::
