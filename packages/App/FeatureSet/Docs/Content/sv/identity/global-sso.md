# Global SSO

Med global SSO konfigurerar en **instansadministratör** i OneUptime (master admin) en identitetsleverantör för SAML 2.0 eller OpenID Connect (OIDC) **en gång**, på instansnivå, och ansluter den till valfritt projekt på servern. I stället för att varje Projektägare konfigurerar sin egen identitetsleverantör konfigurerar en master admin en som betjänar hela instansen.

> [!NOTE]
> Global SSO, inklusive reglaget "Require SSO to Sign In" för hela instansen, ingår i alla OneUptime-utgåvor: alla självhostade instanser har det, även Community Edition, och det kräver ingen licens. Det är instansadministration och gäller därför inte OneUptime Cloud. Se [Enterprise Edition](/docs/self-hosted/enterprise) för vad varje utgåva innehåller.

:::cards
- [Konfigurera en leverantör](#konfigurera-global-sso): Skapa den, ge din identitetsleverantör OneUptimes URL:er och testa den.
- [Hur användare loggar in](#hur-användare-loggar-in): Endast befintliga medlemmar, eller nya personer som läggs till i projekten du ansluter.
- [Kräv SSO](#kräv-sso): Kräv SSO för ett projekt, eller för hela instansen och dess inloggningssida.
- [Stäng av en leverantör](#stänga-av-eller-ta-bort-en-leverantör): Vad som upphör, och vilka ändringar OneUptime avvisar.
:::

## Global SSO jämfört med projekt-SSO

|                         | Projekt-SSO                                       | Global SSO                                          |
| ----------------------- | ------------------------------------------------- | --------------------------------------------------- |
| Konfigureras av         | Projektägare eller Projektadministratör (Projektinställningar) | Instansens master admin (Admin Dashboard)          |
| Omfattning              | Ett enskilt projekt                               | Hela instansen, kan anslutas till valfritt projekt  |
| Resultat vid inloggning | Åtkomst till just det projektet                   | Åtkomst till alla projekt användaren kan nå         |

För ett enskilt projekts egen leverantör, se [SSO](/docs/identity/sso).

## Konfigurera global SSO

:::steps
### Öppna listan över leverantörer

Logga in som master admin och välj **Administratörspanel** i användarmenyn. Gå sedan till **Inställningar** > **Enkel inloggning**. Sidan listar instansens SAML-leverantörer, sedan dess OpenID Connect-leverantörer och sist kortet **Kräv SSO**.

### Skapa leverantören

:::tabs
@tab SAML
- Klicka på **Lägg till SAML-leverantör**.
- Ange ett **Namn**, **Inloggnings-URL** och **Utfärdare** från din identitetsleverantör, och klistra in **Offentligt certifikat**. Resten är redan ifyllt under **Fler fält**: **Signaturmetod** (`RSA-SHA256`), **Digest-metod** (`SHA256`) och en beskrivning (`Sign in with` och namnet). De två metoderna är bara en anteckning för dig: varje svar säger själv hur det är signerat, och OneUptime kontrollerar det med certifikatet. När du sparar öppnas leverantörens sida.
@tab OpenID Connect
- Klicka på **Lägg till OIDC-leverantör**.
- Ange ett **Namn**, **Utfärdar-URL** samt **Klient-ID** och **Klienthemlighet** för appen du har registrerat i din IdP. Det fungerar också att klistra in IdP:ns discovery-URL i **Utfärdar-URL**. Resten är redan ifyllt under **Fler fält**: **Discovery-URL** (utfärdaren följd av `/.well-known/openid-configuration`), **Omfattningar** (`openid email profile`), anspråksnamnen `email` och `name` och en beskrivning (`Sign in with` och namnet). Ändra dem bara om din IdP kräver det. När du sparar öppnas leverantörens sida.
:::

### Kopiera OneUptimes URL:er till din identitetsleverantör

:::tabs
@tab SAML
På leverantörens sida visar kortet **Identitetsleverantörens URL:er** **ACS URL (Assertion Consumer Service / Reply URL)** och **Issuer (Entity ID)**. Klistra in båda i din identitetsleverantör (Okta, Microsoft Entra ID, OneLogin, JumpCloud med flera).
@tab OpenID Connect
På leverantörens sida visar kortet **Identitetsleverantörens URL** **Redirect URI (Callback URL)**. Lägg till den bland din identitetsleverantörs tillåtna omdirigerings-URI:er.
:::

### Slå på leverantören

En ny leverantör börjar avstängd. Klicka på **Redigera konfiguration** på leverantörens sida och slå på **Aktiverad**.

Att slå på en global leverantör lägger bara till den bland inloggningssidans alternativ för enkel inloggning — den tvingar aldrig fram SSO och stänger aldrig ute någon, så det är säkert att slå på den, testa den och stänga av den igen vid behov. Så länge hela instansen kräver SSO erbjuder inloggningssidan dock bara de leverantörer som är påslagna: testa en leverantör innan du kräver SSO.

### Testa leverantören

Använd länken i kortet **Testa den här SSO-leverantören** (**Testa den här OIDC-leverantören** för OpenID Connect) för att köra en fullständig inloggning via din identitetsleverantör. **Testa inloggning** på leverantörens rad på **Enkel inloggning** startar samma inloggning i en ny flik. Du behöver inte ansluta några projekt först: testet loggar in dig i de projekt du redan är med i. Leverantören måste vara påslagen för att länken ska fungera.
:::

## Hur användare loggar in

Hur en global leverantör beter sig beror på om du ansluter några projekt till den:

```mermaid title="Vad en global leverantör gör vid inloggning"
flowchart TB
    S["Någon loggar in"] --> A{"Projekt anslutna?"}
    A -->|"Nej"| K{"Har ett konto?"}
    K -->|"Nej"| R["Avvisad:<br/>bjud in först"]
    K -->|"Ja"| E["Inloggad i<br/>sina projekt"]
    A -->|"Ja"| D{"Ny, med<br/>registrering<br/>avstängd?"}
    D -->|"Ja"| R
    D -->|"Nej"| P["Läggs till i<br/>anslutna projekt<br/>som personen inte<br/>är med i ännu"]
    P --> E
```

- **Inga projekt anslutna (alla projekt / inbjudan först):** Användare kan logga in med leverantören och nå **alla projekt de redan är medlemmar i**. Nya användare skapas **inte** automatiskt — en användare måste först bjudas in till ett projekt. Använd detta för företagsövergripande SSO där medlemskap hanteras på annat håll.

- **Projekt anslutna (automatisk etablering):** Öppna leverantören och använd tabellen **Kopplade projekt** för att ansluta ett eller flera projekt, vart och ett med en uppsättning standardteam. Användare som loggar in **etableras automatiskt** i dessa projekt och läggs till i standardteamen: en ny person vid sin första inloggning, och en person som redan har ett konto, till exempel ett som du har skapat manuellt, vid nästa. Ett projekt som du ansluter börjar med sitt medlemsteam; välj andra team om nya användare ska börja med annan åtkomst. Ett anslutet projekt utan team lägger inte till någon. Lägg till ett projekt + team i taget för att bygga listan; för att ändra en anslutning, ta bort den och lägg till den igen.

Den som redan är medlem i ett anslutet projekt behåller sina team där.

Två frågor på leverantören ändrar detta, hopfällda under **Fler fält**. Varje fråga börjar på sitt första svar:

| Fråga | Svar |
| --- | --- |
| **Personer utan konto** | **Får ett vid sin första inloggning**: de går med i de anslutna projekten; är inget anslutet måste de först bjudas in. **Måste bjudas in först**: personer måste vara inbjudna till ett projekt innan de kan logga in med den här leverantören, även när projekt är anslutna. |
| **Var den här inloggningen räknas som SSO** | **Alla projekt**: projekt som kräver SSO godtar en inloggning med den här leverantören. **Bara anslutna projekt**: inloggning med den här leverantören uppfyller SSO-kravet bara i de projekt som är anslutna till den, så personer som redan är inloggade kan förlora åtkomsten till andra projekt. |

Med **Alla projekt** uppfyller inloggning med leverantören SSO-kravet i alla projekt personen tillhör, och anslutna projekt avgör bara var nya personer läggs till: inget av de två svaren lägger till någon i ett projekt. Så länge inget projekt med team är anslutet står det på leverantörens sida under **Personer utan konto** att inga nya kan logga in än.

## E-postadresser som din identitetsleverantör inte har verifierat

En global OpenID Connect-leverantör hittar kontot som den loggar in utifrån den e-postadress den skickar, precis som ett projekts leverantör, och master admins konton hittas på samma sätt. Därför loggar den inte in någon med en adress som leverantören säger att den inte har verifierat, med ett anspråk `email_verified` som är `false` eller något som varken är true eller false. Annars kunde någon lägga en master admins adress på sitt konto hos leverantören och logga in på hela instansen som hen. En leverantör som skickar `email_verified` som `true`, eller inte skickar det, som Microsoft Entra ID, loggar in folk som förut.

Via authentik 2025.10 och senare loggar ingen in förrän du ändrar dess omfattningsmappning för `email`, och via Keycloak ingen vars adress den inte har verifierat. Vad du ska ändra där, vad som fortfarande loggar in och vad personen ser finns på sidan [SSO](/docs/identity/sso#e-postadresser-som-din-identitetsleverantör-inte-har-verifierat). Master admins med ett lösenord kan logga in med det under tiden, på `/accounts/admin-login` så länge hela instansen kräver SSO.

## Logga även ut från identitetsleverantören

När man loggar ut från OneUptime förblir man inloggad hos identitetsleverantören, så på en delad dator kommer nästa person som loggar in med den leverantören in som den som gick. Klicka på **Redigera konfiguration** på en SAML- eller OpenID Connect-leverantör och slå på **Logga även ut från identitetsleverantören** under **Fler fält**: en utloggning från OneUptime avslutar då även sessionen hos leverantören, och leverantören skickar tillbaka webbläsaren till OneUptime. Den är avstängd som standard, eftersom den på en personlig bärbar dator även skulle logga ut personen från alla andra appar som använder leverantören.

:::tabs
@tab SAML
Ange identitetsleverantörens utloggnings-URL som **Utloggnings-URL** under **Fler fält**: utan den går reglaget inte att slå på. Ge sedan identitetsleverantören den **Single Logout URL** som kortet **Identitetsleverantörens URL:er** visar, och certifikatet som OneUptime signerar sina utloggningsbegäranden med, via **Ladda ned signeringscertifikat** på samma kort. När personen loggar ut hos identitetsleverantören eller från en annan app som använder den, loggar en identitetsleverantör som skickar utloggningsbegäranden till sina appar även ut personen från OneUptime.
@tab OpenID Connect
Registrera den omdirigerings-URI efter utloggning som kortet **Identitetsleverantörens URL** visar hos din leverantör som tillåten post-logout redirect URI. En leverantör vars discovery-dokument inte nämner någon `end_session_endpoint`, som Google, kan inte slå på den.
:::

Var Okta, Microsoft Entra ID, Auth0 och Keycloak har de här inställningarna står på sidan [SSO](/docs/identity/sso).

## Logga in igen för att bekräfta att det är du

Den som bara loggar in via en global leverantör bekräftar att det är de med **Logga in igen** innan de ändrar hur de loggar in eller tar bort sitt konto: OneUptime skickar tillbaka dem till leverantören med `ForceAuthn="true"` för SAML, eller `prompt=login` och `max_age=0` för OpenID Connect (bara `prompt=login` till Microsoft Entra ID), och räknar det bara när leverantören i `AuthnInstant` eller `auth_time` säger att de loggade in vid det tillfället eller senare. När du lägger till, ändrar eller tar bort en global leverantör blir du först ombedd att [bekräfta att det är du](/docs/introduction/your-account#bekräfta-att-det-är-du).

Vad du ska ställa in i Okta, Microsoft Entra ID, Keycloak och Google Workspace står på sidan [SSO](/docs/identity/sso#logga-in-igen-för-att-bekräfta-att-det-är-du).

## Kräv SSO

Att konfigurera en global leverantör tvingar ingen att använda den; inloggning med lösenord fungerar fortfarande. På en server som inte kan skicka e-post tar en persons första inloggning med leverantören dock bort kontots lösenord, passnycklar, tvåfaktorsautentisering och anslutna MCP-klienter och loggar ut det överallt annars, eftersom någon annan kan ha konfigurerat dem. Detsamma gäller ett konto som ett projekts egen SSO har skapat. För att kräva SSO slår du på kravet för ett projekt eller för hela instansen:

- **Per projekt:** ett projekt kan kräva SSO, och eventuellt kräva en _specifik_ leverantör (projekt eller global). Med **Hantera inloggning med SSO** också påslaget får personer vars alla projekt hanterar inloggningen så inget lösenord, ingen passnyckel och ingen tvåfaktorsautentisering i OneUptime. Se [Kräv SSO för ditt projekt](/docs/identity/sso#kräv-sso-för-ditt-projekt).
- **Hela instansen:** kortet **Kräv SSO** längst ned på **Admin** > **Inställningar** > **Enkel inloggning** har ett reglage **Kräv SSO för inloggning** som tvingar fram SSO för alla användare på instansen. Det ber om bekräftelse innan det slås på och sparas så snart du bekräftar. Master admins förblir undantagna så att de inte kan stängas ute. På en server som inte kan skicka e-post bör den som har blivit master admin efter sin registrering ange ett nytt lösenord efter sin första inloggning med leverantören, som tar bort det tidigare.

Så länge hela instansen kräver SSO:

- Inloggningssidan erbjuder bara SSO: en knapp för varje påslagen global leverantör, och inget lösenord, ingen passnyckel, ingen länk via e-post, ingen Google- eller Microsoft-inloggning och ingen registrering. Den behåller sökningen via e-post, som hittar ett projekts egen leverantör, bara så länge något projekt har en.
- OneUptime avvisar ett lösenord, en passnyckel, en länk via e-post, en Google- eller Microsoft-inloggning och en registrering med "This server requires single sign-on (SSO). Sign in with SSO instead." Bara en master admins lösenord eller passnyckel loggar fortfarande in personen. Användare får sitt konto genom att logga in med SSO eller genom en inbjudan.
- Personer som inte är master admins kan inte konfigurera lösenord, passnyckel, säkerhetsnyckel, autentiseringsapp, reservkoder eller tvåfaktorsautentisering, och en lösenordsåterställning skickar ingen länk till dem. Deras **Användarprofil** har ingen del som heter **Säkerhet**, och dess **Översikt** visar leverantörerna de loggar in med. Det de konfigurerade tidigare finns kvar men används inte, tills kravet stängs av.
- Kortet **Kräv SSO** visar hur många av dem som fortfarande har ett lösenord eller tvåfaktorsautentisering sparat, som skulle logga in dem igen om SSO slutade krävas. **Rensa inloggningsinställningar** raderar deras lösenord, passnycklar, säkerhetsnycklar, autentiseringsappar och reservkoder, stänger av tvåfaktorsautentisering och avslutar de sessioner de loggade in i utan SSO, efter att ha frågat. Det går inte att ångra, master admins behåller sina, varje persons projekt registrerar det i sina granskningsloggar, och varje person får ett e-postmeddelande om vad som togs bort och hur personen loggar in nu. När du rensar blir du först ombedd att [bekräfta att det är du](/docs/introduction/your-account#bekräfta-att-det-är-du).
- På en persons sida **Autentisering** under **Användare** gör **Rensa inloggningsinställningar** samma sak för just den personen, och **Ange lösenord** och **Skicka återställningslänk** säger att ett lösenord inte kommer att logga in personen. Du kan inte rensa dina egna där, och när du rensar en annan master admins inställningar måste du bekräfta att personen är master admin.
- Den som redan är inloggad med lösenord loggar in med SSO för att öppna ett projekt. Personen hamnar på projektets sida för enkel inloggning, som erbjuder projektets egna leverantörer och de globala leverantörer som loggar in användare i det. Kortet **Kräv SSO** visar hur många som fortfarande är inloggade utan SSO, och **Logga ut dem** avslutar deras sessioner på alla enheter på en gång. Huvudadministratörer förblir inloggade.
- Master admins loggar in med sitt lösenord på `/accounts/admin-login`, en adress som inloggningssidan inte länkar till. Kortet **Kräv SSO** visar hela adressen under reglaget, som **Inloggning för huvudadministratörer**: spara den, så att du kan stänga av kravet om din identitetsleverantör slutar fungera.

Att slå på **Kräv SSO för inloggning** kräver en SSO-leverantör som loggar in personer, så att ingen stängs ute av det:

- För hela instansen behöver varje projekt som inte självt kräver SSO en: en av projektets egna SAML- eller OIDC-leverantörer som är påslagen, eller en global leverantör som är påslagen och loggar in personer i det. Så länge ett projekt inte har någon avvisas det att slå på reglaget, och meddelandet nämner projekten (eller, när de är många, de första och hur många). Slå först på en global leverantör, eller en leverantör i de projekten. Ett projekt som kräver en specifik leverantör behöver just den: så länge den är avstängd, borttagen eller inte loggar in personer i projektet nämner meddelandet projektet för sig — slå först på den leverantören, eller kräv en annan där.
- För ett projekt ställs samma krav på det projektet, och på den leverantör det kräver när det kräver en.
- En sparning som skickar **Kräv SSO för inloggning** som påslaget medan det redan är påslaget — tillsammans med andra inställningar eller från API:et — kontrolleras på samma sätt, för instansen eller för ett projekt, och detsamma gäller en sparning som anger den leverantör ett projekt redan kräver.
- För ett nytt projekt, som ännu inte har någon egen leverantör: så länge instansen kräver SSO kräver det en global leverantör som är påslagen och loggar in personer i alla projekt att skapa ett projekt, annars skulle ingen, inte ens den som skapar det, kunna öppna det. Utan en sådan avvisas skapandet av ett projekt, och meddelandet ber en serveradministratör att slå på en. Master admins kan fortfarande skapa projekt. Ett projekt som skapas med **Kräv SSO för inloggning** redan påslaget behöver detsamma, oavsett vem som skapar det.

Att stänga av det avvisas aldrig.

## Stänga av eller ta bort en leverantör

Att stänga av en global leverantör, ta bort den eller begränsa den till de projekt som är anslutna till den avslutar de inloggningar den har gett där den inte längre loggar in personer. Där SSO krävs måste personer som loggade in med den logga in med SSO igen vid nästa förfrågan, sidorna de har öppna slutar genast att få liveuppdateringar, och en MCP-klient som någon anslöt efter att ha loggat in med den slutar fungera i projektet.

Att slå på leverantören igen ger inte tillbaka de inloggningarna: personerna loggar in med den igen. En leverantör som redan var avstängd när du uppgraderade räknas som avstängd vid uppgraderingen.

Ett nytt certifikat eller en ny klienthemlighet, andra URL:er eller ett nytt namn håller alla inloggade.

### Varje projekt som kräver SSO behåller en väg in

Ett projekt som kräver SSO, självt eller för att hela instansen gör det, behåller alltid en leverantör som personer kan logga in i det med. Därför avvisas dessa ändringar så länge de skulle lämna ett sådant projekt helt utan leverantör, eller ta ifrån det den leverantör det kräver:

- att stänga av en global leverantör, ta bort den eller begränsa den till de projekt som är anslutna till den;
- för en leverantör som är begränsad till de projekt som är anslutna till den: att ansluta dess första projekt (fram till dess loggar den in personer i alla projekt), stänga av en anslutning, flytta den till ett annat projekt eller en annan leverantör, eller ta bort den.

Meddelandet nämner projekten, eller de första och hur många de är. Slå först på en annan leverantör för dem, en av deras egna eller en global, eller stäng av **Kräv SSO för inloggning** där. Ett projekt som kräver just den här leverantören nämns för sig: kräv först en annan leverantör där, eller stäng av **Kräv SSO för inloggning**.

Ändringar som låter en leverantör logga in fler personer — att slå på den eller en anslutning, att häva begränsningen — avvisas aldrig. De når alla appservrar direkt, precis som när **Kräv SSO för inloggning** stängs av: personer kan logga in med leverantören genast. Bara när en annan ändring av samma leverantör sparas i exakt samma ögonblick kan en appserver behöva upp till en minut för att följa efter.

Två ändringar av vem som kan logga in kontrolleras efter varandra. Sparas en annan i samma ögonblick och tar den längre tid än vanligt — att slå på **Kräv SSO för inloggning** för hela instansen läser alla projekt — avvisas en ändring med "Another change to who can sign in with SSO is being saved. Try again in a moment.": spara den igen. Ett projekt som skapas i det ögonblicket väntar också på ändringen, och väntar det för länge avvisas det med "The server's SSO settings are being changed. Create the project again in a moment."

## Felsökning

:::details "You must be invited to a project on this OneUptime instance before you can sign in with SSO"
Personen har ännu inget OneUptime-konto, och leverantören skapar inget: antingen är inget projekt med team anslutet till den, eller så står **Personer utan konto** på **Måste bjudas in först**. Bjud in personen till ett projekt, eller anslut ett projekt till leverantören, med de team personen går med i. Serverns logg visar vilket av de två skälen det är, utan att nämna personen.
:::

:::details "This SSO provider does not grant access to any project you are a member of"
**Var den här inloggningen räknas som SSO** står på **Bara anslutna projekt**, och personen är inte medlem i något projekt som är anslutet till leverantören. Anslut ett av personens projekt, eller lägg till personen i ett anslutet projekt.
:::

:::details "You are not a member of any project on this OneUptime instance"
Personen har ett konto men tillhör inget projekt, och leverantören har inget att lägga till hen i. Bjud in personen till ett projekt, eller anslut ett projekt med standardteam till leverantören.
:::

:::details "Issuer URL does not match"
För en SAML-leverantör är utfärdaren i svaret från din identitetsleverantör inte den **Utfärdare** som är sparad på leverantören. Kopiera den igen från din identitetsleverantör; de två måste matcha exakt.
:::

:::details "SAML Audience does not match"
För en SAML-leverantör är svarets audience inte leverantörens **Issuer (Entity ID)**: din identitetsleverantör skapade svaret för ett annat program. Ställ in programmets entity ID i din identitetsleverantör till **Issuer (Entity ID)** på leverantörens sida. "SAML Recipient does not match" och "SAML Destination does not match" betyder detsamma för programmets reply URL: ställ in den till **ACS URL (Assertion Consumer Service / Reply URL)**.
:::

:::details "SAML response was already used"
Varje svar från din identitetsleverantör loggar in en enda gång, och bara inom några minuter efter att det utfärdades: därefter avvisas det med "SAML response has expired". Logga in igen. Om svaren fortsätter att gå ut, kontrollera klockorna på den här servern och hos din identitetsleverantör.
:::

:::details "Your identity provider did not confirm your email address."
OpenID Connect-leverantören skickade `email_verified` som `false`, eller som något som varken är true eller false, så OneUptime loggade inte in någon, inte heller en master admin. Låt verifiera adressen hos din identitetsleverantör, eller markera den som verifierad där, och logga in igen. Se [E-postadresser som din identitetsleverantör inte har verifierat](#e-postadresser-som-din-identitetsleverantör-inte-har-verifierat).
:::

:::details "This server requires single sign-on (SSO). Sign in with SSO instead."
Hela instansen kräver SSO, och det här var en inloggning med lösenord, passnyckel, en länk via e-post, Google eller Microsoft, eller en registrering. Logga in med en av SSO-knapparna på inloggningssidan i stället. En master admin loggar in med sitt lösenord på `/accounts/admin-login`; för att låta alla logga in med lösenord igen stänger personen av **Kräv SSO för inloggning** på **Enkel inloggning**.
:::

## Nästa steg

:::cards
- [SSO](/docs/identity/sso): Konfigurera ett projekts egen SAML- eller OIDC-leverantör.
- [SCIM](/docs/identity/scim): Låt din identitetsleverantör lägga till och ta bort personer automatiskt.
- [Användare, team och behörigheter](/docs/permissions/index): Vad teamen som nya personer går med i låter dem göra.
- [Hjälp och support](/docs/self-hosted/help-and-support): Berätta för personer som behöver en inbjudan vem de ska fråga.
:::
