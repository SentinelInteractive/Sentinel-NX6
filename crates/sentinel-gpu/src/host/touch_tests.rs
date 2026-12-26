use super::*;
use std::sync::Arc;

struct Guest(Box<[u8]>);

impl Drop for Guest {
    fn drop(&mut self) {
        for at in (0..self.0.len()).step_by(SPAN) {
            let at = self.0.as_ptr() as usize + at;
            crate::shadow::unregister(at, at as u64);
        }
    }
}

const SPAN: usize = 65536;

/// What a build with a hash map per member gathered, as it stood before
/// [`Touch::of`] put everything in order at the end.
#[derive(Default)]
struct Reference {
    textures: FastMap<usize, TexUse>,
    reads: FastMap<usize, Vec<(usize, usize)>>,
    writes: FastMap<usize, Vec<(usize, usize)>>,
    steps: FastMap<usize, Vec<(usize, usize)>>,
    held: FastSet<usize>,
    card: FastSet<usize>,
    fills: FastSet<usize>,
    from: u64,
}

fn reference(runs: &[&HostList], card: Option<&CardPlan>, noted: &PreludeNotes, from: u64) -> Reference {
    use std::sync::Arc;
    let mut t = Reference {
        from,
        ..Reference::default()
    };
    let add = |to: &mut FastMap<usize, Vec<(usize, usize)>>,
               shadow: usize,
               from: usize,
               end: usize| {
        to.entry(shadow).or_default().push((from, end));
    };
    for list in runs {
        for (&key, n) in list.named.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            t.textures
                .entry(key)
                .or_insert(TexUse {
                    write: false,
                    bracket: false,
                })
                .write |= n.write;
        }
        {
            let deferred = list.deferred();
            for step in &deferred.copies {
                match step {
                    Step::Refresh(shadow, address, len, _)
                    | Step::Exact(shadow, address, len, _) => add(
                        &mut t.reads,
                        Arc::as_ptr(shadow) as usize,
                        *address,
                        *address + *len,
                    ),
                    Step::GpuWrite(shadow, address, len) => add(
                        &mut t.writes,
                        Arc::as_ptr(shadow) as usize,
                        *address,
                        *address + *len,
                    ),
                    _ => {}
                }
            }
            for &key in deferred.copies_held.keys() {
                t.held.insert(key);
            }
        }
        for (shadow, address, len) in list
            .card_declared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            add(
                &mut t.writes,
                Arc::as_ptr(shadow) as usize,
                *address,
                *address + *len,
            );
        }
        for (shadow, address, len, from) in list
            .card_closed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            add(
                &mut t.writes,
                Arc::as_ptr(shadow) as usize,
                *address,
                *address + *len,
            );
            add(
                &mut t.steps,
                Arc::as_ptr(from) as usize,
                *address,
                *address + *len,
            );
        }
        for &(shadow, from, end) in list
            .card_reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            add(&mut t.steps, shadow, from, end);
        }
    }
    // The layer's own: a texture taken to a copy layout and back.
    for &key in &noted.moves {
        t.textures
            .entry(key)
            .or_insert(TexUse {
                write: false,
                bracket: false,
            })
            .bracket = true;
    }
    t.fills.extend(noted.read.iter().copied());
    if let Some(plan) = card {
        t.card
            .extend(plan.ranges.iter().map(|r| Arc::as_ptr(&r.shadow) as usize));
    }
    for ranges in t
        .reads
        .values_mut()
        .chain(t.writes.values_mut())
        .chain(t.steps.values_mut())
    {
        *ranges = crate::shadow::joined(std::mem::take(ranges));
    }
    t
}

fn in_order<T: Copy>(map: &FastMap<usize, T>) -> Vec<(usize, T)> {
    let mut all: Vec<_> = map.iter().map(|(k, v)| (*k, *v)).collect();
    all.sort_unstable_by_key(|e| e.0);
    all
}

