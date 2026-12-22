# Spec 5 · La mesa y las preguntas

Estado: **implementada 22-12-2026 en la rama `feat/agents`** · falta probarla en la interfaz con un agente de verdad · depende de las specs 0, 1, 3 y 4 · plan completo en `agentes-plan.html` (sección 4)

Todo es genérico: cualquier proyecto, cualquier directorio y cualquier gestor de tareas que Hangar ya lea. Technomar con ClickUp solo sirve de ejemplo.

## Decisiones (22-12-2026)

- **Espera del hook:** 30 minutos; después, el diálogo normal en el terminal.
- **Hueco de «en paralelo»:** la tarjeta que espera respuesta lo conserva.
- **La mesa:** arranca, pausa, retoma y escribe a tarjetas sin pedirte confirmación.
- **Remote Control:** una opción por agente en su ficha, apagada por defecto.

## Hecho

- **Datos** (migración 54):
  - tablas `agent_questions` y `agent_desks`;
  - `agent_cards.last_message` y `last_message_at`;
  - `agents.remote_control`;
  - `open_terminals.desk_project_id`, para que la mesa vuelva tras reiniciar.
- **Código:** `src-tauri/src/agents/questions.rs` (preguntas) y `agents/desk.rs` (mesa).
- **Hooks de cada terminal de agente** (`mcp::hooks`):
  - `UserPromptSubmit`: avisos de memoria y de la mesa;
  - `PreToolUse` y `PostToolUse` con matcher `AskUserQuestion`;
  - `Stop`: guarda el último mensaje.
  - Todos usan `curl -sf … || true`. Si Hangar no responde o el token no vale, no se escribe nada en la conversación. Antes, el aviso de memoria de la spec 3 metía el JSON del 401 en la conversación.
- **Preguntas:**
  - El hook espera hasta 30 min. Si contestas en el aviso, la respuesta vuelve como `updatedInput.answers` y el agente sigue en el mismo turno.
  - Si se acaba el tiempo, o se cierra Hangar, el hook no devuelve nada y aparece el diálogo normal en el terminal.
  - Si contestas allí, `PostToolUse` marca la pregunta como contestada «en el terminal».
  - Al cerrar el terminal, la pregunta queda cancelada.
- **«Te pregunta» no es un estado más de la tarjeta.** Es una marca que se calcula (hay una pregunta pendiente). La tarjeta sigue «en marcha» y conserva su hueco. Su tarea de ClickUp pasa a pausa y vuelve a en marcha al contestar, solo con las transiciones de la spec 4.
- **Aviso «Pregunta»** en el panel de avisos (`QuestionNotice.tsx`):
  - un botón por opción (varias si la pregunta es de selección múltiple) y un campo para escribir otra respuesta;
  - «Responder»;
  - después muestra «Contestada · respuesta»;
  - si el hook ya no espera, ofrece «abrir terminal».
- **Pantallas:**
  - chip ámbar «? te pregunta» en el panel del terminal, que abre los avisos;
  - chip «mesa» en el terminal de la mesa;
  - «te pregunta» en el chip de la tarjeta (Tareas y Agentes);
  - el último mensaje en el tooltip de cada tarjeta.
- **La mesa:**
  - En Agentes, el selector «Mesa…» elige el proyecto. También por consola: `hangar agent <nombre> --desk [dir]`.
  - Hay una por agente y proyecto. Si su terminal está abierto, lo reutiliza; si no, retoma la conversación con `--resume`, o empieza una nueva si ya no existe.
  - Herramientas: `board`, `cards`, `give_cards`, `tell_card`, `pause_card` y `resume_card`, sin confirmación.
  - No tiene `git_fetch`, `git_push`, `open_merge_request` ni `task_status`.
  - Si `tell_card` escribe a una tarjeta cerrada, la tarjeta pasa la primera de la cola y el mensaje llega al retomarla. Si la tarjeta está preguntando, `tell_card` se niega.
  - Al escribirle, recibe una vez lo que pasó en sus tarjetas desde la última vez: cambios de estado, MR, estado del gestor y preguntas.
