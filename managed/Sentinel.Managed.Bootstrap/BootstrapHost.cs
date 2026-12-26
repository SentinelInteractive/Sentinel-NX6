using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Default-domain boundary implementations behind BridgeV1.
    //
    // Load creates one child AppDomain generation per plugin and
    // returns an opaque token. A failed load that retains work returns
    // RetainedClosed with a closed token for cleanup through Unload/Inspect.
    // Advance copies the native tick into the
    // contract record, dispatches it through the child loader proxy
    // under an admission/active guard, and copies the step result
    // back. Unload closes admission, drains and cleans up in the
        // child, unloads the domain, and reports Unloaded only once both
        // weak targets are observed dead; every timeout path
    // reports RetainedClosed and stays retryable. Inspect answers the
    // five ABI operations from session tombstones.
    //
    // All four boundary functions catch every exception: no managed
    // exception may cross into native code.
    internal static class BootstrapHost
    {
        private const int DefaultTimeoutMs = 5000;
        private const int MaxTimeoutMs = 600000;
        private const int MaxRequestBytes = 65536;
        private const int BridgeV1Size = 48;
        private const int InspectNativeOwnerClosed = 5;

        private static readonly int ExpectedContractVersion = 1;

        private static readonly object RegistryGate = new object();
        private static readonly Dictionary<ulong, GenerationSession> Sessions =
            new Dictionary<ulong, GenerationSession>();
        private static readonly object LoadGate = new object();
        // Guarded by LoadGate. Native owner close is context-wide and permanent;
        // neither unload nor failed-load cleanup can make the callbacks reusable.
        private static bool _nativeGenerationIssued;
        private static long _lastToken;

        // HostApiV1 values captured at Init. The delegate is rooted
        // for the process lifetime, mirroring the boundary delegates.
        internal static IntPtr HostLogFunction;
        internal static IntPtr HostLogContext;
        internal static byte[] HostTitleHash;
        // Stored as the base Delegate type: if the host function
        // pointer originated as a managed thunk of another delegate
        // type with the same signature, GetDelegateForFunctionPointer
        // returns that delegate object and a typed cast would fail.
        // Rooting only requires keeping the object alive.
        internal static Delegate RootedNativeLog;
        internal static HostNativeCallbacks NativeCallbacks;
        // Null unless the host advertised a complete HostApiV3 console
        // tail at Init. Absence is not an Init failure: the console
        // service is optional, like the native tail, and plugins then
        // see Unsupported instead of a fabricated console state.
        internal static HostConsoleCallbacks ConsoleCallbacks;
        internal static HostWorldCallbacks WorldCallbacks;
        // Null unless the host advertised a complete HostApiV5 facade
        // tail (288-byte prefix) at Init. Absence is not an Init
        // failure: the resident facade services are optional and stay
        // uninstalled (facades report Unsupported), exactly like the
        // console/world tails.
        internal static HostFacadeCallbacks FacadeCallbacks;
        internal static HostSpawnCallbacks SpawnCallbacks;

        // ----------------------------------------------------------------
        // HostApiV1 capture (called from Entry.Init before publishing)
        // ----------------------------------------------------------------

        internal static bool TryCaptureHostApi(IntPtr hostApi, out string error)
        {
            error = null;
            try
            {
                if (hostApi == IntPtr.Zero)
                {
                    error = "HostApi pointer is null";
                    return false;
                }
                byte[] header = new byte[8];
                Marshal.Copy(hostApi, header, 0, header.Length);
                uint version = BitConverter.ToUInt32(header, 0);
                uint prefixSize = BitConverter.ToUInt32(header, 4);
                // HostApiV1 header is exactly [version u32, prefix_size u32].
                bool headerOk = version == 1 && prefixSize >= 128;
                if (!headerOk)
                {
                    error = "HostApiV1 header invalid (version=" + version + ", prefix_size=" + prefixSize + ")";
                    return false;
                }
                IntPtr logFunction = Marshal.ReadIntPtr(hostApi, 8);
                if (logFunction == IntPtr.Zero)
                {
                    error = "HostApiV1 log function pointer is null";
                    return false;
                }
                IntPtr logContext = Marshal.ReadIntPtr(hostApi, 16);
                byte[] titleHash = new byte[32];
                IntPtr titleHashPointer = new IntPtr(unchecked(hostApi.ToInt64() + 48));
                Marshal.Copy(titleHashPointer, titleHash, 0, titleHash.Length);
                bool titleHashIsZero = true;
                for (int i = 0; i < titleHash.Length; i++)
                {
                    if (titleHash[i] != 0)
                    {
                        titleHashIsZero = false;
                        break;
                    }
                }
                if (titleHashIsZero)
                {
                    error = "HostApiV1 title hash is zero";
                    return false;
                }
                Delegate rooted = Marshal.GetDelegateForFunctionPointer(
                    logFunction, typeof(NativeLogDelegate));
                HostNativeCallbacks nativeCallbacks = null;
                if (prefixSize >= HostNativeCallbacks.RequiredPrefixSize)
                {
                    HostNativeCallbacks.TryCapture(hostApi, prefixSize, out nativeCallbacks);
                }
                // Independent optional capture, gated on the larger V3
                // prefix. A 128-byte V1 or 168-byte V2 host never has
                // console-tail bytes read, and a failed capture leaves
                // the service Unsupported rather than failing Init.
                HostConsoleCallbacks consoleCallbacks = null;
                if (prefixSize >= HostConsoleCallbacks.RequiredPrefixSize)
                {
                    HostConsoleCallbacks.TryCapture(hostApi, prefixSize, out consoleCallbacks);
                }
                HostWorldCallbacks worldCallbacks = null;
                if (prefixSize >= HostWorldCallbacks.RequiredPrefixSize)
                {
                    HostWorldCallbacks.TryCapture(hostApi, prefixSize, out worldCallbacks);
                }
                // Independent optional capture, gated on the larger V5
                // prefix. A 264-byte V4 host never has facade-tail bytes
                // read, and a failed capture leaves the resident facade
                // services uninstalled rather than failing Init.
                HostFacadeCallbacks facadeCallbacks = null;
                if (prefixSize >= HostFacadeCallbacks.RequiredPrefixSize)
                {
                    HostFacadeCallbacks.TryCapture(hostApi, prefixSize, out facadeCallbacks);
                }
                HostSpawnCallbacks spawnCallbacks;
                HostSpawnCallbacks.TryCapture(hostApi, prefixSize, out spawnCallbacks);
                HostLogFunction = logFunction;
                HostLogContext = logContext;
                HostTitleHash = titleHash;
                RootedNativeLog = rooted;
                NativeCallbacks = nativeCallbacks;
                ConsoleCallbacks = consoleCallbacks;
                WorldCallbacks = worldCallbacks;
                FacadeCallbacks = facadeCallbacks;
                SpawnCallbacks = spawnCallbacks;
                return true;
            }
            catch (Exception ex)
            {
                error = ex.GetType().FullName + ": " + ex.Message;
                return false;
            }
        }

        // ----------------------------------------------------------------
        // Load
        // ----------------------------------------------------------------

        internal static int LoadBoundary(IntPtr requestUtf8, uint length, out ulong token)
        {
            token = 0;
            try
            {
                if (requestUtf8 == IntPtr.Zero || length == 0 || length > MaxRequestBytes)
                {
                    return Status.Rejected;
                }
                byte[] bytes = new byte[(int)length];
                Marshal.Copy(requestUtf8, bytes, 0, bytes.Length);
                string text;
                try
                {
                    text = new UTF8Encoding(false, true).GetString(bytes);
                }
                catch (Exception)
                {
                    return Status.Rejected;
                }
                ParsedRequest request;
                string parseError;
                if (!RequestParser.TryParse(text, out request, out parseError))
                {
                    return Status.Rejected;
                }
                if (ContractInfo.Version != ExpectedContractVersion)
                {
                    return Status.Rejected;
                }
                if (!RequestParser.MatchesTitleIdentity(request, HostTitleHash))
                {
                    return Status.Rejected;
                }

                // Serialized: hashing, domain creation and plugin
                // initialization are short, and a single load lane
                // keeps token/domain naming collision-free.
                lock (LoadGate)
                {
                    HostNativeCallbacks nativeCallbacks = NativeCallbacks;
                    HostConsoleCallbacks consoleCallbacks = ConsoleCallbacks;
                    if (nativeCallbacks != null && _nativeGenerationIssued)
                    {
                        return Status.Rejected;
                    }
                    if (!File.Exists(request.PluginPath))
                    {
                        return Status.Rejected;
                    }
                    if (!FileHash.Matches(request.PluginPath, request.PluginSha256Hex))
                    {
                        return Status.Rejected;
                    }
                    string contractPath = typeof(ContractInfo).Assembly.Location;
                    if (string.IsNullOrEmpty(contractPath) || !File.Exists(contractPath))
                    {
                        Console.Error.WriteLine("bootstrap: contract path missing or unreadable: '" + (contractPath ?? "(null)") + "'");
                        return Status.Fault;
                    }
                    if (!FileHash.Matches(contractPath, request.ContractSha256Hex))
                    {
                        return Status.Rejected;
                    }
                    string contractIdentity = typeof(ContractInfo).Assembly.FullName;

                    string bootstrapDirectory = DirectoryOf(typeof(Entry).Assembly.Location);
                    if (string.IsNullOrEmpty(bootstrapDirectory))
                    {
                        bootstrapDirectory = AppDomain.CurrentDomain.BaseDirectory;
                    }
                    string pluginDirectory = DirectoryOf(request.PluginPath);
                    string contractDirectory = DirectoryOf(contractPath);
                    string privateBinPath = JoinPathList(bootstrapDirectory, pluginDirectory, contractDirectory);

                    ulong candidateToken = NextToken();
                    AppDomainSetup setup = new AppDomainSetup();
                    setup.ApplicationBase = bootstrapDirectory;
                    // PrivateBinPath entries are relative subdirectories of
                    // ApplicationBase, never absolute filesystem paths.
                    if (!string.IsNullOrEmpty(privateBinPath))
                    {
                        setup.PrivateBinPath = privateBinPath;
                    }
                    setup.ShadowCopyFiles = "false";

                    AppDomain domain = null;
                    IChildLoaderV1 loader = null;
                    WorldServiceProxy worldService = null;
                    ConsoleServiceProxy consoleService = null;
                    SyncNativeCallProxy nativeProxy = null;
                    ResidentFacadeCallbackProxy facadeCallbackProxy = null;
                    try
                    {
                        domain = AppDomain.CreateDomain(
                            "SentinelManaged-" + candidateToken.ToString("X16"),
                            AppDomain.CurrentDomain.Evidence,
                            setup);
                        object created = domain.CreateInstanceFromAndUnwrap(
                            typeof(ChildLoader).Assembly.Location,
                            typeof(ChildLoader).FullName);
                        loader = created as IChildLoaderV1;
                        if (loader == null)
                        {
                            Console.Error.WriteLine("bootstrap: loader proxy cast failed; created type=" + created.GetType().AssemblyQualifiedName);
                        }
                        if (loader == null)
                        {
                            bool discarded = TryDiscardFailedLoad(candidateToken, request,
                                domain, null, null, null, null, out token);
                            domain = null;
                            return discarded ? Status.Fault : Status.RetainedClosed;
                        }
                        IAsyncSpawnBackend worldBackend;
                        if (nativeCallbacks == null)
                        {
                            worldBackend = new UnsupportedAsyncSpawnBackend();
                        }
                        else
                        {
                            // Latch before exposing callbacks to child initialization,
                            // including loads that fail without publishing a session.
                            _nativeGenerationIssued = true;
                            worldBackend = new ManagedNativeAsyncSpawnBackend(candidateToken, nativeCallbacks);
                        }
                        bool viseMode = Environment.GetEnvironmentVariable("SENTINEL_WORLD_ENTITY_NATIVES") == "1";
                        HostWorldServiceAdapter hostWorld = WorldCallbacks == null && !viseMode ? null
                            : new HostWorldServiceAdapter(candidateToken, WorldCallbacks, viseMode);
                        ILiveAsyncSpawnBackend liveSpawn = viseMode && FacadeCallbacks != null
                            ? new LiveAsyncSpawnBackend(candidateToken, FacadeCallbacks) : null;
                        HostSpawnWorldService liveWorld = SpawnCallbacks == null ? null
                            : new HostSpawnWorldService(SpawnCallbacks);
                        worldService = new WorldServiceProxy(candidateToken, worldBackend, hostWorld, liveWorld, liveSpawn);
                        string configureError;
                        int configureStatus = loader.ConfigureWorld(worldService, out configureError);
                        if (configureStatus != Status.Ok)
                        {
                            bool discarded = TryDiscardFailedLoad(candidateToken, request,
                                domain, loader, worldService, null, null, out token);
                            domain = null;
                            loader = null;
                            return discarded ? Status.Fault : Status.RetainedClosed;
                        }
                        if (nativeCallbacks != null)
                        {
                            nativeProxy = new SyncNativeCallProxy(candidateToken, nativeCallbacks);
                        }
                        string nativeConfigureError;
                        int nativeConfigureStatus = loader.ConfigureNativeCall(
                            nativeProxy, out nativeConfigureError);
                        if (nativeConfigureStatus != Status.Ok)
                        {
                            bool discarded = TryDiscardFailedLoad(candidateToken, request,
                                domain, loader, worldService, nativeProxy, facadeCallbackProxy, out token);
                            domain = null;
                            loader = null;
                            return discarded ? Status.Fault : Status.RetainedClosed;
                        }
                        // The console service is process-global (like the
                        // log sink), so unlike the native world backend it
                        // needs no issued-generation latch and no close
                        // phase: every generation may bind the same rooted
                        // callbacks. Without a captured tail the child is
                        // bound a null service and reports Unsupported.
                        if (consoleCallbacks != null)
                        {
                            consoleService = new ConsoleServiceProxy(consoleCallbacks);
                            string consoleError;
                            int consoleStatus = loader.ConfigureConsole(consoleService, out consoleError);
                            if (consoleStatus != Status.Ok)
                            {
                                bool discarded = TryDiscardFailedLoad(candidateToken, request,
                                    domain, loader, worldService, nativeProxy, facadeCallbackProxy, out token);
                                domain = null;
                                loader = null;
                                return discarded ? Status.Fault : Status.RetainedClosed;
                            }
                        }
                        // Resident facade services: installed only when
                        // SENTINEL_FACADE_SERVICES is exactly "1". The
                        // per-generation transport wraps the captured V5
                        // callbacks with this generation's candidate token
                        // as its owner identity (words[15] on ops 10/20/21;
                        // the runtime keys records by (owner, id)). The
                        // owner is opened explicitly (op 23) before the
                        // services are exposed, and closed/purged (op 22)
                        // by the unload worker after child cleanup. With
                        // the flag set but no captured V5 tail the child is
                        // bound a null transport and installs only the
                        // transport-free pending/desired-state services.
                        // With the flag unset this block never runs and
                        // the child keeps the plain frame source.
                        if (ResidentFacadeServices.ServicesEnabled)
                        {
                            if (FacadeCallbacks != null)
                            {
                                facadeCallbackProxy = new ResidentFacadeCallbackProxy(
                                    FacadeCallbacks, candidateToken);
                                // Best-effort explicit open: a refused open
                                // must not fail the load by itself because
                                // every service operation reports its own
                                // exact status afterwards.
                                facadeCallbackProxy.OpenOwner();
                            }
                            string facadeError;
                            int facadeStatus = loader.ConfigureFacade(
                                facadeCallbackProxy, candidateToken, out facadeError);
                            if (facadeStatus != Status.Ok)
                            {
                                bool discarded = TryDiscardFailedLoad(candidateToken, request,
                                    domain, loader, worldService, nativeProxy, facadeCallbackProxy, out token);
                                domain = null;
                                loader = null;
                                return discarded ? Status.Fault : Status.RetainedClosed;
                            }
                        }
                        string initError;
                        int initStatus = loader.Initialize(
                            request.PluginPath,
                            request.EntryType,
                            contractPath,
                            contractIdentity,
                            request.Mode,
                            HostLogFunction,
                            HostLogContext,
                            out initError);
                        if (initStatus != Status.Ok)
                        {
                            Console.Error.WriteLine("bootstrap: loader.Initialize status=" + initStatus + " error=" + (initError ?? "(null)"));
                            bool discarded = TryDiscardFailedLoad(candidateToken, request,
                                domain, loader, worldService, nativeProxy, facadeCallbackProxy, out token);
                            domain = null;
                            loader = null;
                            if (!discarded)
                            {
                                return Status.RetainedClosed;
                            }
                            return initStatus == Status.Rejected ? Status.Rejected : Status.Fault;
                        }

                        GenerationSession session;
                        ulong assignedToken;
                        lock (RegistryGate)
                        {
                            assignedToken = candidateToken;
                            if (Sessions.ContainsKey(assignedToken))
                            {
                                throw new InvalidOperationException("generation identity already issued");
                            }
                            session = new GenerationSession(assignedToken, domain, loader, request);
                            session.WorldService = worldService;
                            session.NativeCallProxy = nativeProxy;
                            session.FacadeCallbackProxy = facadeCallbackProxy;
                            session.WeakLoader = WeakTracker.Track(loader);
                            session.WeakDomain = WeakTracker.Track(domain);
                            Sessions.Add(assignedToken, session);
                        }
                        token = assignedToken;
                        return Status.Ok;
                    }
                    catch (Exception ex)
                    {
                        Console.Error.WriteLine("bootstrap: load exception: " + ex);
                        if (domain != null)
                        {
                            bool discarded = TryDiscardFailedLoad(candidateToken, request,
                                domain, loader, worldService, nativeProxy, facadeCallbackProxy, out token);
                            if (!discarded)
                            {
                                return Status.RetainedClosed;
                            }
                        }
                        return Status.Fault;
                    }
                }
            }
            catch (Exception)
            {
                token = 0;
                return Status.Fault;
            }
        }

        // ----------------------------------------------------------------
        // Advance
        // ----------------------------------------------------------------

        internal static int AdvanceBoundary(ulong token, IntPtr tickPtr, IntPtr resultPtr)
        {
            try
            {
                if (resultPtr == IntPtr.Zero)
                {
                    return Status.Rejected;
                }
                GenerationSession session = FindSession(token);
                if (session == null)
                {
                    TryWriteStepResult(resultPtr, Status.StaleToken, 0);
                    return Status.StaleToken;
                }
                if (tickPtr == IntPtr.Zero)
                {
                    TryWriteStepResult(resultPtr, Status.Rejected, session.GetTickAttempts());
                    return Status.Rejected;
                }

                // Admission check and active increment are atomic under
                // the session gate: once unload closes admission, no
                // new tick can slip onto the generation.
                bool admitted = false;
                bool alreadyUnloaded = false;
                lock (session.Gate)
                {
                    if (session.State == GenerationSession.StateUnloaded)
                    {
                        alreadyUnloaded = true;
                    }
                    else if (session.AdmissionClosed == 0 && session.State == GenerationSession.StateActive)
                    {
                        session.ActiveCount++;
                        admitted = true;
                    }
                }
                if (alreadyUnloaded)
                {
                    TryWriteStepResult(resultPtr, Status.StaleToken, session.GetTickAttempts());
                    return Status.StaleToken;
                }
                if (!admitted)
                {
                    TryWriteStepResult(resultPtr, Status.Rejected, session.GetTickAttempts());
                    return Status.Rejected;
                }

                try
                {
                    object boxed = Marshal.PtrToStructure(tickPtr, typeof(NativeTickV1));
                    if (boxed == null)
                    {
                        TryWriteStepResult(resultPtr, Status.Rejected, session.GetTickAttempts());
                        return Status.Rejected;
                    }
                    NativeTickV1 nativeTick = (NativeTickV1)boxed;
                    TickV1 contractTick = new TickV1(nativeTick.Index, nativeTick.DeltaSeconds, nativeTick.Flags);
                    WorldServiceProxy worldService = session.WorldService;
                    if (worldService != null)
                    {
                        worldService.Advance();
                    }

                    IChildLoaderV1 loader = session.Loader;
                    if (loader == null)
                    {
                        TryWriteStepResult(resultPtr, Status.Fault, session.GetTickAttempts());
                        return Status.Fault;
                    }
                    StepResultV1 step;
                    ulong attemptsSnapshot;
                    string tickError;
                    try
                    {
                        step = loader.Tick(contractTick, out attemptsSnapshot, out tickError);
                    }
                    catch (Exception)
                    {
                        // Remoting/domain failure: the plugin may or may
                        // not have run; report a fault with the last
                        // known attempt count.
                        TryWriteStepResult(resultPtr, Status.Fault, session.GetTickAttempts());
                        return Status.Fault;
                    }
                    // StepResultV1 is a value type. A default or malformed
                    // result is identified by its required ABI size instead
                    // of a null check.
                    if (step.Size != 16)
                    {
                        session.SetTickAttempts(attemptsSnapshot);
                        TryWriteStepResult(resultPtr, Status.Fault, attemptsSnapshot);
                        return Status.Fault;
                    }
                    session.SetTickAttempts(attemptsSnapshot);
                    // Only the four contract step outcomes are valid at
                    // this boundary. Completed remains a normal step
                    // result (7) while the boundary call itself returns
                    // Ok; an unknown plugin value is normalized to Fault
                    // rather than exposed as an unrecognized ABI status.
                    int stepStatus = step.Status;
                    if (stepStatus != Status.Ok &&
                        stepStatus != Status.Fault &&
                        stepStatus != Status.Rejected &&
                        stepStatus != Status.Completed)
                    {
                        TryWriteStepResult(resultPtr, Status.Fault, step.TickCount);
                        return Status.Fault;
                    }
                    TryWriteStepResult(resultPtr, stepStatus, step.TickCount);
                    if (stepStatus == Status.Fault)
                    {
                        return Status.Fault;
                    }
                    if (stepStatus == Status.Rejected)
                    {
                        return Status.Rejected;
                    }
                    return Status.Ok;
                }
                finally
                {
                    lock (session.Gate)
                    {
                        session.ActiveCount--;
                        Monitor.PulseAll(session.Gate);
                    }
                }
            }
            catch (Exception)
            {
                try
                {
                    TryWriteStepResult(resultPtr, Status.Fault, 0);
                }
                catch (Exception)
                {
                }
                return Status.Fault;
            }
        }

        // ----------------------------------------------------------------
        // Unload
        // ----------------------------------------------------------------

        internal static int UnloadBoundary(ulong token, uint timeoutMs)
        {
            try
            {
                GenerationSession session = FindSession(token);
                if (session == null)
                {
                    return Status.StaleToken;
                }
                int effectiveTimeout = EffectiveTimeout(timeoutMs);
                UnloadAttempt attempt;
                lock (session.Gate)
                {
                    if (session.State == GenerationSession.StateUnloaded)
                    {
                        return session.CleanupFaultFlag != 0 ? Status.CleanupFault : Status.Unloaded;
                    }
                    session.State = GenerationSession.StateClosing;
                    session.AdmissionClosed = 1;
                    if (session.WorldService != null)
                    {
                        session.WorldService.BeginClose();
                    }
                    if (session.NativeCallProxy != null)
                    {
                        // Close generation admission on the scalar proxy
                        // alongside world BeginClose, before any unload
                        // worker can drain or unload the child domain.
                        session.NativeCallProxy.Close();
                    }
                    if (session.FacadeCallbackProxy != null)
                    {
                        // Close resident facade admission at the unload
                        // request itself, alongside world/native: no
                        // stale facade callback may start between this
                        // boundary and the unload worker beginning child
                        // cleanup, even if that cleanup is blocked. The
                        // child cleanup thread's checkpoint deletes use
                        // the transport's trusted InvokeCleanup bypass
                        // (op21 only), and the worker sends the op22
                        // owner purge after child cleanup, before domain
                        // unload.
                        session.FacadeCallbackProxy.Close();
                    }
                    if (session.CurrentAttempt == null)
                    {
                        attempt = new UnloadAttempt();
                        UnloadAttempt started = attempt;
                        try
                        {
                            int budget = effectiveTimeout;
                            ThreadStart start = delegate { RunUnload(session, started, budget); };
                            Thread worker = new Thread(start);
                            worker.IsBackground = true;
                            worker.Name = "SentinelManagedUnload";
                            started.Worker = worker;
                            // Publish only after construction/configuration
                            // succeeded, immediately before Start while Gate
                            // still excludes any joining caller.
                            session.CurrentAttempt = started;
                            worker.Start();
                        }
                        catch (Exception)
                        {
                            Thread worker = started.Worker;
                            bool workerAlive = worker != null && worker.IsAlive;
                            if (!workerAlive && !started.Done.IsSet)
                            {
                                // Construction or Start failed without a
                                // live owner. Signal any waiter and remove
                                // this attempt so a later call can retry.
                                started.Result = Status.Fault;
                                started.Done.Set();
                                if (object.ReferenceEquals(session.CurrentAttempt, started))
                                {
                                    session.CurrentAttempt = null;
                                }
                                session.State = GenerationSession.StateRetained;
                                return Status.Fault;
                            }
                            // If Start's outcome is ambiguous but the
                            // worker is live, preserve the same attempt;
                            // never launch overlapping cleanup.
                            session.CurrentAttempt = started;
                        }
                    }
                    attempt = session.CurrentAttempt;
                }
                bool done = attempt.Done.Wait(effectiveTimeout);
                if (!done)
                {
                    // The worker (if any) keeps running in the
                    // background; a retry joins the same attempt or,
                    // once it has finished retained, starts a fresh one.
                    return Status.RetainedClosed;
                }
                return attempt.Result;
            }
            catch (Exception)
            {
                return Status.Fault;
            }
        }

        // Runs on a dedicated background thread so a bounded caller
        // timeout can never trap the native call. Phases compose
        // across retries through the session flags:
        //   A cleanup in child (drain + exactly-once OnUnload)
        //   B AppDomain.Unload (skipped once done) - successful
        //     return from Unload is the primary proof of teardown
        //   C weak-reference observation of the AppDomain wrapper and
        //     loader proxy (corroboration only, bounded to eight GC
        //     cycles inside the remaining unload budget)
        private static void RunUnload(GenerationSession session, UnloadAttempt attempt, int budgetMs)
        {
            int result = Status.Fault;
            try
            {
                Stopwatch watch = Stopwatch.StartNew();
                if (!WaitForHostActiveZero(session, watch, budgetMs))
                {
                    FinishAttempt(session, attempt, Status.RetainedClosed);
                    return;
                }

                if (session.CleanupCompleted == 0)
                {
                    int remaining = RemainingMs(budgetMs, watch);
                    IChildLoaderV1 loader = session.Loader;
                    int cleanupStatus;
                    ulong cleanupSnapshot = 0;
                    if (loader == null)
                    {
                        cleanupStatus = Status.Fault;
                    }
                    else
                    {
                        try
                        {
                            string cleanupError;
                            cleanupStatus = loader.TryCleanup(remaining, out cleanupSnapshot, out cleanupError);
                        }
                        catch (Exception)
                        {
                            cleanupStatus = Status.Fault;
                        }
                        finally
                        {
                            loader = null;
                        }
                    }
                    if (cleanupStatus == Status.RetainedClosed)
                    {
                        FinishAttempt(session, attempt, Status.RetainedClosed);
                        return;
                    }
                    session.SetCleanupAttempts(cleanupSnapshot);
                    if (cleanupStatus != Status.Ok && cleanupStatus != Status.CleanupFault)
                    {
                        FinishAttempt(session, attempt, Status.Fault);
                        return;
                    }
                    lock (session.Gate)
                    {
                        if (cleanupStatus == Status.CleanupFault)
                        {
                            session.CleanupFaultFlag = 1;
                        }
                        session.CleanupCompleted = 1;
                    }
                }

                // Resident facade owner close: child cleanup is complete
                // (its checkpoint op21 deletes ran over the trusted
                // cleanup bypass; generation admission on the transport
                // itself already closed at the unload boundary). Purge
                // the owner Rust-side (op22: queued draws + any remaining
                // checkpoint records) and drain admitted callbacks before
                // domain unload. A drain timeout retains retryably;
                // CleanupCompleted stays set, so a retry re-sends the
                // idempotent purge.
                ResidentFacadeCallbackProxy facadeProxyToDrain = session.FacadeCallbackProxy;
                if (facadeProxyToDrain != null)
                {
                    facadeProxyToDrain.Close();
                    facadeProxyToDrain.CleanupOwnerAfterClose();
                    if (!facadeProxyToDrain.WaitIdle(RemainingMs(budgetMs, watch)))
                    {
                        FinishAttempt(session, attempt, Status.RetainedClosed);
                        return;
                    }
                }
                facadeProxyToDrain = null;

                WorldServiceProxy worldService = session.WorldService;
                if (worldService != null)
                {
                    NativeCallStatus worldStatus = worldService.TryClose();
                    if (worldStatus != NativeCallStatus.Ok)
                    {
                        FinishAttempt(session, attempt, worldStatus == NativeCallStatus.NotReady
                            || worldStatus == NativeCallStatus.TimedOut
                            || worldStatus == NativeCallStatus.WouldDeadlock
                            ? Status.RetainedClosed : Status.Fault);
                        return;
                    }
                }
                worldService = null;

                SyncNativeCallProxy nativeProxyToDrain = session.NativeCallProxy;
                if (nativeProxyToDrain != null
                    && !nativeProxyToDrain.WaitIdle(RemainingMs(budgetMs, watch)))
                {
                    // A scalar callback admitted before Close is still
                    // in flight: retain (retryable) rather than unload
                    // the child domain under it.
                    FinishAttempt(session, attempt, Status.RetainedClosed);
                    return;
                }
                if (session.DomainUnloaded == 0)
                {
                    AppDomain domainToUnload = session.Domain;
                    if (domainToUnload == null)
                    {
                        FinishAttempt(session, attempt, Status.Fault);
                        return;
                    }
                    try
                    {
                        AppDomain.Unload(domainToUnload);
                    }
                    catch (Exception)
                    {
                        domainToUnload = null;
                        FinishAttempt(session, attempt, Status.RetainedClosed);
                        return;
                    }
                    session.DomainUnloaded = 1;
                    domainToUnload = null;
                }

                // Drop every strong reference the tombstone holds to
                // generation objects, in a separate non-inlined frame
                // so no caller local can extend their lifetimes into
                // the weak observation below.
                ClearGenerationStrongReferences(session);

                int observationMs = RemainingMs(budgetMs, watch);
                bool dead = WeakTracker.WaitForDead(session.WeakLoader, session.WeakDomain, observationMs);
                lock (session.Gate)
                {
                    session.WeakObservedDead = dead ? 1 : 0;
                    if (dead)
                    {
                        session.State = GenerationSession.StateUnloaded;
                    }
                }
                if (!dead)
                {
                    // AppDomain.Unload succeeded, but a weak target is
                    // still reachable (or the bounded observation window
                    // expired). Keep the token closed and retryable; do
                    // not convert primary unload success into a false
                    // Unloaded report.
                    FinishAttempt(session, attempt, Status.RetainedClosed);
                    return;
                }
                result = session.CleanupFaultFlag != 0 ? Status.CleanupFault : Status.Unloaded;
                FinishAttempt(session, attempt, result);
                return;
            }
            catch (Exception)
            {
                try
                {
                    FinishAttempt(session, attempt, Status.Fault);
                }
                catch (Exception)
                {
                }
            }
        }

        // Separate non-inlined helper: clears the registry tombstone's
        // strong references to the child loader proxy and the
        // AppDomain wrapper after domain unload has succeeded, so the
        // weak observation that follows measures collection rather
        // than these fields. On an unload failure path this is not
        // called, because a retry still needs the domain reference.
        [MethodImpl(MethodImplOptions.NoInlining)]
        private static void ClearGenerationStrongReferences(GenerationSession session)
        {
            session.Loader = null;
            session.Domain = null;
            session.WorldService = null;
            session.NativeCallProxy = null;
            session.FacadeCallbackProxy = null;
        }

        private static void FinishAttempt(GenerationSession session, UnloadAttempt attempt, int result)
        {
            attempt.Result = result;
            lock (session.Gate)
            {
                if (result == Status.RetainedClosed || result == Status.Fault)
                {
                    if (session.State != GenerationSession.StateUnloaded)
                    {
                        session.State = GenerationSession.StateRetained;
                    }
                }
                if (object.ReferenceEquals(session.CurrentAttempt, attempt))
                {
                    session.CurrentAttempt = null;
                }
            }
            attempt.Done.Set();
        }

        // ----------------------------------------------------------------
        // Inspect: 0 active, 1 weak alive, 2 release blocked fixture,
        // 3 fixture tick count, 4 cleanup attempt count,
        // 5 trusted host acknowledgement of native owner cleanup. The host
        // must first run close_owner/advance until cleanup_complete is true
        // for the captured native context. This does not drive native time.
        // ----------------------------------------------------------------

        internal static int InspectBoundary(ulong token, uint operation)
        {
            try
            {
                GenerationSession session = FindSession(token);
                if (session == null)
                {
                    return Status.StaleToken;
                }
                switch ((int)operation)
                {
                    case 0:
                        lock (session.Gate)
                        {
                            return session.ActiveCount;
                        }
                    case 1:
                        {
                            // Passive by contract: report current
                            // liveness of the AppDomain wrapper and
                            // loader proxy weak targets without forcing
                            // collection. The unload path already ran
                            // its bounded observation.
                            bool alive = WeakTracker.IsAliveNow(session.WeakDomain) ||
                                         WeakTracker.IsAliveNow(session.WeakLoader);
                            return alive ? 1 : 0;
                        }
                    case 2:
                        {
                            IChildLoaderV1 loader = session.Loader;
                            if (loader == null)
                            {
                                return Status.Fault;
                            }
                            try
                            {
                                string releaseError;
                                return loader.ReleaseBlockedFixture(out releaseError);
                            }
                            catch (Exception)
                            {
                                return Status.Fault;
                            }
                        }
                    case 3:
                        return ClampToInt(session.GetTickAttempts());
                    case 4:
                        return ClampToInt(session.GetCleanupAttempts());
                    case InspectNativeOwnerClosed:
                        WorldServiceProxy ownerService = null;
                        int preflightStatus = (int)NativeCallStatus.NotReady;
                        int ownerClosedStatus;
                        bool acknowledged = SessionCallbackLease.TryRun<int>(
                            delegate
                            {
                                lock (session.Gate)
                                {
                                    if (session.DomainUnloaded != 0)
                                    {
                                        preflightStatus = Status.Ok;
                                        return false;
                                    }
                                    if (session.AdmissionClosed == 0 || session.ActiveCount != 0
                                        || session.CurrentAttempt != null
                                        || session.CleanupCompleted == 0
                                        || (session.State != GenerationSession.StateClosing
                                            && session.State != GenerationSession.StateRetained))
                                    {
                                        return false;
                                    }
                                    ownerService = session.WorldService;
                                    if (ownerService == null)
                                    {
                                        preflightStatus = (int)NativeCallStatus.BadState;
                                        return false;
                                    }
                                    // The lease holds the service snapshot alive and
                                    // makes unload wait, without holding Gate over
                                    // native confirmation or its deferred-stop drain.
                                    session.ActiveCount++;
                                    return true;
                                }
                            },
                        delegate { return (int)ownerService.ConfirmHostOwnerClosed(); },
                        delegate
                        {
                            lock (session.Gate)
                            {
                                session.ActiveCount--;
                                Monitor.PulseAll(session.Gate);
                            }
                        }, out ownerClosedStatus);
                        return acknowledged ? ownerClosedStatus : preflightStatus;
                    default:
                        return Status.Rejected;
                }
            }
            catch (Exception)
            {
                return Status.Fault;
            }
        }

        // ----------------------------------------------------------------
        // Helpers
        // ----------------------------------------------------------------

        private static GenerationSession FindSession(ulong token)
        {
            if (token == 0)
            {
                return null;
            }
            lock (RegistryGate)
            {
                GenerationSession session;
                if (Sessions.TryGetValue(token, out session))
                {
                    return session;
                }
                return null;
            }
        }

        private static ulong NextToken()
        {
            long next = Interlocked.Increment(ref _lastToken);
            ulong token = unchecked((ulong)next);
            if (token == 0)
            {
                return NextToken();
            }
            return token;
        }

        private static int EffectiveTimeout(uint timeoutMs)
        {
            if (timeoutMs == 0)
            {
                return DefaultTimeoutMs;
            }
            if (timeoutMs > MaxTimeoutMs)
            {
                return MaxTimeoutMs;
            }
            return (int)timeoutMs;
        }

        private static int RemainingMs(int budgetMs, Stopwatch watch)
        {
            long remaining = (long)budgetMs - watch.ElapsedMilliseconds;
            if (remaining < 0)
            {
                return 0;
            }
            if (remaining > int.MaxValue)
            {
                return int.MaxValue;
            }
            return (int)remaining;
        }

        // UnloadBoundary first changes State to Closing under this same
        // gate, preventing new Advance admissions. The worker then closes
        // the explicit admission flag and drains every host-side active
        // call before entering child cleanup or AppDomain.Unload.
        private static bool WaitForHostActiveZero(GenerationSession session, Stopwatch watch, int timeoutMs)
        {
            lock (session.Gate)
            {
                session.AdmissionClosed = 1;
                while (session.ActiveCount > 0)
                {
                    long remaining = (long)timeoutMs - watch.ElapsedMilliseconds;
                    if (remaining <= 0)
                    {
                        return false;
                    }
                    Monitor.Wait(session.Gate, remaining > 1000 ? 1000 : (int)remaining);
                }
                return true;
            }
        }

        private static int ClampToInt(ulong value)
        {
            if (value > (ulong)int.MaxValue)
            {
                return int.MaxValue;
            }
            return (int)value;
        }

        private static void TryWriteStepResult(IntPtr resultPtr, int status, ulong tickCount)
        {
            try
            {
                if (resultPtr == IntPtr.Zero)
                {
                    return;
                }
                NativeStepResultV1 result = new NativeStepResultV1();
                result.Size = (uint)Marshal.SizeOf(typeof(NativeStepResultV1));
                result.Status = status;
                result.TickCount = tickCount;
                Marshal.StructureToPtr(result, resultPtr, false);
            }
            catch (Exception)
            {
                // Writing the result must never fault the boundary.
            }
        }

        private static bool TryDiscardFailedLoad(ulong candidateToken, ParsedRequest request,
            AppDomain domain, IChildLoaderV1 loader, WorldServiceProxy worldService,
            SyncNativeCallProxy nativeProxy, ResidentFacadeCallbackProxy facadeProxy, out ulong cleanupToken)
        {
            cleanupToken = 0;
            if (nativeProxy != null)
            {
                // A failed generation must never start a new scalar
                // callback through a retained child-side reference.
                nativeProxy.Close();
                if (!nativeProxy.IsIdle)
                {
                    // A scalar callback admitted before Close is still
                    // in flight; retain (retryable) instead of unloading
                    // under it. The normal unload path drains via
                    // WaitIdle before domain unload.
                    cleanupToken = RetainFailedLoad(candidateToken, request, domain, loader, worldService, nativeProxy, facadeProxy);
                    return false;
                }
            }
            if (facadeProxy != null)
            {
                // Mirror the scalar proxy above: no new facade callback
                // may start through a retained child-side reference, and
                // an admitted callback still in flight retains the load
                // instead of unloading under it. On a retained retry the
                // child cleanup deletes still run, over the transport's
                // trusted InvokeCleanup bypass (op21 only); the op22
                // owner purge below is the backstop for queued draws and
                // any record a delete refused.
                facadeProxy.Close();
                if (!facadeProxy.IsIdle)
                {
                    cleanupToken = RetainFailedLoad(candidateToken, request, domain, loader, worldService, nativeProxy, facadeProxy);
                    return false;
                }
            }
            if (worldService != null && worldService.TryClose() != NativeCallStatus.Ok)
            {
                cleanupToken = RetainFailedLoad(candidateToken, request, domain, loader, worldService, nativeProxy, facadeProxy);
                return false;
            }
            if (facadeProxy != null)
            {
                facadeProxy.CleanupOwnerAfterClose();
            }
            if (domain == null)
            {
                return true;
            }
            try
            {
                AppDomain.Unload(domain);
                return true;
            }
            catch (Exception)
            {
                cleanupToken = RetainFailedLoad(candidateToken, request, domain, loader, worldService, nativeProxy, facadeProxy);
                return false;
            }
        }

        private static ulong RetainFailedLoad(ulong candidateToken, ParsedRequest request,
            AppDomain domain, IChildLoaderV1 loader, WorldServiceProxy worldService,
            SyncNativeCallProxy nativeProxy, ResidentFacadeCallbackProxy facadeProxy)
        {
            GenerationSession session = new GenerationSession(candidateToken, domain, loader, request);
            session.WorldService = worldService;
            session.NativeCallProxy = nativeProxy;
            session.FacadeCallbackProxy = facadeProxy;
            session.WeakLoader = WeakTracker.Track(loader);
            session.WeakDomain = WeakTracker.Track(domain);
            session.State = GenerationSession.StateRetained;
            session.AdmissionClosed = 1;
            // A missing loader has no child calls to drain. Otherwise keep
            // phase A pending even after Initialize failed: child world/log
            // calls must drain before host owner cleanup can be acknowledged.
            session.CleanupCompleted = loader == null ? 1 : 0;
            if (worldService != null)
            {
                worldService.BeginClose();
            }
            lock (RegistryGate)
            {
                Sessions.Add(candidateToken, session);
            }
            // RetainedClosed returns this cleanup-only token through Load's
            // existing out parameter. Advance is rejected; Unload and Inspect
            // use the same retry phases and owner acknowledgement as a loaded
            // generation, then release the strong references at teardown.
            return candidateToken;
        }

        private static string DirectoryOf(string path)
        {
            if (string.IsNullOrEmpty(path))
            {
                return null;
            }
            try
            {
                return Path.GetDirectoryName(Path.GetFullPath(path));
            }
            catch (Exception)
            {
                return null;
            }
        }

        private static string JoinPathList(string applicationBase, params string[] directories)
        {
            List<string> parts = new List<string>();
            string baseFull = Path.GetFullPath(applicationBase);
            string basePrefix = baseFull;
            if (!basePrefix.EndsWith(Path.DirectorySeparatorChar.ToString(), StringComparison.Ordinal) &&
                !basePrefix.EndsWith(Path.AltDirectorySeparatorChar.ToString(), StringComparison.Ordinal))
            {
                basePrefix += Path.DirectorySeparatorChar;
            }
            for (int i = 0; i < directories.Length; i++)
            {
                string directory = directories[i];
                if (string.IsNullOrEmpty(directory))
                {
                    continue;
                }
                string full = Path.GetFullPath(directory);
                if (string.Equals(full.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                                  baseFull.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                                  StringComparison.OrdinalIgnoreCase))
                {
                    // ApplicationBase is already part of the normal
                    // probing path, so it is not a PrivateBinPath entry.
                    continue;
                }
                if (!full.StartsWith(basePrefix, StringComparison.OrdinalIgnoreCase))
                {
                    // .NET Framework only accepts subdirectories of
                    // ApplicationBase here; explicit Assembly.LoadFrom
                    // handles the plugin's own absolute path.
                    continue;
                }
                string relative = full.Substring(basePrefix.Length);
                if (relative.Length == 0)
                {
                    continue;
                }
                bool exists = false;
                for (int j = 0; j < parts.Count; j++)
                {
                    if (string.Equals(parts[j], relative, StringComparison.OrdinalIgnoreCase))
                    {
                        exists = true;
                        break;
                    }
                }
                if (!exists)
                {
                    parts.Add(relative);
                }
            }
            return string.Join(Path.PathSeparator.ToString(), parts.ToArray());
        }
    }
}
