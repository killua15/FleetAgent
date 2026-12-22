# Spec 0 · Tus agentes y «agente + directorio»

Estado: **aprobada** 22-12-2026 · en curso en la rama `feat/agents` · plan completo en `agentes-plan.html` (carpeta de diagramas de Hangar)

Todo es genérico: cualquier proyecto, cualquier directorio. Los ejemplos de TMS son solo ejemplos.

## Problema

Hoy un terminal de Hangar es *cuenta + proyecto (o sesión)*. Hay tres cosas que faltan:

1. **No hay una identidad estable** con rol, modelo y cuenta fija. Cada vez eliges cuenta y escribes el contexto a mano.
2. **Solo se abre sobre un proyecto o una sesión** (`TerminalTarget` = `project | session`, y `open_terminals.target_kind` tiene un `CHECK` con esos dos valores). No se puede abrir en una carpeta cualquiera.
3. **No hay forma de abrirlo desde la consola.** La instancia única (`tauri_plugin_single_instance`) ignora los argumentos y solo muestra la ventana.

## Objetivos

1. **La ficha del agente**, global y no atada a un proyecto, con:
   - nombre, un *slug* para la consola (`dev-tms`) y un color;
   - **una cuenta fija**, obligatoria. Solo cuentas de Claude Code en esta spec;
   - modelo y esfuerzo;
   - el rol: el texto que lo define;
   - skills, elegidas entre las que Hangar ya gestiona;
   - directorios habituales, solo como atajo;
   - «en paralelo: N», que se guarda ya y se usa en la spec 4.
2. **La pantalla «Agentes»**: lista y editor para crear, editar, duplicar y borrar fichas.
3. **Abrir «agente + directorio» desde Hangar**:
   - en «Nuevo terminal», un interruptor *Cuenta | Agente*. Con *Agente*, la cuenta la pone la ficha y no se puede cambiar;
   - en la paleta (`JumpPalette`), «Abrir agente…»;
   - **cualquier directorio**, no solo los proyectos de Hangar: hay un destino nuevo, `directory`.
4. **Dónde trabaja**, según lo que encuentre en el directorio:

   | Directorio | Opciones | Por defecto |
   |---|---|---|
   | Proyecto de Hangar | solo lectura aquí · editar aquí · worktree nuevo | solo lectura |
   | Repo git que Hangar no conoce | solo lectura aquí · editar aquí · «añadir como proyecto» para tener worktree | solo lectura |
   | Subcarpeta de un repo | lo mismo que su repo; el agente se abre en la subcarpeta | solo lectura |
   | Carpeta sin git | solo lectura · editar (pide confirmación, porque no hay worktree ni forma de deshacer) | solo lectura |

   «Solo lectura» es el modo plan que Hangar ya aplica (`providers::Mode::Plan`).
5. **La consola**, con un comando que instala Hangar desde Ajustes (un enlace en `~/.local/bin`):
   - `hangar agents` lista tus agentes;
   - `hangar agent <slug> [dir]` abre el agente **dentro de Hangar**, como un terminal más;
   - `hangar agent <slug> [dir] --here` lo ejecuta **en tu terminal actual**, con la misma cuenta, rol, skills e instrucciones;
   - `--edit` y `--worktree` eligen dónde trabaja; sin ellos, solo lectura.
6. **Se ve en la rejilla y se restaura**: la cabecera del panel muestra el nombre y el color del agente. Al reabrir Hangar, el terminal del agente vuelve con `--resume`, igual que los de cuenta.

7. **Panel «Ahora» en acordeón** (añadido el 22-12-2026), arriba de la pantalla Agentes:
   - **el agente:** cuántas sesiones trabajan, te esperan o están inactivas; la cuota de 5 h de su cuenta, a qué hora se acaba al ritmo actual (`quota::forecast`) y con quién la comparte; tokens de sus sesiones;
   - **sus sesiones:** qué hace ahora (el título que pone Claude Code o su última acción), la pregunta cuando te espera, el lugar (worktree, proyecto o directorio), cuánto lleva, sus tokens y el contexto usado. Las que te esperan, arriba; el agente que tiene alguna se abre solo;
   - **lo último que hizo:** las 8 últimas acciones (leyó, editó, ejecutó, buscó…) y un enlace al terminal.

   Nada pregunta a un modelo: el estado sale del terminal y lo demás del transcript, leído por partes (solo los bytes nuevos). Mirar el panel no gasta cuota.

## No objetivos (otras specs)

- Las reglas fijas y el MCP de Hangar: el agente sin `git push`, sin `glab`/`gh` y sin conectores → **spec 1**. En esta spec, un agente tiene lo mismo que un terminal de su cuenta.
- La memoria por capas → spec 3. Tablero, tarjetas y paralelo → spec 4. Otras máquinas → spec 11.
- Proveedores que no son Claude Code (Codex, opencode…): `--agent`/`--agents` son de Claude Code. Quedan para más adelante.
- Compartir fichas con compañeros: por ahora los agentes son solo tuyos.
- Windows para el comando de consola. Primero macOS y Linux.

## Enfoque

### Datos
- **Tabla nueva `agents`** (migración siguiente): `id`, `slug UNIQUE`, `name`, `color`, `account_id REFERENCES accounts ON DELETE SET NULL`, `model`, `effort`, `role_prompt`, `skills_json`, `dirs_json`, `max_parallel`, `created_at`, `updated_at`.
  - **No se reutiliza `agent_nodes`**: tiene `project_id NOT NULL`, y un agente es global.
  - Si se borra su cuenta, la ficha queda «sin cuenta» y no abre hasta que le pongas otra.
- **`open_terminals`** gana `agent_id` y el destino `directory`. SQLite no permite cambiar un `CHECK`, así que la migración reconstruye la tabla: crear la nueva, copiar y renombrar, como ya se hizo en otras migraciones.