- **La mesa no puede escribir:**
  - deniega `Edit`, `Write` y `NotebookEdit`;
  - su sandbox tiene `denyWrite` sobre el proyecto y quita de `allowWrite` cualquier ruta dentro de él (incluido `.git`).
- **`--name «agente · sitio»`** en todo terminal de agente: la tarjeta, «Desk» o la carpeta. **`--remote-control`** cuando el agente lo tiene activado (por defecto no).

### Comprobado

- `cargo test --lib`: 966 en verde. `npm test`: 214 en verde.
- `board::tests::a_question_pauses_the_task_and_the_answer_goes_back_to_the_hook`, contra el ClickUp simulado, prueba tres casos:
  - contestada: pausa, respuesta, en marcha;
  - caducada y contestada después en el terminal;
  - cancelada al cerrar el terminal.
- `mcp::tests::the_hook_commands_round_trip_through_the_server` ejecuta los comandos reales de los hooks con `/bin/sh` y `curl`.
- Con el CLI real 2.1.355 y la API simulada:
  - el hook contesta `AskUserQuestion`;
  - `PostToolUse` llega con las respuestas;
  - un hook sin salida deja el diálogo nativo;
  - `Stop` trae `last_assistant_message`.
- Con Hangar dev sobre datos de prueba, la migración 54 se aplica y la mesa se abre por la consola. Sus ajustes llevan los 4 hooks, permisos y sandbox. Por MCP con su token:
  - `cards` y `pause_card` funcionan;
  - `git_push` no existe para ella;
  - el aviso de novedades llega una sola vez.
- Con el CLI real usando esos ajustes:
  - Claude Code ni siquiera le ofrece `Edit`, `Write` ni `NotebookEdit`;
  - `touch` en el proyecto falla («Operation not permitted»);
  - leer con `git log` funciona;
  - `mcp__hangar__cards` se ejecuta sin pedir permiso.

### Sin comprobar todavía

- Una espera real de 30 min en el hook. Probado solo con respuestas rápidas y con el corte del servidor.
- Que `--remote-control` conviva con el hook.
- La interfaz con un agente de verdad: el aviso, los chips y el selector de mesa.

## Problema

- **Las preguntas se quedan en el terminal.** Cuando un agente necesita una decisión («¿el servicio nuevo va en `api/` o en `core/`?»), la pregunta solo se ve si abres su terminal.
  - Hangar solo avisa cada 30 minutos con un resumen («2 agentes esperando»), sin la pregunta.
  - Mientras tanto, la tarea sigue «en marcha» en el gestor.
- **No hay un sitio desde el que mandar.** Con 3 o 4 tarjetas, saber cómo va cada una obliga a abrir cada terminal. Dar trabajo obliga a ir a Tareas, y parar o retomar una tarjeta, a buscar su terminal.
- **Hangar no sabe qué dijo el agente al terminar un turno.** Solo sabe que se calló. Sin eso no hay resumen posible.

## Comprobado antes de escribir (CLI 2.1.355, con un servidor simulado de la API)

- **Un hook `PreToolUse` sobre `AskUserQuestion` (la herramienta de Claude Code para preguntarte) puede contestar la pregunta por ti.** Devuelve `updatedInput` con `answers`. El agente recibe «Your questions have been answered: … = core» y sigue en el mismo turno; el terminal muestra «Answered Claude's questions». Nadie tiene que escribir en el terminal.
- `AskUserQuestion` solo existe en sesiones interactivas, que es como Hangar abre las tarjetas (en `-p` no se ofrece).
- **El hook `Stop`**, que corre al terminar cada turno, recibe `last_assistant_message`: el último mensaje del agente, sin leer el transcript.
- El CLI tiene `--name <nombre>` (el nombre de la sesión) y `--remote-control [nombre]` (verla y contestarle desde la app de Claude).

