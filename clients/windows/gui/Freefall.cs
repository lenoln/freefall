// Windows Forms, .NET Framework 4.5+. The installed client owns capture and consent.
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed partial class Freefall : Form
{
    readonly TextBox task = new TextBox(), reply = new TextBox();
    readonly Button send = new Button(), stop = new Button();
    readonly CheckBox consent = new CheckBox();
    readonly Label state = new Label();
    Process active;
    bool cancelled;
    readonly string client = Path.Combine(Environment.GetFolderPath(
        Environment.SpecialFolder.ProgramFiles), "Freefall", "bin", "freefall-windows.exe");

    [STAThread]
    static void Main()
    {
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        Application.Run(new Freefall());
    }

    void Place(Control c, string text, int x, int y, int w, int h)
    {
        c.Text = text;
        c.SetBounds(x, y, w, h);
        Controls.Add(c);
    }

    public Freefall()
    {
        Text = "Freefall PT 1.2 • Assistente de tela";
        StartPosition = FormStartPosition.CenterScreen;
        Font = new Font("Segoe UI", 10);
        AutoScaleDimensions = new SizeF(96, 96);
        AutoScaleMode = AutoScaleMode.Dpi;
        ClientSize = new Size(600, 560);
        MinimumSize = Size;
        BackColor = Color.FromArgb(245, 248, 251);
        ForeColor = Color.FromArgb(26, 42, 65);
        var title = new Label { Font = new Font("Segoe UI", 19, FontStyle.Bold) };
        Place(title, "Freefall", 24, 14, 180, 44);
        state.TextAlign = ContentAlignment.MiddleRight;
        Place(state, "Simulação  •  Sem cliques ou digitação", 200, 18, 376, 38);
        Place(new Label(), "O que você quer saber sobre a tela?", 24, 68, 540, 24);
        task.Multiline = reply.Multiline = true;
        task.ScrollBars = reply.ScrollBars = ScrollBars.Vertical;
        task.MaxLength = 4000;
        task.AccessibleName = "Tarefa";
        Place(task, "Descreva em português o que está na minha tela.", 24, 96, 552, 82);
        Place(consent, "Autorizo compartilhar a tela inteira, a tarefa e o texto dos aplicativos com os serviços configurados nesta execução. Pode haver cobrança.", 24, 186, 552, 64);
        Place(send, "Analisar tela", 24, 258, 170, 42);
        send.FlatStyle = FlatStyle.Flat;
        send.BackColor = Color.FromArgb(0, 104, 98);
        send.ForeColor = Color.White;
        Place(stop, "Parar", 206, 258, 100, 42);
        Place(new Label(), "Esc duas vezes também interrompe.", 326, 268, 258, 28);
        Place(new Label(), "Resposta", 24, 322, 200, 24);
        reply.ReadOnly = true;
        reply.AccessibleName = "Resposta";
        reply.BackColor = Color.White;
        Place(reply, "A janela será minimizada durante a análise. Abra antes o conteúdo desejado e oculte dados sensíveis.", 24, 350, 552, 184);
        foreach (Control c in new Control[] { task, consent, state, reply })
            c.Anchor |= AnchorStyles.Right;
        reply.Anchor |= AnchorStyles.Bottom;
        send.Enabled = stop.Enabled = false;
        consent.CheckedChanged += delegate { UpdateButtons(); };
        task.TextChanged += delegate { consent.Checked = false; UpdateButtons(); };
        send.Click += async delegate {
            await Analyze();
            if (!IsDisposed && !cancelled) ShowResult();
        };
        stop.Click += delegate { StopClient(); };
        FormClosing += delegate(object sender, FormClosingEventArgs e) {
            if (active != null) { StopClient(); e.Cancel = !cancelled; }
        };
    }

    void UpdateButtons()
    {
        send.Enabled = active == null && consent.Checked && task.Text.Trim().Length > 0;
        stop.Enabled = active != null && !cancelled;
        task.Enabled = consent.Enabled = active == null;
    }

    void StopClient()
    {
        if (active == null) return;
        try {
            // The bundled brain exits when the client closes its stdin pipe.
            if (!active.HasExited) active.Kill();
            cancelled = true;
            UpdateButtons();
        } catch (InvalidOperationException) { cancelled = true; }
        catch (System.ComponentModel.Win32Exception) {
            state.Text = "Falha ao parar. Pressione Esc duas vezes.";
        }
    }

    // Quote a single argument according to the Windows command line rules.
    internal static string Quote(string value)
    {
        var result = new StringBuilder("\"");
        int slashes = 0;
        foreach (char c in value) {
            if (c == '\\') { slashes++; continue; }
            result.Append('\\', c == '"' ? 2 * slashes + 1 : slashes);
            result.Append(c);
            slashes = 0;
        }
        return result.Append('\\', 2 * slashes).Append('"').ToString();
    }

    string summary;

    void ShowResult()
    {
        using (var dialog = new Form {
            Text = "Freefall PT • Resultado", Font = Font, StartPosition = FormStartPosition.CenterParent,
            ClientSize = new Size(520, 320), MinimumSize = new Size(400, 250)
        }) {
            var content = new TextBox {
                Multiline = true, ReadOnly = true, ScrollBars = ScrollBars.Vertical,
                BackColor = Color.White, Dock = DockStyle.Fill, Text = reply.Text
            };
            var info = new Label { Dock = DockStyle.Top, Height = 40, Text = summary,
                TextAlign = ContentAlignment.MiddleCenter };
            var close = new Button { Dock = DockStyle.Bottom, Height = 40,
                Text = "Voltar à tarefa", DialogResult = DialogResult.OK };
            dialog.Controls.Add(content);
            dialog.Controls.Add(info);
            dialog.Controls.Add(close);
            dialog.CancelButton = close;
            dialog.Shown += delegate { content.Select(0, 0); content.ScrollToCaret(); };
            dialog.ShowDialog(this);
        }
    }

    internal static string Answer(string output, string errors, int code)
    {
        string log = (output + "\n" + errors).Replace("\0", "").Replace("\r", "");
        var answer = new StringBuilder();
        bool reading = false;
        string problem = "";
        foreach (string line in output.Replace("\0", "").Replace("\r", "").Split(new char[] { '\n' }, StringSplitOptions.None)) {
            if (line.StartsWith("say:", StringComparison.Ordinal)) {
                reading = true;
                answer.AppendLine(line.Substring(4).TrimStart());
            } else if (line.StartsWith("log:") || line.StartsWith("error:") ||
                       line.StartsWith("brain:") || line.StartsWith("stopped:") ||
                       line.StartsWith("released:")) {
                reading = false;
                if (line.StartsWith("log: brain error") || (problem.Length == 0 && line.StartsWith("error:")))
                    problem = line;
            } else if (reading) answer.AppendLine(line);
        }
        if (problem.Length == 0) {
            foreach (string line in errors.Split(new char[] { (char)10 }, StringSplitOptions.None)) {
                if (line.StartsWith("error:")) { problem = line.Trim(); break; }
            }
        }
        string text = answer.ToString().Trim();
        if (code == 0 && problem == "" && text.Length > 0) return text;
        string reason = Explain(log, code, problem);
        return text.Length == 0 ? reason : text + "\r\n\r\n" + reason;
    }

    static string Explain(string log, int code, string problem)
    {
        if (log.Contains("another Freefall")) return "Feche o Freefall e a janela Freefall brain e tente novamente.";
        if (log.Contains("no terminal")) return "Abra o Freefall pelo menu Iniciar e faça uma tarefa para conferir e autorizar os destinatários. Depois feche as duas janelas e tente aqui novamente.";
        if (log.Contains("missing_key") || log.Contains("No key for OpenRouter"))
            return "Chave ausente. Confira OPENROUTER_API_KEY nas variáveis de usuário do Windows e reabra o Freefall PT.";
        if (log.Contains("CERTIFICATE_VERIFY_FAILED")) return "Falha ao validar o certificado. Confira a rede ou o proxy.";
        if (log.Contains("Esc pressed twice")) return "Análise interrompida.";
        if (log.Contains("first capture sent no frame")) return "O Freefall não conseguiu capturar a tela.";
        if (problem.Length > 0) return "Falha na análise. " + System.Text.RegularExpressions.Regex.Replace(problem, @"sk-[A-Za-z0-9_-]+", "[oculto]");
        if (code == 0) return "O cliente terminou sem enviar uma resposta em texto. Tente pedir uma descrição em uma frase.";
        return "O cliente encerrou com código " + code + " sem informar o motivo.";
    }

    // Explorer can retain an older environment after setx. Only supply the
    // missing key to the installed client, never write it back or display it.
    internal static void SupplyKey(ProcessStartInfo start, Func<string> readUserKey)
    {
        const string name = "OPENROUTER_API_KEY";
        if (!String.IsNullOrWhiteSpace(start.EnvironmentVariables[name])) return;
        string value = readUserKey();
        if (!String.IsNullOrWhiteSpace(value)) start.EnvironmentVariables[name] = value.Trim();
    }

    async Task Analyze()
    {
        if (!send.Enabled) return;
        cancelled = false;
        summary = "Não foi possível iniciar a análise.";
        if (!File.Exists(client)) {
            reply.Text = "Instale o Freefall para Windows x64. Cliente esperado em " + client;
            return;
        }
        using (var p = new Process()) {
            p.StartInfo = new ProcessStartInfo(client, "--mode dry-run --text " + Quote(task.Text.Trim())) {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true,
                StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8,
                WorkingDirectory = Path.GetDirectoryName(client)
            };
            string result = "Análise encerrada sem resposta.";
            consent.Checked = false;
            reply.Clear();
            state.Text = "Analisando  •  Tela inteira";
            WindowState = FormWindowState.Minimized;
            try {
                if (Environment.OSVersion.Platform == PlatformID.Win32NT)
                    SupplyKey(p.StartInfo, () => Environment.GetEnvironmentVariable(
                        "OPENROUTER_API_KEY", EnvironmentVariableTarget.User));
                p.Start();
                active = p;
                UpdateButtons();
                p.StandardInput.Close();
                var stdout = p.StandardOutput.ReadToEndAsync();
                var stderr = p.StandardError.ReadToEndAsync();
                await Task.Run(() => p.WaitForExit());
                string output = await stdout, errors = await stderr;
                if (IsDisposed) return;
                summary = "Código " + p.ExitCode + "  •  Saída " + output.Length + " caracteres  •  Diagnóstico " + errors.Length + " caracteres";
                result = cancelled ? "Análise interrompida." : Answer(output, errors, p.ExitCode);
            } catch (Exception ex) {
                StopClient();
                cancelled = false;
                result = "Falha ao executar o cliente. " + ex.Message;
            } finally {
                active = null;
                if (!IsDisposed) {
                    WindowState = FormWindowState.Normal;
                    reply.Text = result;
                    reply.Select(0, 0);
                    reply.ScrollToCaret();
                    state.Text = cancelled ? "Interrompida" : "Análise encerrada";
                    Activate();
                    UpdateButtons();
                }
            }
        }
    }
}
