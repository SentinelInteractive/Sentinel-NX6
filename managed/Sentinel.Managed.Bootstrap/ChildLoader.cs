using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Child-domain loader. One instance lives in the plugin generation
    // AppDomain and is reached from the default domain through a
    // transparent MarshalByRefObject proxy.
    //
    // Responsibilities in the child domain:
    //   * load the plugin assembly and run every pre-execution check
    //     (contract dependency present, entry type exact and
    //     IManagedProgramV1-compatible, public parameterless ctor),
    //   * create the plugin instance and deliver OnLoad with the
    //     marshal-by-ref context proxies,
    //   * dispatch ticks under an active counter, containing every
    //     plugin exception into a Fault StepResultV1,
    //   * close admission, drain active ticks, and invoke OnUnload
    //     exactly once (cleanup attempts are counted here, once),
    //   * release the fixture's blocked tick via its public static
    //     Release() when Inspect operation 2 asks for it.
    //
    // Loader methods never intentionally throw across the remoting
    // boundary: they return ABI status codes and bounded error text.
    // Plugin exceptions are caught where the plugin runs.
    public sealed class ChildLoader : MarshalByRefObject, IChildLoaderV1
    {
        private readonly object _gate = new object();
        private readonly List<string> _recentLogs = new List<string>();

        private IManagedProgramV1 _plugin;
        private Type _entryType;
        private string _mode;
        private bool _initialized;

        private bool _admissionClosed;
        private int _activeTicks;
        private int _activeLogCalls;
        private int _activeFixtureReleases;
        private int _activeWorldCalls;
        private int _activeConsoleCalls;
        private bool _worldConfigured;
        private IWorldServiceV1 _worldService;
        private bool _consoleConfigured;
        private IConsoleServiceV1 _consoleService;
        private int _activeNativeCalls;
        private bool _nativeCallConfigured;
        private INativeCallServiceV1 _nativeCallService;
        private int _activeFacadeCalls;
        private bool _facadeConfigured;
        private IFacadeNativeCallbackV1 _facadeCallbacks;
        private ulong _facadeOwnerToken;
        private ResidentFacadeServices _residentFacadeServices;
        private ulong _tickAttempts;
        private double _accumulatedDeltaSeconds;
        private double _lastDeltaSeconds;

        private bool _cleanupStarted;
        private bool _cleanupCompleted;
        private int _cleanupThreadId;
        private int _cleanupResult;
        private ulong _cleanupAttempts;

        private ulong _logWrites;

        public override object InitializeLifetimeService()
        {
            // Infinite lease: the generation must not be disconnected
            // by remoting lease expiry. AppDomain unload is the only
            // teardown path.
            return null;
        }

        // ----------------------------------------------------------------
        // Counter snapshots used by the context proxies and exposed for
        // completeness; the default domain mirrors the authoritative
        // tick/cleanup counts from Tick/TryCleanup return values.
        // ----------------------------------------------------------------

        internal ulong GetTickAttempts()
        {
            lock (_gate)
            {
                return _tickAttempts;
            }
        }

        internal double GetLastDeltaSeconds()
        {
            lock (_gate)
            {
                return _lastDeltaSeconds;
            }
        }

        internal bool TryBeginLog(string message)
        {
            lock (_gate)
            {
                bool teardownLog = _cleanupStarted && !_cleanupCompleted &&
                                   Thread.CurrentThread.ManagedThreadId == _cleanupThreadId;
                if (_admissionClosed && !teardownLog)
                {
                    return false;
                }
                try
                {
                    string stored = message == null ? "<null>" : message;
                    if (stored.Length > 2048)
                    {
                        stored = stored.Substring(0, 2048);
                    }
                    _recentLogs.Add(stored);
                    if (_recentLogs.Count > 64)
                    {
                        _recentLogs.RemoveAt(0);
                    }
                    _logWrites++;
                }
                catch (Exception)
                {
                    // Local diagnostics are best-effort; they must not
                    // prevent a native write from acquiring its lease.
                }
                _activeLogCalls++;
                return true;
            }
        }

        internal void EndLog()
        {
            lock (_gate)
            {
                _activeLogCalls--;
                Monitor.PulseAll(_gate);
            }
        }

        // Mirrors TryBeginLog's teardown rule: the cleanup thread may
        // still use the console while OnUnload runs, so a plugin's
        // farewell output is not lost; every other caller is refused
        // once admission closes.
        internal bool TryBeginConsole()
        {
            lock (_gate)
            {
                bool teardownConsole = _cleanupStarted && !_cleanupCompleted &&
                                   Thread.CurrentThread.ManagedThreadId == _cleanupThreadId;
                if (_admissionClosed && !teardownConsole)
                {
                    return false;
                }
                _activeConsoleCalls++;
                return true;
            }
        }

        internal void EndConsole()
        {
            lock (_gate)
            {
                _activeConsoleCalls--;
                Monitor.PulseAll(_gate);
            }
        }

        internal bool TryBeginWorld()
        {
            lock (_gate)
            {
                if (_admissionClosed || _cleanupStarted || _cleanupCompleted)
                {
                    return false;
                }
                _activeWorldCalls++;
                return true;
            }
        }

        internal void EndWorld()
        {
            lock (_gate)
            {
                _activeWorldCalls--;
                Monitor.PulseAll(_gate);
            }
        }

        internal bool TryBeginNativeCall()
        {
            lock (_gate)
            {
                if (_admissionClosed || _cleanupStarted || _cleanupCompleted)
                {
                    return false;
                }
                _activeNativeCalls++;
                return true;
            }
        }

        internal void EndNativeCall()
        {
            lock (_gate)
            {
                _activeNativeCalls--;
                Monitor.PulseAll(_gate);
            }
        }

        // Resident facade gate, mirroring TryBeginWorld: once admission
        // closes (cleanup started) no new facade call is admitted, on
        // any thread, and TryCleanup drains the active count before
        // OnUnload/domain unload. The one exception is internal:
        // ResidentCheckpointService.DeleteAll on the cleanup thread
        // sends op21 deletes through the transport directly, after
        // this gate has closed, so cleanup cannot strand Rust-side
        // records (see TryCleanup).
        internal bool TryBeginFacade()
        {
            lock (_gate)
            {
                if (_admissionClosed || _cleanupStarted || _cleanupCompleted)
                {
                    return false;
                }
                _activeFacadeCalls++;
                return true;
            }
        }

        internal bool FacadeAdmissionClosed
        {
            get { lock (_gate) { return _admissionClosed || _cleanupStarted || _cleanupCompleted; } }
        }

        internal void EndFacade()
        {
            lock (_gate)
            {
                _activeFacadeCalls--;
                Monitor.PulseAll(_gate);
            }
        }

        public int ConfigureWorld(IWorldServiceV1 worldService, out string error)
        {
            error = null;
            try
            {
                lock (_gate)
                {
                    if (_worldConfigured || _initialized || _admissionClosed)
                    {
                        error = "world service already bound or loader closed";
                        return Status.Rejected;
                    }
                    _worldService = worldService;
                    _worldConfigured = true;
                    return Status.Ok;
                }
            }
            catch (Exception ex)
            {
                error = Bound(ex);
                return Status.Fault;
            }
        }

        // Mirrors ConfigureWorld. A null service is a legitimate binding:
        // it records that the host published no console tail, and the
        // child wrapper then reports Unsupported for every operation.
        // The default domain only calls this when a proxy exists, but
        // the child does not depend on that sequencing.
        public int ConfigureConsole(IConsoleServiceV1 consoleService, out string error)
        {
            error = null;
            try
            {
                lock (_gate)
                {
                    if (_consoleConfigured || _initialized || _admissionClosed)
                    {
                        error = "console service already bound or loader closed";
                        return Status.Rejected;
                    }
                    _consoleService = consoleService;
                    _consoleConfigured = true;
                    return Status.Ok;
                }
            }
            catch (Exception ex)
            {
                error = Bound(ex);
                return Status.Fault;
            }
        }

        // Synchronous native-call service configured by the default
        // domain before Initialize, mirroring ConfigureWorld. Null is
        // accepted and means unsupported (no HostApiV2 native tail).
        public int ConfigureNativeCall(INativeCallServiceV1 nativeCallService, out string error)
        {
            error = null;
            try
            {
                lock (_gate)
                {
                    if (_nativeCallConfigured || _initialized || _admissionClosed)
                    {
                        error = "native call service already bound or loader closed";
                        return Status.Rejected;
                    }
                    _nativeCallService = nativeCallService;
                    _nativeCallConfigured = true;
                    return Status.Ok;
                }
            }
            catch (Exception ex)
            {
                error = Bound(ex);
                return Status.Fault;
            }
        }

        // Binds the default-domain HostApiV5 facade transport (and the
        // generation owner token) before Initialize, mirroring
        // ConfigureWorld. The transport object stays resident in the
        // default domain (MarshalByRefObject); this loader only stores
        // the reference and builds the child-side ResidentFacadeServices
        // from it during Initialize. Null is a legitimate binding: it
        // records SENTINEL_FACADE_SERVICES=1 with no validated V5 tail,
        // and only the transport-free pending/desired-state services
        // are installed. The environment re-check here is the
        // installation-point gate: behaviour is identical when the flag
        // is unset (nothing is bound), even for a direct caller that
        // bypasses BootstrapHost's own check.
        public int ConfigureFacade(IFacadeNativeCallbackV1 facadeCallbacks, ulong ownerToken, out string error)
        {
            error = null;
            try
            {
                if (!ResidentFacadeServices.ServicesEnabled)
                {
                    error = "facade services are not enabled (SENTINEL_FACADE_SERVICES must be exactly \"1\")";
                    return Status.Rejected;
                }
                lock (_gate)
                {
                    if (_facadeConfigured || _initialized || _admissionClosed)
                    {
                        error = "facade service already bound or loader closed";
                        return Status.Rejected;
                    }
                    _facadeCallbacks = facadeCallbacks;
                    _facadeOwnerToken = ownerToken;
                    _facadeConfigured = true;
                    return Status.Ok;
                }
            }
            catch (Exception ex)
            {
                error = Bound(ex);
                return Status.Fault;
            }
        }

        public ulong TickAttempts
        {
            get { lock (_gate) { return _tickAttempts; } }
        }

        public ulong CleanupAttempts
        {
            get { lock (_gate) { return _cleanupAttempts; } }
        }

        public int ActiveTicks
        {
            get { lock (_gate) { return _activeTicks; } }
        }

        public ulong LogWrites
        {
            get { lock (_gate) { return _logWrites; } }
        }

        // ----------------------------------------------------------------
        // Load path. Every validation runs here, in the child domain,
        // before Activator.CreateInstance: loading the plugin assembly
        // and reading its references does not execute plugin code.
        // ----------------------------------------------------------------

        public int Initialize(
            string pluginPath,
            string entryTypeName,
            string contractPath,
            string expectedContractIdentity,
            string mode,
            IntPtr nativeLogFunction,
            IntPtr nativeLogContext,
            out string error)
        {
            error = null;
            try
            {
                lock (_gate)
                {
                    if (_initialized)
                    {
                        error = "loader already initialized";
                        return Status.Fault;
                    }
                }
                if (string.IsNullOrEmpty(pluginPath) || string.IsNullOrEmpty(entryTypeName))
                {
                    error = "plugin path or entry type missing";
                    return Status.Rejected;
                }

                Assembly pluginAssembly;
                try
                {
                    pluginAssembly = Assembly.LoadFrom(pluginPath);
                }
                catch (Exception ex)
                {
                    error = Bound(ex);
                    return Status.Rejected;
                }
                if (pluginAssembly == null)
                {
                    error = "plugin assembly load returned null";
                    return Status.Rejected;
                }

                string dependencyError;
                if (!ValidateDependencies(pluginAssembly, out dependencyError))
                {
                    error = dependencyError;
                    return Status.Rejected;
                }

                // The contract type identity bound in this domain must
                // be exactly the assembly the default domain validated
                // by hash: same display name and same file. A plugin
                // carrying a private contract copy thereby fails here,
                // before instantiation, instead of failing later with
                // an uncastable interface.
                Assembly contractAssembly = typeof(ContractInfo).Assembly;
                if (!string.Equals(contractAssembly.FullName, expectedContractIdentity, StringComparison.Ordinal))
                {
                    error = "contract identity mismatch in child domain: " + contractAssembly.FullName;
                    return Status.Rejected;
                }
                try
                {
                    string childLocation = contractAssembly.Location;
                    if (string.IsNullOrEmpty(childLocation) ||
                        !string.Equals(Path.GetFullPath(childLocation), Path.GetFullPath(contractPath), StringComparison.OrdinalIgnoreCase))
                    {
                        error = "contract location mismatch in child domain";
                        return Status.Rejected;
                    }
                }
                catch (Exception ex)
                {
                    error = Bound(ex);
                    return Status.Rejected;
                }

                Type entryType = pluginAssembly.GetType(entryTypeName, false);
                if (entryType == null)
                {
                    error = "entry type not found: " + entryTypeName;
                    return Status.Rejected;
                }
                if (entryType.IsAbstract || !typeof(IManagedProgramV1).IsAssignableFrom(entryType))
                {
                    error = "entry type does not implement IManagedProgramV1: " + entryTypeName;
                    return Status.Rejected;
                }
                if (entryType.GetConstructor(BindingFlags.Public | BindingFlags.Instance, null, Type.EmptyTypes, null) == null)
                {
                    error = "entry type has no public parameterless constructor: " + entryTypeName;
                    return Status.Rejected;
                }

                // First plugin execution point: construction, then OnLoad.
                object instance;
                try
                {
                    instance = Activator.CreateInstance(entryType);
                }
                catch (Exception ex)
                {
                    error = Bound(Unwrap(ex));
                    return Status.Fault;
                }
                IManagedProgramV1 plugin = instance as IManagedProgramV1;
                if (plugin == null)
                {
                    error = "entry type instance is not an IManagedProgramV1";
                    return Status.Rejected;
                }

                // Resident facade provider, built here in the child from
                // the default-domain transport bound by ConfigureFacade.
                // It replaces the plain synthetic frame source as the
                // context's read-only service (and thereby as the
                // IFacadeServiceProviderV1 the Rage facades discover):
                // frame values delegate unchanged, optional services are
                // the gated resident set. Without a ConfigureFacade
                // binding the context keeps the plain frame source and
                // every facade service stays absent (Unsupported).
                ResidentFacadeServices residentServices = null;
                INativeReadOnlyV1 gameSource = new NativeReadOnlyProxy(this);
                lock (_gate)
                {
                    if (_facadeConfigured)
                    {
                        residentServices = new ResidentFacadeServices(
                            gameSource, _facadeCallbacks, this, _facadeOwnerToken);
                        _residentFacadeServices = residentServices;
                        gameSource = residentServices;
                    }
                }

                lock (_gate)
                {
                    _plugin = plugin;
                    _entryType = entryType;
                    _mode = mode;
                    _initialized = true;
                }
                TrySetStaticMode(entryType, mode);

                PluginContextV1 context = new PluginContextV1(
                    new LogSinkProxy(this, nativeLogFunction, nativeLogContext),
                    gameSource,
                    new ChildWorldServiceProxy(this, _worldService),
                    _nativeCallService == null
                        ? null
                        : new ChildNativeCallProxy(this, _nativeCallService),
                    new ChildConsoleServiceProxy(this, _consoleService));
                try
                {
                    plugin.OnLoad(context);
                }
                catch (Exception ex)
                {
                    // A plugin that created resident checkpoints and then
                    // threw must not strand Rust-side records: delete the
                    // whole resident registry now, while the transport is
                    // still admitted (BootstrapHost closes it only during
                    // discard/unload, after this returns).
                    CleanupResidentCheckpointsBestEffort(residentServices);
                    error = Bound(ex);
                    lock (_gate)
                    {
                        _admissionClosed = true;
                        _plugin = null;
                        _initialized = false;
                    }
                    return Status.Fault;
                }
                return Status.Ok;
            }
            catch (Exception ex)
            {
                lock (_gate)
                {
                    _admissionClosed = true;
                    _plugin = null;
                    _initialized = false;
                }
                error = Bound(ex);
                return Status.Fault;
            }
        }

        // Declared-dependency policy, enforced before Activator:
        // every direct reference of the plugin assembly must be one
        // of the exact allowlisted simple names, and the contract
        // must be reachable - directly, or one hop through the
        // Sentinel API assembly (a fixture built on the Sentinel
        // Plugin base references Sentinel.PluginApi, which references
        // the contract). Framework facades (mscorlib, System,
        // System.Core, netstandard) are leaves: their own reference
        // lists are not expanded or re-judged.
        private static readonly HashSet<string> AllowedDependencies = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "mscorlib",
            "System",
            "System.Core",
            "netstandard",
            "Sentinel.Rage",
            "Sentinel.PluginApi",
            "Sentinel.Managed.Contract"
        };

        private static bool ValidateDependencies(Assembly pluginAssembly, out string error)
        {
            error = null;
            bool foundContract = false;
            AssemblyName apiReference = null;
            AssemblyName rageReference = null;
            AssemblyName[] references;
            try
            {
                references = pluginAssembly.GetReferencedAssemblies();
            }
            catch (Exception ex)
            {
                error = "cannot read plugin references: " + Bound(ex);
                return false;
            }
            for (int i = 0; i < references.Length; i++)
            {
                AssemblyName reference = references[i];
                if (reference == null || reference.Name == null)
                {
                    continue;
                }
                if (!AllowedDependencies.Contains(reference.Name))
                {
                    error = "undeclared plugin dependency: " + reference.Name;
                    return false;
                }
                if (string.Equals(reference.Name, "Sentinel.Managed.Contract", StringComparison.OrdinalIgnoreCase))
                {
                    foundContract = true;
                }
                if (string.Equals(reference.Name, "Sentinel.PluginApi", StringComparison.OrdinalIgnoreCase))
                {
                    apiReference = reference;
                }
                if (string.Equals(reference.Name, "Sentinel.Rage", StringComparison.OrdinalIgnoreCase))
                {
                    rageReference = reference;
                }
            }
            if (rageReference != null)
            {
                string ragePath = Path.Combine(AppDomain.CurrentDomain.BaseDirectory,
                    "Sentinel.Rage.dll");
                if (!File.Exists(ragePath))
                {
                    error = "declared Sentinel.Rage dependency is not beside the managed bootstrap";
                    return false;
                }
                Assembly rageAssembly;
                try
                {
                    rageAssembly = Assembly.Load(rageReference);
                }
                catch (Exception ex)
                {
                    error = "declared Sentinel.Rage dependency failed to load: " + Bound(ex);
                    return false;
                }
                if (string.IsNullOrEmpty(rageAssembly.Location)
                    || !string.Equals(Path.GetFullPath(rageAssembly.Location),
                        Path.GetFullPath(ragePath), StringComparison.OrdinalIgnoreCase))
                {
                    error = "declared Sentinel.Rage dependency did not resolve beside the managed bootstrap";
                    return false;
                }
                bool rageReferencesContract = false;
                bool rageReferencesPluginApi = false;
                try
                {
                    AssemblyName[] rageReferences = rageAssembly.GetReferencedAssemblies();
                    for (int i = 0; i < rageReferences.Length; i++)
                    {
                        if (rageReferences[i] == null || rageReferences[i].Name == null)
                        {
                            continue;
                        }
                        if (string.Equals(rageReferences[i].Name, "Sentinel.Managed.Contract",
                            StringComparison.OrdinalIgnoreCase))
                        {
                            rageReferencesContract = true;
                            foundContract = true;
                        }
                        if (string.Equals(rageReferences[i].Name, "Sentinel.PluginApi",
                            StringComparison.OrdinalIgnoreCase))
                        {
                            rageReferencesPluginApi = true;
                            apiReference = rageReferences[i];
                        }
                    }
                }
                catch (Exception ex)
                {
                    error = "cannot read Sentinel.Rage references: " + Bound(ex);
                    return false;
                }
                if (!rageReferencesContract || !rageReferencesPluginApi)
                {
                    error = "Sentinel.Rage does not reference the declared Sentinel API and contract assemblies";
                    return false;
                }
            }
            if (!foundContract && apiReference != null)
            {
                Assembly apiAssembly;
                try
                {
                    apiAssembly = Assembly.Load(apiReference);
                }
                catch (Exception ex)
                {
                    error = "declared Sentinel.PluginApi dependency failed to load: " + Bound(ex);
                    return false;
                }
                if (apiAssembly != null)
                {
                    try
                    {
                        AssemblyName[] apiReferences = apiAssembly.GetReferencedAssemblies();
                        for (int i = 0; i < apiReferences.Length; i++)
                        {
                            if (apiReferences[i] != null &&
                                string.Equals(apiReferences[i].Name, "Sentinel.Managed.Contract", StringComparison.OrdinalIgnoreCase))
                            {
                                foundContract = true;
                                break;
                            }
                        }
                    }
                    catch (Exception ex)
                    {
                        error = "cannot read Sentinel.PluginApi references: " + Bound(ex);
                        return false;
                    }
                }
            }
            if (!foundContract)
            {
                error = "plugin does not reference Sentinel.Managed.Contract (directly or via Sentinel.PluginApi)";
                return false;
            }
            return true;
        }

        // Best effort only: if the entry type exposes a public static
        // string Mode, hand it the load-request mode. The fixture's
        // primary scenario control is Tick.Flags; absence of such a
        // member is not an error.
        private static void TrySetStaticMode(Type entryType, string mode)
        {
            try
            {
                PropertyInfo property = entryType.GetProperty("Mode", BindingFlags.Public | BindingFlags.Static);
                if (property != null && property.CanWrite && property.PropertyType == typeof(string))
                {
                    property.SetValue(null, mode, null);
                    return;
                }
                FieldInfo field = entryType.GetField("Mode", BindingFlags.Public | BindingFlags.Static);
                if (field != null && field.FieldType == typeof(string) && !field.IsInitOnly)
                {
                    field.SetValue(null, mode);
                }
            }
            catch (Exception)
            {
                // Intentionally swallowed: informational only.
            }
        }

        // ----------------------------------------------------------------
        // Tick dispatch. Attempts are counted before the plugin call so
        // a throwing tick still counts as an attempt, matching the
        // Inspect operation 3 mirror in the default domain.
        // ----------------------------------------------------------------

        public StepResultV1 Tick(TickV1 tick, out ulong tickAttempts, out string error)
        {
            error = null;
            IManagedProgramV1 plugin;
            ulong attempts;
            lock (_gate)
            {
                tickAttempts = _tickAttempts;
                if (!_initialized || _plugin == null)
                {
                    error = "loader not initialized";
                    return new StepResultV1(Status.Fault, _tickAttempts);
                }
                if (_admissionClosed)
                {
                    error = "admission closed";
                    return new StepResultV1(Status.Rejected, _tickAttempts);
                }
                _activeTicks++;
                _tickAttempts++;
                attempts = _tickAttempts;
                tickAttempts = attempts;
                if (tick != null)
                {
                    _lastDeltaSeconds = tick.DeltaSeconds;
                    _accumulatedDeltaSeconds += tick.DeltaSeconds;
                }
                plugin = _plugin;
            }
            try
            {
                if (tick == null)
                {
                    error = "tick is null";
                    return new StepResultV1(Status.Fault, attempts);
                }
                StepResultV1 result = plugin.OnTick(tick);
                // StepResultV1 is a value type. A default/unwritten
                // return crosses remoting as a record with Size=0; it
                // must not be accepted as a successful Ok step merely
                // because its Status field is also zero.
                if (result.Size != 16)
                {
                    error = "plugin returned invalid StepResultV1 size";
                    return new StepResultV1(Status.Fault, attempts);
                }
                if (result.Status != Status.Ok &&
                    result.Status != Status.Fault &&
                    result.Status != Status.Rejected &&
                    result.Status != Status.Completed)
                {
                    error = "plugin returned invalid StepResultV1 status";
                    return new StepResultV1(Status.Fault, attempts);
                }
                return result;
            }
            catch (Exception ex)
            {
                error = Bound(ex);
                return new StepResultV1(Status.Fault, attempts);
            }
            finally
            {
                lock (_gate)
                {
                    _activeTicks--;
                    Monitor.PulseAll(_gate);
                }
            }
        }

        // ----------------------------------------------------------------
        // Cleanup. Closes admission, drains active ticks within the
        // budget, then invokes OnUnload exactly once. A drain timeout
        // returns RetainedClosed with cleanup not yet attempted, so a
        // later retry (after a blocked tick is released) can finish
        // the job; the started flag under _gate is what makes the
        // exactly-once guarantee hold across retries and races.
        // ----------------------------------------------------------------

        public int TryCleanup(int drainTimeoutMs, out ulong cleanupAttempts, out string error)
        {
            error = null;
            cleanupAttempts = 0;
            Stopwatch watch = Stopwatch.StartNew();
            lock (_gate)
            {
                _admissionClosed = true;
                cleanupAttempts = _cleanupAttempts;
                if (_cleanupStarted)
                {
                    // Another caller started cleanup: wait for its
                    // outcome within our budget instead of invoking
                    // OnUnload a second time.
                    while (!_cleanupCompleted)
                    {
                        long remaining = (long)drainTimeoutMs - watch.ElapsedMilliseconds;
                        if (remaining <= 0)
                        {
                            cleanupAttempts = _cleanupAttempts;
                            error = "cleanup already in progress, drain timeout";
                            return Status.RetainedClosed;
                        }
                        Monitor.Wait(_gate, remaining > 1000 ? 1000 : (int)remaining);
                    }
                    cleanupAttempts = _cleanupAttempts;
                    return _cleanupResult;
                }
                if (!WaitForActiveZeroLocked(watch, drainTimeoutMs))
                {
                    cleanupAttempts = _cleanupAttempts;
                    error = "active tick/log/release/world/native/facade drain timeout";
                    return Status.RetainedClosed;
                }
                // Monitor.Wait releases _gate during drain. Another
                // cleanup caller may have drained first and started
                // OnUnload while this caller was waiting.
                if (_cleanupStarted)
                {
                    return WaitForCleanupLocked(watch, drainTimeoutMs, out cleanupAttempts, out error);
                }
                _cleanupStarted = true;
                _cleanupThreadId = Thread.CurrentThread.ManagedThreadId;
                _cleanupAttempts++;
                cleanupAttempts = _cleanupAttempts;
            }

            // Resident checkpoint cleanup runs here, on the cleanup
            // thread, after the drain above and with admission already
            // closed (the facade gate refuses every new plugin call from
            // TryCleanup's first lock; BootstrapHost additionally closed
            // default-domain transport admission at the unload boundary).
            // The deletes use the transport's trusted InvokeCleanup
            // bypass (op21 only, still drain-tracked), which is exactly
            // why they can run after both gates closed; BootstrapHost's
            // op22 owner purge after this method is the backstop for
            // queued draws and any refused delete. Best effort per
            // record (see DeleteAll).
            string checkpointCleanupError = null;
            NativeCallStatus checkpointCleanupStatus = NativeCallStatus.Ok;
            ResidentFacadeServices residentServices;
            lock (_gate)
            {
                residentServices = _residentFacadeServices;
            }
            if (residentServices != null)
            {
                try
                {
                    checkpointCleanupStatus = residentServices.CleanupCheckpointRegistry(
                        out checkpointCleanupError);
                }
                catch (Exception)
                {
                    checkpointCleanupStatus = NativeCallStatus.Fault;
                    checkpointCleanupError = "resident checkpoint cleanup faulted";
                }
            }

            // OnUnload runs outside _gate: plugin cleanup may call the
            // log/native proxies, which briefly need _gate.
            int result = Status.Ok;
            IManagedProgramV1 plugin;
            lock (_gate)
            {
                plugin = _plugin;
            }
            try
            {
                if (plugin != null)
                {
                    plugin.OnUnload();
                }
            }
            catch (Exception ex)
            {
                error = Bound(ex);
                result = Status.CleanupFault;
            }
            if (result == Status.Ok && checkpointCleanupStatus != NativeCallStatus.Ok)
            {
                // OnUnload itself succeeded, but at least one resident
                // checkpoint record could not be deleted host-side.
                // Report it as a cleanup fault (BootstrapHost still
                // proceeds to the op22 owner purge and domain unload);
                // when OnUnload faulted, its error above stays primary.
                error = string.IsNullOrEmpty(checkpointCleanupError)
                    ? "resident checkpoint cleanup refused"
                    : checkpointCleanupError;
                result = Status.CleanupFault;
            }
            lock (_gate)
            {
                _cleanupResult = result;
                _cleanupCompleted = true;
                _cleanupThreadId = 0;
                cleanupAttempts = _cleanupAttempts;
                Monitor.PulseAll(_gate);
            }
            return result;
        }

        private bool WaitForActiveZeroLocked(Stopwatch watch, int timeoutMs)
        {
            while (_activeTicks > 0 || _activeLogCalls > 0 || _activeFixtureReleases > 0
                || _activeWorldCalls > 0 || _activeConsoleCalls > 0 || _activeNativeCalls > 0
                || _activeFacadeCalls > 0)
            {
                long remaining = (long)timeoutMs - watch.ElapsedMilliseconds;
                if (remaining <= 0)
                {
                    return false;
                }
                Monitor.Wait(_gate, remaining > 1000 ? 1000 : (int)remaining);
            }
            return true;
        }

        // ----------------------------------------------------------------
        // Fixture control: release a tick blocked on the fixture latch.
        // ----------------------------------------------------------------

        public int ReleaseBlockedFixture(out string error)
        {
            error = null;
            Type entryType;
            lock (_gate)
            {
                if (_cleanupStarted || _cleanupCompleted)
                {
                    error = "cleanup already started";
                    return Status.Rejected;
                }
                entryType = _entryType;
                if (entryType == null)
                {
                    error = "entry type unavailable";
                    return Status.Fault;
                }
                _activeFixtureReleases++;
            }
            try
            {
                MethodInfo release = entryType.GetMethod(
                    "Release",
                    BindingFlags.Public | BindingFlags.Static,
                    null,
                    Type.EmptyTypes,
                    null);
                if (release == null)
                {
                    error = "public static Release() not found on entry type";
                    return Status.Fault;
                }
                release.Invoke(null, null);
                return Status.Ok;
            }
            catch (Exception ex)
            {
                error = Bound(Unwrap(ex));
                return Status.Fault;
            }
            finally
            {
                lock (_gate)
                {
                    _activeFixtureReleases--;
                    Monitor.PulseAll(_gate);
                }
            }
        }

        // Used only on the failed-OnLoad path in Initialize: the plugin
        // instance is discarded without OnUnload, so its resident
        // checkpoint records are deleted here while the transport is
        // still admitted. Failures are swallowed deliberately -- the
        // load is already Fault, and BootstrapHost's op22 owner purge
        // during discard is the backstop for anything refused here.
        private static void CleanupResidentCheckpointsBestEffort(ResidentFacadeServices residentServices)
        {
            if (residentServices == null)
            {
                return;
            }
            try
            {
                string ignored;
                residentServices.CleanupCheckpointRegistry(out ignored);
            }
            catch (Exception)
            {
            }
        }

        private int WaitForCleanupLocked(Stopwatch watch, int timeoutMs, out ulong cleanupAttempts, out string error)
        {
            while (!_cleanupCompleted)
            {
                long remaining = (long)timeoutMs - watch.ElapsedMilliseconds;
                if (remaining <= 0)
                {
                    cleanupAttempts = _cleanupAttempts;
                    error = "cleanup already in progress, drain timeout";
                    return Status.RetainedClosed;
                }
                Monitor.Wait(_gate, remaining > 1000 ? 1000 : (int)remaining);
            }
            cleanupAttempts = _cleanupAttempts;
            error = null;
            return _cleanupResult;
        }

        private static Exception Unwrap(Exception ex)
        {
            if (ex == null)
            {
                return ex;
            }
            TargetInvocationException wrapped = ex as TargetInvocationException;
            if (wrapped != null && wrapped.InnerException != null)
            {
                return wrapped.InnerException;
            }
            return ex;
        }

        private static string Bound(Exception ex)
        {
            if (ex == null)
            {
                return "unknown error";
            }
            string text = ex.GetType().FullName + ": " + ex.Message;
            if (text.Length > 256)
            {
                text = text.Substring(0, 256);
            }
            return text;
        }
    }
}
