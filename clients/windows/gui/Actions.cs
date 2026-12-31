// Real actions: runs the installed client with the real mouse and keyboard, or
// in the background, and shows its consent and confirmation questions on screen (--ask-parent). The client
// decides what needs a question. Only the Aprovar button
// approves; in a voice session, a spoken "aprovar" also approves sending a message.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed partial class Freefall
{
    readonly CheckBox act = new CheckBox();
    readonly ComboBox ways = new ComboBox(), targets = new ComboBox();
    ActionPrompt prompt;
    const int ActionSeconds = 600;

    [DataContract]
    sealed class Question
    {
        [DataMember] public string id, kind, text;
        [DataMember] public int seconds;
    }

    // One app the agent may act in. Without a name, it opens the app it needs.
    sealed class ActionTarget
    {
        public readonly string name;
        readonly string title;
        public ActionTarget(string process, string window) { name = process; title = window; }
        public override string ToString() {
            return name == null ? "Abrir o que for preciso • tela inteira" : name + " • " + title;
        }
    }

    // The real mouse and keyboard, as a person would. The other way works in the
    // background and leaves them free, but many programs and games ignore it.
    bool RealInput { get { return ways.SelectedIndex == 0; } }

    ActionTarget SelectedTarget() { return targets.SelectedItem as ActionTarget; }

    void SetupActions()
    {
        tell = Tell;
        Place(act, "Executar ações", 424, 388, 146, 30);
        Place(ways, "", 576, 388, 150, 32);
        ways.DropDownStyle = ComboBoxStyle.DropDownList;
        ways.AccessibleName = "Como executar ações";
        ways.Items.AddRange(new object[] { "Mouse e teclado", "Em segundo plano" });
        ways.SelectedIndex = 0;
        ways.Visible = false;
        ways.Anchor = AnchorStyles.Bottom | AnchorStyles.Left;
        ways.BringToFront();
        ways.SelectedIndexChanged += delegate { ExplainActions(); };
        Place(targets, "", 734, 388, 178, 32);
        targets.DropDownWidth = 336;
        targets.DropDownStyle = ComboBoxStyle.DropDownList;
        targets.AccessibleName = "Onde executar ações";
        targets.Visible = false;
        act.Anchor = AnchorStyles.Bottom | AnchorStyles.Left;
        targets.Anchor = act.Anchor | AnchorStyles.Right;
        targets.BringToFront();
        displays.BringToFront();
        targets.DropDown += delegate { ListTargets(); };
        targets.SelectedIndexChanged += delegate { ExplainActions(); };
        act.CheckedChanged += delegate {
            if (act.Checked) {
                screen.Checked = false;
                ListTargets();
            }
            consent.Checked = false;
            consent.Visible = act.Checked;
            notice.Visible = !act.Checked;
            targets.Visible = ways.Visible = act.Checked;
            shortcut.Visible = !act.Checked;
            send.Text = act.Checked ? "Executar" : "Enviar";
            RefreshProvider();
            UpdateButtons();
        };
        screen.CheckedChanged += delegate {
            if (screen.Checked) {
                act.Checked = false;
                // Both options share these controls: the screen's settings last.
                consent.Visible = true;
                notice.Visible = shortcut.Visible = false;
                send.Text = SelectedMonitor() == null ? "Analisar tela" : "Ver prévia";
                consent.Text = SelectedMonitor() == null ? DefaultConsent : MonitorConsent.Replace("OpenRouter", prefs.Server);
            }
            act.Visible = !screen.Checked;
        };
        FormClosed += delegate { ClosePrompt(null); };
    }

    void ExplainActions()
    {
        consent.Checked = false;
        consent.Text = ActionConsent(SelectedTarget(), RealInput);
    }

    // Keeps the chosen app while it is still open.
    void ListTargets()
    {
        var chosen = SelectedTarget();
        targets.Items.Clear();
        targets.Items.AddRange(ActionTargets().ToArray());
        targets.SelectedIndex = 0;
        if (chosen == null || chosen.name == null) return;
        foreach (ActionTarget item in targets.Items)
            if (item.name == chosen.name) { targets.SelectedItem = item; break; }
    }

    static bool OpensSomething(string question)
    {
        return System.Text.RegularExpressions.Regex.IsMatch(question, @"^(abra|abre|abrir|inicie|iniciar|open)\s",
            System.Text.RegularExpressions.RegexOptions.IgnoreCase);
    }

    static string ActionConsent(ActionTarget target, bool real)
    {
        bool any = target == null || target.name == null;
        return "Autorizo o Freefall a " + (real ? "usar o mouse e o teclado em " + (any ? "qualquer aplicativo" : target.name)
                : any ? "abrir aplicativos e agir neles" : "agir em " + target.name) +
            " nesta execução, compartilhando " + (any ? "a tela inteira" : "só as janelas dele") +
            ", a tarefa e o texto do aplicativo com o modelo. Ações arriscadas pedem confirmação. Pode haver cobrança.";
    }

    // Apps with a window, one entry per program. Never Freefall itself: the
    // agent must not reach the window that approves its actions.
    static List<ActionTarget> ActionTargets()
    {
        var found = new SortedDictionary<string, ActionTarget>(StringComparer.OrdinalIgnoreCase);
        int self;
        using (var me = Process.GetCurrentProcess()) self = me.Id;
        foreach (var p in Process.GetProcesses()) {
            using (p) {
                try {
                    if (p.Id == self || p.MainWindowHandle == IntPtr.Zero || String.IsNullOrWhiteSpace(p.MainWindowTitle)) continue;
                    if (NeverActs(p.ProcessName) || found.ContainsKey(p.ProcessName)) continue;
                    found.Add(p.ProcessName, new ActionTarget(p.ProcessName, p.MainWindowTitle));
                } catch (InvalidOperationException) {} // it ended meanwhile
                catch (System.ComponentModel.Win32Exception) {}
                catch (NotSupportedException) {}
            }
        }
        var items = new List<ActionTarget> { new ActionTarget(null, null) };
        items.AddRange(found.Values);
        return items;
    }

    // The client refuses these too.
    static bool NeverActs(string process)
    {
        foreach (string name in new[] { "Freefall-PT", "freefall-windows", "WindowsTerminal", "ApplicationFrameHost" })
            if (String.Equals(process, name, StringComparison.OrdinalIgnoreCase)) return true;
        return false;
    }

    static string ActionArguments(ActionTarget target, string question, bool real, string earlier = null)
    {
        // With the real mouse and keyboard every app is within reach already.
        string any = real ? "" : " --any-app";
        return "--mode " + (real ? "drive" : "background") + " --ask-parent --seconds " + ActionSeconds +
            (target.name == null ? any : " --private " + Quote(target.name)) +
            (earlier == null ? "" : " --earlier " + Quote(earlier)) + " --text " + Quote(question);
    }

    [DataContract]
    sealed class EarlierTask
    {
        [DataMember] public string request, result;
    }

    static string Clip(string text, int most) { return text.Length <= most ? text : text.Substring(0, most); }

    // Each task runs on its own: what was asked before goes with the next one,
    // so "deixa mais leve" has something to refer to. Null: nothing before.
    static string EarlierJson(List<EarlierTask> tasks)
    {
        if (tasks.Count == 0) return null;
        using (var stream = new MemoryStream()) {
            new DataContractJsonSerializer(typeof(List<EarlierTask>)).WriteObject(stream, tasks);
            return Encoding.UTF8.GetString(stream.ToArray());
        }
    }

    // What a spoken "aprovar" may approve: sending a message, with Enter in a
    // field named as a message field or with a button named only as a send
    // button. The whole question must match; anything else waits for a click.
    static bool SendsMessage(Question question)
    {
        if (question.kind != "confirm") return false;
        var button = Regex.Match(question.text, "^press #\\d+ \\(button \"([^\"]+)\"\\)$");
        if (button.Success) return Regex.IsMatch(button.Groups[1].Value.Trim(),
            "^(enviar|enviar (a )?(mensagem|resposta)|send|send (a )?(message|reply))$", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);
        var field = Regex.Match(question.text,
            "^press (?:return|enter) \\(the focused element is [a-z]+ \"([^\"]+)\", where Return may send\\)$");
        if (!field.Success) return false;
        string name = field.Groups[1].Value;
        return Regex.IsMatch(name, "\\b(mensage(m|ns)|messages?|chat|conversa|responder|resposta|reply)\\b", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant) &&
            !Regex.IsMatch(name, "senha|password|pag|pay|cart|card|compra|buy|pix|apag|exclu|delet|c[oó]digo|code", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);
    }

    // true: "aprovar" and nothing else. false: a clear no. null: other talk.
    static bool? SpokenAnswer(string text)
    {
        string word = Regex.Replace(text ?? "", @"[\s.,!?…]+", " ").Trim().ToLowerInvariant();
        if (word == "aprovar") return true;
        if (word == "negar" || word == "não" || word == "cancelar" || word == "não aprovar") return false;
        return null;
    }

    // Listens while a send waits for its answer, one phrase after the other.
    // Any other speech leaves the question open, and silence still denies.
    void HearAnswer(ActionPrompt asked)
    {
        if (prompt != asked || asked.IsDisposed) return;
        try {
            speech.StartDictation(delegate(string text) {}, delegate(string text) {
                if (prompt != asked || asked.IsDisposed) return;
                if (speech.Problem != null) { asked.Hint("Microfone indisponível. Use os botões."); return; }
                bool? yes = SpokenAnswer(text);
                if (yes == null) { HearAnswer(asked); return; }
                asked.Answer(yes.Value, false);
            }, true);
        } catch (Exception) { asked.Hint("Microfone indisponível. Use os botões."); }
    }

    // Shows a message; with a question, true only for "Sim".
    Func<string, bool, bool> tell;

    bool Tell(string text, bool question)
    {
        return MessageBox.Show(this, text, "Freefall PT • Executar ações",
            question ? MessageBoxButtons.YesNo : MessageBoxButtons.OK,
            question ? MessageBoxIcon.Question : MessageBoxIcon.Information,
            question ? MessageBoxDefaultButton.Button2 : MessageBoxDefaultButton.Button1) == DialogResult.Yes;
    }

    // Why no action can start with these settings, or null.
    string ModelBlock()
    {
        if (!prefs.Valid()) return "Selecione os modelos em IA e configurações antes de executar ações.";
        if (prefs.Local) return "As ações ainda não usam " + prefs.Server + ". Escolha OpenRouter em IA e configurações para executar ações.";
        return null;
    }

    // Why the action cannot start, or null.
    string ActionBlock()
    {
        string blocked = ModelBlock();
        if (blocked != null) return blocked;
        if (SelectedTarget() == null) return "Escolha onde agir na lista ao lado de Executar ações.";
        if (task.Text.Trim().Length == 0) return "O campo de texto está vazio. Escreva a tarefa e clique em Executar, ou clique em Falar e executar.\n\n" +
            "Se o Win + H não escreveu o que você falou, " + (LocalVoiceReady ? "use a voz local, que o botão Falar e executar já traz escolhida." :
                "baixe a voz local em IA e configurações, na aba Voz e jogo.");
        return null;
    }

    // The next line of the client, or null at its end. A program the client
    // started can hold the pipe open: after Parar, wait 3 s for it at most.
    async Task<string> NextLine(Process p)
    {
        var read = p.StandardOutput.ReadLineAsync();
        Stopwatch stopping = null;
        while (!read.IsCompleted) {
            await Task.WhenAny(read, Task.Delay(250));
            if (!cancelled || read.IsCompleted) continue;
            if (stopping == null) stopping = Stopwatch.StartNew();
            else if (stopping.ElapsedMilliseconds >= 3000) return null;
        }
        return await read;
    }

    // By voice (`voice` and what was said) the person authorized the session
    // and hears the answer; the window stays hidden meanwhile.
    async Task Act(string spoken = null, VoicePanel voice = null)
    {
        if (voice != null) {
            if (voice != session || active != null || !voice.CanAct) return;
            await Run(act.Checked ? SelectedTarget() : new ActionTarget(null, null), spoken, !act.Checked || RealInput, voice);
            return;
        }
        if (!send.Enabled || !act.Checked) return;
        string blocked = ActionBlock();
        if (blocked != null) { tell(blocked, false); return; }
        var target = SelectedTarget();
        string question = task.Text.Trim();
        // Editing the task clears the box, and dictation can still be editing
        // it after the user checked it: ask here instead of doing nothing.
        if (target.name != null && OpensSomething(question) && !tell("Você escolheu agir só em " + target.name +
            ", e assim o Freefall não abre outros aplicativos. Para isso, escolha “Abrir o que for preciso” na lista.\n\nContinuar só em " +
            target.name + "?", true)) return;
        bool real = RealInput;
        if (!consent.Checked && !tell(ActionConsent(target, real) + "\n\nTarefa: " + question + "\n\nExecutar agora?", true)) return;
        if (task.Text.Trim() != question || active != null) return;
        await Run(target, question, real, null);
    }

    async Task Run(ActionTarget target, string question, bool real, VoicePanel voice)
    {
        cancelled = false;
        consent.Checked = false;
        if (!File.Exists(client)) {
            Record(question, "Instale o Freefall para Windows x64. Cliente esperado em " + client, false, true, voice);
            return;
        }
        // The full screen is shared, or the real pointer needs the room: keep
        // this conversation out of the way. In a voice session it is hidden.
        bool aside = voice == null && (real || target.name == null);
        string result = "A execução terminou sem resposta.";
        bool success = false, halted = false;
        string refused = null;
        var original = WindowState;
        using (var p = new Process()) {
            p.StartInfo = new ProcessStartInfo(client, ActionArguments(target, question, real,
                voice == null ? null : EarlierJson(voice.Earlier))) {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true,
                StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8,
                WorkingDirectory = Path.GetDirectoryName(client)
            };
            try {
                if (Environment.OSVersion.Platform == PlatformID.Win32NT)
                    SupplyKey(p.StartInfo, () => Environment.GetEnvironmentVariable(
                        "OPENROUTER_API_KEY", EnvironmentVariableTarget.User));
                if (aside) WindowState = FormWindowState.Minimized;
                p.Start();
                active = p;
                state.Text = "Executando  •  Esc duas vezes para parar";
                UpdateButtons();
                var stderr = p.StandardError.ReadToEndAsync();
                var output = new StringBuilder();
                string line;
                while ((line = await NextLine(p)) != null) {
                    if (line.StartsWith("ask: ", StringComparison.Ordinal)) {
                        var asked = ReadQuestion(line.Substring(5));
                        // The person authorized the mouse and the keyboard for this run just now.
                        if (asked.kind == "drive") Reply(p, asked, real);
                        else ShowPrompt(asked, p, delegate(string why) { refused = why; }, voice != null && voice.Hears);
                    } else if (line.StartsWith("ask-closed: ", StringComparison.Ordinal)) {
                        ClosePrompt(line.Substring(12));
                    } else output.AppendLine(line);
                }
                string errors = cancelled ? "" : await stderr;
                await Task.Run(() => p.WaitForExit());
                if (IsDisposed) return;
                string log = output.ToString();
                halted = Interrupted(log);
                success = !cancelled && p.ExitCode == 0 && !Interrupted(log);
                result = cancelled ? "Execução interrompida. O que já foi feito não é desfeito."
                    : ActionAnswer(log, errors, p.ExitCode, refused);
            } catch (Exception ex) {
                StopClient();
                cancelled = false;
                success = false;
                result = "Falha ao executar o cliente. " + ex.Message;
            } finally {
                active = null;
                ClosePrompt(null);
                if (!IsDisposed) {
                    if (aside) WindowState = original;
                    // Still in actions: the next task must not go out as a chat.
                    // Text read from the screen: marked as such for later questions.
                    if (voice != null) voice.Halted = cancelled || halted;
                    Record(question, result, success, true, voice);
                    RefreshProvider();
                    if (voice == null) Activate();
                    UpdateButtons();
                }
            }
        }
    }

    static bool Interrupted(string output) { return output.Contains("stopped: Esc pressed twice"); }

    static string ActionAnswer(string output, string errors, int code, string refused)
    {
        string said = output.StartsWith("say:", StringComparison.Ordinal) || output.Contains("\nsay:")
            ? Answer(output, "", 0) + Environment.NewLine + Environment.NewLine : "";
        if (Interrupted(output)) return said + "Execução interrompida com Esc. O que já foi feito não é desfeito.";
        if (code != 0 && output.Contains("stopped: you used the mouse or the keyboard"))
            return said + "Você mexeu no mouse ou no teclado, e o Freefall parou. Peça de novo para continuar.";
        if (code == 0) return said.Length > 0 ? said.Trim() : "Tarefa concluída.";
        if (refused != null) return said + refused;
        if (errors.Contains("no visible window of an app named"))
            return "O aplicativo escolhido não tem uma janela visível. Abra-o e tente novamente.";
        if (errors.Contains("timed out before the task ended"))
            return said + "O tempo da execução acabou antes do fim da tarefa. Confira o que já foi feito.";
        return Answer(output, errors, code).Replace("Falha na análise.", "A tarefa parou.");
    }

    static Question ReadQuestion(string json)
    {
        using (var stream = new MemoryStream(Encoding.UTF8.GetBytes(json))) {
            var q = (Question)new DataContractJsonSerializer(typeof(Question)).ReadObject(stream);
            if (q == null || String.IsNullOrEmpty(q.id) || q.text == null || q.seconds < 1) throw new InvalidDataException();
            return q;
        }
    }

    static void Reply(Process p, Question question, bool yes)
    {
        try {
            // With a UTF-8 console, .NET has already sent a byte order mark
            // on this pipe: the first line break keeps it off the answer.
            byte[] reply = Encoding.ASCII.GetBytes("\n" + question.id + (yes ? " yes\n" : " no\n"));
            p.StandardInput.BaseStream.Write(reply, 0, reply.Length);
            p.StandardInput.BaseStream.Flush();
        } catch (IOException) {} // the client ended: nothing was approved
        catch (InvalidOperationException) {}
    }

    [System.Runtime.InteropServices.DllImport("user32.dll")]
    static extern IntPtr GetForegroundWindow();
    [System.Runtime.InteropServices.DllImport("user32.dll")]
    static extern bool SetForegroundWindow(IntPtr window);

    void ShowPrompt(Question question, Process p, Action<string> onRefused, bool hears)
    {
        ClosePrompt(null);
        bool recipients = question.kind == "consent";
        // The real keyboard types in the window in front: give it back its
        // place before the client hears the answer.
        bool windows = Environment.OSVersion.Platform == PlatformID.Win32NT;
        IntPtr before = windows ? GetForegroundWindow() : IntPtr.Zero;
        bool spoken = hears && speech != null && SendsMessage(question);
        prompt = new ActionPrompt(question, Font, delegate(bool yes, bool expired) {
            if (spoken) speech.StopDictation();
            if (!yes) onRefused(recipients ? "Você não aceitou os destinatários. Nada foi enviado."
                : expired ? "A confirmação expirou, e a ação não foi executada. A tarefa parou aqui."
                : "Você negou a ação, e ela não foi executada. A tarefa parou aqui.");
            if (before != IntPtr.Zero && yes) SetForegroundWindow(before);
            Reply(p, question, yes);
        });
        var asked = prompt;
        if (spoken) asked.Hint("Diga “aprovar” para enviar ou “negar”, ou use os botões.");
        prompt.Show();
        prompt.Activate();
        if (spoken) HearAnswer(asked);
    }

    // The client took the question back, or the run ended. id null: any.
    void ClosePrompt(string id)
    {
        var old = prompt;
        if (old == null || (id != null && old.question.id != id)) return;
        prompt = null;
        if (old.Listening && speech != null) speech.StopDictation();
        old.Withdraw();
    }

    // Approves only by its button, which never has the focus at first: Enter,
    // Esc, closing the window and silence deny.
    sealed class ActionPrompt : Form
    {
        public readonly Question question;
        readonly Action<bool, bool> done;
        readonly Button approve = new Button(), deny = new Button();
        readonly Label remaining = new Label();
        readonly Timer clock = new Timer { Interval = 250 };
        readonly Stopwatch watch = Stopwatch.StartNew();
        bool answered;
        string hint = "";

        // The microphone hears the answer to this question.
        public bool Listening { get; private set; }

        public void Hint(string text)
        {
            hint = text;
            Listening = text.StartsWith("Diga", StringComparison.Ordinal);
            Count();
        }

        public ActionPrompt(Question q, Font font, Action<bool, bool> answer)
        {
            question = q;
            done = answer;
            bool recipients = q.kind == "consent";
            Text = recipients ? "Freefall PT • Quem recebe seus dados" : "Freefall PT • Confirmar ação";
            Font = font;
            AutoScaleDimensions = new SizeF(96, 96);
            AutoScaleMode = AutoScaleMode.Dpi;
            ClientSize = new Size(500, 268);
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = MinimizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            TopMost = true;
            BackColor = Color.White;
            ForeColor = Ink;
            var title = new Label { Text = recipients
                ? "O Freefall vai enviar a imagem compartilhada, a tarefa e o texto do aplicativo para:"
                : "O Freefall quer executar esta ação. Você aprova?" };
            title.SetBounds(20, 16, 460, 44);
            // Scrolls: a long action is never cut out of sight.
            var what = new TextBox { Multiline = true, ReadOnly = true, ScrollBars = ScrollBars.Vertical,
                BackColor = Color.FromArgb(242, 246, 248), AccessibleName = "Ação", TabStop = false, Text = Plain(q.text) };
            what.SetBounds(20, 64, 460, 104);
            remaining.SetBounds(20, 170, 460, 40);
            deny.Text = recipients ? "Não enviar" : "Negar";
            deny.SetBounds(20, 212, 224, 40);
            approve.Text = recipients ? "Aceitar e continuar" : "Aprovar";
            approve.SetBounds(256, 212, 224, 40);
            // A click meant for the window underneath does not approve.
            approve.Enabled = false;
            Controls.AddRange(new Control[] { title, what, remaining, deny, approve });
            ActiveControl = deny;
            AcceptButton = CancelButton = deny;
            approve.Click += delegate { Answer(true, false); };
            deny.Click += delegate { Answer(false, false); };
            FormClosing += delegate { Answer(false, false); };
            FormClosed += delegate { clock.Dispose(); };
            clock.Tick += delegate { Count(); };
            Count();
            clock.Start();
        }

        internal static string Plain(string text)
        {
            var clean = new StringBuilder();
            foreach (char c in text) {
                bool hidden = Char.IsControl(c) || Char.GetUnicodeCategory(c) == System.Globalization.UnicodeCategory.Format;
                clean.Append(hidden ? ' ' : c);
            }
            return clean.ToString();
        }

        void Count()
        {
            double left = question.seconds - watch.Elapsed.TotalSeconds;
            if (left <= 0) { Answer(false, true); return; }
            remaining.Text = "Sem resposta em " + (int)Math.Ceiling(left) + " s, a resposta é não." +
                (hint == "" ? "" : Environment.NewLine + hint);
            if (watch.ElapsedMilliseconds >= 700) approve.Enabled = true;
        }

        public void Answer(bool yes, bool expired)
        {
            if (answered) return;
            answered = true;
            clock.Stop();
            done(yes, expired);
            Close();
        }

        // Closes without an answer: nobody is waiting for one.
        public void Withdraw()
        {
            answered = true;
            clock.Stop();
            Close();
        }
    }
}
