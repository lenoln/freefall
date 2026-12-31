# Freefall for Windows

The Windows client: the shared Rust core (`../core`) plus real Windows
backends. One binary, `freefall-windows`, talks to the brain over the loopback
WebSocket like the macOS app does.

```
freefall-windows [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
                 [--mode dry-run|background|guide] [--private APP | --any-app]
                 [--seconds N] [--ask-parent] [--no-draw]
freefall-windows --live gemini-live:gemini-live-1 [--speak] [--mode ...] [--private APP] [--seconds N]
freefall-windows --fake ...      # fake backends, any OS: nothing captured or touched
```

Dry-run is the default. Full screen is the default capture scope; `--private
APP` (the executable name, e.g. `notepad`) binds the session to the topmost
running instance of that app (pid plus process creation time). Background
mode needs `--private APP`, and then only acts on the bound app, or
`--any-app`: it shares the full screen, opens the app the task needs and acts
only on the app it opened last. The client prints what it shares before the first
frame, and Windows draws its yellow capture border around it while the run
lasts. `--private WindowsTerminal` is refused: its tabs can hold other
programs, so the agent could see or type into the wrong one. Start a shell in
a console window of its own (`conhost.exe powershell`) and name the shell.
A Store app is found by its own executable (`Notepad`, `CalculatorApp`), not by
ApplicationFrameHost, which draws every Store app's frame:
`--private ApplicationFrameHost` is refused for that reason. When no window
matches, the error lists the visible windows it considered (title, executable
file name, and why each did not count); titles can name your files, so edit
them before sharing that list.
Esc twice stops everything.

The model can draw on the screen (`x-draw` in `protocol/freefall-protocol.v1.json`: boxes, arrows, numbered
steps, notes, the written answer), as in the macOS app. Drawing posts no
input, so it works in every mode. One Esc clears the drawings, a click on one
dismisses it, and a right click opens a menu to erase them or turn drawing off for the
run. When the task ends the client stays up to 60 seconds (7 when its output
goes to another program, such as Freefall PT) until the drawings are gone.
`--no-draw` turns it all off. While a confirmation waits for the user nothing is
drawn, and what was on the screen goes away, so no drawing can hide or relabel
the question.

A risky action (a send, a delete, a purchase) needs the user's yes. A run in a
terminal has nobody to ask and denies it. With `--ask-parent` the program that
started the client asks, as Freefall PT does: the client prints
`ask: {"id":..,"kind":"drive"|"consent"|"confirm","text":..,"seconds":..}` on stdout,
reads `ID yes` or `ID no` on stdin and prints `ask-closed: ID` when the
question is over. Only a `yes` for the open question approves. Silence (45 s
for an action, 120 s for the recipients and for Drive), a closed stdin and Esc twice deny.

`--live PROVIDER` starts a spoken conversation instead of one request: the
microphone and the screen stream to that live model until you press Esc twice
or `--seconds` ends (600 by default). It always names the model, so you know
who hears you, and asks for a yes to the microphone of its own, even when the
screen was accepted before. The microphone opens only once the brain says Live
is on, and never when another company answers. The transcript is printed as
`you: ...` and `agent: ...`; `--speak` also plays the model's voice, which
stops when you talk over it. Use headphones if it hears itself: echo
cancellation depends on the sound driver. A brain this client did not start only
accepts the live model in its config (or in `allowed_providers`). To let it act on
an app by voice, add `--private APP`; without it the model sees the screen but gets no
element list.

Command results and replies go to stdout. The exit status is 0 when the task
is done, when you stopped it with Esc twice, or when there was no `--text`
(a connection check); 1 when the brain stopped the task, `--seconds` ran out
first or the run failed (no brain, for one), with the reason on stderr; 2 for bad arguments, including a blank
`--text`. The Linux client (`freefall-linux`) shares this runner.

If every build script fails on Windows with `LNK1104: cannot open file
...build_script_build-*.exe`, the checkout path is too long: files under
`clients\target` add about 130 characters, and the linker cannot open paths
over 260. Clone to a shorter path, or point Cargo at a short folder for the
session:

```powershell
$env:CARGO_TARGET_DIR = "C:\ft"
```

## What each part does

