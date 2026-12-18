//! Writes the server's public key into the running client's key store.
//!
//! The client keeps 12 Ed25519 public keys (one per region group) in a heap array of 40-byte entries:
//! u32 id (1..12), 32-byte key, u8 flag, 3 bytes padding. The server signs EnterEncryptedMode with the key of
//! `Network.EnterEncryptedModeRegionGroup` (8), so that entry gets the server's key. Same logic as the official
//! forever-launcher-linux.py, except that the first padding byte is ignored (7f on Windows, 00 or 07 under Proton).

#[cfg(not(windows))]
mod lin;
#[cfg(windows)]
mod win;

#[cfg(not(windows))]
#[cfg_attr(target_os = "macos", allow(unused_imports))]
pub use lin::{find_client, ProcessMemory};
#[cfg(windows)]
pub use win::{find_client, ProcessMemory};

use crate::i18n::{t, tf};
use memchr::memmem;
use std::time::{Duration, Instant};

const KNOWN_KEYS: [&str; 12] = [
    "9B0671C815DFF513BFD4A2B26AE1F84EC9106841B2FB620DB65F6ADE7C21AD06",
    "112451B9843C2799E4750AA3D9B9AFABF536A645B863C4ADB2078B932B354E04",
    "A6B858485748BF38BE193517AB90F8DE169EFF0989EA9360DB346A378B0FFE15",
    "50FFDEB807F8FF73A299A16000AA6575C5945BE875ADFC8795374ED3415249AC",
    "9F842D078755647C008E5FE3E12B839A981DE02A1F520CB2545CC04CD2323E0E",
    "B8CC75864D8EF461D8DD6AA7425E2C63C24D3982066B8D773A1549BFE24E05EE",
    "76BB7BBDD9F34E124A4573C3AA227E3C87CC603506697D054F6FDEC342E56EBF",
    "1FD6DD8FA0EC30D39E3F72E755B8A045BDE0F70449DC71008B767C2EAA89FB9F",
    "15D618BD7DB577BD9A8D45769C59E4FC631633BF447398A4B489B4C26FBC03AD",
    "B34EC592D2AC4993F5FFC85B15C3DA9078694051CB224345592AF7136D796C99",
    "9E91586DD4B115AB0568B21959E181F6545910BC5E2F30B8975CA09D7BC3EFCE",
    "769C824A1DADD19AEEFA420414D1732DAF44537F98AA229FC5477BCA55F9D59A",
];
const EXPECTED_FLAGS: [u8; 12] = [1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1];
const ENTRY: usize = 40;
const COUNT: usize = 12;
const BLOCK: usize = ENTRY * COUNT;
const CHUNK: usize = 8 * 1024 * 1024;

/// Access to another process's memory.
pub trait Memory {
    /// Private read/write regions (lo, hi).
    fn regions(&self) -> Vec<(u64, u64)>;
    fn read(&self, addr: u64, len: usize) -> Option<Vec<u8>>;
    fn write(&self, addr: u64, data: &[u8]) -> bool;
    fn alive(&self) -> bool;
    fn pid(&self) -> u32;
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Invalid,
    Original,
    Patched,
}

pub enum Event {
    Log(String),
    /// The key is in place: the player can enter the realm.
    Ready,
    Closed,
}

pub struct Patcher {
    keys: Vec<[u8; 32]>,
    new_key: [u8; 32],
    group: usize,
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    hex::decode(s).ok()?.try_into().ok()
}

impl Patcher {
    pub fn new(public_key: &str, region_group: u32) -> Result<Self, String> {
        let new_key = hex32(public_key).ok_or(t("bad_public_key"))?;
        if !(2..=12).contains(&region_group) || region_group == 9 {
            return Err(t("bad_region_group").into());
        }
        Ok(Self { keys: KNOWN_KEYS.iter().map(|k| hex32(k).unwrap()).collect(), new_key, group: region_group as usize })
    }

