using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Text.RegularExpressions;
using System.Windows.Forms;

internal sealed partial class Freefall
{
    static string WakeQuestion(string text)
    {
        var match = Regex.Match(text, @"^free\s*fall\b[\s,.:;!?-]+(.+)$",
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant | RegexOptions.Singleline);
        return match.Success ? match.Groups[1].Value.Trim() : "";
    }

    const int VoiceKey = 211;
    readonly Button voiceMode = new Button();
    bool voiceKeyRegistered;
    VoicePanel session;

    void SetupSession()
    {
        Place(voiceMode, "Modo de voz", 16, 122, 196, 38);
        voiceMode.Parent = reset.Parent;
        voiceMode.FlatStyle = FlatStyle.Flat;
        voiceMode.FlatAppearance.BorderSize = 0;
        voiceMode.BackColor = Color.FromArgb(50, 76, 91);
        voiceMode.ForeColor = Color.White;
        voiceMode.Font = tag;
        voiceMode.Click += delegate { StartSession(); };
        Shown += delegate {
            if (Environment.OSVersion.Platform == PlatformID.Win32NT)
                voiceKeyRegistered = RegisterHotKey(Handle, VoiceKey, 0x4003, (uint)Keys.V);
            if (voiceKeyRegistered) voiceMode.Text = "Voz   •   Ctrl + Alt + V";
        };
        FormClosed += delegate {
            if (voiceKeyRegistered) UnregisterHotKey(Handle, VoiceKey);
            if (session != null) session.Close();
        };
    }

    void StartSession()
    {
        if (!prefs.Valid() || session != null || active != null || recording || reviewing || !Enabled) return;
        if (task.TextLength > 0) {
            MessageBox.Show(this, "Envie ou limpe a mensagem atual antes de iniciar o modo de voz.");
            return;
        }
        Silence();
        if (LocalVoiceReady) {
            // Loads the model while the person reads the authorization.
            try {
                if (speech == null) speech = CreateSpeech();
                speech.Warm();
            } catch (Exception) { /* Reported when the microphone starts. */ }
        }
        var panel = new VoicePanel(this);
        session = panel;
        floating.Checked = false;
        consent.Checked = false;
        Hide();
        panel.FormClosed += delegate {
            session = null;
            if (!IsDisposed && !Disposing) {
                screen.Checked = false;
                Show();
                BringChat();
                UpdateButtons();
            }
        };
        panel.Show();
    }

    // Voice acts where "Executar ações" points to when it is on, else in any
    // app with the mouse and the keyboard.
    string VoiceWay()
    {
        bool chosen = act.Checked && SelectedTarget() != null;
        return (!act.Checked || RealInput ? "mouse e teclado" : "em segundo plano") +
            (chosen && SelectedTarget().name != null ? " • só " + SelectedTarget().name : "");
    }

    string VoiceConsent()
    {
        string one = act.Checked && SelectedTarget() != null ? SelectedTarget().name : null;
        return "Autorizo o Freefall a " + (!act.Checked || RealInput ? "usar o mouse e o teclado" : "agir em segundo plano") +
            " para fazer o que eu disser nesta sessão, compartilhando " +
            (one == null ? "a tela inteira" : "só as janelas de " + one) + ", o pedido e até seis pedidos anteriores desta sessão com o modelo.";
    }

    sealed partial class VoicePanel : Form
    {
        enum Phase { Setup, Ready, Listening, Waiting, Sending, Speaking, Resuming, Closed }
        readonly Freefall host;
        Func<string, Bitmap> captureImage = Snapshot;
        Func<byte[], VoicePanel, string, System.Threading.Tasks.Task> transmit;
        Func<string, VoicePanel, System.Threading.Tasks.Task> perform;
        const int DelayMs = 3000;
        // Windows dictation tells nobody that it failed: say so after this long.
        int SilentMs = 15000;
        bool warned;
        readonly Label status = new Label(), details = new Label();
        readonly ComboBox source = new ComboBox(), input = new ComboBox();
        readonly TextBox words = new TextBox();
        readonly Button action = new Button(), end = new Button();
        readonly Timer timer = new Timer { Interval = 150 };
        readonly System.Diagnostics.Stopwatch elapsed = new System.Diagnostics.Stopwatch();
        Phase phase;
        int generation;
        MonitorChoice target;
        bool local, startPending;
        string asking;
        readonly CheckBox continuous = new CheckBox();
        Func<bool> launchDictation;
        bool read = true;
        readonly CheckBox agree = new CheckBox();
        readonly Label keyLabel = new Label();

