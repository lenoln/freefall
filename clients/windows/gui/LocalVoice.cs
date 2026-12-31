using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Forms;

// Speech recognition on this computer. The bundled Python opens the microphone and
// runs the model (src/freefall/audio/dictation.py). This window only sees the text.
internal sealed partial class Freefall
{
    // The same names as MODELS in src/freefall/audio/local_speech.py. The last file is
    // the last one downloaded, and each file only gets its name after its hash matched.
    const string VoiceModel = "parakeet:v3", VoiceFolder = "parakeet-tdt-0.6b-v3-int8",
        VoiceLastFile = "encoder-model.int8.onnx", VoiceSize = "670 MB";

    string BrainPython
    {
        get {
            return Path.Combine(Path.GetDirectoryName(Path.GetDirectoryName(client)),
                "brain", "python", "python.exe");
        }
    }

    static string VoiceModelFolder
    {
        get {
            string root = Environment.GetEnvironmentVariable("FREEFALL_MODELS_DIR");
            if (String.IsNullOrEmpty(root)) root = Path.Combine(Environment.GetFolderPath(
                Environment.SpecialFolder.UserProfile), ".freefall", "models");
            return Path.Combine(root, VoiceFolder);
        }
    }

    bool LocalVoiceReady
    {
        get { return File.Exists(BrainPython) && File.Exists(Path.Combine(VoiceModelFolder, VoiceLastFile)); }
    }

    static ProcessStartInfo VoiceProcess(string python, string arguments)
    {
        var start = new ProcessStartInfo(python, arguments) {
            UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8,
            WorkingDirectory = Path.GetDirectoryName(python)
        };
        start.EnvironmentVariables.Remove("OPENROUTER_API_KEY"); // Speech never needs the key.
        return start;
    }

    static void EndProcess(Process p)
    {
        try { if (!p.HasExited) p.Kill(); }
        catch (InvalidOperationException) {}
        catch (System.ComponentModel.Win32Exception) {}
        p.Dispose();
    }

    [DataContract]
    sealed class DictationEvent
    {
        [DataMember] public int turn { get; set; }
        [DataMember(Name = "event")] public string kind { get; set; }
        [DataMember] public string text { get; set; }
        [DataMember] public string code { get; set; }
    }

    // One Python for all questions: loading the model takes seconds, a question does not.
    sealed class LocalDictation : IDisposable
    {
        readonly ProcessStartInfo info;
        readonly SynchronizationContext ui = SynchronizationContext.Current;
        Process worker;
        int turn;
        Action<string> progress, finished;

        // Why the last turn ended without text, or null when nobody spoke.
        public string Problem { get; private set; }

        public LocalDictation(ProcessStartInfo start) { info = start; }

        public void Warm()
        {
            if (worker != null) return;
            var p = new Process { StartInfo = info };
            try {
                p.OutputDataReceived += delegate(object sender, DataReceivedEventArgs e) {
                    string line = e.Data;
                    ui.Post(delegate { Receive(p, line); }, null);
                };
                p.Start();
                p.BeginOutputReadLine();
                p.BeginErrorReadLine(); // Drained, so a full pipe never blocks the worker.
            } catch { p.Dispose(); throw; }
            worker = p;
            // A game comes first when every core is busy.
            try { p.PriorityClass = ProcessPriorityClass.BelowNormal; }
            catch (InvalidOperationException) {}
            catch (System.ComponentModel.Win32Exception) {}
        }

        // keep: the microphone stays open until someone speaks.
        public void Start(Action<string> status, Action<string> done, bool keep = false)
        {
            string command = "start " + (turn + 1) + (keep ? " keep" : "");
            Problem = null;
            turn++;
            progress = status;
            finished = done;
            status("Preparando o microfone…");
            if (worker == null || !Send(command)) {
                Drop();
                Warm();
                if (!Send(command)) { finished = null; throw new IOException(); }
            }
        }

        public void Stop()
        {
            if (finished == null) return;
            finished = null;
            turn++;
            // Without an answer to the cancel, the microphone could stay open.
            if (!Send("cancel")) Drop();
        }

        bool Send(string command)
        {
            try {
                // With a UTF-8 console, .NET has already sent a byte order mark on
                // this pipe: the first line break keeps it off the command.
                byte[] line = Encoding.ASCII.GetBytes("\n" + command + "\n");
                worker.StandardInput.BaseStream.Write(line, 0, line.Length);
                worker.StandardInput.BaseStream.Flush();
                return true;
            } catch (IOException) { return false; }
            catch (InvalidOperationException) { return false; }
        }

        void Receive(Process sender, string line)
        {
            if (sender != worker) return;
            if (line == null) { // The worker ended.
                Drop();
                End(null, "A voz local parou. Tente de novo.");
                return;
            }
            DictationEvent item;
            try {
                using (var stream = new MemoryStream(Encoding.UTF8.GetBytes(line)))
                    item = (DictationEvent)new DataContractJsonSerializer(typeof(DictationEvent)).ReadObject(stream);
            } catch (SerializationException) { return; }
            if (item.turn != turn || finished == null) return;
            switch (item.kind) {
                case "listening": progress("● Microfone ligado • pode falar"); break;
                case "heard": progress("Transcrevendo neste computador…"); break;
                case "text": End(item.text, null); break;
                case "error": End(null, Explain(item.code)); break;
            }
        }