## Objetivos

1. **Preguntas como avisos con respuesta.** Cuando un agente pregunta con `AskUserQuestion`:
   - te llega un aviso «Pregunta» (en Avisos y en el sistema) con la pregunta, sus opciones como botones y una caja para texto libre;
   - lo que contestas vuelve al agente por el hook, en el mismo turno, sin teclear en su terminal;
   - si no contestas en el tiempo de espera (ver pregunta 1), o Hangar se cierra, el hook se retira sin respuesta. Claude Code enseña entonces su diálogo normal en el terminal y puedes contestar ahí. El aviso pasa a «Abrir terminal».
2. **La tarea pasa a pausa mientras espera.** Si la pregunta viene de una tarjeta en marcha:
   - Hangar pone la tarjeta en «te pregunta» y mueve la tarea a pausa (en marcha → pausa, una de las 5 transiciones);
   - al llegar la respuesta, la devuelve a en marcha (pausa → en marcha);
   - una tarjeta que aún está planificando no mueve la tarea.
3. **Lo que dijo al terminar cada turno.** Un hook `Stop` manda a Hangar el último mensaje del agente. Se guarda en la tarjeta («último mensaje», con la hora) y es lo que usan la mesa y el tablero para decir cómo va.
4. **La mesa: una por agente y proyecto** («Dev TMS · tms-server»). Es una sesión de Claude Code del agente en la carpeta del proyecto, siempre la misma. Sirve para pedir trabajo y preguntar cómo va todo:
   - **No programa.** No puede editar archivos (`Edit` y `Write` denegados en sus ajustes), ni subir ramas, ni abrir MR, ni mover tareas.
   - **Lee el tablero** con herramientas propias del MCP de Hangar (abajo), y con ellas reparte, resume, arranca y para tarjetas.
   - **Recuerda su conversación.** Al reabrirla retoma la misma (`--resume`).
   - **Se entera de lo nuevo cuando le escribes:** el hook de la spec 3 le cuenta lo que pasó en sus tarjetas desde la última vez («CU-102 te pregunta…», «CU-101 abrió su MR», «CU-103 arrancó»).
   - No está siempre encendida: solo gasta cuota cuando le hablas.
5. **Nombres de sesión.** Todo terminal de agente arranca con `--name`: «Dev TMS · Mesa», «Dev TMS · CU-102» o «Dev TMS» a secas. Así se reconoce en `/resume` y en la app de Claude.
6. **Las reglas del agente** ganan dos líneas:
   - cuando necesite una decisión tuya, que pregunte con `AskUserQuestion`, no con una pregunta suelta al final del turno;
   - mientras espera respuesta no hace falta que mueva su tarea, porque lo hace Hangar.

## No objetivos

- **El latido** (despertar a la mesa o a una tarjeta sin que le escribas, vigilar la MR y sus comentarios): spec 7. Aquí la mesa solo se entera de lo nuevo cuando le hablas.
- **Dependencias entre tarjetas** y el grafo que apruebas: spec 6. La mesa reparte por orden de llegada, como la cola de la spec 4.
- **Que la mesa conteste las preguntas de las tarjetas.** Las contestas tú: en el aviso, en el terminal o desde la app de Claude. La mesa solo te las cuenta.
- **Voz** («Dev TMS, ¿cómo va la 102?») y **Telegram**: más adelante, sobre estas mismas piezas.
- Preguntas que el agente deja como texto al final del turno, sin `AskUserQuestion`: siguen en el resumen de cada 30 minutos de hoy, y su último mensaje queda guardado (objetivo 3).

## Enfoque

