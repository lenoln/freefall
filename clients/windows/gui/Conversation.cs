using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Windows.Forms;

internal sealed partial class Freefall
{
    readonly RichTextBox reply = new RichTextBox();
    readonly ListBox chats = new ListBox();
    readonly CheckBox save = new CheckBox();
    readonly Button remove = new Button();
    readonly Label storage = new Label();
    readonly string folder;
    readonly List<Turn> turns = new List<Turn>();
    string file;
    bool changing;
    static readonly Color Ink = Color.FromArgb(29, 43, 62);
    static readonly Color Teal = Color.FromArgb(0, 107, 96);
    static readonly Color Night = Color.FromArgb(24, 38, 55);
    static readonly Color Mist = Color.FromArgb(191, 211, 222);
    readonly Font heading = new Font("Segoe UI", 14, FontStyle.Bold);
    readonly Font bold = new Font("Segoe UI", 11, FontStyle.Bold);
    readonly Font italic = new Font("Segoe UI", 11, FontStyle.Italic);
    readonly Font mono = new Font("Consolas", 10);
    readonly Font bodyFont = new Font("Segoe UI", 11);
    readonly Font tag = new Font("Segoe UI", 9, FontStyle.Bold);

    void LayoutChat()
    {
        Text = "Freefall PT 2.8";
        StartPosition = FormStartPosition.CenterScreen;
        Font = new Font("Segoe UI", 10);
        AutoScaleDimensions = new SizeF(96, 96);
        AutoScaleMode = AutoScaleMode.Dpi;
        ClientSize = new Size(938, 626);
        MinimumSize = Size;
        BackColor = Color.FromArgb(242, 246, 248);
        ForeColor = Ink;
        var side = new Panel { BackColor = Night, ForeColor = Color.White };
        Place(side, "", 0, 0, 228, 626);
        side.Anchor |= AnchorStyles.Bottom;
        var logo = new Label { Font = new Font("Segoe UI", 18, FontStyle.Bold) };
        Place(logo, "Freefall", 20, 16, 126, 42);
        var version = new Label { ForeColor = Mist };
        Place(version, "PT 2.8", 151, 27, 72, 26);
        Place(reset, "+   Nova conversa", 16, 74, 196, 42);
        var section = new Label { ForeColor = Mist, Font = tag };
        Place(section, "CONVERSAS SALVAS", 20, 222, 198, 26);
        chats.AccessibleName = "Conversas salvas";
        chats.BackColor = Night;
        chats.ForeColor = Color.White;
        chats.BorderStyle = BorderStyle.None;
        chats.IntegralHeight = false;
        chats.DrawMode = DrawMode.OwnerDrawFixed;
        chats.ItemHeight = 40;
        chats.DrawItem += delegate(object sender, DrawItemEventArgs e) {
            if (e.Index < 0 || e.Index >= chats.Items.Count) return;
            bool chosen = (e.State & DrawItemState.Selected) != 0;
            using (var bg = new SolidBrush(chosen ? Color.FromArgb(50, 76, 91) : Night))
                e.Graphics.FillRectangle(bg, e.Bounds);
            TextRenderer.DrawText(e.Graphics, chats.Items[e.Index].ToString(), chats.Font,
                Rectangle.Inflate(e.Bounds, -6, 0), Color.White, TextFormatFlags.VerticalCenter |
                TextFormatFlags.EndEllipsis | TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix);
            e.DrawFocusRectangle();
        };
        Place(chats, "", 14, 250, 200, 238);
        chats.Anchor |= AnchorStyles.Bottom;
        Place(remove, "Excluir conversa", 16, 500, 196, 38);
        Place(storage, "", 20, 550, 195, 68);
        storage.ForeColor = Mist;
        foreach (Control c in new Control[] { logo, version, reset, section, chats, remove, storage })
            c.Parent = side;
        remove.Anchor = storage.Anchor = AnchorStyles.Bottom | AnchorStyles.Left;
        state.Font = bold;
        state.ForeColor = Teal;
        Place(state, "Conversa  •  OpenRouter", 254, 20, 306, 32);
        Place(save, "Salvar neste computador", 696, 16, 222, 32);
        save.Anchor = AnchorStyles.Top | AnchorStyles.Right;
        reply.ReadOnly = true;
        reply.DetectUrls = false;
        reply.BorderStyle = BorderStyle.None;
        reply.BackColor = Color.White;
        reply.Font = bodyFont;
        reply.AccessibleName = "Conversa";
        var transcript = new Panel { BackColor = Color.White, Padding = new Padding(18, 14, 12, 12) };
        Place(transcript, "", 254, 62, 658, 314);
        transcript.Anchor |= AnchorStyles.Right | AnchorStyles.Bottom;
        transcript.Controls.Add(reply);
        reply.Dock = DockStyle.Fill;
        Place(screen, "Analisar tela", 254, 388, 164, 30);
        task.Multiline = true;
        task.ScrollBars = ScrollBars.Vertical;
        task.MaxLength = 4000;
        task.Font = bodyFont;
        task.AccessibleName = "Mensagem";
        Place(task, "", 254, 426, 658, 72);
        Place(consent, "Autorizo compartilhar a tela inteira, a tarefa e o texto dos aplicativos com o provedor nesta execução. Pode haver cobrança.", 254, 502, 658, 60);
        notice.TextAlign = ContentAlignment.MiddleLeft;
        Place(notice, "O OpenRouter recebe sua pergunta e até 6 trocas anteriores, inclusive descrições da tela. Pode haver cobrança.", 254, 502, 658, 60);
        Place(send, "Enviar", 746, 568, 166, 40);
        Place(stop, "Parar", 620, 568, 114, 40);
        foreach (var b in new Button[] {send, reset, remove, stop}) {
            b.FlatStyle = FlatStyle.Flat;
            b.FlatAppearance.BorderSize = 0;
            b.BackColor = b == remove ? Color.FromArgb(46, 64, 85) :
                b == stop ? Color.FromArgb(222, 231, 235) : Teal;
            b.ForeColor = b == stop ? Ink : Color.White;
            b.Font = tag;
        }
        // A flat button keeps its colors when disabled and looks clickable.
        foreach (var b in new Button[] {send, stop}) {
            var button = b;
            var normal = b.BackColor;
            EventHandler paint = delegate { button.BackColor = button.Enabled ? normal : Color.FromArgb(226, 231, 235); };
            button.EnabledChanged += paint;
            paint(null, null);
        }
        foreach (Control c in new Control[] { task, consent, notice })
            c.Anchor = AnchorStyles.Bottom | AnchorStyles.Left | AnchorStyles.Right;
        screen.Anchor = AnchorStyles.Bottom | AnchorStyles.Left;
        send.Anchor = stop.Anchor = AnchorStyles.Bottom | AnchorStyles.Right;
        consent.Visible = false;
        screen.CheckedChanged += delegate {
            consent.Checked = false;
            consent.Visible = screen.Checked;
            notice.Visible = !screen.Checked;
            RefreshProvider();
            send.Text = screen.Checked ? "Analisar tela" : "Enviar";
            UpdateButtons();
        };
        save.Checked = true;
        save.CheckedChanged += delegate { StorageLabel(); };
        chats.SelectedIndexChanged += delegate {
            if (!changing && chats.SelectedItem != null) OpenChat((Entry)chats.SelectedItem);
        };
        remove.Click += delegate {
            if (file != null && MessageBox.Show(this, "Excluir esta conversa do computador?",
                "Freefall PT", MessageBoxButtons.YesNo, MessageBoxIcon.Question,
                MessageBoxDefaultButton.Button2) == DialogResult.Yes) DeleteChat();
        };
        FormClosed += delegate {
            foreach (var font in new Font[] { heading, bold, italic, mono, bodyFont, tag, logo.Font }) font.Dispose();
        };
        ClearChat();
        LoadList();
    }