    fn state(&self, mem: &dyn Memory, array: u64) -> State {
        let Some(raw) = mem.read(array, BLOCK) else { return State::Invalid };
        if raw.len() != BLOCK {
            return State::Invalid;
        }
        for e in 0..COUNT {
            let o = e * ENTRY;
            if u32::from_le_bytes(raw[o..o + 4].try_into().unwrap()) != e as u32 + 1 {
                return State::Invalid;
            }
            let key = &raw[o + 4..o + 36];
            let ok = if e == self.group - 1 { key == self.keys[e] || key == self.new_key } else { key == self.keys[e] };
            // raw[o + 37] is uninitialised padding: not checked
            if !ok || raw[o + 36] != EXPECTED_FLAGS[e] || raw[o + 38..o + 40] != [0, 0] {
                return State::Invalid;
            }
        }
        let t = (self.group - 1) * ENTRY + 4;
        if raw[t..t + 32] == self.new_key { State::Patched } else { State::Original }
    }

    fn find_stores(&self, mem: &dyn Memory) -> Vec<(u64, State)> {
        let needle = &self.keys[0];
        let finder = memmem::Finder::new(needle);
        let mut found = Vec::new();
        for (lo, hi) in mem.regions() {
            let mut off = lo;
            while off < hi {
                let take = CHUNK.min((hi - off) as usize);
                let Some(buf) = mem.read(off, take) else { break };
                for i in finder.find_iter(&buf) {
                    let hit = off + i as u64;
                    if hit % 4 == 0 && hit >= 4 {
                        let st = self.state(mem, hit - 4);
                        if st != State::Invalid {
                            found.push((hit - 4, st));
                        }
                    }
                }
                if take < CHUNK {
                    break;
                }
                off += (CHUNK - needle.len()) as u64;
            }
        }
        found.sort_by_key(|f| f.0);
        found.dedup_by_key(|f| f.0);
        found
    }

    /// Same structure as a key store, but the keys are unknown (the client updates the Blizzard
    /// region keys with a new build). Only the ids 1..12, the flags and the padding are checked;
    /// the old keys were used as the search needle, which fails after such an update.
    fn state_structural(&self, mem: &dyn Memory, array: u64) -> State {
        let Some(raw) = mem.read(array, BLOCK) else { return State::Invalid };
        if raw.len() != BLOCK {
            return State::Invalid;
        }
        for e in 0..COUNT {
            let o = e * ENTRY;
            if u32::from_le_bytes(raw[o..o + 4].try_into().unwrap()) != e as u32 + 1 {
                return State::Invalid;
            }
            let key = &raw[o + 4..o + 36];
            if key.iter().all(|b| *b == 0) || raw[o + 36] != EXPECTED_FLAGS[e] || raw[o + 38..o + 40] != [0, 0] {
                return State::Invalid;
            }
        }
        let t = (self.group - 1) * ENTRY + 4;
        if raw[t..t + 32] == self.new_key { State::Patched } else { State::Original }
    }

    /// Fallback when the known keys are stale: look for the 12-entry id/flag structure itself.
    fn find_structural_stores(&self, mem: &dyn Memory) -> Vec<(u64, State)> {
        let needle = [1u8, 0, 0, 0];
        let finder = memmem::Finder::new(&needle);
        let mut found = Vec::new();
        for (lo, hi) in mem.regions() {
            let mut off = lo;
            while off < hi {
                let take = CHUNK.min((hi - off) as usize);
                let Some(buf) = mem.read(off, take) else { break };
                for i in finder.find_iter(&buf) {
                    if i % 4 != 0 || i + BLOCK > buf.len() {
                        continue;
                    }
                    let array = off + i as u64;
                    let st = self.state_structural(mem, array);
                    if st != State::Invalid {
                        found.push((array, st));
                    }
                }
                if take < CHUNK {
                    break;
                }
                off += (CHUNK - needle.len()) as u64;
            }
        }
        found.sort_by_key(|f| f.0);
        found.dedup_by_key(|f| f.0);
        found
    }

    fn patch_structural(&self, mem: &dyn Memory, array: u64) -> Result<(), String> {
        let addr = array + ((self.group - 1) * ENTRY + 4) as u64;
        for _ in 0..20 {
            match mem.read(addr, 32) {
                Some(cur) if cur == self.new_key => return Ok(()),
                Some(_) => {
                    if !mem.write(addr, &self.new_key) {
                        return Err(t("write_refused").into());
                    }
                    return if self.state_structural(mem, array) == State::Patched { Ok(()) } else { Err(t("verify_failed").into()) };
                }
                None => std::thread::sleep(Duration::from_millis(300)),
            }
        }
        Err(t("memory_changed").into())
    }

