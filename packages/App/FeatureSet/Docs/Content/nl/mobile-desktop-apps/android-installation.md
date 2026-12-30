# Android-installatie

Installeer **OneUptime On-Call** op een Android-telefoon of -tablet, verbind de app met uw OneUptime en meld u aan. Stuur uzelf daarna een testmelding, en laat dringende dienstoproepen door de stille modus en Niet storen heen klinken.

:::cards
- [De app installeren](#de-app-installeren): Van Google Play, of de APK op een telefoon zonder Google Play.
- [Aanmelden](#aanmelden): OneUptime Cloud of uw eigen OneUptime, dan uw account.
- [Controleren dat oproepen de telefoon bereiken](#controleren-dat-oproepen-de-telefoon-bereiken): De telefoon in het dashboard vinden en testen.
- [Door de stille modus heen klinken](#door-de-stille-modus-heen-klinken): Kritieke meldingen en het alarmgeluid.
- [Probleemoplossing](#probleemoplossing): Problemen met aanmelden, meldingen en installeren.
:::

## Voordat u begint

- Een telefoon of tablet met Android 7.0 of nieuwer.
- Een account in een OneUptime-project. Om opgeroepen te worden, moet u ook dienst hebben: zie [Escalatieregels](/docs/on-call/escalation-rules).
- Het adres van uw OneUptime: `https://oneuptime.com` op OneUptime Cloud, of uw eigen adres, zoals `https://oneuptime.example.com`. De app maakt alleen verbinding via HTTPS.

## De app installeren

:::tabs
@tab Google Play
1. Open op de telefoon [OneUptime On-Call op Google Play](https://play.google.com/store/apps/details?id=com.oneuptime.oncall), of zoek in Google Play naar OneUptime On-Call.
2. Tik op **Installeren** en daarna op **Openen**.

Google Play houdt de app up-to-date.
@tab APK
Voor een telefoon zonder Google Play. De APK wordt voor elke OneUptime-release uit dezelfde code gebouwd en aan de release op GitHub toegevoegd.

1. Open op de telefoon [de nieuwste APK](https://github.com/OneUptime/oneuptime/releases/latest/download/oneuptime-on-call-android-app.apk).
2. Open het gedownloade bestand. Als Android erom vraagt, sta uw browser toe onbekende apps te installeren, en tik dan op **Installeren**.
3. Open OneUptime On-Call vanuit uw apps.

Een APK werkt zichzelf niet bij: installeer af en toe de nieuwste eroverheen. Uw aanmelding en instellingen blijven behouden.

Een telefoon zonder de pushdienst van Google krijgt zijn oproepen via een push-app, zoals [ntfy](https://docs.ntfy.sh/subscribe/phone/): installeer er een, open hem één keer en open dan OneUptime On-Call. Hiervoor hebt u een versie nodig die nieuwer is dan 1.8.0. Zie [Telefoons zonder Google oproepen](/docs/self-hosted/push-notifications#push-zonder-internettoegang-met-unifiedpush).
:::

## Aanmelden

```mermaid title="Wat de app doet wanneer u zich aanmeldt"
flowchart TB
    Cloud["De app opent het<br/>aanmeldscherm van<br/>OneUptime Cloud"]
    Server["Zelf gehost: u wisselt<br/>van server, en de app<br/>controleert of uw<br/>OneUptime antwoordt"]
    SignIn["U meldt zich aan:<br/>wachtwoord, Google,<br/>Microsoft, passkey<br/>of SSO"]
    Allow["U staat meldingen toe"]
    Register["De app registreert<br/>de telefoon in elk<br/>van uw projecten"]
    Rules["Elk project voegt<br/>de telefoon toe aan uw<br/>Hoe ik bereikbaar ben"]
    Cloud --> Server --> SignIn --> Allow --> Register --> Rules
```

:::steps
### Verbinden met uw OneUptime
Open de app. Die opent op **Welcome back**, het aanmeldscherm van OneUptime Cloud, `https://oneuptime.com`: op OneUptime Cloud hoeft u niets te wijzigen. Tik bij een zelf gehost OneUptime onderaan op **Using self-hosted? Change server**, voer op **Connect your workspace** het adres van uw OneUptime in, en tik op **Connect**. De app gaat verder zodra `https://<your-oneuptime>/api/status` antwoordt. Het aanmeldscherm toont uw OneUptime daarna onder **Connected server**.

### Aanmelden bij uw account
Gebruik de manier waarop uw account zich aanmeldt:

- Uw e-mailadres en wachtwoord, dan **Sign In**. **Forgot password?** mailt u een link om een nieuw wachtwoord in te stellen.
- **Sign in with SSO**, als uw organisatie single sign-on gebruikt. Kies uw provider, of voer uw zakelijke e-mailadres in en tik op **Continue**. Een beveiligde browser opent, en u bent terug in de app zodra u bent aangemeld.
- **Continue with Google** of **Sign in with Microsoft**, als uw OneUptime ze aanbiedt, zoals OneUptime Cloud doet. Een beveiligde browser opent, en u bent terug in de app zodra u bent aangemeld.
- **Sign in with a passkey**, zodra u er een in het dashboard hebt toegevoegd: zie [Een passkey toevoegen](/docs/introduction/your-account#een-passkey-toevoegen). Uw browser opent om hem te bevestigen en brengt u daarna terug.

Met tweefactorauthenticatie aan voert u de zescijferige code uit uw authenticator-app in, of een van uw back-upcodes. Een beveiligingssleutel kan in de app niet worden gebruikt. Vereist uw beheerder tweefactorauthenticatie en hebt u die nog niet ingesteld, dan stelt de app eerst samen met u een authenticator-app in.

### Meldingen toestaan
Wanneer Android vraagt of OneUptime On-Call meldingen mag sturen, tikt u op **Toestaan**. Android 13 en nieuwer vragen het; oudere versies staan ze toe zolang u ze niet uitschakelt.

De app registreert de telefoon daarna in elk van uw projecten. Elk project toont hem tussen uw pushapparaten en voegt hem toe aan uw "Hoe ik bereikbaar ben", zodat uw oproepen hem vanaf nu bereiken.
:::

De app toont één project tegelijk: tik bovenaan een scherm op de naam van het project om te wisselen. Een project dat single sign-on vereist, staat onder **Settings → Manage Projects** als **SSO Required** tot u daar op **Authenticate with SSO** tikt.

Bij een nieuwe installatie opent de app daarna één keer **Get Ready for On-Call**: drie stappen zodat een oproep de telefoon bereikt, ook 's nachts met Niet storen aan. Sta meldingen toe, tik op **Turn On Critical Alerts**, daarna op **Send Test Page**, en bevestig de testoproep vanuit de melding. **Not Now** sluit het scherm, en **Settings → Get Ready for On-Call** opent het op elk moment opnieuw. Moet toegang tot Niet storen in de Android-instellingen worden toegestaan, dan worden kritieke meldingen ingeschakeld zodra u terugkeert naar de app.

## Controleren dat oproepen de telefoon bereiken

:::steps
### De telefoon in het dashboard vinden
Open in het dashboard **Gebruikersinstellingen → Meldingsmethoden** en het tabblad **Pushmeldingen**. De telefoon staat onder **Apparaten voor pushmeldingen** met de naam van zijn model. Elk project houdt een eigen lijst bij.

### Een test sturen
Klik op **Testmelding** in de rij van de telefoon. Er komt een melding op de telefoon; tik erop om de app te openen.
:::

Uw bereikbaarheidsregels bepalen welke oproepen naar de telefoon gaan, en hoe snel: zie **Gebruikersinstellingen → Hoe ik bereikbaar ben**. Een nieuwe telefoon krijgt dezelfde standaardregels als elke andere methode die u toevoegt.

## Door de stille modus heen klinken

Standaard volgt een dienstoproep de geluidsinstellingen van de telefoon: een gedempte telefoon blijft stil, en Niet storen houdt de oproep tegen. Kritieke meldingen laten dienstoproepen door beide heen klinken. Ze staan uit tot u ze inschakelt, per telefoon.

```mermaid title="Of een dienstoproep op Android toch klinkt"
flowchart TB
    Page["Een dienstoproep<br/>voor deze telefoon"]
    Rule{"Regel op Kritieke<br/>waarschuwing?"}
    Device{"Critical On-Call<br/>Alerts aan?"}
    Quiet["Volgt het geluid en<br/>Niet storen van<br/>de telefoon"]
    Loud["Speelt uw alarm door<br/>de stille modus en<br/>Niet storen heen"]
    Page --> Rule
    Rule -->|"nee: Normaal"| Quiet
    Rule -->|"ja"| Device
    Device -->|"nee"| Quiet
    Device -->|"ja"| Loud
```

:::steps
### Critical On-Call Alerts inschakelen
Open in de app **Settings** en schakel onder **Notifications** de schakelaar **Critical On-Call Alerts** in.

### Toegang tot Niet storen toestaan
Android opent zijn lijst **Toegang tot Niet storen**. Schakel de toegang in voor OneUptime On-Call en ga terug naar de app: die controleert de toegang en meldt onder de schakelaar of oproepen zullen klinken.

### Een alarmgeluid kiezen
Tik onder de schakelaar op **Alarm Sound**. Naast het eigen geluid van de telefoon biedt de app Klaxon, Siren, Digital alarm, Smoke alarm en Rising alarm, dat zacht begint en steeds harder wordt. Tik naast een geluid op afspelen om het te horen. Een kritieke oproep speelt op het alarmvolume van de telefoon, dus houd dat hoog.

### Laten klinken tot u reageert
Een oproep speelt zijn geluid één keer af. Zet onder het alarmgeluid **Ring Until Answered** aan, dan blijft hij klinken tot u hem opent of wegveegt, maximaal 10 minuten.
:::

Alleen dienstoproepen klinken toch, en alleen van stappen in "Hoe ik bereikbaar ben" die op **Kritieke waarschuwing** staan, de standaard. Een stap op **Normaal** volgt de instellingen van de telefoon, wat de schakelaar ook zegt, zodat u gewekt kunt worden voor een kritiek incident en stil opgeroepen voor een klein incident. Stuur een **Testmelding** terwijl de telefoon stil staat zoals u hem 's nachts stilzet, om te horen wat een oproep zal doen.

In versies na 1.8.0 klinkt een kritieke oproep als een wekker, dus u hoort hem ook op een telefoon die op trillen of stil staat. Tot en met 1.8.0 klinkt hij alleen door Niet storen heen: werk de app bij.

Ook **Ring Until Answered** vraagt een versie na 1.8.0. Het geluid stopt ook als u de app opent of gebruikt of het meldingenpaneel omlaag trekt, en als de melding van een andere app geluid maakt. Na 10 minuten blijft de oproep in het paneel staan zonder te klinken.

> [!IMPORTANT]
> Een Samsung-telefoon speelt op **Stil** of **Trillen** helemaal geen meldingsgeluid af, dus dan klinkt er geen oproep. Laat hem voor een rustige nacht op **Geluid** staan en zet **Niet storen** aan, of een modus zoals Slapen, met wekkers daarin toegestaan. De **Settings** van de app zeggen het zolang de telefoon op Stil of Trillen staat.

## Voorkomen dat oproepen te laat aankomen

OneUptime stuurt dienstoproepen met hoge prioriteit, die Android ook bezorgt aan een telefoon die al uren niets doet. Een telefoon die het batterijgebruik van de app beperkt, kan ze toch tegenhouden:

- Open **Instellingen → Apps → OneUptime On-Call → Batterij** en kies **Onbeperkt**. Sommige telefoons noemen het **Batterijgebruik van app**.
- Controleer of de meldingen van de app aanstaan, onder **Instellingen → Apps → OneUptime On-Call → Meldingen**.
- Laat OneUptime On-Call buiten elke lijst voor batterijbesparing of slapende apps die uw telefoon bijhoudt.

## De app vergrendelen

Schakel in de app onder **Settings** de schakelaar **Biometric Unlock** in, en de app vraagt bij elke start om uw vingerafdruk, uw gezicht of de schermvergrendeling van de telefoon. De schakelaar verschijnt zodra de telefoon ontgrendelen met vingerafdruk of gezicht heeft ingesteld. **Appearance**, op hetzelfde scherm, kiest het lichte of donkere uiterlijk, of volgt de telefoon.

## Bijwerken, afmelden of verwijderen

- **Bijwerken.** Google Play werkt de app bij. Installeer bij de APK de nieuwste eroverheen. De versie van de app staat onderaan het scherm **Settings**.
- **Afmelden.** **Settings → Sign Out** meldt u af en haalt de telefoon in elk project uit uw pushapparaten, samen met zijn stappen in "Hoe ik bereikbaar ben". Meldt u zich weer aan, dan komt hij terug met de standaardstappen.
- **Verwijderen.** Verwijder de app zoals elke andere. Was u nog aangemeld, dan blijft de telefoon in uw lijst tot een push ernaar mislukt: OneUptime markeert hem dan als **Ontvangt geen meldingen**. Verwijder die vermelding met **Verwijderen**: installeert u de app opnieuw en meldt u zich aan, dan wordt de telefoon als nieuwe vermelding toegevoegd, met de standaardregels.

## Probleemoplossing

:::details „Could not connect to the server”
De app kon `https://<your-oneuptime>/api/status` niet bereiken. Controleer het adres, inclusief `https://`. Staat uw OneUptime in een privénetwerk, verbind de telefoon er dan eerst mee, bijvoorbeeld via uw VPN. Open dat adres in de browser van de telefoon: het toont `{"status":"ok"}` als de telefoon OneUptime kan bereiken.
:::

:::details Er komen geen meldingen aan
- Controleer in de Android-instellingen of meldingen voor de app aanstaan, en of Niet storen uit is of kritieke meldingen aan zijn.
- Controleer of de telefoon onder **Pushmeldingen** staat in **Gebruikersinstellingen → Meldingsmethoden**, en stuur hem een **Testmelding**.
- Open op een telefoon zonder de pushdienst van Google de **Settings** van de app: daar staat het als een push-app, zoals ntfy, ontbreekt.
- Is de telefoon gemarkeerd als **Ontvangt geen meldingen**, open dan de app terwijl u bent aangemeld. Die registreert de telefoon opnieuw; zie [Wanneer een telefoon zich opnieuw moet registreren](/docs/mobile-desktop-apps/faq-troubleshooting#wanneer-een-telefoon-zich-opnieuw-moet-registreren).
- Controleer uw bereikbaarheidsregels onder **Gebruikersinstellingen → Hoe ik bereikbaar ben**.
- Controleer bij een zelf gehost OneUptime of uw server zijn push-relay bereikt: zie [Pushmeldingen](/docs/self-hosted/push-notifications#netwerktoegang).
:::

:::details Kritieke meldingen blijven stil op een stilgezette telefoon
- Werk de app bij: tot en met versie 1.8.0 blijft een kritieke oproep stil op een telefoon die op trillen of stil staat.
- Open in de app **Settings**: de regels onder **Critical On-Call Alerts** zeggen wat oproepen stil houdt en openen de juiste instelling. Vaak is de toegang tot Niet storen niet toegestaan: sta die toe onder **Instellingen → Meldingen → Toegang tot Niet storen** en ga terug naar de app. Hebt u een alarmgeluid gekozen, dan moet ook het meldingskanaal van dat geluid Niet storen mogen negeren.
- Sta wekkers toe in Niet storen, en in elke modus die het aanzet.
- Laat een Samsung-telefoon op **Geluid** staan, niet op **Stil** of **Trillen**.
:::

:::details „App niet geïnstalleerd” bij het installeren van de APK
OneUptime On-Call staat al op de telefoon vanuit een andere bron, zoals Google Play, en Android installeert de ene niet over de andere. Verwijder de app, installeer de APK en meld u opnieuw aan.
:::

:::details Geen schakelaar Biometric Unlock
De schakelaar verschijnt zodra ontgrendelen met vingerafdruk of gezicht is ingesteld in de Android-instellingen.
:::

## Volgende stappen

:::cards
- [Veelgestelde vragen en probleemoplossing](/docs/mobile-desktop-apps/faq-troubleshooting): Wat te doen als een telefoon geen oproepen meer krijgt.
- [iOS-installatie](/docs/mobile-desktop-apps/ios-installation): Dezelfde app op een iPhone of iPad.
- [Escalatieregels](/docs/on-call/escalation-rules): Bepalen wie wordt opgeroepen, en wanneer.
- [Pushmeldingen](/docs/self-hosted/push-notifications): Hoe een zelf gehost OneUptime oproepen naar telefoons stuurt.
:::
