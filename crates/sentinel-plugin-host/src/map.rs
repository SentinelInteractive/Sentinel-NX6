//! Offline map state. Never use this model as a live observation source.
use std::collections::BTreeMap;
pub type Point = [f32; 3];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Blip,
    Marker,
}
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct State {
    pub waypoint: Option<Point>,
    pub camera: Point,
    pub freecam: bool,
    pub input_enabled: bool,
}
#[derive(Default)]
pub struct Map {
    pub state: State,
    objects: BTreeMap<u64, (Kind, Point)>,
    last: u64,
}
impl Map {
    pub fn object(&self, id: u64) -> Option<(Kind, Point)> {
        self.objects.get(&id).copied()
    }
    fn create(&mut self, kind: Kind, p: Point) -> Option<u64> {
        if !p.into_iter().all(f32::is_finite) {
            return None;
        }
        self.last = self.last.checked_add(1)?;
        self.objects.insert(self.last, (kind, p));
        Some(self.last)
    }
    pub fn session(&mut self) -> Session<'_> {
        Session {
            saved: self.state,
            prior: self.last,
            map: self,
        }
    }
}
// The exclusive borrow makes all IDs allocated after `prior` session-owned.
pub struct Session<'a> {
    saved: State,
    prior: u64,
    map: &'a mut Map,
}
impl Session<'_> {
    pub fn view(&self) -> &Map {
        self.map
    }
    pub fn create(&mut self, kind: Kind, p: Point) -> Option<u64> {
        self.map.create(kind, p)
    }
    pub fn remove(&mut self, id: u64) -> bool {
        id > self.prior && self.map.objects.remove(&id).is_some()
    }
    pub fn update(&mut self, id: u64, p: Point) -> bool {
        if id <= self.prior || !p.into_iter().all(f32::is_finite) {
            return false;
        }
        let Some((_, point)) = self.map.objects.get_mut(&id) else {
            return false;
        };
        *point = p;
        true
    }
    pub fn select(&mut self, p: Point) -> bool {
        if !p.into_iter().all(f32::is_finite) {
            return false;
        }
        self.map.state.waypoint = Some(p);
        true
    }
    pub fn enter_freecam(&mut self) {
        self.map.state.freecam = true;
        self.map.state.input_enabled = false;
    }
    pub fn move_camera(&mut self, p: Point) -> bool {
        if !self.map.state.freecam || !p.into_iter().all(f32::is_finite) {
            return false;
        }
        self.map.state.camera = p;
        true
    }
    pub fn cancel(self) {
        drop(self)
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.map.objects.retain(|id, _| *id <= self.prior);
        self.map.state = self.saved;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const A: Point = [1., 2., 3.];
    const B: Point = [4., 5., 6.];
    #[test]
    fn update_and_remove_preserve_foreign_objects() {
        let mut world = Map::default();
        let foreign = world.create(Kind::Blip, A).unwrap();
        {
            let mut session = world.session();
            for kind in [Kind::Blip, Kind::Marker] {
                let id = session.create(kind, A).unwrap();
                assert_eq!(session.view().object(id), Some((kind, A)));
                assert!(session.update(id, B));
                assert_eq!(session.view().object(id), Some((kind, B)));
                assert!(!session.update(id, [f32::NAN; 3]));
                assert!(session.remove(id));
                assert!(!session.update(id, A));
                assert_eq!(session.view().object(id), None);
            }
            assert!(!session.remove(foreign));
            assert!(!session.update(foreign, B));
        }
        assert_eq!(world.object(foreign), Some((Kind::Blip, A)));
    }
    #[test]
    fn cancel_and_unload_restore_exact_prior_state() {
        for cancel in [true, false] {
            let mut world = Map::default();
            world.state.waypoint = Some(B);
            world.state.camera = A;
            world.state.input_enabled = cancel;
            let initial = world.state;
            let mut s = world.session();
            let id = s.create(Kind::Marker, B).unwrap();
            assert!(s.select(A));
            assert_eq!(s.view().state.waypoint, Some(A));
            assert!(!s.move_camera(B));
            s.enter_freecam();
            assert!(s.move_camera(B));
            assert!(!s.move_camera([f32::INFINITY; 3]));
            assert_eq!(s.view().state.camera, B);
            assert!(!s.view().state.input_enabled);
            if cancel {
                s.cancel()
            } else {
                drop(s)
            }
            assert_eq!(world.state, initial);
            assert_eq!(world.object(id), None);
        }
    }
}
