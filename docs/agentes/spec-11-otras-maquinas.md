# Spec 11 · Agentes en otras máquinas

Estado: **aprobada e implementada 22-12-2026** en la rama `feat/agents` (falta `hangar agent … --on`, ver al final; la prueba con tus dos máquinas está pendiente) · depende de las specs 0, 1, 3 y 4 · plan completo en `agentes-plan.html` (sección 11)

**Es opcional.** Solo aparece si tienes más de una máquina con Hangar en tu cuenta y el acceso remoto encendido en ellas (0.10: «Máquinas», apagado por defecto en cada una). Con una sola máquina nada cambia. Vale para cualquier proyecto, forja o gestor de tareas.

## Qué hay ya

- **Otras máquinas** (0.10.0 y 0.10.1):
  - un Hangar maneja los demás Hangars de la misma cuenta por el puente cifrado: X25519, relé de Supabase y una lista de comandos permitidos;
  - con terminal en vivo;
  - solo entre tus propias máquinas.
- **Agentes** (specs 0 a 8):
  - la ficha, la memoria por capas, el MCP con las reglas fijas, el tablero, la mesa, el latido y la cascada;
  - todo vive en la base de datos de **una** máquina.

## Decisiones (22-12-2026)

- **La máquina la eliges tú,** por tarjeta o con un valor por defecto en la ficha.
- **Cuenta:** la que elijas en la ficha para cada máquina, y se recuerda.
- **Sin conexión:** pausa a los 10 minutos.
- **Repo sin clonar:** se dice y no arranca.

## Problema

1. **Un agente solo trabaja donde se creó.** Si el portátil tiene poca batería o el sobremesa está libre, no hay forma de que una tarjeta corra allí.
2. **Llevar un agente a mano a otra máquina pierde cosas.** Copiar la ficha a mano deja la memoria atrás. Lo que aprendiera allí no volvería, y el tablero de la principal no sabría nada.
3. **Las reglas tienen que valer igual allí.** Rama protegida, nada de force, nada de fusionar sin política, y las mismas transiciones permitidas en el gestor de tareas. Si la otra máquina las aplicara con su propia copia, podría usar una versión vieja.

## Objetivos

1. **Una máquina principal por agente:** donde se creó. Ahí viven su ficha, su memoria, su tablero y la política de cada proyecto, y nada de eso se copia de forma permanente a otra máquina.
2. **«Trabajar en…»: una tarjeta puede correr en otra máquina.** En la tarjeta, o en la ficha como opción por defecto, se elige la máquina. Al arrancar, la principal manda a esa máquina:
   - la ficha;
   - la memoria ya juntada (lo mismo que recibe una sesión local al arrancar);
   - la tarea con su brief;
   - la rama y su base;
   - la política del proyecto.
3. **La otra máquina pone el entorno y la principal las decisiones:**
   - **la otra máquina** crea el worktree en su copia del repo (el proyecto se busca por el repositorio remoto, no por la ruta), abre la terminal con una de **sus** cuentas y levanta su MCP con las mismas reglas fijas, que son código, no datos;
   - **la principal decide**: lo que necesita estado de la principal (`remember`, `propose_decision`, `task_status`, abrir la MR, `merge_check`, `merge_request_merge`, las preguntas) se le pide por el puente;
   - así la memoria y el tablero nunca se desdoblan, y una política vieja nunca decide.
4. **Al gestor de tareas solo le habla la principal,** con su token y las transiciones permitidas. La otra máquina no necesita el token de ClickUp ni de ningún otro gestor.
5. **El tablero de la principal lo ve todo:**
   - la tarjeta dice «en <máquina>», con el mismo chip y los mismos estados;
   - su terminal se ve en vivo como cualquier terminal remota (0.10);
   - el latido y la cascada siguen en la principal.
6. **Si se pierde la conexión:**
   - la sesión remota sigue trabajando en local;
   - lo que necesite a la principal espera, con un tiempo máximo;
   - la tarjeta dice «<máquina> sin conexión»;
   - si la conexión no vuelve en el tiempo de espera, la tarjeta pasa a pausa, y al volver se reanuda en su conversación.
7. **Consola:** `hangar agent <slug> --on <máquina>` abre el agente en esa máquina con las mismas reglas.

## No objetivos

- **Mover un agente de máquina para siempre,** o tener dos máquinas principales.
- **Máquinas de otras personas.** Solo las de tu cuenta, como en 0.10.
- **Copiar tokens o cuentas** de una máquina a otra: cada máquina usa las suyas.
- **Sincronizar repos.** La otra máquina tiene que tener el repo clonado; si no lo tiene, se dice, y Hangar no lo clona sin preguntar.
- **La mesa en otra máquina:** la mesa no edita código, así que corre en la principal.

## Enfoque

### Puente
- Comandos nuevos, de máquina propia a máquina propia, en `allowlist.json` (nivel «launch»):
  - `agent_remote_start`: la principal manda la ficha, la memoria juntada, la tarea, la rama, la política y la cuenta elegida;
  - `agent_remote_stop`.
- En sentido contrario, un único comando, `agent_remote_call`: la sesión remota pide a la principal una herramienta que necesita su estado, con el id de la tarjeta.
  - La principal comprueba que esa tarjeta corre en esa máquina y que la herramienta es de la lista de «decide la principal».
  - Ejecuta la misma función que en local.

### En la otra máquina (`agents/remote.rs`)
- `start`:
  - busca el proyecto por `repo_key`;
  - crea el worktree;
  - abre la terminal con la cuenta elegida;
  - levanta el MCP con un `Grant` que marca la tarjeta como remota.
