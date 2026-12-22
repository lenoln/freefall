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
        [DataMember] public int Rate = 0, Volume = 100;

        public bool Local { get { return Server != Cloud; } }
        public int Port { get { return Server == Ollama ? OllamaPort : StudioPort; } }
        public bool Valid() {
            return (Server == Cloud || Server == Ollama || Server == Studio) &&
                OllamaPort > 0 && OllamaPort <= 65535 && StudioPort > 0 && StudioPort <= 65535 &&
                Rate >= -10 && Rate <= 10 && Volume >= 0 && Volume <= 100 &&
                ValidModel(TextModel) && ValidModel(Vision);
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

    void SetupSettings()
    {
        Place(settings, "IA e configurações", 16, 168, 196, 38);
        settings.Parent = reset.Parent;
        settings.FlatStyle = FlatStyle.Flat;
        settings.FlatAppearance.BorderSize = 0;
        settings.BackColor = Color.FromArgb(50, 76, 91);
        settings.ForeColor = Color.White;
        settings.Font = tag;
        settings.Click += delegate {
            Silence();
            using (var dialog = new SettingsDialog(this)) dialog.ShowDialog(this);
        };
        RefreshProvider();
    }

    void RefreshProvider()
    {
        state.AutoEllipsis = true;
        state.Text = screen.Checked ? "Analisar tela • " + prefs.Server : prefs.Server + "  •  " + prefs.TextModel;
        if (!prefs.Valid()) state.Text = "Revise as configurações de IA";
        notice.Text = !prefs.Valid() ? "Selecione os modelos em IA e configurações." :
            prefs.Server + " recebe a pergunta e até 6 trocas anteriores, inclusive descrições da tela." +
            (prefs.Local ? " Servidor neste computador." : " Pode haver cobrança.");
    }

    [DataContract]
    sealed class Catalog
    {
        [DataMember] public List<ModelInfo> data { get; set; }
        [DataMember] public List<ModelInfo> models { get; set; }
    }
    [DataContract]
    sealed class ModelInfo
    {
        [DataMember] public string id { get; set; }
        [DataMember] public string name { get; set; }
        [DataMember] public string remote_host { get; set; }
        [DataMember] public string remote_model { get; set; }
    }

    static List<string> Discover(string server, int port)
    {
        if ((server != Ollama && server != Studio) || port < 1 || port > 65535) throw new ArgumentException();
        var query = WebRequest.CreateHttp("http://127.0.0.1:" + port +
            (server == Ollama ? "/api/tags" : "/v1/models"));
        query.Proxy = null;
        query.AllowAutoRedirect = false;
        query.Timeout = query.ReadWriteTimeout = 3500;
        using (var response = (HttpWebResponse)query.GetResponse())
        using (var stream = response.GetResponseStream()) {
            if (response.StatusCode != HttpStatusCode.OK) throw new InvalidDataException();
            var result = (Catalog)new DataContractJsonSerializer(typeof(Catalog)).ReadObject(stream);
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

    sealed class SettingsDialog : Form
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

        public SettingsDialog(Freefall owner)
        {
            app = owner;
            var p = app.prefs;
            Text = "Freefall PT 2.4   •   Configurações";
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
            tabs.TabPages.AddRange(new TabPage[] { models, voice, personal });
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
                    ports[Provider] = (int)port.Value;
                    chat.Items.Clear(); vision.Items.Clear();
                    chat.Text = vision.Text = "";
                    status.Text = "Clique em Atualizar para consultar a nova porta.";
                }
            };
            find.Click += async delegate { await Search(Provider); };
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
            Put(voice, new Label(), "Só nas sessões de voz autorizadas. O filtro usa a transcrição. O ditado Win + H pode enviar áudio à Microsoft mesmo com IA local.", 18, 280, 486, 98);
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
            if (server == Provider && key == CatalogKey(server)) Fill(names);
        }

        void Fill(List<string> names)
        {
            string text = chat.Text, image = vision.Text;
            chat.Items.Clear(); vision.Items.Clear();
            if (names != null) foreach (string name in names) { chat.Items.Add(name); vision.Items.Add(name); }
            chat.Text = text; vision.Text = image;
            status.Text = (names == null ? "Servidor indisponível. Inicie " + Provider + " e confira a porta." :
                names.Count + " modelo(s) em 127.0.0.1:" + port.Value + ".") +
                " Escolha ou digite o ID. Se o campo de imagem ficar vazio, será usado o modelo de conversa. Para fotos, ele precisa aceitar imagens. Sem troca automática para a nuvem.";
        }

        void SaveChoice()
        {
            var next = new Preferences { Server = Provider, OllamaPort = ports[Ollama], StudioPort = ports[Studio],
                TextModel = chat.Text.Trim(), Vision = vision.Text.Trim(), Gamer = gamer.Checked,
                Memory = memory.Text.Trim(), Voice = voices.SelectedIndex > 0 ? voices.Text : "",
                Rate = (int)speed.Value, Volume = (int)volume.Value, Wake = wake.Checked };
            if (next.Vision == "") next.Vision = next.TextModel;
            if (!next.Valid()) { MessageBox.Show(this, "Escolha o modelo de conversa."); return; }
            if (next.Local && (IsCloudModel(next.TextModel) || IsCloudModel(next.Vision))) {
                MessageBox.Show(this, "Escolha modelos locais sem a marca cloud."); return;
            }
            if (!next.Local && app.prefs.Local && MessageBox.Show(this,
                "O OpenRouter poderá receber o histórico recente, as preferências e as imagens que você autorizar. Deseja mudar para a nuvem?",
                "Mudar de provedor", MessageBoxButtons.YesNo, MessageBoxIcon.Question, MessageBoxDefaultButton.Button2) != DialogResult.Yes) return;
            try { app.WritePrefs(next); }
            catch (Exception) { MessageBox.Show(this, "Não foi possível salvar as configurações protegidas."); return; }
            app.prefs = next;
            if (app.speech != null) { app.speech.Dispose(); app.speech = null; }
            app.screen.Checked = false;
            app.consent.Checked = false;
            app.RefreshProvider();
            app.UpdateButtons();
            Close();
        }
    }
}
