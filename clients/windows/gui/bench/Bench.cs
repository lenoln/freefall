// Measures the time from sending a question to the first text on screen, against a fake
// model that answers at once. Compile with the files in gui/ (not Smoke.cs) and /main:Bench.
// Usage: Bench.exe <python with httpx> <fake_server.py> [questions per provider]
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed partial class Freefall
{
    internal Freefall(string directory, string interpreter, bool bench) : this(directory) { python = interpreter; }

    int Answers()
    {
        int count = 0, at = -1;
        string text = reply.Text;
        while ((at = text.IndexOf("marcador", at + 1, StringComparison.Ordinal)) >= 0) count++;
        return count;
    }

    // Returns the 95th percentile in milliseconds.
    internal async Task<double> Measure(string server, int port, int questions)
    {
        save.Checked = false;
        prefs = new Preferences { Server = server, TextModel = "falso", Vision = "falso", OllamaPort = port, StudioPort = port };
        Warm();
        await Task.Delay(1500); // Someone typing a question takes at least this long.
        var times = new List<double>();
        var watch = new Stopwatch();
        double seen = -1;
        int before = 0;
        EventHandler changed = delegate {
            if (seen < 0 && Answers() > before) seen = watch.Elapsed.TotalMilliseconds;
        };
        reply.TextChanged += changed;
        for (int i = 0; i < questions; i++) {
            if (i % 10 == 0) ClearChat();
            before = Answers();
            task.Text = "Pergunta " + i;
            seen = -1;
            watch.Restart();
            await Chat();
            if (seen < 0) throw new Exception("No answer: " + reply.Text);
            times.Add(seen);
            await Task.Delay(20);
        }
        reply.TextChanged -= changed;
        double first = times[0];
        times.Sort();
        double p95 = times[(int)Math.Ceiling(questions * 0.95) - 1];
        Console.WriteLine("{0}: n={1} first={2:0} p50={3:0} p95={4:0} max={5:0} ms", server, questions,
            first, times[(questions - 1) / 2], p95, times[questions - 1]);
        return p95;
    }

    internal async Task<bool> MeasureAll(int port, int questions)
    {
        double ollama = await Measure(Ollama, port, questions);
        double studio = await Measure(Studio, port, questions);
        return ollama < 200 && studio < 200;
    }
}

class Bench
{
    [STAThread]
    static int Main(string[] args)
    {
        int result = 1;
        int questions = args.Length > 2 ? Int32.Parse(args[2]) : 100;
        string directory = Path.Combine(Path.GetTempPath(), Guid.NewGuid().ToString("N"));
        var start = new ProcessStartInfo(args[0], Freefall.Quote(args[1])) {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true };
        using (var server = Process.Start(start)) {
            try {
                int port = Int32.Parse(server.StandardOutput.ReadLine());
                var window = new Freefall(directory, args[0], true);
                window.Shown += async delegate {
                    try { result = await window.MeasureAll(port, questions) ? 0 : 1; }
                    catch (Exception ex) { Console.Error.WriteLine(ex); }
                    finally { window.Close(); }
                };
                Application.Run(window);
            } finally { server.Kill(); }
        }
        return result;
    }
}
