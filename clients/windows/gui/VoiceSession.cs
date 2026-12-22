using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Text.RegularExpressions;
using System.Windows.Forms;

internal sealed partial class Freefall
{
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
        if (session != null || active != null || recording || reviewing || !Enabled) return;
        if (task.TextLength > 0) {
            MessageBox.Show(this, "Envie ou limpe a mensagem atual antes de iniciar o modo de voz.");
            return;
        }
        Silence();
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

    sealed partial class VoicePanel : Form
    {
        enum Phase { Setup, Ready, Listening, Waiting, Sending, Speaking, Closed }
        readonly Freefall host;
        Func<string, Bitmap> captureImage = Snapshot;
        Func<byte[], VoicePanel, string, System.Threading.Tasks.Task> transmit;
        const int DelayMs = 3000;
        readonly Label status = new Label(), details = new Label();
        readonly ComboBox source = new ComboBox(), input = new ComboBox();
        readonly TextBox words = new TextBox();
        readonly Button action = new Button(), end = new Button();
        readonly Timer timer = new Timer { Interval = 150 };
        readonly System.Diagnostics.Stopwatch elapsed = new System.Diagnostics.Stopwatch();
        Phase phase;
        int generation;
        MonitorChoice target;
        bool local;
        bool read = true;
        readonly CheckBox agree = new CheckBox();
        readonly Label keyLabel = new Label();

