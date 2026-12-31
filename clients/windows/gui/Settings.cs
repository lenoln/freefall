using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Net;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Security.Cryptography;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed partial class Freefall
{
    const string DefaultModel = "anthropic/claude-haiku-5.5";
    const string Cloud = "OpenRouter", Ollama = "Ollama", Studio = "LM Studio";
    readonly Button settings = new Button();
    readonly Label notice = new Label();
    Preferences prefs = new Preferences();
    string PrefFile { get { return Path.Combine(folder, "preferencias.dat"); } }
    string UsageLine = "Ainda sem consumo informado nesta sessão.";
    long tokens;
    decimal cost;
    int unpriced;
    bool HasLegacy { get { return !prefs.Local && prefs.Vision == DefaultModel && !prefs.Gamer && String.IsNullOrEmpty(prefs.Memory); } }

    [DataContract]
    sealed class Preferences
    {
        [DataMember] public string Server = Cloud;
        [DataMember] public string TextModel = DefaultModel, Vision = DefaultModel;
        [DataMember] public int OllamaPort = 11434, StudioPort = 1234;
        [DataMember] public bool Gamer, Wake;
        [DataMember] public string Memory = "", Voice = "";
        [DataMember] public string Microphone = "", Speaker = ""; // "": the Windows default
        [DataMember] public int Rate = 0, Volume = 100;

        [DataMember] public int Context = 4096, Minutes = 5, Pixels = 1280;
        [DataMember] public bool Think, Preload;
        public int PhotoLimit { get { return Server == Ollama ? Pixels : Int32.MaxValue; } }
        [OnDeserializing]
        void Defaults(StreamingContext source) { Context = 4096; Minutes = 5; Pixels = 1280; }

        public bool Local { get { return Server != Cloud; } }
        public int Port { get { return Server == Ollama ? OllamaPort : StudioPort; } }
        public bool Valid() {
            return (Server == Cloud || Server == Ollama || Server == Studio) &&
                OllamaPort > 0 && OllamaPort <= 65535 && StudioPort > 0 && StudioPort <= 65535 &&
                Rate >= -10 && Rate <= 10 && Volume >= 0 && Volume <= 100 &&
                Context >= 512 && Context <= 262144 && Minutes >= 1 && Minutes <= 1440 &&
                Pixels >= 320 && Pixels <= 7680 && ValidModel(TextModel) && ValidModel(Vision);
        }
        public string Style() {
            return (Gamer ? " Modo gamer: dê a informação mais útil primeiro, em até duas frases curtas, sem listas, salvo pedido de detalhes." : "") +
                (String.IsNullOrWhiteSpace(Memory) ? "" : " Preferências fornecidas pelo usuário: " + Memory);
        }
    }

    static bool IsCloudModel(string id)
    {
        return id.EndsWith(":cloud", StringComparison.OrdinalIgnoreCase) ||
            id.EndsWith("-cloud", StringComparison.OrdinalIgnoreCase);
    }

    static bool ValidModel(string id)
    {
        return !String.IsNullOrWhiteSpace(id) && id.Length <= 256 &&
            id.IndexOfAny(new char[] {'\n','\r','\0'}) < 0;
    }

    void WritePrefs(Preferences choice)
    {
        if (!choice.Valid()) throw new InvalidDataException();
        Directory.CreateDirectory(folder);
        string temp = PrefFile + Guid.NewGuid().ToString("N") + ".tmp";
        try {
            using (var data = new MemoryStream()) {
                new DataContractJsonSerializer(typeof(Preferences)).WriteObject(data, choice);
                File.WriteAllBytes(temp, ProtectedData.Protect(data.ToArray(), null, DataProtectionScope.CurrentUser));
            }
            if (File.Exists(PrefFile)) File.Replace(temp, PrefFile, null);
            else File.Move(temp, PrefFile);
        } finally { if (File.Exists(temp)) File.Delete(temp); }
    }

    void LoadPrefs()
    {
        if (!File.Exists(PrefFile)) return;
        try {
            using (var data = new MemoryStream(ProtectedData.Unprotect(File.ReadAllBytes(PrefFile), null, DataProtectionScope.CurrentUser))) {
                var saved = (Preferences)new DataContractJsonSerializer(typeof(Preferences)).ReadObject(data);
                if (saved == null || !saved.Valid()) throw new InvalidDataException();
                prefs = saved;
            }
        } catch (Exception) {
            // Never silently switch to a hosted service after a settings error.
            prefs = new Preferences { Server = Ollama, TextModel = "", Vision = "" };
        }
    }

    readonly List<string> benchmarks = new List<string>();
    string readiness = "";
    bool polling;
    volatile int readinessVersion;

    static string Readiness(Preferences choice, string memory)
    {
        var ready = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (string row in memory.Split(new[] { Environment.NewLine }, StringSplitOptions.RemoveEmptyEntries)) {
            int sep = row.IndexOf("  •  ", StringComparison.Ordinal);
            if (sep > 0) ready.Add(row.Substring(0, sep));
        }
        return "Voz: " + (ready.Contains(choice.TextModel) ? "pronta" : "sem carga") +
            " • Foto: " + (ready.Contains(choice.Vision) ? "pronta" : "sem carga");
    }

    async Task CheckReady(bool startup)
    {
        var choice = prefs;
        if (choice.Server != Ollama || !choice.Valid() || polling || IsDisposed) return;
        int ticket = ++readinessVersion;
        polling = true;
        try {
            if (startup && choice.Preload) {
                readiness = "Carregando modelos…";
                RefreshProvider();
                await Task.Run(() => {
                    foreach (string id in new HashSet<string> { choice.TextModel, choice.Vision }) {
                        if (ticket != readinessVersion) return;
                        try {
                            Inspect(choice.OllamaPort, id);
                            Request(choice.OllamaPort, "/api/generate", new ManageRequest {
                                model = id, keep_alive = choice.Minutes + "m",
                                options = new ModelOptions { num_ctx = choice.Context }
                            });
                        } catch (Exception) { /* /api/ps reports what actually loaded. */ }
                    }
                });
            }
            string memory = await Task.Run(() => Loaded(choice.OllamaPort));
            if (ticket == readinessVersion) readiness = Readiness(choice, memory);
        } catch (Exception) {
            if (ticket == readinessVersion) readiness = "Ollama indisponível";
        } finally {
            polling = false;
            if (!IsDisposed && active == null && prefs == choice) RefreshProvider();
        }
    }

    static Catalog ReadBenchmark(Stream stream, System.Diagnostics.Stopwatch watch)
    {
        var parser = new DataContractJsonSerializer(typeof(Catalog));
        double? first = null;
        using (var reader = new StreamReader(stream)) {
            string line;
            while ((line = reader.ReadLine()) != null) {
                if (String.IsNullOrWhiteSpace(line)) continue;
                double received = watch.Elapsed.TotalSeconds;
                using (var data = new MemoryStream(System.Text.Encoding.UTF8.GetBytes(line))) {
                    var chunk = (Catalog)parser.ReadObject(data);
                    if (!first.HasValue && !String.IsNullOrEmpty(chunk.response)) first = received;
                    if (chunk.done) {
                        chunk.FirstToken = first;
                        return chunk;
                    }
                }
            }
        }
        throw new InvalidDataException();
    }

    void SetupSettings()
    {
        var timer = new Timer { Interval = 15000 };
        Shown += async delegate { timer.Start(); await CheckReady(true); };
        timer.Tick += async delegate { if (active == null && session == null) await CheckReady(false); };
        FormClosed += delegate { readinessVersion++; timer.Dispose(); };
        Place(settings, "IA e configurações", 16, 168, 196, 38);
        settings.Parent = reset.Parent;
        settings.FlatStyle = FlatStyle.Flat;
        settings.FlatAppearance.BorderSize = 0;
        settings.BackColor = Color.FromArgb(50, 76, 91);
        settings.ForeColor = Color.White;
        settings.Font = tag;
        settings.Click += async delegate {
            Silence();
            using (var dialog = new SettingsDialog(this)) dialog.ShowDialog(this);
            Warm();
            readiness = "";
            RefreshProvider();
            await CheckReady(false);
        };
        RefreshProvider();
    }

    void RefreshProvider()
    {
        state.AutoEllipsis = true;
        state.ForeColor = act.Checked ? Color.FromArgb(176, 74, 0) : Teal;
        state.Text = screen.Checked ? "Analisar tela • " + prefs.Server : "Conversa  •  " + prefs.Server + "  •  " + prefs.TextModel;
        if (prefs.Server == Ollama && readiness != "" && !screen.Checked) state.Text = readiness;
        if (act.Checked) state.Text = "MODO AÇÕES  •  age no computador";
        if (!prefs.Valid()) state.Text = "Revise as configurações de IA";
        notice.Text = !prefs.Valid() ? "Selecione os modelos em IA e configurações." :
            prefs.Server + " recebe a pergunta e até 6 trocas anteriores, inclusive descrições da tela." +
            (prefs.Local ? " Servidor neste computador." : " Pode haver cobrança.");
    }

    [DataContract]
    sealed class Catalog
    {
        [DataMember] public List<string> capabilities;
        [DataMember] public string remote_host { get; set; }
        [DataMember] public string remote_model { get; set; }
        [DataMember] public string response { get; set; }
        public double? FirstToken;
        [DataMember] public long? load_duration { get; set; }
        [DataMember] public long eval_count { get; set; }
        [DataMember] public long eval_duration { get; set; }
        [DataMember] public bool done;
        [DataMember] public List<ModelInfo> data { get; set; }
        [DataMember] public List<ModelInfo> models { get; set; }
    }
    [DataContract]
    sealed class ModelInfo
    {
        [DataMember] public long size { get; set; }
        [DataMember] public long size_vram { get; set; }
        [DataMember] public string id { get; set; }
        [DataMember] public string name { get; set; }
        [DataMember] public string remote_host { get; set; }
        [DataMember] public string remote_model { get; set; }
    }

    [DataContract]
    sealed class ManageRequest
    {
        [DataMember] public string model;
        [DataMember(EmitDefaultValue=false)] public string prompt, keep_alive;
        [DataMember(EmitDefaultValue=false)] public ModelOptions options;
        [DataMember(EmitDefaultValue=false)] public bool? think;
        [DataMember] public bool stream = false;
    }

    [DataContract]
    sealed class ModelOptions
    {
        [DataMember] public int num_ctx, num_predict = 64;
    }

    static Catalog Request(int port, string path, ManageRequest body = null, System.Diagnostics.Stopwatch watch = null)
    {
        if (port < 1 || port > 65535) throw new ArgumentException();
        var query = WebRequest.CreateHttp("http://127.0.0.1:" + port + path);
        query.Proxy = null;
        query.AllowAutoRedirect = false;
        query.Timeout = query.ReadWriteTimeout = path == "/api/generate" ? 180000 : 5000;
        if (body != null) {
            query.Method = "POST";
            query.ContentType = "application/json";
            using (var input = query.GetRequestStream())
                new DataContractJsonSerializer(typeof(ManageRequest)).WriteObject(input, body);
        }
        using (var response = (HttpWebResponse)query.GetResponse())
        using (var stream = response.GetResponseStream()) {
            if (response.StatusCode != HttpStatusCode.OK) throw new InvalidDataException();
            if (watch != null) return ReadBenchmark(stream, watch);
            return (Catalog)new DataContractJsonSerializer(typeof(Catalog)).ReadObject(stream);
        }
    }

    static Catalog Inspect(int port, string id)
    {
        if (!ValidModel(id) || IsCloudModel(id)) throw new InvalidDataException();
        var info = Request(port, "/api/show", new ManageRequest { model = id });
        if (!String.IsNullOrEmpty(info.remote_host) || !String.IsNullOrEmpty(info.remote_model))
            throw new InvalidDataException();
        return info;
    }

    static string TestReport(string id, string speed, string memory)
    {
        foreach (string line in memory.Split(new[] { Environment.NewLine }, StringSplitOptions.RemoveEmptyEntries))
            if (line.StartsWith(id + "  •  ", StringComparison.OrdinalIgnoreCase))
                return line + "  •  " + speed;
        return id + "  •  " + speed;
    }

    static string Loaded(int port)
    {
        var lines = new List<string>();
        foreach (var item in Request(port, "/api/ps").models) {
            long gpu = Math.Max(0, Math.Min(item.size, item.size_vram));
            string device = gpu == 0 ? "CPU" : gpu == item.size ? "GPU" : "CPU + GPU";
            lines.Add(String.Format("{0}  •  {1}  •  {2:0.0} GB ({3:0.0} na GPU)",
                item.name, device, item.size / 1e9, gpu / 1e9));
        }
        return lines.Count == 0 ? "Nenhum modelo carregado." : String.Join(Environment.NewLine, lines);
    }

    static List<string> Discover(string server, int port)
    {
        if ((server != Ollama && server != Studio) || port < 1 || port > 65535) throw new ArgumentException();
        var result = Request(port, server == Ollama ? "/api/tags" : "/v1/models");
        var ids = new List<string>();
        foreach (var m in (server == Ollama ? result.models : result.data) ?? new List<ModelInfo>()) {
            string id = server == Ollama ? m.name : m.id;
            if (!ValidModel(id) || !String.IsNullOrEmpty(m.remote_host) || !String.IsNullOrEmpty(m.remote_model) ||
                IsCloudModel(id)) continue;
            if (!ids.Contains(id)) ids.Add(id);
        }
        ids.Sort(StringComparer.OrdinalIgnoreCase);
        return ids;
    }

    [DataContract]
    sealed class Usage
    {
        [DataMember] public long total_tokens { get; set; }
        [DataMember] public decimal? cost { get; set; }
    }

    void CountUsage(string output)
    {
        using (var stream = new MemoryStream(System.Text.Encoding.UTF8.GetBytes(output))) {
            var response = (Completion)new DataContractJsonSerializer(typeof(Completion)).ReadObject(stream);
            if (response.usage != null) tokens += response.usage.total_tokens;
            if (!prefs.Local) {
                if (response.usage != null && response.usage.cost.HasValue) cost += response.usage.cost.Value;
                else unpriced++;
            }
            UsageLine = "Tokens informados: " + tokens + "   •   OpenRouter: US$ " + cost.ToString("0.000000") +
                (unpriced > 0 ? "\r\nConsultas sem preço informado: " + unpriced : "");
        }
    }

    sealed partial class SettingsDialog : Form
    {
        readonly Freefall app;
        readonly ComboBox provider = new ComboBox(), chat = new ComboBox(), vision = new ComboBox(), voices = new ComboBox();
        readonly NumericUpDown port = new NumericUpDown(), volume = new NumericUpDown(), speed = new NumericUpDown();
        readonly Label status = new Label();
        readonly Button find = new Button();
        readonly CheckBox gamer = new CheckBox(), wake = new CheckBox();
        readonly TextBox memory = new TextBox();
        readonly Dictionary<string, List<string>> catalogs = new Dictionary<string, List<string>>();
        readonly Dictionary<string, int> ports = new Dictionary<string, int>();
        bool switching;
        string Provider { get { return (string)provider.SelectedItem; } }

        readonly TabPage localTab = new TabPage("Ollama");
        readonly NumericUpDown context = new NumericUpDown(), minutes = new NumericUpDown(), pixels = new NumericUpDown();
        readonly CheckBox preload = new CheckBox();
        readonly TextBox reports = new TextBox { ReadOnly = true, Multiline = true, ScrollBars = ScrollBars.Vertical };
        readonly CheckBox thinking = new CheckBox();
        readonly ComboBox target = new ComboBox();
        readonly TextBox running = new TextBox();
        readonly TextBox result = new TextBox { ReadOnly = true, Multiline = true, BorderStyle = BorderStyle.None, BackColor = Color.White };
        readonly Button copyTest = new Button();
        string report;
        readonly Dictionary<string, HashSet<string>> noVision = new Dictionary<string, HashSet<string>>();
        int refreshId;

        void SetupLocal(Preferences p)
        {
            string[] labels = { "Econômico", "Gamer", "Qualidade" };
            for (int i = 0; i < 3; i++) {
                int index = i;
                var button = new Button();
                Put(localTab, button, labels[i], 14 + 171*i, 10, 161, 34);
                button.Click += delegate {
                    chat.Text = index == 2 ? "qwen3.5:9b" : "qwen3.5:2b";
                    vision.Text = index == 0 ? "qwen3.5:2b" : "qwen3.5:9b";
                    target.SelectedIndex = target.Items.IndexOf(chat.Text);
                    context.Value = 2048 << index;
                    pixels.Value = new int[] {960,1280,1920}[index];
                    thinking.Checked = index == 2;
                    gamer.Checked = index == 1;
                    result.Text = "Conversa: " + chat.Text + "   •   Foto: " + vision.Text + Environment.NewLine + "Clique em Salvar para aplicar.";
                };
            }
            Put(localTab, new Label(), "Contexto (tokens)", 14, 53, 166, 24);
            Put(localTab, new Label(), "Manter (min)", 185, 53, 160, 24);
            Put(localTab, new Label(), "Foto máx. (px)", 356, 53, 165, 24);
            Put(localTab, context, "", 14, 78, 154, 30);
            Put(localTab, minutes, "", 185, 78, 154, 30);
            Put(localTab, pixels, "", 356, 78, 154, 30);
            context.Maximum = 262144; context.Minimum = 512; context.Increment = 512; context.Value = p.Context;
            minutes.Maximum = 1440; minutes.Minimum = 1; minutes.Value = p.Minutes;
            pixels.Maximum = 7680; pixels.Minimum = 320; pixels.Increment = 160; pixels.Value = p.Pixels;
            Put(localTab, thinking, "Thinking • raciocínio prolongado quando disponível", 14, 112, 508, 28);
            thinking.Checked = p.Think;
            Put(localTab, target, "", 14, 148, 344, 30);
            target.DropDownStyle = ComboBoxStyle.DropDownList;
            var update = new Button();
            Put(localTab, update, "Atualizar lista", 362, 146, 155, 32);
            update.Click += async delegate { await Search(Ollama); };
            string[] actions = { "Carregar", "Descarregar", "Testar velocidade" };
            foreach (string action in actions) {
                var b = new Button();
                Put(localTab, b, action, 14 + Array.IndexOf(actions, action)*171, 186, 161, 34);
                b.Click += async delegate { await Manage(action); };
            }
            result.ScrollBars = ScrollBars.Vertical;
            Put(localTab, result, "O teste envia apenas uma pergunta fixa de texto.", 14, 226, 338, 52);
            Put(localTab, copyTest, "Copiar resultado", 356, 230, 161, 36);
            copyTest.Enabled = false;
            result.TextChanged += delegate {
                report = null;
                copyTest.Enabled = false;
                copyTest.Text = "Copiar resultado";
            };
            copyTest.Click += delegate {
                if (String.IsNullOrEmpty(report)) return;
                try {
                    Clipboard.SetText(report);
                    copyTest.Text = "Copiado!";
                } catch (System.Runtime.InteropServices.ExternalException) {
                    result.Focus();
                    result.SelectAll();
                    MessageBox.Show(this, "Área de transferência ocupada. Tente novamente ou use Ctrl+C.");
                }
            };
            result.ForeColor = Teal;
            Put(localTab, new Label(), "Na memória do Ollama • tamanho total e parcela na GPU", 14, 278, 510, 24);
            running.Multiline = running.ReadOnly = true;
            running.ScrollBars = ScrollBars.Vertical;
            Put(localTab, running, "", 14, 304, 503, 78);
        }

        async Task Manage(string action)
        {
            string id = target.Text;
            if (!ValidModel(id)) { result.Text = "Escolha um modelo instalado."; return; }
            int number = ports[Ollama];
            bool test = action == "Testar velocidade";
            var request = new ManageRequest { model = id, stream = test, keep_alive = action == "Descarregar" ? "0s" : minutes.Value + "m",
                options = new ModelOptions { num_ctx = (int)context.Value } };
            bool think = thinking.Checked;
            result.Text = action + " • " + id + "…";
            localTab.Parent.Enabled = false;
            try {
                string message = await Task.Run(() => {
                    var info = Inspect(number, id);
                    if (test) {
                        request.prompt = "Conte de um a vinte por extenso em português, separando os números por vírgula.";
                        if (info.capabilities != null && info.capabilities.Contains("thinking")) request.think = think;
                    }
                    var watch = System.Diagnostics.Stopwatch.StartNew();
                    var response = Request(number, "/api/generate", request, test ? watch : null);
                    watch.Stop();
                    if (!response.done) throw new InvalidDataException();
                    if (!test) return action + " • solicitação concluída.";
                    return String.Format("Total {0:0.00}s • Carga {1} • Geração {2}", watch.Elapsed.TotalSeconds,
                        response.load_duration.HasValue ? (response.load_duration.Value / 1e9).ToString("0.00") + "s" : "—",
                        response.eval_duration > 0 ? (response.eval_duration / 1e9).ToString("0.00") + "s" : "—") +
                        " • 1º token " + (response.FirstToken.HasValue ? response.FirstToken.Value.ToString("0.00") + "s" : "sem texto") +
                        (response.eval_duration > 0 ? String.Format(" • {0:0.0} tokens/s", response.eval_count * 1e9 / response.eval_duration) : "");
                });
                if (IsDisposed) return;
                result.Text = message;
                string memory = await ShowLoaded(number);
                if (test && !IsDisposed) {
                    report = TestReport(id, message, memory);
                    app.benchmarks.Insert(0, DateTime.Now.ToString("HH:mm:ss") + " • " + report +
                        " • Contexto " + request.options.num_ctx + " • Thinking " +
                        (request.think.HasValue ? (think ? "sim" : "não") : "n/d"));
                    if (app.benchmarks.Count > 50) app.benchmarks.RemoveAt(50);
                    reports.Text = String.Join(Environment.NewLine + Environment.NewLine, app.benchmarks);
                    copyTest.Enabled = true;
                }
            } catch (Exception) {
                if (!IsDisposed) result.Text = "Falha no Ollama. Confira o modelo local, a porta e a memória disponível.";
            } finally { if (!IsDisposed) localTab.Parent.Enabled = true; }
        }

        async Task<string> ShowLoaded(int number)
        {
            string value;
            int ticket = ++refreshId;
            try { value = await Task.Run(() => Loaded(number)); }
            catch (Exception) { value = "Não foi possível consultar a memória do Ollama."; }
            if (!IsDisposed && ticket == refreshId && ports[Ollama] == number) running.Text = value;
            return value;
        }

        public SettingsDialog(Freefall owner)
        {
            app = owner;
            var p = app.prefs;
            Text = "Freefall PT 2.9.3   •   Configurações";
            Font = owner.Font;
            ForeColor = Ink;
            ClientSize = new Size(574, 510);
            MaximizeBox = MinimizeBox = false;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            StartPosition = FormStartPosition.CenterParent;
            var tabs = new TabControl { Bounds = new Rectangle(14, 14, 546, 426) };
            Controls.Add(tabs);
            var models = new TabPage("Seleção de IA");
            var voice = new TabPage("Voz e jogo");
            var personal = new TabPage("Memória e uso");
            var sound = new TabPage("Som");
            var tests = new TabPage("Testes");
            tabs.TabPages.AddRange(new TabPage[] { models, localTab, tests, voice, sound, personal });
            Put(tests, preload, "Carregar os modelos ao abrir o Freefall com Ollama", 14, 12, 510, 32);
            preload.Checked = p.Preload;
            Put(tests, new Label(), "Últimos 50 testes desta sessão • mais recentes primeiro", 14, 56, 510, 28);
            Put(tests, reports, String.Join(Environment.NewLine + Environment.NewLine, app.benchmarks), 14, 88, 506, 238);
            var copyAll = new Button();
            Put(tests, copyAll, "Copiar histórico", 14, 338, 180, 38);
            copyAll.Click += delegate {
                if (reports.TextLength == 0) return;
                try { Clipboard.SetText(reports.Text); copyAll.Text = "Copiado!"; }
                catch (System.Runtime.InteropServices.ExternalException) { reports.Focus(); reports.SelectAll(); }
            };
            reports.TextChanged += delegate { copyAll.Text = "Copiar histórico"; };
            foreach (TabPage tab in tabs.TabPages) tab.BackColor = Color.White;
            foreach (var combo in new[] {chat, vision}) combo.DropDownWidth = 580;
            Put(models, new Label(), "Provedor", 18, 18, 260, 24);
            Put(models, new Label(), "Porta local", 292, 18, 104, 24);
            Put(models, provider, "", 18, 44, 254, 30);
            Put(models, port, "", 292, 44, 96, 30);
            Put(models, find, "Atualizar", 398, 42, 116, 32);
            provider.DropDownStyle = ComboBoxStyle.DropDownList;
            provider.Items.AddRange(new object[] { Cloud, Ollama, Studio });
            port.Minimum = 1; port.Maximum = 65535;
            ports[Ollama] = p.OllamaPort; ports[Studio] = p.StudioPort;
            Put(models, new Label(), "Conversa e voz sem imagem", 18, 96, 480, 24);
            Put(models, chat, "", 18, 122, 496, 32);
            Put(models, new Label(), "Tela e voz com imagem • requer modelo com visão", 18, 174, 500, 24);
            Put(models, vision, "", 18, 200, 496, 32);
            Put(models, status, "", 18, 250, 496, 126);
            status.ForeColor = Teal;
            provider.SelectedIndexChanged += delegate { SelectProvider(); };
            port.ValueChanged += delegate {
                if (!switching && Provider != Cloud) {
                    if (Provider == Ollama) { target.Items.Clear(); running.Clear(); }
                    ports[Provider] = (int)port.Value;
                    chat.Items.Clear(); vision.Items.Clear();
                    chat.Text = vision.Text = "";
                    status.Text = "Clique em Atualizar para consultar a nova porta.";
                }
            };
            find.Click += async delegate { await Search(Provider); };
            SetupLocal(p);
            provider.SelectedItem = p.Server;
            Shown += async delegate {
                await Task.WhenAll(Search(Ollama), Search(Studio));
            };
            Put(voice, gamer, "Modo Gamer • respostas curtas e diretas", 18, 18, 490, 32);
            gamer.Checked = p.Gamer;
            Put(voice, new Label(), "Voz em português do Windows", 18, 70, 492, 24);
            Put(voice, voices, "", 18, 98, 490, 32);
            voices.DropDownStyle = ComboBoxStyle.DropDownList;
            voices.Items.Add("Automática (preferir pt-BR)");
            try { foreach (string name in VoiceNames()) voices.Items.Add(name); } catch (Exception) {}
            voices.SelectedIndex = Math.Max(0, voices.Items.IndexOf(p.Voice ?? ""));
            Put(voice, new Label(), "Velocidade (−10 a 10)", 18, 150, 236, 24);
            Put(voice, new Label(), "Volume (0 a 100)", 270, 150, 230, 24);
            Put(voice, speed, "", 18, 178, 216, 30);
            Put(voice, volume, "", 270, 178, 216, 30);
            speed.Minimum = -10; speed.Maximum = 10; speed.Value = p.Rate;
            volume.Value = p.Volume;
            Put(voice, wake, "Exigir “Freefall” no início da pergunta de voz", 18, 236, 492, 32);
            wake.Checked = p.Wake;
            Put(voice, new Label(), "Só nas sessões de voz autorizadas. O filtro usa a transcrição. O ditado Win + H pode enviar áudio à Microsoft mesmo com IA local.", 18, 268, 486, 48);
            SetupLocalVoice(voice);
            SetupSound(sound, p);
            Put(personal, new Label(), "Preferências que o modelo deve lembrar", 18, 18, 496, 26);
            memory.Multiline = true; memory.MaxLength = 1000; memory.ScrollBars = ScrollBars.Vertical;
            Put(personal, memory, p.Memory ?? "", 18, 50, 496, 112);
            Put(personal, new Label(), "Este texto é salvo com proteção do Windows e enviado ao provedor em cada pergunta. Não inclua chaves ou senhas. Apague e salve para esquecer.", 18, 174, 492, 84);
            Put(personal, new Label(), "Consumo desde a abertura do Freefall PT", 18, 266, 492, 26);
            Put(personal, new Label(), app.UsageLine, 18, 296, 492, 52);
            Put(personal, new Label(), "Exclui o cliente original e valores não informados.", 18, 350, 500, 34);
            var apply = new Button { BackColor = Teal, ForeColor = Color.White, FlatStyle = FlatStyle.Flat };
            var cancel = new Button { DialogResult = DialogResult.Cancel };
            Put(this, cancel, "Cancelar", 274, 452, 134, 40);
            Put(this, apply, "Salvar", 418, 452, 142, 40);
            CancelButton = cancel;
            apply.Click += delegate { SaveChoice(); };
        }

        static void Put(Control parent, Control control, string value, int x, int y, int w, int h)
        {
            control.Text = value;
            control.SetBounds(x, y, w, h);
            parent.Controls.Add(control);
        }

        string CatalogKey(string server) { return server + ":" + ports[server]; }

        void SelectProvider()
        {
            localTab.Enabled = Provider == Ollama;
            localTab.Text = Provider == Ollama ? "Ollama" : "Ollama (inativo)";
            switching = true;
            bool local = Provider != Cloud;
            port.Enabled = find.Enabled = local;
            if (local) port.Value = ports[Provider];
            switching = false;
            chat.Items.Clear(); vision.Items.Clear();
            chat.Text = vision.Text = "";
            if (Provider == app.prefs.Server) {
                chat.Text = app.prefs.TextModel; vision.Text = app.prefs.Vision;
            }
            if (!local) {
                foreach (string id in new[] { DefaultModel, "openai/gpt-4o-mini", "google/gemini-2.5-flash" }) {
                    chat.Items.Add(id); vision.Items.Add(id);
                }
                if (chat.Text == "") chat.Text = vision.Text = DefaultModel;
                status.Text = "Use um identificador do OpenRouter. O provedor recebe suas solicitações e pode cobrar por elas.";
            } else {
                status.Text = "Consultando o servidor local…";
                if (catalogs.ContainsKey(CatalogKey(Provider))) Fill(catalogs[CatalogKey(Provider)]);
                else if (Visible) { status.Text = "Clique em Atualizar para buscar modelos."; }
            }
        }

        async Task Search(string server)
        {
            string key = CatalogKey(server);
            int selectedPort = ports[server];
            List<string> names;
            try { names = await Task.Run(() => Discover(server, selectedPort)); }
            catch (Exception) { names = null; }
            if (IsDisposed) return;
            catalogs[key] = names;
            if (server == Ollama && selectedPort == ports[server]) {
                var loaded = ShowLoaded(selectedPort);
                string current = target.Text;
                target.Items.Clear();
                if (names != null) {
                    target.Items.AddRange(names.ToArray());
                    if (names.Count > 0) target.SelectedIndex = Math.Max(0, names.IndexOf(current == "" ? chat.Text : current));
                }
                if (Provider == server) Fill(names);
                var excluded = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                if (names != null) await Task.Run(() => {
                    foreach (string id in names) {
                        try {
                            var caps = Inspect(selectedPort, id).capabilities;
                            if (caps != null && caps.Count > 0 && !caps.Contains("vision")) excluded.Add(id);
                        } catch (Exception) { /* Unknown capability: check again at send time. */ }
                    }
                });
                await loaded;
                if (IsDisposed || catalogs[key] != names) return;
                noVision[key] = excluded;
            }
            if (server == Provider && key == CatalogKey(server)) Fill(names);
        }

        void Fill(List<string> names)
        {
            string text = chat.Text, image = vision.Text;
            chat.Items.Clear(); vision.Items.Clear();
            HashSet<string> excluded;
            noVision.TryGetValue(CatalogKey(Provider), out excluded);
            if (names != null) foreach (string name in names) {
                chat.Items.Add(name);
                if (excluded == null || !excluded.Contains(name)) vision.Items.Add(name);
            }
            chat.Text = text; vision.Text = image;
            status.Text = (names == null ? "Servidor indisponível. Inicie " + Provider + " e confira a porta." :
                names.Count + " modelo(s) em 127.0.0.1:" + port.Value + ".") +
                (Provider == Ollama && excluded != null ? " Ocultos na lista de fotos por falta de visão: " + excluded.Count + "." : "") +
                " Escolha ou digite o ID. Se o campo de imagem ficar vazio, será usado o modelo de conversa. Para fotos, ele precisa aceitar imagens. Sem troca automática para a nuvem.";
        }

        void SaveChoice()
        {
            var next = new Preferences { Server = Provider, OllamaPort = ports[Ollama], StudioPort = ports[Studio],
                Preload = preload.Checked, Context = (int)context.Value, Minutes = (int)minutes.Value, Think = thinking.Checked, Pixels = (int)pixels.Value,
                TextModel = chat.Text.Trim(), Vision = vision.Text.Trim(), Gamer = gamer.Checked,
                Memory = memory.Text.Trim(), Voice = voices.SelectedIndex > 0 ? voices.Text : "",
                Rate = (int)speed.Value, Volume = (int)volume.Value, Wake = wake.Checked,
                Microphone = Chosen(microphones), Speaker = Chosen(speakers) };
            if (next.Vision == "") next.Vision = next.TextModel;
            HashSet<string> excluded;
            if (Provider == Ollama && next.Vision != next.TextModel && noVision.TryGetValue(CatalogKey(Provider), out excluded) && excluded.Contains(next.Vision)) {
                MessageBox.Show(this, "Selecione um modelo com visão no campo de foto."); return;
            }
            if (!next.Valid()) { MessageBox.Show(this, "Escolha o modelo de conversa."); return; }
            if (next.Local && (IsCloudModel(next.TextModel) || IsCloudModel(next.Vision))) {
                MessageBox.Show(this, "Escolha modelos locais sem a marca cloud."); return;
            }
            if (!next.Local && app.prefs.Local && MessageBox.Show(this,
                "O OpenRouter poderá receber o histórico recente, as preferências e as imagens que você autorizar. Deseja mudar para a nuvem?",
                "Mudar de provedor", MessageBoxButtons.YesNo, MessageBoxIcon.Question, MessageBoxDefaultButton.Button2) != DialogResult.Yes) return;
            try { app.WritePrefs(next); }
            catch (Exception) { MessageBox.Show(this, "Não foi possível salvar as configurações protegidas."); return; }
            app.readinessVersion++;
            app.prefs = next;
            app.DropSpeech();
            app.screen.Checked = false;
            app.consent.Checked = false;
            app.RefreshProvider();
            app.UpdateButtons();
            Close();
        }
    }
}
