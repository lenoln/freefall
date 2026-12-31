using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Text.RegularExpressions;
using System.Windows.Forms;
using System.Speech.Recognition;
using System.Speech.Synthesis;

internal sealed partial class Freefall
{
    readonly Button dictate = new Button(), listen = new Button();
    readonly CheckBox autoRead = new CheckBox(), floating = new CheckBox();
    readonly ComboBox displays = new ComboBox();
    readonly Label shortcut = new Label();
    Form palette;
    Button paletteMic, paletteRead;
    bool hotkey, recording, speaking;
    ISpeech speech;
    const int HotkeyId = 210;
    const string DefaultConsent = "Autorizo compartilhar a tela inteira, a tarefa e o texto dos aplicativos com o provedor nesta execução. Pode haver cobrança.";
    const string MonitorConsent = "Quero revisar uma captura deste monitor antes de enviar a imagem e a pergunta ao OpenRouter. Pode haver cobrança.";

    [DllImport("user32.dll")]
    static extern bool RegisterHotKey(IntPtr hwnd, int id, uint modifiers, uint key);
    [DllImport("user32.dll")]
    static extern bool UnregisterHotKey(IntPtr hwnd, int id);

    void SetupAssistant()
    {
        Place(dictate, "Ditar", 254, 568, 96, 40);
        Place(listen, "Ouvir", 360, 568, 100, 40);
        Place(autoRead, "Ler respostas", 474, 573, 140, 32);
        Place(floating, "Flutuante", 564, 16, 122, 32);
        Place(shortcut, "Ctrl + Enter envia", 576, 388, 336, 30);
        shortcut.TextAlign = ContentAlignment.MiddleRight;
        shortcut.Anchor = AnchorStyles.Bottom | AnchorStyles.Right;
        foreach (var b in new Button[] { dictate, listen }) {
            b.FlatStyle = FlatStyle.Flat;
            b.FlatAppearance.BorderSize = 0;
            b.BackColor = Color.FromArgb(210, 234, 232);
            b.ForeColor = Teal;
            b.Font = tag;
        }
        Place(displays, "", 416, 388, 496, 32);
        displays.DropDownStyle = ComboBoxStyle.DropDownList;
        displays.AccessibleName = "Origem da captura";
        displays.Visible = false;
        shortcut.BringToFront();
        foreach (Control c in new Control[] {dictate, listen, autoRead, displays})
            c.Anchor = AnchorStyles.Bottom | AnchorStyles.Left;
        displays.Anchor |= AnchorStyles.Right;
        displays.SelectedIndexChanged += delegate {
            consent.Checked = false;
            consent.Text = SelectedMonitor() == null ? DefaultConsent : MonitorConsent.Replace("OpenRouter", prefs.Server);
            send.Text = SelectedMonitor() == null ? "Analisar tela" : "Ver prévia";
        };
        screen.CheckedChanged += delegate {
            shortcut.Visible = !screen.Checked;
            displays.Visible = screen.Checked;
            if (screen.Checked) {
                displays.BringToFront();
                displays.Items.Clear();
                if (HasLegacy) displays.Items.Add("Freefall • tela principal (simulação)");
                foreach (Screen s in Screen.AllScreens)
                    displays.Items.Add(new MonitorChoice(s.DeviceName, s.Primary));
                displays.SelectedIndex = 0;
            }
        };
        dictate.Click += delegate { Speak(); };
        listen.Click += delegate { ReadLast(); };
        autoRead.CheckedChanged += delegate { if (!autoRead.Checked) Silence(); };
        floating.CheckedChanged += delegate { ShowPalette(); };
        Shown += delegate {
            if (Environment.OSVersion.Platform != PlatformID.Win32NT) return;
            hotkey = RegisterHotKey(Handle, HotkeyId, 0x4003, (uint)Keys.F);
            shortcut.Text = (hotkey ? "Ctrl + Alt + F chama" : "Atalho global indisponível") +
                "  •  Ctrl + Enter envia";
        };
        FormClosed += delegate {
            if (hotkey) UnregisterHotKey(Handle, HotkeyId);
            if (palette != null) palette.Dispose();
            if (speech != null) speech.Dispose();
        };
    }