        public VoicePanel(Freefall owner)
        {
            host = owner;
            transmit = owner.Chat;
            Text = "Freefall PT 2.2   •   Voz";
            Font = owner.Font;
            StartPosition = FormStartPosition.CenterScreen;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MinimizeBox = MaximizeBox = false;
            TopMost = true;
            KeyPreview = true;
            BackColor = Night;
            ForeColor = Color.White;
            ClientSize = new Size(484, 408);
            Add(status, "Conversa por voz", 18, 14, 448, 30);
            status.Font = owner.bold;
            Add(source, "", 18, 52, 448, 30);
            source.DropDownStyle = input.DropDownStyle = ComboBoxStyle.DropDownList;
            source.AccessibleName = "Compartilhamento";
            source.Items.Add("Só texto • sem captura");
            foreach (Screen display in Screen.AllScreens) {
                var choice = new MonitorChoice(display.DeviceName, display.Primary);
                source.Items.Add(choice);
                if (owner.screen.Checked && (owner.SelectedMonitor() == null ? display.Primary :
                    owner.SelectedMonitor().device == display.DeviceName)) source.SelectedItem = choice;
            }
            if (source.SelectedIndex < 0) source.SelectedIndex = 0;
            Add(input, "", 18, 94, 448, 30);
            input.AccessibleName = "Entrada de voz";
            input.Items.Add("Win + H • ditado do Windows");
            input.Items.Add("Microfone local • uma frase por vez");
            input.SelectedIndex = 0;
            Add(details, "", 18, 136, 448, 130);
            details.ForeColor = Mist;
            Add(agree, "", 18, 266, 448, 68);

            words.Multiline = true;
            words.MaxLength = 4000;
            words.ScrollBars = ScrollBars.Vertical;
            words.AccessibleName = "Pergunta com envio automático";
            Add(keyLabel, owner.voiceKeyRegistered ? "Ctrl + Alt + V para iniciar ou parar uma pergunta" :
                "Atalho indisponível • use os botões", 18, 342, 448, 26);
            keyLabel.ForeColor = Mist;
            Add(action, "Iniciar", 18, 364, 216, 38);
            Add(end, "Fechar", 250, 364, 216, 38);
            foreach (var button in new Button[] {action, end}) {
                button.FlatStyle = FlatStyle.Flat;
                button.FlatAppearance.BorderSize = 0;
                button.BackColor = button == action ? Teal : Color.FromArgb(61, 79, 101);
                button.ForeColor = Color.White;
            }
            action.Enabled = false;
            source.SelectedIndexChanged += delegate { ExplainSession(); };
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

        void ExplainSession()
        {
            agree.Checked = false;
            agree.Text = source.SelectedIndex == 0 ?
                "Autorizo o envio automático das perguntas e até seis trocas anteriores ao OpenRouter nesta sessão." :
                "Autorizo o envio automático de uma foto do monitor escolhido e da pergunta ao OpenRouter a cada envio, sem prévia, até encerrar.";
            details.Text = (input.SelectedIndex == 0 ?
                "Use Win + H. A Microsoft pode receber áudio. Qualquer texto digitado, colado ou ditado será enviado após 3 segundos sem edição. Pare o ditado pelo Windows." :
                "O microfone local ouve uma frase por pergunta. Ao reconhecer a fala, aguarda 3 segundos antes do envio.") +
                " As respostas serão lidas em voz alta. Pode haver cobrança." +
                (host.save.Checked ? " O histórico local guarda o texto." : " Conversa temporária.");
        }

        void Authorize()
        {
            if (phase != Phase.Setup || !agree.Checked) return;
            target = source.SelectedItem as MonitorChoice;
            local = input.SelectedIndex == 1;
            source.Visible = input.Visible = agree.Visible = false;
            Add(words, "", 18, 84, 448, 88);
            details.SetBounds(18, 46, 448, 34);
            keyLabel.Top = 182;
            end.Text = "Encerrar sessão";
            end.Top = action.Top = 214;
            ClientSize = new Size(484, 268);
            var area = Screen.FromControl(this).WorkingArea;
            Location = new Point(area.Right - Width - 20, area.Top + 24);
            details.Text = target == null ? "Somente texto • sem captura" : "Foto automática por envio • " + target.device;
            phase = Phase.Ready;
            Toggle();
        }

        public void Toggle()
        {
            if (phase == Phase.Closed || !Enabled) return;
            Activate();
            if (phase == Phase.Setup) return;
            if (phase != Phase.Ready) { CancelTurn(); return; }
            if (host.active != null) return;
            int turn = ++generation;
            words.Clear();
            phase = Phase.Listening;
            action.Text = "Cancelar pergunta";
            words.ReadOnly = local;
            status.ForeColor = Color.Salmon;
            elapsed.Restart();
            timer.Start();
            if (!local) {
                status.Text = "Pressione Win + H e fale • envio automático";
                words.Focus();
                return;
            }
            status.Text = "● Microfone ligado • fale uma frase";
            try {
                if (host.speech == null) host.speech = CreateSpeech();
                host.speech.StartDictation(delegate(string text) {
                    if (generation != turn || phase != Phase.Listening) return;
                    if (String.IsNullOrWhiteSpace(text)) { Ready("Não ouvi a pergunta. Tente de novo."); return; }
                    words.Text = text;
                    Changed();
                });
            } catch {
                Ready("Ditado local indisponível. Use Win + H.");
                words.Text = "Encerre a sessão e selecione Win + H na próxima abertura.";
            }
        }

        void Changed()
        {
            phase = String.IsNullOrWhiteSpace(words.Text) ? Phase.Listening : Phase.Waiting;
            elapsed.Restart();
            TickSession();
        }

        void TickSession()
        {
            if (phase == Phase.Listening) {
                if (elapsed.ElapsedMilliseconds >= 60000) CancelTurn();
                else if (!local) status.Text = "Pressione Win + H e fale • envio automático";
                return;
            }
            if (phase != Phase.Waiting) return;
            int remaining = DelayMs / 1000 - (int)(elapsed.ElapsedMilliseconds / 1000);
            if (remaining > 0) {
                status.Text = "Envio em " + remaining + " s • Esc encerra a sessão";
                return;
            }
            Submit();
        }

        async void Submit()
        {
            if (phase != Phase.Waiting || host.active != null || !Visible || WindowState == FormWindowState.Minimized) { CancelTurn(); return; }
            string text = words.Text.Trim();
            if (text.Length == 0 || text.Length > 4000) { Ready("Confira o tamanho da pergunta."); return; }
            int turn = generation;
            phase = Phase.Sending;
            timer.Stop();
            words.ReadOnly = true;
            status.Text = target == null ? "Enviando texto…" : "● Capturando " + target.device;
            byte[] photo = null;
            if (target != null) {
                await System.Threading.Tasks.Task.Delay(300);
                if (turn != generation || phase != Phase.Sending) return;
                try {
                    using (var bitmap = captureImage(target.device))
                    using (var stream = new MemoryStream()) {
                        bitmap.Save(stream, ImageFormat.Jpeg);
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

        public bool CanSend(bool withPhoto)
        {
            return phase == Phase.Sending && Visible && (target != null) == withPhoto;
        }

        public void Result(string answer, bool ok)
        {
            if (phase != Phase.Sending) return;
            words.Text = answer;
            if (!ok || !read) { Ready(ok ? "Resposta pronta" : "Confira o aviso abaixo"); return; }
            phase = Phase.Speaking;
            status.ForeColor = Color.Aquamarine;
            status.Text = "Lendo a resposta";
            action.Text = "Silenciar";
            int turn = generation;
            try {
                if (host.speech == null) host.speech = CreateSpeech();
                host.speech.Read(Regex.Replace(answer, @"[`*#]", ""), delegate {
                    if (generation == turn && phase == Phase.Speaking) Ready("Pronto para outra pergunta");
                });
            } catch {
                read = false;
                Ready("Voz em português indisponível • veja o texto");
            }
        }

        void Ready(string text)
        {
            timer.Stop();
            phase = Phase.Ready;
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