### Datos (migración nueva)
- `agent_questions`:
  - terminal, tarjeta (si la hay) y agente;
  - las preguntas, tal como las manda `AskUserQuestion`, y las respuestas;
  - estado: `pending` | `answered` | `expired` | `cancelled`;
  - fechas, y quién contestó (`hangar` o `terminal`).
- `agent_desks`: agente, proyecto, conversación, terminal abierto, y hasta qué evento de las tarjetas ya le contó Hangar.
- `agent_cards` gana `last_message` y `last_message_at`, y el estado de tarjeta `asking`.

### Hooks en los ajustes de cada terminal de agente
Junto al hook `UserPromptSubmit` de la spec 3, en el mismo `--settings`, con el mismo token de terminal:
- **`PreToolUse` con `matcher: "AskUserQuestion"`:** `curl` pasa la entrada del hook a `/ask` y espera la respuesta. El tiempo de espera de `curl` y el del hook son los de la pregunta 1.
  - Si llega respuesta, Hangar devuelve `permissionDecision: "allow"` y `updatedInput` con `answers`.
  - Si no llega, o falla, no devuelve nada (`|| true`) y aparece el diálogo de siempre.
- **`Stop`:** `curl` pasa la entrada a `/turn-end` (corto, con `-m 4`). Hangar guarda `last_assistant_message` en la tarjeta.
- Los dos corren fuera del sandbox, como el de la spec 3, y solo hablan con `127.0.0.1`.

### Servidor de Hangar (el del MCP)
- `/ask`:
  - identifica el terminal por el token;
  - guarda la pregunta, crea el aviso y mueve tarjeta y tarea (objetivo 2);
  - deja la conexión abierta hasta la respuesta o el tiempo de espera, sin bloquear a los demás terminales.
- Contestar desde Avisos (`answer_agent_question`) despierta esa conexión con las respuestas. Si la conexión ya no existe, porque caducó o el terminal se cerró, la pregunta queda `expired` y el aviso ofrece «Abrir terminal».

### La mesa
- **Se abre** desde Agentes (botón «Mesa», eliges el proyecto) o desde la consola con `hangar agent <slug> --desk [dir]`.
- **Se lanza** con el lanzamiento de agente de siempre (sandbox, MCP, memoria del proyecto sin tarjeta, rol), en la carpeta del proyecto, sin worktree, y con estas diferencias:
  - las reglas de mesa (`DESK_RULES`) en vez de las de tarjeta;
  - `permissions.deny` para `Edit`, `Write` y `NotebookEdit`;
  - las herramientas de mesa del MCP permitidas sin preguntar (ver pregunta 3);
  - sin `git_push`, `open_merge_request` ni `task_status`.
- **Herramientas de mesa** (solo en terminales de mesa):
  - `board()`: las tareas que te tocan en las fuentes del proyecto (solo lectura), marcando las que ya son tarjeta y de quién;
  - `cards()`: las tarjetas del agente en el proyecto, con estado, sitio en la cola, estado en el gestor, pregunta pendiente, último mensaje (recortado), rama y MR;
  - `give_cards(keys, feature?)`: lo mismo que «Give to the agent» en Tareas, con la cola y las reglas de la spec 4;
  - `tell_card(key, text)`: escribe en el terminal de la tarjeta como un mensaje tuyo. Si el terminal está cerrado, retoma la sesión con ese mensaje, si hay hueco; si no, se pone primera en la cola;
  - `pause_card(key)`: cierra su terminal (la conversación se guarda). La tarjeta pasa a pausa, y la tarea también si estaba en marcha. Deja libre el hueco;
  - `resume_card(key)`: la retoma si hay hueco; si no, la pone primera en la cola.
- **Avisos al escribirle:** el hook `UserPromptSubmit` de la mesa añade los eventos de sus tarjetas (`card_events`, preguntas y MR) desde el último que le contó.

### Pantallas
- **Avisos:** tipo «Pregunta», con:
  - el agente, la tarjeta y la pregunta;
  - un botón por opción y una caja de texto libre, más «Responder»;
  - después de contestar, «Contestada · core»; si caducó, «Abrir terminal».