    void WriteRun(string text, Font font, Color color)
    {
        reply.Select(reply.TextLength, 0);
        reply.SelectionFont = font;
        reply.SelectionColor = color;
        reply.SelectedText = text;
    }

    static readonly Regex Inline = new Regex(@"\*\*([^*]+)\*\*|`([^`]+)`|\*([^*]+)\*");
    void Markdown(string text)
    {
        bool code = false;
        foreach (string raw in text.Replace("\r", "").Split(new char[] { '\n' })) {
            if (raw.TrimStart().StartsWith("```")) { code = !code; continue; }
            if (code) { WriteRun(raw + "\n", mono, Teal); continue; }
            bool header = Regex.IsMatch(raw, @"^#{1,6} ");
            string line = Regex.Replace(raw, @"^#{1,6} ", "");
            line = Regex.Replace(line, @"^(\s*)[-*+] ", "$1•  ");
            int start = 0;
            Font normal = header ? heading : bodyFont;
            foreach (Match match in Inline.Matches(line)) {
                if (match.Index > start) WriteRun(line.Substring(start, match.Index - start), normal, Ink);
                int group = match.Groups[1].Success ? 1 : match.Groups[2].Success ? 2 : 3;
                WriteRun(match.Groups[group].Value, group == 1 ? bold : group == 2 ? mono : italic,
                    group == 2 ? Teal : Ink);
                start = match.Index + match.Length;
            }
            WriteRun(line.Substring(start) + "\n", normal, Ink);
        }
    }