    protected override void WndProc(ref System.Windows.Forms.Message m)
    {
        if (m.Msg == 0x0312 && m.WParam.ToInt32() == VoiceKey && voiceKeyRegistered) {
            if (session == null) StartSession();
            else session.Toggle();
            return;
        }
        if (session == null && m.Msg == 0x0312 && m.WParam.ToInt32() == HotkeyId && hotkey && Enabled && !reviewing && active == null) {
            BringChat();
            return;
        }
        base.WndProc(ref m);
    }

    void BringChat()
    {
        if (WindowState == FormWindowState.Minimized) WindowState = FormWindowState.Normal;
        Activate();
        if (active == null) task.Focus();
    }

    void ShowPalette()
    {
        if (palette == null) {
            palette = new Form { Text = "Freefall PT", TopMost = true, ShowInTaskbar = false,
                FormBorderStyle = FormBorderStyle.FixedToolWindow, StartPosition = FormStartPosition.Manual,
                ClientSize = new Size(256, 48), BackColor = Night, Font = Font };
            var area = Screen.FromControl(this).WorkingArea;
            palette.Location = new Point(area.Right - palette.Width - 16, area.Top + 24);
            var open = new Button { Text = "Abrir" };
            paletteMic = new Button();
            paletteRead = new Button();
            foreach (var b in new Button[] {open, paletteMic, paletteRead}) {
                b.SetBounds(6 + 83 * palette.Controls.Count, 6, 78, 36);
                b.BackColor = Teal;
                b.ForeColor = Color.White;
                b.FlatStyle = FlatStyle.Flat;
                b.FlatAppearance.BorderSize = 0;
                palette.Controls.Add(b);
            }
            open.Click += delegate { BringChat(); };
            paletteMic.Click += delegate { BringChat(); Speak(); };
            paletteRead.Click += delegate { ReadLast(); };
            palette.FormClosing += delegate(object sender, FormClosingEventArgs e) {
                if (e.CloseReason == CloseReason.UserClosing) { e.Cancel = true; floating.Checked = false; }
            };
        }
        UpdateVoice();
        palette.Visible = floating.Checked && active == null && !reviewing;
    }

    void UpdateVoice()
    {
        dictate.Enabled = active == null && !reviewing;
        dictate.Text = recording ? "Cancelar" : act.Checked ? "Falar e executar" : "Ditar";
        // A spoken task needs no Executar click: its button takes the place of Ouvir.
        listen.Visible = !act.Checked || recording;
        dictate.Width = (listen.Visible ? listen.Left - 10 : listen.Right) - dictate.Left;
        listen.Text = speaking ? "Silenciar" : "Ouvir";
        listen.Enabled = speaking || active == null && !reviewing && !recording && turns.Count > 0;
        displays.Enabled = active == null && !reviewing && !recording;
        floating.Enabled = active == null && !reviewing;
        if (palette != null && !palette.IsDisposed) {
            paletteMic.Text = recording ? "Cancelar" : act.Checked ? "Falar" : "Ditar";
            paletteMic.Enabled = dictate.Enabled;
            paletteRead.Text = listen.Text;
            paletteRead.Enabled = listen.Enabled;
            palette.Visible = floating.Checked && active == null && !reviewing;
        }
    }

    // Only the UI thread feeds the queue and advances playback.
    SentenceReader narration;
    sealed class SentenceReader
    {
        readonly Freefall owner;
        string pending = "";
        bool playing, ended, failed;
        Action<bool> finished;

        public SentenceReader(Freefall app) { owner = app; }

        public void Feed(string fragment)
        {
            if (failed || ended) return;
            pending += fragment;
            Advance();
        }

        public void Finish(Action<bool> callback)
        {
            ended = true;
            finished = callback;
            Advance();
        }

        void Advance()
        {
            if (playing || owner.narration != this || owner.IsDisposed) return;
            while (!failed && pending.Length > 0) {
                var split = Regex.Match(pending, @"[.!?…]+(?=\s)|\n");
                if (!split.Success && !ended) return;
                int length = split.Success ? split.Index + split.Length : pending.Length;
                string sentence = Regex.Replace(pending.Substring(0, length), @"[‘`*#]", "").Trim();
                pending = pending.Substring(length);
                if (sentence.Length == 0) continue;
                try {
                    if (owner.speech == null) owner.speech = owner.CreateSpeech();
                    playing = true;
                    owner.speaking = true;
                    owner.UpdateVoice();
                    owner.speech.Read(sentence, delegate { playing = false; Advance(); });
                    return;
                } catch (Exception) { playing = false; failed = true; }
            }
            if (!ended) return;
            owner.narration = null;
            owner.speaking = false;
            owner.UpdateVoice();
            finished(!failed);
        }
    }

