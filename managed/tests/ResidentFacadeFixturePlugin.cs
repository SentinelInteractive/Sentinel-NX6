// Standalone source for the resident-facade fixture plugin executed by
// ResidentFacadeServicesTests through the real ChildLoader /
// BootstrapHost.LoadBoundary path.
//
// The hardening runner copies this source beside the test executable.
// ResidentFacadeServicesTests compiles it at runtime with CodeDom (falling
// back to Framework csc.exe) into ResidentFacadeFixturePlugin.dll, because
// a plugin assembly carried inside the bootstrap test exe would drag in
// System.Drawing/System.Windows.Forms references (via the Bootstrap
// graphics sources) that ChildLoader dependency validation rejects.
//
// The plugin implements IManagedProgramV1 directly (no Rage base) and
// references only Sentinel.Managed.Contract, so the child-loader
// dependency allowlist accepts it. It discovers the five resident facade
// services from whatever PluginContextV1 shape the loader installed
// (direct service properties/fields, an IFacadeServiceProviderV1 on the
// context or its NativeReadOnly/Game object, or a bundle object exposing
// them one level down) -- it never constructs or injects a fake service.
//
// Tick.Flags protocol (fixture-owned):
//   1  input probe (key, focus, control value/pressed, disable)
//   2  graphics probe (text, rectangle, line, marker, resolution)
//   4  checkpoint probe (first: create+exists; second: delete+exists)
//   8  player/frame probe (snapshot reads + wanted/time-scale mutations)
// Every probe logs one "RESFACADE ..." line through the context log sink
// and never throws: a service exception is logged as an "exception" line
// so the harness sees the exact failure instead of a faulted tick.
// OnUnload re-runs the input/graphics/player probes with phase=unload so
// the harness can verify closed-admission behaviour after cleanup began.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Reflection;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Tests
{
    public sealed class ResidentFacadeFixturePlugin : IManagedProgramV1
    {
        private static readonly Type[] FacadeInterfaces = new Type[]
        {
            typeof(IInputServiceV1),
            typeof(IGraphicsServiceV1),
            typeof(ICheckpointServiceV1),
            typeof(IPlayerServiceV1),
            typeof(IFrameServiceV1)
        };

        private static readonly string[] FacadeNames = new string[]
        {
            "input", "graphics", "checkpoint", "player", "frame"
        };

        private PluginContextV1 _context;
        private IInputServiceV1 _input;
        private IGraphicsServiceV1 _graphics;
        private ICheckpointServiceV1 _checkpoint;
        private IPlayerServiceV1 _player;
        private IFrameServiceV1 _frame;
        private ulong _tickCount;
        private bool _checkpointCreated;
        private ulong _checkpointId;

        public void OnLoad(PluginContextV1 context)
        {
            _context = context;
            Discover(context);
            Log("load present input=" + Present(_input)
                + " graphics=" + Present(_graphics)
                + " checkpoint=" + Present(_checkpoint)
                + " player=" + Present(_player)
                + " frame=" + Present(_frame));
            Log("present input=" + Present(_input));
            Log("present graphics=" + Present(_graphics));
            Log("present checkpoint=" + Present(_checkpoint));
            Log("present player=" + Present(_player));
            Log("present frame=" + Present(_frame));
            Log("load inputType=" + TypeName(_input)
                + " graphicsType=" + TypeName(_graphics)
                + " checkpointType=" + TypeName(_checkpoint)
                + " playerType=" + TypeName(_player)
                + " frameType=" + TypeName(_frame));
            Log("load nativeProvider="
                + (context != null && context.NativeReadOnly is IFacadeServiceProviderV1));
        }

        public StepResultV1 OnTick(TickV1 tick)
        {
            _tickCount++;
            if ((tick.Flags & 1U) != 0U) InputProbe("tick");
            if ((tick.Flags & 2U) != 0U) GraphicsProbe("tick");
            if ((tick.Flags & 4U) != 0U) CheckpointProbe();
            if ((tick.Flags & 8U) != 0U) PlayerFrameProbe("tick");
            return new StepResultV1(ManagedStatus.Ok, _tickCount);
        }

        public void OnUnload()
        {
            InputProbe("unload");
            GraphicsProbe("unload");
            PlayerFrameProbe("unload");
            Log("unload done ticks=" + _tickCount);
        }

        // ------------------------------------------------------------
        // Probes
        // ------------------------------------------------------------

        private void InputProbe(string phase)
        {
            if (_input == null)
            {
                Log("input " + phase + " present=False status=" + (int)NativeCallStatus.Unsupported);
                return;
            }
            try
            {
                bool down;
                string reason;
                NativeCallStatus status = _input.IsKeyDown(0x41, out down, out reason);
                Log("input " + phase + " key status=" + (int)status
                    + " down=" + down + " reason=" + (reason ?? "<null>"));

                bool focused;
                status = _input.GetFocusState(out focused, out reason);
                Log("input " + phase + " focus status=" + (int)status
                    + " focused=" + focused + " reason=" + (reason ?? "<null>"));

                float value;
                status = _input.GetControlValue(0U, 38U, out value, out reason);
                bool pressed;
                NativeCallStatus pressedStatus = _input.IsControlPressed(0U, 38U, out pressed, out reason);
                Log("input " + phase + " control status=" + (int)status
                    + " value=" + value.ToString("R", CultureInfo.InvariantCulture)
                    + " pressedStatus=" + (int)pressedStatus
                    + " pressed=" + pressed + " reason=" + (reason ?? "<null>"));

                status = _input.SetControlDisabled(0U, 38U, true, out reason);
                Log("input " + phase + " disable status=" + (int)status
                    + " reason=" + (reason ?? "<null>"));
            }
            catch (Exception ex)
            {
                Log("input " + phase + " exception type=" + ex.GetType().FullName);
            }
        }

        private void GraphicsProbe(string phase)
        {
            if (_graphics == null)
            {
                Log("graphics " + phase + " present=False status=" + (int)NativeCallStatus.Unsupported);
                return;
            }
            try
            {
                string reason;
                NativeCallStatus status = _graphics.EnqueueText(
                    new GraphicsTextCommandV1("Hello", "Arial", 12f, 10f, 20f,
                        unchecked((int)0xFFFF0000U)), out reason);
                Log("graphics " + phase + " text status=" + (int)status
                    + " reason=" + (reason ?? "<null>"));

                status = _graphics.EnqueueRectangle(
                    new GraphicsRectangleCommandV1(100f, 100f, 200f, 100f,
                        unchecked((int)0xFF00FF00U)), out reason);
                Log("graphics " + phase + " rectangle status=" + (int)status
                    + " reason=" + (reason ?? "<null>"));

                status = _graphics.EnqueueLine(
                    new GraphicsLineCommandV1(0f, 900f, 1920f, 900f, 20f,
                        unchecked((int)0xFF0000FFU)), out reason);
                Log("graphics " + phase + " line status=" + (int)status
                    + " reason=" + (reason ?? "<null>"));

                status = _graphics.EnqueueMarker(
                    new GraphicsMarkerCommandV1(960f, 540f, 100f,
                        unchecked((int)0xFFFF0000U)), out reason);
                Log("graphics " + phase + " marker status=" + (int)status
                    + " reason=" + (reason ?? "<null>"));

                int width;
                int height;
                status = _graphics.GetResolution(out width, out height, out reason);
                Log("graphics " + phase + " resolution status=" + (int)status
                    + " w=" + width + " h=" + height
                    + " reason=" + (reason ?? "<null>"));
            }
            catch (Exception ex)
            {
                Log("graphics " + phase + " exception type=" + ex.GetType().FullName);
            }
        }

        private void CheckpointProbe()
        {
            if (_checkpoint == null)
            {
                Log("checkpoint present=False status=" + (int)NativeCallStatus.Unsupported);
                return;
            }
            try
            {
                string reason;
                if (!_checkpointCreated)
                {
                    ulong id;
                    NativeCallStatus status = _checkpoint.CreateCheckpoint(
                        new CheckpointRecordV1(0UL, 1f, 2f, 3f, 5f,
                            unchecked((int)0xFFFF0000U), 0f, 1f, 0f, "cp"),
                        out id, out reason);
                    _checkpointCreated = true;
                    _checkpointId = id;
                    Log("checkpoint create status=" + (int)status
                        + " id=" + id + " reason=" + (reason ?? "<null>"));

                    bool exists;
                    status = _checkpoint.Exists(id, out exists, out reason);
                    Log("checkpoint exists status=" + (int)status
                        + " exists=" + exists + " reason=" + (reason ?? "<null>"));
                }
                else
                {
                    NativeCallStatus status = _checkpoint.DeleteCheckpoint(_checkpointId, out reason);
                    Log("checkpoint delete status=" + (int)status
                        + " id=" + _checkpointId + " reason=" + (reason ?? "<null>"));

                    bool exists;
                    status = _checkpoint.Exists(_checkpointId, out exists, out reason);
                    Log("checkpoint existsAfter status=" + (int)status
                        + " exists=" + exists + " reason=" + (reason ?? "<null>"));
                }
            }
            catch (Exception ex)
            {
                Log("checkpoint exception type=" + ex.GetType().FullName);
            }
        }

        private void PlayerFrameProbe(string phase)
        {
            try
            {
                if (_player == null)
                {
                    Log("player " + phase + " present=False status=" + (int)NativeCallStatus.Unsupported);
                }
                else
                {
                    PlayerSnapshotV1 snapshot;
                    string reason;
                    NativeCallStatus status = _player.GetPlayerSnapshot(out snapshot, out reason);
                    Log("player " + phase + " get status=" + (int)status
                        + " snapNull=" + (snapshot == null)
                        + " reason=" + (reason ?? "<null>"));

                    status = _player.SetWantedLevel(2, out reason);
                    Log("player " + phase + " wanted status=" + (int)status
                        + " reason=" + (reason ?? "<null>"));

                    status = _player.SetTimeScale(1f, out reason);
                    Log("player " + phase + " timescale status=" + (int)status
                        + " reason=" + (reason ?? "<null>"));
                }

                if (_frame == null)
                {
                    Log("frame " + phase + " present=False status=" + (int)NativeCallStatus.Unsupported);
                }
                else
                {
                    FrameSnapshotV1 snapshot;
                    string reason;
                    NativeCallStatus status = _frame.GetFrameSnapshot(out snapshot, out reason);
                    Log("frame " + phase + " get status=" + (int)status
                        + " snapNull=" + (snapshot == null)
                        + " reason=" + (reason ?? "<null>"));
                }
            }
            catch (Exception ex)
            {
                Log("playerframe " + phase + " exception type=" + ex.GetType().FullName);
            }
        }

        // ------------------------------------------------------------
        // Discovery: context -> services, by shape, never by injection.
        // ------------------------------------------------------------

        private void Discover(PluginContextV1 context)
        {
            List<object> visited = new List<object>();
            Scan(context, 0, visited);
        }

        private void Scan(object obj, int depth, List<object> visited)
        {
            if (obj == null || depth > 2) return;
            for (int i = 0; i < visited.Count; i++)
            {
                if (object.ReferenceEquals(visited[i], obj)) return;
            }
            visited.Add(obj);

            IFacadeServiceProviderV1 provider = obj as IFacadeServiceProviderV1;
            if (provider != null)
            {
                for (int i = 0; i < FacadeInterfaces.Length; i++)
                {
                    object service = null;
                    try { service = provider.GetService(FacadeInterfaces[i].FullName); }
                    catch (Exception) { service = null; }
                    Store(service);
                    if (service != null) Scan(service, depth + 1, visited);
                }
                // A provider may also be a frame source etc.; still scan
                // its own members one level for direct service slots.
            }

            Store(obj);

            if (depth >= 2) return;
            Type type = obj.GetType();
            if (type == typeof(string) || type.IsValueType) return;

            PropertyInfo[] properties = type.GetProperties(
                BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
            for (int i = 0; i < properties.Length; i++)
            {
                PropertyInfo property = properties[i];
                if (!property.CanRead || property.GetIndexParameters().Length != 0) continue;
                object value = null;
                try { value = property.GetValue(obj, null); }
                catch (Exception) { value = null; }
                Scan(value, depth + 1, visited);
            }

            FieldInfo[] fields = type.GetFields(
                BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
            for (int i = 0; i < fields.Length; i++)
            {
                object value = null;
                try { value = fields[i].GetValue(obj); }
                catch (Exception) { value = null; }
                Scan(value, depth + 1, visited);
            }
        }

        private void Store(object candidate)
        {
            if (candidate == null) return;
            if (_input == null && candidate is IInputServiceV1) _input = (IInputServiceV1)candidate;
            if (_graphics == null && candidate is IGraphicsServiceV1) _graphics = (IGraphicsServiceV1)candidate;
            if (_checkpoint == null && candidate is ICheckpointServiceV1) _checkpoint = (ICheckpointServiceV1)candidate;
            if (_player == null && candidate is IPlayerServiceV1) _player = (IPlayerServiceV1)candidate;
            if (_frame == null && candidate is IFrameServiceV1) _frame = (IFrameServiceV1)candidate;
        }

        private static bool Present(object service)
        {
            return service != null;
        }

        private static string TypeName(object service)
        {
            return service == null ? "<null>" : service.GetType().FullName;
        }

        private void Log(string message)
        {
            try
            {
                if (_context != null && _context.LogSink != null)
                {
                    _context.LogSink.Write("RESFACADE " + message);
                }
            }
            catch (Exception)
            {
                // Logging must never fault a probe.
            }
            // Cross-AppDomain mirror channel: a managed log function
            // pointer created in the harness domain does not reliably
            // invoke back from a LoadBoundary child domain (the child
            // LogSinkProxy swallows the failure), so the harness also
            // points RESFACADE_LOG_PATH at a scratch file for the
            // LoadBoundary cases and reads the same lines from there.
            try
            {
                string path = Environment.GetEnvironmentVariable("RESFACADE_LOG_PATH");
                if (!string.IsNullOrEmpty(path))
                {
                    File.AppendAllText(path, "RESFACADE " + message + "\n");
                }
            }
            catch (Exception)
            {
                // Logging must never fault a probe.
            }
        }
    }
}