        public VoicePanel(Freefall owner)
        {
            host = owner;
            launchDictation = LaunchWindowsDictation;
            transmit = owner.Chat;
            perform = owner.Act;
            Text = "Freefall PT 2.9.3   •   Voz";
            Font = owner.Font;
            StartPosition = FormStartPosition.CenterScreen;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MinimizeBox = MaximizeBox = false;
            TopMost = true;
            KeyPreview = true;
            BackColor = Night;
            ForeColor = Color.White;
            ClientSize = new Size(484, 470);
            Add(status, "Conversa por voz", 18, 14, 448, 30);
            status.Font = owner.bold;
            Add(source, "", 18, 52, 448, 30);
            source.DropDownStyle = input.DropDownStyle = ComboBoxStyle.DropDownList;
            source.AccessibleName = "Compartilhamento";
            source.Items.Add("Executar o que eu pedir • " + owner.VoiceWay());
            source.Items.Add("Só conversar • texto, sem captura");
            foreach (Screen display in Screen.AllScreens) {
                var choice = new MonitorChoice(display.DeviceName, display.Primary);
                source.Items.Add(choice);
                if (owner.screen.Checked && (owner.SelectedMonitor() == null ? display.Primary :
                    owner.SelectedMonitor().device == display.DeviceName)) source.SelectedItem = choice;
            }
            if (source.SelectedIndex < 0) source.SelectedIndex = owner.act.Checked || owner.ModelBlock() == null ? 0 : 1;
            Add(input, "", 18, 94, 448, 30);
            input.AccessibleName = "Entrada de voz";
            input.Items.Add("Win + H • ditado do Windows");
            input.Items.Add(owner.LocalVoiceReady ? "Voz local • reconhecida neste computador" :
                "Microfone local • reconhecedor antigo do Windows");
            input.SelectedIndex = owner.LocalVoiceReady ? 1 : 0;
            Add(continuous, "Conversa contínua • voltar a ouvir após cada resposta", 18, 130, 448, 36);
            continuous.Checked = Acting && owner.LocalVoiceReady;
            continuous.CheckedChanged += delegate { ExplainSession(); };
            Add(details, "", 18, 174, 448, 154);
            details.ForeColor = Mist;
            Add(agree, "", 18, 328, 448, 68);

            words.Multiline = true;
            words.MaxLength = 4000;
            words.ScrollBars = ScrollBars.Vertical;
            words.AccessibleName = "Pergunta com envio automático";
            Add(keyLabel, owner.voiceKeyRegistered ? "Ctrl + Alt + V para iniciar ou parar uma pergunta" :
                "Atalho indisponível • use os botões", 18, 404, 448, 26);
            keyLabel.ForeColor = Mist;
            Add(action, "Iniciar", 18, 426, 216, 38);
            Add(end, "Fechar", 250, 426, 216, 38);
            foreach (var button in new Button[] {action, end}) {
                button.FlatStyle = FlatStyle.Flat;
                button.FlatAppearance.BorderSize = 0;
                button.BackColor = button == action ? Teal : Color.FromArgb(61, 79, 101);
                button.ForeColor = Color.White;
            }
            action.Enabled = false;
            source.SelectedIndexChanged += delegate {
                // Made for this: turn the microphone on once and keep asking.
                continuous.Checked = Acting && host.LocalVoiceReady;
                ExplainSession();
            };
            input.SelectedIndexChanged += delegate { ExplainSession(); };
            agree.CheckedChanged += delegate { action.Enabled = agree.Checked; };
            action.Click += delegate { if (phase == Phase.Setup) Authorize(); else Toggle(); };
            end.Click += delegate { Close(); };
            words.TextChanged += delegate {
                if (!local && (phase == Phase.Listening || phase == Phase.Waiting)) Changed();
            };
            timer.Tick += delegate { TickSession(); };
            KeyDown += delegate(object sender, KeyEventArgs e) {
                if (e.KeyCode == Keys.Escape) { e.SuppressKeyPress = true; Close(); }
            };
            FormClosing += delegate { CancelTurn(); phase = Phase.Closed; timer.Dispose(); };
            ExplainSession();
        }

