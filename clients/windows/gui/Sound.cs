using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Speech.AudioFormat;
using System.Threading;
using System.Windows.Forms;

// The microphone and the speaker Freefall PT uses. Both are saved by the name Windows
// shows: the worker (src/freefall/audio/sources.py) finds the microphone by the same name.
internal sealed partial class Freefall
{
    const string WindowsDefault = "Padrão do Windows";

    static class SoundDevices
    {
        const int Active = 1, Console = 0, FriendlyName = 14;

        [ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
        class Enumerator {}

        [ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IEnumerator
        {
            void EnumAudioEndpoints(int flow, int states, out ICollection devices);
            [PreserveSig] int GetDefaultAudioEndpoint(int flow, int role, out IDevice device);
        }

        [ComImport, Guid("0BD7A1BE-7A1A-44DB-8397-CC5392387B5E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface ICollection
        {
            void GetCount(out int count);
            void Item(int index, out IDevice device);
        }

        [ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IDevice
        {
            void Activate(ref Guid id, int context, IntPtr options, out IntPtr result);
            void OpenPropertyStore(int access, out IProperties properties);
            void GetId([MarshalAs(UnmanagedType.LPWStr)] out string id);
        }

        [ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IProperties
        {
            void GetCount(out int count);
            void GetAt(int index, out Key key);
            void GetValue(ref Key key, out Value value);
        }

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        struct Key { public Guid group; public int id; }

        [StructLayout(LayoutKind.Sequential)]
        struct Value { public short type, a, b, c; public IntPtr data, more; }

        [DllImport("ole32.dll")] static extern int PropVariantClear(ref Value value);

        static string Name(IDevice device)
        {
            IProperties properties;
            device.OpenPropertyStore(0, out properties);
            var key = new Key { group = new Guid("a45c254e-df1c-4efd-8020-67d146a850e0"), id = FriendlyName };
            Value value;
            properties.GetValue(ref key, out value);
            try { return value.type == 31 ? Marshal.PtrToStringUni(value.data) ?? "" : ""; } // VT_LPWSTR
            finally { PropVariantClear(ref value); }
        }

        // Name and Windows id of each connected device.
        static List<KeyValuePair<string, string>> All(bool microphones)
        {
            var found = new List<KeyValuePair<string, string>>();
            ICollection devices;
            int count;
            ((IEnumerator)new Enumerator()).EnumAudioEndpoints(microphones ? 1 : 0, Active, out devices);
            devices.GetCount(out count);
            for (int i = 0; i < count; i++) {
                try {
                    IDevice device;
                    string id;
                    devices.Item(i, out device);
                    device.GetId(out id);
                    string name = Name(device);
                    if (name != "") found.Add(new KeyValuePair<string, string>(name, id));
                } catch (COMException) {} // Unplugged while listing.
            }
            return found;
        }

        public static List<string> Names(bool microphones)
        {
            var names = new List<string>();
            foreach (var device in All(microphones)) if (!names.Contains(device.Key)) names.Add(device.Key);
            return names;
        }

        // The device Windows uses now when none is chosen, or "" when there is none.
        public static string Default(bool microphones)
        {
            IDevice device;
            int result = ((IEnumerator)new Enumerator()).GetDefaultAudioEndpoint(microphones ? 1 : 0, Console, out device);
            return result == 0 && device != null ? Name(device) : "";
        }

        [DllImport("winmm.dll")] static extern int waveOutGetNumDevs();
        [DllImport("winmm.dll")] static extern int waveOutMessage(IntPtr device, int message, out int size, IntPtr unused);
        [DllImport("winmm.dll")] static extern int waveOutMessage(IntPtr device, int message, IntPtr text, IntPtr size);
        const int IdQuery = 0x811, IdSize = 0x812; // DRV_QUERYFUNCTIONINSTANCEID and its size

        // The number of a speaker for waveOutOpen, or -1 (the Windows default) when it is not connected.
        public static int Speaker(string name)
        {
            if (String.IsNullOrEmpty(name)) return -1;
            try {
                foreach (var device in All(false)) {
                    if (device.Key != name) continue;
                    for (int n = 0; n < waveOutGetNumDevs(); n++) {
                        int size;
                        if (waveOutMessage((IntPtr)n, IdSize, out size, IntPtr.Zero) != 0 || size <= 0) continue;
                        IntPtr text = Marshal.AllocHGlobal(size);
                        try {
                            if (waveOutMessage((IntPtr)n, IdQuery, text, (IntPtr)size) == 0 &&
                                String.Equals(Marshal.PtrToStringUni(text), device.Value, StringComparison.OrdinalIgnoreCase)) return n;
                        } finally { Marshal.FreeHGlobal(text); }
                    }
                }
            } catch (COMException) {}
            return -1;
        }
    }

    // System.Speech only plays on the Windows default device. For another one it writes
    // its sound here, and each block is queued on that device as soon as it arrives.
    sealed class SpeakerStream : Stream
    {
        [StructLayout(LayoutKind.Sequential, Pack = 1)]
        struct Format { public short tag, channels; public int rate, bytes; public short align, bits, extra; }
        [StructLayout(LayoutKind.Sequential)]
        struct Header { public IntPtr data; public int length, recorded; public IntPtr user; public int flags, loops; public IntPtr next, reserved; }
        [DllImport("winmm.dll")] static extern int waveOutOpen(out IntPtr wave, int device, ref Format format, IntPtr callback, IntPtr instance, int flags);
        [DllImport("winmm.dll")] static extern int waveOutPrepareHeader(IntPtr wave, IntPtr header, int size);
        [DllImport("winmm.dll")] static extern int waveOutUnprepareHeader(IntPtr wave, IntPtr header, int size);
        [DllImport("winmm.dll")] static extern int waveOutWrite(IntPtr wave, IntPtr header, int size);
        [DllImport("winmm.dll")] static extern int waveOutReset(IntPtr wave);
        [DllImport("winmm.dll")] static extern int waveOutClose(IntPtr wave);

        public const int Rate = 22050;
        const int Done = 1;
        static readonly int HeaderSize = Marshal.SizeOf(typeof(Header));
        readonly Queue<IntPtr> queued = new Queue<IntPtr>();
        readonly object gate = new object();
        IntPtr wave;
        long written;
        bool closed;

        public SpeakerStream(int device)
        {
            var format = new Format { tag = 1, channels = 1, rate = Rate, bytes = Rate * 2, align = 2, bits = 16 };
            if (waveOutOpen(out wave, device, ref format, IntPtr.Zero, IntPtr.Zero, 0) != 0) throw new IOException();
        }

        public static SpeechAudioFormatInfo Speech
        {
            get { return new SpeechAudioFormatInfo(Rate, AudioBitsPerSample.Sixteen, AudioChannel.Mono); }
        }

        public override void Write(byte[] buffer, int offset, int count)
        {
            if (count <= 0) return;
            lock (gate) {
                if (closed) return; // Reading stopped: the rest is dropped.
                Release(false);
                IntPtr block = Marshal.AllocHGlobal(HeaderSize + count), data = IntPtr.Add(block, HeaderSize);
                Marshal.Copy(buffer, offset, data, count);
                Marshal.StructureToPtr(new Header { data = data, length = count }, block, false);
                if (waveOutPrepareHeader(wave, block, HeaderSize) != 0) { Marshal.FreeHGlobal(block); throw new IOException(); }
                if (waveOutWrite(wave, block, HeaderSize) != 0) {
                    waveOutUnprepareHeader(wave, block, HeaderSize);
                    Marshal.FreeHGlobal(block);
                    throw new IOException(); // The device was unplugged.
                }
                queued.Enqueue(block);
                written += count;
            }
        }

        // Frees the blocks that were played, or all of them after waveOutReset.
        void Release(bool all)
        {
            while (queued.Count > 0) {
                var header = (Header)Marshal.PtrToStructure(queued.Peek(), typeof(Header));
                if (!all && (header.flags & Done) == 0) return;
                IntPtr block = queued.Dequeue();
                waveOutUnprepareHeader(wave, block, HeaderSize);
                Marshal.FreeHGlobal(block);
            }
        }

        public bool Played { get { lock (gate) { if (!closed) Release(false); return queued.Count == 0; } } }

        protected override void Dispose(bool disposing)
        {
            lock (gate) {
                if (!closed) {
                    closed = true;
                    waveOutReset(wave);
                    Release(true);
                    waveOutClose(wave);
                }
            }
            base.Dispose(disposing);
        }

        public override bool CanRead { get { return false; } }
        public override bool CanSeek { get { return false; } }
        public override bool CanWrite { get { return true; } }
        public override long Length { get { return written; } }
        public override long Position { get { return written; } set { throw new NotSupportedException(); } }
        public override void Flush() {}
        public override int Read(byte[] buffer, int offset, int count) { throw new NotSupportedException(); }
        public override long Seek(long offset, SeekOrigin origin) { throw new NotSupportedException(); }
        public override void SetLength(long value) { throw new NotSupportedException(); }
    }

    sealed partial class SettingsDialog
    {
        readonly ComboBox microphones = new ComboBox(), speakers = new ComboBox();
        readonly Label soundStatus = new Label();
        readonly Button tryMicrophone = new Button(), trySpeaker = new Button();
        ISpeech trial;

        void SetupSound(Control tab, Preferences p)
        {
            Put(tab, new Label(), "Entrada • microfone da voz local", 18, 18, 492, 24);
            Put(tab, microphones, "", 18, 44, 370, 32);
            Put(tab, tryMicrophone, "Testar", 398, 42, 116, 32);
            Put(tab, new Label(), "Saída • leitura em voz alta", 18, 100, 492, 24);
            Put(tab, speakers, "", 18, 126, 370, 32);
            Put(tab, trySpeaker, "Testar", 398, 124, 116, 32);
            Put(tab, soundStatus, "", 18, 178, 370, 72);
            soundStatus.ForeColor = Teal;
            var again = new Button();
            Put(tab, again, "Atualizar", 398, 178, 116, 32);
            Put(tab, new Label(), "O ditado Win + H sempre usa o microfone padrão do Windows. Se o microfone escolhido for desconectado, " +
                "o Freefall avisa e não abre outro. Se a saída escolhida for desconectada, a leitura sai no padrão do Windows.",
                18, 262, 496, 96);
            foreach (var list in new[] { microphones, speakers }) {
                list.DropDownStyle = ComboBoxStyle.DropDownList;
                list.DropDownWidth = 496;
                list.SelectedIndexChanged += delegate { StopTrial(); ShowSound(); };
            }
            again.Click += delegate {
                StopTrial();
                ListDevices(microphones, true, Chosen(microphones));
                ListDevices(speakers, false, Chosen(speakers));
                ShowSound();
            };
            ListDevices(microphones, true, p.Microphone);
            ListDevices(speakers, false, p.Speaker);
            ShowSound();
            tryMicrophone.Click += delegate { TryMicrophone(); };
            trySpeaker.Click += delegate { TrySpeaker(); };
            FormClosed += delegate { StopTrial(); };
        }

        sealed class SoundChoice
        {
            public string name = "", label;
            public override string ToString() { return label; }
        }

        static string Chosen(ComboBox list)
        {
            var choice = list.SelectedItem as SoundChoice;
            return choice == null ? "" : choice.name;
        }

        static void ListDevices(ComboBox list, bool input, string chosen)
        {
            var names = new List<string>();
            string normal = "";
            try { names = SoundDevices.Names(input); normal = SoundDevices.Default(input); }
            catch (COMException) {} // No audio service: only the default is offered.
            list.Items.Clear();
            list.Items.Add(new SoundChoice { label = WindowsDefault + (normal == "" ? "" : " • " + normal) });
            foreach (string name in names) list.Items.Add(new SoundChoice { name = name, label = name });
            int index = String.IsNullOrEmpty(chosen) ? 0 : names.IndexOf(chosen) + 1;
            if (index == 0 && !String.IsNullOrEmpty(chosen))
                // Kept, so saving another setting does not forget an unplugged headset.
                index = list.Items.Add(new SoundChoice { name = chosen, label = chosen + " (desconectado)" });
            list.SelectedIndex = index;
        }

        void ShowSound()
        {
            tryMicrophone.Enabled = app.LocalVoiceReady;
            soundStatus.Text = app.LocalVoiceReady ? "Teste antes de salvar: o microfone mostra o que ouviu." :
                "Para testar e usar o microfone escolhido, baixe a voz local na aba Voz e jogo.";
        }

        ISpeech Trial()
        {
            StopTrial();
            app.DropSpeech(); // Two copies of the speech model would not help anyone.
            return trial = app.CreateSpeech(new Preferences { Voice = voices.SelectedIndex > 0 ? voices.Text : "",
                Rate = (int)speed.Value, Volume = (int)volume.Value,
                Microphone = Chosen(microphones), Speaker = Chosen(speakers) });
        }

        void StopTrial()
        {
            if (trial != null) trial.Dispose();
            trial = null;
            tryMicrophone.Text = "Testar";
        }

        void TryMicrophone()
        {
            if (trial != null && tryMicrophone.Text == "Parar") { StopTrial(); ShowSound(); return; }
            try {
                var current = Trial();
                current.StartDictation(delegate(string text) { if (trial == current) soundStatus.Text = text; }, delegate(string text) {
                    if (trial != current) return;
                    string problem = current.Problem;
                    StopTrial();
                    soundStatus.Text = problem ?? (String.IsNullOrWhiteSpace(text) ?
                        "O microfone abriu, mas não ouvi nenhuma fala." : "Ouvi: “" + text + "”");
                });
                tryMicrophone.Text = "Parar";
            } catch (Exception) { StopTrial(); soundStatus.Text = "Não foi possível testar o microfone."; }
        }

        void TrySpeaker()
        {
            try {
                var current = Trial();
                current.Read("Olá! É por aqui que você vai me ouvir.", delegate {
                    if (trial == current) { StopTrial(); soundStatus.Text = "Se você não ouviu, escolha outra saída."; }
                });
                soundStatus.Text = "Falando na saída escolhida…";
            } catch (Exception) { StopTrial(); soundStatus.Text = "Não foi possível falar nesta saída. Confira se há uma voz em português no Windows."; }
        }
    }
}