    void Silence()
    {
        narration = null;
        if (speech != null) speech.StopReading();
        speaking = false;
        UpdateVoice();
    }

    void ReadLast()
    {
        if (speaking) { Silence(); return; }
        if (recording || turns.Count == 0 || active != null) return;
        try {
            if (speech == null) speech = CreateSpeech();
            speaking = true;
            speech.Read(Regex.Replace(turns[turns.Count - 1].answer, @"[`*#]", ""), delegate {
                speaking = false;
                UpdateVoice();
            });
        } catch (Exception) {
            speaking = false;
            autoRead.Checked = false;
            MessageBox.Show(this, "Não foi possível ler em português. Confira a saída de áudio e instale uma voz em português compatível com SAPI nas configurações de fala do Windows.", "Leitura em voz alta");
        }
        UpdateVoice();
    }

    // With "Executar ações" on, what is said is done, not only written down.
    void Speak()
    {
        if (act.Checked && !recording) StartSession();
        else Dictate();
    }

    void Dictate()
    {
        if (active != null || reviewing) return;
        if (recording) {
            speech.StopDictation();
            FinishDictation(null, "Ditado cancelado");
            return;
        }
        Silence();
        consent.Checked = false;
        try {
            if (speech == null) speech = CreateSpeech();
            recording = true;
            state.Text = "Ouvindo • diga uma frase";
            UpdateButtons();
            speech.StartDictation(delegate(string text) { state.Text = text; }, delegate(string text) {
                FinishDictation(text, speech.Problem ?? "Não entendi. Tente novamente.");
            });
        } catch (Exception) {
            FinishDictation(null, "Ditado do Windows • Win + H");
            MessageBox.Show(this, "A voz local ainda não está pronta. Baixe em IA e configurações, na aba Voz e jogo, e confira as permissões do microfone. Para usar o ditado do Windows, selecione o teclado português e pressione Win + H no campo de mensagem. Esse recurso pode enviar áudio à Microsoft.", "Ditado em português");
            task.Focus();
        }
    }

    void FinishDictation(string text, string fallback)
    {
        recording = false;
        if (!String.IsNullOrWhiteSpace(text)) {
            string next = (task.Text.TrimEnd() + " " + text).Trim();
            if (next.Length <= task.MaxLength) {
                task.Text = next;
                task.SelectionStart = next.Length;
                state.Text = "Revise antes de enviar";
            } else state.Text = "Limite de texto atingido";
        } else state.Text = fallback;
        UpdateButtons();
        task.Focus();
    }

    interface ISpeech : IDisposable
    {
        void Read(string text, Action finished);
        void StartDictation(Action<string> progress, Action<string> finished, bool keep = false);
        string Problem { get; }
        void Warm();
        void StopReading();
        void StopDictation();
    }

    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    static string[] VoiceNames()
    {
        var names = new System.Collections.Generic.List<string>();
        using (var reader = new SpeechSynthesizer())
            foreach (var voice in reader.GetInstalledVoices())
                if (voice.Enabled && voice.VoiceInfo.Culture.TwoLetterISOLanguageName == "pt") names.Add(voice.VoiceInfo.Name);
        return names.ToArray();
    }

    ISpeech CreateSpeech(Preferences choice = null)
    {
        choice = choice ?? prefs;
        return new SpeechService(choice, LocalVoiceReady ?
            new LocalDictation(VoiceProcess(BrainPython, DictationArguments(choice.Microphone))) : null);
    }

    static string DictationArguments(string microphone)
    {
        return "-I -B -m freefall.audio.dictation --model " + VoiceModel +
            (String.IsNullOrEmpty(microphone) ? "" : " --microphone " + Quote(microphone));
    }

    sealed class SpeechService : ISpeech
    {
        readonly Preferences options;
        readonly LocalDictation local; // null: use the old Windows recognizer, when there is one
        public SpeechService(Preferences p, LocalDictation recognizer) { options = p; local = recognizer; }
        public string Problem { get { return local == null ? null : local.Problem; } }
        public void Warm() { if (local != null) local.Warm(); }
        SpeechSynthesizer reader;
        SpeakerStream speaker; // null: the Windows default device
        SpeechRecognitionEngine engine;

