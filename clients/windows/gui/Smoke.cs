// Compile with Freefall.cs and Conversation.cs and /main:Smoke. The test acts as its own fake client.
using System;
using System.Collections.Generic;
using System.Runtime.Serialization.Json;
using System.IO;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed partial class Freefall
{
    internal Freefall(string fake, string directory) : this(directory) { client = fake; }

    sealed class FakeVoice : ISpeech
    {
        public string spoken;
        public Action completed;
        public Action<string> recognized;
        public void Read(string text, Action finished) { spoken = text; completed = finished; }
        public bool kept;
        public void StartDictation(Action<string> progress, Action<string> finished, bool keep) { recognized = finished; kept = keep; }
        public string Problem { get { return null; } }
        public void Warm() {}
        public void StopReading() { spoken = null; }
        public void StopDictation() { recognized = null; }
        public void Dispose() {}
    }

    sealed partial class VoicePanel
    {
        public async Task CheckSession(FakeVoice mic)
        {
            int photos = 0, sends = 0;
            captureImage = delegate { photos++; return new System.Drawing.Bitmap(8, 8); };
            transmit = delegate(byte[] image, VoicePanel panel, string question) {
                if (!CanSend(image != null) || CanSend(image == null) || question != "O que vejo?")
                    throw new Exception("Voice authorization");
                sends++;
                panel.Result("**Resposta**", true);
                return Task.FromResult(0);
            };
            Toggle();
            if (phase != Phase.Setup || action.Enabled) throw new Exception("Missing opt-in");
            agree.Checked = true;
            source.SelectedIndex = 2;
            if (agree.Checked) throw new Exception("Changed screen");
            input.SelectedIndex = 1;
            agree.Checked = true;
            Authorize();
            mic.recognized("Cancelar");
            if (phase != Phase.Waiting || CanSend(true)) throw new Exception("Countdown");
            Toggle();
            if (phase != Phase.Ready || photos != 0) throw new Exception("Cancel");
            Toggle();
            mic.recognized("O que vejo?");
            await Task.Delay(3800);
            if (photos != 1 || sends != 1 || mic.spoken != "Resposta" || phase != Phase.Speaking)
                throw new Exception("Capture and read");
            Toggle();
            if (mic.spoken != null) throw new Exception("Silence");
            Toggle();
            mic.recognized("Cancelar");
            Submit();
            Close();
            await Task.Delay(400);
            if (photos != 1 || sends != 1) throw new Exception("Late capture");
        }

        public async Task CheckContinuous(FakeVoice mic, bool useLocal)
        {
            int requests = 0, sent = 0;
            launchDictation = delegate { requests++; return true; };
            transmit = delegate(byte[] image, VoicePanel panel, string question) {
                if (image != null || question != "Pergunta " + (++sent)) throw new Exception("Repeated prompt");
                host.narration = new SentenceReader(host);
                host.narration.Feed("Primeira. Se");
                if (mic.spoken != "Primeira." || phase != Phase.Sending) throw new Exception("Early playback");
                host.narration.Feed("gunda");
                panel.Result("Primeira. Segunda", true);
                return Task.FromResult(0);
            };
            source.SelectedIndex = 1;
            input.SelectedIndex = useLocal ? 1 : 0;
            agree.Checked = true;
            continuous.Checked = true;
            if (agree.Checked) throw new Exception("Permission not reset");
            agree.Checked = true;
            Authorize();
            for (int n = 1; n <= 2; n++) {
                await Task.Delay(800);
                if (phase != Phase.Listening || words.TextLength != 0 || requests != (useLocal ? 0 : n))
                    throw new Exception("Rearm failed: " + phase + " / " + requests + " / " + status.Text);
                if (useLocal) mic.recognized("Pergunta " + n);
                else words.Text = "Pergunta " + n;
                Submit();
                if (phase != Phase.Speaking || sent != n) throw new Exception("No response");
                mic.completed();
                if (phase != Phase.Speaking || mic.spoken != "Segunda") throw new Exception("Speech queue");
                mic.completed();
                if (phase != Phase.Resuming) throw new Exception("No delay after playback");
                if (n == 2) Toggle();
                await Task.Delay(1300);
            }
            if (sent != 2 || phase != Phase.Ready || requests != (useLocal ? 0 : 2))
                throw new Exception("Reactivated after pause");
            Close();
        }

        public void CheckLocalModel()
        {
            if (Acting) throw new Exception("Local model acts");
            source.SelectedIndex = 0;
            if (agree.Enabled || !details.Text.Contains("OpenRouter")) throw new Exception("Local model refused without a reason");
            Close();
        }

        public async Task CheckWindowsDictation()
        {
            int sends = 0;
            captureImage = delegate { throw new Exception("Unexpected photo"); };
            transmit = delegate(byte[] image, VoicePanel panel, string question) {
                if (image != null || !CanSend(false) || question != "Pergunta completa")
                    throw new Exception("Text scope");
                sends++;
                panel.Result("Resposta", true);
                return Task.FromResult(0);
            };
            source.SelectedIndex = 1;
            agree.Checked = true;
            SilentMs = 300;
            Authorize();
            await Task.Delay(800);
            if (!status.Text.Contains("não escreveu nada")) throw new Exception("Silent dictation: " + status.Text);
            words.Text = "Pergunta";
            await Task.Delay(1500);
            words.Text += " completa";
            await Task.Delay(1800);
            if (sends != 0) throw new Exception("Edit must restart timer");
            await Task.Delay(1800);
            if (sends != 1 || phase != Phase.Speaking) throw new Exception("Single automatic send");
            Close();
        }
    }

    sealed partial class VoicePanel
    {
        // A spoken task runs the client (the test executable) with the mouse
        // and the keyboard, and its answer is read out loud.
        public async Task CheckActing(FakeVoice mic)
        {
            transmit = delegate { throw new Exception("An action went out as a chat"); };
            if (!Acting || !agree.Text.Contains("usar o mouse e o teclado") || !agree.Text.Contains("a tela inteira") ||
                action.Enabled) throw new Exception("Voice action consent: " + agree.Text);
            input.SelectedIndex = 1;
            continuous.Checked = true;
            agree.Checked = true;
            if (!details.Text.Contains("fica ligado")) throw new Exception("Open microphone not explained");
            Authorize();
            if (!mic.kept) throw new Exception("Microphone closes in silence");
            mic.recognized("");
            if (phase != Phase.Resuming) throw new Exception("Silence ended the session");
            await Task.Delay(1300);
            foreach (bool yes in new[] { true, false }) {
                mic.recognized(Smoke.Example);
                Submit();
                if (Visible || host.active == null || phase != Phase.Sending) throw new Exception("Panel in the way");
                await host.Answers(true, yes);
                for (int i = 0; i < 100 && phase == Phase.Sending; i++) await Task.Delay(50);
                if (!Visible || phase != Phase.Speaking || mic.spoken == null ||
                    !mic.spoken.Contains(yes ? "Notas apagadas" : "Você negou a ação"))
                    throw new Exception("Spoken result: " + phase + " / " + mic.spoken);
                mic.completed();
                if (phase != Phase.Resuming) throw new Exception("After an action: " + phase);
                await Task.Delay(1300);
                if (phase != Phase.Listening) throw new Exception("Next spoken task");
            }
            if (Earlier.Count != 2 || Earlier[0].request != Smoke.Example || !Earlier[0].result.Contains("Notas apagadas"))
                throw new Exception("Session memory");
            // Ctrl + Alt + V stops a running task, and the panel comes back.
            mic.recognized("wait");
            Submit();
            await Task.Delay(500);
            Toggle();
            for (int i = 0; i < 100 && (host.active != null || !Visible); i++) await Task.Delay(50);
            if (!Visible || phase != Phase.Ready || host.active != null) throw new Exception("Stop a spoken task");
            Close();
        }
    }

    async Task CheckLocalVoice()
    {
        if (LocalVoiceReady) throw new Exception("Voice without the installed Python");
        var start = VoiceProcess(client, "dictation");
        if (start.EnvironmentVariables.ContainsKey("OPENROUTER_API_KEY")) throw new Exception("Key given to the voice process");
        var seen = new System.Collections.Generic.List<string>();
        using (var local = new LocalDictation(start)) {
            Func<Task<string>> ask = async delegate {
                var answer = new TaskCompletionSource<string>();
                local.Start(delegate(string text) { seen.Add(text); }, delegate(string text) { answer.TrySetResult(text); });
                if (await Task.WhenAny(answer.Task, Task.Delay(15000)) != answer.Task) throw new Exception("No dictation answer");
                return answer.Task.Result;
            };
            if (await ask() != "Onde fica o baú?" || local.Problem != null) throw new Exception("Local dictation");
            if (seen.Count != 3 || !seen[1].Contains("Microfone ligado") || !seen[2].Contains("Transcrevendo"))
                throw new Exception("Dictation progress: " + String.Join(" / ", seen));
            if (await ask() != "" || local.Problem != null) throw new Exception("Silence");
            if (await ask() != null || !local.Problem.Contains("bloqueado")) throw new Exception("Muted microphone");
            bool late = false;
            local.Start(delegate {}, delegate { late = true; }); // Turn 4 answers only after its cancel.
            local.Stop();
            await Task.Delay(700);
            if (late) throw new Exception("Answer after the cancel");
            if (await ask() != null || !local.Problem.Contains("parou")) throw new Exception("Worker crash");
            if (await ask() != "Onde fica o baú?") throw new Exception("Worker restart");
        }
        string text2 = "";
        bool? done = null;
        using (var install = new VoiceInstall(VoiceProcess(client, "install"),
            delegate(string text) { text2 += text + "|"; }, delegate(bool ok) { done = ok; })) {
            install.Start();
            for (int n = 0; n < 100 && done == null; n++) await Task.Delay(100);
        }
        if (done != true || !text2.Contains("42%")) throw new Exception("Voice download: " + text2);
    }

    void CheckAssistant()
    {
        var fake = new FakeVoice();
        speech = fake;
        floating.Checked = true;
        if (!palette.Visible || !palette.TopMost) throw new Exception("Palette");
        floating.Checked = false;
        screen.Checked = true;
        consent.Checked = true;
        displays.SelectedIndex = 1;
        if (consent.Checked || SelectedMonitor() == null || send.Enabled) throw new Exception("Monitor consent");
        Dictate();
        if (!recording || send.Enabled || task.Enabled) throw new Exception("Mic state");
        fake.recognized("Qual o preço?");
        if (task.Text != "Qual o preço?" || send.Enabled || recording) throw new Exception("Dictation review");
        Dictate();
        Dictate();
        if (recording || fake.recognized != null) throw new Exception("Cancel dictation");
        save.Checked = false;
        autoRead.Checked = true;
        Record(task.Text, "**Dois** reais", true, true);
        if (fake.spoken != "Dois reais" || !speaking) throw new Exception("Speech");
        autoRead.Checked = false;
        if (fake.spoken != null || speaking) throw new Exception("Stop reading");
        narration = new SentenceReader(this);
        narration.Feed("A taxa é 3.5 por segundo. Próxima frase. ");
        if (fake.spoken != "A taxa é 3.5 por segundo.") throw new Exception("Decimal split");
        var late = fake.completed;
        Silence();
        late();
        if (speaking || fake.spoken != null) throw new Exception("Late audio after cancellation");
        var bytes = PhotoBody("Meu monitor", new byte[] { 1, 2, 3 });
        var photo = (PhotoRequest)new DataContractJsonSerializer(typeof(PhotoRequest)).ReadObject(new MemoryStream(bytes));
        if (photo.image != "AQID" || photo.question != "Meu monitor" ||
            Encoding.UTF8.GetString(bytes).Contains("reais")) throw new Exception("Photo isolation");
        ClearChat();
        save.Checked = true;
    }

    async Task Answers(params bool[] answers)
    {
        string last = null;
        foreach (bool yes in answers) {
            for (int i = 0; i < 100 && (prompt == null || prompt.question.id == last); i++) await Task.Delay(50);
            if (prompt == null || prompt.question.id == last) throw new Exception("No prompt on screen after " + last + ": " + reply.Text);
            last = prompt.question.id;
            if (!prompt.TopMost || prompt.ActiveControl.Text == "Aprovar") throw new Exception("Prompt defaults");
            prompt.Answer(yes, false);
        }
    }

    async Task<string> RunAction(params bool[] answers)
    {
        act.Checked = true;
        targets.SelectedIndex = 0;
        task.Text = Smoke.Example;
        // Dictation that edits the task after the box was checked clears it:
        // Executar must ask, and only "Sim" starts the client.
        consent.Checked = true;
        task.Text = Smoke.Example + " ";
        string said = null;
        tell = delegate(string text, bool question) { said = text; return false; };
        send.PerformClick();
        if (consent.Checked || active != null || said == null || !said.Contains(Smoke.Example) || !said.Contains("tela inteira"))
            throw new Exception("Action consent required");
        tell = delegate(string text, bool question) { said = text; return question; };
        var run = Act();
        await Answers(answers);
        await run;
        if (prompt != null || !act.Checked || active != null || consent.Checked) throw new Exception("Action cleanup");
        return reply.Text;
    }

    void CheckSpokenAnswers()
    {
        string enter = "press return (the focused element is field \"{0}\", where Return may send)";
        foreach (string text in new[] { "press #2 (button \"Enviar\")", "press #14 (button \"Send message\")",
            String.Format(enter, "Escreva sua mensagem"), String.Format(enter, "Message") })
            if (!SendsMessage(new Question { id = "k", kind = "confirm", text = text, seconds = 9 })) throw new Exception("Send not recognized: " + text);
        foreach (string text in new[] { "press #2 (button \"Apagar mensagem\")", "press #2 (button \"Enviar pagamento\")", "press #2 (button \"Comprar\")",
            "press #2 (button \"Enviar\" in dialog \"Pagar R$ 90?\")", "click 10 20", "press return", "press cmd+return (button \"Enviar\")",
            "press return (the focused element is unknown)", String.Format(enter, "Barra de pesquisa"), String.Format(enter, "Mensagem e senha"),
            "type \"x\" (button \"Enviar\")", "press #2 (button \"Enviar\") (held: ctrl)" })
            if (SendsMessage(new Question { id = "k", kind = "confirm", text = text, seconds = 9 })) throw new Exception("Voice could approve: " + text);
        if (SendsMessage(new Question { id = "k", kind = "consent", text = "press #2 (button \"Enviar\")", seconds = 9 })) throw new Exception("Consent by voice");
        if (SpokenAnswer("Aprovar.") != true || SpokenAnswer("Não!") != false || SpokenAnswer("não aprovar") != false ||
            SpokenAnswer("vou aprovar depois") != null || SpokenAnswer("pode enviar") != null || SpokenAnswer("") != null) throw new Exception("Spoken words");
        var before = speech;
        var mic = new FakeVoice();
        speech = mic;
        foreach (bool yes in new[] { true, false }) {
            bool? got = null;
            prompt = new ActionPrompt(new Question { id = "k", kind = "confirm", text = "press #2 (button \"Enviar\")", seconds = 9 }, Font,
                delegate(bool answer, bool expired) { got = answer; });
            HearAnswer(prompt);
            mic.recognized("deixa eu ver");
            if (got != null || mic.recognized == null || !mic.kept) throw new Exception("Other talk answered the question");
            mic.recognized(yes ? "Aprovar." : "Negar");
            if (got != yes) throw new Exception("Spoken answer");
            prompt = null;
        }
        speech = before;
        var tasks = new List<EarlierTask>();
        if (EarlierJson(tasks) != null) throw new Exception("Nothing before");
        tasks.Add(new EarlierTask { request = "Escreva \"oi\"", result = "Tarefa concluída." });
        if (EarlierJson(tasks) != "[{\"request\":\"Escreva \\\"oi\\\"\",\"result\":\"Tarefa concluída.\"}]") throw new Exception("Earlier tasks: " + EarlierJson(tasks));
        if (!ActionArguments(new ActionTarget(null, null), "a", true, "[]").Contains(" --earlier \"[]\" --text ")) throw new Exception("Earlier argument");
    }

    async Task CheckActions()
    {
        CheckSpokenAnswers();
        if (ActionArguments(new ActionTarget(null, null), "a", true) != "--mode drive --ask-parent --seconds 600 --text \"a\"" ||
            ActionArguments(new ActionTarget("notepad", "x"), "a \"b\"", false) !=
                "--mode background --ask-parent --seconds 600 --private \"notepad\" --text \"a \\\"b\\\"\"" ||
            !ActionArguments(new ActionTarget(null, null), "a", false).Contains(" --any-app --text ") ||
            !NeverActs("freefall-pt") || NeverActs("notepad")) throw new Exception("Action arguments");
        if (ActionPrompt.Plain("a\u202Eb\nc") != "a b c") throw new Exception("Hidden characters");
        act.Checked = true;
        if (send.Text != "Executar" || !targets.Visible || !ways.Visible || !RealInput || !consent.Text.Contains("o mouse e o teclado") || !consent.Visible || !consent.Text.Contains("tela inteira"))
            throw new Exception("Action options");
        screen.Checked = true;
        if (act.Checked || act.Visible || targets.Visible || ways.Visible || !consent.Visible || notice.Visible ||
            !consent.Text.Contains("Autorizo compartilhar") || send.Text != "Analisar tela")
            throw new Exception("Screen after actions");
        screen.Checked = false;
        if (!act.Visible || consent.Visible || !notice.Visible || !shortcut.Visible || send.Text != "Enviar")
            throw new Exception("Text after actions");
        string why = null;
        tell = delegate(string text, bool question) { why = text; return true; };
        act.Checked = true;
        send.PerformClick();
        if (active != null || why == null || !why.Contains("campo de texto está vazio")) throw new Exception("Empty action");
        if (dictate.Text != "Falar e executar" || listen.Visible) throw new Exception("Spoken task button");
        dictate.PerformClick();
        if (session == null) throw new Exception("Spoken task from the main window");
        session.Close();
        if (session != null || !act.Checked) throw new Exception("Actions after a spoken task");
        ways.SelectedIndex = 1;
        if (RealInput || consent.Text.Contains("teclado") || VoiceWay() != "em segundo plano") throw new Exception("Background actions");
        ways.SelectedIndex = 0;
        var chosen = prefs;
        prefs = new Preferences { Server = Ollama, TextModel = "texto", Vision = "foto" };
        task.Text = "Abra o Bloco de Notas";
        send.PerformClick();
        if (active != null || !why.Contains("OpenRouter")) throw new Exception("Local action");
        prefs = chosen;
        foreach (string kind in new[] { "wait", "hold" }) {
            act.Checked = true;
            task.Text = kind;
            var waiting = Act();
            if (send.Enabled || !stop.Enabled) throw new Exception("Action running");
            await Task.Delay(1000);
            var clock = System.Diagnostics.Stopwatch.StartNew();
            stop.PerformClick();
            await waiting;
            if (!reply.Text.Contains("Execução interrompida") || active != null || stop.Enabled ||
                clock.ElapsedMilliseconds > 6000) throw new Exception("Stop action " + kind + " " + clock.ElapsedMilliseconds);
            ClearChat();
        }
        if (!OpensSomething("Abra o Bloco de Notas") || OpensSomething("Reabra a nota")) throw new Exception("Open request");
        act.Checked = true;
        targets.Items.Add(new ActionTarget("notepad", "x"));
        targets.SelectedIndex = targets.Items.Count - 1;
        task.Text = "Abra o Paint";
        tell = delegate(string text, bool question) { why = text; return false; };
        send.PerformClick();
        if (active != null || !why.Contains("Abrir o que for preciso")) throw new Exception("Open in one app");
        ClearChat();
        save.Checked = false;
        foreach (int way in new[] { 1, 0 }) {
            ways.SelectedIndex = way;
            if (!(await RunAction(true, true)).Contains("Notas apagadas")) throw new Exception("Approved action " + way);
            ClearChat();
        }
        if (!ActionAnswer("say: Abri\nstopped: you used the mouse or the keyboard\n", "error: task stopped", 1, null)
            .Contains("Você mexeu no mouse")) throw new Exception("Taken over");
        if (!(await RunAction(true, false)).Contains("Você negou a ação") || history.Count != 0)
            throw new Exception("Denied action");
        ClearChat();
        if (!(await RunAction(false)).Contains("Nada foi enviado")) throw new Exception("Declined recipients");
        ClearChat();
        save.Checked = true;
    }

    // What System.Speech asks of the stream behind a chosen speaker: write only, no seeking.
    sealed class Sink : Stream
    {
        long written;
        public override bool CanRead { get { return false; } }
        public override bool CanSeek { get { return false; } }
        public override bool CanWrite { get { return true; } }
        public override long Length { get { return written; } }
        public override long Position { get { return written; } set { throw new NotSupportedException(); } }
        public override void Flush() {}
        public override int Read(byte[] buffer, int offset, int count) { throw new NotSupportedException(); }
        public override long Seek(long offset, SeekOrigin origin) { throw new NotSupportedException(); }
        public override void SetLength(long value) { throw new NotSupportedException(); }
        public override void Write(byte[] buffer, int offset, int count) { written += count; }
    }

    void CheckSound()
    {
        // A machine without a sound card lists nothing, and must not fail.
        var microphones = SoundDevices.Names(true);
        var speakers = SoundDevices.Names(false);
        Console.WriteLine("Microphones: " + String.Join(" | ", microphones) + " (default " + SoundDevices.Default(true) + ")");
        Console.WriteLine("Speakers: " + String.Join(" | ", speakers) + " (default " + SoundDevices.Default(false) + ")");
        if (SoundDevices.Speaker("") != -1 || SoundDevices.Speaker("Não existe") != -1) throw new Exception("Missing speaker");
        foreach (string name in speakers) {
            if (SoundDevices.Speaker(name) < 0) throw new Exception("Speaker not found: " + name);
            using (var speaker = new SpeakerStream(SoundDevices.Speaker(name))) {
                var clock = System.Diagnostics.Stopwatch.StartNew();
                for (int i = 0; i < 5; i++) speaker.Write(new byte[SpeakerStream.Rate / 5], 0, SpeakerStream.Rate / 5); // 0.5 s
                while (!speaker.Played && clock.ElapsedMilliseconds < 5000) System.Threading.Thread.Sleep(20);
                Console.WriteLine("Played on " + name + " in " + clock.ElapsedMilliseconds + " ms");
                if (!speaker.Played || clock.ElapsedMilliseconds < 300) throw new Exception("Playback on " + name);
            }
        }
        using (var sink = new Sink())
        using (var reader = new System.Speech.Synthesis.SpeechSynthesizer()) {
            if (reader.GetInstalledVoices().Count > 0) {
                reader.SetOutputToAudioStream(sink, SpeakerStream.Speech);
                reader.Speak("Hello");
                if (sink.Length < SpeakerStream.Rate / 5) throw new Exception("Speech to a chosen speaker");
            }
        }
        if (DictationArguments("").Contains("--microphone") || DictationArguments(null).Contains("--microphone") ||
            !DictationArguments("Fone \"A\"").EndsWith(" --microphone \"Fone \\\"A\\\"\"")) throw new Exception("Microphone argument");
        var before = prefs;
        prefs = new Preferences { Microphone = "Fone que saiu", Speaker = "Caixa que saiu" };
        using (var dialog = new SettingsDialog(this)) dialog.CheckSound();
        prefs = before;
    }

    sealed partial class SettingsDialog
    {
        public void CheckSound()
        {
            // An unplugged device stays chosen, and is shown as unplugged.
            if (Chosen(microphones) != "Fone que saiu" || !microphones.Text.Contains("desconectado") ||
                Chosen(speakers) != "Caixa que saiu") throw new Exception("Unplugged device forgotten");
            microphones.SelectedIndex = 0;
            if (Chosen(microphones) != "" || !microphones.Text.StartsWith(WindowsDefault)) throw new Exception("Default device");
            if (tryMicrophone.Enabled) throw new Exception("Microphone test without the local voice");
        }
    }

    void CheckSettings()
    {
        CheckSound();
        if (WakeQuestion("Freefall, qual o preço?") != "qual o preço?" ||
            WakeQuestion("Free Fall teste") != "teste" || WakeQuestion("oi") != "")
            throw new Exception("Wake phrase");
        using (var chunks = new MemoryStream(Encoding.UTF8.GetBytes(
            "{\"response\":\"Oi\"}\n{\"done\":true,\"load_duration\":100,\"eval_duration\":200}\n"))) {
            var metrics = ReadBenchmark(chunks, System.Diagnostics.Stopwatch.StartNew());
            if (!metrics.FirstToken.HasValue || metrics.load_duration != 100 || metrics.eval_duration != 200)
                throw new Exception("Benchmark timing");
        }
        string sample = "qwen:9b  •  GPU  •  5,6 GB";
        if (TestReport("qwen:9b", "91,1 tokens/s", "outro  •  CPU" + Environment.NewLine + sample)
            != sample + "  •  91,1 tokens/s" || TestReport("qwen:2b", "1 s", sample) != "qwen:2b  •  1 s")
            throw new Exception("Ollama test report");
        using (var legacy = new MemoryStream(Encoding.UTF8.GetBytes("{}"))) {
            var old = (Preferences)new DataContractJsonSerializer(typeof(Preferences)).ReadObject(legacy);
            if (old.Context != 4096 || old.Minutes != 5 || old.Pixels != 1280 || old.Think)
                throw new Exception("2.4 settings migration");
        }
        using (var original = new System.Drawing.Bitmap(900, 1600))
        using (var jpeg = new MemoryStream()) {
            WritePhoto(original, jpeg, 960);
            jpeg.Position = 0;
            using (var resized = new System.Drawing.Bitmap(jpeg))
                if (resized.Width != 540 || resized.Height != 960) throw new Exception("Resize");
        }
        foreach (string server in new[] { Ollama, Studio }) {
            var localPrefs = new Preferences { Server = server, TextModel = "texto", Vision = "foto",
                Context = 8192, Think = true, Minutes = 8, Pixels = 1920, Gamer = true, Memory = "Use reais", Volume = 34, Rate = 2,
                Microphone = "Fone (2- USB)", Speaker = "Alto-falantes" };
            WritePrefs(localPrefs);
            using (var test = new Freefall(folder)) {
                if (test.prefs.Server != server || !test.prefs.Local || test.HasLegacy ||
                    test.prefs.Rate != 2 || test.prefs.Microphone != "Fone (2- USB)" || test.prefs.Speaker != "Alto-falantes" || test.prefs.Volume != 34) throw new Exception("Provider persistence");
                test.screen.Checked = true;
                if (test.SelectedMonitor() == null || test.consent.Text.Contains(Cloud))
                    throw new Exception("Local capture path");
                var body = (Payload)new DataContractJsonSerializer(typeof(Payload))
                    .ReadObject(new MemoryStream(test.BuildBody("Conversa")));
                var photo = (PhotoRequest)new DataContractJsonSerializer(typeof(PhotoRequest))
                    .ReadObject(new MemoryStream(test.PhotoBody("Imagem", new byte[] { 1 })));
                if (body.context != 8192 || !photo.think || photo.minutes != 8 || test.prefs.Pixels != 1920 ||
                    body.model != "texto" || photo.model != "foto" || body.server != server ||
                    photo.server != server || body.port != (server == Ollama ? 11434 : 1234) ||
                    !body.messages[0].content.Contains("Use reais") || !photo.style.Contains("gamer"))
                    throw new Exception("Model routing");
            }
        }
        File.WriteAllBytes(PrefFile, new byte[] { 0 });
        using (var bad = new Freefall(folder)) {
            if (bad.prefs.Valid() || bad.HasLegacy || bad.voiceMode.Enabled) throw new Exception("Cloud fallback");
        }
        File.Delete(PrefFile);
    }

    // The test executable also stands in for Python and answers with the worker's events.
    async Task CheckWorker()
    {
        python = Application.ExecutablePath;
        prefs = new Preferences { Server = Ollama, TextModel = "texto", Vision = "foto" };
        save.Checked = false;
        Warm();
        var first = worker;
        if (first == null) throw new Exception("Worker not started");
        task.Text = "um";
        var pending = Chat();
        for (int i = 0; i < 100 && !reply.Text.Contains("**par"); i++) await Task.Delay(20);
        if (!reply.Text.Contains("**par") || pending.IsCompleted || active == null || !stop.Enabled || send.Enabled)
            throw new Exception("Answer not shown while it arrives: " + reply.Text);
        await pending;
        if (reply.Text.Replace("\r", "") != "VOCÊ\num\n\nFREEFALL\nparcial é 1\n\n" || tokens != 7 || history.Count != 2)
            throw new Exception("Final answer: " + reply.Text);
        task.Text = "dois";
        await Chat();
        if (worker != first || !reply.Text.Contains("parcial é 2") || turns.Count != 2)
            throw new Exception("Python must be reused: " + reply.Text);
        var voice = new FakeVoice();
        speech = voice;
        autoRead.Checked = true;
        task.Text = "leia";
        pending = Chat();
        for (int i = 0; i < 100 && voice.spoken == null; i++) await Task.Delay(20);
        if (voice.spoken != "Primeira." || pending.IsCompleted) throw new Exception("Read by sentence: " + voice.spoken);
        await pending;
        voice.completed();
        if (voice.spoken != "Segunda" || turns.Count != 3) throw new Exception("Last sentence: " + voice.spoken);
        voice.completed();
        if (speaking || narration != null) throw new Exception("Narration did not end");
        autoRead.Checked = false;
        turns.RemoveAt(2);
        speech = null;
        task.Text = "falha";
        await Chat();
        if (worker != first || !reply.Text.Contains("Modelo remoto bloqueado") || turns.Count != 2)
            throw new Exception("Worker error: " + reply.Text);
        task.Text = "espera";
        pending = Chat();
        for (int i = 0; i < 100 && !reply.Text.Contains("metade"); i++) await Task.Delay(20);
        StopClient();
        await pending;
        if (!reply.Text.Contains("metade") || !reply.Text.Contains("Envio interrompido.") || turns.Count != 2 ||
            active != null || worker == null || worker == first) throw new Exception("Stop answer: " + reply.Text);
        first = worker;
        task.Text = "sai";
        await Chat();
        if (worker == first || !reply.Text.Contains("AVISO") || turns.Count != 2) throw new Exception("Dead worker: " + reply.Text);
        worker.Kill();
        worker.WaitForExit();
        task.Text = "tres";
        await Chat();
        if (turns.Count != 3) throw new Exception("Worker that died while idle: " + reply.Text);
        prefs = new Preferences();
        python = null;
        DropWorker();
        ClearChat();
        save.Checked = true;
        RefreshProvider();
    }

    internal async Task Check()
    {
        await CheckWorker();
        CheckSettings();
        CheckAssistant();
        await CheckActions();
        await CheckLocalVoice();
        act.Checked = false;
        save.Checked = false;
        StartSession();
        await session.CheckActing((FakeVoice)speech);
        if (session != null || !Visible) throw new Exception("Voice action cleanup");
        ClearChat();
        prefs = new Preferences { Server = Ollama, TextModel = "texto", Vision = "foto" };
        StartSession();
        session.CheckLocalModel();
        prefs = new Preferences();
        save.Checked = true;
        StartSession();
        await session.CheckSession((FakeVoice)speech);
        if (session != null || !Visible) throw new Exception("Session cleanup");
        StartSession();
        await session.CheckWindowsDictation();
        StartSession();
        await session.CheckContinuous((FakeVoice)speech, false);
        StartSession();
        await session.CheckContinuous((FakeVoice)speech, true);
        if (!ChatFailure(13, "").Contains("certificado") || !ChatFailure(16, "401").Contains("chave") ||
            !ChatFailure(16, "402").Contains("créditos") || ChatFailure(16, "private").Contains("private"))
            throw new Exception("Chat diagnostics");
        var start = new System.Diagnostics.ProcessStartInfo();
        const string name = "OPENROUTER_API_KEY";
        start.EnvironmentVariables.Remove(name);
        SupplyKey(start, () => "  test-user  ");
        if (start.EnvironmentVariables[name] != "test-user") throw new Exception("User fallback");
        SupplyKey(start, () => "different");
        if (start.EnvironmentVariables[name] != "test-user") throw new Exception("Process priority");
        if (!Answer("log: brain error missing_key", "", 1).Contains(name)) throw new Exception("Missing key");
        if (screen.Checked || send.Enabled) throw new Exception("Start text only");
        screen.Checked = true;
        task.Text = "teste";
        if (send.Enabled) throw new Exception("Consent required");
        consent.Checked = true;
        task.Text = Smoke.Example;
        if (send.Enabled) throw new Exception("Editing should reset consent");
        consent.Checked = true;
        await Analyze();
        if (!reply.Text.Contains("Olá!") || screen.Checked || history.Count != 2 || send.Enabled)
            throw new Exception("Unexpected response " + reply.Text);
        Record("Segunda pergunta", "## Título\n**Destaque** e *itálico*\n- Item\n`arquivo`", true, false);
        if (reply.Text.Contains("**") || !reply.Text.Contains("•  Item") || !reply.Text.Contains("Destaque"))
            throw new Exception("Markdown");
        if (file == null || chats.Items.Count != 1 || ReadChat(file).Count != 2 ||
            Encoding.UTF8.GetString(File.ReadAllBytes(file)).Contains("Destaque"))
            throw new Exception("Encrypted history");
        using (var reopened = new Freefall(folder)) {
            if (reopened.chats.Items.Count != 1) throw new Exception("History list");
            reopened.chats.SelectedIndex = 0;
            if (reopened.history.Count != 4 || !reopened.history[1].FromScreen ||
                reopened.history[3].FromScreen || !reopened.reply.Text.Contains("Destaque") ||
                reopened.consent.Checked || reopened.screen.Checked) throw new Exception("Restore");
            reopened.DeleteChat();
            if (reopened.chats.Items.Count != 0 || File.Exists(file)) throw new Exception("Deletion");
        }
        ClearChat();
        LoadList();
        save.Checked = false;
        Record(Smoke.Example, "Olá!", true, true);
        if (file != null || Directory.GetFiles(folder).Length != 0) throw new Exception("Temporary chat");
        if (Answer("session x\r\nsay: Resposta em português.\r\n", "diagnóstico separado", 0) != "Resposta em português.")
            throw new Exception("Windows line endings");
        if (!Answer("say:   \r\n", "", 0).Contains("sem enviar")) throw new Exception("Empty reply");
        if (Answer("session x\nsay: Olá\nsay: mundo\nlog: end", "", 0) != "Olá" + Environment.NewLine + "mundo")
            throw new Exception("Multiple replies");
        var partialText = Answer("say: Parcial\nlog: brain error sem rede", "error: task stopped", 1);
        if (!partialText.Contains("Parcial") || !partialText.Contains("Falha")) throw new Exception("Partial reply");
        task.Text = "E depois?";
        if (!send.Enabled || consent.Visible) throw new Exception("Text mode");
        var json = new DataContractJsonSerializer(typeof(Payload));
        var body = (Payload)json.ReadObject(new MemoryStream(BuildBody(task.Text)));
        if (body.messages.Count != 4 || body.messages[2].content != "[Análise de tela 1]\nOlá!" ||
            body.messages[3].content != task.Text) throw new Exception("Lost context");
        ClearChat();
        Record("O que está na minha tela?", "Um cavalo em uma floresta.", true, true);
        body = (Payload)json.ReadObject(new MemoryStream(BuildBody("Pode me explicar melhor?")));
        if (!body.messages[0].content.Contains("módulo visual") || body.messages[0].content.Contains("cavalo") ||
            body.messages[2].content != "[Análise de tela 1]\nUm cavalo em uma floresta." ||
            body.messages[3].content != "Pode me explicar melhor?") throw new Exception("Screen follow-up");
        Record("E depois?", "Texto comum", true, false);
        Record("O que mudou?", "Uma planilha.", true, true);
        body = (Payload)json.ReadObject(new MemoryStream(BuildBody("Explique")));
        if (!body.messages[0].content.Contains("mais recente é [Análise de tela 2]") ||
            body.messages[4].content != "Texto comum" || !body.messages[6].content.StartsWith("[Análise de tela 2]"))
            throw new Exception("Screen ordering");
        for (int i = 0; i < 7; i++) Record("Pergunta " + i, "Resposta", true, false);
        if (Encoding.UTF8.GetString(BuildBody("Teste")).Contains("módulo visual"))
            throw new Exception("Expired screen context");
        if (history.Count != 12 || history[0].content != "Pergunta 1") throw new Exception("History bound");
        Record("falha", "erro", false, false);
        if (history[0].content != "Pergunta 1") throw new Exception("Error in history");
        ClearChat();
        if (history.Count != 0 || reply.Text.Replace("\r", "") != Welcome || task.TextLength != 0) throw new Exception("Reset");
        screen.Checked = true;
        task.Text = "wait";
        consent.Checked = true;
        var pending = Analyze();
        await Task.Delay(200);
        StopClient();
        await pending;
        if (!reply.Text.Contains("Análise interrompida.") || history.Count != 0) throw new Exception("Stop failed");
        if (!Answer("", "no terminal", 1).Contains("autorizar")) throw new Exception("Consent error");
        if (!Answer("", "CERTIFICATE_VERIFY_FAILED", 1).Contains("certificado")) throw new Exception("TLS error");
    }
}