- **Grid y Tareas:** la tarjeta que espera respuesta lleva el chip «te pregunta», bien visible. Al pulsarlo se abre el aviso.
- **Agentes:**
  - el botón «Mesa»;
  - en «TARJETAS», «te pregunta» y el último mensaje al pasar el ratón.
- **Consola:** `hangar agent <slug> --desk [dir]`.

### Remote Control (móvil)
`--remote-control "<nombre>"` en las sesiones del agente, para verlas y contestarlas desde la app de Claude (ver pregunta 4). Una pregunta se contesta primero desde el aviso de Hangar. Pasado el tiempo de espera aparece el diálogo normal, también en la app.

### Por comprobar al empezar (con el CLI real y la API simulada)
- Que Claude Code respeta un `timeout` largo en el hook (por ejemplo, 1800 s).
- Que en la mesa las herramientas del MCP funcionan y `Edit`/`Write` se deniegan.
- Que `--remote-control` convive con el hook.

## Criterios de aceptación

1. Una tarjeta en marcha que pregunta con `AskUserQuestion`:
   - crea un aviso «Pregunta» con sus opciones;
   - la tarea pasa a pausa y la tarjeta a «te pregunta»;
   - al contestar en el aviso, el agente sigue en el mismo turno con tu respuesta, y la tarea vuelve a en marcha.
2. Sin respuesta en el tiempo de espera, el diálogo normal aparece en el terminal y el aviso ofrece «Abrir terminal». Si Hangar se cierra mientras espera, también.
3. Cada turno que termina deja su último mensaje en la tarjeta.
4. La mesa:
   - se abre una por agente y proyecto, y al reabrirla retoma la misma conversación;
   - no puede editar archivos;
   - con `board`, `cards`, `give_cards`, `tell_card`, `pause_card` y `resume_card` reparte y responde «¿cómo va la 102?» con el último mensaje y el estado;
   - al escribirle, se entera de lo que pasó en sus tarjetas.
5. Todo terminal de agente lleva su `--name`.
6. Las tareas solo se mueven con las 5 transiciones de la spec 4, y en las pruebas, contra el ClickUp simulado. En tu cuenta no se mueve nada.
7. Tests de las preguntas (contestada, caducada, terminal cerrado), los movimientos de la tarea, las herramientas de mesa y los avisos a la mesa. `cargo test` y `npm test` en verde, y una prueba con el CLI real y la API simulada para el hook de la pregunta.

## Preguntas abiertas

1. **¿Cuánto espera el hook tu respuesta antes de pasar la pregunta al terminal?**
   - 30 minutos (lo que recomiendo): da tiempo a verla en el aviso sin dejar el terminal bloqueado horas;
   - 2 horas;
   - sin límite (el terminal se queda en «running hook» hasta que contestes en Hangar).
2. **Mientras espera respuesta, ¿la tarjeta conserva su hueco de «en paralelo»?**
   - Sí (lo que recomiendo): sigue con su sesión abierta y vuelve a trabajar en cuanto contestas. Si liberara el hueco, al contestar habría más tarjetas trabajando que N.
   - No: libera el hueco y arranca la siguiente de la cola.
3. **¿La mesa puede arrancar, pausar, retomar y escribir a tarjetas sin pedirte confirmación?**
   - Sí (lo que recomiendo): son acciones de Hangar sobre tus propias tarjetas, quedan en el registro y se ven en el tablero. `board` y `cards` solo leen.
   - Que Claude Code te pida permiso en la mesa cada vez.
4. **Remote Control (app de Claude):**
   - una opción por agente en su ficha, apagada por defecto (lo que recomiendo, porque expone esas sesiones a tu cuenta de Claude en el móvil);
   - en todas las sesiones de agente, como decía el plan.