        void Add(Control c, string text, int x, int y, int w, int h)
        {
            c.Text = text;
            c.SetBounds(x, y, w, h);
            Controls.Add(c);
        }

        protected override void WndProc(ref System.Windows.Forms.Message m)
        {
            // Reauthorize after a display change, even if Windows reuses its name.
            if (m.Msg == 0x007e && target != null && phase != Phase.Closed) {
                CancelTurn();
                BeginInvoke(new Action(Close));
            }
            base.WndProc(ref m);
        }

        // Does what is said, instead of only talking about it.
        bool Acting { get { return source.SelectedIndex == 0; } }

        // One task after the other without a click: the microphone goes back on
        // after each one, also when nobody spoke or a task failed, until the
        // person pauses, presses Esc twice or ends the session.
        bool KeepsListening { get { return Acting && continuous.Checked && (phase == Phase.Setup ? input.SelectedIndex == 1 : local); } }

        // The person stopped the last task: the microphone waits for them.
        public bool Halted;

        // This session's tasks and how they ended, for the next one. Only here.
        public readonly System.Collections.Generic.List<EarlierTask> Earlier = new System.Collections.Generic.List<EarlierTask>();

        // The local microphone can take a spoken answer.
        public bool Hears { get { return local && host.LocalVoiceReady; } }

        void ExplainSession()
        {
            agree.Checked = false;
            string blocked = Acting ? host.ModelBlock() : null;
            agree.Enabled = blocked == null;
            agree.Text = Acting ? host.VoiceConsent() : source.SelectedIndex == 1 ?
                "Autorizo o envio automático das perguntas e até seis trocas anteriores ao OpenRouter nesta sessão." :
                "Autorizo o envio automático de uma foto do monitor escolhido e da pergunta ao OpenRouter a cada envio, sem prévia, até encerrar.";
            continuous.Text = Acting ? "Ficar ouvindo • executa um pedido depois do outro, sem clicar" :
                "Conversa contínua • voltar a ouvir após cada resposta";
            agree.Text = agree.Text.Replace("OpenRouter", host.prefs.Server);
            if (host.prefs.Wake) status.Text = "Inicie cada frase com “Freefall”";
            if (blocked != null) { details.Text = blocked; return; }
            details.Text = (input.SelectedIndex == 0 ?
                "Use Win + H. A Microsoft pode receber áudio. Qualquer texto digitado, colado ou ditado será enviado após 3 segundos sem edição. Pare o ditado pelo Windows." :
                (host.LocalVoiceReady ? "O áudio é transcrito neste computador e não é gravado." :
                    "Para usar a voz local, baixe em IA e configurações, na aba Voz e jogo.") +
                (KeepsListening ? " O microfone fica ligado até você pausar ou encerrar, e qualquer fala que ele ouvir pode virar uma ação." :
                    " O microfone ouve uma frase por pergunta e aguarda 3 segundos antes do envio.")) +
                (KeepsListening ? "" : continuous.Checked ? (input.SelectedIndex == 0 ?
                    " O Freefall acionará Win + H no campo em foco ao iniciar e após a leitura." :
                    " O microfone será reativado automaticamente após cada leitura.") : "") +
                (Acting ? (input.SelectedIndex == 1 && host.LocalVoiceReady ?
                    " Ações arriscadas pedem um clique; enviar mensagem também aceita “aprovar” falado. Para parar" :
                    " Ações arriscadas pedem confirmação na tela. Para parar") + ", aperte Esc duas vezes." : "") +
                " As respostas serão lidas em voz alta. Pode haver cobrança." +
                (host.save.Checked ? " O histórico local guarda o texto." : " Conversa temporária.");
        }