        readonly System.Threading.SynchronizationContext ui = System.Threading.SynchronizationContext.Current;

        public void Read(string text, Action finished)
        {
            StopReading();
            reader = new SpeechSynthesizer();
            var current = reader;
            InstalledVoice pick = null;
            foreach (var voice in reader.GetInstalledVoices()) {
                if (!voice.Enabled || voice.VoiceInfo.Culture.TwoLetterISOLanguageName != "pt") continue;
                pick = voice;
                if (voice.VoiceInfo.Culture.Name == "pt-BR") break;
            }
            if (pick == null) throw new InvalidOperationException();
            reader.SelectVoice(String.IsNullOrEmpty(options.Voice) ? pick.VoiceInfo.Name : options.Voice);
            reader.Rate = options.Rate;
            reader.Volume = options.Volume;
            int device = SoundDevices.Speaker(options.Speaker);
            if (device < 0) reader.SetOutputToDefaultAudioDevice();
            else {
                speaker = new SpeakerStream(device);
                reader.SetOutputToAudioStream(speaker, SpeakerStream.Speech);
            }
            reader.SpeakCompleted += delegate {
                ui.Post(delegate { if (reader == current) Finish(current, finished); }, null);
            };
            reader.SpeakAsync(text);
        }

        // With a chosen device the voice is ready before its sound was played.
        async void Finish(SpeechSynthesizer current, Action finished)
        {
            var clock = System.Diagnostics.Stopwatch.StartNew(); // An unplugged device may never say it is done.
            double limit = speaker == null ? 0 : speaker.Length / (SpeakerStream.Rate * 2.0) + 2;
            while (reader == current && speaker != null && !speaker.Played && clock.Elapsed.TotalSeconds < limit) await System.Threading.Tasks.Task.Delay(30);
            if (reader == current) finished();
        }

        public void StartDictation(Action<string> progress, Action<string> finished, bool keep)
        {
            if (local != null) { local.Start(progress, finished, keep); return; }
            RecognizerInfo pick = null;
            foreach (var info in SpeechRecognitionEngine.InstalledRecognizers()) {
                if (info.Culture.TwoLetterISOLanguageName != "pt") continue;
                pick = info;
                if (info.Culture.Name == "pt-BR") break;
            }
            if (pick == null) throw new InvalidOperationException();
            engine = new SpeechRecognitionEngine(pick);
            var current = engine;
            try {
                engine.LoadGrammar(new DictationGrammar());
                engine.SetInputToDefaultAudioDevice();
                engine.InitialSilenceTimeout = TimeSpan.FromSeconds(7);
                engine.RecognizeCompleted += delegate(object sender, RecognizeCompletedEventArgs e) {
                    string value = e.Error == null && !e.Cancelled && e.Result != null ? e.Result.Text : null;
                    ui.Post(delegate {
                        if (engine != current) return;
                        engine = null;
                        current.Dispose();
                        finished(value);
                    }, null);
                };
                engine.RecognizeAsync(RecognizeMode.Single);
            } catch { engine = null; current.Dispose(); throw; }
        }

        public void StopReading()
        {
            var old = reader;
            reader = null;
            var device = speaker;
            speaker = null;
            if (device != null) device.Dispose(); // First: it ends the sound at once.
            if (old != null) old.Dispose();
        }

        public void StopDictation()
        {
            if (local != null) local.Stop();
            var old = engine;
            engine = null;
            if (old != null) old.Dispose();
        }

        public void Dispose()
        {
            StopDictation();
            StopReading();
            if (local != null) local.Dispose();
        }
    }

    sealed class MonitorChoice
    {
        public readonly string device;
        readonly bool primary;
        public MonitorChoice(string name, bool main) { device = name; primary = main; }
        public override string ToString() {
            return "Foto • " + device.Replace(@"\\.\DISPLAY", "Monitor ") +
                (primary ? " (principal)" : "");
        }
    }

