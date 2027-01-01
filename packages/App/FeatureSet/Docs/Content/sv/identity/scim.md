# SCIM

SCIM (System for Cross-domain Identity Management) etablerar och avetablerar personer automatiskt. Din identitetsleverantör (IdP) — Microsoft Entra ID, Okta eller vilket annat SCIM 2.0-system som helst — lägger till personer i dina OneUptime-projekt och privata statussidor när du tilldelar dem, och tar bort dem när du tar bort tilldelningen.

> [!NOTE]
> **Utgåva:** SCIM ingår i OneUptime Enterprise Edition. På OneUptime Cloud är det tillgängligt från planen **Scale** och uppåt. Självhostade installationer behöver Enterprise Edition-avbildningen och en licens. Se [Enterprise Edition](/docs/self-hosted/enterprise). Utan en giltig licens (efter provperioden på 14 dagar, eller 30 dagar efter att en licens har gått ut) avvisas SCIM-förfrågningar tills en licens aktiveras.

:::cards
- [Konfigurera projekt-SCIM](#konfigurera-projekt-scim): Skapa en anslutning och ge din IdP dess URL och token.
- [Konfigurera SCIM för statussidor](#konfigurera-scim-för-statussidor): Etablera de privata användarna av en statussida.
- [Anslut din identitetsleverantör](#konfigurera-din-identitetsleverantör): Steg för steg för Microsoft Entra ID och Okta.
- [Vanliga frågor](#vanliga-frågor): Befintliga användare, avetablering, ändrade e-postadresser.
:::

## Så fungerar det

Din identitetsleverantör anropar OneUptimes SCIM-slutpunkt varje gång du tilldelar, ändrar eller tar bort tilldelningen av någon, autentiserad med anslutningens bearer-token eller med en åtkomsttoken som den hämtar med anslutningens [klientautentiseringsuppgifter för OAuth 2.0](#klientautentiseringsuppgifter-för-oauth-20). Vad förfrågan ändrar beror på var anslutningen finns:

```mermaid title="Vad SCIM ändrar i OneUptime"
flowchart TB
    IdP["Din identitetsleverantör"] -->|"SCIM-förfrågningar,<br/>bearer-token"| P["Projektets<br/>SCIM-anslutning"]
    IdP -->|"SCIM-förfrågningar,<br/>bearer-token"| S["Statussidans<br/>SCIM-anslutning"]
    P --> Q{"Push-grupper påslagna?"}
    Q -->|"Nej"| T["Användare går<br/>med i och lämnar<br/>standardteamen"]
    Q -->|"Ja"| G["Grupper blir team,<br/>medlemskapet<br/>följer dem"]
    S --> U["Privata användare<br/>läggs till<br/>och tas bort"]
```

SCIM-integrationen ger följande fördelar:

- **Automatisk etablering av användare**: användare skapas i OneUptime när de tilldelas i din IdP.
- **Automatisk avetablering av användare**: användare tas bort från OneUptime när deras tilldelning tas bort i din IdP.
- **Synkronisering av användarattribut**: användarinformationen hålls likadan i din IdP och i OneUptime.
- **Central åtkomsthantering**: åtkomsten till OneUptime hanteras från ditt befintliga system för identitetshantering.

SCIM och [SSO](/docs/identity/sso) är oberoende: SCIM avgör vem som är med i ett projekt, SSO hur de loggar in. De flesta organisationer använder båda.

## SCIM för projekt

Med projekt-SCIM hanterar identitetsleverantörer teammedlemmarna i OneUptime-projekt.

### Konfigurera projekt-SCIM

Endast en Projektägare kan lägga till eller ändra ett projekts SCIM-anslutning, eller återställa dess bearer-token: via SCIM kan din identitetsleverantör lägga till personer i vilket team som helst i projektet. Ingen kan läsa en bearer-token igen, inte ens en Projektägare: OneUptime sparar bara en hash av den.
:::steps
1. **Gå till projektinställningarna**

   - Öppna ditt OneUptime-projekt
   - Gå till **Projektinställningar** > **Säkerhet** > **SCIM**

2. **Konfigurera SCIM-inställningarna**

   - Ange ett **Namn**. **Standardteam** börjar med projektets medlemsteam: nya användare läggs till i dessa team
   - Under **Fler fält** är **Etablera användare automatiskt** (lägg till användare när de tilldelas i din IdP) och **Avetablera användare automatiskt** (ta bort användare när deras tilldelning tas bort i din IdP) påslagna, och **Aktivera push-grupper** är avstängt. Ändra dem där om du behöver
   - Spara. OneUptime visar anslutningens **Bearer-token** en gång: kopiera den innan du klickar på **Klar**, eftersom OneUptime bara sparar en hash av den och ingen sida visar den igen. Sedan öppnas dialogen med **SCIM-bas-URL** för din IdP-konfiguration

3. **Konfigurera din identitetsleverantör**

   - Använd **SCIM-bas-URL** från dialogen. På OneUptime Cloud är den `https://oneuptime.com/identity/scim/v2/<scim-id>`; en självhostad installation visar sin egen värd
   - Konfigurera autentisering med bearer-token med den **Bearer-token** du kopierade. Om din identitetsleverantör i stället frågar efter klientautentiseringsuppgifter för OAuth 2.0 använder du [klientautentiseringsuppgifterna för OAuth 2.0](#klientautentiseringsuppgifter-för-oauth-20) från dialogen med **SCIM-bas-URL**
   - Mappa användarattributen (e-post krävs). [Konfigurera din identitetsleverantör](#konfigurera-din-identitetsleverantör) har detaljerna för Microsoft Entra ID och Okta
:::

För att se URL:erna igen väljer du **Visa SCIM-URL:er** på anslutningens rad. Bearer-token visas inte igen: om du inte längre har den, eller om den har läckt, skapar **Återställ Bearer-token** en ny, som visas en gång på samma sätt, och den gamla slutar fungera direkt. Uppdatera din identitetsleverantör med den nya.

### Så etableras en projektanvändare

```mermaid title="En användares liv med projekt-SCIM"
sequenceDiagram
    participant IdP as Identitetsleverantör
    participant O as OneUptime
    IdP->>O: Skapa användaren,<br/>när du tilldelar hen
    Note over O: Läggs till i standardteamen.<br/>På OneUptime Cloud<br/>bjuds alla som ännu inte<br/>är med i projektet in i stället
    IdP->>O: Uppdatera användaren,<br/>när profilen ändras
    IdP->>O: Ta bort eller inaktivera,<br/>när du tar bort tilldelningen
    Note over O: Borttagen från standardteamen
```

En person som ännu inte är med i ditt projekt går med när hen accepterar inbjudan på OneUptime Cloud, oavsett om SCIM skapade hens OneUptime-konto eller hen redan hade ett (se [vanliga frågor](#vanliga-frågor)). Åtkomst som ges via andra team än anslutningens standardteam påverkas inte.

### Klientautentiseringsuppgifter för OAuth 2.0

Vissa identitetsleverantörer sparar inte någon bearer-token utan frågar i stället efter klientautentiseringsuppgifter för OAuth 2.0. Varje anslutning, för ett projekt eller för en statussida, har dem i samma dialog som sin **SCIM-bas-URL**, under **OAuth 2.0-klientuppgifter**:

- **Tokenslutpunkt**: där din identitetsleverantör hämtar sina åtkomsttoken. Den är densamma för alla anslutningar: `https://oneuptime.com/identity/scim/oauth/token` på OneUptime Cloud.
- **Klient-ID**: anslutningens ID.
- **Klienthemlighet**: klicka på **Skapa klienthemlighet** och kopiera hemligheten direkt. OneUptime sparar bara en hash av den och kan inte visa den igen. Den gäller i ett år.

Din identitetsleverantör skickar klient-ID:t och hemligheten till tokenslutpunkten och får en åtkomsttoken som gäller i en timme. Anslutningens bearer-token fortsätter att fungera vid sidan av.

Klicka på **Skapa ny klienthemlighet** för att ersätta en hemlighet. Den föregående hemligheten fortsätter att fungera tills den går ut eller du klickar på **Ta bort föregående hemlighet**, så att din identitetsleverantör kan få den nya utan avbrott i etableringen: ta bort den gamla när leverantören använder den nya. En hemlighet som går ut eller tas bort avslutar genast de åtkomsttoken som har utfärdats med den. De som får ändra en anslutnings bearer-token får skapa och ta bort dess hemligheter: en Projektägare, eller för en statussida, den som får redigera statussidans enkla inloggning.

## SCIM för statussidor

Med SCIM för statussidor etablerar och avetablerar identitetsleverantörer statussidors privata användare, som har åtkomst till privata statussidor.

### Konfigurera SCIM för statussidor

:::steps
1. **Gå till statussidans inställningar**

   - Öppna **Statussidor** och välj din statussida
   - Gå till **Avancerad** > **Åtkomst och säkerhet** och öppna fliken **SCIM**

2. **Konfigurera SCIM-inställningarna**

   - Ange ett **Namn**. Under **Fler fält** är **Etablera användare automatiskt** (lägg till privata användare när de tilldelas i din IdP) och **Avetablera användare automatiskt** (ta bort privata användare när deras tilldelning tas bort i din IdP) påslagna. Ändra dem där om du behöver
   - Spara. OneUptime visar anslutningens **Bearer-token** en gång: kopiera den innan du klickar på **Klar**, eftersom OneUptime bara sparar en hash av den och ingen sida visar den igen. Sedan öppnas dialogen med **SCIM-bas-URL** för din IdP-konfiguration

3. **Konfigurera din identitetsleverantör**

   - Använd **SCIM-bas-URL** från dialogen. På OneUptime Cloud är den `https://oneuptime.com/identity/status-page-scim/v2/<scim-id>`
   - Konfigurera autentisering med bearer-token med den **Bearer-token** du kopierade, eller använd [klientautentiseringsuppgifterna för OAuth 2.0](#klientautentiseringsuppgifter-för-oauth-20) från dialogen med **SCIM-bas-URL**
   - Mappa användarattributen (e-post krävs)
:::

För att se URL:erna igen väljer du **Visa SCIM-slutpunkts-URL:er** på anslutningens rad. Om du inte längre har bearer-token skapar **Återställ Bearer-token** en ny, som visas en gång.

SCIM för statussidor stöder endast användare. Grupper och etablering av grupper stöds inte.

### Så etableras en privat användare

```mermaid title="En privat användares liv med SCIM för statussidor"
sequenceDiagram
    participant IdP as Identitetsleverantör
    participant O as OneUptime
    IdP->>O: Skapa användaren, när du tilldelar hen
    Note over O: Den privata användaren har åtkomst<br/>till den privata statussidan
    IdP->>O: Ta bort, eller sätt active till false
    Note over O: Privat användare och<br/>sessioner borttagna
```

> [!WARNING]
> Avetablering tar permanent bort statussidans privata användare och alla hens sessioner för statussidan. Tilldelas användaren igen senare etableras hen som en ny privat användare. När **Avetablera användare automatiskt** är avstängt ignoreras uppdateringar som sätter `active` till `false`, och DELETE-förfrågningar avvisas.

## Konfigurera din identitetsleverantör

Varje leverantör nedan börjar med att skapa en SCIM-anslutning för projektet i OneUptime och ansluter sedan din identitetsleverantör till den.

### Microsoft Entra ID (tidigare Azure AD)

Microsoft Entra ID ger identitetshantering i företagsklass med SCIM-etablering. Du behöver:

- En klientorganisation i Microsoft Entra ID med en Premium P1- eller P2-licens (krävs för automatisk etablering).
- Ett OneUptime-projekt på planen **Scale** eller högre på OneUptime Cloud.
- Administratörsåtkomst till både Microsoft Entra ID och OneUptime.

OneUptime-appen i Microsoft Entra-programgalleriet är till för enkel inloggning. För etablering skapar du ett eget program enligt nedan, även om du har lagt till OneUptime från galleriet för SSO.

:::steps
#### Skapa SCIM-anslutningen för Entra ID

1. Logga in i din OneUptime-instrumentpanel
2. Gå till **Projektinställningar** > **Säkerhet** > **SCIM**
3. Klicka på **Skapa SCIM**
4. Ange ett beskrivande namn (t.ex. "Microsoft Entra ID Provisioning")
5. Kontrollera inställningarna:
   - **Standardteam**: börjar med projektets medlemsteam; nya användare läggs till i dessa team
   - **Etablera användare automatiskt** och **Avetablera användare automatiskt**: påslagna, under **Fler fält**
   - **Aktivera push-grupper**: under **Fler fält**; slå på det om du vill hantera teammedlemskap via grupper i Entra ID
6. Spara konfigurationen
7. Kopiera den **Bearer-token** som OneUptime visar en gång, och sedan **SCIM-bas-URL** från dialogen som öppnas efter den — du behöver dem i Entra ID

#### Skapa ett företagsprogram i Entra ID

1. Logga in i [Microsoft Entra admin center](https://entra.microsoft.com)
2. Gå till **Identity** > **Applications** > **Enterprise applications**
3. Klicka på **+ New application** och sedan på **+ Create your own application**
4. Ange ett namn (t.ex. "OneUptime")
5. Välj **Integrate any other application you don't find in the gallery (Non-gallery)** och klicka på **Create**

#### Anslut Entra ID till OneUptime

1. Gå till **Provisioning** i ditt OneUptime-företagsprogram och klicka på **Get started**
2. Ställ in **Provisioning Mode** på **Automatic**
3. Under **Admin Credentials** ställer du in **Tenant URL** på **SCIM-bas-URL** från OneUptime (t.ex. `https://oneuptime.com/identity/scim/v2/<scim-id>`) och **Secret Token** på **Bearer-token**
4. Klicka på **Test Connection** för att kontrollera konfigurationen och sedan på **Save**

#### Mappa användarattribut i Entra ID

1. Klicka på **Mappings** i avsnittet Provisioning och sedan på **Provision Azure Active Directory Users**
2. Konfigurera följande attributmappningar, ta bort dem du inte behöver och klicka på **Save**:

| Azure AD-attribut                                             | OneUptime SCIM-attribut        | Obligatoriskt |
| ------------------------------------------------------------- | ------------------------------ | ------------- |
| `userPrincipalName`                                           | `userName`                     | Ja            |
| `mail`                                                        | `emails[type eq "work"].value` | Rekommenderas |
| `displayName`                                                 | `displayName`                  | Rekommenderas |
| `givenName`                                                   | `name.givenName`               | Valfritt      |
| `surname`                                                     | `name.familyName`              | Valfritt      |
| `Switch([IsSoftDeleted], , "False", "True", "True", "False")` | `active`                       | Rekommenderas |

#### Mappa grupper i Entra ID (valfritt)

Om du slog på **Aktivera push-grupper** i OneUptime:

1. Gå tillbaka till **Mappings** och klicka på **Provision Azure Active Directory Groups**
2. Ställ in **Enabled** på **Yes**
3. Konfigurera följande attributmappningar och klicka på **Save**:

| Azure AD-attribut | OneUptime SCIM-attribut |
| ----------------- | ----------------------- |
| `displayName`     | `displayName`           |
| `members`         | `members`               |

#### Tilldela användare och grupper i Entra ID

1. Gå till **Users and groups** i ditt OneUptime-företagsprogram
2. Klicka på **+ Add user/group**, välj de användare och grupper som ska etableras i OneUptime och klicka på **Assign**

#### Starta etableringen i Entra ID

1. Gå till **Provisioning** > **Overview** och klicka på **Start provisioning**
2. Den första etableringscykeln startar; den första synkroniseringen kan ta upp till 40 minuter
3. Leta efter fel i **Provisioning logs**. De personer du tilldelade visas i projektets team i OneUptime
:::

### Okta

Okta ger flexibel identitetshantering med stöd för SCIM. Du behöver:

- En Okta-klientorganisation med etablering (funktionen Lifecycle Management).
- Ett OneUptime-projekt på planen **Scale** eller högre på OneUptime Cloud.
- Administratörsåtkomst till både Okta och OneUptime.

På OneUptime Cloud lägger du till OneUptime från Okta Integration Network om det finns där (se [SSO](/docs/identity/sso)): programmet har redan OneUptimes SCIM-inställningar och attributmappningar, och frågar efter anslutningens ID och bearer-token.

:::steps
#### Skapa SCIM-anslutningen för Okta

1. Logga in i din OneUptime-instrumentpanel
2. Gå till **Projektinställningar** > **Säkerhet** > **SCIM**
3. Klicka på **Skapa SCIM**
4. Ange ett beskrivande namn (t.ex. "Okta Provisioning")
5. Kontrollera inställningarna:
   - **Standardteam**: börjar med projektets medlemsteam; nya användare läggs till i dessa team
   - **Etablera användare automatiskt** och **Avetablera användare automatiskt**: påslagna, under **Fler fält**
   - **Aktivera push-grupper**: under **Fler fält**; slå på det om du vill hantera teammedlemskap via grupper i Okta
6. Spara konfigurationen
7. Kopiera den **Bearer-token** som OneUptime visar en gång, och sedan **SCIM-bas-URL** från dialogen som öppnas efter den — du behöver dem i Okta

#### Skapa eller öppna Okta-programmet

Gå till **Applications** > **Applications** i Okta Admin Console:

- Använder du redan Okta för SSO i OneUptime öppnar du det programmet.
- Annars lägger du till OneUptime från Okta Integration Network om det finns där (**Browse App Catalog**, sök efter OneUptime, **Add Integration**), eller klickar på **Create App Integration**, väljer **SAML 2.0**, ger programmet namnet "OneUptime" och slutför SAML-konfigurationen (se [SSO](/docs/identity/sso)).

#### Slå på SCIM-etablering i Okta

1. Gå till fliken **General** i ditt OneUptime-program
2. Klicka på **Edit** i avsnittet **App Settings**. För programmet från Okta Integration Network ställer du in **OneUptime SCIM Connection ID** på den sista delen av **SCIM-bas-URL**, `<scim-id>`. För ditt eget program väljer du **SCIM** under **Provisioning**. Klicka på **Save**
3. Programmet har nu en flik **Provisioning**

#### Anslut Okta till OneUptime

1. Klicka på **Integration** på fliken **Provisioning**, sedan på **Configure API Integration**, och markera **Enable API integration**
2. För programmet från Okta Integration Network anger du **Bearer-token** från OneUptime som **API Token**. För ditt eget program konfigurerar du följande:
   - **SCIM connector base URL**: **SCIM-bas-URL** från OneUptime (t.ex. `https://oneuptime.com/identity/scim/v2/<scim-id>`)
   - **Unique identifier field for users**: `userName`
   - **Supported provisioning actions**: Import New Users and Profile Updates, Push New Users, Push Profile Updates och, om du använder gruppbaserad etablering, Push Groups
   - **Authentication Mode**: **HTTP Header**
   - **Authorization**: **Bearer-token** från OneUptime. OneUptime förväntar sig headern `Authorization: Bearer <token>`; visar Okta redan ordet Bearer framför fältet anger du bara token
3. Klicka på **Test API Credentials** för att kontrollera anslutningen och sedan på **Save**

#### Välj vad Okta etablerar

1. Klicka på **To App** på fliken **Provisioning** och sedan på **Edit**
2. Slå på **Create Users**, **Update User Attributes** och **Deactivate Users** och klicka på **Save**

#### Mappa användarattribut i Okta

Rulla ned till **Attribute Mappings** och kontrollera dessa mappningar. Ta bort dem du inte behöver:

| Okta-attribut      | OneUptime SCIM-attribut         | Riktning        |
| ------------------ | ------------------------------- | --------------- |
| `userName`         | `userName`                      | Okta till app   |
| `user.email`       | `emails[primary eq true].value` | Okta till app   |
| `user.firstName`   | `name.givenName`                | Okta till app   |
| `user.lastName`    | `name.familyName`               | Okta till app   |
| `user.displayName` | `displayName`                   | Okta till app   |

#### Pusha grupper från Okta (valfritt)

Om du slog på **Aktivera push-grupper** i OneUptime:

1. Gå till fliken **Push Groups** och klicka på **+ Push Groups**
2. Välj **Find groups by name** eller **Find groups by rule**
3. Sök efter och välj de grupper som ska pushas och klicka på **Save**

#### Tilldela personer i Okta

1. Gå till fliken **Assignments**
2. Klicka på **Assign** > **Assign to People** eller **Assign to Groups**, välj vilka som ska etableras, klicka på **Assign** för var och en och sedan på **Done**

#### Kontrollera etableringen i Okta

1. Gå till **Reports** > **System Log** i Okta Admin Console och filtrera på ditt OneUptime-program
2. Kontrollera att etableringshändelserna lyckades och att personerna visas i projektets team i OneUptime
:::

### Andra identitetsleverantörer

OneUptimes SCIM-implementering följer SCIM v2.0-specifikationen och fungerar med alla kompatibla identitetsleverantörer:

| Inställning | Värde |
| --- | --- |
| SCIM Base URL | **SCIM-bas-URL** från OneUptime: `https://oneuptime.com/identity/scim/v2/<scim-id>` för ett projekt, eller `https://oneuptime.com/identity/status-page-scim/v2/<scim-id>` för en statussida |
| Autentisering | HTTP-bearer-token, eller [klientautentiseringsuppgifter för OAuth 2.0](#klientautentiseringsuppgifter-för-oauth-20) |
| Unik användaridentifierare | `userName`, som måste vara en giltig e-postadress |
| Åtgärder | GET, POST, PUT, PATCH och DELETE för Users, i projekt-SCIM och SCIM för statussidor. Groups stöds endast i projekt-SCIM. |

## SCIM API-referens

Sökvägarna är relativa till anslutningens **SCIM-bas-URL**.

| Slutpunkt                | Metoder                 | Beskrivning                                          |
| ------------------------ | ----------------------- | ---------------------------------------------------- |
| `/ServiceProviderConfig` | GET                     | SCIM-serverns funktioner                             |
| `/Schemas`               | GET                     | Tillgängliga resursscheman                           |
| `/ResourceTypes`         | GET                     | Tillgängliga resurstyper                             |
| `/Users`                 | GET, POST               | Lista och skapa användare                            |
| `/Users/{id}`            | GET, PUT, PATCH, DELETE | Hantera enskilda användare                           |
| `/Groups`                | GET, POST               | Lista och skapa grupper/team (endast projekt-SCIM)   |
| `/Groups/{id}`           | GET, PUT, PATCH, DELETE | Hantera enskilda grupper (endast projekt-SCIM)       |
| `/Bulk`                  | POST                    | Flera åtgärder i en förfrågan                        |

Tokenslutpunkten för [klientautentiseringsuppgifter för OAuth 2.0](#klientautentiseringsuppgifter-för-oauth-20) ligger inte under bas-URL:en: den är `https://oneuptime.com/identity/scim/oauth/token` för alla anslutningar på OneUptime Cloud. Den tar emot grant-typen `client_credentials`, med klient-ID:t och hemligheten skickade med HTTP Basic-autentisering eller i formuläret, och svarar med en åtkomsttoken som gäller i en timme (`expires_in` på `3600`).

Vad `/ServiceProviderConfig` rapporterar:

| Funktion | Stöds |
| --- | --- |
| PATCH | Ja |
| Bulk | Ja, upp till 1 000 åtgärder och 1 MB per förfrågan |
| Filter | Ja, upp till 200 resultat |
| Sortering | Nej |
| Ändra lösenord | Nej |
| ETag | Nej |
| Autentisering | HTTP-bearer-token, eller en åtkomsttoken för OAuth 2.0 |

En grupp som din identitetsleverantör skapar blir ett team med samma namn i projektet. Ett team vars namn läses likadant, oavsett stora och små bokstäver och mellanslag, används i stället för ett nytt och tar gruppens stavning, om inte en identitetsleverantör redan har det teamet som en annan av sina grupper: två grupper vars namn bara skiljer sig i stora och små bokstäver eller mellanslag, vilket Microsoft Entra ID tillåter, får var sitt team och slås aldrig ihop till ett. Owners och Admin, som inte kan döpas om, används bara med sina exakta namn. En grupp som byter namn i din identitetsleverantör byter namn på sitt eget team, även till ett namn som ett annat team har.

:::details SCIM-användarschema
```json
{
  "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
  "userName": "user@example.com",
  "name": {
    "givenName": "John",
    "familyName": "Doe",
    "formatted": "John Doe"
  },
  "displayName": "John Doe",
  "emails": [
    {
      "value": "user@example.com",
      "type": "work",
      "primary": true
    }
  ],
  "active": true
}
```
:::

:::details SCIM-gruppschema
```json
{
  "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
  "displayName": "Engineering Team",
  "members": [
    {
      "value": "user-id-here",
      "display": "user@example.com"
    }
  ]
}
```
:::

## Planer och licenser

På OneUptime Cloud kräver SCIM planen **Scale**. En självhostad installation kräver Enterprise Edition och en licens, som anmärkningen högst upp på sidan säger.

### Under planen Scale

På OneUptime Cloud fungerar SCIM-etablering bara fullt ut så länge projektet har **Scale** eller högre. Under den — efter att en Scale-provperiod har slutat eller planen har sänkts — tar projektets SCIM-anslutningar, och statussidornas, bara bort personer, så att alla som slutar fortfarande förlorar sin åtkomst:

- **Fungerar fortfarande:** att inaktivera en användare (`active` satt till `false`, på en anslutning som är inställd på att ta bort de personer den inaktiverar), att ta bort en användare, att ta bort medlemmar ur en grupp (Entra ID:s `Remove` på `members` med medlemmarna som värde, Oktas `remove` på `members[value eq "..."]`, eller att ersätta medlemmarna med några av dem gruppen redan har), att ta bort en grupp, och en `Bulk`-förfrågan som bara består av `DELETE`. Uppslag besvaras också — att lista och filtrera användare och grupper, vilket identitetsleverantörer gör innan de tar bort någon — men under planen skapar ett uppslag aldrig någon.
- **Avvisas:** att skapa en användare eller en grupp, att återaktivera en användare (`active` satt till `true` för någon som anslutningen skulle lägga tillbaka i ett av sina team), att lägga till någon i en grupp som hen inte är med i, och att bara ändra en användares e-postadress eller namn eller en grupps namn. En förfrågan som lägger till någon avvisas i sin helhet, även när den samtidigt tar bort personer, eftersom en SCIM-`PATCH` är allt eller inget. Avvisningen är en `402` med ett fel i SCIM-format, som din identitetsleverantör visar: `SCIM provisioning needs the Scale plan. This project's plan does not include it, so its SCIM connections can only remove people: requests that add or change people or groups are refused. The connections are kept: upgrade the project to Scale in Project Settings > Billing and Invoices > Billing and they work fully again.` Varje avvisning finns också i anslutningens SCIM-loggar.
- **En borttagning som också ändrar en profil** — en inaktivering som skickar en ny e-postadress eller ett nytt namn, eller en gruppuppdatering som tar bort medlemmar och byter namn på gruppen — går igenom och lämnar e-postadressen, namnet eller gruppnamnet som det var. Identitetsleverantörer skickar igen det de ser skiljer sig, så en ändring som avvisats en gång kommer tillbaka med deras senare förfrågningar, och en borttagning väntar aldrig på planen. En inaktivering på en anslutning som inte tar bort de personer den inaktiverar (automatisk avetablering avstängd, eller grupper som pushas i stället) tar inte bort någon, så en ny e-postadress eller ett nytt namn som skickas med den avvisas som en egen ändring.
- **En förfrågan som inte ändrar något besvaras som vanligt** — Oktas `PUT` av en användare som den är, med `active` satt till `true`, för någon som redan finns i alla anslutningens team; att lägga till någon i en grupp som hen redan är med i; en e-postadress som skickas igen med andra stora och små bokstäver; attribut som OneUptime inte lagrar, till exempel en titel eller en avdelning. En statussidas privata användare finns på sidan eller inte alls, så `active` satt till `true` ändrar aldrig en sådan användare.

Ingenting tas bort. Uppgradera till **Scale** så fungerar anslutningarna fullt ut igen som de är, med samma bearer-token och inget att konfigurera om i din identitetsleverantör; en planändring träder i kraft inom en minut. Identitetsleverantörer fortsätter att anropa enligt sitt eget schema: Okta visar avvisningarna bland sina etableringsfel, och Entra ID visar dem i sina etableringsloggar och kan sätta ett jobb som hela tiden misslyckas i karantän, vilket gör synkroniseringarna — även borttagningar — långsammare, till ungefär en om dagen. Starta om etableringen där efter uppgraderingen, så att personerna som lagts till under tiden etableras.

Under **Scale** visar **Projektinställningar** > **Säkerhet** > **SCIM** och en statussidas sida **SCIM** anslutningarna under planens uppgraderingserbjudande (**SCIM-anslutningar som fortfarande är konfigurerade**) och säger att de bara tar bort personer. Ta bort en anslutning för att bli av med den. Att lägga till en anslutning, ändra en eller ersätta dess bearer-token kräver **Scale**. Listan visar inga bearer-token: OneUptime sparar bara en hash av var och en, på alla planer.

## Felsökning

Börja med fliken **Loggar** under **Projektinställningar** > **Säkerhet** > **SCIM** (eller på statussidans sida **SCIM**). Den listar de SCIM-förfrågningar som din identitetsleverantör har skickat, med status, och **Visa detaljer** visar förfrågan och vad OneUptime svarade.

:::details Entra ID: Test Connection misslyckas
Kontrollera att **Tenant URL** är exakt den **SCIM-bas-URL** som OneUptime visar, och att **Secret Token** är den aktuella **Bearer-token**. Efter **Återställ Bearer-token** fungerar den gamla token inte längre.
:::

:::details Okta: testet av API-uppgifterna misslyckas, eller förfrågningar får 401 Unauthorized
Kontrollera **SCIM connector base URL** och token. OneUptime läser headern `Authorization: Bearer <token>`, så se till att ordet Bearer skickas exakt en gång. Har token gått förlorad eller läckt väljer du **Återställ Bearer-token** i OneUptime och uppdaterar Okta.
:::

:::details Användare etableras inte
Kontrollera att användarna är tilldelade programmet i din identitetsleverantör, att etableringen är påslagen där och att attributmappningarna är korrekta. I Entra ID visar **Provisioning logs** varje fel; i Okta gör **System Log** det.
:::

:::details Dubblettanvändare i Okta
Se till att `userName` är unikt och motsvarar användarens e-postadress.
:::

:::details Fel när grupper pushas
Kontrollera att grupperna finns i din identitetsleverantör och har rätt medlemmar, och att **Aktivera push-grupper** är påslaget i OneUptime.
:::

:::details Ändringar från Entra ID dröjer
Entra ID etablerar enligt sitt eget schema: den första synkroniseringen kan ta upp till 40 minuter, och senare synkroniseringar körs ungefär var 40:e minut. Ett jobb som Entra ID har satt i karantän synkroniserar mer sällan; åtgärda felen i **Provisioning logs** och starta om jobbet.
:::

## Vanliga frågor

:::details Vad händer när en användare avetableras?
Avetablering kan begäras med en DELETE-förfrågan eller genom att sätta `active` till `false` i en PUT/PATCH-uppdatering:

- **Projekt-SCIM**: Med **Avetablera användare automatiskt** påslaget tas användaren bort från de standardteam som är konfigurerade i SCIM-inställningarna, medan OneUptime-kontot finns kvar. Åtkomst via andra team påverkas inte. När push-grupper är påslagna hanteras teammedlemskapet via etablering av grupper.
- **SCIM för statussidor**: Med **Avetablera användare automatiskt** påslaget tas statussidans privata användare och alla hens sessioner för statussidan bort permanent. Det tar inte bort ett separat OneUptime-användarkonto i ett projekt.
:::

:::details Kan jag använda SCIM utan SSO?
Ja, SCIM och SSO är oberoende funktioner. Du kan använda SCIM för att etablera användare och låta dem logga in med sina OneUptime-lösenord eller en annan autentiseringsmetod.
:::

:::details Var kan jag se en anslutnings bearer-token igen?
Ingenstans: OneUptime sparar bara en hash av den, så varken instrumentpanelen eller API:t kan visa den igen, varken för en Projektägare eller någon annan. Den visas en gång, när anslutningen läggs till eller när dess token återställs. Om du inte längre har den väljer du **Återställ Bearer-token**: den nya token visas en gång och den gamla slutar fungera direkt, så ge din identitetsleverantör den nya. Via API:t innehåller svaret på skapandet token en gång, en skrivning av `bearerToken` ersätter den, och ingen läsning returnerar den.
:::

:::details Hur hanterar jag användare som redan finns i OneUptime?
När SCIM försöker skapa en användare som redan finns (matchad på e-post) skapar OneUptime ingen dubblettanvändare. Vad som händer sedan beror på var OneUptime körs:

- **Självhostad**: Den befintliga användaren läggs direkt till i de konfigurerade standardteamen (eller, med push-grupper, i gruppens team).
- **OneUptime Cloud**: Ett OneUptime-konto tillhör personen, inte ett enskilt projekt, så SCIM kan inte på eget bevåg göra någon till medlem i ditt projekt. Den befintliga användaren blir i stället **inbjuden** till teamen och får den vanliga inbjudan via e-post, precis som en användare som SCIM skapar. Hen går med när hen accepterar inbjudningarna under **Projektinbjudningar** i OneUptime, eller när hen loggar in med ditt projekts enkla inloggning (SSO) efter att ha bekräftat den från det e-postmeddelande som OneUptime skickar vid hens första SSO-inloggning. Till dess visas hen som väntande, med det namn som din identitetsleverantör skickade, så att ditt projekts användarlista ser likadan ut oavsett om någon redan hade ett OneUptime-konto. Detsamma gäller när en grupp lägger till någon som ännu inte är medlem i ditt projekt.

Användare som är medlemmar i ditt projekt läggs direkt till i båda fallen, och på en självhostad installation gäller det även användare som SCIM själv skapar. Att logga in med ditt projekts SSO gör någon till medlem, så hen läggs också direkt till; den som sedan dess har lämnat ditt projekt bjuds in igen.
:::

:::details Kan SCIM ändra en användares e-postadress eller namn?
E-postadressen för ett OneUptime-konto är det personen loggar in med i alla projekt hen tillhör, och dit länkar för återställning av lösenord skickas. Därför:

- **OneUptime Cloud**: SCIM ändrar aldrig en e-postadress. En förfrågan som skulle ändra en lyckas ändå: anslutningen behåller adressen som din identitetsleverantör skickade och svarar med den, medan kontot behåller adressen som det loggar in med. Anslutningens SCIM-loggar visar att ändringen inte tillämpades. Be användaren att själv ändra adressen från sin egen OneUptime-profil.
- **Självhostad**: SCIM ändrar e-postadressen endast för en användare som har gått med i det här projektet, inte tillhör något annat projekt och inte är OneUptime-administratör. För alla andra behåller anslutningen den nya adressen och kontot sin egen, som på OneUptime Cloud. Detsamma gäller en adress som ett annat OneUptime-konto redan loggar in med.

Namn följer samma regel överallt: SCIM uppdaterar namnet endast för en användare som har gått med i det här projektet, inte tillhör något annat projekt och inte är OneUptime-administratör. För alla andra lämnas namnet som det är, och resten av förfrågan lyckas ändå.
:::

:::details Vad är skillnaden mellan standardteam och push-grupper?
- **Standardteam**: alla användare som etableras via SCIM läggs till i samma fördefinierade team
- **Push-grupper**: teammedlemskapet hanteras av din identitetsleverantör, så att olika användare kan vara med i olika team utifrån sina grupper i IdP:n
:::

:::details Hur ofta synkroniseras det?
Det beror på din identitetsleverantör:

- **Microsoft Entra ID**: den första synkroniseringen kan ta upp till 40 minuter; senare synkroniseringar sker var 40:e minut
- **Okta**: nästan i realtid för de flesta åtgärder, med periodiska fullständiga synkroniseringar
:::

## Nästa steg

:::cards
- [SSO](/docs/identity/sso): Låt personerna som SCIM etablerar logga in med din identitetsleverantör.
- [Användare, team och behörigheter](/docs/permissions/index): Vad standardteamen låter nya användare göra.
- [Global SSO](/docs/identity/global-sso): En identitetsleverantör för alla projekt på en självhostad instans.
:::