fn same_ranges(new: &Spanned, old: &FastMap<usize, Vec<(usize, usize)>>) {
    let new_all: Vec<_> = new.iter().map(|(k, r)| (*k, r.to_vec())).collect();
    let mut old_all: Vec<_> = old.iter().map(|(k, r)| (*k, r.clone())).collect();
    old_all.sort_unstable();
    assert_eq!(new_all, old_all);
    for (k, r) in old {
        assert_eq!(new.get(k), Some(r.as_slice()));
        assert_eq!(new.contains_key(&(k + 1)), old.contains_key(&(k + 1)));
    }
}

fn same(new: &Touch, old: &Reference) {
    assert_eq!(new.textures.0, in_order(&old.textures));
    same_ranges(&new.reads, &old.reads);
    same_ranges(&new.writes, &old.writes);
    same_ranges(&new.steps, &old.steps);
    for (new, old) in [(&new.held, &old.held), (&new.card, &old.card), (&new.fills, &old.fills)] {
        let mut all: Vec<usize> = old.iter().copied().collect();
        all.sort_unstable();
        assert_eq!(new.0, all);
    }
    assert_eq!(new.from, old.from);
}

/// Numbers in a row that look random, the same every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

struct Made {
    lists: Vec<HostList>,
    noted: PreludeNotes,
    _guest: Guest,
}

/// `lists` lists, each with `steps` steps over `copies` host copies and
/// `textures` textures.
fn made(dice: &mut Dice, lists: usize, copies: usize, steps: usize, textures: usize) -> Made {
    let host = host().expect("hardware adapter required through GPU guard");
    let guest = Guest(vec![0u8; copies * SPAN].into_boxed_slice());
    let shadows: Vec<_> = (0..copies)
        .map(|i| {
            let at = guest.0.as_ptr() as usize + i * SPAN;
            crate::shadow::register(at, at as u64, SPAN as u64);
            (crate::shadow::find(at as u64, 256).unwrap(), at)
        })
        .collect();
    let (buffer, _) = host.shared_buffer(Pool::Bind, 256).unwrap();
    let texture = Arc::new(crate::resource::HostTexture::new(buffer, 0));
    let mut noted = PreludeNotes::default();
    let lists: Vec<_> = (0..lists)
        .map(|_| {
            let list = host.new_list().unwrap();
            for _ in 0..steps {
                let (shadow, at) = &shadows[dice.below(copies)];
                let (from, len) = (at + dice.below(200) * 256, 256 * (1 + dice.below(4)));
                match dice.below(10) {
                    0 => list.deferred().copies.push(Step::GpuWrite(shadow.clone(), from, len)),
                    1 => list.card_declared.lock().unwrap().push((shadow.clone(), from, len)),
                    2 => list.card_reads.lock().unwrap().push((Arc::as_ptr(shadow) as usize, from, from + len)),
                    3 => {
                        let other = shadows[dice.below(copies)].0.clone();
                        list.card_closed.lock().unwrap().push((shadow.clone(), from, len, other));
                    }
                    _ => list.deferred().copies.push(Step::Refresh(shadow.clone(), from, len, crate::askwhy::Ask::new(crate::askwhy::Who::Fill, None))),
                }
                if dice.below(8) == 0 {
                    list.deferred().copies_held.insert(Arc::as_ptr(shadow) as usize, shadow.clone());
                }
            }
            for _ in 0..textures {
                let mut named = Named::of(&texture);
                named.write = dice.below(6) == 0;
                list.named.lock().unwrap().insert(0x1000 + 64 * dice.below(4 * textures), named);
            }
            list
        })
        .collect();
    for _ in 0..textures.min(6) {
        noted.moves.push(0x1000 + 64 * dice.below(8 * textures));
        noted.read.push(Arc::as_ptr(&shadows[dice.below(copies)].0) as usize);
    }
    Made {
        lists,
        noted,
        _guest: guest,
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        for list in &self.lists {
            list.deferred().copies.clear();
            list.deferred().copies_held.clear();
            list.card_declared.lock().unwrap().clear();
            list.card_closed.lock().unwrap().clear();
            list.close();
            list.release();
        }
    }
}

