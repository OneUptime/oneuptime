# Integración de Twilio

OneUptime autoalojado envía las alertas por SMS y por voz a través de tu propia cuenta de Twilio, y tú le pagas a Twilio directamente. Las credenciales de Twilio se guardan en el panel de OneUptime, para un proyecto o para toda la instalación. Una instalación desplegada desde código puede definir en su lugar la cuenta de toda la instalación con variables de entorno, que el chart de Helm y Docker Compose transmiten: consulta [Definir la cuenta de toda la instalación con variables de entorno](#definir-la-cuenta-de-toda-la-instalación-con-variables-de-entorno).

> [!NOTE]
> Una migración antigua importó una vez `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN` y `TWILIO_PHONE_NUMBER`; cambiar esas variables no actualiza las credenciales de una instalación existente. Las variables `GLOBAL_TWILIO_` de más abajo sí lo hacen.

:::cards
- [Preparar tu cuenta de Twilio](#1-prepara-tu-cuenta-de-twilio): Las credenciales, un número de teléfono y los límites de la cuenta.
- [Guardar las credenciales](#2-guarda-las-credenciales-en-oneuptime): Para un proyecto, o para toda la instalación.
- [Configurar el acceso a la red](#3-configura-el-acceso-a-la-red): Qué debe alcanzar Twilio en tu servidor, y cuándo.
- [Verificar números de teléfono](#5-verifica-los-números-de-teléfono-de-los-miembros-del-equipo): Cómo se verifican los números de los miembros del equipo.
:::

## 1. Prepara tu cuenta de Twilio

:::steps
### Copia tus credenciales

Abre la [Twilio Console](https://console.twilio.com/) y copia tu **Account SID** y tu **Auth Token**.

### Consigue un número de teléfono

Consigue un número de teléfono de Twilio con las capacidades de SMS o de voz que necesites; la Twilio Console muestra qué puede hacer cada número. Usa el formato E.164, con el código de país, para los números de remitente y de destinatario. Donde ningún número sirve para ambas cosas, consigue uno para llamadas y otro para SMS: consulta [Números distintos para llamadas y SMS](#números-distintos-para-llamadas-y-sms).

### Comprueba los límites de la cuenta

Comprueba el saldo de la cuenta, los permisos de los países de destino y los requisitos de registro de remitentes que se apliquen. Las cuentas de prueba tienen restricciones de destinatarios, geográficas y de otro tipo que pueden impedir que funcionen las alertas reales de OneUptime; revisa la [documentación de Twilio sobre cuentas y la prueba gratuita](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account) antes de probar. En producción, usa una cuenta mejorada.
:::

## 2. Guarda las credenciales en OneUptime

Guarda las credenciales para un proyecto, o una sola vez para toda la instalación:

| | Configuración del proyecto | Configuración de toda la instalación |
| --- | --- | --- |
| Dónde | La tarjeta **Configuración de Twilio**, en **Más ajustes** de **Ajustes del proyecto > Notificaciones > Canales de notificación** | **Admin Dashboard > Ajustes > Llamadas y SMS** |
| Quién puede configurarla | **Propietario del proyecto**, **Administrador del proyecto**, o **Create Call and SMS** en un rol personalizado | Un administrador maestro |
| Quién puede leer su Auth Token | **Propietario del proyecto**, **Administrador del proyecto**, o **Read Call and SMS** en un rol personalizado. Los demás que pueden ver la configuración ven el resto; el token se guarda cifrado | Un administrador maestro |
| Se usa para | Los SMS a los miembros del proyecto mientras sea la predeterminada del proyecto para SMS, las llamadas a ellos mientras sea la predeterminada para llamadas, las páginas de estado a las que está asignada y las políticas de llamadas entrantes que la usan | Los SMS y las llamadas a los miembros de cualquier proyecto que no tenga configuración predeterminada para ellos |

Para añadir una configuración de proyecto:

:::steps
1. Ve a **Ajustes del proyecto > Notificaciones > Canales de notificación** y abre **Más ajustes**.
2. En **Configuración de Twilio**, selecciona **Crear configuración de Twilio**.
3. Introduce un nombre y elige en **Usar esta cuenta para** lo que envía la cuenta: **Llamadas y SMS**, **Solo SMS** o **Solo llamadas**. Después introduce **SID de cuenta de Twilio**, **Token de autenticación de Twilio** y el número que pide esa elección: **Número de teléfono principal de Twilio** para las llamadas, o **Números de teléfono SMS de Twilio** para **Solo SMS**. En **Más campos**, si quieres, introduce **Números de teléfono secundarios de Twilio** separados por comas para otros países, y **Números de teléfono SMS de Twilio** si tus números no pueden enviar SMS.
4. **Establecer como predeterminado del proyecto** empieza activado en la primera configuración del proyecto, así que los SMS y las llamadas a los miembros del proyecto, incluidas las notificaciones de guardia, pasan por ella en cuanto guardas. Desactívalo si esta cuenta es solo para páginas de estado o llamadas entrantes. Una configuración posterior empieza con el interruptor desactivado: actívalo, o elige **Establecer como predeterminado del proyecto** en el menú de la fila de la configuración, para trasladar esos mensajes a ella. Una solicitud a la API que omite `isProjectDefault` se trata de la misma forma. Para una configuración que tomaría solo los SMS o solo las llamadas, el menú dice cuáles: **Establecer como predeterminado del proyecto para SMS** o **Establecer como predeterminado del proyecto para llamadas**.
5. Guarda. Un proyecto tiene una configuración predeterminada para los SMS y otra para las llamadas, así que una configuración en **Solo SMS** y otra en **Solo llamadas** pueden ser predeterminadas a la vez: consulta [Una cuenta solo para SMS, o solo para llamadas](#una-cuenta-solo-para-sms-o-solo-para-llamadas). Las páginas de estado usan la configuración asignada explícitamente a cada una.

> [!IMPORTANT]
> **SMS** y **Llamadas telefónicas** empiezan desactivados en todos los proyectos, y mientras no estén activados nadie en el proyecto puede añadir un número de teléfono para ellos. Un Propietario del proyecto, un **Administrador de facturación** o alguien con **Manage Billing** los activa en la tarjeta **Canales de notificación** de la misma página.
:::

Para una configuración predeterminada de toda la instalación, un administrador puede abrir en su lugar **Admin Dashboard > Ajustes > Llamadas y SMS**, elegir lo que envía la cuenta, editar las credenciales y los números de teléfono de Twilio y guardar. Las notificaciones de los miembros usan esta configuración global cuando su proyecto no tiene una predeterminada. Mantén el Auth Token en secreto.

### Definir la cuenta de toda la instalación con variables de entorno

Una instalación nueva puede arrancar con los SMS y las llamadas funcionando, sin nada que configurar a mano: define la cuenta de toda la instalación con variables de entorno, desde Terraform o desde lo que despliegue OneUptime. En cuanto `GLOBAL_TWILIO_ACCOUNT_SID` está definida, la cuenta es la que describen las variables. La cuenta guardada en **Admin Dashboard > Ajustes > Llamadas y SMS** no se usa, y esa página muestra esta en modo de solo lectura, cada campo con la variable que lo define. Deja `GLOBAL_TWILIO_ACCOUNT_SID` vacía para configurar la cuenta en el Admin Dashboard. Las configuraciones de los proyectos no se ven afectadas.

| Variable | Valor de Helm | Qué contiene |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | El Account SID. Definirlo es lo que hace que OneUptime lea las demás variables |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`, o un Secret indicado en `twilio.existingSecret.name` | El Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (también si está vacía), `sms-only` o `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | El número desde el que salen las llamadas, con su código de país. No hace falta para `sms-only` |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Opcional, separados por comas: números que se usan en lugar del principal para los destinatarios de su país |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Números separados por comas desde los que sale cada SMS. Obligatorio para `sms-only` |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Opcional: la voz con la que hablan las llamadas, una de las voces de [La voz con la que hablan las llamadas](#la-voz-con-la-que-hablan-las-llamadas). Se lee con `GLOBAL_TWILIO_ACCOUNT_SID` o sin ella, y mientras está definida, **Voz de las llamadas** en el Admin Dashboard la muestra en modo de solo lectura |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Opcional: `true` o `false`, si cada proyecto elige su propia voz, como en [Proyectos que eligen su propia voz](#proyectos-que-eligen-su-propia-voz). Se lee con `GLOBAL_TWILIO_ACCOUNT_SID` o sin ella, y mientras está definida, **Dejar que los proyectos elijan la voz de sus llamadas** aparece bloqueado en el Admin Dashboard |

Con Helm, defínelas en `twilio` dentro de tus values. Para que el auth token no quede en los values que Helm guarda con cada release, ponlo en un Secret propio e indica ese Secret en `twilio.existingSecret.name`:

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

Pon los números de teléfono entre comillas en un archivo de values, y pásalos con `--set-string` en lugar de `--set`: sin comillas, `+14155550100` es un número, y el chart lo rechaza. El chart también rechaza otros valores de `twilio` sin `twilio.accountSid` (todos menos `twilio.callVoice` y `twilio.letProjectsChooseCallVoice`, que se aplican independientemente de quién defina la cuenta), un Account SID sin auth token, un auth token indicado a la vez en `twilio.authToken` y en un Secret, un `twilio.callVoice` que no sea una de las voces, y un `twilio.letProjectsChooseCallVoice` que no sea `true` ni `false`. Con Terraform, define los mismos valores en un `helm_release`, con el auth token como valor sensible.

Con Docker Compose, define los ajustes `GLOBAL_TWILIO_` en `config.env` y después ejecuta `npm run start` para volver a crear los contenedores.

OneUptime lee las variables al arrancar. Si alguna es incorrecta, como un número de teléfono que OneUptime no puede leer o un auth token que falta, la cuenta no envía SMS ni hace llamadas hasta que se corrija; el log del servidor, **Admin Dashboard > Ajustes > Llamadas y SMS** y la lista de comprobación de `/admin/setup` nombran la variable. Una `GLOBAL_TWILIO_CALL_VOICE` que no nombra ninguna voz que ofrezca OneUptime no detiene ninguna llamada: las llamadas hablan con la voz predeterminada de la cuenta hasta que se corrija, y los mismos tres lugares la nombran. Una `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` que no sea ni `true` ni `false` no deja que ningún proyecto elija su voz hasta que se corrija, y los mismos tres lugares también la nombran. El auth token nunca se muestra. Para cambiar la cuenta, cambia las variables y reinicia OneUptime: el Admin Dashboard no la modifica.

### Gestionar las configuraciones de proyecto con Terraform

Una configuración de proyecto es también el recurso `oneuptime_call_and_sms_config` del [proveedor de Terraform](/docs/terraform/index), y una fuente de datos con el mismo nombre lee una. El Auth Token es sensible, así que los planes, los registros y las salidas nunca lo muestran. Pásalo en una variable sensible:

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **Configuración predeterminada.** Terraform convierte una configuración en la predeterminada del proyecto solo con `is_project_default = true`. Si se omite, Terraform envía `false`, así que la primera configuración de un proyecto no pasa a ser la predeterminada como ocurre en el panel. Defínelo en una sola configuración por cada tipo de mensaje: dos con el mismo `used_for` que lo definen ambas se quitan la predeterminada la una a la otra en cada apply. OneUptime define `is_project_default_for_sms` y `is_project_default_for_calls`, que Terraform solo lee.
- **Números de teléfono.** Escribe cada número con `+` y el código de país. Puedes separar los dígitos con espacios, guiones, puntos o paréntesis: OneUptime guarda `+1 415 555 0100` como `+14155550100`, y Terraform lo reconoce como el número que escribiste, así que un plan no muestra cambios.
- **Clave de API.** La clave que usa Terraform debe poder leer el Auth Token: **Propietario del proyecto**, **Administrador del proyecto**, o **Read Call and SMS** en un rol personalizado, además de crear y editar configuraciones. Con una clave que no puede, la lectura de la configuración falla y el error dice quién puede leer el token.
- **Referencias.** El `call_sms_config_id` de una página de estado y el `project_call_sms_config_id` de una política de llamadas entrantes toman el `id` de la configuración.

### Números distintos para llamadas y SMS

Un número de Twilio puede hacer llamadas y enviar SMS, o solo una de las dos cosas, y en algunos países ningún número hace ambas: los números nacionales pueden ser solo de voz, mientras que los SMS necesitan un número móvil. Una configuración, la de un proyecto o la de la instalación, puede indicar números para SMS en **Más campos**:

| Campo | Qué sale de él |
| --- | --- |
| **Número de teléfono principal de Twilio** | Las llamadas, y los SMS mientras no haya números para SMS |
| **Números de teléfono secundarios de Twilio** | Las llamadas, y los SMS mientras no haya números para SMS, a destinatarios del país de cada número |
| **Números de teléfono SMS de Twilio** | Cada SMS, una vez indicados: desde el número del país del destinatario o, si no lo hay, desde el primero |

Si tu número solo puede hacer llamadas, mantenlo como **Número de teléfono principal de Twilio** e introduce un número que pueda enviar SMS, como un número móvil, en **Números de teléfono SMS de Twilio**. En cuanto una configuración indica números para SMS, ningún SMS sale de sus otros números, así que indica todos los números que deban enviar SMS.

Una configuración sin números para SMS envía los SMS desde los mismos números que las llamadas, como antes. **Enviar SMS de prueba** y **Enviar llamada de prueba** salen del número del que saldría un SMS o una llamada real al mismo destinatario. Si Twilio rechaza un SMS con el error 21606, el número no puede enviar SMS: añade uno que sí pueda en **Números de teléfono SMS de Twilio**.

> [!NOTE]
> Qué números pueden enviar SMS, y si un remitente debe registrarse antes, cambia de un país a otro: donde el registro es obligatorio, un SMS desde un número no registrado puede bloquearse o marcarse como spam. Antes de confiar en un número, consulta [las directrices de SMS de Twilio](https://www.twilio.com/en-us/guidelines/sms) de cada país al que envíes.

### Una cuenta solo para SMS, o solo para llamadas

Una cuenta que usas solo para SMS, o solo para llamadas, no necesita ningún número para lo otro. Elígelo en **Usar esta cuenta para** y el formulario pide solo los números que necesita esa elección:

| Elección | Números que necesita | Lo que nunca envía |
| --- | --- | --- |
| **Llamadas y SMS** | **Número de teléfono principal de Twilio** | Nada |
| **Solo SMS** | **Números de teléfono SMS de Twilio** | Llamadas |
| **Solo llamadas** | **Número de teléfono principal de Twilio** | SMS |

Un proyecto tiene una configuración predeterminada para los SMS y otra para las llamadas, y una configuración es la predeterminada de lo que envía. En el menú de la fila de una configuración, **Establecer como predeterminado del proyecto para SMS** o **Establecer como predeterminado del proyecto para llamadas** la convierte en la predeterminada de lo que envía y deja la otra como está, así que una configuración en **Solo SMS** y otra en **Solo llamadas** pueden ser predeterminadas a la vez. Una configuración en **Llamadas y SMS** se queda con ambas cosas. La columna **Predeterminado del proyecto** indica de qué es predeterminada cada configuración, y **Dejar de usar como predeterminado del proyecto** en el menú de la fila pone fin a ello.

Lo que ninguna configuración predeterminada envía sale como saldría sin configuración: mientras la única predeterminada esté en **Solo SMS**, las llamadas a los miembros del proyecto pasan por la configuración de toda la instalación. Si ninguna configuración puede enviar un mensaje, el registro del mensaje dice que la configuración del proyecto no se usa para eso, y quién puede cambiarlo.

Las páginas de estado ofrecen solo las configuraciones que envían SMS, y **Enviar SMS de prueba** y **Enviar llamada de prueba** aparecen solo para lo que envía cada configuración. Toda configuración existente queda en **Llamadas y SMS**, como antes. En la API y en Terraform, la elección es el campo `usedFor`, y se rechaza una configuración sin los números que su elección necesita.

### La voz con la que hablan las llamadas

Las llamadas hablan con la voz que tu cuenta de Twilio usa de forma predeterminada: la voz Basic gratuita de Twilio, salvo que hayas elegido otra en la Twilio Console. Según Twilio, sus voces Basic no están pensadas para uso en producción, así que cada cuenta puede hablar en su lugar con una de estas voces neuronales. Elige la de la cuenta de toda la instalación en la tarjeta **Voz de las llamadas** de **Admin Dashboard > Ajustes > Llamadas y SMS**, y la de una configuración de proyecto en **Voz de las llamadas**, dentro de **Más campos**. Para definir la de la cuenta de toda la instalación desde código, usa `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` con Helm): consulta [Definir la cuenta de toda la instalación con variables de entorno](#definir-la-cuenta-de-toda-la-instalación-con-variables-de-entorno).

| Voz | Proveedor | Cómo suena |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | Inglés estadounidense, voz femenina |
| `Polly.Matthew-Neural` | Amazon Polly | Inglés estadounidense, voz masculina |
| `Polly.Amy-Neural` | Amazon Polly | Inglés británico, voz femenina |
| `Polly.Brian-Neural` | Amazon Polly | Inglés británico, voz masculina |
| `Google.en-US-Neural2-F` | Google | Inglés estadounidense, voz femenina |
| `Google.en-US-Neural2-J` | Google | Inglés estadounidense, voz masculina |

Toda llamada a través de la cuenta habla con esa voz: los avisos de guardia y la respuesta a la tecla que pulsas, el mensaje que se deja en el buzón de voz, los códigos de verificación, **Enviar llamada de prueba** y los saludos de una política de llamadas entrantes. Con estas voces, un número como `INC-42` se deletrea con SSML, lo que suena más natural que las letras separadas por espacios que reciben otras voces. Twilio cobra estas voces a la cuenta que hace la llamada: $0.0032 por cada 100 caracteres en noviembre de 2026, menos de 3 centavos de dólar por la llamada de un aviso en cualquier idioma. Consulta [los precios de las llamadas de voz de Twilio](https://www.twilio.com/en-us/voice/pricing/us). Deja **Voz de las llamadas** en blanco para mantener la voz predeterminada de la cuenta. En la API y en Terraform, la voz es el campo `twilioCallVoice`, y se rechaza una voz que no esté en la tabla.

#### Llamadas en otros idiomas

La llamada de un aviso de guardia a alguien que usa OneUptime en otro idioma es en ese idioma cuando la cuenta habla con una de las voces de arriba: sus palabras están escritas en ese idioma, y una voz de ese idioma las dice, una voz femenina si la de la cuenta es femenina y una masculina si es masculina. El mensaje que pide una tecla, los detalles que se repiten cuando no se pulsa ninguna, la respuesta a una tecla equivocada y las respuestas a las teclas están todos en ese idioma, y las teclas siguen siendo 1 y 2. Estas son las voces, de la lista de voces neuronales de Twilio, comprobadas el 27 de noviembre de 2026; cuestan lo mismo que las voces de arriba:

| Idioma | Voz femenina | Voz masculina |
| --- | --- | --- |
| Alemán | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| Francés | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| Español | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| Italiano | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| Portugués | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| Neerlandés | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| Danés | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| Noruego | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| Sueco | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| Ruso | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| Japonés | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| Coreano | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| Chino simplificado | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| Chino tradicional | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Árabe | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Persa | Ninguna: las llamadas son en inglés | Ninguna: las llamadas son en inglés |

Ni Amazon Polly ni Google tienen una voz en persa, así que una llamada a alguien que usa OneUptime en persa es en inglés, como toda llamada a través de una cuenta que mantiene su voz predeterminada, que solo habla inglés. El registro de una llamada guarda lo que dijo la llamada, en el idioma en que lo dijo. La llamada que verifica un número de teléfono también es en el idioma de la persona a la que pertenece el número: dice su código dígito a dígito, con una pausa entre dígitos, tres veces. También lo son **Enviar llamada de prueba** y la llamada de prueba de **Admin Dashboard > Ajustes > Llamadas y SMS**, en el idioma de la persona que las envía. Los saludos de una política de llamadas entrantes se dicen en el idioma en que su equipo indica que están escritos, con la voz de ese idioma del mismo tipo que la de la cuenta: consulta [Mensajes en tu idioma](/docs/on-call/incoming-call-policy#mensajes-en-tu-idioma). A través de tu propia [Pasarela de SMS y llamadas](/docs/self-hosted/sms-and-call-gateway), una llamada recibe sus palabras en inglés y en el idioma de la persona, persa incluido, y tu pasarela elige la voz.

#### Proyectos que eligen su propia voz

En una instalación autoalojada, un administrador maestro puede dejar que cada proyecto elija la voz de sus llamadas a través de la cuenta de toda la instalación: activa **Dejar que los proyectos elijan la voz de sus llamadas** en la tarjeta **Voces de los proyectos** de **Admin Dashboard > Ajustes > Llamadas y SMS**. Un **Propietario del proyecto** o un **Administrador del proyecto** la elige entonces en la tarjeta **Voz de las llamadas**, dentro de **Más ajustes** de **Ajustes del proyecto > Notificaciones > Canales de notificación**, y un proyecto que no elige ninguna habla con la voz de la instalación. Twilio cobra la voz de cada proyecto a la cuenta de toda la instalación, así que el interruptor empieza desactivado, y desactivarlo devuelve todos los proyectos a la voz de la instalación. OneUptime Cloud no lo ofrece: elige una voz con una configuración de proyecto propia. En la API, la voz es el campo `callVoice` del proyecto, que se rechaza mientras el interruptor está desactivado. Para definir el interruptor desde código, define `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` con Helm) como `true` o `false`: mientras está definida, el interruptor aparece bloqueado, con el nombre de la variable, y solo se cambia ahí.

### Buzón de voz en las llamadas de guardia

Para Twilio, una llamada que contesta el buzón de voz está contestada, igual que una que contesta una persona. Por eso cada llamada de guardia pregunta a Twilio, en segundo plano, si la contestó una persona o el buzón de voz, con la [detección de contestador](https://www.twilio.com/docs/voice/answering-machine-detection): quien descuelga oye el aviso al momento. Una llamada que contesta el buzón de voz cuenta como no contestada, como una que suena sin respuesta, y el aviso sigue como con una llamada perdida. En cuanto termina el saludo, OneUptime deja un mensaje breve con lo que decía la llamada. El registro de la llamada dice si se dejó un mensaje, y también el feed del incidente: «Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left.»

Twilio cobra la detección de contestador por cada llamada contestada que comprueba, a la cuenta que hace la llamada: la cuenta de toda la instalación o la configuración propia del proyecto. Está activada en todos los proyectos. Para desactivarla, desactiva **Buzón de voz en las llamadas de guardia** en **Más ajustes** de **Ajustes del proyecto > Notificaciones > Canales de notificación**: una llamada que contesta el buzón de voz vuelve a contar como contestada, como antes. **Enviar llamada de prueba** y las llamadas entrantes nunca se comprueban. Igual que el resultado de las llamadas, necesita que Twilio llegue a tu servidor: consulta la siguiente sección.

## 3. Configura el acceso a la red

El envío funciona solo con acceso saliente. Las actualizaciones de entrega, el resultado de las llamadas, la confirmación con el teclado y las llamadas entrantes necesitan que Twilio alcance tu servidor.

```mermaid title="Envíos salientes, callbacks entrantes"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Teléfono de quien responde
    O->>T: Envía un SMS o<br/>inicia una llamada
    T->>P: SMS o llamada de voz
    T-->>O: Callback del estado<br/>de entrega del SMS
    P->>T: Pulsa 1 para confirmar
    T-->>O: Callback de la<br/>entrada del teclado
```

Un despliegue privado necesita resolución DNS y HTTPS saliente por TCP 443 hacia Twilio para enviar SMS y llamadas. Twilio recomienda permitir el HTTPS saliente hacia `*.twilio.com` porque las direcciones de su API son dinámicas; consulta [las direcciones IP de Twilio](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Aplícalo a la salida de la carga de trabajo de la aplicación OneUptime, incluidas las NetworkPolicies de Kubernetes y los cortafuegos externos.

El acceso entrante depende de la función:

| Función | ¿Necesita Twilio alcanzar OneUptime? |
| --- | --- |
| Envío de SMS | No. Las actualizaciones del estado de entrega sí necesitan un callback. |
| Una llamada de voz de prueba sencilla | No. OneUptime incluye las instrucciones habladas en la solicitud saliente a la API. |
| Saber si se contestó una llamada de guardia | Sí. Twilio informa de cómo terminó cada llamada, y de si la contestó una persona o el buzón de voz, para que el feed del incidente pueda decir cuándo alguien no contestó. Las llamadas salen igualmente sin ello. |
| Pulsar 1 para confirmar una alerta de guardia | Sí. Twilio envía la entrada del teclado a OneUptime. |
| Políticas de llamadas entrantes | Sí. Twilio pide las instrucciones de la llamada e informa de los resultados de la marcación. |

Estas son las rutas externas, a través de la pasarela Nginx de OneUptime. Los marcadores varían en cada notificación:

| Método | Ruta | Propósito |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | Estado de entrega del SMS |
| POST | `/notification/call/status-callback/:callLogId/:token` | Resultado de la llamada |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Si una persona o el buzón de voz contestó una llamada de guardia |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Confirmación con el teclado |
| POST | `/notification/incoming-call/voice` | Instrucciones opcionales de llamadas entrantes |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Resultados opcionales del enrutamiento de llamadas entrantes |
| POST | `/notification/incoming-call/ended` | Final opcional de una llamada entrante |

OneUptime genera automáticamente las URL de los SMS, del resultado de las llamadas y de la confirmación. No sustituyas sus tokens por una URL de webhook fija. Para las llamadas entrantes, sigue [las políticas de llamadas entrantes](/docs/on-call/incoming-call-policy), que configuran el webhook del número cuando lo asocias.

Twilio exige [URL de webhook accesibles públicamente](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Usa un certificado TLS de confianza pública y conserva a través de los proxies el host, el protocolo, la ruta, los parámetros de consulta, el cuerpo y el encabezado `X-Twilio-Signature` originales. Cada callback de la tabla comprueba la firma de Twilio, hecha con el Auth Token de la cuenta de Twilio que envió el SMS o hizo la llamada: la configuración de Twilio del proyecto o la cuenta de toda la instalación. Los callbacks de entrega de SMS, de resultado de la llamada y del buzón de voz comprueban además el token de su URL, y la confirmación con el teclado, el token firmado de su consulta: la firma muestra que una solicitud viene de Twilio, y el token, de qué SMS o llamada se trata. Un callback cuya firma no coincide se rechaza con un 403 y no cambia nada. No expongas los tokens en registros compartidos ni en capturas de pantalla. Consulta [la seguridad de los webhooks de Twilio](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> Twilio firma la URL exacta a la que llama y cada parámetro que envía, así que OneUptime rechaza un callback que un proxy haya cambiado por el camino, y los estados de entrega de SMS, los resultados de las llamadas y la confirmación con el teclado dejan de actualizarse. Comprueba que cada proxy entre Twilio y OneUptime transmita sin cambios la ruta, la cadena de consulta, el cuerpo y el encabezado `X-Twilio-Signature`, sin redirigir. OneUptime comprueba la firma con la URL que generan `HOST` y `HTTP_PROTOCOL`, y con la que indican los encabezados `Host`, `X-Forwarded-Host` y `X-Forwarded-Proto` de la solicitud, así que basta con que una de ellas sea la URL pública a la que llamó Twilio. Cuando rechaza un callback, el registro del servidor tiene una línea cuyo mensaje empieza por `Twilio callback refused` y dice por qué, sin los tokens ni el Auth Token, con cualquier nivel de registro salvo que el registro esté desactivado. Cada tipo de callback recibe como mucho una línea así por minuto, con cuántos de ese tipo se rechazaron, así que un proxy que rompe todos los callbacks no inunda el registro.

Estado de OneUptime, en el Admin Dashboard, indica cuándo se rechazan los callbacks de Twilio o cuándo no llegan, y el doctor también. «Callbacks de Twilio rechazados» es un hallazgo por cada tipo de callback que OneUptime rechazó en el último día: pulsaciones de teclas, estados de llamada, informes del contestador automático o estados de entrega de SMS. Dice cuántos se rechazaron, cuándo fue el último y por qué, sin los tokens ni el Auth Token, y se resuelve un día después del último rechazo: un callback de ese tipo aceptado después no lo resuelve, ya que los callbacks de un proyecto pueden seguir rechazándose mientras los de otros pasan. «Los callbacks de Twilio no llegan a este servidor» dice que 10 o más SMS y llamadas enviados a través de Twilio en el último día llevan más de 30 minutos esperando su estado, y que no llegó ningún callback después de enviarse el más reciente: los SMS se quedan en Enviando y las llamadas en Llamando. Se resuelve en cuanto vuelven a llegar callbacks. Cada uno es una advertencia, y algo que arreglar mientras las llamadas de guardia salgan a través de Twilio, ya que entonces pulsar 1 para confirmar no funciona. Una pulsación de tecla rechazada siempre es algo que arreglar: era una persona de guardia confirmando. Los callbacks rechazados apuntan a un proxy que los cambia, o a que el host, el protocolo o el Auth Token cambiaron entre un envío y sus callbacks, como dice la nota anterior. Los callbacks que nunca llegan apuntan a un servidor al que Twilio no puede llegar: publícalo como muestra la sección siguiente. El paquete de soporte contiene los recuentos, por cada tipo de callback, y cuántos SMS y llamadas siguen esperando.

### Publicar callbacks desde un despliegue privado

:::steps
1. Publica el DNS de tu nombre de host de OneUptime, por ejemplo `oneuptime.example.com`, apuntando a un proxy inverso o balanceador de carga expuesto a Internet. Permite TCP 443 entrante y configura un certificado de confianza pública con su cadena completa. Una IP privada, un DNS solo interno o la conexión VPN de un administrador no dan conectividad a Twilio.
2. Da a esa pasarela una ruta de red hacia el ingress privado de OneUptime, directamente o a través de tu propia VPN de sitio a sitio o enlace privado. Permite el puerto del servicio de origen. Un servicio `ClusterIP` de Kubernetes necesita un ingress accesible u otra ruta desde la pasarela. Mantén privadas las bases de datos y los demás servicios internos.
3. Publica solo las rutas de callback de la tabla anterior que uses. Reenvíalas a través de la pasarela Nginx de OneUptime, que asigna el prefijo externo `/notification` a la aplicación. Conserva `/api` en la ruta de la confirmación con el teclado. Conserva el método HTTP y los datos de la solicitud; no redirijas a otra URL. Conserva el `Host` público y configura en tu proxy encabezados de reenvío de confianza para el host público y el esquema HTTPS.
4. Excluye estas rutas del SSO del navegador, los CAPTCHA y las páginas de inicio de sesión del proxy. Mantén activada la autenticación de callbacks de OneUptime. Limita el acceso al origen privado a la pasarela y a los clientes internos autorizados.
5. Establece `HOST=oneuptime.example.com` y `HTTP_PROTOCOL=https` en el `config.env` de Docker Compose, o `host: oneuptime.example.com` y `httpProtocol: https` en los valores de Helm. Aplica el cambio del despliegue y espera a que la aplicación se reinicie. Estos ajustes generan URL; no crean DNS, certificados ni reglas de cortafuegos. OneUptime no tiene un ajuste aparte para el nombre de host de los callbacks de Twilio. Si el nombre de host cambia, actualiza también el webhook de los números de teléfono de Twilio existentes.
:::

El panel puede quedarse en un ingress privado: con DNS dividido, los empleados resuelven el mismo nombre de host hacia ese ingress por la red corporativa o la VPN, mientras que Twilio lo resuelve hacia la pasarela. Sirve en ambos caminos un certificado válido para ese nombre de host. Los [ajustes de acceso a redes privadas](/docs/self-hosted/private-network-access) de OneUptime rigen las solicitudes salientes hacia servicios internos; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` no publica un endpoint entrante.

### Restricciones de IP y despliegues sin acceso entrante

Las direcciones de origen habituales de los webhooks de Twilio cambian, así que no uses los rangos de IP de SIP o de medios como lista de permitidos para los callbacks. Las ediciones de Twilio que cumplen los requisitos ofrecen [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Confirma que tu edición cumple los requisitos y qué productos admite, y configura tu cortafuegos con los rangos que Twilio publica actualmente; sigue validando los callbacks aunque lo uses.

> [!WARNING]
> Si una política prohíbe las conexiones entrantes, el envío de SMS y la reproducción de voz sencilla integrada pueden funcionar con HTTPS saliente. Las actualizaciones de entrega de SMS, el resultado de las llamadas, la confirmación con el teclado y el enrutamiento de llamadas entrantes no pueden funcionar sin callbacks accesibles. Una instalación totalmente desconectada no puede usar Twilio.

Para el desarrollo, la [guía de pruebas de webhooks](https://www.twilio.com/docs/usage/webhooks/webhook-testing) de Twilio describe el uso de un túnel público: reenvíalo a un proxy que permita solo las rutas necesarias, configura el nombre de host resultante como se indica arriba y detenlo después de las pruebas. Un túnel sigue abriendo un acceso entrante.

## 4. Prueba la entrega y los callbacks por separado

:::steps
1. Desde fuera de tu red corporativa y de la VPN, comprueba que el nombre de host de los callbacks se resuelve hacia la pasarela pública y sirve un certificado TLS válido. Un GET desde el navegador no prueba estos callbacks POST.
2. Usa **Enviar SMS de prueba** y **Enviar llamada de prueba** en la configuración de Twilio del proyecto. Confirma la recepción en el teléfono de destino. Ambas acciones requieren permiso para añadir configuraciones de Twilio: **Propietario del proyecto**, **Administrador del proyecto**, o **Create Call and SMS** y **Read Call and SMS** en un rol personalizado. Una persona puede enviar 20 pruebas por hora, avisos de prueba incluidos.
3. Configura el contacto de SMS o llamada verificado del usuario y sus reglas de notificación, y luego dispara una alerta de guardia controlada. Pulsa 1 y confirma la confirmación en OneUptime. Si usas políticas de llamadas entrantes, llama al número configurado y comprueba su enrutamiento y su registro de llamadas.
4. Confirma el estado de entrega de los SMS en OneUptime, en [Registros de notificación](/docs/notifications/notification-logs), y en los registros de mensajes de Twilio. Un envío aceptado no prueba la entrega; [Twilio informa de los cambios de estado posteriores mediante callbacks](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

Para la cuenta de toda la instalación, el SMS de prueba de la página Configuración del servidor del Admin Dashboard espera hasta 20 segundos a que Twilio diga cómo terminó el SMS. Dice que el SMS se entregó, o que no se entregó y por qué: por ejemplo, el error 30034 de Twilio cuando el número que envía no está registrado para A2P 10DLC, que exigen los operadores de EE. UU. Cuando Twilio no dice nada en ese tiempo, dice que Twilio aceptó el SMS, como antes.

El Admin Dashboard también sigue lo que dicen los callbacks de Twilio de los SMS y las llamadas de la cuenta de toda la instalación después de que Twilio los aceptara. Dice que los SMS fallan cuando cinco de ellos terminan sin entregarse en una hora por un motivo del número que envía o de la cuenta, como el 30034, o cuando terminan sin entregarse sin un motivo claro a tres o más números. El motivo da el código de error de Twilio y lo que significa: para el 30034, registra el número que envía para A2P 10DLC en la consola de Twilio. Un teléfono apagado o que no puede recibir SMS no cuenta. Los SMS vuelven a figurar como en funcionamiento en cuanto se entrega un SMS desde ese número: que Twilio siga aceptando SMS no lo resuelve. Cuando los operadores del destino los rechazaron, como con el 30034, el SMS entregado tiene que ir a un número con el mismo prefijo de país, como +1 para Estados Unidos y Canadá: uno entregado a otro país no lo resuelve. Los SMS y las llamadas a través de la configuración de Twilio propia de un proyecto nunca cambian lo que dice el Admin Dashboard. Una vez al día, y en los cinco minutos siguientes a guardar los ajustes, OneUptime también lee la cuenta de toda la instalación en Twilio, sin enviar nada. Cuando Twilio rechaza su Account SID y su Auth Token (error 20003 de Twilio), o dice que la cuenta está suspendida o cerrada, los SMS y las llamadas figuran como fallidos con las palabras de Twilio hasta que una comprobación o un SMS posterior pasa, y la página Configuración del servidor dice cuándo se comprobaron las credenciales por última vez.

| Síntoma | Dónde mirar |
| --- | --- |
| No se envía nada | Las credenciales, las capacidades del número, las restricciones de la cuenta y la conectividad saliente. |
| Twilio rechaza los SMS con el error 21606 | El número no puede enviar SMS. Añade uno que sí pueda en **Números de teléfono SMS de Twilio**: consulta [Números distintos para llamadas y SMS](#números-distintos-para-llamadas-y-sms). |
| Las llamadas o los SMS salen por una cuenta distinta de la del proyecto | Ninguna configuración es la predeterminada del proyecto para ellos: la columna **Predeterminado del proyecto** indica de qué es predeterminada cada configuración. Consulta [Una cuenta solo para SMS, o solo para llamadas](#una-cuenta-solo-para-sms-o-solo-para-llamadas). |
| El SMS o la llamada llega, pero su estado o la confirmación no se actualizan | La URL del callback y los registros del ingress público. La [guía de Twilio sobre fallos de recuperación HTTP](https://www.twilio.com/docs/api/errors/11200) ayuda a diagnosticar callbacks inaccesibles, problemas de TLS y errores HTTP. Un 403 significa que OneUptime rechazó el callback: el registro del servidor dice por qué, en una línea cuyo mensaje empieza por `Twilio callback refused`, como mucho una vez por minuto para cada tipo de callback. Estado de OneUptime, en el Admin Dashboard, indica cuándo se rechazan los callbacks o cuándo no llegan. |

Una llamada de prueba correcta no demuestra por sí sola que los callbacks sean accesibles.

### Cuando la configuración de un proyecto deja de enviar

Los SMS y las llamadas a los miembros de un proyecto pasan por su configuración predeterminada y nunca recurren a la cuenta de toda la instalación, así que una configuración cuya cuenta de Twilio los rechaza, por ejemplo después de rotar su **Auth Token** o de suspenderse la cuenta, los detiene. OneUptime guarda cómo fueron los mensajes enviados a través de cada configuración de proyecto, y dice cuándo deja de funcionar:

- La columna **Estado** de la tabla **Configuración de Twilio** dice **Fallando**, desde cuándo y qué se detuvo: los SMS, las llamadas o ambos. Para un error de Twilio que OneUptime conoce, dice qué significa el error y qué hacer, y las propias palabras de Twilio y su código de error están en **Detalles**. Solo un **Propietario del proyecto**, un **Administrador del proyecto** o alguien con **Read Call and SMS** en un rol personalizado ve la columna.
- **Salud de la configuración** enumera la configuración en **Los avisos no llegarán**, y **Abrir configuración de Twilio** abre su tabla.
- Los Propietarios del proyecto reciben un correo cada vez que empieza a fallar.
- Los paneles que dicen si los avisos pueden llegar a los miembros del proyecto por SMS o llamada, como la configuración guiada de guardias, dicen que no pueden, también en OneUptime Cloud.

El rechazo de un destinatario, como un número que no existe (error 21211 de Twilio), no dice nada de la configuración y la deja como está. Que Twilio pida ir más despacio, un error del lado de Twilio o que Twilio no responda en absoluto la marca como fallida solo cuando eso dura 15 minutos. El siguiente SMS o la siguiente llamada que sale a través de ella, una prueba incluida, lo resuelve todo, y también guardar su cuenta, su Auth Token, sus números o para qué se usa.

## 5. Verifica los números de teléfono de los miembros del equipo

Añadir un número de teléfono para SMS o llamadas envía su código de verificación al instante, y se abre el diálogo de verificación. Muestra cuándo se envió el código y hasta cuándo es válido, y envía un código nuevo cuando se pide, como mucho una vez por minuto. No hace falta reenviar nada antes de verificar.

Cuando no se puede enviar ningún código, el diálogo dice por qué en lugar de afirmar que se envió uno: por ejemplo, que no hay ninguna cuenta de Twilio configurada, mientras no exista una configuración predeterminada del proyecto ni la configuración de toda la instalación descrita arriba. Un número cuyo primer código no se puede enviar no se añade, y el formulario muestra el motivo, como que Twilio rechace un país de destino.

Un número verificado para SMS también queda verificado para llamadas, sin un segundo código. Verificar por llamada no verifica los SMS, porque un número que recibe llamadas, como un teléfono fijo, no siempre puede recibir mensajes de texto. Si Twilio acepta un código que nunca llega, el registro de SMS del proyecto muestra su estado de entrega.

El SMS con el código está en el idioma en que la persona usa OneUptime, como la llamada, con el código al final en cifras simples. Cabe en un solo SMS en todos los idiomas: uno escrito en letras latinas sale en el alfabeto GSM-7, así que se omiten algunos acentos, como el de la ó del español, y uno en otra escritura, como el ruso o el japonés, en Unicode.

Un administrador maestro puede dejar que un aviso llegue a un número de SMS o de llamadas que un **Propietario del proyecto** o un **Administrador del proyecto** añadió para un compañero, antes de que su dueño lo verifique: activa **Permitir avisar a teléfonos añadidos por administradores antes de verificarlos** en la tarjeta **Verificación de teléfonos añadidos por administradores**, en **Más ajustes** de **Admin Dashboard > Ajustes > Llamadas y SMS**. Entonces no se envía ningún código al añadir un número así, y puede ir sin esperar en un paso de Cómo contactarme de esa persona, marcado como sin verificar hasta que lo verifique: consulta [Las reglas de un compañero](/docs/notifications/on-call-rules#las-reglas-de-un-compañero). El interruptor empieza desactivado, y mientras lo está, un aviso solo llega a un número una vez que su dueño lo ha verificado. OneUptime Cloud no lo ofrece.

## Próximos pasos

:::cards
- [Política de llamadas entrantes](/docs/on-call/incoming-call-policy): Que quien llama pueda contactar con tus ingenieros de guardia a través de un número de Twilio.
- [Reglas de escalado](/docs/on-call/escalation-rules): Decidir a quién se avisa en cada nivel, por SMS, llamada o cualquier otro método.
- [Pasarela de SMS y llamadas](/docs/self-hosted/sms-and-call-gateway): Enviar los SMS y las llamadas a través de tu propio proveedor en lugar de Twilio.
- [SMTP](/docs/emails/smtp): Enviar también el correo a través de tu propio servidor.
- [Acceso a redes privadas](/docs/self-hosted/private-network-access): Permitir que los workflows y webhooks lleguen a herramientas internas.
- [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics): Medir cuántos SMS y llamadas llegan a Twilio y al teléfono.
:::