- **Las herramientas de solo git** (`git_fetch`, `git_push`) se ejecutan allí, porque el worktree y la credencial de git son de esa máquina, con las reglas fijas y las ramas protegidas que manda la principal.
- **Las demás herramientas** se reenvían con `agent_remote_call`.

### En la principal
- `agent_cards.machine_id`: dónde corre la tarjeta, o NULL si en local (migración 60).
- `board::start` decide entre local y remota. `slots_used` cuenta igual las remotas: el «en paralelo» es por agente, no por máquina.

### Datos que viajan
- Solo los imprescindibles, cifrados como todo el puente.
- La memoria juntada viaja en el arranque. Las notas nuevas vuelven con `remember` y nunca se guardan en la otra máquina.

### Pantallas
- **Ficha del agente:** «Trabaja en: esta máquina / <máquina>».
- **Tarjeta:** el menú «trabajar en…» y el chip «en <máquina>» o «<máquina> sin conexión».
- **«Máquinas»:** qué agentes corren en cada una.

### Por comprobar al empezar
- Con dos instancias de Hangar dev en la misma máquina (dos `HANGAR_DATA_DIR`), como la prueba de 0.10:
  - arrancar una tarjeta en la «otra»;
  - `remember` vuelve;
  - `git_push` a una rama protegida se rechaza allí;
  - cortar la conexión y ver la pausa.

## Criterios de aceptación

1. Con una sola máquina, o con el acceso remoto apagado, no aparece nada nuevo.
2. **Una tarjeta enviada a otra máquina:**
   - se abre allí en su worktree, con una cuenta de allí;
   - su brief y su memoria son los mismos que en local;
   - el tablero de la principal la enseña «en <máquina>», con la terminal en vivo.
3. Un `remember` hecho allí aparece en la memoria de la principal, y nunca en la base de datos de la otra máquina.
4. **`task_status` y abrir la MR se hacen desde la principal:**
   - la tarea se mueve con las transiciones permitidas;
   - la otra máquina no tiene el token del gestor.
5. Allí, `git_push` a una rama protegida se rechaza igual que en local. `merge_request_merge` (spec 9) lo decide la principal.
6. **Si se corta la conexión,** la tarjeta dice «sin conexión», y pasado el tiempo de espera pasa a pausa. Al volver, se reanuda en su conversación.
7. `agent_remote_call` rechaza una tarjeta que no corre en esa máquina y una herramienta que no está en la lista. `cargo test` y `npm test` en verde.

## Preguntas abiertas

1. **¿Quién elige la máquina?**
   - Tú, por tarjeta o con un valor por defecto en la ficha (lo que recomiendo).
   - Hangar, según la carga o la batería de cada máquina.
2. **La cuenta en la otra máquina:**
   - la que elijas en la ficha para esa máquina, que se recuerda (lo que recomiendo);
   - la que tenga más cuota libre allí en ese momento.
3. **Tiempo de espera sin conexión antes de pausar:**
   - 10 minutos (lo que recomiendo);
   - 30 minutos, como las preguntas;
   - no pausar nunca: la sesión sigue y lo que necesita a la principal espera.
4. **El repo no está clonado en la otra máquina:**
   - decirlo y no arrancar (lo que recomiendo);
   - ofrecer clonarlo en la carpeta que elijas.

## Cómo quedó (implementación, 22-12-2026)

**Nombres finales.** Los comandos son `remote_agent_start`, `remote_agent_stop` y `remote_agent_call`. Llevan el prefijo `remote_` porque el receptor solo inyecta el `peer` en esos comandos, y su nivel es `machine`. Rust llama a otra máquina con `bridge/outbound.rs`: emite `bridge-peer-call`, el webview hace la llamada cifrada y contesta con `bridge_peer_call_done`.

**En la otra máquina** (`agents/remote.rs`, mitad «la otra máquina»):
- encuentra el proyecto por `repo_key`;
- hace `git fetch` y crea el worktree desde `origin/<base>`; una tarjeta apilada exige que la parte de abajo esté subida;
- escribe el brief y abre la terminal con la cuenta elegida y con la memoria que compuso la principal; de su base de datos no lee nada del agente;
- esa terminal no se guarda para reabrirla al reiniciar, así que nunca vuelve sin sus barreras;
- solo `git_fetch` y `git_push` corren allí, y además se rechazan las ramas que protege la principal; todo lo demás, las herramientas de docs y los hooks van a la principal;
- las preguntas se consultan cada 3 s; hay un ping cada 60 s, y a los 10 min sin respuesta la terminal se cierra y la conversación queda allí;
- al cerrarse, avisa (`closed`) y la principal libera el hueco.

**En la principal:**
- `start_remote` ocupa el hueco antes de pedir el arranque, con el marcador `starting:<tarjeta>`;
- el payload no lleva tokens;
- pausar pide el cierre a la otra máquina, y si esa petición se pierde, el siguiente ping oye `run: false`;
- el latido de MRs y la cascada escriben en su sesión allí con `write_terminal`;
- el watcher pausa una tarjeta a los 10 min en silencio (`remote_paused`) y la reanuda sola cuando su máquina vuelve a saludar.

**Pantallas:**
- en la ficha, la sección «TRABAJA EN»: la máquina por defecto, y la cuenta en cada máquina, leída de esa máquina por el puente;
- en la tarjeta, el selector «trabajar en…» mientras no corre, y el chip «en <máquina>» o «<máquina> sin conexión»;
- al pulsar la tarjeta se abre «Máquinas» con esa máquina y esa terminal.

**Pendiente:** `hangar agent <slug> --on <máquina>`. Hoy una sesión remota existe solo como tarjeta: el reenvío de herramientas y la autorización van por tarjeta. Una sesión de consola sin tarjeta necesita su propio registro en la principal. Queda para una iteración aparte.

