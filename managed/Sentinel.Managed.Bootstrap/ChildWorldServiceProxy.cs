using System;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    internal sealed class ChildWorldServiceProxy : MarshalByRefObject, IWorldServiceV1,
        IEntityLifecycleServiceV1, IEntitySnapshotServiceV1, IEntityWorldServiceV1,
        IEntityColorsServiceV1, IViseWorldServiceV1, ILiveWorldProviderV1
    {
        private readonly ChildLoader _owner;
        private readonly IWorldServiceV1 _service;
        private ChildWorldServiceProxy _liveWorld;

        internal ChildWorldServiceProxy(ChildLoader owner, IWorldServiceV1 service)
        {
            _owner = owner;
            _service = service;
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallStatus GetLiveWorld(out IWorldServiceV1 service)
        {
            service = null;
            if (!_owner.TryBeginWorld()) return NativeCallStatus.BadState;
            try
            {
                ChildWorldServiceProxy existing = Volatile.Read(ref _liveWorld);
                if (existing != null)
                {
                    service = existing;
                    return NativeCallStatus.Ok;
                }
                ILiveWorldProviderV1 provider = _service as ILiveWorldProviderV1;
                if (provider == null) return NativeCallStatus.Unsupported;

                IWorldServiceV1 live;
                NativeCallStatus status = provider.GetLiveWorld(out live);
                if (status != NativeCallStatus.Ok)
                    return live == null && NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.BadState;
                if (object.ReferenceEquals(live, _service) || !(live is MarshalByRefObject)
                    || !(live is IEntityWorldServiceV1) || !(live is IEntityLifecycleServiceV1))
                    return NativeCallStatus.BadState;

                ChildWorldServiceProxy candidate = new ChildWorldServiceProxy(_owner, live);
                existing = Interlocked.CompareExchange(ref _liveWorld, candidate, null);
                if (existing != null && !object.ReferenceEquals(existing._service, live))
                    return NativeCallStatus.BadState;
                service = existing ?? candidate;
                return NativeCallStatus.Ok;
            }
            catch (Exception) { return NativeCallStatus.Fault; }
            finally { _owner.EndWorld(); }
        }

        public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
        {
            return Invoke(modelKey, delegate
            {
                return _service.RequestModel(modelKey, timeoutMilliseconds);
            });
        }

        public ModelReadinessV1 GetModelReadiness(ulong modelKey)
        {
            if (!_owner.TryBeginWorld())
            {
                return new ModelReadinessV1(modelKey, false, NativeCallStatus.BadState);
            }
            try
            {
                return _service == null
                    ? new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported)
                    : _service.GetModelReadiness(modelKey);
            }
            catch (Exception)
            {
                return new ModelReadinessV1(modelKey, false, NativeCallStatus.Fault);
            }
            finally
            {
                _owner.EndWorld();
            }
        }

        public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
            float headingDegrees, uint timeoutMilliseconds)
        {
            return Invoke(modelKey, delegate
            {
                return _service.SpawnPed(modelKey, position, headingDegrees, timeoutMilliseconds);
            });
        }

        public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
            float headingDegrees, uint timeoutMilliseconds)
        {
            return Invoke(modelKey, delegate
            {
                return _service.SpawnVehicle(modelKey, position, headingDegrees, timeoutMilliseconds);
            });
        }

        public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
        {
            return Invoke(0, delegate { return _service.Poll(ownerGeneration, requestId); });
        }

        public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
        {
            return Invoke(0, delegate { return _service.Cancel(ownerGeneration, requestId); });
        }

        public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
            uint timeoutMilliseconds)
        {
            if (!_owner.TryBeginWorld())
            {
                return NativeCallStatus.BadState;
            }
            try
            {
                IEntityLifecycleServiceV1 lifecycle = _service as IEntityLifecycleServiceV1;
                if (lifecycle == null)
                {
                    return NativeCallStatus.Unsupported;
                }
                NativeCallStatus status = lifecycle.DeleteEntity(entityGeneration,
                    entityIssuance, timeoutMilliseconds);
                return NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.BadState;
            }
            catch (Exception)
            {
                return NativeCallStatus.Fault;
            }
            finally
            {
                _owner.EndWorld();
            }
        }

        public EntitySnapshotV1 GetEntitySnapshot(ulong entityGeneration, ulong entityIssuance)
        {
            if (!_owner.TryBeginWorld())
            {
                return new EntitySnapshotV1(entityGeneration, entityIssuance,
                    NativeCallStatus.BadState);
            }
            try
            {
                IEntitySnapshotServiceV1 snapshotService = _service as IEntitySnapshotServiceV1;
                if (snapshotService == null)
                {
                    return new EntitySnapshotV1(entityGeneration, entityIssuance,
                        NativeCallStatus.Unsupported);
                }
                EntitySnapshotV1 result = snapshotService.GetEntitySnapshot(
                    entityGeneration, entityIssuance);
                return NativeCallStatusInfo.IsKnown(result.Status)
                    ? result
                    : new EntitySnapshotV1(entityGeneration, entityIssuance,
                        NativeCallStatus.BadState);
            }
            catch (Exception)
            {
                return new EntitySnapshotV1(entityGeneration, entityIssuance,
                    NativeCallStatus.Fault);
            }
            finally
            {
                _owner.EndWorld();
            }
        }

        public EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance)
        {
            if (!_owner.TryBeginWorld())
            {
                return StateFailure(entityGeneration, entityIssuance, NativeCallStatus.BadState);
            }
            try
            {
                IEntityWorldServiceV1 entityService = _service as IEntityWorldServiceV1;
                if (entityService == null)
                {
                    return StateFailure(entityGeneration, entityIssuance,
                        NativeCallStatus.Unsupported);
                }
                EntityStateV1 result = entityService.GetEntityState(entityGeneration,
                    entityIssuance);
                return result != null && result.Version == 1
                    && NativeCallStatusInfo.IsKnown(result.Snapshot.Status)
                    && result.RelatedVehicles != null && result.Occupants != null
                    && result.RelatedVehicles.Length <= 1
                    && result.Occupants.Length <= EntityQueryV1.MaximumEntities
                    ? result
                    : StateFailure(entityGeneration, entityIssuance, NativeCallStatus.BadState);
            }
            catch (Exception)
            {
                return StateFailure(entityGeneration, entityIssuance, NativeCallStatus.Fault);
            }
            finally
            {
                _owner.EndWorld();
            }
        }

        public EntityQueryV1 GetEntities(EntityKindV1 kind)
        {
            if (!_owner.TryBeginWorld())
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            try
            {
                IEntityWorldServiceV1 entityService = _service as IEntityWorldServiceV1;
                if (entityService == null)
                {
                    return QueryFailure(NativeCallStatus.Unsupported);
                }
                return ValidateQuery(entityService.GetEntities(kind));
            }
            catch (Exception)
            {
                return QueryFailure(NativeCallStatus.Fault);
            }
            finally
            {
                _owner.EndWorld();
            }
        }

        public EntityQueryV1 GetPlayerEntities()
        {
            if (!_owner.TryBeginWorld())
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            try
            {
                IEntityWorldServiceV1 entityService = _service as IEntityWorldServiceV1;
                if (entityService == null)
                {
                    return QueryFailure(NativeCallStatus.Unsupported);
                }
                return ValidateQuery(entityService.GetPlayerEntities());
            }
            catch (Exception)
            {
                return QueryFailure(NativeCallStatus.Fault);
            }
            finally
            {
                _owner.EndWorld();
            }
        }

        public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
        {
            if (!_owner.TryBeginWorld())
            {
                return NativeCallStatus.BadState;
            }
            try
            {
                IEntityWorldServiceV1 entityService = _service as IEntityWorldServiceV1;
                if (entityService == null)
                {
                    return NativeCallStatus.Unsupported;
                }
                NativeCallStatus status = entityService.MutateEntity(mutation);
                return NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.BadState;
            }
            catch (Exception)
            {
                return NativeCallStatus.Fault;
            }
            finally
            {
                _owner.EndWorld();
            }
        }

        private static EntityStateV1 StateFailure(ulong entityGeneration, ulong entityIssuance,
            NativeCallStatus status)
        {
            return new EntityStateV1
            {
                Snapshot = new EntitySnapshotV1(entityGeneration, entityIssuance, status)
            };
        }

        public NativeCallStatus SetColors(ulong entityGeneration, ulong entityIssuance,
            uint primaryColor, uint secondaryColor)
        {
            if (!_owner.TryBeginWorld()) return NativeCallStatus.BadState;
            try
            {
                IEntityColorsServiceV1 colors = _service as IEntityColorsServiceV1;
                if (colors == null) return NativeCallStatus.Unsupported;
                NativeCallStatus status = colors.SetColors(entityGeneration, entityIssuance,
                    primaryColor, secondaryColor);
                return NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.BadState;
            }
            catch (Exception) { return NativeCallStatus.Fault; }
            finally { _owner.EndWorld(); }
        }

        public bool IsViseMode
        {
            get
            {
                if (!_owner.TryBeginWorld()) return false;
                try
                {
                    IViseWorldServiceV1 vise = _service as IViseWorldServiceV1;
                    return vise != null && vise.IsViseMode;
                }
                catch (Exception) { return false; }
                finally { _owner.EndWorld(); }
            }
        }

        public NativeCallStatus VerifyPlayerPedHeading(ulong entityGeneration, ulong entityIssuance)
        {
            if (!_owner.TryBeginWorld()) return NativeCallStatus.BadState;
            try
            {
                IViseWorldServiceV1 vise = _service as IViseWorldServiceV1;
                if (vise == null) return NativeCallStatus.Unsupported;
                NativeCallStatus status = vise.VerifyPlayerPedHeading(entityGeneration, entityIssuance);
                return NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.BadState;
            }
            catch (Exception) { return NativeCallStatus.Fault; }
            finally { _owner.EndWorld(); }
        }

        private static EntityQueryV1 QueryFailure(NativeCallStatus status)
        {
            return new EntityQueryV1(status, new EntitySnapshotV1[0]);
        }

        private static EntityQueryV1 ValidateQuery(EntityQueryV1 result)
        {
            // A null Entities array is malformed, never a successful empty
            // result: normalizing it would invent an observation (for
            // example "no such entities") the service did not make.
            if (result == null || result.Version != 1 || result.Entities == null
                || result.Entities.Length > EntityQueryV1.MaximumEntities
                || !NativeCallStatusInfo.IsKnown(result.Status))
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            return result;
        }

        private WorldRequestV1 Invoke(ulong modelKey, Func<WorldRequestV1> operation)
        {
            if (!_owner.TryBeginWorld())
            {
                return WorldServiceProxy.Failure(modelKey, NativeCallStatus.BadState);
            }
            try
            {
                return _service == null
                    ? WorldServiceProxy.Failure(modelKey, NativeCallStatus.Unsupported)
                    : operation();
            }
            catch (Exception)
            {
                return WorldServiceProxy.Failure(modelKey, NativeCallStatus.Fault, true);
            }
            finally
            {
                _owner.EndWorld();
            }
        }
    }
}