        void Authorize()
        {
            if (phase != Phase.Setup || !agree.Checked) return;
            target = source.SelectedItem as MonitorChoice;
            local = input.SelectedIndex == 1;
            source.Visible = input.Visible = agree.Visible = continuous.Visible = false;
            if (continuous.Checked) Text += " contínua";
            Add(words, "", 18, 84, 448, 88);
            details.SetBounds(18, 46, 448, 34);
            keyLabel.Top = 182;
            end.Text = "Encerrar sessão";
            end.Top = action.Top = 214;
            ClientSize = new Size(484, 268);
            var area = Screen.FromControl(this).WorkingArea;
            Location = new Point(area.Right - Width - 20, area.Top + 24);
            if (host.prefs.Wake) keyLabel.Text = "Comece com “Freefall” • Esc para sair";
            phase = Phase.Ready;
            Toggle();
        }

        string Scope()
        {
            return Acting ? "Executa o que você pedir • " + host.VoiceWay() :
                target == null ? "Somente texto • sem captura" : "Foto automática por envio • " + target.device;
        }

        public void Toggle()
        {
            if (phase == Phase.Closed || !Enabled) return;
            Activate();
            if (phase == Phase.Setup) return;
            if (phase != Phase.Ready) { CancelTurn(); return; }
            if (host.active != null) return;
            BeginTurn();
        }

        // Win+H has no supported completion notification. Request it once per
        // turn, only in our own focused edit control, and never retry blindly.
        [System.Runtime.InteropServices.StructLayout(System.Runtime.InteropServices.LayoutKind.Explicit, Size = 40)]
        struct KeyboardInput
        {
            [System.Runtime.InteropServices.FieldOffset(0)] public uint type;
            [System.Runtime.InteropServices.FieldOffset(8)] public ushort key;
            [System.Runtime.InteropServices.FieldOffset(12)] public uint flags;

            public KeyboardInput(Keys code, bool release) : this()
            {
                type = 1;
                key = (ushort)code;
                flags = release ? 2u : 0u;
                if (code == Keys.LWin) flags |= 1;
            }
        }

        [System.Runtime.InteropServices.DllImport("user32.dll")]
        static extern uint SendInput(uint count, KeyboardInput[] inputs, int size);
        [System.Runtime.InteropServices.DllImport("user32.dll")]
        static extern short GetAsyncKeyState(int key);

        bool LaunchWindowsDictation()
        {
            if (Environment.OSVersion.Platform != PlatformID.Win32NT || IntPtr.Size != 8 ||
                !words.Focused || words.ReadOnly || !Visible || GetForegroundWindow() != Handle) return false;
            foreach (Keys key in new[] { Keys.ShiftKey, Keys.Menu, Keys.ControlKey, Keys.LWin, Keys.RWin, Keys.H })
                if (GetAsyncKeyState((int)key) < 0) return false;
            var keys = new[] { new KeyboardInput(Keys.LWin, false), new KeyboardInput(Keys.H, false),
                new KeyboardInput(Keys.H, true), new KeyboardInput(Keys.LWin, true) };
            if (GetForegroundWindow() != Handle || !words.Focused) return false;
            return SendInput(4, keys, 40) == 4;
        }

        void PlaybackEnded(int turn, bool resume = true)
        {
            if (generation != turn || phase != Phase.Speaking) return;
            if (!continuous.Checked || !resume) { Ready("Pronto para outra pergunta"); return; }
            Again("Retomando em 1 s • Esc encerra a sessão");
        }

        void Again(string text)
        {
            phase = Phase.Resuming;
            status.Text = text;
            action.Text = "Pausar";
            elapsed.Restart();
            timer.Start();
        }

