# Uw account

Uw account is hoe OneUptime u kent: het e-mailadres en wachtwoord waarmee u inlogt, uw naam, tijdzone en taal, en wat uw aanmelding beschermt. Eén account kan bij veel projecten horen, en deze instellingen gaan met u mee naar elk ervan. Hoe OneUptime u bereikt, en wanneer het u oproept, stelt u per project in, onder **Gebruikersinstellingen**.

```mermaid title="Wat bij uw account hoort, en wat elk project voor u bewaart"
flowchart TB
    account["Uw account:<br/>aanmelding en profiel"] --> projectA["Project A"]
    account --> projectB["Project B"]
    projectA --> settingsA["Gebruikersinstellingen in A:<br/>hoe u wordt opgeroepen"]
    projectB --> settingsB["Gebruikersinstellingen in B:<br/>hoe u wordt opgeroepen"]
```

:::cards
- [Uw profiel](#uw-profiel): Uw naam, e-mailadres, tijdzone, taal en foto.
- [Veilig inloggen](#veilig-inloggen): Uw wachtwoord, inloglinks, passkeys en tweefactorauthenticatie.
- [Uw projecten](#uw-projecten): Van project wisselen, er een aanmaken en uitnodigingen accepteren.
- [Gebruikersinstellingen](#wat-elk-project-voor-u-bewaart): Hoe OneUptime u in elk project bereikt.
:::

## Het gebruikersmenu

Klik op uw foto rechtsboven in het dashboard.

| Item | Wat het doet |
| --- | --- |
| **Gebruikersprofiel** | Opent **Gebruikersprofiel**: uw naam, e-mailadres, tijdzone, taal, foto en de beveiliging van uw aanmelding. |
| **Mijn meldingen & piketdienst** | Opent **Gebruikersinstellingen** voor het huidige project: hoe OneUptime u bereikt en wanneer u wordt opgeroepen. |
| **Admin-dashboard** | Opent het Admin Dashboard. Alleen hoofdbeheerders van een zelf-gehoste installatie zien dit. |
| **Thema** | Stelt het thema van het dashboard in: **Licht**, **Donker** of **Systeem**, dat licht of donker is zoals uw apparaat is ingesteld. |
| **Afmelden** | Meldt u af, meteen op elke OneUptime-server. Waar uw beheerder het heeft ingesteld, meldt het u ook af bij uw identiteitsprovider. |

**Gebruikersprofiel** heeft een eigen zijmenu. **Basis** bevat **Overzicht** en **Profielfoto**. **Beveiliging** en **Gevarenzone** zijn ingeklapt: klik op de titel van een sectie om die te openen.

## Uw profiel

:::steps
### Uw profiel openen

Klik rechtsboven op uw foto en kies **Gebruikersprofiel**. De pagina **Overzicht** opent met de kaart **Basisinformatie**: uw naam, e-mailadres, tijdzone en taal.

### Uw gegevens bewerken

Klik op **Gebruiker bewerken** en wijzig wat u nodig hebt:

- **E-mail**: het adres waarmee u inlogt. Als u het wijzigt, stuurt OneUptime een link naar het nieuwe adres, en uw adres verandert zodra u die opent in een browser waarin u bent ingelogd. Tot die tijd logt u in met het huidige adres, en **Wijziging annuleren** stopt de wijziging. Het eigen adres van een hoofdbeheerder verandert meteen. Verloopt de link, dan stuurt **Link opnieuw versturen** een nieuwe. Telkens wanneer uw adres verandert, stuurt OneUptime een e-mail naar het adres dat u had.
- **Volledige naam**: de naam die uw team overal in OneUptime ziet.
- **Tijdzone**: de tijdzone waarin het dashboard tijden toont en leest, en die van de tijden in meldingen aan u.
- **Tijdnotatie**: **12 uur** (5:14 PM) of **24 uur** (17:14), voor elke tijd die het dashboard toont, ook in de grafieken, en voor de tijden in meldingen aan u. **Automatisch (van uw browser)**, de standaard, volgt in het dashboard uw browser, en meldingen gebruiken dan 12 uur, behalve de twee die hun tijden altijd al in de 24-uursnotatie schreven: de herinnering voor een oproepdienst en de melding over een stap van een beveiligingszaak die geen stand meer houdt.
- **Taal**: de taal van het dashboard in elke browser waarin u inlogt, en van uw oproepen voor dienst. Niet ingesteld: uw oproepen zijn in het Engels en het dashboard volgt uw browser.

Klik op **Wijzigingen opslaan**.

### Een foto toevoegen

Kies **Profielfoto**, klik op **Update Profile Picture** en upload een afbeelding. Die verschijnt in uw gebruikersmenu, en naast uw naam in lijsten met mensen.
:::

> [!NOTE]
> De eerste keer dat u in een browser inlogt, slaat OneUptime de tijdzone van die browser op in uw profiel. Logt u later in waar de browser een andere tijdzone heeft, dan vraagt het dashboard of het de **Tijdzone bijwerken** moet. Sluit de vraag, en voor die tijdzone wordt hij niet meer gesteld.

## Veilig inloggen

Klap **Beveiliging** open in het zijmenu van **Gebruikersprofiel**. De sectie heeft vier pagina's.

| Pagina | Waarvoor ze dient |
| --- | --- |
| **Wachtwoordbeheer** | Een nieuw wachtwoord instellen. |
| **Passkeys** | Zonder wachtwoord inloggen, met uw vingerafdruk, gezicht, schermvergrendeling of een beveiligingssleutel. |
| **Tweefactorauthenticatie** | Na uw wachtwoord of een gemailde link om een tweede stap vragen: een code uit een app, of een beveiligingssleutel. |
| **Actieve sessies** | De browsers en apparaten bekijken die op dit moment bij uw account zijn aangemeld, een afzonderlijke sessie intrekken of alle andere sessies afmelden. |

### Uw wachtwoord wijzigen

:::steps
1. Open **Beveiliging → Wachtwoordbeheer**.
2. Voer het nieuwe wachtwoord in bij **Nieuw wachtwoord** en nogmaals bij **Wachtwoord bevestigen**. Het moet minstens 15 tekens lang zijn en mag niet voorspelbaar zijn, zoals een veelgebruikt wachtwoord of een herhaald patroon: een paar woorden die niets met elkaar te maken hebben, werken goed. De checklist onder het veld vinkt elk onderdeel af terwijl u typt.
3. Klik op **Wachtwoord bijwerken**.
:::

Een nieuw wachtwoord meldt elk apparaat af bij uw account, en elke al verzonden resetlink of inloglink werkt niet meer. Het annuleert ook een wijziging van uw adres waarvan de link nog niet is geopend: was de wijziging van u, breng die dan opnieuw aan.

Elke pagina waar u een wachtwoord instelt, vraagt hetzelfde: aanmelden, de resetlink van **Wachtwoord vergeten?**, deze pagina en **Wachtwoord instellen** van een serverbeheerder. Een wachtwoord dat u vóór deze regel hebt ingesteld, blijft werken tot u het wijzigt.

Zolang het adres van een nieuw account niet is bevestigd, kan niemand met het wachtwoord ervan inloggen. In de browser waarin u zich hebt geregistreerd, bevestigt de link die OneUptime u mailt het meteen. In elke andere browser vraagt de pagina om het wachtwoord dat u hebt gekozen: voer het in, of klik op **Bevestigen zonder wachtwoord**, waarmee het wordt verwijderd. Logt u eerst op een andere manier in, bijvoorbeeld met Google, Microsoft, SSO of een inloglink, dan bevestigt dat uw adres en wordt ook het wachtwoord verwijderd, omdat iemand anders het kan hebben gekozen. OneUptime stuurt u dan een e-mail, en met **Wachtwoord vergeten?** stelt u een nieuw wachtwoord in. Op een server die geen e-mail kan versturen, werkt het wachtwoord meteen. Daar wordt het verwijderd wanneer u voor het eerst met Google, Microsoft of de eigen SSO van de server inlogt, en daarmee ook de passkeys, de tweefactorauthenticatie en de gekoppelde MCP-clients van het account. Het account wordt ook overal elders uitgelogd, en een pagina vertelt u dat. Inloggen met de eigen SSO van een project verwijdert niets.

### Een passkey toevoegen

:::steps
1. Open **Beveiliging → Passkeys** en klik op **Passkey toevoegen**.
2. Geef hem een naam die u herkent, zoals uw apparaat of wachtwoordbeheerder, en klik op **Passkey aanmaken**.
3. Volg de melding van uw browser om de passkey op te slaan.
:::

Kies de volgende keer **Meer manieren om in te loggen** → **Inloggen met een passkey** op de inlogpagina.

### Inloggen met een gemailde link

U kunt inloggen met een link in plaats van uw wachtwoord. U hoeft niets in te stellen.

:::steps
1. Kies op de inlogpagina **Meer manieren om in te loggen** → **Stuur mij een inloglink**.
2. Voer uw e-mailadres in en klik op **Stuur mij een inloglink**. De pagina toont dan **Controleer uw e-mail**.
3. Open de link in de e-mail en klik op **Inloggen**.
:::

De link werkt één keer, gedurende 15 minuten, en een nieuwere link vervangt hem. U kunt hem op een ander apparaat openen, en u bent dan daar ingelogd. Als u tweefactorauthenticatie gebruikt, vraagt OneUptime nog steeds om uw tweede stap.

> [!NOTE]
> Hoofdbeheerders van een zelf-gehoste installatie kunnen inloglinks uitschakelen met **Inloggen met een gemailde link toestaan**, onder **Admin Dashboard > Instellingen > Authenticatie**. Links die al zijn verstuurd, werken dan niet meer. Zolang de server SSO vereist, biedt de inlogpagina alleen SSO aan.

### Tweefactorauthenticatie aanzetten

Tweefactorauthenticatie geldt wanneer u zich aanmeldt met uw wachtwoord of met een gemailde link. Ze wordt pas ingeschakeld als uw tweede stap werkt, dus ze vraagt nooit om een stap die u niet hebt. Op OneUptime Cloud vraagt ook single sign-on erom, één keer voor elke provider die u aanmeldt.

:::steps
### Uw tweede stap kiezen

Open **Beveiliging → Tweefactorauthenticatie** en klik op **Tweefactorauthenticatie inschakelen**. Kies **Authenticator-app** of **Beveiligingssleutel** en klik op **Doorgaan**.

### Instellen

Voor een authenticator-app scant u de QR-code met een app zoals 1Password, Google Authenticator of Microsoft Authenticator, voert u de 6-cijferige code in die de app toont en klikt u op **Verifiëren en afronden**. Op een telefoon tikt u in plaats van te scannen op **Toevoegen aan authenticator-app**: uw app opent met uw account al ingevuld. Een USB- of NFC-sleutel geeft u een naam, waarna u de aanwijzingen van uw browser volgt. Tweefactorauthenticatie is daarna ingeschakeld en de kaart toont **Ingeschakeld**. Vanaf uw volgende aanmelding met een wachtwoord of een gemailde link vraagt OneUptime om uw tweede stap.

### Uw back-upcodes bewaren

De eerste keer dat u een app, een sleutel of een passkey toevoegt, toont OneUptime **Uw back-upcodes**. Elke code laat u één keer inloggen als u uw app of sleutel kwijtraakt. Kopieer of download ze, vink het vakje aan dat u ze hebt bewaard, en klik op **Klaar**.
:::

Hebt u al een app onder **Authenticator-apps** of een sleutel onder **Beveiligingssleutels**, dan vraagt **Tweefactorauthenticatie inschakelen** alleen om een bevestiging. Zolang ze is ingeschakeld, kunt u uw laatste app, sleutel of passkey niet verwijderen: voeg eerst een andere toe, of schakel tweefactorauthenticatie uit. Toont de kaart **Instellen vereist**, dan is tweefactorauthenticatie ingeschakeld zonder dat er iets is ingesteld, vaak omdat een beheerder het vereiste: klik op **Instellen afronden**, anders wordt u daar bij uw volgende aanmelding om gevraagd.

### Tweefactorauthenticatie instellen tijdens het aanmelden

Als een beheerder tweefactorauthenticatie vereist en u nog niets hebt ingesteld, vraagt uw volgende aanmelding met een wachtwoord of een gemailde link u om die in te stellen voordat u binnenkomt. Kies **Authenticator-app** of **Beveiligingssleutel** en klik op **Doorgaan**:

- **Authenticator-app**: scan de QR-code, voer de 6-cijferige code in die uw app toont en klik op **Verifiëren en aanmelden**. Tik op een telefoon in plaats van te scannen op **Toevoegen aan authenticator-app**.
- **Beveiligingssleutel**: klik op **Beveiligingssleutel registreren** en volg de aanwijzingen van uw browser. Raak een USB- of NFC-sleutel aan, of gebruik de vingerafdruk, het gezicht of de schermvergrendeling van uw telefoon of computer.

Daarna toont OneUptime uw back-upcodes één keer, en bent u aangemeld. Codes die u eerder hebt gemaakt, werken niet meer. **Een andere manier kiezen** gaat terug naar de keuze. Een browser die geen beveiligingssleutel kan registreren, zoals een op een pagina zonder HTTPS, biedt alleen de authenticator-app aan.

> [!TIP]
> Raken uw back-upcodes op? **Codes opnieuw genereren** op dezelfde pagina geeft u een nieuwe set, en de oude codes werken meteen niet meer.

### Als uw organisatie uw aanmelding beheert

Op een server die single sign-on vereist, meldt u zich alleen aan via de identiteitsprovider van uw organisatie, zoals Okta of Microsoft Entra ID, en stelt OneUptime voor u geen wachtwoord, passkey of tweefactorauthenticatie in. Het **Gebruikersprofiel** heeft dan geen sectie **Beveiliging**, en het **Overzicht** noemt uw provider onder **Single Sign-On**. Wijzig uw wachtwoord en uw tweede stap bij uw identiteitsprovider. Wat u eerder hebt ingesteld, blijft bewaard: het werkt pas weer als de server geen single sign-on meer vereist, tenzij een serverbeheerder het wist, en dan krijgt u een e-mail. Hoofdbeheerders houden hun eigen instellingen onder **Beveiliging**.

Hetzelfde gebeurt als elk project waartoe u behoort single sign-on vereist en **Aanmelden beheren met SSO** heeft ingeschakeld. Een wachtwoord dat u al hebt, meldt u nog steeds aan bij OneUptime, maar elk project vraagt om SSO, dus stelt OneUptime voor u geen nieuw wachtwoord, nieuwe passkey of nieuwe tweede stap in:

- **Een project dat dat niet doet**: zodra u lid bent van, of uitgenodigd bent voor, een project dat geen SSO vereist of **Aanmelden beheren met SSO** niet heeft ingeschakeld, komt uw sectie **Beveiliging** terug. Het **Overzicht** noemt die projecten dan onder **Single Sign-On**, als de reden dat uw instellingen van uzelf zijn. Verlaat u dat project, dan raakt u ze weer kwijt.
- **Projecten met verschillende providers**: als al uw projecten het aanmelden beheren, elk met een eigen identiteitsprovider, noemt het **Overzicht** elke provider.
- **Hoofdbeheerders** houden altijd hun eigen instellingen onder **Beveiliging**, met één uitzondering: bent u op een server die geen e-mail kan versturen pas na uw registratie hoofdbeheerder geworden, dan verwijdert uw eerste aanmelding met de eigen SSO van de server wat u had ingesteld. Stel dan een nieuw wachtwoord in: daarmee komt u binnen als de provider niet werkt.
- **Wat u eerder hebt ingesteld**, blijft bewaard, behalve op een server die geen e-mail kan versturen: daar verwijdert uw eerste aanmelding met de eigen SSO van de server, Google of Microsoft het, omdat iemand anders het kan hebben ingesteld. Een serverbeheerder kan het wissen, en ook een eigenaar van alle projecten waartoe u behoort; u krijgt een e-mail als dat gebeurt.

### Bevestigen dat u het bent

Sommige wijzigingen vragen u eerst te bevestigen dat u het bent, ook al bent u aangemeld, zodat niemand ze kan doen vanuit een browser waarin u aangemeld bent gebleven. OneUptime vraagt het voordat u:

- uw e-mailadres of uw wachtwoord wijzigt;
- een passkey, een beveiligingssleutel of een authenticator-app toevoegt of verwijdert;
- nieuwe back-upcodes krijgt terwijl u nog ongebruikte hebt;
- tweefactorauthenticatie uitschakelt;
- uw account verwijdert.

Het venster **Bevestig dat u het bent** vraagt om uw wachtwoord en, zolang tweefactorauthenticatie is ingeschakeld, om uw tweede stap: een code uit uw authenticator-app, uw beveiligingssleutel of een van uw back-upcodes. Elke code van een authenticator-app werkt één keer: hebt u zich net met een code aangemeld, wacht dan op de volgende. Met een passkey klikt u in plaats daarvan op **Passkey gebruiken**. Meldt u zich alleen aan via single sign-on, Google of Microsoft, klik dan op **Opnieuw aanmelden**: OneUptime vraagt uw identiteitsprovider u opnieuw te laten aanmelden en brengt u daarna terug naar de pagina. Dan wordt de wijziging doorgevoerd. Meldt u zich alleen aan met Vercel, dat niet kan bevestigen dat u het bent, kies dan in plaats daarvan **Op een andere manier aanmelden** en meld u aan met een link die u per e-mail krijgt.

Nadat u hebt bevestigd, wordt het u in die browser 10 minuten lang niet opnieuw gevraagd. Vijf verkeerde pogingen melden die browser af, maar vergrendelen uw account nooit: meld u opnieuw aan en probeer het nog een keer. OneUptime stuurt u een e-mail als dat gebeurt, en telkens wanneer een back-upcode bevestigt dat u het bent.

Op een zelf-gehoste server bevestigen hoofdbeheerders op dezelfde manier dat zij het zijn voordat ze wijzigen hoe iemand anders zich aanmeldt, het account van iemand anders verwijderen, iemand hoofdbeheerder maken, de single sign-on-providers of e-mailinstellingen van de server wijzigen, mensen zonder uitnodiging aan teams laten toevoegen, de uitnodigingslink ophalen van iemand die nog geen wachtwoord heeft, of een master API-sleutel maken of weer inschakelen. De master API-sleutel kan deze wijzigingen niet doen.

Opnieuw aanmelden telt alleen als uw identiteitsprovider aangeeft dat u zich hebt aangemeld nadat OneUptime u ernaartoe stuurde. Meldt de provider u aan met een sessie die hij al heeft, zonder om uw wachtwoord te vragen, dan bevestigt dat niets: meld u eerst af bij de provider en klik dan op **Opnieuw aanmelden**. Waar uw server aanmelden met een gemailde link toestaat, doet **Op een andere manier aanmelden** dat in plaats daarvan. Wat OneUptime aan elke provider vraagt, en wat een beheerder kan wijzigen als opnieuw aanmelden niets bevestigt:

| Provider | Wat OneUptime vraagt | Als het niets bevestigt |
| --- | --- | --- |
| SAML | `ForceAuthn="true"` en wanneer u zich aanmeldde (`AuthnInstant`) | Laat de provider het verzoek opvolgen, bijvoorbeeld met Honor Force Authentication in Okta. |
| OpenID Connect | `prompt=login` en `max_age=0` (Microsoft Entra ID: alleen `prompt=login`), en wanneer u zich aanmeldde (`auth_time`) | Laat de provider `auth_time` meesturen. Voeg het in Microsoft Entra ID als optionele claim toe aan het ID-token. |
| Google | Wanneer u zich aanmeldde (`auth_time`). Google kan niet worden gevraagd u opnieuw te laten aanmelden. | Schakel Session age claims in voor de Google-aanmeldapp van de server, die gepubliceerd en geverifieerd moet zijn. |
| Microsoft | `prompt=login`, en wanneer u zich aanmeldde (`auth_time`) | Voeg `auth_time` als optionele claim toe aan het ID-token van de Microsoft-aanmeldapp van de server. |
| Vercel | Niets: Vercel kan niet worden gevraagd u opnieuw te laten aanmelden, en geeft niet door wanneer u zich hebt aangemeld. | Het bevestigt nooit. Kies **Op een andere manier aanmelden** en meld u aan met een link die u per e-mail krijgt, of stel een wachtwoord in met **Wachtwoord vergeten?** en bevestig daarmee. |

Wat u instelt in Okta, Microsoft Entra ID, Keycloak en Google Workspace, staat op de pagina [SSO](/docs/identity/sso#opnieuw-aanmelden-om-te-bevestigen-dat-u-het-bent).

## Uw projecten

U kunt bij zoveel projecten horen als u wilt. De projectkiezer linksboven in het dashboard toont ze: kies er een om ernaar te wisselen.

- **Een project aanmaken**: open de projectkiezer en klik op **Nieuw project aanmaken**. Op een zelf-gehoste installatie kan de beheerder het aanmaken van projecten voorbehouden aan beheerders.
- **Een uitnodiging accepteren**: wanneer iemand u uitnodigt, toont de bel rechtsboven de openstaande uitnodiging en opent die **Projectuitnodigingen**. Daar kiest u **Accepteren** of **Afwijzen**.
- **Een project verlaten**: vraag iemand die de gebruikers van het project beheert om u te verwijderen, met **Verwijderen uit project** op de pagina **Gebruikers**.

## Wat elk project voor u bewaart

**Gebruikersinstellingen**, rechts in de balk onder de bovenste balk, zijn alleen van u, en elk project heeft zijn eigen. Open ze in elk project waarin u bereikbaarheidsdienst hebt. Ze openen op **Instellingschecklist** zolang er iets in te stellen is, en op **Meldingsmethoden** zodra er niets wezenlijks meer ontbreekt.

| Pagina | Waarvoor ze dient | Meer weten |
| --- | --- | --- |
| **Instellingschecklist** | Leidt u door alles hieronder, en toont wat er nog te doen is. | |
| **Meldingsmethoden** | De e-mailadressen, telefoonnummers, apps en webhooks waarop OneUptime u kan bereiken. Uw inlog-e-mail wordt voor u toegevoegd. | |
| **Hoe ik bereikbaar ben** | Welke methode wordt gebruikt, en na hoe lang, wanneer een bereikbaarheidsbeleid u oproept. | [Escalatieregels](/docs/on-call/escalation-rules) |
| **Meldingsinstellingen** | Welke updates over incidenten, waarschuwingen, monitoren en meer u krijgt, en via welk kanaal. | |
| **E-mailvoorkeuren** | Hoeveel e-mails u krijgt: één voor één, of gebundeld. | [Meldingsoverzicht](/docs/emails/notification-rollup) |
| **Bereikbaarheidslogboeken** | Elke oproep die naar u is gestuurd, en wat ermee gebeurde. | |
| **Inkomende telefoonnummers** | Het nummer waarop een beleid voor inkomende oproepen u belt. | [Beleid voor inkomende oproepen](/docs/on-call/incoming-call-policy) |
| **Agendafeed** | Uw bereikbaarheidsdiensten in Google Calendar, Apple Calendar of Outlook. | [Agendafeeds](/docs/on-call/calendar-feeds) |

## Taal en thema

Uw thema wordt in uw browser opgeslagen, dus stel het opnieuw in op een andere browser of een ander apparaat. Uw taal wordt in uw account opgeslagen zodra u die kiest, en elke browser waarin u inlogt, start in die taal. Ze blijven bewaard als u uitlogt, dus op een gedeelde computer begint de volgende persoon met uw instellingen.

- **Taal**: het dashboard start in de taal van uw browser. Om die te wijzigen, gebruikt u het taalmenu onderaan elke pagina. Uw keuze wordt in uw account opgeslagen, net als **Taal** in uw profiel, en OneUptime schrijft uw oproepen voor dienst in die taal. Zie [De taal van uw oproepen](/docs/notifications/index#de-taal-van-je-oproepen). Deze documentatie heeft bovenaan een eigen taalmenu.
- **Thema**: kies **Licht**, **Donker** of **Systeem** in het gebruikersmenu. **Systeem** is licht of donker zoals uw apparaat is ingesteld, en verandert mee; elke browser start ermee. De aanmeldpagina's gebruiken hetzelfde thema.

## Uw account verwijderen

Open **Gevarenzone → Account verwijderen**. U kunt uw account pas verwijderen als u in geen enkel project meer zit: de pagina toont de projecten waarin u nog zit. Verlaat die eerst, klik dan op **Account verwijderen** en bevestig. Het verwijderen van uw account is definitief en kan niet ongedaan worden gemaakt. Voordat OneUptime uw account verwijdert, vraagt het u te bevestigen dat u het bent.

## Problemen oplossen

:::details Ik heb de e-mail om mijn adres te verifiëren niet ontvangen
Opnieuw inloggen stuurt een nieuwe link: kijk ook in uw spammap. Kunt u niet inloggen, gebruik dan **Wachtwoord vergeten?** op de inlogpagina. De resetlink verifieert uw adres ook.
:::

:::details Na het registreren kreeg ik een e-mail dat ik al een account heb
Dat adres heeft al een OneUptime-account, dus het registreren heeft niets aangemaakt en niets gewijzigd. Log ermee in, of gebruik **Wachtwoord vergeten?** op de inlogpagina als u uw wachtwoord niet meer weet. De registratiepagina zegt voor elk adres hetzelfde, en vertelt dus niemand welke adressen een account hebben.
:::

:::details Mijn e-mailadres is niet gewijzigd
Uw adres verandert pas zodra u de link opent die OneUptime naar het nieuwe adres stuurde, en alleen in een browser waarin u bij uw account bent ingelogd. De link werkt 24 uur: is hij verlopen, dan staat dat in uw profiel, en **Link opnieuw versturen** stuurt een nieuwe. Gebruikt een ander account dat adres al, dan staat dat in de e-mail die daarheen ging, en blijft uw adres zoals het is.
:::

:::details Ik kreeg een e-mail dat mijn e-mailadres is gewijzigd
OneUptime stuurt een e-mail naar het adres dat uw account had, telkens wanneer dat adres verandert: wanneer u de link opent die naar een nieuw adres is gestuurd, wanneer een serverbeheerder het wijzigt of wanneer de identiteitsprovider van uw organisatie het wijzigt. Hebt u de wijziging zelf gedaan, dan hoeft u niets te doen. Zo niet, dan heeft iemand die zich bij uw account kon aanmelden het naar een eigen adres verplaatst: neem vanaf uw oude adres contact op met uw serverbeheerder of, bij OneUptime Cloud, met support@oneuptime.com, die het kunnen terugzetten. De e-mail toont het nieuwe adres maar gedeeltelijk en bevat geen link om de wijziging ongedaan te maken: zo'n link zou werken voor iedereen die uw oude mailbox leest.
:::

:::details Ik kreeg een e-mail over een nieuwe aanmelding
Wanneer iemand zich met alleen uw wachtwoord aanmeldt, vanaf een apparaat of vanuit een land van waaruit uw account de laatste tijd niet is gebruikt, mailt OneUptime u wanneer dat was, waarvandaan en op welk apparaat. Was u het zelf, met een nieuwe telefoon of op reis, dan hoeft u niets te doen. Zo niet, dan kent iemand anders uw wachtwoord: stel het opnieuw in met de knop in de e-mail, dat meldt alle apparaten af van uw account. Open daarna **Beveiliging → Tweefactorauthenticatie** en voeg een tweede stap toe, zodat uw wachtwoord alleen uw account niet meer opent. Een aanmelding waarvoor meer nodig was dan uw wachtwoord, zoals een tweede stap, een passkey, een link per e-mail of single sign-on, stuurt zo'n e-mail niet.
:::

:::details Ik ben mijn authenticator-app kwijt
Kies bij de tweede stap van het inloggen **Geen toegang meer tot uw authenticator-app?** en voer een van uw back-upcodes in. Open daarna **Beveiliging → Tweefactorauthenticatie** en voeg uw nieuwe app toe. Zonder back-upcodes vraagt u een beheerder van uw OneUptime-installatie om de tweefactorauthenticatie van uw account te resetten. Bent u de enige, zie dan [Een hoofdbeheerder weer binnenlaten](/docs/self-hosted/hardening#een-hoofdbeheerder-weer-binnenlaten). Op OneUptime Cloud schrijft u in plaats daarvan naar support@oneuptime.com, of vraagt u, als SSO uw aanmelding beheert, een Projecteigenaar om uw aanmeldinstellingen te wissen.
:::

:::details Inloggen laat mij wachten voordat ik een andere code probeer
Na vijf verkeerde codes op rij wacht elke volgende code voordat die wordt gecontroleerd: één minuut, dan twee, dan vier, enzovoort, tot een uur. OneUptime telt verkeerde codes voor uw account, waar ze ook worden ingevoerd, stuurt u een e-mail wanneer het wachten begint, en begint opnieuw te tellen zodra u een code goed invoert. Wacht en probeer het opnieuw, log in met een beveiligingssleutel, of kies **Geen toegang meer tot uw authenticator-app?** en voer een back-upcode in. Hebt u die codes niet ingevoerd, dan kent iemand uw wachtwoord, kan iemand uw e-mail lezen of heeft iemand zich op OneUptime Cloud als u aangemeld via de single sign-on van een project, en de e-mail die OneUptime u heeft gestuurd, zegt welke van de drie. Kan iemand uw e-mail lezen, wijzig dan eerst het wachtwoord van uw e-mailaccount en verwijder elke doorstuurregel die u niet zelf hebt ingesteld: een nieuw OneUptime-wachtwoord alleen houdt diegene niet tegen om nog een inloglink aan te vragen. Reset daarna uw wachtwoord met **Wachtwoord vergeten?** op de inlogpagina, wat het wachten beëindigt en elke al verzonden inloglink ongeldig maakt. Op OneUptime Cloud kan daarna geen project u met zijn single sign-on aanmelden tot u die opnieuw bevestigt vanuit uw e-mail: kwam diegene langs die weg, zeg het dan ook tegen een beheerder van het project.
:::

:::details Tijden in het dashboard wijken een uur af
Het dashboard toont tijden in de **Tijdzone** van uw profiel, niet in die van uw computer. Controleer die onder **Gebruikersprofiel → Overzicht**.
:::

## Volgende stappen

:::cards
- [Startpagina en sneltoetsen](/docs/introduction/home): Uw weg vinden in het dashboard.
- [Escalatieregels](/docs/on-call/escalation-rules): Hoe een bereikbaarheidsbeleid u oproept.
- [Gebruikers, teams en machtigingen](/docs/permissions/index): Wat bepaalt wat u in een project mag doen.
- [SSO](/docs/identity/sso): Inloggen via de identiteitsprovider van uw bedrijf.
:::
