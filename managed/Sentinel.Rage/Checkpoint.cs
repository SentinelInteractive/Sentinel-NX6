using System;
using System.Drawing;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Rage
{
    /// <summary>
    /// A host checkpoint record created, updated and deleted through
    /// the bound checkpoint service. Construction registers one
    /// bounded desired-state record with the host (at most 128
    /// accepted registrations) and keeps a copied local snapshot of
    /// its fields; acceptance means the host store took the record,
    /// not that anything has been drawn and not that a title
    /// checkpoint exists. Property setters are serialized full-record
    /// update transactions (fresh snapshot, service call, full local
    /// assignment) under a dedicated mutation gate shared with
    /// Delete, so host and local copy cannot diverge through
    /// interleaved or reentrant mutations (reentry on the same
    /// thread is refused with WouldDeadlock). No visual effect is
    /// produced by this facade: an effect is drawn or destroyed
    /// solely when the host flushes its records on a real
    /// post-present pass, which first requires an explicitly
    /// supplied projector/camera source. Where no projector is
    /// installed the host refuses creation with Unsupported rather
    /// than fabricating a projection. Without a checkpoint service
    /// construction is Unsupported and no record is created.
    /// </summary>
    public sealed class Checkpoint
    {
        private static readonly Color DefaultColor = Color.FromArgb(255, 255, 0, 0);
        private static readonly Vector3 DefaultDirection = new Vector3(0f, 0f, 1f);

        private readonly object _gate = new object();
        private readonly object _mutationGate = new object();
        private int _mutationOwnerThreadId;
        private ICheckpointServiceV1 _service;
        private ulong _id;
        private CheckpointRecordV1 _cache;
        private bool _deleted;

        public Checkpoint(Vector3 position, float radius)
            : this(position, radius, DefaultColor, DefaultDirection, string.Empty)
        {
        }

        public Checkpoint(Vector3 position, float radius, Color color, Vector3 direction)
            : this(position, radius, color, direction, string.Empty)
        {
        }

        public Checkpoint(Vector3 position, float radius, Color color,
            Vector3 direction, string name)
        {
            const string operation = "Checkpoint.Create";
            ValidatePosition(position, operation);
            ValidateRadius(radius, operation);
            ValidateDirection(direction, operation);
            string normalizedName = name == null ? string.Empty : name;
            if (normalizedName.Length > CheckpointContractV1.MaximumNameLength)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Checkpoint name exceeds the maximum length.");
            }
            CheckpointRecordV1 record = new CheckpointRecordV1(
                position.X, position.Y, position.Z, radius, color.ToArgb(),
                direction.X, direction.Y, direction.Z, normalizedName);
            ICheckpointServiceV1 service = LocalCompatibility.RequireService<ICheckpointServiceV1>(
                operation,
                "No checkpoint service is installed; no checkpoint record was created.");
            ulong checkpointId;
            string reason;
            NativeCallStatus status = service.CreateCheckpoint(record, out checkpointId, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            if (checkpointId == 0UL)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                    "The host reported success without assigning a checkpoint id.");
            }
            _service = service;
            _id = checkpointId;
            _cache = record;
            _cache.Id = checkpointId;
            _cache.Name = normalizedName;
            _deleted = false;
        }

        /// <summary>The host-assigned checkpoint id (never 0 for a live instance).</summary>
        public ulong Id
        {
            get { return _id; }
        }

        public Vector3 Position
        {
            get
            {
                CheckpointRecordV1 snapshot = Snapshot();
                return new Vector3(snapshot.PositionX, snapshot.PositionY, snapshot.PositionZ);
            }
            set
            {
                const string operation = "Checkpoint.Position";
                ValidatePosition(value, operation);
                Vector3 newPosition = value;
                ApplyMutation(operation, delegate(CheckpointRecordV1 current)
                {
                    current.PositionX = newPosition.X;
                    current.PositionY = newPosition.Y;
                    current.PositionZ = newPosition.Z;
                    return current;
                });
            }
        }

        public float Radius
        {
            get { return Snapshot().Radius; }
            set
            {
                const string operation = "Checkpoint.Radius";
                ValidateRadius(value, operation);
                float newRadius = value;
                ApplyMutation(operation, delegate(CheckpointRecordV1 current)
                {
                    current.Radius = newRadius;
                    return current;
                });
            }
        }

        public Color Color
        {
            get { return Color.FromArgb(Snapshot().Argb); }
            set
            {
                const string operation = "Checkpoint.Color";
                int newArgb = value.ToArgb();
                ApplyMutation(operation, delegate(CheckpointRecordV1 current)
                {
                    current.Argb = newArgb;
                    return current;
                });
            }
        }

        public Vector3 Direction
        {
            get
            {
                CheckpointRecordV1 snapshot = Snapshot();
                return new Vector3(snapshot.DirectionX, snapshot.DirectionY, snapshot.DirectionZ);
            }
            set
            {
                const string operation = "Checkpoint.Direction";
                ValidateDirection(value, operation);
                Vector3 newDirection = value;
                ApplyMutation(operation, delegate(CheckpointRecordV1 current)
                {
                    current.DirectionX = newDirection.X;
                    current.DirectionY = newDirection.Y;
                    current.DirectionZ = newDirection.Z;
                    return current;
                });
            }
        }

        public string Name
        {
            get
            {
                string name = Snapshot().Name;
                return name == null ? string.Empty : name;
            }
            set
            {
                const string operation = "Checkpoint.Name";
                string normalizedName = value == null ? string.Empty : value;
                if (normalizedName.Length > CheckpointContractV1.MaximumNameLength)
                {
                    throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                        "Checkpoint name exceeds the maximum length.");
                }
                string newName = normalizedName;
                ApplyMutation(operation, delegate(CheckpointRecordV1 current)
                {
                    current.Name = newName;
                    return current;
                });
            }
        }

        /// <summary>
        /// Deletes the accepted host registration. The visual effect
        /// disappears on the host's next flush; nothing is redrawn or
        /// undrawn here. Shares the mutation gate with property
        /// updates, so a delete cannot interleave with an in-flight
        /// update transaction. Deleting an already deleted
        /// checkpoint is NotFound.
        /// </summary>
        public void Delete()
        {
            const string operation = "Checkpoint.Delete";
            EnterMutation(operation);
            try
            {
                lock (_gate)
                {
                    if (_deleted)
                    {
                        throw LocalCompatibility.Failure(NativeCallStatus.NotFound, operation,
                            "Checkpoint has already been deleted.");
                    }
                }
                string reason;
                NativeCallStatus status = _service.DeleteCheckpoint(_id, out reason);
                try
                {
                    LocalCompatibility.CheckStatus(status, operation, reason);
                }
                catch (Native.NativeCallException ex)
                {
                    if (ex.Status == NativeCallStatus.NotFound)
                    {
                        lock (_gate) { _deleted = true; }
                    }
                    throw;
                }
                lock (_gate) { _deleted = true; }
            }
            finally
            {
                ExitMutation();
            }
        }

        /// <summary>
        /// Asks the host record store whether this checkpoint's
        /// accepted registration is still present. This is not proof
        /// that any visual effect is currently drawn or that a title
        /// checkpoint exists.
        /// </summary>
        public bool Exists()
        {
            bool exists;
            string reason;
            NativeCallStatus status = _service.Exists(_id, out exists, out reason);
            LocalCompatibility.CheckStatus(status, "Checkpoint.Exists", reason);
            return exists;
        }

        /// <summary>
        /// True when the given world position lies within Radius of
        /// this checkpoint's centre, using the copied local snapshot.
        /// A deleted checkpoint contains no position.
        /// </summary>
        public bool IsInRange(Vector3 position)
        {
            const string operation = "Checkpoint.IsInRange";
            ValidatePosition(position, operation);
            CheckpointRecordV1 snapshot;
            bool deleted;
            lock (_gate)
            {
                snapshot = _cache;
                deleted = _deleted;
            }
            if (deleted)
            {
                return false;
            }
            double dx = (double)position.X - snapshot.PositionX;
            double dy = (double)position.Y - snapshot.PositionY;
            double dz = (double)position.Z - snapshot.PositionZ;
            double radius = snapshot.Radius;
            return dx * dx + dy * dy + dz * dz <= radius * radius;
        }

        /// <summary>
        /// True when the vector from this checkpoint's centre to the
        /// given world position points along Direction (a strictly
        /// positive dot product). The centre itself and a deleted
        /// checkpoint are never in direction.
        /// </summary>
        public bool IsInDirection(Vector3 position)
        {
            const string operation = "Checkpoint.IsInDirection";
            ValidatePosition(position, operation);
            CheckpointRecordV1 snapshot;
            bool deleted;
            lock (_gate)
            {
                snapshot = _cache;
                deleted = _deleted;
            }
            if (deleted)
            {
                return false;
            }
            double dx = (double)position.X - snapshot.PositionX;
            double dy = (double)position.Y - snapshot.PositionY;
            double dz = (double)position.Z - snapshot.PositionZ;
            if (dx == 0.0 && dy == 0.0 && dz == 0.0)
            {
                return false;
            }
            double dot = dx * snapshot.DirectionX + dy * snapshot.DirectionY + dz * snapshot.DirectionZ;
            return dot > 0.0;
        }

        private CheckpointRecordV1 Snapshot()
        {
            lock (_gate)
            {
                return _cache;
            }
        }

        // One serialized mutation transaction: the dedicated gate is
        // held across fresh-snapshot -> service call -> full local
        // assignment, so two concurrent setters can never snapshot
        // the same old record and then commit divergent host/cache
        // states. Monitor is reentrant, so same-thread reentry (for
        // example a service callback mutating this checkpoint) is
        // detected through the owner thread id and refused with
        // WouldDeadlock instead of letting the outer transaction
        // overwrite the inner one with a stale snapshot. The refusal
        // is thrown before the gate is (re)entered, so the outer
        // transaction still owns the gate and releases it exactly
        // once in its finally block.
        private void EnterMutation(string operation)
        {
            int currentThreadId = Thread.CurrentThread.ManagedThreadId;
            lock (_gate)
            {
                if (_mutationOwnerThreadId == currentThreadId)
                {
                    throw LocalCompatibility.Failure(NativeCallStatus.WouldDeadlock, operation,
                        "Reentrant checkpoint mutation on the same thread is not allowed.");
                }
            }
            Monitor.Enter(_mutationGate);
            lock (_gate)
            {
                _mutationOwnerThreadId = currentThreadId;
            }
        }

        private void ExitMutation()
        {
            lock (_gate)
            {
                _mutationOwnerThreadId = 0;
            }
            Monitor.Exit(_mutationGate);
        }

        private void ApplyMutation(string operation, Func<CheckpointRecordV1, CheckpointRecordV1> mutate)
        {
            EnterMutation(operation);
            try
            {
                CheckpointRecordV1 updated;
                lock (_gate)
                {
                    if (_deleted)
                    {
                        throw LocalCompatibility.Failure(NativeCallStatus.NotFound, operation,
                            "Checkpoint has been deleted.");
                    }
                    updated = mutate(_cache);
                }
                string reason;
                NativeCallStatus status = _service.UpdateCheckpoint(updated, out reason);
                LocalCompatibility.CheckStatus(status, operation, reason);
                lock (_gate)
                {
                    if (_deleted)
                    {
                        throw LocalCompatibility.Failure(NativeCallStatus.NotFound, operation,
                            "Checkpoint has been deleted.");
                    }
                    _cache = updated;
                }
            }
            finally
            {
                ExitMutation();
            }
        }

        private static void ValidatePosition(Vector3 position, string operation)
        {
            if (!Finite(position.X) || !Finite(position.Y) || !Finite(position.Z))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Checkpoint position must be finite.");
            }
        }

        private static void ValidateRadius(float radius, string operation)
        {
            if (!Finite(radius) || radius <= 0f || radius > CheckpointContractV1.MaximumRadius)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Checkpoint radius is out of range.");
            }
        }

        private static void ValidateDirection(Vector3 direction, string operation)
        {
            if (!Finite(direction.X) || !Finite(direction.Y) || !Finite(direction.Z))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Checkpoint direction must be finite.");
            }
            if (direction.X == 0f && direction.Y == 0f && direction.Z == 0f)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Checkpoint direction must not be zero.");
            }
        }

        private static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }
    }
}