        void BeginTurn()
        {
            if (host.active != null || !Visible || WindowState == FormWindowState.Minimized ||
                (!local && continuous.Checked && !ContainsFocus)) {
                Ready("Pausado • volte ao painel para continuar");
                return;
            }
            int turn = ++generation;
            words.Clear();
            warned = false;
            details.Text = Scope();
            phase = Phase.Listening;
            action.Text = continuous.Checked ? "Pausar" : "Cancelar pergunta";
            words.ReadOnly = local;
            status.ForeColor = Color.Salmon;
            elapsed.Restart();
            timer.Start();
            if (!local) {
                status.Text = continuous.Checked ? "Preparando ditado…" : "Pressione Win + H e fale • envio automático";
                words.Focus();
                startPending = continuous.Checked;
                return;
            }
            status.Text = "● Microfone ligado • fale uma frase";
            try {
                if (host.speech == null) host.speech = host.CreateSpeech();
                host.speech.StartDictation(delegate(string text) {
                    if (generation == turn && phase == Phase.Listening) status.Text = text;
                }, delegate(string text) {
                    if (generation != turn || phase != Phase.Listening) return;
                    if (String.IsNullOrWhiteSpace(text)) {
                        if (KeepsListening && host.speech.Problem == null) { Again("Ouvindo…"); return; }
                        Ready(host.speech.Problem ?? "Não ouvi a pergunta. Tente de novo.");
                        return;
                    }
                    words.Text = text;
                    Changed();
                }, KeepsListening);
            } catch {
                Ready("Ditado local indisponível. Use Win + H.");
                words.Text = "Encerre a sessão e selecione Win + H na próxima abertura.";
            }
        }

        void Changed()
        {
            startPending = false;
            phase = String.IsNullOrWhiteSpace(words.Text) ? Phase.Listening : Phase.Waiting;
            elapsed.Restart();
            TickSession();
        }

        void TickSession()
        {
            if (phase == Phase.Resuming) {
                if (elapsed.ElapsedMilliseconds >= 1000) BeginTurn();
                return;
            }
            if (phase == Phase.Listening) {
                if (elapsed.ElapsedMilliseconds >= 60000 && !KeepsListening) { CancelTurn(); return; }
                if (startPending && elapsed.ElapsedMilliseconds >= 450) {
                    startPending = false;
                    if (!launchDictation()) { Ready("Pausado • selecione Nova pergunta"); return; }
                    status.Text = "Win + H solicitado • confira o microfone";
                }
                if (!local && elapsed.ElapsedMilliseconds >= SilentMs && words.TextLength == 0 && !warned) {
                    warned = true;
                    status.Text = "O Windows não escreveu nada até agora";
                    details.Text = host.LocalVoiceReady ? "Encerre a sessão e escolha Voz local na próxima, em vez de Win + H." :
                        "Teste o Win + H no Bloco de Notas ou baixe a voz local em IA e configurações, na aba Voz e jogo.";
                }
                return;
            }
            if (phase != Phase.Waiting) return;
            int remaining = (int)Math.Ceiling(((KeepsListening ? DelayMs / 2 : DelayMs) - elapsed.ElapsedMilliseconds) / 1000.0);
            if (remaining > 0) {
                status.Text = (Acting ? "Execução em " : "Envio em ") + remaining + " s • Esc encerra a sessão";
                return;
            }
            Submit();
        }

