using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;
using Sentinel.Managed.Bootstrap;

namespace Sentinel.Managed.Tests
{
    public static class DomainUnloadTests
    {
        private static int _peerTicks;

        public static int Main(string[] args)
        {
            try
            {
                Check(args.Length == 0 || (args.Length == 1 && args[0] == "--peer-stalled"), "invalid domain fixture mode");
                Environment.SetEnvironmentVariable("SENTINEL_UNLOAD_STALL_PEER", args.Length == 1 ? "1" : null);
                Environment.SetEnvironmentVariable("SENTINEL_FACADE_SERVICES", null);
                Environment.SetEnvironmentVariable("SENTINEL_WORLD_ENTITY_NATIVES", null);
                BootstrapHost.HostTitleHash = new byte[32];
                for (int i = 0; i < 32; i++) BootstrapHost.HostTitleHash[i] = 0x53;
                ulong peer = Load("peer", null);
                TickPeer(peer, 1);
                for (int cycle = 0; cycle < 6; cycle++) Overlap(peer, cycle);
                TickPeer(peer, 20);
                Retire(peer, null);
                Check(_peerTicks == 20, "persistent peer lost progress");
                Console.WriteLine("PASS actual_appdomain_unload_overlapping_replacements cycles=6 domains=13 peer_ticks=20");
                Console.WriteLine("DomainUnloadTests tests=1 passed=1 failed=0");
                return 0;
            }
            catch (Exception ex) { Console.Error.WriteLine("FAIL DomainUnloadTests: " + ex); return 1; }
        }