#[test]
fn what_a_submission_touches_is_what_the_hash_maps_gathered() {
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    // The smaller ones behind the larger: nothing of one submission may stay
    // in the next.
    for (lists, copies, steps, textures) in [(6, 12, 200, 60), (3, 2, 400, 5), (1, 1, 1, 1), (2, 3, 0, 0)] {
        let m = made(&mut dice, lists, copies, steps, textures);
        let mut runs: Vec<&HostList> = m.lists.iter().collect();
        // A submission may name a list twice.
        runs.push(&m.lists[0]);
        let new = Touch::of(&runs, None, &m.noted, 7);
        assert!(new.touched.get().is_none(), "put in order before it was looked at");
        same(&new, &reference(&runs, None, &m.noted, 7));
    }
    let none = Touch::of(&[], None, &PreludeNotes::default(), 0);
    same(&none, &Reference::default());
}

/// Graphics submissions gather only while the title uses its compute queues,
/// and a compute submission goes behind a flight whose touches are not known.
#[test]
fn touches_are_gathered_only_near_compute_work() {
    use crate::queues::{COMPUTE, GRAPHICS};
    let before = LAST_COMPUTE.swap(0, Ordering::Relaxed);
    assert!(!touch_wanted(1000, GRAPHICS));
    assert!(touch_wanted(1001, COMPUTE));
    assert!(touch_wanted(1002, GRAPHICS));
    assert!(touch_wanted(1001 + TOUCH_AFTER_COMPUTE, GRAPHICS));
    assert!(!touch_wanted(1002 + TOUCH_AFTER_COMPUTE, GRAPHICS));
    LAST_COMPUTE.store(before, Ordering::Relaxed);

    let nothing = Touch::default();
    let known = [(5, Some(&nothing)), (6, Some(&nothing))];
    assert_eq!(across(COMPUTE, &nothing, &known, 0, 0).0, 0);
    let unknown = [(5, None), (6, Some(&nothing))];
    assert_eq!(across(COMPUTE, &nothing, &unknown, 0, 0).0, 5);
}

#[test]
#[ignore = "a measurement"]
fn bench_what_a_submission_touches() {
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    for (lists, copies, steps, textures) in [(12, 60, 60, 40), (12, 200, 250, 120), (30, 400, 400, 150)] {
        let m = made(&mut dice, lists, copies, steps, textures);
        let runs: Vec<&HostList> = m.lists.iter().collect();
        let time = |f: &dyn Fn()| {
            let mut us: Vec<f64> = (0..300)
                .map(|_| {
                    let began = std::time::Instant::now();
                    f();
                    began.elapsed().as_secs_f64() * 1e6
                })
                .collect();
            us.sort_by(f64::total_cmp);
            us[150]
        };
        let old = time(&|| drop(std::hint::black_box(Box::new(reference(&runs, None, &m.noted, 1)))));
        let new = time(&|| drop(std::hint::black_box(Box::new(Touch::of(&runs, None, &m.noted, 1)))));
        let looked = time(&|| {
            let touch = Touch::of(&runs, None, &m.noted, 1);
            std::hint::black_box(touch.names(1));
        });
        let gather = time(&|| {
            let mut n = 0;
            for l in &runs {
                n += l.named.lock().unwrap().iter().filter(|t| t.1.write).count();
                n += l.deferred().copies.iter().filter(|s| matches!(s, Step::GpuWrite(..))).count();
            }
            std::hint::black_box(n);
        });
        println!("walk alone {gather:.1} us; lists={lists} copies={copies} steps={steps} textures={textures}: maps {old:.1} us, gathered {new:.1} us, gathered and in order {looked:.1} us");
    }
}