    // Writes the question and the heading of the answer. Returns where they start.
    int ShowQuestion(string question, bool captured, bool success)
    {
        if (turns.Count == 0 && reply.Text.Replace("\r", "") == Welcome) reply.Clear();
        reply.Select(reply.TextLength, 0);
        int start = reply.SelectionStart;
        WriteRun(captured ? "VOCÊ   /   TELA\n" : "VOCÊ\n", tag, Teal);
        WriteRun(question + "\n\n", bodyFont, Ink);
        WriteRun(success ? "FREEFALL\n" : "AVISO\n", tag, success ? Teal : Color.Firebrick);
        return start;
    }

    // Where the answer being received starts, or -1. ShowTurn replaces it with the final turn.
    int partial = -1;

    void ShowPartial(string question, bool captured, string text)
    {
        if (partial < 0) {
            partial = ShowQuestion(question, captured, true);
            state.Text = "Respondendo  •  " + prefs.Server;
        }
        WriteRun(text, bodyFont, Ink);
        reply.SelectionStart = reply.TextLength;
        reply.ScrollToCaret();
    }

    void RemovePartial()
    {
        if (partial < 0) return;
        // A read-only RichTextBox ignores the deletion of a selection.
        reply.ReadOnly = false;
        reply.Select(partial, reply.TextLength - partial);
        reply.SelectedText = "";
        reply.ReadOnly = true;
        partial = -1;
    }

    void ShowTurn(Turn turn, bool success)
    {
        RemovePartial();
        ShowQuestion(turn.question, turn.screen, success);
        if (success) Markdown(turn.answer);
        else WriteRun(turn.answer + "\n", bodyFont, Ink);
        WriteRun("\n", bodyFont, Ink);
        reply.SelectionStart = reply.TextLength;
        reply.ScrollToCaret();
        if (!success) return;
        turns.Add(turn);
        history.Add(new Message("user", turn.question));
        history.Add(new Message("assistant", turn.answer) { FromScreen = turn.screen });
        if (history.Count > 12) history.RemoveRange(0, 2);
    }

    [DataContract]
    sealed class Turn
    {
        [DataMember] public string question, answer;
        [DataMember] public bool screen;
    }

    sealed class Entry
    {
        public string path, title;
        public override string ToString() { return title; }
    }

    void StorageLabel()
    {
        storage.Text = save.Checked ? "Texto salvo com proteção da conta do Windows." : "Temporária. O texto será descartado ao sair.";
    }

