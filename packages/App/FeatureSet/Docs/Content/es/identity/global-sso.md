# SSO global

El SSO global permite que un **administrador de la instancia** de OneUptime (administrador maestro) configure **una sola vez**, a nivel de instancia, un proveedor de identidad SAML 2.0 u OpenID Connect (OIDC) y lo conecte a cualquier proyecto del servidor. En lugar de que cada Propietario del proyecto configure su propio proveedor de identidad, un administrador maestro configura uno que sirve a toda la instancia.

> [!NOTE]
> El SSO global, incluido el interruptor "Require SSO to Sign In" para toda la instancia, forma parte de todas las ediciones de OneUptime: toda instancia autoalojada lo tiene, también la Community Edition, y no necesita licencia. Es administración de la instancia, así que no se aplica a OneUptime Cloud. Consulta [Edición Enterprise](/docs/self-hosted/enterprise) para ver qué incluye cada edición.

:::cards
- [Configurar un proveedor](#configurar-el-sso-global): Crearlo, dar a tu proveedor de identidad las URL de OneUptime y probarlo.
- [Cómo inician sesión los usuarios](#cómo-inician-sesión-los-usuarios): Solo miembros existentes, o recién llegados añadidos a los proyectos que adjuntas.
- [Imponer SSO](#imponer-sso): Exigir SSO en un proyecto, o en toda la instancia y su página de inicio de sesión.
- [Desactivar un proveedor](#desactivar-o-eliminar-un-proveedor): Qué termina y qué cambios rechaza OneUptime.
:::

## SSO global frente a SSO de proyecto

|                         | SSO de proyecto                                      | SSO global                                               |
| ----------------------- | ---------------------------------------------------- | -------------------------------------------------------- |
| Lo configura            | Propietario del proyecto o Administrador del proyecto (Ajustes del proyecto) | Administrador maestro de la instancia (Admin Dashboard) |
| Alcance                 | Un solo proyecto                                     | Toda la instancia, conectable a cualquier proyecto       |
| Resultado del inicio de sesión | Acceso a ese único proyecto                   | Acceso a todos los proyectos a los que llega el usuario  |

Para el proveedor propio de un solo proyecto, consulta [SSO](/docs/identity/sso).

## Configurar el SSO global

:::steps
### Abrir la lista de proveedores

Inicia sesión como administrador maestro y elige **Panel de administración** en tu menú de usuario. Después ve a **Ajustes** > **Inicio de sesión único**. Ahí están los proveedores SAML de la instancia, luego sus proveedores OpenID Connect y, al final, la tarjeta **Exigir SSO**.

### Crear el proveedor

:::tabs
@tab SAML
- Haz clic en **Añadir proveedor SAML**.
- Introduce un **Nombre**, la **URL de inicio de sesión** y el **Emisor** de tu proveedor de identidad, y pega el **Certificado público**. Todo lo demás ya está completado en **Más campos**: el **Método de firma** (`RSA-SHA256`), el **Método de resumen** (`SHA256`) y una descripción (`Sign in with` y el nombre). Los dos métodos son solo una nota para ti: cada respuesta dice cómo está firmada y OneUptime la comprueba con el certificado. Al guardar se abre la página del proveedor.
@tab OpenID Connect
- Haz clic en **Añadir proveedor OIDC**.
- Introduce un **Nombre**, la **URL del emisor**, el **ID de cliente** y el **Secreto de cliente** de la aplicación que registraste en tu IdP. También funciona pegar la URL de descubrimiento del IdP en **URL del emisor**. Todo lo demás ya está completado en **Más campos**: la **URL de descubrimiento** (el emisor seguido de `/.well-known/openid-configuration`), los **Alcances** (`openid email profile`), los nombres de notificación `email` y `name`, y una descripción (`Sign in with` y el nombre). Cámbialos solo si tu IdP lo requiere. Al guardar se abre la página del proveedor.
:::

### Copiar las URL de OneUptime en tu proveedor de identidad

:::tabs
@tab SAML
En la página del proveedor, la tarjeta **URL del proveedor de identidad (SAML)** muestra la **ACS URL (Assertion Consumer Service / Reply URL)** y el **Issuer (Entity ID)**. Pega ambos en tu proveedor de identidad (Okta, Microsoft Entra ID, OneLogin, JumpCloud y otros).
@tab OpenID Connect
En la página del proveedor, la tarjeta **URL del proveedor de identidad** muestra la **Redirect URI (Callback URL)**. Añádela a las URI de redirección permitidas de tu proveedor de identidad.
:::

### Activar el proveedor

Un proveedor nuevo empieza desactivado. Haz clic en **Editar configuración** en la página del proveedor y activa **Habilitado**.

Activar un proveedor global solo lo añade a las opciones de inicio de sesión único de la página de inicio de sesión: nunca impone el SSO ni deja fuera a nadie, así que puedes activarlo, probarlo y volver a desactivarlo sin riesgo si hace falta. Eso sí, mientras toda la instancia exige SSO, la página de inicio de sesión solo ofrece los proveedores activados: prueba un proveedor antes de exigir SSO.

### Probar el proveedor

Usa el enlace de la tarjeta **Probar este proveedor de SSO** (**Probar este proveedor OIDC** en OpenID Connect) para hacer un inicio de sesión completo a través de tu proveedor de identidad. **Probar inicio de sesión** en la fila del proveedor en **Inicio de sesión único** abre el mismo inicio de sesión en una pestaña nueva. No necesitas adjuntar ningún proyecto antes: la prueba inicia tu sesión en los proyectos a los que ya perteneces. El proveedor debe estar activado para que el enlace funcione.
:::

## Cómo inician sesión los usuarios

El comportamiento de un proveedor global depende de si le adjuntas proyectos:

```mermaid title="Qué hace un proveedor global al iniciar sesión"
flowchart TB
    S["Alguien<br/>inicia sesión"] --> A{"¿Proyectos<br/>adjuntos?"}
    A -->|"No"| K{"¿Tiene cuenta?"}
    K -->|"No"| R["Rechazado:<br/>invitarlo primero"]
    K -->|"Sí"| E["Sesión iniciada<br/>en sus proyectos"]
    A -->|"Sí"| D{"¿Nuevo, con<br/>el registro<br/>desactivado?"}
    D -->|"Sí"| R
    D -->|"No"| P["Añadido a los<br/>proyectos adjuntos<br/>en los que<br/>aún no está"]
    P --> E
```

- **Sin proyectos adjuntos (todos los proyectos / invitar primero):** los usuarios pueden iniciar sesión con el proveedor y llegar a **cualquier proyecto del que ya sean miembros**. Los usuarios nuevos **no** se crean automáticamente: primero hay que invitar al usuario a un proyecto. Úsalo para un SSO de toda la empresa cuando las membresías se gestionan en otro sitio.

- **Proyectos adjuntos (aprovisionamiento automático):** Abre el proveedor y usa la tabla **Proyectos vinculados** para adjuntar uno o más proyectos, cada uno con un conjunto de equipos predeterminados. Los usuarios que inician sesión se **aprovisionan automáticamente** en esos proyectos y se agregan a los equipos predeterminados: alguien nuevo, en su primer inicio de sesión, y alguien que ya tiene cuenta, como una que creaste a mano, en el siguiente. Un proyecto que adjuntas empieza con su equipo de miembros; elige otros equipos si los recién llegados deben empezar con otro acceso. Un proyecto adjunto sin equipos no agrega a nadie. Agrega un proyecto + equipos a la vez para construir la lista; para cambiar un adjunto, elimínalo y vuelve a agregarlo.

Quien ya es miembro de un proyecto adjunto conserva los equipos que tiene allí.

Dos preguntas del proveedor cambian esto, plegadas en **Más campos**. Cada una empieza en su primera respuesta:

| Pregunta | Respuestas |
| --- | --- |
| **Personas sin cuenta** | **Obtienen una en su primer inicio de sesión**: se unen a los proyectos adjuntos; si no hay ninguno adjunto, primero deben ser invitadas. **Deben ser invitadas primero**: las personas deben estar invitadas a un proyecto antes de poder iniciar sesión con este proveedor, aunque haya proyectos adjuntos. |
| **Dónde cuenta este inicio de sesión como SSO** | **Todos los proyectos**: los proyectos que exigen SSO aceptan un inicio de sesión con este proveedor. **Solo los proyectos adjuntos**: iniciar sesión con este proveedor cumple la exigencia de SSO solo en los proyectos adjuntos a él, así que quienes ya iniciaron sesión pueden perder el acceso a otros proyectos. |

Con **Todos los proyectos**, iniciar sesión con el proveedor cumple la exigencia de SSO en todos los proyectos a los que pertenece la persona, y los proyectos adjuntos solo deciden dónde se añaden los recién llegados: ninguna de las dos respuestas añade a nadie a un proyecto. Mientras no se haya adjuntado ningún proyecto con equipos, la página del proveedor indica en **Personas sin cuenta** que todavía no puede iniciar sesión nadie nuevo.

## Direcciones de correo que tu proveedor de identidad no ha verificado

Un proveedor OpenID Connect global encuentra la cuenta en la que inicia sesión por la dirección de correo que envía, como el proveedor de un proyecto, y las cuentas de los administradores maestros se encuentran igual. Por eso no inicia la sesión de nadie con una dirección que el proveedor dice no haber verificado, con una claim `email_verified` de `false` o de algo que no es ni true ni false. De lo contrario, alguien podría poner la dirección de un administrador maestro en su cuenta del proveedor e iniciar sesión en toda la instancia como él. Un proveedor que envía `email_verified` como `true`, o no la envía, como Microsoft Entra ID, inicia la sesión de las personas como antes.

Con authentik 2025.10 y posteriores, nadie inicia sesión hasta que cambies su mapeo de alcance `email`, y con Keycloak, nadie cuya dirección no haya verificado. Qué cambiar allí, qué sigue iniciando sesión y qué ve la persona están en la página [SSO](/docs/identity/sso#direcciones-de-correo-que-tu-proveedor-de-identidad-no-ha-verificado). Los administradores maestros con contraseña pueden iniciar sesión con ella mientras tanto, en `/accounts/admin-login` mientras toda la instancia exija SSO.

## Cerrar sesión también en el proveedor de identidad

Cerrar sesión en OneUptime deja a la persona con la sesión iniciada en el proveedor de identidad, así que en un ordenador compartido la siguiente persona que inicia sesión con ese proveedor entra como la que se fue. En un proveedor SAML u OpenID Connect, haz clic en **Editar configuración** y activa **Cerrar sesión también en el proveedor de identidad** en **Más campos**: cerrar sesión en OneUptime termina entonces también la sesión en el proveedor, y el proveedor devuelve el navegador a OneUptime. Está desactivado por defecto, porque en un portátil personal también cerraría la sesión de la persona en todas las demás aplicaciones que usan el proveedor.

:::tabs
@tab SAML
Introduce la URL de cierre de sesión de tu proveedor de identidad como **URL de cierre de sesión**, en **Más campos**: sin ella no se puede activar el interruptor. Después da a tu proveedor de identidad la **Single Logout URL** que muestra la tarjeta **URL del proveedor de identidad (SAML)** y el certificado con el que OneUptime firma sus solicitudes de cierre de sesión, desde **Descargar certificado de firma** en la misma tarjeta. Cuando la persona cierra sesión en el proveedor de identidad, o en otra aplicación que lo usa, un proveedor de identidad que envía solicitudes de cierre de sesión a sus aplicaciones también la saca de OneUptime.
@tab OpenID Connect
Registra en tu proveedor la URI de redirección tras cerrar sesión que muestra la tarjeta **URL del proveedor de identidad**, como post-logout redirect URI permitida. Un proveedor cuyo documento de descubrimiento no nombra ningún `end_session_endpoint`, como Google, no puede activarla.
:::

Dónde guardan estos ajustes Okta, Microsoft Entra ID, Auth0 y Keycloak se explica en la página [SSO](/docs/identity/sso).

## Volver a iniciar sesión para confirmar que eres tú

Quien inicia sesión solo a través de un proveedor global confirma que es él con **Volver a iniciar sesión** antes de cambiar cómo inicia sesión o eliminar su cuenta: OneUptime lo devuelve al proveedor con `ForceAuthn="true"` para SAML, o `prompt=login` y `max_age=0` para OpenID Connect (solo `prompt=login` para Microsoft Entra ID), y solo lo cuenta cuando el proveedor dice, en `AuthnInstant` o `auth_time`, que inició sesión en ese momento o después. Al añadir, cambiar o eliminar un proveedor global, primero se te pide [confirmar que eres tú](/docs/introduction/your-account#confirmar-que-eres-tú).

Qué configurar en Okta, Microsoft Entra ID, Keycloak y Google Workspace se explica en la página [SSO](/docs/identity/sso#volver-a-iniciar-sesión-para-confirmar-que-eres-tú).

## Imponer SSO

Configurar un proveedor global no obliga a nadie a usarlo; el inicio de sesión con contraseña sigue funcionando. Sin embargo, en un servidor que no puede enviar correo, el primer inicio de sesión de una persona con el proveedor elimina la contraseña, las llaves de acceso, la autenticación de dos factores y los clientes MCP conectados de su cuenta, y cierra su sesión en todos los demás lugares, porque podría haberlos configurado otra persona. Lo mismo vale para una cuenta que creó el SSO propio de un proyecto. Para exigir SSO, activa la exigencia en un proyecto o en toda la instancia:

- **Por proyecto:** un proyecto puede exigir SSO y, opcionalmente, un proveedor *concreto* (de proyecto o global). Si además está activado **Gestionar el inicio de sesión con SSO**, las personas cuyos proyectos gestionan todos el inicio de sesión así no obtienen en OneUptime ninguna contraseña, llave de acceso ni autenticación de dos factores. Consulta [Exigir SSO en tu proyecto](/docs/identity/sso#exigir-sso-en-tu-proyecto).
- **En toda la instancia:** la tarjeta **Exigir SSO** al final de **Admin** > **Ajustes** > **Inicio de sesión único** tiene un interruptor **Exigir SSO para iniciar sesión** que impone el SSO a todos los usuarios de la instancia. Pide confirmación antes de activarse y se guarda en cuanto confirmas. Los administradores maestros quedan exentos para que nunca se queden fuera. En un servidor que no puede enviar correo, quien se convirtió en administrador maestro después de registrarse debería definir una contraseña nueva tras su primer inicio de sesión con el proveedor, que elimina la que tenía.

Mientras toda la instancia exige SSO:

- La página de inicio de sesión solo ofrece SSO: un botón por cada proveedor global activado, y ni contraseña, ni clave de acceso, ni enlace enviado por correo, ni inicio de sesión con Google o Microsoft, ni registro. Conserva la búsqueda por correo, que encuentra el proveedor propio de un proyecto, solo mientras algún proyecto tenga uno.
- OneUptime rechaza una contraseña, una clave de acceso, un enlace enviado por correo, un inicio de sesión con Google o Microsoft y un registro con "This server requires single sign-on (SSO). Sign in with SSO instead." Solo la contraseña o la clave de acceso de un administrador maestro siguen iniciando su sesión. Las personas obtienen su cuenta iniciando sesión con SSO o por invitación.
- Quienes no son administradores maestros no pueden configurar una contraseña, una clave de acceso, una llave de seguridad, una aplicación de autenticación, códigos de respaldo ni la autenticación de dos factores, y restablecer la contraseña no les envía ningún enlace. Su **Perfil de usuario** no tiene la sección **Seguridad**, y su **Vista general** nombra los proveedores con los que inician sesión. Lo que configuraron antes sigue guardado, pero sin usarse, hasta que se desactive la exigencia.
- La tarjeta **Exigir SSO** indica cuántas de esas personas aún tienen guardada una contraseña o la autenticación de dos factores, que volverían a iniciar su sesión si se dejara de exigir SSO. **Borrar configuración de inicio de sesión** elimina sus contraseñas, llaves de acceso, llaves de seguridad, aplicaciones de autenticación y códigos de respaldo, desactiva la autenticación de dos factores y termina las sesiones que iniciaron sin SSO, tras pedir confirmación. No se puede deshacer, los administradores maestros conservan los suyos, los proyectos de cada persona lo registran en sus registros de auditoría, y cada persona recibe un correo con lo que se eliminó y cómo inicia sesión ahora. Al borrar, primero se te pide [confirmar que eres tú](/docs/introduction/your-account#confirmar-que-eres-tú).
- En la página **Autenticación** de una persona en **Usuarios**, **Borrar configuración de inicio de sesión** hace lo mismo solo para esa persona, y **Establecer contraseña** y **Enviar enlace de restablecimiento** indican que una contraseña no iniciará su sesión. Allí no puedes borrar los tuyos, y borrar los de otro administrador maestro te pide confirmar que lo es.
- Quien ya inició sesión con una contraseña inicia sesión con SSO para abrir un proyecto. Llega a la página de inicio de sesión único del proyecto, que ofrece los proveedores propios del proyecto y los proveedores globales que inician sesión en él. La tarjeta **Exigir SSO** indica cuántas personas siguen con la sesión iniciada sin SSO, y **Cerrar su sesión** termina sus sesiones en todos los dispositivos a la vez. Los administradores maestros siguen con la sesión iniciada.
- Los administradores maestros inician sesión con su contraseña en `/accounts/admin-login`, una dirección a la que no enlaza la página de inicio de sesión. La tarjeta **Exigir SSO** muestra la dirección completa bajo el interruptor, como **Inicio de sesión de administrador maestro**: guárdala, para desactivar la exigencia si tu proveedor de identidad deja de funcionar.

Activar **Exigir SSO para iniciar sesión** necesita un proveedor de SSO que inicie sesiones, para que nadie se quede fuera por ello:

- Para toda la instancia, cada proyecto que no exige SSO por sí mismo necesita uno: uno de sus propios proveedores SAML u OIDC que esté activado, o un proveedor global activado que inicie sesiones en él. Mientras un proyecto no tenga ninguno, activar el interruptor se rechaza y el mensaje nombra los proyectos (o, si son muchos, los primeros y cuántos son). Primero activa un proveedor global, o un proveedor en esos proyectos. Un proyecto que exige un proveedor concreto necesita ese: mientras esté desactivado, eliminado o no inicie sesiones en el proyecto, el mensaje nombra ese proyecto aparte; primero activa ese proveedor o exige otro allí.
- Para un proyecto, se pide lo mismo a ese proyecto, y al proveedor que exige si exige uno.
- Un guardado que envía **Exigir SSO para iniciar sesión** activado cuando ya lo está — con otros ajustes o desde la API — se comprueba igual, para la instancia o para un proyecto, y también uno que nombra el proveedor que un proyecto ya exige.
- Para un proyecto nuevo, que aún no tiene proveedor propio: mientras la instancia exija SSO, crear un proyecto necesita un proveedor global activado que inicie sesiones en todos los proyectos; de lo contrario nadie, ni siquiera quien lo crea, podría abrirlo. Sin él, la creación de un proyecto se rechaza y el mensaje pide a un administrador del servidor que active uno. Los administradores maestros pueden seguir creando proyectos. Un proyecto creado con **Exigir SSO para iniciar sesión** ya activado necesita lo mismo, lo cree quien lo cree.

Desactivarlo nunca se rechaza.

## Desactivar o eliminar un proveedor

Desactivar un proveedor global, eliminarlo o restringirlo a sus proyectos adjuntos pone fin a las sesiones que inició allí donde ya no inicia sesiones. Donde se exige SSO, quienes iniciaron sesión con él deben volver a iniciar sesión con SSO en su siguiente solicitud, las páginas que tienen abiertas dejan de recibir actualizaciones en directo al instante, y un cliente MCP que alguien conectó tras iniciar sesión con él deja de funcionar en el proyecto.

Volver a activar el proveedor no recupera esas sesiones: las personas vuelven a iniciar sesión con él. Un proveedor que ya estaba desactivado cuando actualizaste cuenta como desactivado en la actualización.

Un certificado o secreto de cliente nuevo, otras URL o un nombre nuevo mantienen a todos con la sesión iniciada.

### Todo proyecto que exige SSO mantiene una forma de entrar

Un proyecto que exige SSO, por sí mismo o porque lo exige toda la instancia, siempre conserva un proveedor con el que las personas pueden iniciar sesión en él. Por eso se rechazan estos cambios mientras dejarían a un proyecto así sin ningún proveedor, o le quitarían el proveedor que exige:

- desactivar un proveedor global, eliminarlo o restringirlo a sus proyectos adjuntos;
- en un proveedor restringido a sus proyectos adjuntos: adjuntar su primer proyecto (hasta entonces inicia sesiones en todos los proyectos), desactivar un adjunto, moverlo a otro proyecto u otro proveedor, o quitarlo.

El mensaje nombra los proyectos, o los primeros y cuántos son. Primero activa otro proveedor para ellos, uno propio o uno global, o desactiva allí **Exigir SSO para iniciar sesión**. Un proyecto que exige precisamente este proveedor se nombra aparte: primero exige otro proveedor allí o desactiva **Exigir SSO para iniciar sesión**.

Los cambios que permiten a un proveedor iniciar la sesión de más personas — activarlo o activar un adjunto, quitar la restricción — nunca se rechazan. Llegan al instante a todos los servidores de aplicaciones, igual que desactivar **Exigir SSO para iniciar sesión**: las personas pueden iniciar sesión con el proveedor enseguida. Solo cuando se guarda otro cambio del mismo proveedor en ese mismo momento puede un servidor de aplicaciones tardar hasta un minuto en seguirlo.

Dos cambios sobre quién puede iniciar sesión se comprueban uno tras otro. Si se está guardando otro en ese mismo momento y tarda más de lo habitual — activar **Exigir SSO para iniciar sesión** para toda la instancia lee todos los proyectos —, un cambio se rechaza con "Another change to who can sign in with SSO is being saved. Try again in a moment.": guárdalo de nuevo. Un proyecto creado en ese momento también espera al cambio, y si espera demasiado se rechaza con "The server's SSO settings are being changed. Create the project again in a moment."

## Solución de problemas

:::details "You must be invited to a project on this OneUptime instance before you can sign in with SSO"
La persona aún no tiene cuenta de OneUptime y el proveedor no crea ninguna: o no tiene adjunto ningún proyecto con equipos, o **Personas sin cuenta** está en **Deben ser invitadas primero**. Invítala a un proyecto o adjunta al proveedor un proyecto, con los equipos a los que se une. El log del servidor indica cuál de los dos motivos es, sin nombrar a la persona.
:::

:::details "This SSO provider does not grant access to any project you are a member of"
**Dónde cuenta este inicio de sesión como SSO** está en **Solo los proyectos adjuntos** y la persona no es miembro de ningún proyecto adjunto al proveedor. Adjunta uno de sus proyectos o añádela a un proyecto adjunto.
:::

:::details "You are not a member of any project on this OneUptime instance"
La persona tiene cuenta, pero no pertenece a ningún proyecto, y el proveedor no tiene dónde añadirla. Invítala a un proyecto o adjunta al proveedor un proyecto con equipos predeterminados.
:::

:::details "Issuer URL does not match"
En un proveedor SAML, el emisor de la respuesta de tu proveedor de identidad no es el **Emisor** guardado en el proveedor. Vuelve a copiarlo de tu proveedor de identidad; ambos deben coincidir exactamente.
:::

:::details "SAML Audience does not match"
En un proveedor SAML, la respuesta se creó para otra aplicación: su audience no es el **Issuer (Entity ID)** del proveedor. En tu proveedor de identidad, establece el entity ID de la aplicación en el **Issuer (Entity ID)** de la página del proveedor. "SAML Recipient does not match" y "SAML Destination does not match" significan lo mismo para su URL de respuesta: establécela en la **ACS URL (Assertion Consumer Service / Reply URL)**.
:::

:::details "SAML response was already used"
Cada respuesta de tu proveedor de identidad inicia sesión una sola vez, y solo durante unos minutos después de emitirse: después se rechaza con "SAML response has expired". Vuelve a iniciar sesión. Si las respuestas siguen caducando, comprueba los relojes de este servidor y de tu proveedor de identidad.
:::

:::details "Your identity provider did not confirm your email address."
El proveedor OpenID Connect envió `email_verified` como `false`, o como algo que no es ni true ni false, así que OneUptime no inició la sesión de nadie, tampoco la de un administrador maestro. Haz que se verifique la dirección en tu proveedor de identidad, o márcala allí como verificada, y vuelve a iniciar sesión. Consulta [Direcciones de correo que tu proveedor de identidad no ha verificado](#direcciones-de-correo-que-tu-proveedor-de-identidad-no-ha-verificado).
:::

:::details "This server requires single sign-on (SSO). Sign in with SSO instead."
Toda la instancia exige SSO, y esto fue un inicio de sesión con contraseña, clave de acceso, un enlace enviado por correo, Google o Microsoft, o un registro. Inicia sesión con uno de los botones de SSO de la página de inicio de sesión. Un administrador maestro inicia sesión con su contraseña en `/accounts/admin-login`; para que todos puedan volver a iniciar sesión con contraseña, desactiva **Exigir SSO para iniciar sesión** en **Inicio de sesión único**.
:::

## Próximos pasos

:::cards
- [SSO](/docs/identity/sso): Configurar el proveedor SAML u OIDC propio de un proyecto.
- [SCIM](/docs/identity/scim): Deja que tu proveedor de identidad añada y quite personas automáticamente.
- [Usuarios, equipos y permisos](/docs/permissions/index): Lo que permiten hacer los equipos a los que se unen los recién llegados.
- [Ayuda y soporte](/docs/self-hosted/help-and-support): Decir a las personas que necesitan una invitación a quién pedirla.
:::
