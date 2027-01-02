# SSO

El inicio de sesión único (SSO) permite que las personas de tu proyecto inicien sesión en OneUptime con el proveedor de identidad (IdP) de tu organización, mediante SAML 2.0 u OpenID Connect. Gestionas el acceso, las contraseñas y la autenticación multifactor en un solo lugar, y puedes exigir SSO a todos los miembros del proyecto.

> [!NOTE]
> **Edición:** el SSO, incluido "Require SSO to sign in", forma parte de todas las ediciones de OneUptime: las instalaciones autoalojadas lo tienen en la Community Edition, sin necesidad de licencia. En OneUptime Cloud está disponible a partir del plan **Scale**. Consulta [Edición Enterprise](/docs/self-hosted/enterprise) para ver qué incluye cada edición.

:::cards
- [Configurar un proveedor SAML](#configurar-sso): Crearlo en OneUptime y dar dos URL a tu IdP.
- [Guías de proveedores de identidad](#guías-de-proveedores-de-identidad): Keycloak, Microsoft Entra ID y Okta, paso a paso.
- [OpenID Connect](#openid-connect-oidc): Iniciar sesión mediante una aplicación OIDC.
- [Exigir SSO](#exigir-sso-en-tu-proyecto): Hacer del SSO la única forma de entrar en el proyecto.
:::

## Cómo funciona el inicio de sesión SAML

Un proveedor SAML conecta un proyecto con una aplicación de tu proveedor de identidad. Quien inicia sesión elige el proyecto en la página **Iniciar sesión con SSO** de OneUptime, inicia sesión en tu IdP y vuelve con la sesión iniciada.

```mermaid title="El inicio de sesión SAML, paso a paso"
sequenceDiagram
    actor U as Persona
    participant O as OneUptime
    participant I as Proveedor de identidad
    U->>O: Iniciar sesión con<br/>SSO, elegir el proyecto
    O->>I: Solicitud SAML a la<br/>URL de inicio de sesión
    I->>U: Página de inicio de sesión
    U->>I: Credenciales y MFA
    I->>O: Aserción firmada a<br/>la URL de respuesta
    Note over O: Comprueba la<br/>firma y el emisor,<br/>lee el correo del Name ID
    O->>U: Sesión iniciada<br/>en el proyecto
```

OneUptime solo lee unas pocas cosas de la aserción que envía tu IdP:

| De la aserción | Qué hace OneUptime con ello |
| --- | --- |
| Firma | La comprueba con el **Certificado público** del proveedor. La respuesta debe estar firmada y no debe estar cifrada. |
| Issuer | Debe coincidir exactamente con el **Emisor** del proveedor. |
| Audience | Debe ser el **Identificador (Entity ID)** del proveedor. Se rechaza una respuesta que tu IdP creó para otra aplicación. |
| Recipient y Destination | Deben ser la **URL de respuesta** del proveedor, la dirección a la que se envió la respuesta. |
| `NotBefore` y `NotOnOrAfter` | La respuesta solo se acepta mientras estos lo permiten, y como mucho 10 minutos después de emitirse, con 3 minutos de margen para relojes que no coinciden. |
| Name ID | La dirección de correo de la persona. Debe ser una dirección de correo válida. |
| Atributos de nombre | El nombre de la persona, que se usa cuando OneUptime crea su cuenta: un nombre para mostrar (`displayName`, o `http://schemas.microsoft.com/identity/claims/displayname`), o un nombre y un apellido (`firstName` y `lastName`, o las notificaciones `givenname` y `surname` que Microsoft Entra ID envía de forma predeterminada). Opcional. |
| `http://schemas.microsoft.com/identity/claims/objectidentifier` | El ID de objeto de la persona, que Microsoft Entra ID envía de forma predeterminada. El primer inicio de sesión mediante el proveedor vincula la cuenta a ese ID, y se rechaza un inicio de sesión posterior que indique la dirección de correo de la cuenta con otro ID de objeto. Opcional. |

Cada respuesta inicia sesión una sola vez. Si se vuelve a enviar, por ejemplo al volver atrás en el navegador después de iniciar sesión, se rechaza: vuelve a iniciar sesión.

Quienes inician sesión por primera vez se unen a los **Equipos** del proveedor, que deciden lo que pueden hacer: consulta [Roles y equipos de los usuarios de SSO](#roles-y-equipos-de-los-usuarios-de-sso).

> [!NOTE]
> En OneUptime Cloud, la primera vez que alguien inicia sesión en el proyecto con uno de sus proveedores SAML u OIDC, OneUptime le envía un enlace por correo en lugar de iniciar su sesión. La persona lo abre, confirma que este proveedor puede iniciar su sesión, con su segundo paso si usa la autenticación de dos factores, y continúa. El enlace funciona una sola vez, durante 24 horas. Esto ocurre una vez por cada proveedor, y de nuevo cuando cambian el emisor, las URL, el certificado, el ID de cliente o la notificación del correo del proveedor, cuando la persona restablece su contraseña por correo o activa la autenticación de dos factores, y si deja el proyecto y vuelve. Alguien a quien invitas y cuyo inicio de sesión gestiona el SSO no recibe ese correo, tenga o no ya una cuenta de OneUptime, salvo que use la autenticación de dos factores: si elige uno de los proveedores del proyecto en la página que abre su invitación, inicia sesión de inmediato, porque el enlace de su invitación ya demostró que el buzón es suyo. Las instalaciones autoalojadas inician la sesión de inmediato. En OneUptime Cloud, todo inicio de sesión que no se completa directamente recibe esta misma respuesta, tenga o no cuenta la dirección: quien aún no tiene cuenta también recibe el correo, y su cuenta se crea cuando confirma, mientras que una cuenta bloqueada o un administrador de OneUptime no recibe ningún correo. Una instalación autoalojada rechaza en cambio esos dos casos con un único mensaje. La única excepción en OneUptime Cloud es quien usa la autenticación de dos factores y confirmó un proveedor antes de que OneUptime pidiera el segundo paso: se le pide un código al momento, una sola vez, y no recibe ningún correo.

En una instalación autoalojada que no puede enviar correo, nadie ha confirmado la dirección de una cuenta creada con contraseña, así que podría haberla configurado otra persona. Iniciar sesión con el SSO del proyecto no aclara de quién es la cuenta, así que no elimina nada. Lo aclara el primer inicio de sesión con el [SSO global](/docs/identity/global-sso) del propio servidor, Google o Microsoft: OneUptime elimina entonces la contraseña, las llaves de acceso, la autenticación de dos factores y los clientes MCP conectados de la cuenta, y cierra su sesión en todos los demás lugares. Esto no ocurre mientras todo el servidor exija SSO. Una cuenta que creó el SSO del proyecto se trata igual en cualquier instalación autoalojada, y allí también lo aclara un enlace de inicio de sesión o de restablecimiento de contraseña recibido por correo.

En OneUptime Cloud, quien se une al proyecto mediante SSO ocupa un puesto, igual que alguien a quien invitas. Si tu plan incluye un número fijo de puestos y todos están ocupados, las personas nuevas no pueden unirse mediante SSO hasta que quede un puesto libre.

## Configurar SSO

Necesitas permiso para añadir proveedores de SSO — **Propietario del proyecto**, **Administrador del proyecto** o **Create Project SSO** — y, en OneUptime Cloud, el plan **Scale**. Para la parte de tu proveedor de identidad, consulta las [guías de proveedores de identidad](#guías-de-proveedores-de-identidad).

:::steps
1. **Ir a los ajustes del proyecto**

   - Abre tu proyecto de OneUptime
   - Ve a **Ajustes del proyecto** > **Seguridad** > **SSO**

2. **Crear la configuración de SSO**

   - Haz clic en **Añadir proveedor SAML**
   - Introduce un **Nombre** para la configuración de SSO (por ejemplo, "Keycloak SAML" u "Okta SAML")
   - Introduce la **URL de inicio de sesión** de tu proveedor de identidad
   - Introduce el **Emisor** (Entity ID) de tu proveedor de identidad
   - Pega el **Certificado público** de tu proveedor de identidad
   - En el paso **Inicio de sesión**, **Equipos** empieza con el equipo de miembros de tu proyecto: quienes inician sesión por primera vez se unen a estos equipos. Solo se aceptan equipos a los que tú podrías invitar a alguien: un equipo que da más acceso del que tienes se indica en **Equipos**
   - Todo lo demás ya está completado en **Más campos**: el **Método de firma** (`RSA-SHA256`), el **Método de resumen** (`SHA256`) y una descripción ("Sign in with" y el nombre). Los dos métodos son solo una nota para ti: cada respuesta dice cómo está firmada y OneUptime la comprueba con el certificado

3. **Obtener los metadatos de SSO de OneUptime**
   - Al guardar se abre el cuadro de diálogo **Configuración de SSO**. Puedes volver a abrirlo con el botón **Ver configuración SSO**
   - Copia el **Identificador (Entity ID)**, como `https://oneuptime.com/<project-id>/<provider-id>`; lo necesitas en la configuración de tu IdP
   - Copia la **URL de respuesta (URL del Assertion Consumer Service)**, como `https://oneuptime.com/identity/idp-login/<project-id>/<provider-id>`; la necesitas en la configuración de tu IdP
   - Un proveedor nuevo empieza desactivado. Cuando tu IdP tenga estos dos valores, edita el proveedor y activa **Habilitado**

4. **Probar el proveedor**
   - Abre el enlace de la tarjeta **Enlace de inicio de sesión con SSO** y elige el proveedor en la página que se abre. Se te redirige a la página de inicio de sesión de tu proveedor de identidad y vuelves a OneUptime con la sesión iniciada
   - Cuando funcione, puedes [exigir SSO](#exigir-sso-en-tu-proyecto) en el proyecto
:::

## Guías de proveedores de identidad

Elige tu proveedor de identidad. Cada guía obtiene los valores del IdP, crea el proveedor en OneUptime y luego da al IdP el **Identificador (Entity ID)** y la **URL de respuesta** de OneUptime.

:::tabs
@tab Keycloak
Keycloak es una solución de código abierto muy extendida para la gestión de identidades y accesos. Necesitas una instancia de Keycloak en funcionamiento con un realm, y acceso de administrador a Keycloak y a OneUptime.

:::steps
1. **Reunir los valores de tu realm**

   - **URL de inicio de sesión**: `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml`
   - **Emisor**: `https://<your-keycloak-domain>/auth/realms/<your-realm>`
   - **Certificado**: el certificado de firma del realm. Abre `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml/descriptor` y copia el valor de `X509Certificate`, o abre **Realm settings** > **Keys** y haz clic en **Certificate** en la clave RS256

   Keycloak 17 y versiones posteriores sirven estas URL sin el prefijo `/auth`. Pon el certificado entre sus propias líneas, así:

   ```text
   -----BEGIN CERTIFICATE-----
   MIICnzCCAYcCBgFyPZ8QFzANBgkqhkiG.......
   -----END CERTIFICATE-----
   ```

2. **Crear el proveedor en OneUptime**

   Ve a **Ajustes del proyecto** > **Seguridad** > **SSO**, haz clic en **Añadir proveedor SAML** y completa:
   - **Nombre**: un nombre descriptivo (por ejemplo, `my-project-oneuptime`)
   - **URL de inicio de sesión** y **Emisor**: los valores de arriba
   - **Certificado público**: el certificado, entre sus propias líneas `BEGIN CERTIFICATE` y `END CERTIFICATE`
   - **Método de firma** y **Método de resumen**: ya definidos en **Más campos** (`RSA-SHA256` y `SHA256`)

   Guarda y copia el **Identificador (Entity ID)** y la **URL de respuesta (URL del Assertion Consumer Service)** del cuadro de diálogo que se abre.

3. **Crear el cliente de Keycloak**

   En Keycloak, abre **Clients** en tu realm y crea un cliente, o edita uno existente:
   - **Client Protocol** (tipo de cliente): `saml`
   - **Client ID**: el **Identificador (Entity ID)** de OneUptime
   - **Root URL** y **Valid Redirect URIs**: tu URL de OneUptime
   - **Assertion Consumer Service POST Binding URL**: la **URL de respuesta (URL del Assertion Consumer Service)** de OneUptime

4. **Ajustar la configuración del cliente**

   - Establece **Name ID Format** en `email` y activa **Force Name ID Format**, para que Keycloak envíe siempre el correo como Name ID
   - En la pestaña **Keys** del cliente, desactiva **Client signature required** (en **Signing keys config**): OneUptime no firma sus solicitudes de inicio de sesión

5. **Activar el proveedor y probarlo**

   En OneUptime, edita el proveedor y activa **Habilitado**; después abre el enlace de la tarjeta **Enlace de inicio de sesión con SSO** y elige el proveedor. Deberías llegar a la página de inicio de sesión de Keycloak y volver a OneUptime.
:::
@tab Microsoft Entra ID
Microsoft Entra ID (antes Azure AD / Active Directory) es el servicio de identidad en la nube de Microsoft. Necesitas un tenant que admita aplicaciones empresariales con SSO SAML, y acceso de administrador a Entra ID y a OneUptime. En OneUptime Cloud, si la galería de aplicaciones de Microsoft Entra incluye OneUptime, añádelo desde ahí: ya trae las notificaciones que lee OneUptime y los patrones de sus URL.

:::steps
1. **Crear una aplicación empresarial en Entra ID**

   - Inicia sesión en el [Microsoft Entra admin center](https://entra.microsoft.com)
   - Ve a **Identity** > **Applications** > **Enterprise applications** y haz clic en **+ New application**
   - Desde la galería: busca OneUptime, selecciónalo y haz clic en **Create**
   - Si no está en la galería: haz clic en **+ Create your own application**, introduce un nombre (por ejemplo, "OneUptime"), selecciona **Integrate any other application you don't find in the gallery (Non-gallery)** y haz clic en **Create**

2. **Copiar los valores SAML de Entra ID**

   - En la aplicación, ve a **Single sign-on** y selecciona **SAML**
   - En **SAML Certificates**, descarga el **Certificate (Base64)**, abre el archivo en un editor de texto y copia su contenido
   - En **Set up OneUptime**, copia la **Login URL** y el **Microsoft Entra Identifier** (**Azure AD Identifier** en tenants antiguos)

3. **Crear el proveedor en OneUptime**

   Ve a **Ajustes del proyecto** > **Seguridad** > **SSO**, haz clic en **Añadir proveedor SAML** y completa:
   - **Nombre**: un nombre descriptivo (por ejemplo, `Azure AD SAML`)
   - **URL de inicio de sesión**: la **Login URL**
   - **Emisor**: el **Microsoft Entra Identifier**
   - **Certificado público**: el certificado Base64, incluidas las líneas `BEGIN CERTIFICATE` y `END CERTIFICATE`
   - **Método de firma** y **Método de resumen**: ya definidos en **Más campos** (`RSA-SHA256` y `SHA256`)

   Guarda y copia el **Identificador (Entity ID)** y la **URL de respuesta (URL del Assertion Consumer Service)** del cuadro de diálogo que se abre.

4. **Dar a Entra ID las URL de OneUptime**

   En **Basic SAML Configuration**, haz clic en **Edit** y establece:
   - **Identifier (Entity ID)**: el **Identificador (Entity ID)** de OneUptime
   - **Reply URL (Assertion Consumer Service URL)**: la **URL de respuesta** de OneUptime

   Haz clic en **Save**.

5. **Enviar el correo como Name ID**

   En **Attributes & Claims**, haz clic en **Edit**. La aplicación de la galería ya trae esto configurado: compruébalo.
   - Establece **Unique User Identifier (Name ID)** en la dirección de correo del usuario: `user.mail`, o `user.userprincipalname` cuando esa sea la dirección de correo
   - Establece el **Name identifier format** en `Email address`
   - Conserva las notificaciones predeterminadas de Entra ID: las cuentas nuevas reciben el nombre de la persona a partir de `givenname` y `surname`, y la cuenta se vincula al ID de objeto de la persona, `objectidentifier`. Opcionalmente, añade una notificación llamada `http://schemas.microsoft.com/identity/claims/displayname` con el atributo de origen `user.displayname`, para que las cuentas nuevas reciban en su lugar el nombre para mostrar. OneUptime ignora las demás notificaciones

6. **Asignar usuarios y grupos**

   En **Users and groups** de la aplicación, haz clic en **+ Add user/group**, selecciona los usuarios y grupos que tendrán acceso por SSO y haz clic en **Assign**.

7. **Activar el proveedor y probarlo**

   En OneUptime, edita el proveedor y activa **Habilitado**; después abre el enlace de la tarjeta **Enlace de inicio de sesión con SSO** y elige el proveedor. Deberías llegar a la página de inicio de sesión de Microsoft y volver a OneUptime.
:::
@tab Okta
Okta es una plataforma de identidad muy utilizada con SSO SAML. Necesitas una organización de Okta con acceso de administrador, y acceso de administrador a OneUptime. En OneUptime Cloud, si la Okta Integration Network incluye OneUptime, añádelo desde ahí: inicia la sesión de las personas desde la página **Iniciar sesión con SSO** de OneUptime y desde su panel de Okta, les da una cuenta en su primer inicio de sesión y pide dos ID en lugar de las URL de OneUptime.

:::steps
1. **Añadir OneUptime a Okta**

   - En la Okta Admin Console, ve a **Applications** > **Applications**
   - Desde la Okta Integration Network: haz clic en **Browse App Catalog**, busca OneUptime y haz clic en **Add Integration**. Okta pide el **OneUptime Project ID** y el **OneUptime SSO Provider ID** antes de que OneUptime pueda mostrarlos: por ahora introduce `0` en ambos; los sustituirás en el paso 4. Haz clic en **Done** y continúa con el paso 2
   - Si no, haz clic en **Create App Integration**, selecciona **SAML 2.0** y haz clic en **Next**, introduce "OneUptime" como **App name** y haz clic en **Next**
   - Okta pide las URL de OneUptime antes de mostrar las suyas. Por ahora, introduce tu dirección de OneUptime (por ejemplo `https://oneuptime.com`) como **Single sign-on URL** y como **Audience URI (SP Entity ID)**: las sustituirás en el paso 4
   - Establece **Name ID format** en `EmailAddress` y **Application username** en `Email`
   - Haz clic en **Next**, selecciona **I'm an Okta customer adding an internal app** y haz clic en **Finish**

2. **Copiar los valores SAML de Okta**

   En la pestaña **Sign On** de la aplicación, en **SAML Signing Certificates**, busca el certificado activo:
   - Haz clic en **Actions** > **View IdP metadata** y copia la **URL de inicio de sesión** (Identity Provider Single Sign-On URL) y el **Emisor** (Identity Provider Issuer)
   - Haz clic en **Actions** > **Download certificate**, abre el archivo `.cert` en un editor de texto y copia su contenido

3. **Crear el proveedor en OneUptime**

   Ve a **Ajustes del proyecto** > **Seguridad** > **SSO**, haz clic en **Añadir proveedor SAML** y completa:
   - **Nombre**: un nombre descriptivo (por ejemplo, `Okta SAML`)
   - **URL de inicio de sesión** y **Emisor**: los valores de Okta
   - **Certificado público**: el certificado, incluidas las líneas `BEGIN CERTIFICATE` y `END CERTIFICATE`
   - **Método de firma** y **Método de resumen**: ya definidos en **Más campos** (`RSA-SHA256` y `SHA256`)

   Guarda y copia el **Identificador (Entity ID)** y la **URL de respuesta (URL del Assertion Consumer Service)** del cuadro de diálogo que se abre.

4. **Dar a Okta las URL de OneUptime**

   Para la aplicación de la Okta Integration Network, en la pestaña **General**, haz clic en **Edit** en **App Settings** y establece:
   - **OneUptime Project ID** y **OneUptime SSO Provider ID**: los dos ID que contiene el **Identificador (Entity ID)** de OneUptime, `https://oneuptime.com/<project-id>/<provider-id>`

   Haz clic en **Save** y comprueba que **Application username format** sea `Email` en la pestaña **Sign On**.

   Para tu propia aplicación, en la pestaña **General**, haz clic en **Edit** en **SAML Settings** y en **Next**, y establece:
   - **Single sign-on URL**: la **URL de respuesta (URL del Assertion Consumer Service)** de OneUptime
   - **Audience URI (SP Entity ID)**: el **Identificador (Entity ID)** de OneUptime

   Opcionalmente, añade las declaraciones de atributo `firstName`, con el valor `user.firstName`, y `lastName`, con el valor `user.lastName`, para que las cuentas nuevas reciban el nombre de la persona. Haz clic en **Next** y luego en **Finish**.

5. **Asignar personas**

   En la pestaña **Assignments**, haz clic en **Assign** > **Assign to People** o **Assign to Groups**, selecciona quién obtiene acceso por SSO, haz clic en **Assign** para cada uno y luego en **Done**.

6. **Activar el proveedor y probarlo**

   En OneUptime, edita el proveedor y activa **Habilitado**; después abre el enlace de la tarjeta **Enlace de inicio de sesión con SSO** y elige el proveedor. Deberías llegar a la página de inicio de sesión de Okta y volver a OneUptime.
:::
@tab Otro
El SSO de OneUptime usa SAML 2.0 y funciona con cualquier proveedor de identidad compatible:

:::steps
1. Obtén la **URL de inicio de sesión** (su endpoint de SSO), el **Emisor** (su Entity ID) y el **Certificado público** (su certificado de firma X.509) de tu proveedor de identidad. Si tu IdP solo los muestra cuando existe una aplicación, crea la aplicación con tu dirección de OneUptime como URL provisionales.
2. En OneUptime, crea el proveedor con esos valores y copia el **Identificador (Entity ID)** y la **URL de respuesta (URL del Assertion Consumer Service)** del cuadro de diálogo **Configuración de SSO** (o de **Ver configuración SSO**).
3. En la aplicación SAML de tu proveedor de identidad, establece la **Assertion Consumer Service URL / Reply URL** y el **Entity ID / Audience URI** con los valores de OneUptime, y el **Name ID Format** en la dirección de correo.
4. El **Método de firma** (`RSA-SHA256`) y el **Método de resumen** (`SHA256`) ya están definidos en **Más campos**; son solo una nota para ti, ya que cada respuesta dice cómo está firmada
5. Activa **Habilitado** en el proveedor y pruébalo con el enlace de la tarjeta **Enlace de inicio de sesión con SSO**.
:::
:::

## OpenID Connect (OIDC)

Un proyecto también puede iniciar sesión mediante un proveedor OpenID Connect, como Google Workspace, Okta, Microsoft Entra ID, Auth0 o Keycloak. Necesitas permiso para añadir proveedores OIDC (**Propietario del proyecto**, **Administrador del proyecto** o **Create Project OIDC**) y, en OneUptime Cloud, el plan **Scale**.

:::steps
1. Registra en tu proveedor de identidad una aplicación (un cliente OIDC) que pueda usar el flujo authorization code con PKCE, y copia su **URL del emisor**, su **ID de cliente** y su **Secreto de cliente**.
2. En OneUptime, ve a **Ajustes del proyecto** > **Seguridad** > **SSO**. Debajo de los proveedores SAML, haz clic en **Añadir proveedor OIDC**.
3. Introduce un **Nombre** (lo que las personas ven en la página de inicio de sesión), la **URL del emisor**, el **ID de cliente** y el **Secreto de cliente**. También puedes pegar la URL de descubrimiento del proveedor en **URL del emisor**.
4. En el paso **Inicio de sesión**, **Equipos** empieza con el equipo de miembros de tu proyecto: quienes inician sesión por primera vez se unen a estos equipos. Todo lo demás ya está completado en **Más campos**: la **URL de descubrimiento** (el emisor seguido de `/.well-known/openid-configuration`), los **Alcances** (`openid email profile`), los nombres de notificación `email` y `name`, y una descripción ("Sign in with" y el nombre). Cámbialos solo si tu proveedor lo requiere. Solo se aceptan equipos a los que tú podrías invitar a alguien: un equipo que da más acceso del que tienes se indica en **Equipos**.
5. Guarda. Se abre el cuadro de diálogo **Configuración de OIDC** con la **URI de redirección**: añádela a las URI de redirección permitidas de tu aplicación. Un proveedor nuevo empieza desactivado, así que después edítalo y activa **Habilitado**.
6. Abre el enlace de la tarjeta **Enlace de inicio de sesión con SSO** y elige el proveedor, para iniciar sesión con él antes de exigir SSO en el proyecto.
:::

## Direcciones de correo que tu proveedor de identidad no ha verificado

Un inicio de sesión con OpenID Connect encuentra la cuenta de OneUptime de la persona por la dirección de correo que envía tu proveedor de identidad, y puede crear una cuenta con esa dirección. Algunos proveedores dejan que las personas pongan una dirección en su propia cuenta sin demostrar que es suya, y lo indican en la claim estándar `email_verified`. Por eso OneUptime no inicia la sesión de nadie con una dirección que tu proveedor dice no haber verificado: alguien podría haber puesto la dirección de otra persona en su cuenta para iniciar sesión como ella.

| `email_verified` | El inicio de sesión |
| --- | --- |
| `true`, o `"true"` y `1` | Continúa |
| No se envía, como en Microsoft Entra ID y AD FS | Continúa |
| `false`, o `"false"` y `0` | Se rechaza |
| Cualquier otro valor, como `"yes"` | Se rechaza: OneUptime no puede saberlo |

- La regla vale para cada cuenta, en la web y en la app móvil: una que existe, incluida la de un administrador, y una que el inicio de sesión crearía. Un inicio de sesión rechazado no crea ninguna cuenta, no añade a nadie a un equipo, no acepta ninguna invitación y no envía ningún correo.
- OneUptime lee `email_verified` de donde vino la dirección, el token de ID o el endpoint userinfo, y solo cuando la dirección es la claim `email`. Un proveedor configurado para enviar la dirección en otra claim, como `preferred_username` o `upn`, inicia la sesión de las personas como antes, así que usa una claim que tus usuarios no puedan cambiar por sí mismos.
- La persona ve "Your identity provider did not confirm your email address.", y se le pide que verifique su dirección con tu proveedor de identidad, o que te pida marcarla allí como verificada, y que luego vuelva a iniciar sesión. La app móvil muestra `provider_email_not_verified` con el mismo consejo. Cuando una cuenta tiene esa dirección, los registros de auditoría de sus proyectos anotan el intento como un inicio de sesión fallido.
- Los proveedores SAML no leen `email_verified`, ni tampoco los proveedores OpenID Connect de las páginas de estado, los paneles y los formularios, que inician la sesión de las personas como sus propios usuarios privados.

Los proveedores que verifican las direcciones que envían, como Google y Okta, inician la sesión de las personas como antes. authentik y Keycloak pueden necesitar un cambio:

:::tabs
@tab authentik
authentik 2025.10 y posteriores envía `email_verified` como `false` para todos con su mapeo de alcance `email` predeterminado, así que nadie inicia sesión a través de él hasta que sustituyas ese mapeo, como describe la guía de authentik [Verify email addresses](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/verify-email-address/):

1. En **Customization** > **Property Mappings**, haz clic en **New Property Mapping**, selecciona **Scope Mapping** y haz clic en **Next**.
2. Ponle un nombre al mapeo, establece **Scope name** en `email`, introduce la **Expression** de la guía que corresponda a cómo se verifican las direcciones de tus usuarios y haz clic en **Finish**.
3. Abre el proveedor de tu aplicación, sustituye en **Scopes** el mapeo `email` predeterminado por el tuyo y guarda el proveedor.

No envíes `true` para cada dirección mientras las personas puedan cambiar su propia dirección en authentik: el mapeo respondería por cualquier dirección que alguien ponga en su cuenta. Las versiones anteriores a 2025.10 envían `true` para cada dirección, así que no dejes que las personas cambien allí su propia dirección.
@tab Keycloak
Keycloak envía `email_verified` como `false` para las personas cuya dirección no ha verificado: las que un administrador creó con **Email verified** desactivado, y las que se registraron o cambiaron su dirección mientras **Verify email** estaba desactivado.

- Para que la verifiquen, activa **Verify email** en **Realm settings** > **Login** > **Email settings**. Keycloak pide entonces a cada una que verifique su dirección con un correo la próxima vez que inicie sesión, así que el realm necesita un servidor de correo configurado.
- Para responder tú mismo por la dirección de una persona, activa **Email verified** en su página de Keycloak y haz clic en **Save**.
- Para las personas que vienen de LDAP o Active Directory, activa **Trust Email** en los **Advanced settings** del proveedor en **User federation**. Keycloak marca entonces una dirección como verificada cuando importa a la persona: activa **Email verified** para las personas que importó antes.
:::

## Cerrar sesión también en el proveedor de identidad

Cerrar sesión en OneUptime deja a la persona con la sesión iniciada en el proveedor de identidad, así que en un ordenador compartido, como una pantalla del NOC o un quiosco, la siguiente persona que elige el proveedor en la página de inicio de sesión entra como la que se fue. En un proveedor SAML u OIDC, activa **Cerrar sesión también en el proveedor de identidad** en **Más campos** para que cerrar sesión en OneUptime también termine la sesión en el proveedor. Está desactivado por defecto: en un portátil personal también cerraría la sesión de la persona en todas las demás aplicaciones que usan el proveedor. Se aplica a las personas que inician sesión en un navegador después de activarlo; la aplicación móvil solo cierra la sesión en OneUptime.

:::tabs
@tab SAML
Introduce la URL de cierre de sesión de tu proveedor de identidad como **URL de cierre de sesión** del proveedor, en **Más campos**: sin ella no se puede activar el interruptor. Después da a tu proveedor de identidad la **URL de Single Logout** del diálogo **Configuración de SSO** y el certificado con el que OneUptime firma sus solicitudes de cierre de sesión, desde **Descargar certificado de firma** en el mismo diálogo.

| Proveedor de identidad | URL de cierre de sesión | Dónde van la URL de Single Logout y el certificado |
| --- | --- | --- |
| Okta | **Identity Provider Single Logout URL**, en **View SAML setup instructions** de la pestaña **Sign On** | En la pestaña **General**, edita **SAML Settings**, haz clic en **Show Advanced Settings** y selecciona **Allow application to initiate Single Logout**. Pon en **Single Logout URL** la URL de Single Logout y en **SP Issuer** el identificador (Entity ID), y sube el certificado como **Signature Certificate**. |
| Microsoft Entra ID | **Logout URL**, en **Set up OneUptime** | En **Basic SAML Configuration**, pon la URL de Single Logout en **Logout Url (Optional)**. Entra ID no necesita ningún certificado. |
| Keycloak | El punto de conexión SAML del realm, el mismo que la URL de inicio de sesión | En la pestaña **Advanced** del cliente, pon la URL de Single Logout en **Logout Service Redirect Binding URL**. Deja activado **Front channel logout**. Keycloak no necesita ningún certificado mientras **Client signature required** esté desactivado, como se configuró arriba. |

Tras cerrar la sesión allí, el proveedor de identidad devuelve el navegador a la URL de Single Logout, que abre la página de inicio de sesión o indica que el proveedor de identidad no confirmó el cierre de sesión. Cuando la persona cierra sesión en el proveedor de identidad, o en otra aplicación que lo usa, un proveedor de identidad que envía solicitudes de cierre de sesión a sus aplicaciones, como Keycloak y Microsoft Entra ID, también la saca de OneUptime. OneUptime solo acepta una solicitud firmada por el proveedor de identidad.
@tab OpenID Connect
El navegador pasa por el cierre de sesión del proveedor en cuanto OneUptime lo ha cerrado, y el proveedor lo devuelve a la página de inicio de sesión de OneUptime. Registra esa página en tu proveedor: el diálogo **Configuración de OIDC** la muestra como URI de redirección tras cerrar sesión, que los proveedores llaman post-logout redirect URI. Un proveedor cuyo documento de descubrimiento no nombra ningún `end_session_endpoint`, como Google, no puede activarlo.

| Proveedor de identidad | Dónde registrar la URI de redirección tras cerrar sesión |
| --- | --- |
| Okta | En la pestaña **General** de la integración, haz clic en **Edit** en **General Settings** y añádela a **Sign-out redirect URIs**. |
| Microsoft Entra ID | En el registro de la aplicación, en **Authentication**, añádela a las **Redirect URIs** de la plataforma **Web**. La **Front-channel logout URL** es otro ajuste, que OneUptime no usa. |
| Auth0 | En los **Settings** de la aplicación, añádela a **Allowed Logout URLs**. Un tenant creado antes del 14 de noviembre de 2023 también necesita activar **RP-Initiated Logout End Session Endpoint Discovery** en sus ajustes **Advanced**, para que su documento de descubrimiento nombre un `end_session_endpoint`. |
| Keycloak | En los ajustes del cliente, añádela a **Valid post logout redirect URIs** (Keycloak 19 y posteriores). |

Un proveedor que no la tiene registrada muestra su propia página de error después de cerrar sesión en OneUptime, en lugar de devolver a la persona; aun así, la sesión en OneUptime queda cerrada.
:::

## Volver a iniciar sesión para confirmar que eres tú

Antes de que alguien cambie cómo inicia sesión o elimine su cuenta, OneUptime le pide [confirmar que es él](/docs/introduction/your-account#confirmar-que-eres-tú). Quien inicia sesión solo a través de tu proveedor de identidad, sin contraseña ni clave de acceso en OneUptime, confirma con **Volver a iniciar sesión**: OneUptime lo envía al proveedor y le pide que le haga iniciar sesión de nuevo. Solo cuenta cuando el proveedor dice que inició sesión en ese momento o después, con un minuto de margen para los dos relojes. Un proveedor que vuelve a iniciar su sesión al instante con una sesión que ya tenía, o que no indica cuándo inició sesión, no confirma nada, y se le dice que te pida cambiarlo.

:::tabs
@tab SAML
OneUptime envía `ForceAuthn="true"` y lee cuándo inició sesión la persona del `AuthnInstant` de la aserción.

| Proveedor de identidad | Qué configurar |
| --- | --- |
| Okta | En la pestaña **General**, edita **SAML Settings**, haz clic en **Show Advanced Settings** y pon **Honor Force Authentication** en **Yes**. Con **No**, Okta ignora la solicitud. OneUptime te lo recuerda junto a un proveedor de Okta. |
| Microsoft Entra ID | Nada: Entra ID respeta la solicitud, y su `AuthnInstant` es cuándo inició sesión la persona. |
| Keycloak | Nada: Keycloak respeta la solicitud, aunque la 26.8.2 y anteriores pueden saltársela cuando se reinicia el inicio de sesión en la página de inicio de sesión de Keycloak, algo que corrigen la 26.8.3 y la 27.0.0. Su `AuthnInstant` es cuándo responde, no cuándo inició sesión la persona, así que OneUptime no puede comprobar que Keycloak se lo volvió a pedir, y lo dice junto al proveedor. Conecta Keycloak mediante OpenID Connect para que OneUptime lo compruebe por sí mismo. |
| Google Workspace | Nada que configurar. Google no dice si respeta la solicitud. Su `AuthnInstant` es la última vez que la persona inició sesión en Google, así que quien sigue con la sesión iniciada en Google la cierra primero. |
@tab OpenID Connect
OneUptime envía `prompt=login` y `max_age=0`, o solo `prompt=login` a Microsoft Entra ID, y lee cuándo inició sesión la persona del `auth_time` del token de ID.

| Proveedor de identidad | Qué configurar |
| --- | --- |
| Okta | Nada: Okta respeta ambos y siempre envía `auth_time`. |
| Microsoft Entra ID | En **Token configuration** del registro de la aplicación, haz clic en **Add optional claim**, elige **ID** y añade `auth_time`: Entra ID solo lo envía como notificación opcional. Respeta `prompt=login`. OneUptime no le envía `max_age`, que Microsoft no documenta y que, según se ha informado, hace que Entra ID responda con un token de ID ya caducado. |
| Keycloak | Mantén el ámbito de cliente `basic` en el cliente: incluye `auth_time`. Keycloak 25 y posteriores dan este ámbito a todos los clientes. |
| Google Workspace | Activa **Session age claims** para el cliente OAuth, en **Google Auth Platform** > **Settings** > **Advanced Settings**; la aplicación debe estar publicada y verificada. Google no acepta ninguna de las dos solicitudes, así que OneUptime le pide `auth_time` en su lugar, y quien sigue con la sesión iniciada en Google la cierra primero. |
:::

## Roles y equipos de los usuarios de SSO

OneUptime no asigna roles ni grupos de tu proveedor de identidad. Lo que alguien puede hacer depende de los equipos a los que pertenece: un proveedor añade a los recién llegados a sus **Equipos**, y tú gestionas los equipos y sus permisos en OneUptime, como describe [Usuarios, equipos y permisos](/docs/permissions/index). Para mantener la pertenencia a los equipos alineada con tu proveedor de identidad, usa [SCIM](/docs/identity/scim). Cada equipo al que alguien se une al iniciar sesión queda registrado en la página **Registros de auditoría** de ese equipo, como un cambio de la persona que inició sesión.

Los equipos de un proveedor deciden lo que pueden hacer las personas que inician sesión con él, por eso un proveedor solo se guarda con equipos a los que la persona que lo guarda podría invitar a alguien. Cada guardado los vuelve a comprobar: un proveedor cuyos equipos dan más acceso del que tienes solo puede cambiarlo alguien cuyo acceso los cubra, como un Propietario del proyecto. Los proveedores guardados antes de esta comprobación siguen iniciando la sesión de las personas en sus equipos. Cualquiera que pueda editar un proveedor puede seguir desactivándolo, para poder detenerlo en el acto.

## Dominios

**Iniciar sesión con SSO** pide una dirección de correo y ofrece los proveedores que sirven al dominio de esa dirección. No lee ninguna cuenta: una dirección con cuenta en tu proyecto y una sin ninguna cuenta reciben la misma respuesta, así que la página no dice nada de quién tiene cuenta. Para que se ofrezca ahí, un proveedor indica los dominios a los que sirve:

1. Añade tu dominio en **Ajustes del proyecto** > **Avanzado** > **Dominios**, haz clic en **Verificar dominio** en su fila y añade al DNS del dominio el registro TXT que muestra. En cuanto se encuentra el registro, el dominio queda verificado.
2. Edita el proveedor y elige el dominio en **Dominios**, en el paso **Inicio de sesión**. Solo aparecen los dominios verificados del proyecto.

**Iniciar sesión con SSO** ofrece entonces el proveedor a cualquier dirección de ese dominio, la escriba quien la escriba. El dominio debe coincidir exactamente: `acme.com` no cubre `eu.acme.com`, así que añade cada dominio con el que la gente inicia sesión.

Los proveedores configurados antes de que existieran los dominios recibieron los dominios verificados de su proyecto al actualizar OneUptime: cada dominio que el proyecto había verificado, salvo que otro proyecto también lo hubiera verificado. Elige tú mismo ese dominio si es tuyo. Un dominio que se añadió pero nunca se verificó no se dio a ningún proveedor.

Un proveedor que no tiene ningún dominio verificado no se ofrece a nadie ahí. Su columna **Dominios** dice **Ningún dominio verificado**, y un aviso encima de tus proveedores lo nombra y dice qué hacer. Mientras el proyecto no tenga ningún dominio verificado, **Verificar un dominio** en el aviso abre **Dominios**.

Quien tiene su correo en otro dominio, como un contratista, tampoco encuentra ningún proveedor ahí. Comparte con esa persona el enlace de inicio de sesión con SSO de tu proyecto: cópialo de la tarjeta **Enlace de inicio de sesión con SSO** debajo de tus proveedores. Muestra los proveedores del proyecto y no pide ninguna dirección de correo, así que no dice nada de quién tiene cuenta. El inicio de sesión que empieza en tu proveedor de identidad también funciona, sea cual sea el dominio.

## Exigir SSO en tu proyecto

Configurar un proveedor no impide que nadie inicie sesión con contraseña. Para que el SSO sea la única forma de entrar en el proyecto, usa el interruptor **Requerir SSO para iniciar sesión** en **Ajustes del proyecto** > **Seguridad** > **SSO**, debajo de tus proveedores:

:::steps
1. Prueba primero tu proveedor con el enlace de la tarjeta **Enlace de inicio de sesión con SSO**.
2. Activa **Requerir SSO para iniciar sesión**. OneUptime pregunta antes de guardar nada: a partir de entonces todos los miembros del proyecto, tú incluido, deben iniciar sesión con SSO para abrirlo, y quien haya iniciado sesión con contraseña queda fuera del proyecto hasta que inicie sesión con SSO.
3. Haz clic en **Requerir SSO** para confirmar. El interruptor se guarda al instante; no hay un botón de guardar aparte.
:::

Para activar **Requerir SSO para iniciar sesión** hace falta un proveedor que inicie la sesión de las personas en el proyecto: uno de sus propios proveedores SAML u OIDC que esté activado, o un proveedor global activado que inicie sesiones en él. Sin ninguno, OneUptime lo rechaza y pide que primero actives un proveedor para el proyecto y lo pruebes. Si eliges un proveedor que el proyecto exige, tiene que ser uno de esos, y se pide lo mismo cuando más adelante exiges otro proveedor.

Un guardado que envía **Requerir SSO para iniciar sesión** activado cuando ya lo está, o que nombra el proveedor que el proyecto ya exige, se comprueba igual: la API, Terraform y otras herramientas suelen enviar todos los ajustes en cada guardado. Así que, mientras el proyecto no tenga ningún proveedor que inicie sesiones, o el proveedor que exige se haya desactivado desde entonces, ese guardado se rechaza con las mismas palabras, cambie lo que cambie: primero activa un proveedor, exige otro o desactiva **Requerir SSO para iniciar sesión**.

Un proyecto nuevo sigue la misma regla. Aún no tiene proveedor propio, así que crearlo con **Requerir SSO para iniciar sesión** ya activado — solo puede hacerlo un administrador maestro — necesita un proveedor global activado que inicie sesiones en todos los proyectos, y sin él se rechaza con las mismas palabras. Crea el proyecto, configura y prueba su proveedor y luego activa el interruptor.

Mientras todo el servidor exija SSO (**Admin** > **Ajustes** > **Inicio de sesión único** > **Exigir SSO para iniciar sesión**), crear cualquier proyecto también necesita un proveedor global así; de lo contrario nadie, ni siquiera quien lo crea, podría abrir el proyecto. Sin él, la creación de un proyecto se rechaza y el mensaje pide a un administrador del servidor que active uno. Los administradores maestros pueden seguir creando proyectos.

Desactivar **Requerir SSO para iniciar sesión** se guarda en cuanto cambias el interruptor y deja que los miembros vuelvan a entrar con su contraseña al instante, salvo que alguien lo vuelva a activar en ese mismo momento; entonces un servidor de aplicaciones puede tardar hasta un minuto en seguir el cambio. Pueden cambiarlo los Propietarios del proyecto, los Administradores del proyecto y los miembros con el permiso **Edit Project**; los demás ven el interruptor bloqueado, junto con el permiso que necesitarían.

> [!NOTE]
> En OneUptime Cloud, exigir SSO requiere el plan **Scale**, y desactivarlo funciona en todos los planes. Por debajo de Scale, **Ajustes del proyecto** > **Seguridad** > **SSO** muestra la oferta del plan; un proyecto que una prueba de Scale dejó exigiendo SSO también encuentra ahí **Requerir SSO para iniciar sesión**, debajo de la oferta, para poder desactivarlo. Volver a activarlo requiere **Scale**.

### Gestionar el inicio de sesión de tus miembros con SSO

Exigir SSO mantiene los datos de tu proyecto detrás de tu proveedor de identidad, pero tus miembros aún pueden configurar en OneUptime una contraseña, llaves de acceso y la autenticación de dos factores, algo que tu proyecto nunca pide. Mientras **Requerir SSO para iniciar sesión** está activado, un segundo interruptor debajo, **Gestionar el inicio de sesión con SSO**, lo impide. En OneUptime Cloud, la autenticación de dos factores se sigue pidiendo una vez por cada proveedor que inicia su sesión.

El inicio de sesión de una persona lo gestiona el SSO cuando todos los proyectos a los que pertenece, incluido cualquier proyecto al que esté invitada, exigen SSO y tienen activado **Gestionar el inicio de sesión con SSO**. Entonces no puede configurar una contraseña, una llave de acceso, una llave de seguridad, una aplicación de autenticación, códigos de respaldo ni la autenticación de dos factores, **¿Olvidó su contraseña?** no le envía ningún enlace, y su **Perfil de usuario** nombra su proveedor de identidad en lugar de ofrecer esos ajustes. Nada cambia al iniciar sesión: una contraseña que ya tenga sigue iniciando su sesión en OneUptime, y tu proyecto pide SSO como antes.

La regla se comprueba cada vez, así que:

- **Alguien en un proyecto que no gestiona el inicio de sesión**: en cuanto es miembro de un proyecto, o está invitado a uno, que no exige SSO o no tiene activado **Gestionar el inicio de sesión con SSO**, recupera sus ajustes, y su **Perfil de usuario** nombra ese proyecto como el motivo. Si lo deja, su inicio de sesión vuelve a estar gestionado. Una cuenta puede pertenecer a muchas organizaciones, así que una organización nunca decide por los proyectos de otra.
- **Proyectos con proveedores distintos**: alguien en dos proyectos que gestionan ambos el inicio de sesión, cada uno con su propio proveedor de identidad, está gestionado, y su perfil nombra ambos proveedores.
- **Los administradores maestros** conservan siempre sus propios ajustes, con una excepción: en una instalación autoalojada que no puede enviar correo, quien se convirtió en administrador maestro después de registrarse los pierde en su primer inicio de sesión con el SSO global, y entonces debería definir una contraseña nueva.
- **Lo que las personas configuraron antes** se conserva, sin que tu proyecto lo use, hasta que se borra: lo pueden borrar los Propietarios del proyecto (ver más abajo), o un administrador del servidor en la página **Autenticación** de la persona en el Admin Dashboard, con **Borrar configuración de inicio de sesión**. En una instalación autoalojada que no puede enviar correo, también lo elimina el primer inicio de sesión de la persona con el SSO global, Google o Microsoft. En OneUptime Cloud, el segundo paso se sigue pidiendo una vez por cada proveedor que inicia su sesión: quien ya no tiene un código pide a un Propietario del proyecto que borre su configuración, o escribe a support@oneuptime.com.

**Gestionar el inicio de sesión con SSO** se guarda en cuanto cambias el interruptor, no borra nada, y desactivarlo devuelve a todos sus ajustes al instante. Quien puede cambiar **Requerir SSO para iniciar sesión** puede cambiarlo, en los mismos planes. Con **Requerir SSO para iniciar sesión** desactivado, queda oculto y no cambia nada.

### Borrar lo que tus miembros guardaron antes

Mientras **Gestionar el inicio de sesión con SSO** está activado, los Propietarios del proyecto ven debajo cuántos de sus miembros aún tienen guardada en OneUptime una contraseña o la autenticación de dos factores. **Borrar configuración de inicio de sesión** elimina, tras pedir confirmación, sus contraseñas con cualquier enlace de restablecimiento o de inicio de sesión, sus llaves de acceso, llaves de seguridad, aplicaciones de autenticación y códigos de respaldo, desactiva la autenticación de dos factores y termina las sesiones que iniciaron sin SSO. No se puede deshacer.

Una cuenta puede pertenecer a muchas organizaciones, así que solo puedes borrar la configuración de las personas de las que tu organización es responsable. Tu organización son los proyectos de los que eres propietario: a una persona solo se le borra cuando todos los proyectos a los que pertenece, incluido cualquier proyecto al que esté invitada, son proyectos de los que eres **Propietario del proyecto** y tienen activado **Gestionar el inicio de sesión con SSO**. Todos los demás conservan sus ajustes:

- alguien que es miembro de un proyecto, o está invitado a uno, del que no eres propietario o que no gestiona el inicio de sesión con SSO;
- alguien solo invitado a tu proyecto, que aún no se ha unido a él;
- los administradores maestros, y tú: cambia los tuyos en tu **Perfil de usuario**.

Para borrar a una sola persona, abra **Usuarios**: la fila de cada persona que puede borrar dice **Configuración de inicio de sesión guardada**, y **Borrar configuración de inicio de sesión** en su menú borra solo la de esa persona, con la misma regla, tras una pregunta que enumera lo que se elimina.

Cada persona a la que se le borra recibe un correo que le indica lo que se eliminó y que ahora inicia sesión con SSO, y los registros de auditoría de tus proyectos registran el borrado como tuyo. Solo un **Propietario del proyecto** puede borrar, con la sesión iniciada en el panel: nunca con una clave de API. Al borrar, primero se te pide [confirmar que eres tú](/docs/introduction/your-account#confirmar-que-eres-tú).

## Desactivar o eliminar un proveedor

| Lo que cambias | Las personas que iniciaron sesión con el proveedor |
| --- | --- |
| Desactivarlo o eliminarlo | Vuelven a iniciar sesión con SSO en su siguiente solicitud, donde se exige SSO |
| Un certificado o secreto de cliente nuevo, otras URL, un nombre nuevo u otros equipos | Siguen con la sesión iniciada |
| Activarlo | Pueden iniciar sesión con él al instante |

Desactivar o eliminar un proveedor SAML u OIDC pone fin a las sesiones que inició. En un proyecto que exige SSO, por sí mismo o porque lo exige todo el servidor:

- Quien inició sesión con él debe volver a iniciar sesión con SSO en su siguiente solicitud, y las páginas que tiene abiertas dejan de recibir actualizaciones en directo al instante.
- Un cliente MCP que alguien conectó tras iniciar sesión con él deja de funcionar en el proyecto. Vuelve a conectarlo después de iniciar sesión con SSO.
- Volver a activar el proveedor no recupera esas sesiones: las personas vuelven a iniciar sesión con él.

Cambiar cualquier otra cosa de un proveedor mantiene a todos con la sesión iniciada: un certificado o secreto de cliente nuevo, otras URL, un nombre nuevo u otros equipos. Sus sesiones se comprobaron cuando se iniciaron, y el siguiente inicio de sesión usa los ajustes nuevos.

Mientras el proyecto exija SSO, OneUptime mantiene una forma de entrar: no puedes desactivar ni eliminar el último proveedor con el que las personas pueden iniciar sesión en el proyecto, contando los proveedores globales que inician sesiones en él, ni el proveedor que el proyecto exige. Primero desactiva **Requerir SSO para iniciar sesión**.

Activar un proveedor permite iniciar sesión con él al instante.

Cuando todo el servidor exige SSO (**Admin** > **Ajustes** > **Inicio de sesión único** > **Exigir SSO para iniciar sesión**), cada proyecto mantiene una forma de entrar del mismo modo, incluso uno que no exige SSO por sí mismo: primero activa otro proveedor para él.

Los proveedores globales siguen la misma regla: un cambio en uno de ellos, o en sus proyectos adjuntos, que dejaría sin proveedor a un proyecto que exige SSO se rechaza, nombrando el proyecto. Consulta [SSO global](/docs/identity/global-sso#desactivar-o-eliminar-un-proveedor).

Donde ni el proyecto ni el servidor exigen SSO, desactivar un proveedor detiene los nuevos inicios de sesión con él. Quienes ya iniciaron sesión la mantienen, igual que quienes iniciaron sesión con contraseña.

## Proveedores que quedan por debajo del plan Scale

Un proveedor SAML u OIDC que un proyecto todavía tiene sigue iniciando sesiones cuando termina una prueba de Scale o se baja de plan. Por eso, por debajo de Scale, la página **SSO** muestra los proveedores del proyecto debajo de la oferta (**Proveedores SAML aún configurados**, **Proveedores OIDC aún configurados**):

- **Desactivar** detiene un proveedor al instante. OneUptime pregunta antes.
- **Eliminar** lo quita.

Añadir un proveedor, cambiar uno o volver a activarlo requiere **Scale**. Quién puede hacer cada cosa es lo mismo que con Scale: desactivar un proveedor requiere permiso para editarlo, y eliminarlo, permiso para eliminarlo.

Mientras el proyecto siga exigiendo SSO, su página **SSO** también muestra **Requerir SSO para iniciar sesión**: desactívalo antes de desactivar el último proveedor. Hasta entonces, el último proveedor con el que las personas pueden iniciar sesión no se puede desactivar ni eliminar, para que nadie quede fuera del proyecto.

La página **Inicio de sesión único** de una página de estado muestra sus propios proveedores de la misma forma, en sus pestañas **SAML** y **OIDC**. Mientras la página de estado siga exigiendo SSO, ambas pestañas también muestran **Requerir SSO para iniciar sesión**: desactívalo antes de desactivar sus proveedores, o sus usuarios privados no podrán iniciar sesión en absoluto.

## Solución de problemas

:::details "SSO Config not found"
El proveedor está desactivado, o el enlace es de un proveedor que ya no existe. Un proveedor nuevo empieza desactivado: edítalo y activa **Habilitado**.
:::

:::details "No teams added."
La persona aún no está en el proyecto y el proveedor no tiene **Equipos** a los que añadirla. Edita el proveedor y elige al menos un equipo, como el equipo de miembros de tu proyecto.
:::

:::details "Issuer URL does not match"
El emisor de la aserción de tu IdP no es el **Emisor** del proveedor. Vuelve a copiarlo de tu IdP — la URL del realm de Keycloak, el **Microsoft Entra Identifier** o el Identity Provider Issuer de Okta — para que ambos coincidan exactamente.
:::

:::details "SAML Audience does not match"
La respuesta se creó para otra aplicación: su audience no es el **Identificador (Entity ID)** de este proveedor. En tu IdP, establece el entity ID de la aplicación en el **Identificador (Entity ID)** de **Ver configuración SSO**: el **Client ID** en Keycloak, el **Identifier (Entity ID)** en Entra ID, la **Audience URI (SP Entity ID)** en Okta. Un IdP configurado solo con la dirección de OneUptime como entity ID, como `https://oneuptime.com`, sigue funcionando.
:::

:::details "SAML Recipient does not match"
La respuesta se envió para otra dirección: su recipient no es la **URL de respuesta** de este proveedor. En tu IdP, establece la URL de respuesta de la aplicación en la **URL de respuesta (URL del Assertion Consumer Service)** de **Ver configuración SSO**: la **Assertion Consumer Service POST Binding URL** en Keycloak, la **Reply URL (Assertion Consumer Service URL)** en Entra ID, la **Single sign-on URL** en Okta. "SAML Destination does not match" tiene la misma causa y la misma solución.
:::

:::details "SAML response has expired"
La respuesta llegó a OneUptime más tarde de lo que permite tu IdP, o más de 10 minutos después de emitirse: vuelve a iniciar sesión. Si sigue pasando, el reloj de tu IdP o del servidor de OneUptime está mal; OneUptime permite que haya hasta 3 minutos de diferencia entre ellos. "SAML response is not valid yet" es el mismo problema al revés.
:::

:::details "SAML response was already used"
Cada respuesta de tu IdP inicia sesión una sola vez. Volver atrás en el navegador después de iniciar sesión, o recargar la página por la que te envió tu IdP, envía otra vez la misma respuesta: vuelve a iniciar sesión, desde OneUptime o desde tu IdP.
:::

:::details "This account is linked to someone else."
Microsoft Entra ID inició la sesión de alguien con la dirección de correo de una cuenta que está vinculada, mediante este proveedor, a otro ID de objeto: otra persona tiene ahora esa dirección en Entra ID, o la cuenta de Entra ID de la persona se volvió a crear. OneUptime rechaza el inicio de sesión, para que quien tenga después esa dirección no pueda usar la cuenta. Si la cuenta es de esa persona, quítala del proyecto y vuelve a añadirla: su siguiente inicio de sesión vinculará la cuenta a su nuevo ID de objeto.
:::

:::details "Your identity provider did not confirm your email address."
Tu proveedor OpenID Connect envió `email_verified` como `false`, o como algo que no es ni true ni false, así que OneUptime no inició la sesión de nadie. Haz que se verifique la dirección en tu proveedor de identidad, o márcala allí como verificada, y vuelve a iniciar sesión. [Direcciones de correo que tu proveedor de identidad no ha verificado](#direcciones-de-correo-que-tu-proveedor-de-identidad-no-ha-verificado) indica qué cambiar en authentik y Keycloak.
:::

:::details El inicio de sesión falla con un error de firma o de certificado
Pega el certificado de firma actual del IdP en **Certificado público**, incluidas las líneas `BEGIN CERTIFICATE` y `END CERTIFICATE`. Para Entra ID, descarga el certificado **Base64**, no el sin formato; para Okta, el certificado de firma activo; para Keycloak, el certificado del realm correcto.
:::

:::details "Encrypted SAML Responses are not supported"
OneUptime no descifra aserciones. Desactiva el cifrado de aserciones de la aplicación en tu IdP para que envíe una aserción firmada y sin cifrar.
:::

:::details "SAML response did not include a valid email address"
OneUptime lee la dirección de correo del Name ID. Establece el Name ID en el correo del usuario: **Name ID Format** `email` con **Force Name ID Format** en Keycloak, el **Unique User Identifier (Name ID)** en Entra ID, o **Name ID format** `EmailAddress` y **Application username** `Email` en Okta. La dirección debe coincidir con la cuenta de OneUptime de la persona.
:::

:::details Entra ID: AADSTS700016
El **Identifier (Entity ID)** de Entra ID no coincide con el de OneUptime. Vuelve a copiarlo desde **Ver configuración SSO**; ambos valores deben ser idénticos.
:::

:::details Okta: 404 o una audiencia que no coincide
La **Single sign-on URL** de Okta debe ser exactamente la **URL de respuesta** de OneUptime, y la **Audience URI** exactamente el **Identificador (Entity ID)** de OneUptime. Comprueba que ambas sustituyeron los valores provisionales.
:::

:::details El usuario no está asignado a la aplicación
Entra ID y Okta solo inician la sesión de las personas asignadas a la aplicación. Asigna al usuario, o a un grupo al que pertenezca.
:::

:::details Keycloak: bucle de redirección
Comprueba que **Valid Redirect URIs** y **Assertion Consumer Service POST Binding URL** estén configurados como arriba, en el cliente del realm correcto.
:::

## Próximos pasos

:::cards
- [SSO global](/docs/identity/global-sso): Un solo proveedor de identidad para todos los proyectos de una instancia autoalojada.
- [SCIM](/docs/identity/scim): Deja que tu proveedor de identidad añada y quite personas automáticamente.
- [Usuarios, equipos y permisos](/docs/permissions/index): Lo que permiten hacer los equipos a los que se unen los recién llegados.
:::
