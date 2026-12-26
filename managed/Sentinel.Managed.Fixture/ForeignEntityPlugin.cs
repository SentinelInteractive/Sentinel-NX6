using System;
using System.Globalization;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Fixture
{
    public sealed class ForeignEntityPlugin : IManagedProgramV1
    {
        private const ulong ModelKey = 0xEEEEEEEEEEEEEEEEUL;
        private const uint TimeoutMilliseconds = 5000;
        private const uint FlagAction = 16777216;

        private PluginContextV1 _context;
        private WorldRequestV1 _request;
        private bool _submitted;
        private bool _readyLogged;
        private bool _actionDone;
        private bool _hasIssuedEntity;
        private ulong _generation;
        private ulong _issuance;
        private ulong _tickCount;

        public ForeignEntityPlugin()
        {
        }

        public void OnLoad(PluginContextV1 context)
        {
            _context = context;
        }

        public StepResultV1 OnTick(TickV1 tick)
        {
            _tickCount++;

            if (_context != null && _context.WorldService != null)
            {
                if (!_submitted)
                {
                    _request = _context.WorldService.SpawnPed(
                        ModelKey,
                        new WorldPositionV1(1.5f, 2.5f, 3.5f),
                        90f,
                        TimeoutMilliseconds);
                    _submitted = true;
                    ObserveReady();
                }
                else if (!_readyLogged)
                {
                    _request = _context.WorldService.Poll(
                        _request.OwnerGeneration, _request.RequestId);
                    ObserveReady();
                }

                if (_readyLogged && !_actionDone && (tick.Flags & FlagAction) != 0)
                {
                    RunForeignProbes();
                }
            }

            return new StepResultV1(0, _tickCount);
        }

        public void OnUnload()
        {
            if (_hasIssuedEntity && _context != null && _context.WorldService != null)
            {
                IEntityLifecycleServiceV1 lifecycle =
                    _context.WorldService as IEntityLifecycleServiceV1;
                if (lifecycle != null)
                {
                    NativeCallStatus status = lifecycle.DeleteEntity(
                        _generation, _issuance, TimeoutMilliseconds);
                    TryLog(string.Format(
                        CultureInfo.InvariantCulture,
                        "fixture foreign_entity closing_delete status={0} generation={1} issuance={2}",
                        (int)status, _generation, _issuance));
                }
            }
        }

        private void ObserveReady()
        {
            if (_readyLogged || _request.State != RequestStateV1.Ready)
            {
                return;
            }

            _generation = _request.EntityGeneration;
            _issuance = _request.EntityIssuance;
            _hasIssuedEntity = _generation != 0 && _issuance != 0;
            _readyLogged = true;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture foreign_entity ready state={0} status={1} issued={2} generation={3} issuance={4}",
                _request.State, (int)_request.Status, _hasIssuedEntity,
                _generation, _issuance));
        }

        private void RunForeignProbes()
        {
            IEntityLifecycleServiceV1 lifecycle =
                _context.WorldService as IEntityLifecycleServiceV1;
            if (lifecycle == null)
            {
                return;
            }

            ulong foreignGeneration = NextNonZero(_generation);
            NativeCallStatus foreignGenerationStatus = lifecycle.DeleteEntity(
                foreignGeneration, _issuance, TimeoutMilliseconds);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture foreign_entity foreign_generation status={0} generation={1} issuance={2} actualGeneration={3} actualIssuance={4}",
                (int)foreignGenerationStatus, foreignGeneration, _issuance,
                _generation, _issuance));

            ulong foreignIssuance = NextNonZero(_issuance);
            NativeCallStatus foreignIssuanceStatus = lifecycle.DeleteEntity(
                _generation, foreignIssuance, TimeoutMilliseconds);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture foreign_entity foreign_issuance status={0} generation={1} issuance={2} actualGeneration={3} actualIssuance={4}",
                (int)foreignIssuanceStatus, _generation, foreignIssuance,
                _generation, _issuance));

            NativeCallStatus deleteStatus = lifecycle.DeleteEntity(
                _generation, _issuance, TimeoutMilliseconds);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture foreign_entity delete status={0} generation={1} issuance={2}",
                (int)deleteStatus, _generation, _issuance));

            NativeCallStatus replayStatus = lifecycle.DeleteEntity(
                _generation, _issuance, TimeoutMilliseconds);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture foreign_entity replay status={0} generation={1} issuance={2}",
                (int)replayStatus, _generation, _issuance));

            _actionDone = true;
        }

        private static ulong NextNonZero(ulong value)
        {
            ulong next = unchecked(value + 1);
            return next != 0 ? next : 1;
        }

        private void TryLog(string message)
        {
            try
            {
                if (_context != null && _context.LogSink != null)
                {
                    _context.LogSink.Write(message);
                }
            }
            catch
            {
                // Logging must not change the step result or unload outcome.
            }
        }
    }
}
