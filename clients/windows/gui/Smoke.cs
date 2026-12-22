// Compile with Freefall.cs and /main:Smoke. The test acts as its own fake client.
using System;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed partial class Freefall
{
    internal Freefall(string fake) : this() { client = fake; }

    internal async Task Check()
    {
        var start = new System.Diagnostics.ProcessStartInfo();
        const string name = "OPENROUTER_API_KEY";
        start.EnvironmentVariables.Remove(name);
        SupplyKey(start, () => "  test-user  ");
        if (start.EnvironmentVariables[name] != "test-user") throw new Exception("User fallback");
        SupplyKey(start, () => "different");
        if (start.EnvironmentVariables[name] != "test-user") throw new Exception("Process priority");
        if (!Answer("log: brain error missing_key", "", 1).Contains(name)) throw new Exception("Missing key");
        if (send.Enabled) throw new Exception("Consent required");
        consent.Checked = true;
        task.Text = Smoke.Example;
        if (send.Enabled) throw new Exception("Editing should reset consent");
        consent.Checked = true;
        await Analyze();
        if (reply.Text.Trim() != "Olá!" || send.Enabled)
            throw new Exception("Unexpected response " + reply.Text);
        if (Answer("session x\r\nsay: Resposta em português.\r\n", "diagnóstico separado", 0) != "Resposta em português.")
            throw new Exception("Windows line endings");
        if (!Answer("say:   \r\n", "", 0).Contains("sem enviar")) throw new Exception("Empty reply");
        if (Answer("session x\nsay: Olá\nsay: mundo\nlog: end", "", 0) != "Olá" + Environment.NewLine + "mundo")
            throw new Exception("Multiple replies");
        var partialText = Answer("say: Parcial\nlog: brain error sem rede", "error: task stopped", 1);
        if (!partialText.Contains("Parcial") || !partialText.Contains("Falha")) throw new Exception("Partial reply");
        BeginInvoke(new Action(delegate {
            foreach (Form d in Application.OpenForms) { if (d != this) { d.Close(); break; } }
        }));
        ShowResult();
        task.Text = "wait";
        consent.Checked = true;
        var pending = Analyze();
        await Task.Delay(200);
        StopClient();
        await pending;
        if (reply.Text != "Análise interrompida.") throw new Exception("Stop failed");
        if (!Answer("", "no terminal", 1).Contains("autorizar")) throw new Exception("Consent error");
        if (!Answer("", "CERTIFICATE_VERIFY_FAILED", 1).Contains("certificado")) throw new Exception("TLS error");
    }
}

class Smoke
{
    internal const string Example = "Descrição de \"teste\" & fim\\";
    [STAThread]
    static int Main(string[] args)
    {
        if (args.Length > 0) {
            if (args.Length != 4 || args[0] != "--mode" || args[1] != "dry-run" || args[2] != "--text") return 2;
            if (args[3] == "wait") System.Threading.Thread.Sleep(10000);
            if (args[3] != Example) return 3;
            Console.OutputEncoding = new UTF8Encoding(false);
            Console.WriteLine("session test\nsay: Olá!");
            return 0;
        }
        int result = 1;
        var window = new Freefall(Application.ExecutablePath);
        window.Shown += async delegate {
            try { await window.Check(); result = 0; }
            catch (Exception ex) { Console.Error.WriteLine(ex); }
            finally { window.Close(); }
        };
        Application.Run(window);
        return result;
    }
}
