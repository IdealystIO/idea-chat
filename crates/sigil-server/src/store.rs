//! What the server keeps, behind a trait: memory here, a database in the
//! server that embeds the hub. Everything stored is ciphertext or public:
//! KeyPackages, sealed records, Welcomes, signed actions kept as
//! tombstones, the groups followed, and who held each leaf in each epoch.
//! Groups' MLS state is kept separately, by an openmls storage provider.

use std::collections::{BTreeMap, HashMap, VecDeque};

use sigil::{GroupId, Result, ServiceId, UserId};

use crate::DeviceId;

/// Who held each leaf in an epoch: leaf index, person, device.
pub type RosterRows = Vec<(u32, UserId, DeviceId)>;

pub trait Store {
    /// Remember that the hub follows `group`.
    fn put_group(&mut self, group: GroupId) -> Result<()>;
    fn groups(&self) -> Result<Vec<GroupId>>;
    /// Who held each leaf from `epoch` on.
    fn put_roster(&mut self, group: GroupId, epoch: u64, roster: RosterRows) -> Result<()>;
    fn rosters(&self, group: GroupId) -> Result<Vec<(u64, RosterRows)>>;

    fn put_key_package(&mut self, device: &DeviceId, key_package: Vec<u8>) -> Result<()>;
    /// Hand out one of `device`'s KeyPackages, removing it.
    fn take_key_package(&mut self, device: &DeviceId) -> Result<Option<Vec<u8>>>;
    fn key_packages_left(&self, device: &DeviceId) -> Result<usize>;

    /// Store a record; returns its server sequence, from 1, per (group,
    /// service).
    fn append(&mut self, group: GroupId, service: ServiceId, record: Vec<u8>) -> Result<u64>;
    /// Records after server sequence `after`, oldest first, at most `limit`.
    fn records(&self, group: GroupId, service: ServiceId, after: u64, limit: usize) -> Result<Vec<(u64, Vec<u8>)>>;
    fn record(&self, group: GroupId, service: ServiceId, seq: u64) -> Result<Option<Vec<u8>>>;
    /// Drop the records `drop` picks among those up to and including
    /// `through`; returns how many went.
    fn remove(&mut self, group: GroupId, service: ServiceId, through: u64, drop: &dyn Fn(u64, &[u8]) -> bool) -> Result<usize>;
    /// Keep a signed action that changed what's stored, so members can see
    /// who asked.
    fn tombstone(&mut self, group: GroupId, action: Vec<u8>) -> Result<()>;
    fn tombstones(&self, group: GroupId) -> Result<Vec<Vec<u8>>>;

    fn put_welcome(&mut self, device: &DeviceId, welcome: Vec<u8>) -> Result<()>;
    fn take_welcomes(&mut self, device: &DeviceId) -> Result<Vec<Vec<u8>>>;
}

/// One service's records: the last server sequence handed out, and the
/// records still kept.
type Log = (u64, BTreeMap<u64, Vec<u8>>);

#[derive(Default)]
pub struct MemoryStore {
    key_packages: HashMap<DeviceId, VecDeque<Vec<u8>>>,
    records: HashMap<(GroupId, ServiceId), Log>,
    tombstones: HashMap<GroupId, Vec<Vec<u8>>>,
    welcomes: HashMap<DeviceId, Vec<Vec<u8>>>,
    groups: BTreeMap<GroupId, BTreeMap<u64, RosterRows>>,
}

impl Store for MemoryStore {
    fn put_group(&mut self, group: GroupId) -> Result<()> {
        self.groups.entry(group).or_default();
        Ok(())
    }

    fn groups(&self) -> Result<Vec<GroupId>> {
        Ok(self.groups.keys().copied().collect())
    }

    fn put_roster(&mut self, group: GroupId, epoch: u64, roster: RosterRows) -> Result<()> {
        self.groups.entry(group).or_default().insert(epoch, roster);
        Ok(())
    }

    fn rosters(&self, group: GroupId) -> Result<Vec<(u64, RosterRows)>> {
        Ok(self.groups.get(&group).map(|r| r.iter().map(|(e, rows)| (*e, rows.clone())).collect()).unwrap_or_default())
    }

    fn put_key_package(&mut self, device: &DeviceId, key_package: Vec<u8>) -> Result<()> {
        self.key_packages.entry(device.clone()).or_default().push_back(key_package);
        Ok(())
    }

    fn take_key_package(&mut self, device: &DeviceId) -> Result<Option<Vec<u8>>> {
        Ok(self.key_packages.get_mut(device).and_then(VecDeque::pop_front))
    }

    fn key_packages_left(&self, device: &DeviceId) -> Result<usize> {
        Ok(self.key_packages.get(device).map_or(0, VecDeque::len))
    }

    fn append(&mut self, group: GroupId, service: ServiceId, record: Vec<u8>) -> Result<u64> {
        let (last, map) = self.records.entry((group, service)).or_default();
        *last += 1;
        map.insert(*last, record);
        Ok(*last)
    }

    fn records(&self, group: GroupId, service: ServiceId, after: u64, limit: usize) -> Result<Vec<(u64, Vec<u8>)>> {
        let Some((_, map)) = self.records.get(&(group, service)) else { return Ok(Vec::new()) };
        Ok(map.range(after + 1..).take(limit).map(|(s, r)| (*s, r.clone())).collect())
    }

    fn record(&self, group: GroupId, service: ServiceId, seq: u64) -> Result<Option<Vec<u8>>> {
        Ok(self.records.get(&(group, service)).and_then(|(_, m)| m.get(&seq).cloned()))
    }

    fn remove(&mut self, group: GroupId, service: ServiceId, through: u64, drop: &dyn Fn(u64, &[u8]) -> bool) -> Result<usize> {
        let Some((_, map)) = self.records.get_mut(&(group, service)) else { return Ok(0) };
        let before = map.len();
        map.retain(|s, r| *s > through || !drop(*s, r));
        Ok(before - map.len())
    }

    fn tombstone(&mut self, group: GroupId, action: Vec<u8>) -> Result<()> {
        self.tombstones.entry(group).or_default().push(action);
        Ok(())
    }

    fn tombstones(&self, group: GroupId) -> Result<Vec<Vec<u8>>> {
        Ok(self.tombstones.get(&group).cloned().unwrap_or_default())
    }

    fn put_welcome(&mut self, device: &DeviceId, welcome: Vec<u8>) -> Result<()> {
        self.welcomes.entry(device.clone()).or_default().push(welcome);
        Ok(())
    }

    fn take_welcomes(&mut self, device: &DeviceId) -> Result<Vec<Vec<u8>>> {
        Ok(self.welcomes.remove(device).unwrap_or_default())
    }
}