class Smoke
{
    static int Worker()
    {
        var output = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false)) { AutoFlush = true };
        var input = new StreamReader(Console.OpenStandardInput(), new UTF8Encoding(false));
        string line;
        for (int n = 1; (line = input.ReadLine()) != null; n++) {
            if (line.Contains("\"content\":\"sai\"")) return 5;
            if (line.Contains("\"content\":\"falha\"")) { output.WriteLine("{\"code\":18,\"status\":0}"); continue; }
            if (line.Contains("\"content\":\"espera\"")) {
                output.WriteLine("{\"text\":\"metade\"}");
                System.Threading.Thread.Sleep(10000);
            }
            if (line.Contains("\"content\":\"leia\"")) {
                output.WriteLine("{\"text\":\"Primeira. Se\"}");
                System.Threading.Thread.Sleep(300);
                output.WriteLine("{\"text\":\"gunda\"}");
                output.WriteLine("{\"done\":true}");
                continue;
            }
            output.WriteLine("{\"text\":\"**par\"}");
            System.Threading.Thread.Sleep(300);
            output.WriteLine("{\"text\":\"cial** \\u00e9 " + n + "\"}");
            output.WriteLine("{\"done\":true,\"usage\":{\"total_tokens\":7}}");
        }
        return 0;
    }

    internal const string Example = "Descrição de \"teste\" & fim\\";
    // Like the client: any line that is not an answer to this question is skipped.
    static bool Reply(string id)
    {
        string line;
        while ((line = Console.ReadLine()) != null) {
            if (line == id + " yes") return true;
            if (line == id + " no") return false;
        }
        return false;
    }

    // The client's side of --ask-parent.
    static int Acting(string[] args)
    {
        Console.OutputEncoding = new UTF8Encoding(false);
        if (args[args.Length - 1] == "wait") { System.Threading.Thread.Sleep(10000); return 0; }
        if (args[args.Length - 1] == "hold") {
            // Leaves a program behind that keeps this one's output open.
            using (System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(
                Application.ExecutablePath, "--mode background wait") { UseShellExecute = false })) {}
            System.Threading.Thread.Sleep(10000);
            return 0;
        }
        if (Array.IndexOf(args, "--ask-parent") < 0 || args[args.Length - 1] != Example) return 3;
        if (args[1] == "drive") {
            Console.WriteLine("ask: {\"id\":\"drive\",\"kind\":\"drive\",\"text\":\"any app\",\"seconds\":120}");
            if (!Reply("drive")) return 4;
        }
        Console.WriteLine("session test");
        Console.WriteLine("ask: {\"id\":\"consent\",\"kind\":\"consent\",\"text\":\"OpenRouter\",\"seconds\":120}");
        bool yes = Reply("consent");
        Console.WriteLine("ask-closed: consent");
        if (!yes) { Console.Error.WriteLine("error: no screen sent: you did not accept"); return 1; }
        Console.WriteLine("ask: {\"id\":\"k1\",\"kind\":\"confirm\",\"text\":\"press #2 (button \\\"Delete\\\")\",\"seconds\":45}");
        yes = Reply("k1");
        Console.WriteLine("ask-closed: k1");
        if (!yes) { Console.Error.WriteLine("error: task stopped"); return 1; }
        Console.WriteLine("say: Notas apagadas");
        return 0;
    }

    // The stdin and stdout side of src/freefall/audio/dictation.py.
    static int Dictating()
    {
        string line;
        int count = 0;
        while ((line = Console.ReadLine()) != null) {
            if (line == "cancel") { Console.WriteLine("{\"turn\": 4, \"event\": \"text\", \"text\": \"tarde\"}"); continue; }
            if (!line.StartsWith("start ", StringComparison.Ordinal)) continue; // Like the real one.
            string turn = "{\"turn\": " + line.Substring(6) + ", \"event\": ";
            switch (++count) {
                case 1:
                    Console.WriteLine(turn + "\"listening\"}");
                    Console.WriteLine(turn + "\"heard\"}");
                    Console.WriteLine(turn + "\"text\", \"text\": \"Onde fica o ba\\u00fa?\"}");
                    break;
                case 2: Console.WriteLine(turn + "\"text\", \"text\": \"\"}"); break;
                case 3: Console.WriteLine(turn + "\"error\", \"code\": \"muted\"}"); break;
                case 5: return 1;
            }
        }
        return 0;
    }

    [STAThread]
    static int Main(string[] args)
    {
        if (args.Length > 0 && args[0] == "-I") return Worker();
        if (args.Length > 0) {
            if (args.Length > 1 && (args[1] == "background" || args[1] == "drive")) return Acting(args);
            if (args.Length == 1 && args[0] == "dictation") return Dictating();
            if (args.Length == 1 && args[0] == "install") {
                Console.WriteLine("progress 0.42\nprogress 1.00\nready");
                return 0;
            }
            if (args.Length != 4 || args[0] != "--mode" || args[1] != "dry-run" || args[2] != "--text") return 2;
            if (args[3] == "wait") System.Threading.Thread.Sleep(10000);
            if (args[3] != Example) return 3;
            Console.OutputEncoding = new UTF8Encoding(false);
            Console.WriteLine("session test\nsay: Olá!");
            return 0;
        }
        int result = 1;
        string directory = Path.Combine(Path.GetTempPath(), Guid.NewGuid().ToString("N"));
        var window = new Freefall(Application.ExecutablePath, directory);
        window.Shown += async delegate {
            try { await window.Check(); result = 0; }
            catch (Exception ex) { Console.Error.WriteLine(ex); }
            finally { window.Close(); }
        };
        Application.Run(window);
        if (Directory.Exists(directory)) Directory.Delete(directory, true);
        return result;
    }
}