        async void Submit()
        {
            if (phase != Phase.Waiting || host.active != null || !Visible || WindowState == FormWindowState.Minimized) { CancelTurn(); return; }
            string text = words.Text.Trim();
            if (host.prefs.Wake) {
                text = WakeQuestion(text);
                if (text.Length == 0) {
                    if (KeepsListening) { Again("Comece com “Freefall”. Nada foi executado."); return; }
                    Ready("Diga Freefall antes da pergunta. Nada enviado.");
                    return;
                }
            }
            if (text.Length == 0 || text.Length > 4000) { Ready("Confira o tamanho da pergunta."); return; }
            int turn = generation;
            Halted = false;
            phase = Phase.Sending;
            timer.Stop();
            words.ReadOnly = true;
            action.Focus();
            if (Acting) {
                // Out of the way of the pointer and of the shared screen.
                status.Text = "Executando…";
                Hide();
                asking = text;
                try { await perform(text, this); }
                finally { Back(); }
                if (phase == Phase.Sending) Ready("Nada foi executado. Tente de novo.");
                return;
            }
            status.Text = target == null ? "Enviando texto…" : "● Capturando " + target.device;
            byte[] photo = null;
            if (target != null) {
                await System.Threading.Tasks.Task.Delay(300);
                if (turn != generation || phase != Phase.Sending) return;
                try {
                    using (var bitmap = captureImage(target.device))
                    using (var stream = new MemoryStream()) {
                        WritePhoto(bitmap, stream, host.prefs.PhotoLimit);
                        photo = stream.ToArray();
                    }
                } catch {
                    Ready("Falha na captura. Nada foi enviado.");
                    return;
                }
                status.Text = "● Enviando foto e pergunta…";
            }
            await transmit(photo, this, text);
        }

        // The task ended, however it did: the person sees the panel again.
        void Back()
        {
            if (phase == Phase.Closed || IsDisposed || Visible) return;
            Show();
            Activate();
        }

        public bool CanAct { get { return phase == Phase.Sending && Acting; } }

        public bool CanSend(bool withPhoto)
        {
            return phase == Phase.Sending && Visible && (target != null) == withPhoto;
        }

        public bool ReadEnabled { get { return read; } }
        public void BeginResponse() { words.Clear(); }
        public void Partial(string text)
        {
            if (phase != Phase.Sending) return;
            status.Text = "Recebendo resposta…";
            words.AppendText(text);
        }

        public void Result(string answer, bool ok)
        {
            if (phase != Phase.Sending) return;
            if (Acting) {
                Earlier.Add(new EarlierTask { request = Clip(asking ?? "", 1000), result = Clip(answer, 1000) });
                if (Earlier.Count > 6) Earlier.RemoveAt(0);
            }
            Back();
            words.Text = answer;
            // Eyes are on the other window: what stopped an action is read too,
            // but only "Ficar ouvindo" turns the microphone on again after it.
            bool resume = ok || KeepsListening && !Halted;
            if (!read && KeepsListening && resume) { Again("Retomando em 1 s • veja o texto"); return; }
            if (!ok && !Acting || !read) { Ready(ok ? "Resposta pronta" : "Confira o aviso abaixo"); return; }
            phase = Phase.Speaking;
            status.ForeColor = Color.Aquamarine;
            status.Text = "Lendo a resposta";
            action.Text = "Silenciar";
            int turn = generation;
            if (host.narration != null) {
                host.narration.Finish(delegate(bool success) {
                    if (success) PlaybackEnded(turn);
                    else { read = false; Ready("Leitura indisponível • veja o texto"); }
                });
                return;
            }
            try {
                if (host.speech == null) host.speech = host.CreateSpeech();
                host.speech.Read(Regex.Replace(answer, @"[`*#]", ""), delegate {
                    PlaybackEnded(turn, resume);
                });
            } catch {
                read = false;
                if (KeepsListening && resume) { Again("Voz em português indisponível • veja o texto"); return; }
                Ready("Voz em português indisponível • veja o texto");
            }
        }

        void Ready(string text)
        {
            timer.Stop();
            phase = Phase.Ready;
            startPending = false;
            words.ReadOnly = true;
            status.Text = text;
            status.ForeColor = Color.Aquamarine;
            action.Text = "Nova pergunta";
        }

        void CancelTurn()
        {
            generation++;
            var previous = phase;
            Ready("Pergunta encerrada");
            if (previous == Phase.Listening && local && host.speech != null) host.speech.StopDictation();
            if (previous == Phase.Speaking) host.Silence();
            if (previous == Phase.Sending && host.active != null) host.StopClient();
        }
    }
}