    List<Turn> ReadChat(string path)
    {
        byte[] data = ProtectedData.Unprotect(File.ReadAllBytes(path), null, DataProtectionScope.CurrentUser);
        using (var stream = new MemoryStream(data)) {
            var items = (List<Turn>)new DataContractJsonSerializer(typeof(List<Turn>)).ReadObject(stream);
            if (items == null || items.Count == 0 ||
                items.Exists(t => t == null || t.question == null || t.answer == null)) throw new InvalidDataException();
            return items;
        }
    }

    void LoadList()
    {
        changing = true;
        try {
            chats.Items.Clear();
            if (!Directory.Exists(folder)) return;
            FileInfo[] paths = new DirectoryInfo(folder).GetFiles("*.chat");
            Array.Sort(paths, (a, b) => b.LastWriteTimeUtc.CompareTo(a.LastWriteTimeUtc));
            int failed = 0;
            foreach (var path in paths) {
                string title;
                try { title = ReadChat(path.FullName)[0].question; }
                catch (Exception) { failed++; continue; }
                chats.Items.Add(new Entry { path = path.FullName, title = title });
            }
            if (failed > 0) storage.Text = "Conversas ilegíveis preservadas: " + failed;
        } catch (Exception) { storage.Text = "Não foi possível listar as conversas."; }
        finally { changing = false; }
    }

    void SaveChat()
    {
        string target = file ?? Path.Combine(folder, Guid.NewGuid().ToString("N") + ".chat");
        string tmp = target + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try {
            Directory.CreateDirectory(folder);
            using (var buffer = new MemoryStream()) {
                new DataContractJsonSerializer(typeof(List<Turn>)).WriteObject(buffer, turns);
                File.WriteAllBytes(tmp, ProtectedData.Protect(buffer.ToArray(), null, DataProtectionScope.CurrentUser));
            }
            if (file == null) File.Move(tmp, target);
            else File.Replace(tmp, target, null);
            file = target;
            changing = true;
            if (chats.SelectedItem != null) chats.Items.RemoveAt(chats.SelectedIndex);
            chats.Items.Insert(0, new Entry { path = file, title = turns[0].question });
            chats.SelectedIndex = 0;
            StorageLabel();
        } catch (Exception) {
            storage.Text = "Falha ao salvar. A última resposta só está na memória.";
        } finally {
            changing = false;
            try { File.Delete(tmp); } catch (IOException) {} catch (UnauthorizedAccessException) {}
        }
    }

    void OpenChat(Entry entry)
    {
        List<Turn> items;
        try { items = ReadChat(entry.path); }
        catch (Exception) {
            changing = true;
            chats.ClearSelected();
            changing = false;
            storage.Text = "Não foi possível abrir esta conversa.";
            return;
        }
        ResetView();
        file = entry.path;
        save.Checked = true;
        reply.Clear();
        foreach (var turn in items) ShowTurn(turn, true);
        StorageLabel();
        UpdateButtons();
    }

    void DeleteChat()
    {
        try { File.Delete(file); }
        catch (Exception) { storage.Text = "Não foi possível excluir a conversa."; return; }
        ClearChat();
        LoadList();
    }

    void ResetView()
    {
        Silence();
        file = null;
        turns.Clear();
        history.Clear();
        task.Clear();
        task.ClearUndo();
        screen.Checked = act.Checked = consent.Checked = false;
        reply.Clear();
        reply.ClearUndo();
        task.Focus();
    }

    void ClearChat()
    {
        changing = true;
        chats.ClearSelected();
        changing = false;
        ResetView();
        WriteRun("Como posso ajudar?\n\n", heading, Ink);
        WriteRun("Escreva uma pergunta, marque Analisar tela para descrever o que está aberto ou Executar ações para agir em um aplicativo.", bodyFont, Ink);
        StorageLabel();
        UpdateButtons();
    }
}
