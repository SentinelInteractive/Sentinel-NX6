// Standalone source group: this file + all Sentinel.Rage sources, PluginApi sources and Contract reference.
// Static binding is exercised through the real IManagedProgramV1 adapters.
using System;
using System.Collections.Generic;
using System.Reflection;
using Rage;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Tests
{
    public sealed class EntityExtensionsTests
    {
        private static readonly ModelKey TestModel = new ModelKey(0xFEDCBA9876543210UL);
        private static int _assertions;

        public static int Main()
        {
            _assertions = 0;
            KeyValuePair<string, Action>[] tests = {
                T("FirstOrDefaultReturnsFirstAndHonorsPredicate", FirstOrDefaultReturnsFirstAndHonorsPredicate),
                T("FirstOrDefaultRejectsNullSourceAndPredicate", FirstOrDefaultRejectsNullSourceAndPredicate),
                T("GetClosestPedUsesObservedPositionsNotSpawnMetadata", GetClosestPedUsesObservedPositionsNotSpawnMetadata),
                T("GetClosestVehicleAndObjectUseObservedPositions", GetClosestVehicleAndObjectUseObservedPositions),
                T("GetClosestSkipsNullEntriesPreservesFirstTieAndEmptyReturnsNull", GetClosestSkipsNullEntriesPreservesFirstTieAndEmptyReturnsNull),
                T("GetClosestValidatesArguments", GetClosestValidatesArguments),
                T("GetClosestRefusesAbsentSnapshotsWithoutSpawnFallback", GetClosestRefusesAbsentSnapshotsWithoutSpawnFallback),
                T("EnumeratingGetClosestPreservesUnsupported", EnumeratingGetClosestPreservesUnsupported)
            };
            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                int assertionsBefore = _assertions;
                try
                {
                    test.Value();
                    System.Console.WriteLine("PASS " + test.Key + " ASSERTIONS=" + (_assertions - assertionsBefore));
                }
                catch (Exception ex)
                {
                    failures++;
                    System.Console.WriteLine("FAIL " + test.Key + " ASSERTIONS=" + (_assertions - assertionsBefore)
                        + ": " + ex.Message);
                    System.Console.Error.WriteLine(ex);
                }
            }
            System.Console.WriteLine("TESTS=" + tests.Length + " PASSED=" + (tests.Length - failures)
                + " FAILURES=" + failures + " ASSERTIONS=" + _assertions);
            System.Console.WriteLine(failures == 0 ? "ALL PASS" : "FAILURES=" + failures);
            return failures == 0 ? 0 : 1;
        }

        private static void FirstOrDefaultReturnsFirstAndHonorsPredicate()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Ped ped1 = ReadyPedAt(0f, 0f, 0f);
                Rage.Ped ped2 = ReadyPedAt(5f, 0f, 0f);
                Rage.Ped ped3 = ReadyPedAt(9f, 0f, 0f);
                Rage.Ped[] peds = { ped1, ped2, ped3 };
                Assert(object.ReferenceEquals(peds.FirstOrDefault(), ped1),
                    "Ped FirstOrDefault did not return the first entry");
                int evaluated = 0;
                Rage.Ped found = peds.FirstOrDefault(delegate(Rage.Ped candidate)
                {
                    evaluated++;
                    return object.ReferenceEquals(candidate, ped2);
                });
                Assert(object.ReferenceEquals(found, ped2) && evaluated == 2,
                    "Ped FirstOrDefault predicate did not stop at the first match in order");
                Assert(peds.FirstOrDefault(delegate(Rage.Ped candidate) { return false; }) == null,
                    "Ped FirstOrDefault returned an entry for a predicate that matched nothing");
                Assert(new Rage.Ped[0].FirstOrDefault() == null,
                    "Ped FirstOrDefault returned an entry for an empty array");
                Assert(new Rage.Ped[0].FirstOrDefault(delegate(Rage.Ped candidate) { return true; }) == null,
                    "Ped FirstOrDefault predicate returned an entry for an empty array");
                Rage.Ped[] leadingNull = { null, ped1 };
                Assert(leadingNull.FirstOrDefault() == null,
                    "Ped FirstOrDefault did not return the literal first entry");

                Rage.Vehicle vehicle1 = ReadyVehicleAt(1f, 0f, 0f);
                Rage.Vehicle vehicle2 = ReadyVehicleAt(2f, 0f, 0f);
                Rage.Vehicle[] vehicles = { vehicle1, vehicle2 };
                Assert(object.ReferenceEquals(vehicles.FirstOrDefault(), vehicle1),
                    "Vehicle FirstOrDefault did not return the first entry");
                Assert(object.ReferenceEquals(vehicles.FirstOrDefault(
                    delegate(Rage.Vehicle candidate) { return object.ReferenceEquals(candidate, vehicle2); }), vehicle2),
                    "Vehicle FirstOrDefault predicate did not return the matching entry");
                Assert(new Rage.Vehicle[0].FirstOrDefault() == null,
                    "Vehicle FirstOrDefault returned an entry for an empty array");

                Rage.Entity[] entities = { ped1, vehicle1 };
                Assert(object.ReferenceEquals(entities.FirstOrDefault(), ped1),
                    "generic FirstOrDefault did not return the first entity");
                Assert(object.ReferenceEquals(entities.FirstOrDefault(
                    delegate(Rage.Entity candidate) { return candidate is Rage.Vehicle; }), vehicle1),
                    "generic FirstOrDefault predicate did not return the matching entity");
                Assert(object.ReferenceEquals(Rage.Extensions.FirstOrDefault<Rage.Ped>(peds), ped1),
                    "explicit generic FirstOrDefault did not return the first ped");
                Assert(object.ReferenceEquals(Rage.Extensions.FirstOrDefault<Rage.Vehicle>(vehicles,
                    delegate(Rage.Vehicle candidate) { return object.ReferenceEquals(candidate, vehicle2); }), vehicle2),
                    "explicit generic Vehicle FirstOrDefault predicate lost its match");
            });
        }

        private static void FirstOrDefaultRejectsNullSourceAndPredicate()
        {
            Rage.Ped[] nullPeds = null;
            AssertArgumentNull(delegate { GC.KeepAlive(nullPeds.FirstOrDefault()); },
                "source", "Ped FirstOrDefault null source");
            Rage.Vehicle[] nullVehicles = null;
            AssertArgumentNull(delegate { GC.KeepAlive(nullVehicles.FirstOrDefault()); },
                "source", "Vehicle FirstOrDefault null source");
            Rage.Entity[] nullEntities = null;
            AssertArgumentNull(delegate { GC.KeepAlive(Rage.Extensions.FirstOrDefault<Rage.Entity>(nullEntities)); },
                "source", "generic FirstOrDefault null source");

            Rage.Ped[] peds = new Rage.Ped[0];
            AssertArgumentNull(delegate { GC.KeepAlive(peds.FirstOrDefault((Func<Rage.Ped, bool>)null)); },
                "predicate", "Ped FirstOrDefault null predicate");
            Rage.Vehicle[] vehicles = new Rage.Vehicle[0];
            AssertArgumentNull(delegate { GC.KeepAlive(vehicles.FirstOrDefault((Func<Rage.Vehicle, bool>)null)); },
                "predicate", "Vehicle FirstOrDefault null predicate");
            Rage.Entity[] entities = new Rage.Entity[0];
            AssertArgumentNull(delegate
            {
                GC.KeepAlive(Rage.Extensions.FirstOrDefault<Rage.Entity>(entities, (Func<Rage.Entity, bool>)null));
            }, "predicate", "generic FirstOrDefault null predicate");
        }

        private static void GetClosestPedUsesObservedPositionsNotSpawnMetadata()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Ped spawnNearObservedFar = ReadyPedAt(1f, 0f, 0f);
                fake.SetObserved(spawnNearObservedFar, EntityKindV1.Ped, 50f, 0f, 0f);
                Rage.Ped spawnFarObservedNear = ReadyPedAt(100f, 0f, 0f);
                fake.SetObserved(spawnFarObservedNear, EntityKindV1.Ped, 2f, 0f, 0f);
                Rage.Ped mid = ReadyPedAt(10f, 0f, 0f);
                Rage.Ped[] candidates = { spawnNearObservedFar, spawnFarObservedNear, mid };

                int calls = fake.SnapshotCalls;
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(candidates, new Rage.Vector3(0f, 0f, 0f)), spawnFarObservedNear),
                    "closest ped followed spawn metadata instead of the observed Position");
                Assert(fake.SnapshotCalls - calls == 3,
                    "closest ped did not read each candidate Position exactly once");
                Assert(spawnFarObservedNear.SpawnSnapshot.Position.X == 100f
                    && spawnFarObservedNear.Position.X == 2f
                    && spawnNearObservedFar.SpawnSnapshot.Position.X == 1f
                    && spawnNearObservedFar.Position.X == 50f,
                    "observed Position fixture was confused with spawn submission metadata");

                calls = fake.SnapshotCalls;
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(candidates, new WorldPosition(0f, 0f, 0f)), spawnFarObservedNear),
                    "WorldPosition closest ped followed spawn metadata");
                Assert(fake.SnapshotCalls - calls == 3,
                    "WorldPosition closest ped skipped a candidate Position read");

                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(candidates, new Rage.Vector3(0f, 0f, 0f), 5f), spawnFarObservedNear),
                    "Vector3 maxDistance excluded the nearest observed ped");
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(candidates, new Rage.Vector3(0f, 0f, 0f), 2f), spawnFarObservedNear),
                    "a ped exactly at maxDistance was excluded");
                Assert(Rage.Entities.GetClosestPed(candidates, new Rage.Vector3(0f, 0f, 0f), 1.5f) == null,
                    "a ped beyond maxDistance was returned");
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(candidates, new WorldPosition(0f, 0f, 0f), 5f), spawnFarObservedNear),
                    "WorldPosition maxDistance excluded the nearest observed ped");
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(candidates, new Rage.Vector3(49f, 0f, 0f)), spawnNearObservedFar),
                    "closest ped did not follow observed positions for a moved query");
            });
        }

        private static void GetClosestVehicleAndObjectUseObservedPositions()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Vehicle axisSix = ReadyVehicleAt(100f, 0f, 0f);
                fake.SetObserved(axisSix, EntityKindV1.Vehicle, 6f, 0f, 0f);
                Rage.Vehicle threeFour = ReadyVehicleAt(0f, 100f, 0f);
                fake.SetObserved(threeFour, EntityKindV1.Vehicle, 3f, 4f, 0f);
                Rage.Vehicle above = ReadyVehicleAt(0f, 0f, 100f);
                fake.SetObserved(above, EntityKindV1.Vehicle, 0f, 0f, 6f);
                Rage.Vehicle[] vehicles = { axisSix, threeFour, above };

                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestVehicle(vehicles, new Rage.Vector3(0f, 0f, 0f)), threeFour),
                    "closest vehicle was not Euclidean: (3,4,0) has distance 5, (6,0,0) has distance 6");
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestVehicle(vehicles, new WorldPosition(0f, 0f, 0f), 5f), threeFour),
                    "WorldPosition closest vehicle excluded the vehicle exactly at maxDistance");
                Assert(Rage.Entities.GetClosestVehicle(vehicles, new WorldPosition(0f, 0f, 0f), 4.5f) == null,
                    "closest vehicle returned a vehicle beyond maxDistance");
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestVehicle(vehicles, new Rage.Vector3(0f, 0f, 5f)), above),
                    "closest vehicle did not use the Z component of observed positions");

                Rage.Vehicle closestVehicleObject = Rage.Entities.GetClosestObject(vehicles, new Rage.Vector3(0f, 0f, 0f));
                Assert(object.ReferenceEquals(closestVehicleObject, threeFour),
                    "generic closest object did not infer the vehicle array element type");
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestObject<Rage.Vehicle>(vehicles, new WorldPosition(0f, 0f, 0f)), threeFour),
                    "explicit generic closest object lost its vehicle match");

                Rage.Ped observedNear = ReadyPedAt(50f, 50f, 50f);
                fake.SetObserved(observedNear, EntityKindV1.Ped, 0f, 0f, 2f);
                Rage.Entity[] mixed = { axisSix, observedNear, threeFour };
                Rage.Entity closestObject = Rage.Entities.GetClosestObject(mixed, new Rage.Vector3(0f, 0f, 0f));
                Assert(object.ReferenceEquals(closestObject, observedNear),
                    "baseline closest object did not search Entity wrappers by observed Position");
                Assert(Rage.Entities.GetClosestObject(mixed, new WorldPosition(0f, 0f, 0f), 1f) == null,
                    "baseline closest object returned an entity beyond maxDistance");
            });
        }

        private static void GetClosestSkipsNullEntriesPreservesFirstTieAndEmptyReturnsNull()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Assert(Rage.Entities.GetClosestPed(new Rage.Ped[0], new Rage.Vector3(0f, 0f, 0f)) == null,
                    "empty ped candidates did not return null");
                Assert(Rage.Entities.GetClosestVehicle(new Rage.Vehicle[0], new WorldPosition(0f, 0f, 0f)) == null,
                    "empty vehicle candidates did not return null");
                Assert(Rage.Entities.GetClosestObject(new Rage.Entity[0], new Rage.Vector3(0f, 0f, 0f)) == null,
                    "empty entity candidates did not return null");
                Assert(Rage.Entities.GetClosestObject<Rage.Vehicle>(new Rage.Vehicle[0], new WorldPosition(0f, 0f, 0f)) == null,
                    "empty generic object candidates did not return null");

                int calls = fake.SnapshotCalls;
                Rage.Ped[] nullPeds = { null, null };
                Assert(Rage.Entities.GetClosestPed(nullPeds, new Rage.Vector3(0f, 0f, 0f)) == null,
                    "all-null ped candidates did not return null");
                Assert(fake.SnapshotCalls == calls, "a null candidate entry was read as an entity");

                Rage.Ped tieFirst = ReadyPedAt(3f, 0f, 0f);
                Rage.Ped tieSecond = ReadyPedAt(-3f, 0f, 0f);
                Rage.Ped far = ReadyPedAt(20f, 0f, 0f);
                Rage.Ped[] mixed = { null, far, null, tieFirst, null };
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(mixed, new Rage.Vector3(0f, 0f, 0f)), tieFirst),
                    "closest ped did not skip null entries");
                Rage.Ped[] tieOrder = { tieFirst, tieSecond };
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(tieOrder, new WorldPosition(0f, 0f, 0f)), tieFirst),
                    "the first candidate did not win an exact tie");
                Rage.Ped[] reversedTieOrder = { tieSecond, tieFirst };
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(reversedTieOrder, new Rage.Vector3(0f, 0f, 0f), 3f), tieSecond),
                    "the first candidate did not win an exact tie at maxDistance");
            });
        }

        private static void GetClosestValidatesArguments()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPedAt(1f, 0f, 0f);
                Rage.Ped[] peds = { ped };
                Rage.Vehicle[] vehicles = { ReadyVehicleAt(1f, 0f, 0f) };
                Rage.Entity[] entities = { ped };
                int calls = fake.SnapshotCalls;

                AssertArgumentNull(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed((Rage.Ped[])null, new Rage.Vector3(0f, 0f, 0f)));
                }, "candidates", "GetClosestPed null candidates");
                AssertArgumentNull(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestVehicle((Rage.Vehicle[])null, new WorldPosition(0f, 0f, 0f)));
                }, "candidates", "GetClosestVehicle null candidates");
                AssertArgumentNull(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestObject((Rage.Entity[])null, new Rage.Vector3(0f, 0f, 0f)));
                }, "candidates", "GetClosestObject null candidates");
                AssertArgumentNull(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestObject<Rage.Vehicle>((Rage.Vehicle[])null,
                        new WorldPosition(0f, 0f, 0f), 1f));
                }, "candidates", "generic GetClosestObject null candidates");

                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed(peds, new Rage.Vector3(float.NaN, 0f, 0f)));
                }, "position", "GetClosestPed NaN position");
                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestVehicle(vehicles, new Rage.Vector3(0f, float.PositiveInfinity, 0f)));
                }, "position", "GetClosestVehicle infinite position");
                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestObject(entities, new WorldPosition(0f, 0f, float.NegativeInfinity)));
                }, "position", "GetClosestObject infinite WorldPosition");
                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed(peds, new Rage.Vector3(0f, 0f, 0f), float.NaN));
                }, "maxDistance", "GetClosestPed NaN maxDistance");
                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestVehicle(vehicles, new WorldPosition(0f, 0f, 0f), float.PositiveInfinity));
                }, "maxDistance", "GetClosestVehicle infinite maxDistance");
                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestObject(entities, new Rage.Vector3(0f, 0f, 0f), -1f));
                }, "maxDistance", "GetClosestObject negative maxDistance");
                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed(new Rage.Vector3(float.NaN, 0f, 0f)));
                }, "position", "enumerating GetClosestPed NaN position");
                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestVehicle(new Rage.Vector3(0f, 0f, 0f), -1f));
                }, "maxDistance", "enumerating GetClosestVehicle negative maxDistance");
                AssertArgument(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestObject(new WorldPosition(float.PositiveInfinity, 0f, 0f)));
                }, "position", "enumerating GetClosestObject infinite position");
                Assert(fake.SnapshotCalls == calls,
                    "an invalid closest-entity argument read a candidate Position");

                Assert(Rage.Entities.GetClosestPed(peds, new Rage.Vector3(0f, 0f, 0f), 0f) == null,
                    "zero maxDistance returned a ped at distance 1");
                Assert(object.ReferenceEquals(
                    Rage.Entities.GetClosestPed(peds, new Rage.Vector3(1f, 0f, 0f), 0f), ped),
                    "zero maxDistance excluded a ped exactly at the query position");
            });
        }

        private static void GetClosestRefusesAbsentSnapshotsWithoutSpawnFallback()
        {
            FakeWorldService absent = new FakeWorldService();
            Rage.Ped captured = null;
            InWorld(absent, delegate
            {
                captured = ReadyPedAt(0f, 0f, 0f);
                Rage.Ped[] candidates = { captured };
                Assert(captured.SpawnSnapshot.Position.X == 0f,
                    "absent-snapshot fixture lost the spawn position that a fallback would wrongly use");
                AssertNativeFailure(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed(candidates, new Rage.Vector3(0f, 0f, 0f)));
                }, NativeCallStatus.Unsupported, "Entity.Position");
            });
            Rage.Ped[] capturedCandidates = { captured };
            AssertNativeFailure(delegate
            {
                GC.KeepAlive(Rage.Entities.GetClosestPed(capturedCandidates, new Rage.Vector3(0f, 0f, 0f)));
            }, NativeCallStatus.Unsupported, "Entity.Position");

            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Ped withSnapshot = ReadyPedAt(30f, 0f, 0f);
                Rage.Ped missing = ReadyPedAt(0f, 0f, 0f);
                fake.RemoveObserved(missing);
                Rage.Ped[] candidates = { withSnapshot, missing };
                int calls = fake.SnapshotCalls;
                AssertNativeFailure(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed(candidates, new Rage.Vector3(0f, 0f, 0f)));
                }, NativeCallStatus.Unsupported, "Entity.Position");
                Assert(fake.SnapshotCalls - calls == 2,
                    "a missing snapshot was silently skipped instead of refusing the search");
                Rage.Ped[] reversed = { missing, withSnapshot };
                AssertNativeFailure(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed(reversed, new WorldPosition(0f, 0f, 0f)));
                }, NativeCallStatus.Unsupported, "Entity.Position");

                Rage.Ped failing = ReadyPedAt(0f, 0f, 0f);
                fake.SetStatus(failing, NativeCallStatus.NotFound);
                Rage.Ped[] failingCandidates = { failing };
                AssertNativeFailure(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed(failingCandidates, new Rage.Vector3(0f, 0f, 0f)));
                }, NativeCallStatus.NotFound, "Entity.Position");
            });
        }

        private static void EnumeratingGetClosestPreservesUnsupported()
        {
            AssertNativeFailure(delegate
            {
                GC.KeepAlive(Rage.Entities.GetClosestPed(new Rage.Vector3(0f, 0f, 0f)));
            }, NativeCallStatus.Unsupported, "World.GetAllPeds");
            AssertNativeFailure(delegate
            {
                GC.KeepAlive(Rage.Entities.GetClosestVehicle(new WorldPosition(0f, 0f, 0f)));
            }, NativeCallStatus.Unsupported, "World.GetAllVehicles");
            AssertNativeFailure(delegate
            {
                GC.KeepAlive(Rage.Entities.GetClosestObject(new Rage.Vector3(0f, 0f, 0f), 10f));
            }, NativeCallStatus.Unsupported, "World.GetAllObjects");

            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                ReadyPedAt(0f, 0f, 0f);
                int calls = fake.TotalCalls;
                AssertNativeFailure(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestPed(new Rage.Vector3(0f, 0f, 0f)));
                }, NativeCallStatus.Unsupported, "World.GetAllPeds");
                AssertNativeFailure(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestVehicle(new WorldPosition(0f, 0f, 0f), 10f));
                }, NativeCallStatus.Unsupported, "World.GetAllVehicles");
                AssertNativeFailure(delegate
                {
                    GC.KeepAlive(Rage.Entities.GetClosestObject(new WorldPosition(0f, 0f, 0f)));
                }, NativeCallStatus.Unsupported, "World.GetAllObjects");
                Assert(fake.TotalCalls == calls,
                    "enumerating closest-entity search entered a service other than World enumeration");
            });
        }

        private static Rage.Ped ReadyPedAt(float x, float y, float z)
        {
            Rage.EntitySpawnRequest<Rage.Ped> request = Rage.World.SpawnPed(TestModel, new WorldPosition(x, y, z), 0f);
            Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready,
                "synthetic ped did not become Ready");
            Rage.Ped ped;
            Assert(request.TryGetEntity(out ped), "Ready ped missing");
            return ped;
        }

        private static Rage.Vehicle ReadyVehicleAt(float x, float y, float z)
        {
            Rage.EntitySpawnRequest<Rage.Vehicle> request = Rage.World.SpawnVehicle(TestModel, new WorldPosition(x, y, z), 0f);
            Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready,
                "synthetic vehicle did not become Ready");
            Rage.Vehicle vehicle;
            Assert(request.TryGetEntity(out vehicle), "Ready vehicle missing");
            return vehicle;
        }

        private static void InWorld(IWorldServiceV1 service, Action action)
        {
            Probe plugin = new Probe();
            plugin.Load = action;
            IManagedProgramV1 host = plugin;
            try
            {
                host.OnLoad(new PluginContextV1(null, null, service));
            }
            finally
            {
                host.OnUnload();
            }
        }

        private static ulong IssuanceOf(Rage.Entity entity)
        {
            FieldInfo field = typeof(EntityRef).GetField("_word1", BindingFlags.NonPublic | BindingFlags.Instance);
            Assert(field != null, "EntityRef issuance field changed");
            return (ulong)field.GetValue(entity.Reference);
        }

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private static void AssertArgumentNull(Action operation, string expectedParam, string what)
        {
            try
            {
                operation();
            }
            catch (ArgumentNullException ex)
            {
                Assert(ex.ParamName == expectedParam,
                    what + " rejected null with ParamName " + (ex.ParamName ?? "<null>")
                    + " instead of " + expectedParam);
                return;
            }
            Assert(false, what + " accepted a null argument instead of throwing ArgumentNullException");
        }

        private static void AssertArgument(Action operation, string expectedParam, string what)
        {
            try
            {
                operation();
            }
            catch (ArgumentException ex)
            {
                Assert(ex.GetType() == typeof(ArgumentException),
                    what + " threw " + ex.GetType().Name + " instead of ArgumentException");
                Assert(ex.ParamName == expectedParam,
                    what + " rejected with ParamName " + (ex.ParamName ?? "<null>")
                    + " instead of " + expectedParam);
                return;
            }
            Assert(false, what + " accepted an invalid argument instead of throwing ArgumentException");
        }

        private static void AssertNativeFailure(Action operation, NativeCallStatus expectedStatus,
            string expectedOperation)
        {
            try
            {
                operation();
            }
            catch (Rage.Native.NativeCallException ex)
            {
                Assert(ex.Status == expectedStatus,
                    expectedOperation + " rewrote " + expectedStatus + " to " + ex.Status);
                Assert(ex.Operation == expectedOperation && !ex.MayHaveStarted,
                    expectedOperation + " lost its operation name or claimed an admitted effect");
                return;
            }
            Assert(false, expectedOperation + " returned a fabricated value instead of throwing " + expectedStatus);
        }

        private sealed class Probe : Rage.Plugin
        {
            internal Action Load;

            public override void OnLoad(PluginContext context)
            {
                if (Load != null) Load();
            }

            public override StepResult OnTick(Sentinel.Tick tick)
            {
                return StepResult.YieldNextTick(tick.Index);
            }
        }

        private class FakeWorldService : IWorldServiceV1
        {
            internal const ulong EntityGeneration = 0xF123456789ABCDEFUL;
            private const ulong RequestOwner = 0xE123456789ABCDEFUL;
            private readonly Dictionary<ulong, Record> _requests = new Dictionary<ulong, Record>();
            private ulong _nextRequest;
            private ulong _nextEntity;
            internal int ModelSubmits;
            internal int PedSubmits;
            internal int VehicleSubmits;
            internal int ReadinessCalls;
            internal int PollCalls;
            internal int CancelCalls;
            internal int SnapshotCalls;
            internal ulong LastModel;
            internal uint LastTimeout;
            internal WorldPositionV1 LastPosition;
            internal float LastHeading;
            internal int TotalCalls { get { return ModelSubmits + PedSubmits + VehicleSubmits + ReadinessCalls + PollCalls + CancelCalls + SnapshotCalls; } }

            public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
            {
                ModelSubmits++;
                return Submit(modelKey, timeoutMilliseconds, false, EntityKindV1.None, new WorldPositionV1());
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                ReadinessCalls++;
                return new ModelReadinessV1(modelKey, true, NativeCallStatus.Ok);
            }

            public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position, float headingDegrees, uint timeoutMilliseconds)
            {
                PedSubmits++;
                LastPosition = position;
                LastHeading = headingDegrees;
                return Submit(modelKey, timeoutMilliseconds, true, EntityKindV1.Ped, position);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position, float headingDegrees, uint timeoutMilliseconds)
            {
                VehicleSubmits++;
                LastPosition = position;
                LastHeading = headingDegrees;
                return Submit(modelKey, timeoutMilliseconds, true, EntityKindV1.Vehicle, position);
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                PollCalls++;
                Record record = Find(ownerGeneration, requestId);
                record.Polls++;
                WorldRequestV1 result = Snapshot(requestId, record,
                    record.Polls == 1 ? RequestStateV1.Pending : RequestStateV1.Ready);
                if (result.State == RequestStateV1.Ready) OnEntityReady(record);
                return result;
            }

            public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
            {
                CancelCalls++;
                Record record = Find(ownerGeneration, requestId);
                return new WorldRequestV1(requestId, RequestOwner, RequestStateV1.Cancelled,
                    NativeCallStatus.Cancelled, record.Model, 0, 0, true);
            }

            protected virtual void OnEntityReady(Record record)
            {
            }

            private WorldRequestV1 Submit(ulong modelKey, uint timeoutMilliseconds, bool spawn,
                EntityKindV1 kind, WorldPositionV1 position)
            {
                LastModel = modelKey;
                LastTimeout = timeoutMilliseconds;
                Record record = new Record();
                record.Model = modelKey;
                record.Kind = kind;
                record.SpawnPosition = position;
                record.EntityIssuance = spawn ? ++_nextEntity : 0;
                ulong requestId = ++_nextRequest;
                _requests.Add(requestId, record);
                return Snapshot(requestId, record, RequestStateV1.Requested);
            }

            private Record Find(ulong ownerGeneration, ulong requestId)
            {
                Record record;
                Assert(ownerGeneration == RequestOwner && _requests.TryGetValue(requestId, out record),
                    "request wrapper changed captured host identity");
                return _requests[requestId];
            }

            private static WorldRequestV1 Snapshot(ulong requestId, Record record, RequestStateV1 state)
            {
                bool entity = state == RequestStateV1.Ready && record.EntityIssuance != 0;
                return new WorldRequestV1(requestId, RequestOwner, state, NativeCallStatus.Ok, record.Model,
                    entity ? EntityGeneration : 0, entity ? record.EntityIssuance : 0, state != RequestStateV1.Requested);
            }

            protected class Record
            {
                internal ulong Model;
                internal ulong EntityIssuance;
                internal int Polls;
                internal EntityKindV1 Kind;
                internal WorldPositionV1 SpawnPosition;
            }
        }

        private sealed class FakeSnapshotService : FakeWorldService, IEntitySnapshotServiceV1
        {
            internal readonly Dictionary<ulong, EntitySnapshotV1> Snapshots =
                new Dictionary<ulong, EntitySnapshotV1>();

            protected override void OnEntityReady(Record record)
            {
                if (record.EntityIssuance == 0 || Snapshots.ContainsKey(record.EntityIssuance)) return;
                Snapshots[record.EntityIssuance] = new EntitySnapshotV1(EntityGeneration, record.EntityIssuance,
                    NativeCallStatus.Ok, record.Kind, record.Model, record.SpawnPosition, 0f);
            }

            internal void SetObserved(Rage.Entity entity, EntityKindV1 kind, float x, float y, float z)
            {
                ulong issuance = IssuanceOf(entity);
                Snapshots[issuance] = new EntitySnapshotV1(EntityGeneration, issuance,
                    NativeCallStatus.Ok, kind, TestModel.Value, new WorldPositionV1(x, y, z), 0f);
            }

            internal void SetStatus(Rage.Entity entity, NativeCallStatus status)
            {
                ulong issuance = IssuanceOf(entity);
                Snapshots[issuance] = new EntitySnapshotV1(EntityGeneration, issuance, status);
            }

            internal void RemoveObserved(Rage.Entity entity)
            {
                Snapshots.Remove(IssuanceOf(entity));
            }

            public EntitySnapshotV1 GetEntitySnapshot(ulong entityGeneration, ulong entityIssuance)
            {
                SnapshotCalls++;
                EntitySnapshotV1 snapshot;
                if (entityGeneration == EntityGeneration
                    && Snapshots.TryGetValue(entityIssuance, out snapshot))
                {
                    return snapshot;
                }
                return new EntitySnapshotV1(entityGeneration, entityIssuance, NativeCallStatus.Unsupported);
            }
        }
    }
}