    fn patch(&self, mem: &dyn Memory, array: u64) -> Result<(), String> {
        let addr = array + ((self.group - 1) * ENTRY + 4) as u64;
        for _ in 0..20 {
            match mem.read(addr, 32) {
                Some(cur) if cur == self.keys[self.group - 1] => {
                    if !mem.write(addr, &self.new_key) {
                        return Err(t("write_refused").into());
                    }
                    return if self.state(mem, array) == State::Patched { Ok(()) } else { Err(t("verify_failed").into()) };
                }
                Some(cur) if cur == self.new_key => return Ok(()),
                _ => std::thread::sleep(Duration::from_millis(300)),
            }
        }
        Err(t("memory_changed").into())
    }

    /// Entries in the new client builds may have a different stride/flags. A key store is still
    /// recognisable by twelve consecutive u32 ids 1..12 and non-trivial Ed25519 keys. Search with
    /// several strides; this is only used when the known-key scan finds nothing.
    fn state_any(&self, mem: &dyn Memory, array: u64, stride: usize) -> State {
        let len = 12 * stride;
        let Some(raw) = mem.read(array, len) else { return State::Invalid };
        if raw.len() != len {
            return State::Invalid;
        }
        for e in 0..COUNT {
            let o = e * stride;
            if u32::from_le_bytes(raw[o..o + 4].try_into().unwrap()) != e as u32 + 1 {
                return State::Invalid;
            }
            if stride >= 36 {
                let key = &raw[o + 4..o + 36];
                // random public keys do not contain long zero runs; pointers/id tables do
                if key.iter().all(|b| *b == 0) || key.windows(4).any(|w| w == [0, 0, 0, 0]) {
                    return State::Invalid;
                }
                if stride >= 40 && raw[o + 36] > 1 {
                    return State::Invalid;
                }
            }
        }
        let t = (self.group - 1) * stride + 4;
        if t + 32 > raw.len() {
            State::Invalid
        } else if raw[t..t + 32] == self.new_key {
            State::Patched
        } else {
            State::Original
        }
    }

    fn find_stores_any(&self, mem: &dyn Memory) -> Vec<(u64, usize, State)> {
        let needle = [1u8, 0, 0, 0];
        let finder = memmem::Finder::new(&needle);
        let mut found = Vec::new();
        for (lo, hi) in mem.regions() {
            let mut off = lo;
            while off < hi {
                let take = CHUNK.min((hi - off) as usize);
                let Some(buf) = mem.read(off, take) else { break };
                for i in finder.find_iter(&buf) {
                    if i % 4 != 0 || i + 12 * 64 > buf.len() {
                        continue;
                    }
                    for stride in (32..=64).step_by(4) {
                        let st = self.state_any(mem, off + i as u64, stride);
                        if st != State::Invalid {
                            found.push((off + i as u64, stride, st));
                        }
                    }
                }
                if take < CHUNK {
                    break;
                }
                off += (CHUNK - needle.len()) as u64;
            }
        }
        found.sort_by_key(|f| (f.0, f.1));
        found.dedup_by_key(|f| (f.0, f.1));
        found
    }

    fn patch_any(&self, mem: &dyn Memory, array: u64, stride: usize) -> Result<(), String> {
        let addr = array + ((self.group - 1) * stride + 4) as u64;
        if !mem.write(addr, &self.new_key) {
            return Err(t("write_refused").into());
        }
        if self.state_any(mem, array, stride) == State::Patched {
            Ok(())
        } else {
            Err(t("verify_failed").into())
        }
    }

    /// Diagnostic: candidates found without the known keys, written next to the launcher settings.
    fn dump_candidates(&self, mem: &dyn Memory) -> Option<std::path::PathBuf> {
        let stores = self.find_stores_any(mem);
        let path = crate::config::config_dir().join("keystore-scan.txt");
        if stores.is_empty() {
            std::fs::write(&path, "no candidates\n").ok()?;
            return Some(path);
        }
        let mut text = String::new();
        for (addr, stride, st) in stores.iter().take(200) {
            text.push_str(&format!("addr={addr:#x} stride={stride} state={st:?}\n"));
            if let Some(raw) = mem.read(*addr, 12 * *stride) {
                for e in 0..COUNT {
                    let o = e * *stride;
                    let key = raw.get(o + 4..o + 36).map(hex::encode).unwrap_or_default();
                    let flag = raw.get(o + 36).copied().unwrap_or(0);
                    text.push_str(&format!("  {} flag={} key={}\n", e + 1, flag, key));
                }
            }
        }
        std::fs::write(&path, text).ok()?;
        Some(path)
    }