| Part | Windows API | Decisions (tested on any OS) |
|---|---|---|
| Process identity, window list | `OpenProcess` + `GetProcessTimes` (exited processes refused), `EnumWindows`, `IsWindowVisible`, `IsIconic`, `DWMWA_CLOAKED`, `DWMWA_EXTENDED_FRAME_BOUNDS` | `winlist.rs` |
| Capture, full screen | Windows.Graphics.Capture monitor item, D3D11 staging readback, WIC JPEG | `frame.rs` (crop, fit the longer edge to 1920) |
| Capture, Private mode | one capture item per top-level window of the target, composited on black; no window or a failed window capture means no frame; `Frame.owner` is the target | `frame.rs` (composite), `winlist.rs` (paint order) |
| Accessibility | `IUIAutomation`, `ElementFromHandleBuildCache` on the target's windows, one cache request (control view, subtree) | `uia.rs` (`to_ax`, rect mapping, re-locating an element) |
| Secure fields | `IsPassword` cached; the value is never in the cache request and is read afterwards for plain fields only, never for a password field or under one; a password field is never acted on by element | `uia.rs` (`reads_value`, `plan_act`) |
| Act, background | `InvokePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ValuePattern.SetValue`, `SetFocus`; raw lines as messages posted to the target's own windows (`WindowFromPoint` checked against the target; keys go to the target thread's focus window, or, when Windows reports none because the app is in the background, its caret window, active window, then topmost window). The pointer never moves. Shortcuts with modifiers need drive mode. | `uia.rs` (`plan_act`), `background.rs`, `winlist.rs` (`first_window`) |
| Act, drive | `SendInput`, every record tagged `EVENT_TAG` in `dwExtraInfo`; typed text goes one character per call with a 15 ms pause at every length (one burst lost and repeated characters in Windows 11 Notepad, and squeezing long lines down to 6 ms still corrupted 2,000-character runs, public #939); the brain refuses a Drive `type` line over 1,000 characters (about 15 s) and tells the model to split it; before each character after the first, a user key or button press, a scroll, lost hooks, a held modifier or another window in front stops the line and lets go of held keys; refused while the user holds left or right Shift, Ctrl, Alt or Win (keys the agent holds itself are left out); in Private mode every point and press must be on the target's window and keys go out only while it is in front; punctuation through `VkKeyScanExW` on the foreground layout | `keys.rs` (`drive`, `pace_typing`, `modifier_guard`, `require_on_target`) |
| Drawing | one layered, topmost, no-activate window per drawing (`UpdateLayeredWindow`), painted with Direct2D and DirectWrite on its own thread; clicks pass through it except on the ink, label or card, and always in Drive mode. Before anything is drawn, `FindAllBuildCache` for `IsPassword` reads only the frames of password fields in the windows under it (in Private mode only the bound app's); a field there, or a window that cannot be read, refuses the drawing (`draw_secure_field`). Drawings follow their window (`DWMWA_EXTENDED_FRAME_BOUNDS`, 8 times a second) and their element | core `draw/` (placing, pictures, clicks, limits), `winlist.rs` (`under`) |
| Live voice | WASAPI shared mode on the default communications devices, one thread each; Windows converts to and from 24 kHz mono PCM16 (`AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`). A microphone that is unplugged is replaced by the new default one, or ends the conversation. Esc twice, `--seconds`, an error and exit all close both devices | core `live.rs` (chunks, playback queue, transcript), `session.rs` (`start_live`, who may hear) |
| Open an app, folder or link | `ShellExecuteEx` shown without activating it (Drive: in front of the others); the Start menu's apps from the shell's `AppsFolder`; the app's window is then found by its executable or package, and only it gets the input | `open.rs`: a path opens only an existing plain folder on a drive of this computer (never a file, a program or a network path), a link only http, https or a mail draft, and Freefall PT, Windows Terminal and the Store frame host are never acted in |
| Held keys and buttons | what the agent holds (`hold control`, `hold mouse`) is tracked and let go of on Esc twice, takeover, `release all`, a `SendInput` that Windows cuts short (including a character left half typed) and exit; `computer.input.nack` lists what was released | core `plan::Held`, `Input::release_all`; `keys.rs` |
| Esc twice, takeover | `WH_KEYBOARD_LL` and `WH_MOUSE_LL` on their own thread, never swallowing input; the session polls them between brain messages and before every command; if the hook loop fails (`GetMessageW` returns -1) the session stops as if Esc was pressed twice | `hooks.rs`, core `safety.rs`, `session.rs` (`poll_user`) |

Esc twice stops the session in every mode. Takeover (user input interrupting
the agent) applies while commands run or the agent holds a key or button,
and not in background or guide mode, as in the macOS app: the rest of the
batch never runs and held keys are let go.

Esc twice may not reach Freefall while a window running as administrator
has focus: Windows does not pass input meant for an elevated window to a
non-elevated process's hooks. Click a normal window first, or close the
terminal running `freefall-windows`. The client says so before the first frame.

Drive mode uses the user's own mouse and keyboard, so `freefall-windows` runs
`--mode drive` only with `--ask-parent`: the program that started it answers a
question of kind `drive` on every run, `--yes` does not cover it, and the brain
must be the one that program started. Without `--private` it reaches every app
(there is no `--any-app` to add), except the window that shows the agent's
questions: no click or key goes to it. `open` brings the app to the front. Each
0.3 s the client reports which element has the keyboard (role, name and the
dialog around it, never a value, nothing for a password field), so the safety
gate knows whether a Space or a Return lands in a text field or on a button.
After a yes, the action waits until the user's hand is off the mouse. The user's
own input while a command runs stops the task. Tested with fakes on any OS and,
on the Windows runner's desktop, by `tests/e2e_windows.rs`.

The session sends `platform: "windows"` in `session.create`, so the brain plans
ctrl shortcuts (`cmd` is the Windows key there), the safety gate confirms
Shift+Delete and checks other combos for risk, and typed text goes through
the Windows shell deny rules.

Coordinates: the client is per-monitor DPI aware (v2), so global points are
physical pixels and every display reports scale 1. Full-screen capture uses
the primary monitor (display 1). At startup, `--private APP` picks the monitor
showing the largest part of the app's topmost visible window. It stays on
that monitor for the session. If you move the app to another monitor, start
a new session there.

## Tests

```
make test-windows      # every decision above, on any OS
make check-windows     # the real backends type-check for x86_64-pc-windows-msvc, warnings denied
make test-clients      # plus the real brain: tests/brain_platform.rs checks ctrl is planned for this client
```

`tests/e2e_windows.rs` runs on a real Windows desktop only (the
`windows-latest` CI job sets `FREEFALL_WINDOWS_E2E=1`): it starts the brain
with a scripted fake model and the fixture app (`src/bin/fixture.rs`: a Name
field, a Password field holding a known secret, a button), binds to the
fixture in Private mode, types into the field and presses the button through
UI Automation, and checks that the fixture saw the press, the secret never
appeared in any tree, every read and frame was the fixture's, a full-screen
frame is a JPEG of the primary display, and the hooks turn the user's Esc
twice into a stop while ignoring the agent's own tagged Esc. It also draws a
box on the screen (visible, no focus taken, clicks inside it go to the app,
gone when cleared), finds the fixture's password field under a drawing, and opens the
microphone and the speaker (a runner without sound devices must say so).
It also runs the client binary the way Freefall PT does: a press on "Delete
notes" that the user approves reaches the fixture, the same press denied does
not, and "open Notepad" opens Notepad.

## Windows CI coverage

The [CI workflow](../../.github/workflows/ci.yml) runs Clippy and the Rust
client tests on a Windows runner, then the desktop end-to-end tests against
the fixture app: capture, UI Automation and the hooks. The separate `msi` job
builds the installer, then installs, checks and removes it.

Try the release on your own setup and report differences, especially for
particular apps, Windows versions and display configurations.

## Packaging

`packaging/build-msi.ps1` builds `Freefall-<version>-x64.msi` (WiX 5, pinned):
the release client in `bin\` (added to PATH), the python.org Windows
embeddable Python in `brain\python\` (version and SHA-256 pinned in the
script), the brain and its dependencies next to it, `freefall-brain.cmd`
to start it on loopback, and `freefall.cmd`, the Start menu entry. Only
`bin\` goes on PATH, so `bin\freefall-brain.cmd` runs the brain launcher one
folder up: `freefall-brain.cmd` (arguments pass through, e.g. `--port 8799`)
and `freefall-windows` both work by name in a new terminal (public #1105).

- **Started by hand.** `freefall-windows` run from a terminal, without
  `--fake`, starts the bundled brain itself when nothing listens at `--brain`
  (public #1213: it used to stop at "connection refused"). It finds the brain
  one folder above its own `bin\` (`brain\python\python.exe`), runs it the
  way `freefall-brain.cmd` does on the `--brain` port, waits up to a minute
  for it to listen, prints its notes (a missing model key, for one), and
  stops it when the run ends; the brain also exits when the client's pipe to
  it closes. If the brain exits before it listens, never listens, or dies
  during the run, the error ends with the brain's own output, one `brain:`
  line each. `--fake` never starts one (it is the Start menu entry's check),
  and a client outside an install adds how to start a brain to "cannot reach
  the brain".

- **The brain proves it is ours.** A brain the client or the Start menu entry
  starts gets a fresh 32-byte owner token in `FREEFALL_OWNER_TOKEN` (the
  entry makes it with the bundled Python). Every client run sends a fresh
  nonce and HMAC-SHA256(token, "freefall owner app\n" + nonce) in
  `session.create` and needs HMAC-SHA256(token, "freefall owner brain\n" +
  nonce) back in `session.created`: the Mac app's handshake. Until then the
  client acts on nothing the brain sends (no command, element table or
  confirmation reply), and without it the run stops with "brain not
  verified" before any frame. The token never crosses the socket. If another
  program (not a Freefall brain) holds the asked port, the client starts its
  brain on the next free one, up to 10 ports on. A brain started by hand
  (`freefall-brain.cmd`, no token) is used as it is, and the run prints
  "brain not verified: this launch did not start the brain".

- **A second launch.** A brain started with a token serves only the
  Freefall that started it. A second Start menu launch, or
  `freefall-windows` in a terminal, while that brain runs is refused by
  it: the client says "another Freefall is running ... Close that Freefall
  first (on Windows, the "Freefall brain" window on the taskbar)" and exits
  3, and the Start menu entry prints "Freefall is already running" at once
  instead of waiting a minute for a second brain that cannot get the port.
  If the first launch's brain window was closed, `freefall-windows` starts
  its own brain with a fresh token.

- **Keys and hosted services.** The brain the client or the Start menu entry
  starts keeps the keys set in the shell (that is where the planner's key
  lives on Windows), but runs with `serve --only-named-hosted`: the safety
  check and speech-to-text use a hosted model only when you named one
  (`decider` / `stt` in the brain's config file, `FREEFALL_DECIDER` /
  `FREEFALL_STT`, or `--decider` / `--stt` to `freefall-brain.cmd`).
  Otherwise the safety check is the offline `local` checker and push to talk
  is off, even with `OPENAI_API_KEY` set, and the brain prints a `note:`
  saying so (public #1250). Every run then prints which hosted services the
  brain sends the screen, text or audio to, from its `session.created`, for
  example `hosted services the brain sends screen, text or audio to:
  Anthropic (planner)`. A self-hosted server is named when its
  `FREEFALL_<VENDOR>_BASE_URL` in this shell is not loopback; an
  OpenAI-compatible server without one is named as "set in the brain's
  config". `freefall-brain.cmd` run by hand does not add the flag.

- **What a user sees.** The installer shows the license, its progress and a
  last page that says where Freefall was installed and that it is in the
  Start menu (WiX's UI extension, pinned to the WiX version). The Start menu
  entry "Freefall" (all users) runs `freefall.cmd`. It first says that the
  Windows preview plans each task and shows what it would do, and does not
  click or type yet. It starts the brain in its own minimized window through
  `freefall-brain.cmd`, unless a brain already answers. It waits up to a
  minute for the connection check to pass (`freefall-windows --fake` with no
  task: fake backends, so the check installs no input hooks and captures no
  screen), then asks for tasks and runs each one with `freefall-windows` in
  dry-run. `cmd.exe` runs both launchers, so no new program ships for them;
  the build writes them with CRLF line ends. Apps and features lists Freefall
  with links to the project and its issues, and removes it.
- **Package check.** Before installing anything, the `msi` CI job and the
  release job run `scripts/ci/check_msi.py tables` on the built MSI. It reads
  the MSI's own database and fails unless it ships `freefall.cmd`, both
  `freefall-brain.cmd` copies, the client, the brain's `python.exe` and
  `LICENSE.txt`, the Start menu entry running `freefall.cmd`, the PATH entry,
  the setup pages and the upgrade code. The v0.2.0 MSI had no launchers, no
  Start menu entry and no setup pages (public #1440, #1462). The same script
  runs locally with msitools: `python3 scripts/ci/check_msi.py tables <msi>`.
- **No Visual C++ runtime needed.** The client links the C runtime in
  (`+crt-static`): a clean Windows has no Visual C++ runtime, and the
  v0.2.0 client needed `VCRUNTIME140.dll`. The CI runners have that runtime,
  so the build checks the client's imports (`check_msi.py imports`) instead.
- **Install check.** The `msi` CI job and the release job run
  `packaging/check-msi.ps1` on the runner after the build. It installs the
  MSI silently and checks the Apps and features entry (name, version,
  publisher, uninstall command), the Start menu entry and its target, the
  installed files, that the installed brain imports, and, with the PATH a
  new terminal gets, that `freefall-brain.cmd` and `freefall-windows` are
  found by name and the brain starts by name. Then it uninstalls
  and checks that the entry, the Start menu entry and the folder are gone.

- **Signed Python.** Windows Smart App Control, which runs only signed or
  reputable code, blocked the unsigned `_asyncio.pyd` and `_overlapped.pyd` of
  the earlier standalone CPython, so the brain could not start (public #810).
  python.org's embeddable Python is signed, and the build fails unless every
  `.exe`, `.dll` and `.pyd` in it has a valid signature from an exact,
  expected signer, matched by certificate thumbprint and common name: the
  Python Software Foundation for everything except `vcruntime140.dll` and
  `vcruntime140_1.dll`, which are Microsoft's: their own signature ("Microsoft
  Windows Software Compatibility Publisher"), or the Windows system catalog's
  ("Microsoft Windows"), which Windows can report instead because it ships the
  same DLLs. The SHA-256 pin on the archive fixes the files themselves. A
  failed check lists every file that did not match.
- **Hash-locked dependencies,** as the macOS DMG does: every dependency is an
  exact pin in `pyproject.toml` (with `pywin32`, mcp's Windows-only
  dependency, under a `sys_platform == 'win32'` marker), installed from
  `scripts/brain-lock-windows.txt` (`python3 scripts/dmg_brain.py lock`
  regenerates it with `uv pip compile --python-platform x86_64-pc-windows-msvc
  --generate-hashes`) with `--require-hashes --no-deps`, wheels only, from
  PyPI only, with `PIP_CONFIG_FILE` set to the null device and no `PIP_*`
  variable from the build machine. The build fails if the lock and the pins
  differ or if pip installed anything that is not an exact pin. The embeddable
  Python has no pip, so a host Python of the same minor version installs into
  its `Lib\site-packages` through a throwaway build venv, and the brain itself
  is built offline (`--no-build-isolation --no-index`) with the locked
  setuptools.
- **Only what the brain runs,** as the macOS DMG does (`PRUNE_SITE` in
  `scripts/dmg_brain.py`). setuptools is left out after the build: its
  unsigned launchers would ship, and its `distutils-precedence.pth` would run
  at every brain start. Of pywin32 only what mcp imports stays: `pywintypes`,
  `win32api`, `win32con` and `win32job` (with `_win32sysloader` and the
  pywintypes DLL). Pythonwin, COM, ISAPI, the service host, the demos, tests,
  headers and the other extension modules are left out. The build, and the
  install check on the installed copy, import these modules and fail if they
  do not load.
- **Still unsigned:** the client and the compiled parts of some dependency
  wheels (cffi, cryptography, msgpack, pillow, pydantic-core, pywin32,
  rpds-py, websockets). The build prints them; Smart App Control judges those
  by reputation.
- **Isolated brain:** `freefall-brain.cmd` runs `python.exe -I -B`, so user
  site-packages, `PYTHONPATH` and `PYTHONUSERBASE` cannot load code into it.
- **No build-machine paths:** the client is built with `--remap-path-prefix`
  for the checkout and the cargo home, pip installs with `--no-compile`,
  `direct_url.json` and the console-script launchers are removed, byte-code is
  compiled once with
  `python -B -m compileall -f -s <stage> -p brain\python --invalidation-mode unchecked-hash`,
  and the build fails if any staged file still names the checkout, the stage
  folder or the cargo home.

It builds a file; it does not sign, upload or publish. The `msi` CI job runs it
on every pull request, with Python 3.13 as the host.

```
pwsh clients/windows/packaging/build-msi.ps1 -HostPython python
```

## Freefall PT (Windows x64)

Abra **Freefall PT** pelo menu Iniciar. A versão avulsa do executável usa a
instalação existente em `C:\Program Files\Freefall` e o .NET Framework 4.8.
Feche o cliente original e a janela Freefall brain antes de começar.

### Pedir por voz na versão 2.9

Fale um pedido, e o Freefall usa o mouse e o teclado para fazer.

1. Abra o **Modo de voz** (Ctrl + Alt + V) ou, com **Executar ações** marcado,
   clique em **Falar e executar**. Deixe **Executar o que eu pedir**.
2. Com a **Voz local** baixada, **Ficar ouvindo** já vem marcado: o microfone
   fica ligado e o Freefall executa um pedido depois do outro, sem clicar.
   Qualquer fala que ele ouvir pode virar uma ação. Para filtrar, marque
   **Exigir “Freefall”** em **IA e configurações → Voz e jogo**. Com **Win + H**
   o microfone é do Windows, que não avisa quando para de ouvir.
3. Leia e marque a autorização, que vale até encerrar a sessão, e clique em
   **Iniciar**.
4. Fale, por exemplo, "Abra o Bloco de Notas e escreva uma lista de compras".
   Logo depois a janela some, o Freefall age na tela, volta, lê o resultado em
   voz alta e espera o próximo pedido.

Na mesma sessão, cada pedido leva até seis anteriores e seus resultados ao
modelo, então dá para continuar: "sugira uma resposta", "digite, mas não
envie", "deixa mais leve", "pode enviar". Essa lista some ao encerrar a sessão.

Com a voz local, a janela que confirma o envio de uma mensagem também aceita
**“aprovar”** ou **“negar”** falados. Outra voz perto do microfone também conta.
Isso vale só para a tecla Enter em um campo identificado como de mensagem e
para um botão chamado Enviar. Se o programa não informa esse nome, ou para
apagar, comprar e tudo o mais, é preciso clicar.

**Para parar, aperte Esc duas vezes.** Ctrl + Alt + V também para. O microfone
então fica desligado até você apertar Ctrl + Alt + V de novo. Se você usar
o mouse ou o teclado enquanto ele executa um comando, a tarefa para e o controle
volta para você. O que já foi feito não é desfeito.

O Win + H é do Windows e não avisa quando falha. Se nada for escrito, teste-o no
Bloco de Notas ou baixe a voz local.

### Executar ações

1. Marque **Executar ações** e escolha como e onde agir. **Mouse e teclado** usa
   os seus, como uma pessoa. **Em segundo plano** deixa os dois livres, mas
   muitos programas não aceitam essa entrada, e atalhos com Ctrl, Alt ou Win não
   funcionam. **Abrir o que for preciso** compartilha a tela inteira. Um
   aplicativo da lista limita a captura e as ações às janelas dele.
2. Escreva ou dite a tarefa, marque a autorização e clique em **Executar**. A
   autorização vale para uma execução e é desmarcada quando o texto muda. Sem
   ela, o Freefall mostra a tarefa e pergunta antes de executar.
3. Na primeira vez, uma janela mostra quem recebe os dados. Nada é enviado
   antes de você aceitar.
4. Ações arriscadas, como enviar, excluir ou comprar, e a tecla Enter em um
   campo de texto abrem uma janela com a ação exata. **Aprovar** executa.
   **Negar**, Esc, fechar a janela ou 45 segundos sem resposta não executam, e a
   tarefa para.

Enquanto **Executar ações** estiver marcado, o topo da janela mostra **MODO
AÇÕES**, e a voz age onde essa opção indicar. Desmarque para voltar à conversa.
Se outro Freefall estiver aberto, a ação usa um cérebro próprio, sem precisar
fechar nada.

As ações usam o modelo configurado no cliente do Freefall, não o escolhido em
**IA e configurações**. Por isso não executam com Ollama ou LM Studio. O Freefall
não age na própria janela dele nem em programas abertos como administrador. Em
jogos, confira antes as regras sobre automação: alguns punem a conta.

### Voz local

O Freefall reconhece português neste computador, sem Win + H.

1. Abra **IA e configurações → Voz e jogo** e clique em **Baixar**. O modelo
   (Parakeet v3, 670 MB) vem do Hugging Face uma única vez e cada arquivo é
   conferido por SHA-256. Fica em `%USERPROFILE%\.freefall\models`. **Remover**
   apaga o modelo.
2. **Ditar** e a opção **Voz local** do **Modo de voz** passam a usar o modelo.
   O microfone abre quando a janela mostra **Microfone ligado** e fecha quando
   a frase termina (1 segundo de silêncio), após 8 segundos sem fala ou ao cancelar.

O áudio é transcrito na memória, no processador, sem usar a placa de vídeo. Não
é gravado nem enviado. O texto segue para o provedor escolhido, como uma
pergunta digitada. O modelo ocupa memória do primeiro uso até fechar o Freefall.
Use fone de ouvido durante o jogo: o som das caixas entra no microfone e pode
virar texto ou atrasar o fim da frase. Se aparecer o aviso do Visual C++,
instale o Visual C++ Redistributable x64 da Microsoft.

### Escolher o microfone e a saída de áudio

Em **IA e configurações → Som**, escolha o microfone da voz local e a saída da
leitura em voz alta. A opção **Padrão do Windows** mostra qual dispositivo o
Windows está usando agora. **Testar** usa o dispositivo escolhido antes de
salvar: o microfone mostra o que ouviu (com a voz local baixada) e a saída fala
uma frase.

- Se o microfone escolhido for desconectado, o Freefall avisa e não abre outro.
- Se a saída escolhida for desconectada, a leitura sai no padrão do Windows.
- O ditado **Win + H** sempre usa o microfone padrão do Windows. O cliente do
  terminal (`--live`) também usa os dispositivos padrão.

### Voz e desempenho do Ollama na versão 2.6

O texto aparece durante a geração. No modo de voz ou com **Ler respostas**
ativado, a leitura começa por frase. A conversa contínua aguarda a última
frase antes de reativar a escuta. Só respostas concluídas entram no histórico.

Em **IA e configurações → Testes**, marque **Carregar os modelos ao abrir
o Freefall com Ollama** e salve para solicitar a carga na próxima abertura.
Essa opção começa desativada e pode aumentar o uso de memória. O indicador
da janela principal consulta os modelos carregados no Ollama enquanto o
aplicativo está ocioso.

Use **Ollama → Testar velocidade** e compare os últimos 50 resultados da
sessão em **Testes → Copiar histórico**. A carga e a geração são informadas
pelo Ollama. O primeiro token mede a espera até o primeiro trecho visível
e inclui a carga quando necessária. Os tempos se sobrepõem. O novo teste
pede uma contagem por extenso em vez da resposta curta da versão anterior.

### Perfis do Ollama

Em **IA e configurações → Seleção de IA**, selecione **Ollama**. Abra a
aba **Ollama**, escolha um perfil e clique em **Salvar**. Os perfis usam os
modelos locais qwen3.5:2b e qwen3.5:9b. Não baixam modelos. Você pode mudar
os dois nomes na aba de seleção antes de salvar.

| Perfil | Conversa | Foto | Thinking | Contexto | Maior lado da foto |
| --- | --- | --- | --- | --- | --- |
| Econômico | 2B | 2B | Desligado | 2048 | 960 px |
| Gamer | 2B | 9B | Desligado | 4096 | 1280 px |
| Qualidade | 9B | 9B | Ligado | 8192 | 1920 px |

Gamer ativa respostas curtas. Os demais perfis desativam essa opção.
Thinking só é enviado a modelos que anunciam essa capacidade. Fotos de
monitor e de voz mantêm a proporção e nunca são ampliadas. Se uma legenda
ficar pequena, aumente o limite da foto. Modelos comprovadamente sem visão
ficam fora da lista de fotos. O Freefall verifica a capacidade de novo no envio.

O seletor ao lado de **Atualizar lista** serve para **Carregar**,
**Descarregar** e **Testar velocidade**. Essas ações são imediatas e afetam
o servidor compartilhado com outros aplicativos. O teste usa uma pergunta
fixa sem tela nem histórico. O tempo inclui a carga do modelo quando necessária.
Após o teste, **Copiar resultado** copia o nome do modelo, os dados de
memória disponíveis, o tempo e a velocidade em uma linha. Para copiar só
as métricas, selecione o texto do resultado e pressione **Ctrl+C**.
O painel consulta o tamanho total por modelo e a parcela na GPU via
`/api/ps`. Atualize a lista para rever esses valores. **Manter (min)**
ajusta o tempo de permanência após a última solicitação (padrão de 5 minutos).
O servidor pode liberar memória antes disso.

### Seleção de IA

1. Abra o Ollama (porta 11434) ou inicie o servidor local na aba Developer
   do LM Studio (porta 1234). Use modelos baixados no computador.
2. Abra **IA e configurações → Seleção de IA**. Escolha um provedor,
   confira a porta e clique em **Atualizar**. A busca usa apenas 127.0.0.1.
3. Escolha o modelo de conversa e um modelo com visão para **Foto**.
   Se deixar o segundo campo vazio, o Freefall usará o primeiro para ambos.
   Clique em **Salvar** e teste primeiro uma pergunta de texto.

No modo local, o Freefall usa a API nativa do Ollama ou a API compatível
com OpenAI do LM Studio, sem chave e sem recorrer ao OpenRouter em caso de falha.
Para analisar a tela, use **Foto**. O cliente original fica indisponível
nesse modo. O ditado **Win + H** ainda pode enviar áudio à Microsoft.
Ao trocar de provedor, abra uma nova conversa se quiser evitar compartilhar
o contexto anterior. As preferências de memória acompanham as perguntas.

Em **Voz e jogo**, ajuste a leitura, o modo Gamer e a exigência de começar
a pergunta com “Freefall”. Essa opção filtra a transcrição durante a sessão.
Em **Memória e uso**, consulte o consumo informado pelo provedor.

### Conversa contínua 2.3

Na janela de voz, marque **Conversa contínua** antes de autorizar. É uma
escolha por sessão, desativada por padrão. A opção **Foto** envia uma nova
captura por pergunta. Falas de terceiros e sons próximos também podem gerar
transcrições, envios e custos. Para testar, comece com **Só texto**.

- **Win + H**. Mantenha o painel do Freefall em primeiro plano. A interface
  solicita o ditado no início e cerca de 1,5 segundo após cada leitura.
  A solicitação depende do foco e da disponibilidade do recurso no Windows.
  Se o painel perder o foco, a retomada pode pausar. Confira o microfone no
  painel do Windows. Caso ele não abra, pressione Win + H manualmente.
- **Voz local**. A próxima
  escuta começa cerca de um segundo após o fim da leitura, inclusive com
  outro aplicativo em foco.
- Para pausar, use **Ctrl + Alt + V** ou o botão da pergunta. Para sair, use
  **Encerrar sessão**. Confira se o ditado do Windows também foi interrompido.
  Erros, falta de resposta falada e tempo de espera esgotado interrompem o
  ciclo. As respostas continuam disponíveis no histórico da conversa.

### Modo de voz

1. Com o campo principal vazio, abra **Modo de voz** ou pressione **Ctrl + Alt + V**.
   O atalho depende de estar disponível no Windows. O modo manual continua
   sem envio automático.
2. Escolha **Só texto** ou **Foto** de um monitor. Foto envia uma imagem
   inteira desse monitor e a pergunta ao provedor selecionado por envio, sem prévia.
   O painel pode aparecer na foto. Oculte dados privados antes de começar.
   Em Só texto, a pergunta pode incluir até seis trocas de contexto.
3. Selecione **Win + H** ou **Voz local**, confira o aviso, marque a
   autorização e clique em **Iniciar**. A autorização vale só nesta sessão.
4. No modo Win + H manual, pressione **Win + H** no painel e fale. O programa não
   controla o microfone do Windows. Pare o ditado no Windows após falar.
   Qualquer texto no campo, inclusive colado ou digitado, dispara o envio
   após três segundos sem edição. Uma pausa longa pode enviar uma frase
   incompleta. No modo local, o reconhecedor sinaliza
   o fim de uma frase antes da contagem. Sem fala, a espera expira.
5. Use **Ctrl + Alt + V** para cancelar durante a contagem, interromper uma
   resposta ou, quando o painel estiver pronto, iniciar outra pergunta.
   A leitura automática requer uma voz portuguesa SAPI instalada.
   Sem a opção contínua, cada pergunta exige uma nova ativação.
6. Use **Encerrar sessão** ou **Esc** com o painel em foco para voltar à
   conversa. Encerrar não desfaz envios já realizados. O histórico segue
   a opção definida na janela principal. Cobranças do provedor podem se aplicar.

### Voz e acesso rápido no modo manual

- Use **Ctrl + Alt + F** para restaurar e focar o Freefall enquanto ele estiver
  aberto e ocioso. A janela indica se outro programa já reservou o atalho.
  O atalho não inicia a gravação nem o compartilhamento.
- **Flutuante** mostra uma barra móvel com Abrir, Ditar e Ouvir. Pode ficar
  atrás de jogos em tela cheia exclusiva. Prefira janela sem bordas.
- **Ditar** reconhece uma frase com o microfone padrão e a voz local. Sem o
  modelo baixado, tenta o reconhecedor antigo do Windows em português.
  Revise a transcrição e envie com Ctrl + Enter. **Cancelar** interrompe.
  Sem nenhum dos dois, use **Win + H** no campo de mensagem
  com teclado português. O ditado do Windows pode enviar áudio à Microsoft.
- **Ouvir** lê a última resposta. **Ler respostas** ativa a leitura automática
  nesta sessão. **Silenciar** para a reprodução. É preciso ter uma voz em
  português compatível com System.Speech instalada no Windows.

### Seleção de monitor

Ative **Analisar tela** e escolha a origem antes de autorizar.

- **Freefall** mantém o fluxo original do cliente na tela principal.
- **Foto** captura um único monitor em Windows 10 (1703 ou superior) ou 11.
  A prévia mostra a imagem local. Confira a tela e confirme o envio ao
  provedor selecionado, ou cancele. A pergunta, as preferências e o JPEG seguem para o modelo,
  sem o histórico. A imagem não é gravada no histórico. Proteções do Windows
  ou do jogo podem deixar a captura preta. A troca de monitor exige nova
  autorização e o modelo pode cobrar pelo uso de imagem.

### Conversas

- **Só texto** é o modo inicial. Escreva e clique em **Enviar** ou use
  Ctrl + Enter. A interface envia a pergunta e até seis pares de perguntas
  e respostas anteriores, inclusive descrições da tela, pelo Python integrado ao Freefall para o
  provedor selecionado. O OpenRouter usa OPENROUTER_API_KEY.
  As respostas de análises anteriores são identificadas e numeradas no contexto.
  Perguntas de acompanhamento usam a descrição em texto, sem reenviar a imagem.
  Esse modo não captura a tela. O provedor pode cobrar pelo uso.
- Para analisar o que está visível, marque **Analisar tela**, oculte dados
  sensíveis, autorize e clique em **Analisar tela**. O cliente original faz
  uma tarefa independente em simulação com o provedor configurado. A tela
  inteira, a tarefa e o texto dos aplicativos podem ser enviados. A janela
  minimiza e volta ao modo de texto com a resposta.
- **Parar** interrompe a execução local. Durante a captura, Esc duas vezes
  também interrompe. Dados já enviados podem ter gerado custos.
- **Salvar neste computador** começa marcado. Desmarque antes do primeiro
  envio de uma nova conversa para mantê-la apenas na memória. Trocar de
  conversa ou fechar a janela descarta a conversa temporária.
- As conversas salvas ficam em `%LOCALAPPDATA%\FreefallPT\Conversas`.
  A interface protege o texto com DPAPI da conta atual do Windows. Outros
  programas executados pela mesma conta também podem descriptografá-lo.
  O histórico inclui perguntas e respostas de tarefas bem-sucedidas,
  inclusive descrições da tela. A interface não arquiva imagens.
- Selecione uma conversa na lateral para continuar. **Nova conversa** abre uma
  conversa vazia. **Excluir conversa** remove o arquivo local após confirmação.
  Isso não apaga dados que os provedores tenham recebido.
- A resposta aparece na conversa enquanto o modelo escreve. A formatação é
  aplicada quando ela termina. Isso vale para Ollama, LM Studio e OpenRouter.
- O Python que consulta os modelos abre com a janela e atende todas as
  perguntas. Só abre conexões quando você envia algo. **Parar** encerra esse
  processo e abre outro.
- A interface formata títulos, negrito, itálico, marcadores e código nas
  respostas. O código exibido não é executado.

Quando um destinatário
ainda não foi autorizado, use o atalho original **Freefall** para conferir os
destinatários e consentir no terminal. Feche as duas janelas antes de voltar.
O botão de autorização da interface não substitui a autorização do cliente.

The Windows MSI build compiles gui/Freefall.cs, gui/Assistant.cs, gui/Conversation.cs, gui/VoiceSession.cs, gui/Settings.cs, gui/LocalVoice.cs, gui/Sound.cs and gui/Actions.cs with the .NET Framework compiler.
Smoke.cs is test-only and runs a fake subprocess without capturing a desktop.
bench/Bench.cs times a question until its first text is on screen, against a fake local model.