        static string Explain(string code)
        {
            switch (code) {
                case "model": return "Falha no modelo de voz. Baixe de novo em Voz e jogo.";
                case "runtime": return "Instale o Visual C++ Redistributable x64 da Microsoft.";
                case "muted": return "Microfone mudo ou bloqueado no Windows.";
                case "missing": return "Microfone escolhido não encontrado. Confira na aba Som.";
                default: return "Microfone indisponível. Confira no Windows.";
            }
        }

        void End(string text, string problem)
        {
            var done = finished;
            finished = null;
            Problem = problem;
            if (done != null) done(text);
        }

        void Drop()
        {
            var old = worker;
            worker = null;
            if (old != null) EndProcess(old);
        }

        public void Dispose() { finished = null; Drop(); }
    }

    // The download of the model, with its own row in "Voz e jogo".
    sealed class VoiceInstall : IDisposable
    {
        readonly ProcessStartInfo info;
        readonly SynchronizationContext ui = SynchronizationContext.Current;
        readonly Action<string> status;
        readonly Action<bool> finished;
        Process process;
        bool ready;
        string error = "";

        public VoiceInstall(ProcessStartInfo start, Action<string> show, Action<bool> done)
        {
            info = start;
            status = show;
            finished = done;
        }

        public void Start()
        {
            var p = new Process { StartInfo = info };
            try {
                p.OutputDataReceived += delegate(object sender, DataReceivedEventArgs e) {
                    string line = e.Data;
                    ui.Post(delegate { Receive(line); }, null);
                };
                p.Start();
                p.BeginOutputReadLine();
                p.BeginErrorReadLine();
            } catch { p.Dispose(); throw; }
            process = p;
            status("Baixando a voz local… 0%");
        }

        void Receive(string line)
        {
            if (process == null) return;
            if (line == null) {
                Dispose();
                if (!ready) status(error == "" ? "O download parou. Tente de novo." : error);
                finished(ready);
                return;
            }
            var step = Regex.Match(line, @"^progress (\d)\.(\d\d)$");
            if (step.Success)
                status("Baixando a voz local… " + Int32.Parse(step.Groups[1].Value + step.Groups[2].Value) + "%");
            else if (line == "ready") ready = true;
            else if (line.StartsWith("error ", StringComparison.Ordinal))
                error = line.Contains("Cannot") ? "Não foi possível salvar o modelo. Confira o espaço em disco." :
                    "Falha no download. Confira a internet e tente de novo.";
        }

        public void Dispose()
        {
            var old = process;
            process = null;
            if (old == null) return;
            try { if (!old.HasExited) { old.Kill(); old.WaitForExit(3000); } }
            catch (InvalidOperationException) {}
            catch (System.ComponentModel.Win32Exception) {}
            old.Dispose();
            // A stopped download leaves its unfinished file behind.
            try { foreach (string part in Directory.GetFiles(VoiceModelFolder, "*.part")) File.Delete(part); }
            catch (IOException) {}
            catch (UnauthorizedAccessException) {}
        }
    }

    sealed partial class SettingsDialog
    {
        readonly Label voiceStatus = new Label();
        readonly Button voiceButton = new Button();
        VoiceInstall install;

        void SetupLocalVoice(Control tab)
        {
            Put(tab, voiceStatus, "", 18, 322, 336, 66);
            voiceStatus.ForeColor = Teal;
            Put(tab, voiceButton, "", 362, 330, 146, 38);
            voiceButton.Click += delegate { ToggleInstall(); };
            FormClosed += delegate { if (install != null) install.Dispose(); };
            ShowLocalVoice();
        }

        void ShowLocalVoice()
        {
            bool ready = app.LocalVoiceReady;
            voiceStatus.Text = ready ?
                "Voz local instalada. Ditar e o microfone local reconhecem a fala neste computador, sem internet." :
                "Voz local: reconhece português neste computador, sem Win + H. Baixe uma vez (" + VoiceSize + ", do Hugging Face).";
            voiceButton.Text = ready ? "Remover" : "Baixar";
            voiceButton.Enabled = File.Exists(app.BrainPython);
            if (!voiceButton.Enabled) voiceStatus.Text = "A voz local precisa do Freefall instalado neste computador.";
        }

        void ToggleInstall()
        {
            if (install != null) {
                install.Dispose();
                install = null;
                ShowLocalVoice();
                return;
            }
            if (app.LocalVoiceReady) {
                if (MessageBox.Show(this, "Remover o modelo de voz deste computador?", "Voz local",
                    MessageBoxButtons.YesNo, MessageBoxIcon.Question, MessageBoxDefaultButton.Button2) != DialogResult.Yes) return;
                app.DropSpeech(); // The model file is open while the worker runs.
                try { Directory.Delete(VoiceModelFolder, true); }
                catch (IOException) { MessageBox.Show(this, "O modelo está em uso. Tente de novo em alguns segundos."); }
                catch (UnauthorizedAccessException) { MessageBox.Show(this, "O modelo está em uso. Tente de novo em alguns segundos."); }
                ShowLocalVoice();
                return;
            }
            install = new VoiceInstall(VoiceProcess(app.BrainPython,
                "-I -B -m freefall.cli speech-model install " + VoiceModel),
                delegate(string text) { voiceStatus.Text = text; },
                delegate(bool ok) {
                    install = null;
                    if (ok) { app.DropSpeech(); ShowLocalVoice(); }
                    else voiceButton.Text = "Baixar";
                });
            try { install.Start(); voiceButton.Text = "Cancelar"; }
            catch (Exception) { install = null; voiceStatus.Text = "Não foi possível iniciar o Python do Freefall."; }
        }
    }

    void DropSpeech()
    {
        if (speech != null) speech.Dispose();
        speech = null;
    }
}