    /// Watches the client until it closes. `switch` may return a better process (Linux: the Wine launcher process
    /// is found before the real game process).
    pub fn watch(&self, mut mem: Box<dyn Memory>, mut switch: impl FnMut(&dyn Memory) -> Option<Box<dyn Memory>>,
                 mut emit: impl FnMut(Event)) {
        let mut store: Option<u64> = None;
        let mut last_switch = Instant::now();
        let mut last_structural = Instant::now() - Duration::from_secs(10);
        let mut dumped = false;
        let mut said_waiting = false;
        loop {
            if !mem.alive() {
                if let Some(other) = switch(mem.as_ref()) {
                    mem = other;
                    continue;
                }
                emit(Event::Closed);
                return;
            }
            if let Some(array) = store {
                match self.state(mem.as_ref(), array) {
                    // The client can restore its stock key on every new login attempt; poll promptly so
                    // the server's EnterEncryptedMode wait still ends with our key in place.
                    State::Patched => std::thread::sleep(Duration::from_millis(50)),
                    State::Original => match self.patch(mem.as_ref(), array) {
                        Ok(()) => {
                            emit(Event::Log(t("key_restored").into()));
                            emit(Event::Ready);
                        }
                        Err(e) => {
                            emit(Event::Log(tf("key_write_error", &[&e])));
                            store = None;
                        }
                    },
                    State::Invalid => {
                        emit(Event::Log(t("key_store_freed").into()));
                        store = None;
                    }
                }
                continue;
            }
            if last_switch.elapsed() > Duration::from_secs(5) {
                last_switch = Instant::now();
                if let Some(other) = switch(mem.as_ref()) {
                    emit(Event::Log(tf("game_process", &[&other.pid()])));
                    mem = other;
                }
            }
            let stores = self.find_stores(mem.as_ref());
            if stores.is_empty() && last_structural.elapsed() > Duration::from_secs(1) {
                last_structural = Instant::now();
                let structural = self.find_structural_stores(mem.as_ref());
                match structural.as_slice() {
                    [(array, _)] => match self.patch_structural(mem.as_ref(), *array) {
                        Ok(()) => {
                            emit(Event::Log(tf("key_written", &[&self.group])));
                            emit(Event::Ready);
                            store = Some(*array);
                            continue;
                        }
                        Err(e) => {
                            emit(Event::Log(tf("key_write_retry", &[&e])));
                            continue;
                        }
                    },
                    [] => {
                        let any = self.find_stores_any(mem.as_ref());
                        if let [(array, stride, _)] = any.as_slice() {
                            match self.patch_any(mem.as_ref(), *array, *stride) {
                                Ok(()) => {
                                    emit(Event::Log(tf("key_written", &[&self.group])));
                                    emit(Event::Ready);
                                    store = Some(*array);
                                    continue;
                                }
                                Err(e) => emit(Event::Log(tf("key_write_retry", &[&e]))),
                            }
                        } else if any.is_empty() && !dumped {
                            dumped = true;
                            if let Some(path) = self.dump_candidates(mem.as_ref()) {
                                emit(Event::Log(format!("keystore scan: {}", path.display())));
                            }
                        }
                    }
                    many => emit(Event::Log(tf("many_key_stores", &[&many.len()]))),
                }
            }
            match stores.as_slice() {
                [(array, st)] => {
                    let res = if *st == State::Patched { Ok(()) } else { self.patch(mem.as_ref(), *array) };
                    match res {
                        Ok(()) => {
                            emit(Event::Log(tf("key_written", &[&self.group])));
                            emit(Event::Ready);
                            store = Some(*array);
                        }
                        Err(e) => emit(Event::Log(tf("key_write_retry", &[&e]))),
                    }
                }
                [] => {
                    if !said_waiting {
                        emit(Event::Log(t("waiting_realm").into()));
                        said_waiting = true;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                many => {
                    emit(Event::Log(tf("many_key_stores", &[&many.len()])));
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }
}

#[cfg(test)]
mod structural_tests {
    use super::*;

    struct Mem(std::cell::RefCell<Vec<u8>>);
    impl Memory for Mem {
        fn regions(&self) -> Vec<(u64, u64)> { vec![(0x1000, 0x1000 + self.0.borrow().len() as u64)] }
        fn read(&self, addr: u64, len: usize) -> Option<Vec<u8>> {
            let start = (addr - 0x1000) as usize;
            self.0.borrow().get(start..start + len).map(|s| s.to_vec())
        }
        fn write(&self, addr: u64, data: &[u8]) -> bool {
            let start = (addr - 0x1000) as usize;
            match self.0.borrow_mut().get_mut(start..start + data.len()) {
                Some(s) => { s.copy_from_slice(data); true }
                None => false,
            }
        }
        fn alive(&self) -> bool { true }
        fn pid(&self) -> u32 { 1 }
    }

    #[test]
    fn restored_key_is_repatched_promptly() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc, Mutex};

        #[derive(Clone)]
        struct SharedMem {
            raw: Arc<Mutex<Vec<u8>>>,
            alive: Arc<AtomicBool>,
        }
        impl Memory for SharedMem {
            fn regions(&self) -> Vec<(u64, u64)> { vec![(0x1000, 0x1000 + self.raw.lock().unwrap().len() as u64)] }
            fn read(&self, addr: u64, len: usize) -> Option<Vec<u8>> {
                let start = addr.checked_sub(0x1000)? as usize;
                self.raw.lock().unwrap().get(start..start + len).map(|s| s.to_vec())
            }
            fn write(&self, addr: u64, data: &[u8]) -> bool {
                let start = match (addr.checked_sub(0x1000), data.len()) { (Some(s), len) => s as usize..s as usize + len, _ => return false };
                match self.raw.lock().unwrap().get_mut(start) { Some(s) => { s.copy_from_slice(data); true } None => false }
            }
            fn alive(&self) -> bool { self.alive.load(Ordering::SeqCst) }
            fn pid(&self) -> u32 { 1 }
        }

        let mut raw = vec![0u8; BLOCK];
        for e in 0..COUNT {
            let o = e * ENTRY;
            raw[o..o + 4].copy_from_slice(&(e as u32 + 1).to_le_bytes());
            raw[o + 4..o + 36].copy_from_slice(&hex32(KNOWN_KEYS[e]).unwrap());
            raw[o + 36] = EXPECTED_FLAGS[e];
        }
        let original = raw.clone();
        let mem = SharedMem { raw: Arc::new(Mutex::new(raw)), alive: Arc::new(AtomicBool::new(true)) };
        let patcher = Patcher::new("02596F0D0C061A8B30745988FD72C59E29EC367FB0F341F28E0F08D037BAFC69", 8).unwrap();
        let (tx, rx) = mpsc::channel();
        let watcher_mem = mem.clone();
        let thread = std::thread::spawn(move || {
            patcher.watch(Box::new(mem), |_| None, |ev| {
                if matches!(ev, Event::Ready) { let _ = tx.send(std::time::Instant::now()); }
            });
        });
        rx.recv_timeout(Duration::from_secs(2)).expect("initial key patch");
        let restored_at = std::time::Instant::now();
        *watcher_mem.raw.lock().unwrap() = original;
        rx.recv_timeout(Duration::from_secs(2)).expect("restored key patch");
        assert!(restored_at.elapsed() < Duration::from_millis(600), "re-patch took {:?}", restored_at.elapsed());
        watcher_mem.alive.store(false, Ordering::SeqCst);
        thread.join().unwrap();
    }

    #[test]
    fn finds_and_patches_a_store_with_unknown_keys() {
        let mut raw = vec![0u8; BLOCK];
        for e in 0..COUNT {
            let o = e * ENTRY;
            raw[o..o + 4].copy_from_slice(&(e as u32 + 1).to_le_bytes());
            for k in 0..32 { raw[o + 4 + k] = ((e * 32 + k) % 200 + 1) as u8; }
            raw[o + 36] = EXPECTED_FLAGS[e];
        }
        let mem = Mem(std::cell::RefCell::new(raw));
        let patcher = Patcher::new("02596F0D0C061A8B30745988FD72C59E29EC367FB0F341F28E0F08D037BAFC69", 8).unwrap();
        let stores = patcher.find_structural_stores(&mem);
        assert_eq!(stores, vec![(0x1000, State::Original)]);
        patcher.patch_structural(&mem, 0x1000).unwrap();
        assert_eq!(patcher.state_structural(&mem, 0x1000), State::Patched);
        // the group entry now holds the server key
        let off = 7 * ENTRY + 4;
        assert_eq!(&mem.0.borrow()[off..off + 32], &patcher.new_key[..]);
    }
}