    MonitorChoice SelectedMonitor() { return displays.SelectedItem as MonitorChoice; }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct MonitorInfo
    {
        public int size;
        public int left, top, right, bottom, workLeft, workTop, workRight, workBottom, flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string name;
    }
    delegate bool MonitorCallback(IntPtr monitor, IntPtr dc, IntPtr rect, IntPtr data);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern bool EnumDisplayMonitors(IntPtr dc, IntPtr clip, MonitorCallback cb, IntPtr data);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr monitor, ref MonitorInfo info);

    static void WritePhoto(Bitmap image, Stream stream, int limit)
    {
        double ratio = (double)limit / Math.Max(image.Width, image.Height);
        if (ratio >= 1) { image.Save(stream, ImageFormat.Jpeg); return; }
        using (var scaled = new Bitmap(Math.Max(1, (int)Math.Round(image.Width * ratio)),
            Math.Max(1, (int)Math.Round(image.Height * ratio)))) {
            using (var g = Graphics.FromImage(scaled)) {
                g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.HighQualityBicubic;
                g.DrawImage(image, 0, 0, scaled.Width, scaled.Height);
            }
            scaled.Save(stream, ImageFormat.Jpeg);
        }
    }

    static Bitmap Snapshot(string name)
    {
        // Use physical pixels even when monitors use different scale factors.
        IntPtr previous = SetThreadDpiAwarenessContext(new IntPtr(-4));
        if (previous == IntPtr.Zero) throw new InvalidOperationException();
        try {
            Rectangle bounds = Rectangle.Empty;
            MonitorCallback find = delegate(IntPtr monitor, IntPtr dc, IntPtr rect, IntPtr data) {
                var info = new MonitorInfo { size = Marshal.SizeOf(typeof(MonitorInfo)) };
                if (GetMonitorInfo(monitor, ref info) && info.name == name)
                    bounds = Rectangle.FromLTRB(info.left, info.top, info.right, info.bottom);
                return true;
            };
            if (!EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, find, IntPtr.Zero) || bounds.IsEmpty)
                throw new InvalidOperationException();
            var image = new Bitmap(bounds.Width, bounds.Height, PixelFormat.Format24bppRgb);
            try {
                using (var g = Graphics.FromImage(image))
                    g.CopyFromScreen(bounds.Location, Point.Empty, bounds.Size);
                return image;
            } catch { image.Dispose(); throw; }
        } finally { SetThreadDpiAwarenessContext(previous); }
    }

    async System.Threading.Tasks.Task ReviewMonitor(MonitorChoice choice)
    {
        if (!send.Enabled || !consent.Checked || !screen.Checked || choice == null) return;
        consent.Checked = false;
        Silence();
        var original = WindowState;
        reviewing = true;
        UpdateButtons();
        byte[] photo = null;
        try {
            WindowState = FormWindowState.Minimized;
            await System.Threading.Tasks.Task.Delay(450);
            if (IsDisposed) return;
            using (var image = Snapshot(choice.device))
            using (var preview = new Form { Text = choice.ToString(), StartPosition = FormStartPosition.CenterParent,
                ClientSize = new Size(760, 510), MinimumSize = new Size(480, 340), Font = Font }) {
                WindowState = original;
                var confirm = new Button { Text = "Enviar esta foto e a pergunta ao " + prefs.Server, Dock = DockStyle.Bottom,
                    Height = 48, DialogResult = DialogResult.OK };
                var cancel = new Button { Text = "Cancelar", Dock = DockStyle.Bottom,
                    Height = 40, DialogResult = DialogResult.Cancel };
                preview.Controls.Add(new PictureBox { Image = image, SizeMode = PictureBoxSizeMode.Zoom, Dock = DockStyle.Fill });
                preview.Controls.Add(confirm);
                preview.Controls.Add(cancel);
                preview.CancelButton = cancel;
                preview.ActiveControl = cancel;
                if (preview.ShowDialog(this) != DialogResult.OK) return;
                using (var stream = new MemoryStream()) {
                    WritePhoto(image, stream, prefs.PhotoLimit);
                    photo = stream.ToArray();
                }
            }
        } catch (Exception) {
            if (!IsDisposed) {
                WindowState = original;
                MessageBox.Show(this, "Não foi possível capturar esse monitor. Confira a conexão e selecione a tela novamente. Nenhuma imagem foi enviada.");
            }
        } finally {
            reviewing = false;
            if (!IsDisposed) { WindowState = original; UpdateButtons(); }
        }
        if (photo != null && !IsDisposed) await Chat(photo);
    }
    bool reviewing;
}