        private static void Overlap(ulong peer, int cycle)
        {
            string prefix = "Local\\SentinelUnload-" + Guid.NewGuid().ToString("N");
            using (EventWaitHandle entered = new EventWaitHandle(false, EventResetMode.ManualReset, prefix + "-entered"))
            using (EventWaitHandle release = new EventWaitHandle(false, EventResetMode.ManualReset, prefix + "-release"))
            {
                ulong old = Load("old", prefix);
                DomainProbe oldProbe = Probe(old);
                Tick(old, 1);
                Check(oldProbe.ObserveContext(), "active generation context weak probe was dead");
                TickPeer(peer, (ulong)(cycle * 3 + 2));
                Stopwatch watch = Stopwatch.StartNew();
                int retained = BootstrapHost.UnloadBoundary(old, 50);
                Check(retained == Status.RetainedClosed && entered.WaitOne(5000), "old cleanup did not remain retained at its barrier");
                Check(Session(old).DomainUnloaded == 0 && Session(old).AdmissionClosed == 1,
                    "old generation domain disappeared or admission stayed open");
                ulong replacement = 0;
                try
                {
                    Check(TickStatus(old, 2) != Status.Ok, "closed old generation accepted a tick");
                    replacement = Load("replacement", null);
                    Tick(replacement, 1);
                    Tick(replacement, 2);
                    Check(Probe(replacement).Ticks() == 2 && Session(old).DomainUnloaded == 0 && !release.WaitOne(0),
                        "replacement did not tick while old cleanup remained blocked");
                    TickPeer(peer, (ulong)(cycle * 3 + 3));
                    Console.WriteLine("DOMAIN_OVERLAP cycle=" + cycle + " old_closed=1 old_domain_unloaded=0 replacement_ticks=2 peer_during=1");
                }
                finally { release.Set(); }
                Retire(old, oldProbe);
                TickPeer(peer, (ulong)(cycle * 3 + 4));
                Tick(replacement, 3);
                Retire(replacement, null);
                watch.Stop();
                using (Process process = Process.GetCurrentProcess())
                {
                    process.Refresh();
                    Console.WriteLine("DOMAIN_SAMPLE cycle=" + cycle + " unloaded=2 weak_domains=0 weak_loaders=0 stale_proxy_rejected=1"
                        + " peer_ticks=" + _peerTicks + " private_bytes=" + process.PrivateMemorySize64
                        + " process_threads=" + process.Threads.Count + " elapsed_ms=" + watch.ElapsedMilliseconds);
                }
            }
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static ulong Load(string role, string prefix)
        {
            Environment.SetEnvironmentVariable("SENTINEL_UNLOAD_ROLE", role);
            Environment.SetEnvironmentVariable("SENTINEL_UNLOAD_GATE", prefix);
            string path = typeof(DomainFiberPlugin).Assembly.Location;
            string request = path + "\n" + typeof(DomainFiberPlugin).FullName + "\n" + FileHash.Sha256Hex(path)
                + "\n" + FileHash.Sha256Hex(typeof(ContractInfo).Assembly.Location) + "\nsentinel-synthetic-v1\nhappy";
            byte[] bytes = Encoding.UTF8.GetBytes(request);
            IntPtr pointer = Marshal.AllocHGlobal(bytes.Length);
            try
            {
                Marshal.Copy(bytes, 0, pointer, bytes.Length);
                ulong token;
                int status = BootstrapHost.LoadBoundary(pointer, (uint)bytes.Length, out token);
                Check(status == Status.Ok && token != 0, "actual BootstrapHost load failed: " + status);
                return token;
            }
            finally { Marshal.FreeHGlobal(pointer); }
        }

        private static GenerationSession Session(ulong token)
        {
            return (GenerationSession)typeof(BootstrapHost).GetMethod("FindSession", BindingFlags.Static | BindingFlags.NonPublic)
                .Invoke(null, new object[] { token });
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static DomainProbe Probe(ulong token)
        {
            return (DomainProbe)Session(token).Domain.CreateInstanceFromAndUnwrap(
                typeof(DomainProbe).Assembly.Location, typeof(DomainProbe).FullName);
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static void Retire(ulong token, DomainProbe stale)
        {
            // A deliberately short first close retains the in-flight cleanup.
            // Join that same attempt before asking the host to resume its phases.
            UnloadAttempt previous;
            GenerationSession pending = Session(token);
            lock (pending.Gate) { previous = pending.CurrentAttempt; }
            if (previous != null) Check(previous.Worker.Join(5000), "retained cleanup worker did not finish after release");
            int status = BootstrapHost.UnloadBoundary(token, 5000);
            Check(status == Status.Unloaded, "actual unload did not complete: " + status
                + " domain=" + Session(token).DomainUnloaded + " weak=" + BootstrapHost.InspectBoundary(token, 1));
            GenerationSession session = Session(token);
            Check(session.DomainUnloaded == 1 && session.CleanupCompleted == 1 && session.WeakObservedDead == 1,
                "unload lacks primary success and weak observations");
            Check(!session.WeakDomain.IsAlive && !session.WeakLoader.IsAlive && session.Domain == null && session.Loader == null,
                "unloaded tombstone retained its domain or loader");
            Check(BootstrapHost.InspectBoundary(token, 1) == 0 && BootstrapHost.InspectBoundary(token, 4) == 1,
                "weak/cleanup counters disagree");
            Check(TickStatus(token, 100) != Status.Ok, "unloaded generation accepted a tick");
            if (stale != null)
            {
                bool rejected = false;
                try { stale.Ticks(); }
                catch (AppDomainUnloadedException) { rejected = true; }
                catch (System.Runtime.Remoting.RemotingException) { rejected = true; }
                Check(rejected, "proxy into unloaded domain remained callable");
            }
        }

        private static void Tick(ulong token, ulong index) { Check(TickStatus(token, index) == Status.Ok, "generation tick failed"); }
        private static void TickPeer(ulong token, ulong index)
        {
            DomainProbe peer = Probe(token);
            int before = peer.Ticks();
            Check(before == _peerTicks, "peer progress counter disagreed before tick");
            Tick(token, index);
            Check(peer.Ticks() == before + 1, "peer fiber did not progress on its accepted tick");
            _peerTicks = before + 1;
        }
        private static int TickStatus(ulong token, ulong index)
        {
            NativeTickV1 tick = new NativeTickV1();
            tick.Index = index; tick.DeltaSeconds = .01;
            IntPtr input = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(NativeTickV1)));
            IntPtr output = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(NativeStepResultV1)));
            try { Marshal.StructureToPtr(tick, input, false); return BootstrapHost.AdvanceBoundary(token, input, output); }
            finally { Marshal.FreeHGlobal(input); Marshal.FreeHGlobal(output); }
        }
        internal static void Check(bool value, string message) { if (!value) throw new InvalidOperationException(message); }
    }

}