### Lanzar el agente
- Se reutiliza `open_terminal_with` y `terminal_script_full`. El rol va en un archivo propio del terminal que se añade con `--append-system-prompt-file`, junto a las preferencias de idioma que Hangar ya pasa así. El modelo y el esfuerzo van con `--model` y `--effort`, y el nombre con `--name "<Agente> · <directorio>"`. El resto llega por donde ya llega: skills, `--settings`, el MCP del proyecto si lo es, y la cuenta (`CLAUDE_CONFIG_DIR`).
- **Verificación técnica, hecha el 22-12-2026** con Claude Code 2.1.354 y una API simulada en local, sin gastar cuota:
  - con `--agent`, el `prompt` del agente **sustituye** al system prompt de Claude Code: 225 caracteres frente a 7.319 sin él. Se pierden todas sus instrucciones de trabajo;
  - `--append-system-prompt-file` sí se mantiene, tanto con `--agent` como sin él;
  - las herramientas son las mismas en los dos casos (12).

  **Decisión: no se usa `--agent`.** El rol va con `--append-system-prompt-file`, que conserva el comportamiento normal de Claude Code.
- **Destino `directory`**: `resolve_target_with_project` acepta una ruta absoluta. Si la ruta está dentro de un proyecto conocido, toma su contexto (instrucciones, skills, MCP); si no, solo el de la cuenta.
- **Worktree nuevo** (solo en proyectos): se reutiliza `create_worktree_for_project` (`commands/sessions.rs`). El terminal se abre sobre la sesión creada.

### Consola
- El mismo binario de Hangar entiende `agent` y `agents` como argumentos.
- **Hangar abierto, sin `--here`**: el segundo proceso le pasa los argumentos a la instancia que ya corre. Hay que leerlos en el callback de `single_instance`, que hoy los ignora. Hangar abre el terminal y se pone delante.
- **Con `--here`**: modo consola, sin ventana. Lee la base de datos y el vault de credenciales, monta el mismo entorno y comando, y sustituye su proceso por `claude` (`exec`). Funciona aunque Hangar esté cerrado.
- Ajustes › «Instalar comando de consola»: crea o quita el enlace y avisa si `~/.local/bin` no está en el `PATH`.

### Interfaz
- **Pantalla «Agentes»**: entrada propia en el menú.
- **«Nuevo terminal» con el interruptor *Cuenta | Agente*.** Con *Agente* se eligen el agente, el directorio (proyectos, recientes o explorar) y dónde trabaja (tabla de arriba).
- **Chip del agente** en la cabecera del panel y en la rejilla.

## Criterios de aceptación

1. Creo un agente con cuenta, modelo, rol y skills. Al reabrir Hangar sigue igual. El slug es único y válido para la consola.
2. Desde «Nuevo terminal» abro el agente en:
   - un proyecto de Hangar, en solo lectura y en un worktree nuevo;
   - un repo git que no es proyecto;
   - una carpeta sin git, donde editar pide confirmación.

   Las cuatro funcionan con la cuenta del agente, sin dejarme cambiarla.
3. En la sesión, el agente responde con su rol y conserva el system prompt normal de Claude Code.
4. `hangar agent <slug> <dir>`, con Hangar abierto, abre el terminal dentro de Hangar. `--here` lo ejecuta en mi terminal actual, también con Hangar cerrado.
5. Cierro y reabro Hangar: el terminal del agente vuelve con su conversación (`--resume`) y su chip.
6. Si borro la cuenta del agente, la ficha dice «sin cuenta» y no abre. No hay errores escondidos.
7. Los terminales de cuenta de siempre funcionan exactamente igual. Migración probada sobre una copia de la base de datos real.
8. `cargo test` y `npm test` en verde, con tests nuevos de: migración, composición del comando, lectura de argumentos y la regla de dónde trabaja.
9. Rama propia y build local para que lo pruebes antes de fusionar.

## Decisiones

1. El comando de consola se llama `hangar` (`hangar agent dev-tms .`).
2. «Agentes» tiene su propia entrada en el menú.
3. Si no se indica nada, el agente abre en modo plan (solo lectura).

## Cómo quedó implementado (22-12-2026)

- **`--here` con Hangar cerrado:** la consola arranca Hangar en segundo plano (`open -g`) y le pide el comando, que luego ejecuta en tu terminal. No hace falta tenerlo abierto, pero se inicia. Así el comando de Hangar y el de la consola son exactamente el mismo.
- **«Instalar comando de consola»** está en la pantalla Agentes, no en Ajustes: es donde se usa.
- **Cuenta fija en la rejilla:** un terminal de agente no tiene el selector de cuenta, y si la cuenta se queda sin cuota, el aviso dice que espera al reinicio en lugar de ofrecer otra cuenta.
- **Worktree desde una subcarpeta:** se corta el worktree del proyecto y el agente abre en la misma subcarpeta dentro de él.
- **Restaurar:** si la ficha cambió de cuenta desde la última vez, el terminal vuelve como terminal normal de su cuenta, para no perder la conversación.
- **Acordeón:** probado sobre un transcript real de 2,5 M de tokens. El contexto se calcula sobre 1 M cuando el prompt ya pasa de 200 k, porque el transcript no dice qué ventana usa el modelo. En los comandos se muestra la descripción que escribe Claude Code, no el comando entero. No va en la bandeja del menú: queda para otra etapa.
- **Probado** con Hangar dev sobre una copia de la base de datos: migraciones 48 y 49, `hangar agents`, `hangar agent <nombre> <dir>`, errores (agente inexistente, worktree sin proyecto, `--here --worktree`) y el comando de `--here`: modo plan, rol, skill, modelo y nombre de sesión.
