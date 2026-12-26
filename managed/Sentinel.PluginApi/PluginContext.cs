using System;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>
    /// Plugin-facing context handed to Plugin.OnLoad. Log and Game are
    /// the contract services reused directly in this first slice:
    /// Log.Write(string) logs through the host sink, and Game exposes
    /// read-only Time, FrameCount and FrameTime. World is an optional
    /// typed asynchronous extension. Native exposes copied native-call records.
    /// ConsoleService is the optional console extension. Each extension is
    /// unsupported without its corresponding host service (null).
    /// Null services are stored as given; the host always supplies
    /// live MarshalByRefObject proxies on the real load path (see
    /// PluginContextV1), so calls reach the host AppDomain.
    /// </summary>
    [Serializable]
    public class PluginContext
    {
        private readonly ILogSinkV1 _log;
        private readonly INativeReadOnlyV1 _game;
        private readonly World _world;
        private readonly NativeCalls _native;
        private readonly IConsoleServiceV1 _consoleService;

        public PluginContext(ILogSinkV1 log, INativeReadOnlyV1 game)
            : this(log, game, null)
        {
        }

        public PluginContext(ILogSinkV1 log, INativeReadOnlyV1 game, IWorldServiceV1 worldService)
            : this(log, game, worldService, null)
        {
        }

        public PluginContext(ILogSinkV1 log, INativeReadOnlyV1 game,
            IWorldServiceV1 worldService, INativeCallServiceV1 nativeCallService)
            : this(log, game, worldService, nativeCallService, null)
        {
        }

        public PluginContext(ILogSinkV1 log, INativeReadOnlyV1 game,
            IWorldServiceV1 worldService, INativeCallServiceV1 nativeCallService,
            IConsoleServiceV1 consoleService)
        {
            _log = log;
            _game = game;
            _world = new World(worldService);
            _native = new NativeCalls(nativeCallService);
            _consoleService = consoleService;
        }

        public ILogSinkV1 Log
        {
            get { return _log; }
        }

        public INativeReadOnlyV1 Game
        {
            get { return _game; }
        }

        public World World
        {
            get { return _world; }
        }

        public NativeCalls Native
        {
            get { return _native; }
        }

        /// <summary>
        /// Optional console service, or null when the host published no
        /// console tail. Null is stored as given; callers must treat it as
        /// Unsupported rather than inventing a console state.
        /// </summary>
        public IConsoleServiceV1 ConsoleService
        {
            get { return _consoleService; }
        }

        public int ContractVersion
        {
            get { return ContractInfo.Version; }
        }

        internal static PluginContext FromContract(PluginContextV1 context)
        {
            if (context == null)
            {
                throw new ArgumentNullException("context");
            }
            return new PluginContext(context.LogSink, context.NativeReadOnly,
                context.WorldService, context.NativeCallService, context.ConsoleService);
        }
    }
}
